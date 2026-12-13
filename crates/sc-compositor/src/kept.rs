//! What the session keeps for later: screenshots and copies go to
//! sc-notices, and come back to the clipboard from the ledger.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::{mpsc, Arc};

use sc_notices::{Item, Kind, MAX_DATA};
use sc_shell_model::unix_now;
use smithay::utils::{Buffer, Size};
use smithay::wayland::selection::data_device::{
    request_data_device_client_selection, set_data_device_selection,
};
use tracing::{info, warn};

use crate::state::State;

/// Password managers mark what they copy with it: never kept.
pub(crate) const PASSWORD_HINT: &str = "x-kde-passwordManagerHint";
/// The text a copy is listed by, in the order it is looked for.
const TEXT_TYPES: [&str; 5] = [
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "STRING",
    "TEXT",
];
const THUMB_W: u32 = 360;
const THUMB_H: u32 = 220;
/// How long a client gets to start writing a type before it's given up on.
const PATIENCE_MS: i32 = 1000;

/// A selection the compositor holds: each type and its bytes.
pub(crate) type Clip = Arc<Vec<(String, Vec<u8>)>>;

pub(crate) enum Fetched {
    Thumb(u32, Vec<u8>),
    Restore(Vec<(String, Vec<u8>)>),
    Failed(u32),
}

pub(crate) struct Kept {
    /// What a client just offered, read on the next loop turn: the
    /// selection isn't set yet when it is announced.
    pub offered: Option<Vec<String>>,
    thumbs: HashMap<u32, Arc<Vec<u8>>>,
    fetching: HashSet<u32>,
    tx: mpsc::Sender<Fetched>,
    rx: mpsc::Receiver<Fetched>,
}

impl Default for Kept {
    fn default() -> Kept {
        let (tx, rx) = mpsc::channel();
        Kept {
            offered: None,
            thumbs: HashMap::new(),
            fetching: HashSet::new(),
            tx,
            rx,
        }
    }
}

/// The types worth keeping of what a copy offers; `None` keeps nothing, as
/// for a password.
pub(crate) fn kept_types(offered: &[String]) -> Option<Vec<String>> {
    if offered.iter().any(|m| m == PASSWORD_HINT) {
        return None;
    }
    let kept: Vec<String> = offered
        .iter()
        .filter(|m| m.contains('/') || TEXT_TYPES.contains(&m.as_str()))
        .cloned()
        .collect();
    (!kept.is_empty()).then_some(kept)
}

fn cap(s: &str, chars: usize) -> String {
    s.chars().take(chars).collect()
}

/// A copy as the ledger lists it: its text's first line and the text, or
/// what it is.
pub(crate) fn describe(parts: &[(String, Vec<u8>)], image: Option<(u32, u32)>) -> (String, String) {
    let text = TEXT_TYPES
        .iter()
        .find_map(|t| parts.iter().find(|(m, _)| m.eq_ignore_ascii_case(t)))
        .and_then(|(_, b)| std::str::from_utf8(b).ok())
        .filter(|t| !t.trim().is_empty());
    if let Some(t) = text {
        let first = t.lines().map(str::trim).find(|l| !l.is_empty());
        return (cap(first.unwrap_or_default(), 120), cap(t, 1024));
    }
    if let Some((w, h)) = image {
        return ("image".into(), format!("{w} × {h}"));
    }
    match parts.first() {
        Some((m, b)) => (m.clone(), format!("{} bytes", b.len())),
        None => (String::new(), String::new()),
    }
}

/// RGBA `w`×`h` box-filtered down to fit `max_w`×`max_h`; never up.
pub(crate) fn shrink(rgba: &[u8], w: u32, h: u32, max_w: u32, max_h: u32) -> (Vec<u8>, u32, u32) {
    let k = (max_w as f32 / w as f32)
        .min(max_h as f32 / h as f32)
        .min(1.0);
    let (tw, th) = (
        ((w as f32 * k).round() as u32).max(1),
        ((h as f32 * k).round() as u32).max(1),
    );
    let mut out = vec![0u8; (tw * th * 4) as usize];
    for ty in 0..th {
        let (y0, y1) = (ty * h / th, ((ty + 1) * h / th).max(ty * h / th + 1));
        for tx in 0..tw {
            let (x0, x1) = (tx * w / tw, ((tx + 1) * w / tw).max(tx * w / tw + 1));
            let mut sum = [0u32; 4];
            for y in y0..y1.min(h) {
                for x in x0..x1.min(w) {
                    let i = ((y * w + x) * 4) as usize;
                    for c in 0..4 {
                        sum[c] += rgba[i + c] as u32;
                    }
                }
            }
            let n = ((y1.min(h) - y0) * (x1.min(w) - x0)).max(1);
            let o = ((ty * tw + tx) * 4) as usize;
            for c in 0..4 {
                out[o + c] = (sum[c] / n) as u8;
            }
        }
    }
    (out, tw, th)
}

fn thumbnail(rgba: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    let (small, tw, th) = shrink(rgba, w, h, THUMB_W, THUMB_H);
    crate::screenshot::encode_png(&small, (tw as i32, th as i32).into())
}

/// RGBA8 out of a PNG, whatever its colour type.
fn decode_png(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let mut decoder = png::Decoder::new(bytes);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).ok()?;
    let px = (info.width * info.height) as usize;
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf[..px * 4].to_vec(),
        png::ColorType::Rgb => buf[..px * 3]
            .chunks(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => buf[..px * 2]
            .chunks(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => buf[..px].iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return None,
    };
    Some((rgba, info.width, info.height))
}

/// Everything a client writes for each type, or `None` past [`MAX_DATA`]
/// or when it never starts.
fn read_all(pipes: Vec<(String, OwnedFd)>) -> Option<Vec<(String, Vec<u8>)>> {
    let mut total = 0u64;
    let mut parts = Vec::new();
    for (mime, fd) in pipes {
        let mut file = std::fs::File::from(fd);
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 64 * 1024];
        loop {
            let mut fds = [rustix::event::PollFd::new(
                &file,
                rustix::event::PollFlags::IN,
            )];
            let timeout = rustix::event::Timespec {
                tv_sec: (PATIENCE_MS / 1000) as i64,
                tv_nsec: 0,
            };
            if rustix::event::poll(&mut fds, Some(&timeout)).ok()? == 0 {
                warn!(mime, "a copy's data never came");
                return None;
            }
            match file.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    total += n as u64;
                    if total > MAX_DATA {
                        info!("a copy over the limit is not kept");
                        return None;
                    }
                    bytes.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
        if !bytes.is_empty() {
            parts.push((mime, bytes));
        }
    }
    (!parts.is_empty()).then_some(parts)
}

pub(crate) fn kept_item(
    kind: Kind,
    source: &str,
    title: String,
    body: String,
    path: Option<String>,
) -> Item {
    Item {
        id: 0,
        kind,
        source: source.into(),
        app: None,
        icon: String::new(),
        title,
        body,
        actions: Vec::new(),
        urgency: sc_notices::NORMAL,
        transient: false,
        pid: None,
        parents: Vec::new(),
        at: unix_now(),
        read: true,
        live: false,
        earlier: false,
        path,
        thumb: false,
    }
}

/// A copy, read and kept off the compositor's thread.
fn keep_copy(pipes: Vec<(String, OwnedFd)>) {
    let Some(parts) = read_all(pipes) else {
        return;
    };
    let image = parts
        .iter()
        .find(|(m, _)| m == "image/png")
        .and_then(|(_, b)| decode_png(b));
    let thumb = image
        .as_ref()
        .and_then(|(rgba, w, h)| thumbnail(rgba, *w, *h));
    let (title, body) = describe(&parts, image.as_ref().map(|(_, w, h)| (*w, *h)));
    let item = kept_item(Kind::Clip, "clipboard", title, body, None);
    if let Err(e) = sc_notices::add(&item, &parts, thumb.as_deref()) {
        warn!("keeping a copy: {e}");
    }
}

impl State {
    /// A client set the clipboard: it's read and kept on the next turn.
    pub(crate) fn clipboard_offered(&mut self, offered: Vec<String>) {
        self.notices.kept.offered = kept_types(&offered);
    }

    /// Keeps what was offered, and takes what the threads fetched.
    pub(crate) fn poll_kept(&mut self) {
        if let Some(types) = self.notices.kept.offered.take() {
            let mut pipes = Vec::new();
            for mime in types {
                let Ok((r, w)) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC) else {
                    continue;
                };
                if request_data_device_client_selection(&self.seat, mime.clone(), w).is_ok() {
                    pipes.push((mime, r));
                }
            }
            if !pipes.is_empty() {
                std::thread::spawn(move || keep_copy(pipes));
            }
        }
        self.fetch_thumb();
        while let Ok(f) = self.notices.kept.rx.try_recv() {
            match f {
                Fetched::Thumb(id, png) => {
                    let k = &mut self.notices.kept;
                    k.fetching.remove(&id);
                    if k.thumbs.len() >= 32 {
                        k.thumbs.clear();
                    }
                    k.thumbs.insert(id, Arc::new(png));
                    self.needs_render = true;
                }
                Fetched::Failed(id) => {
                    self.notices.kept.fetching.remove(&id);
                }
                Fetched::Restore(parts) => {
                    let types = parts.iter().map(|(m, _)| m.clone()).collect();
                    let (dh, seat) = (self.dh.clone(), self.seat.clone());
                    set_data_device_selection(&dh, &seat, types, Arc::new(parts));
                    info!("copy back on the clipboard");
                }
            }
        }
    }

    /// The ledger shows a thumbnail: fetch it once.
    fn fetch_thumb(&mut self) {
        if !self.omnibar.open {
            return;
        }
        let Some(id) = self.omnibar.model.plan().and_then(|p| p.thumb) else {
            return;
        };
        let k = &mut self.notices.kept;
        if k.thumbs.contains_key(&id) || !k.fetching.insert(id) {
            return;
        }
        let tx = k.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(match sc_notices::get(id, true) {
                Ok(mut parts) if !parts.is_empty() => Fetched::Thumb(id, parts.remove(0).1),
                _ => Fetched::Failed(id),
            });
        });
    }

    pub(crate) fn thumb(&self, id: u32) -> Option<Arc<Vec<u8>>> {
        self.notices.kept.thumbs.get(&id).cloned()
    }

    /// A kept thing back on the clipboard.
    pub(crate) fn restore(&mut self, id: u32) {
        let tx = self.notices.kept.tx.clone();
        std::thread::spawn(move || match sc_notices::get(id, false) {
            Ok(parts) if !parts.is_empty() => {
                let _ = tx.send(Fetched::Restore(parts));
            }
            Ok(_) => warn!(id, "nothing kept to restore"),
            Err(e) => warn!(id, "restoring: {e}"),
        });
    }

    /// A screenshot's file, in whatever opens it.
    pub(crate) fn open_kept_file(&mut self, path: &str) {
        match std::process::Command::new("xdg-open").arg(path).spawn() {
            Ok(child) => self.keys.children.push(child),
            Err(e) => warn!(%e, path, "xdg-open failed"),
        }
    }

    /// A screenshot, kept with a thumbnail. The shrink happens here, the
    /// rest off the thread.
    pub(crate) fn keep_screenshot(
        &self,
        rgba: &[u8],
        size: Size<i32, Buffer>,
        png: Arc<Vec<u8>>,
        path: Option<PathBuf>,
    ) {
        let (w, h) = (size.w as u32, size.h as u32);
        let (small, tw, th) = shrink(rgba, w, h, THUMB_W, THUMB_H);
        std::thread::spawn(move || {
            let thumb = crate::screenshot::encode_png(&small, (tw as i32, th as i32).into());
            let body = match &path {
                Some(p) => format!("{w} × {h}, saved to {}", p.display()),
                None => format!("{w} × {h}, not saved"),
            };
            let path = path.map(|p| p.display().to_string());
            let item = kept_item(Kind::Screenshot, "screens", "Screenshot".into(), body, path);
            if let Err(e) = sc_notices::add(
                &item,
                &[("image/png".into(), png.to_vec())],
                thumb.as_deref(),
            ) {
                warn!("keeping a screenshot: {e}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types(t: &[&str]) -> Vec<String> {
        t.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_password_is_never_kept() {
        assert_eq!(kept_types(&types(&["text/plain", PASSWORD_HINT])), None);
    }

    #[test]
    fn only_types_that_carry_data_are_kept() {
        assert_eq!(
            kept_types(&types(&[
                "TARGETS",
                "UTF8_STRING",
                "text/html",
                "SAVE_TARGETS"
            ])),
            Some(types(&["UTF8_STRING", "text/html"]))
        );
        assert_eq!(kept_types(&types(&["TARGETS"])), None);
    }

    #[test]
    fn a_copy_is_listed_by_its_first_line() {
        let parts = vec![
            ("text/html".to_string(), b"<p>x</p>".to_vec()),
            (
                "text/plain".to_string(),
                b"\n  first line  \nsecond".to_vec(),
            ),
        ];
        let (title, body) = describe(&parts, None);
        assert_eq!(title, "first line");
        assert!(body.contains("second"));
        let image = vec![("image/png".to_string(), vec![1, 2])];
        assert_eq!(
            describe(&image, Some((4, 3))),
            ("image".into(), "4 × 3".into())
        );
    }

    #[test]
    fn shrinking_averages_and_keeps_the_aspect() {
        let rgba: Vec<u8> = [[0, 0, 0, 255], [255, 255, 255, 255]]
            .iter()
            .cycle()
            .take(16)
            .flatten()
            .copied()
            .collect();
        let (small, w, h) = shrink(&rgba, 4, 4, 2, 2);
        assert_eq!((w, h), (2, 2));
        assert_eq!(&small[..4], &[127, 127, 127, 255]);
        let (_, w, h) = shrink(&rgba, 4, 4, 100, 100);
        assert_eq!((w, h), (4, 4));
    }

    #[test]
    fn a_png_comes_back_as_rgba() {
        let rgba = [10u8, 20, 30, 255, 40, 50, 60, 255];
        let png = crate::screenshot::encode_png(&rgba, (2, 1).into()).unwrap();
        assert_eq!(decode_png(&png), Some((rgba.to_vec(), 2, 1)));
    }
}
