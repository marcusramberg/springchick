//! Screenshot: PNG-encode the composited frame, offer it on the clipboard and
//! optionally save it to `$XDG_PICTURES_DIR/Screenshots/`.

use std::io::Write;
use std::sync::Arc;

use smithay::utils::{Buffer, Size};
use smithay::wayland::selection::data_device::set_data_device_selection;
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};
use tracing::{info, warn};

pub const MIME: &str = "image/png";

/// What the backends capture out of the next drawn frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pending {
    /// Show the post-capture scan flash.
    pub flash: bool,
    /// View px; `None` is the whole output.
    pub region: Option<smithay::utils::Rectangle<i32, Buffer>>,
    /// Only for the [`FileShot`] waiting: the clipboard is left alone.
    pub file: bool,
}

impl Pending {
    pub fn full() -> Pending {
        Pending {
            flash: true,
            region: None,
            file: false,
        }
    }

    pub fn region(rect: smithay::utils::Rectangle<i32, Buffer>) -> Pending {
        Pending {
            flash: true,
            region: Some(rect),
            file: false,
        }
    }

    pub fn file() -> Pending {
        Pending {
            flash: false,
            region: None,
            file: true,
        }
    }
}

/// A capture owed to `ipc screenshot PATH`. The reply is an obligation: the
/// control socket takes nothing else until it is sent, so `debug_input`
/// answers for it once `deadline` passes.
pub struct FileShot {
    pub path: String,
    pub reply: std::sync::mpsc::SyncSender<String>,
    pub deadline: Instant,
}

/// What to read back out of a captured frame of `size`: the region clipped
/// to it, or the whole frame. `None` is nothing left to capture (the view
/// rotated or resized between the drag and the readback).
pub fn capture_rect(
    region: Option<smithay::utils::Rectangle<i32, Buffer>>,
    size: Size<i32, Buffer>,
) -> Option<smithay::utils::Rectangle<i32, Buffer>> {
    let full = smithay::utils::Rectangle::from_size(size);
    match region {
        Some(r) => r.intersection(full).filter(|r| !r.is_empty()),
        None => Some(full),
    }
}

const FLASH: Duration = Duration::from_millis(500);

/// The running post-capture flash.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flash {
    pub started: Instant,
    /// The captured rect, view px; `None` is the whole output.
    pub rect: Option<(f32, f32, f32, f32)>,
}

/// Snapshot for the renderer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlashView {
    /// 0..1 through the flash.
    pub t: f32,
    /// View px; `None` is the whole output.
    pub rect: Option<(f32, f32, f32, f32)>,
}

/// Where the flash is at `now`, `None` once it's over.
pub fn flash_progress(flash: Option<Flash>, now: Instant) -> Option<FlashView> {
    let flash = flash?;
    let t = now.saturating_duration_since(flash.started).as_secs_f32() / FLASH.as_secs_f32();
    (t < 1.0).then_some(FlashView {
        t,
        rect: flash.rect,
    })
}

/// The copier lamp: a light bar swept once over the captured rect.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scan {
    /// The bar's centre as a fraction of the swept span; it starts before
    /// 0 and ends past 1 so it fully enters and leaves.
    pub pos: f32,
    pub alpha: f32,
}

/// The lamp at `t` (0..1).
pub fn scan(t: f32) -> Scan {
    let t = t.clamp(0.0, 1.0);
    let ease = t * t * (3.0 - 2.0 * t);
    Scan {
        pos: -0.15 + 1.3 * ease,
        alpha: (t / 0.1).min((1.0 - t) / 0.2).clamp(0.0, 1.0),
    }
}

pub fn encode_png(rgba: &[u8], size: Size<i32, Buffer>) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let res = (|| -> Result<(), png::EncodingError> {
        let mut enc = png::Encoder::new(&mut out, size.w as u32, size.h as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header()?.write_image_data(rgba)
    })();
    match res {
        Ok(()) => Some(out),
        Err(e) => {
            warn!("screenshot: png encode failed: {e}");
            None
        }
    }
}

/// The bytes live in the seat's selection until a client sets its own.
pub fn to_clipboard(
    state: &mut crate::State,
    rgba: &[u8],
    size: Size<i32, Buffer>,
    pending: Pending,
) {
    let Some(png) = encode_png(rgba, size) else {
        return;
    };
    let png = Arc::new(png);
    // The user's own whole-output capture serves a waiting file too; after
    // their region, the file still wants a frame.
    if pending.region.is_some() {
        if state.file_shot.is_some() {
            state.screenshot_pending = Some(Pending::file());
            state.needs_render = true;
        }
    } else if let Some(shot) = state.file_shot.take() {
        let png = png.clone();
        std::thread::spawn(move || {
            let _ = shot.reply.send(match std::fs::write(&shot.path, &*png) {
                Ok(()) => format!("ok {}x{} {}\n", size.w, size.h, shot.path),
                Err(e) => format!("err {}: {e}\n", shot.path),
            });
        });
    }
    if pending.file {
        return;
    }
    info!(
        bytes = png.len(),
        w = size.w,
        h = size.h,
        "screenshot copied"
    );
    if pending.flash {
        // Started after the capture, so it isn't in the shot.
        state.screenshot_flash = Some(Flash {
            started: Instant::now(),
            rect: pending.region.map(|r| {
                (
                    r.loc.x as f32,
                    r.loc.y as f32,
                    r.size.w as f32,
                    r.size.h as f32,
                )
            }),
        });
        state.needs_render = true;
    }
    let path = if state.save_screenshots {
        save(png.clone())
    } else {
        None
    };
    state.keep_screenshot(rgba, size, png.clone(), path);
    let dh = state.dh.clone();
    let seat = state.seat.clone();
    let clip = Arc::new(vec![(MIME.to_string(), png.to_vec())]);
    set_data_device_selection(&dh, &seat, vec![MIME.to_string()], clip);
}

/// `Screenshot_2026-10-13_14-05-09.png`, local time.
fn file_name() -> String {
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&now, &mut tm) };
    format!(
        "Screenshot_{:04}-{:02}-{:02}_{:02}-{:02}-{:02}.png",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

/// Where it will be, once the thread has written it.
fn save(png: Arc<Vec<u8>>) -> Option<std::path::PathBuf> {
    let Some(dir) = sc_config::screenshot_dir() else {
        warn!("screenshot: HOME unset, not saving");
        return None;
    };
    let path = dir.join(file_name());
    let at = path.clone();
    std::thread::spawn(move || {
        match std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, &*png)) {
            Ok(()) => info!(path = %path.display(), "screenshot saved"),
            Err(e) => warn!("screenshot: saving {} failed: {e}", path.display()),
        }
    });
    Some(at)
}

/// A screenshot dwarfs the 64K pipe buffer; writing on the compositor thread
/// would deadlock against the pasting client.
pub fn serve(fd: OwnedFd, clip: crate::kept::Clip, mime: String) {
    std::thread::spawn(move || {
        let Some((_, data)) = clip.iter().find(|(m, _)| *m == mime).or(clip.first()) else {
            return;
        };
        if let Err(e) = std::fs::File::from(fd).write_all(data) {
            warn!("clipboard write failed: {e}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_a_png() {
        let size: Size<i32, Buffer> = (2, 2).into();
        let png = encode_png(&[0xff; 16], size).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn flash_runs_its_course_then_stops() {
        let t0 = Instant::now();
        let rect = Some((10.0, 20.0, 30.0, 40.0));
        let flash = Some(Flash { started: t0, rect });
        assert_eq!(flash_progress(None, t0), None);
        assert_eq!(flash_progress(flash, t0), Some(FlashView { t: 0.0, rect }));
        assert!(flash_progress(flash, t0 + FLASH / 2).is_some());
        assert_eq!(flash_progress(flash, t0 + FLASH), None);
    }

    #[test]
    fn scan_sweeps_once_through_the_rect() {
        assert_eq!(scan(0.0).alpha, 0.0);
        assert!(scan(0.0).pos < 0.0, "starts off the top edge");
        assert_eq!(scan(0.5).alpha, 1.0);
        assert!((0.0..=1.0).contains(&scan(0.5).pos));
        assert!(scan(1.0).pos > 1.0, "ends past the bottom edge");
        assert_eq!(scan(1.0).alpha, 0.0);
        let mut last = scan(0.0).pos;
        for step in 1..=100 {
            let s = scan(step as f32 / 100.0);
            assert!(s.pos >= last, "the lamp never backs up");
            assert!((0.0..=1.0).contains(&s.alpha));
            last = s.pos;
        }
    }

    #[test]
    fn file_name_is_timestamped_png() {
        let name = file_name();
        assert!(
            name.starts_with("Screenshot_20") && name.ends_with(".png"),
            "{name}"
        );
        assert_eq!(name.len(), "Screenshot_2026-10-13_14-05-09.png".len());
    }

    #[test]
    fn rejects_short_input() {
        let size: Size<i32, Buffer> = (2, 2).into();
        assert!(encode_png(&[0xff; 4], size).is_none());
    }

    #[test]
    fn capture_rect_clips_the_region_to_the_frame() {
        use smithay::utils::Rectangle;
        let size: Size<i32, Buffer> = (100, 200).into();
        assert_eq!(capture_rect(None, size), Some(Rectangle::from_size(size)));
        let r = Rectangle::new((90, 190).into(), (50, 50).into());
        let clipped = capture_rect(Some(r), size).unwrap();
        assert_eq!(
            (clipped.loc.x, clipped.loc.y, clipped.size.w, clipped.size.h),
            (90, 190, 10, 10)
        );
        let off = Rectangle::new((200, 300).into(), (10, 10).into());
        assert_eq!(capture_rect(Some(off), size), None);
    }
}
