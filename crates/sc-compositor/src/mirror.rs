//! External-display mirroring (DRM). The main screen is the only output
//! clients see; every other connector that is on gets its own CRTC and
//! swapchain, and each frame the primary's scanout dmabuf is blitted in,
//! letterboxed. Which connectors are on and which is main is
//! `sc_heads::Screens`'s to say; [`connected`] tells it what is plugged in.
//!
//! The blit undoes the fullscreen-app rotation: the external panel isn't
//! being held sideways. It is [`crate::capture::blit_upright`], shared with
//! screen capture. Mirrors render when the primary does, except while the
//! phone panel is blanked, when the mirror's vblank drives the frame.

use std::error::Error;

use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::allocator::Fourcc;
use smithay::backend::drm::{DrmDevice, DrmDeviceFd, GbmBufferedSurface};
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::backend::renderer::sync::SyncPoint;
use smithay::backend::renderer::{Bind, ImportDma};
use smithay::reexports::drm::control::{
    connector, crtc, Device as ControlDevice, Mode, ModeTypeFlags,
};
use smithay::utils::{Physical, Rectangle, Size};
use tracing::{info, warn};

pub struct MirrorOutput {
    pub connector: connector::Handle,
    pub crtc: crtc::Handle,
    pub size: Size<i32, Physical>,
    pub surface: GbmBufferedSurface<GbmAllocator<DrmDeviceFd>, ()>,
    /// Blanking the phone leaves this one on; it's driven for suspend and
    /// shutdown. `None` if the driver has no DPMS property.
    pub dpms: Option<smithay::reexports::drm::control::property::Handle>,
    /// A mirror still waiting is skipped, so a 60Hz external panel can't drag
    /// the phone to 60.
    pub flip: crate::flip::Flip,
    /// False while its DPMS is off (suspend). A dark CRTC refuses flips, so it
    /// gets no frames and isn't a reason to keep rendering.
    pub lit: bool,
    pub health: FlipHealth,
}

/// Consecutive refused flips before a mirror is torn down and rescanned. A
/// display unplugged while suspended sends no usable hotplug, and its CRTC
/// rejects every flip; half a second of that is not a glitch.
pub const GIVE_UP_AFTER: u32 = 30;

/// Counts a mirror's consecutive failed frames. Pure, so the policy is testable.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FlipHealth {
    failures: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Fine,
    /// The first failure of a run; worth one warning.
    Failing,
    /// Further failures of the same run; stay quiet.
    StillFailing,
    /// Drop the mirror and rescan.
    GiveUp,
}

impl FlipHealth {
    pub fn record(&mut self, ok: bool) -> Verdict {
        if ok {
            self.failures = 0;
            return Verdict::Fine;
        }
        self.failures = self.failures.saturating_add(1);
        match self.failures {
            1 => Verdict::Failing,
            n if n >= GIVE_UP_AFTER => Verdict::GiveUp,
            _ => Verdict::StillFailing,
        }
    }

    pub fn given_up(&self) -> bool {
        self.failures >= GIVE_UP_AFTER
    }
}

impl MirrorOutput {
    pub fn new(
        drm: &mut DrmDevice,
        gbm: &GbmDevice<DrmDeviceFd>,
        renderer: &GlesRenderer,
        conn: connector::Handle,
        crtc: crtc::Handle,
        mode: Mode,
    ) -> Result<Self, Box<dyn Error>> {
        let (mw, mh) = mode.size();
        let dpms = crate::drm_backend::find_dpms_prop(drm.device_fd(), conn);
        let drm_surface = drm.create_surface(crtc, mode, &[conn])?;
        let allocator = GbmAllocator::new(
            gbm.clone(),
            GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
        );
        let surface = GbmBufferedSurface::new(
            drm_surface,
            allocator,
            &[Fourcc::Argb8888, Fourcc::Xrgb8888],
            renderer.dmabuf_formats(),
        )?;
        Ok(Self {
            connector: conn,
            crtc,
            size: (mw as i32, mh as i32).into(),
            surface,
            dpms,
            flip: Default::default(),
            lit: true,
            health: FlipHealth::default(),
        })
    }

    /// Doesn't present: the caller fences once for all mirrors, then
    /// [`Self::queue`]s. Always full damage.
    pub fn render_into(
        &mut self,
        renderer: &mut GlesRenderer,
        src: &GlesTexture,
        src_size: Size<i32, Physical>,
        rotation: crate::rotation::Rotation,
    ) -> Result<(), Box<dyn Error>> {
        let (mut buffer, _age) = self.surface.next_buffer()?;
        let mut fb = renderer.bind(&mut buffer)?;
        // Both sides are GBM scanout buffers, so the Y-origin conventions cancel.
        crate::capture::blit_upright(renderer, &mut fb, self.size, src, src_size, rotation)?;
        Ok(())
    }

    pub fn queue(&mut self, sync: Option<SyncPoint>) -> Result<(), Box<dyn Error>> {
        let full = Rectangle::from_size(self.size);
        self.surface.queue_buffer(sync, Some(vec![full]), ())?;
        self.flip.queued(std::time::Instant::now());
        Ok(())
    }

    /// Its flip event came.
    pub fn flip_landed(&mut self) {
        let answer = self.surface.frame_submitted();
        if let Err(e) = &answer {
            tracing::warn!("mirror frame_submitted error: {e}");
        }
        self.flip.landed(crate::flip::Said::of(&answer));
    }

    /// Retires a flip in flight without its event; see `App::forget_flip`.
    pub fn forget_flip(&mut self, at: std::time::Duration) {
        if !self.flip.in_flight() {
            return;
        }
        self.flip_landed();
        self.flip.forget(at);
    }
}

pub struct Candidate {
    pub connector: connector::Handle,
    pub crtc: crtc::Handle,
    pub mode: Mode,
}

/// `taken` CRTCs and `skip` connectors are already in use, so a hotplug rescan
/// never hands out a CRTC twice. Phones typically have only two CRTCs.
pub fn scan(
    drm: &DrmDevice,
    taken: &[crtc::Handle],
    skip: &[connector::Handle],
) -> Result<Vec<Candidate>, Box<dyn Error>> {
    let res = drm.resource_handles()?;
    let mut used: Vec<crtc::Handle> = taken.to_vec();
    let mut out = Vec::new();

    for &conn_handle in res.connectors() {
        if skip.contains(&conn_handle) {
            continue;
        }
        let conn = drm.get_connector(conn_handle, false)?;
        if conn.state() != connector::State::Connected || conn.modes().is_empty() {
            continue;
        }
        let mode = conn
            .modes()
            .iter()
            .find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED))
            .copied()
            .unwrap_or_else(|| conn.modes()[0]);

        let crtc = conn
            .encoders()
            .iter()
            .filter_map(|&enc| drm.get_encoder(enc).ok())
            .flat_map(|enc| res.filter_crtcs(enc.possible_crtcs()))
            .find(|c| !used.contains(c));
        match crtc {
            Some(crtc) => {
                used.push(crtc);
                out.push(Candidate {
                    connector: conn_handle,
                    crtc,
                    mode,
                });
            }
            None => warn!(
                ?conn_handle,
                "connected connector has no free crtc; skipped"
            ),
        }
    }
    Ok(out)
}

/// An unqueryable connector counts as gone.
pub fn is_connected(drm: &DrmDevice, conn: connector::Handle) -> bool {
    drm.get_connector(conn, false)
        .map(|c| c.state() == connector::State::Connected)
        .unwrap_or(false)
}

/// A connector's name as the kernel gives it: `eDP-1`, `DP-3`.
pub fn connector_name(info: &connector::Info) -> String {
    format!("{}-{}", info.interface().as_str(), info.interface_id())
}

/// What a connector's EDID says of the screen on it.
fn edid(drm: &DrmDevice, conn: connector::Handle) -> Option<sc_heads::edid::Edid> {
    let props = drm.get_properties(conn).ok()?;
    let (handles, values) = props.as_props_and_values();
    let blob = handles.iter().zip(values).find_map(|(h, v)| {
        drm.get_property(*h)
            .is_ok_and(|info| info.name().to_str() == Ok("EDID"))
            .then_some(*v)
    })?;
    let bytes = drm.get_property_blob(blob).ok()?;
    sc_heads::edid::parse(&bytes)
}

/// Every connected connector with a mode, in the kernel's order, as a head.
/// Each is probed, so the others here may read the kernel's cached state.
pub fn connected(drm: &DrmDevice) -> Vec<(connector::Handle, sc_heads::Head)> {
    let Ok(res) = drm.resource_handles() else {
        return Vec::new();
    };
    let mut heads = Vec::new();
    for &handle in res.connectors() {
        // Probed, as wlroots does on hotplug: a driver that updates a
        // connector's state only when asked (vkms, a polled VGA port)
        // would otherwise still say what it said last.
        let Ok(info) = drm.get_connector(handle, true) else {
            continue;
        };
        if info.state() != connector::State::Connected || info.modes().is_empty() {
            continue;
        }
        let mode = info
            .modes()
            .iter()
            .find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED))
            .copied()
            .unwrap_or_else(|| info.modes()[0]);
        let (w, h) = mode.size();
        let name = connector_name(&info);
        let said = edid(drm, handle).unwrap_or_default();
        let (mw, mh) = info.size().unwrap_or((0, 0));
        heads.push((
            handle,
            sc_heads::Head {
                builtin: sc_heads::is_builtin(&name),
                name,
                make: said.make,
                model: said.model,
                serial: said.serial,
                mode: Some(sc_heads::Mode {
                    w: i32::from(w),
                    h: i32::from(h),
                    refresh: crate::drm_backend::mode_refresh_mhz(&mode),
                }),
                size_mm: (mw as i32, mh as i32),
            },
        ));
    }
    heads
}

/// Called from the udev hotplug handler and on resume. Drops mirrors that are
/// unplugged or have given up, then picks up anything newly connected but
/// for the connectors in `off`.
///
/// A mirror that gave up goes into `refused` and isn't re-created until the
/// caller clears it on a real hotplug: an MST connector whose dock vanished
/// can keep reporting itself connected while our CRTC still holds it.
pub fn refresh(
    mirrors: &mut Vec<MirrorOutput>,
    refused: &mut Vec<connector::Handle>,
    drm: &mut DrmDevice,
    gbm: &GbmDevice<DrmDeviceFd>,
    renderer: &GlesRenderer,
    (primary_conn, primary_crtc): (connector::Handle, crtc::Handle),
    off: &[connector::Handle],
) {
    mirrors.retain(|m| {
        if !is_connected(drm, m.connector) {
            info!(connector = ?m.connector, "external display disconnected");
            return false;
        }
        if m.health.given_up() {
            warn!(connector = ?m.connector, "external display keeps refusing frames; dropping it until the next hotplug");
            refused.push(m.connector);
            return false;
        }
        true
    });

    let mut taken = vec![primary_crtc];
    taken.extend(mirrors.iter().map(|m| m.crtc));
    let mut skip = vec![primary_conn];
    skip.extend(mirrors.iter().map(|m| m.connector));
    skip.extend(refused.iter().copied());
    skip.extend(off.iter().copied());

    let candidates = match scan(drm, &taken, &skip) {
        Ok(c) => c,
        Err(e) => {
            warn!("connector rescan failed: {e}");
            return;
        }
    };
    for cand in candidates {
        let (w, h) = cand.mode.size();
        match MirrorOutput::new(drm, gbm, renderer, cand.connector, cand.crtc, cand.mode) {
            Ok(m) => {
                info!(connector = ?cand.connector, w, h, "mirroring to external display");
                mirrors.push(m);
            }
            Err(e) => warn!(connector = ?cand.connector, "mirror setup failed: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_warning_per_run_of_failures() {
        let mut h = FlipHealth::default();
        assert_eq!(h.record(false), Verdict::Failing);
        assert_eq!(h.record(false), Verdict::StillFailing);
        assert_eq!(h.record(true), Verdict::Fine);
        assert_eq!(h.record(false), Verdict::Failing);
    }

    #[test]
    fn gives_up_after_a_sustained_run() {
        let mut h = FlipHealth::default();
        for _ in 1..GIVE_UP_AFTER {
            assert_ne!(h.record(false), Verdict::GiveUp);
        }
        assert!(!h.given_up());
        assert_eq!(h.record(false), Verdict::GiveUp);
        assert!(h.given_up());
    }

    #[test]
    fn a_good_frame_resets_the_count() {
        let mut h = FlipHealth::default();
        for _ in 1..GIVE_UP_AFTER {
            h.record(false);
        }
        h.record(true);
        assert_eq!(h.record(false), Verdict::Failing);
        assert!(!h.given_up());
    }
}
