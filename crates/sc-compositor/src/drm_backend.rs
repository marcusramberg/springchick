//! DRM/KMS backend: libseat + udev/DRM/GBM + libinput on calloop, paced by
//! page-flip. Rendering is the shared [`crate::render::draw_scene`].

use std::os::fd::AsFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::gbm::{GbmAllocator, GbmBufferFlags, GbmDevice};
use smithay::backend::allocator::{Fourcc, Modifier};
use smithay::backend::drm::{
    DrmDevice, DrmDeviceFd, DrmEvent, DrmEventMetadata, DrmEventTime, DrmNode, GbmBufferedSurface,
    NodeType, VrrSupport,
};
use smithay::backend::egl::fence::EGLFence;
use smithay::backend::egl::{EGLContext, EGLDisplay};
use smithay::backend::input::{
    AbsolutePositionEvent, ButtonState, Event as InputEventTrait, InputEvent, KeyboardKeyEvent,
    PointerButtonEvent, PointerMotionEvent,
};
use smithay::backend::libinput::{LibinputInputBackend, LibinputSessionInterface};
use smithay::backend::renderer::gles::{Capability, GlesRenderer, GlesTexProgram, GlesTexture};
use smithay::backend::renderer::sync::SyncPoint;
use smithay::backend::renderer::{Bind, Frame, ImportDma, Renderer, RendererSuper};
use smithay::backend::session::libseat::LibSeatSession;
use smithay::backend::session::{Event as SessionEvent, Session};
use smithay::backend::udev;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::signals::{Signal, Signals};
use smithay::reexports::calloop::{EventLoop, Interest, Mode, PostAction};
use smithay::reexports::drm::control::{
    connector, crtc, property, Device as ControlDevice, ModeTypeFlags,
};
use smithay::reexports::input::{Device, DeviceCapability, Libinput, SendEventsMode};
use smithay::reexports::rustix::fs::OFlags;
use smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback;
use smithay::reexports::wayland_server::{Display, ListeningSocket};
use smithay::utils::{Clock, DeviceFd, Monotonic, Physical, Point, Rectangle, Size, Transform};
use smithay::wayland::dmabuf::get_dmabuf;
use smithay::wayland::image_copy_capture::CaptureFailureReason;
use smithay::wayland::presentation::PresentationFeedbackCallback;

use tracing::{debug, error, info, trace, warn};

use crate::flip::{Flip, Landed, Said};
use crate::{accept_client, create_display, State};

type FlipData = ();

/// The KMS damage hint and the presentation feedback owed for the frame.
type DrawnFrame = (
    Vec<Rectangle<i32, Physical>>,
    Vec<PresentationFeedbackCallback>,
);

struct Drm {
    device: DrmDevice,
    /// The main screen's swapchain. `None` only when switching the main
    /// screen failed after its CRTC was let go, and no other screen would
    /// light: nothing is drawn until one does.
    gbm_surface: Option<GbmBufferedSurface<GbmAllocator<DrmDeviceFd>, FlipData>>,
    renderer: GlesRenderer,
    /// Kept for hotplugged displays' swapchains.
    gbm: GbmDevice<DrmDeviceFd>,
    /// See [`crate::mirror`]. Empty on a bare phone, which must stay free of
    /// extra work.
    mirrors: Vec<crate::mirror::MirrorOutput>,
    /// A mirror gave up on flips; rescan outside the render path.
    mirrors_stale: bool,
    /// A render size whose offscreen couldn't be allocated; not retried.
    refused_size: Option<(i32, i32)>,
    /// Connectors whose mirror gave up; skipped until the next udev hotplug.
    refused_mirrors: Vec<connector::Handle>,
    /// The connected connectors by name, as `State::screens` knows them.
    heads: Vec<(connector::Handle, String)>,
    rounded_tex_shader: GlesTexProgram,
    nv12_shader: GlesTexProgram,
    /// Allocates the recorder's buffers where the renderer draws.
    render_gbm: GbmDevice<DrmDeviceFd>,
    recorder: Option<crate::record::Recorder>,
    /// What the shell lays out in: the mode turned upright by `panel`, times
    /// the render scale while supersampling for a mirror.
    output_size: Size<i32, Physical>,
    /// The mode turned upright: `output_size` at render scale 1.
    base_size: Size<i32, Physical>,
    mode_size: Size<i32, Physical>,
    /// How the panel is mounted; see [`PanelTurn`].
    turn: Transform,
    transform: Transform,
    panel: Option<PanelTurn>,
    /// False while VT-switched away.
    active: bool,
    /// The main swapchain's flip in flight; see `App::give_up_lost_flips`.
    flip: Flip,
    /// Answered from the vblank that scans it out. Empty when no flip is pending.
    pending_presentation: Vec<PresentationFeedbackCallback>,
    /// wlr-screencopy readbacks queued last frame.
    wlr_readbacks: Vec<(
        smithay::backend::renderer::gles::GlesMapping,
        crate::wlr_screencopy::PendingCopy,
        smithay::utils::Time<Monotonic>,
    )>,
    refresh_mhz: i32,
    device_fd: DrmDeviceFd,
    connector: connector::Handle,
    /// `None` means blanking falls back to freezing the last frame.
    dpms_prop: Option<property::Handle>,
    crtc: crtc::Handle,
    /// Restored when a gamma client releases. `None` if the CRTC has no LUT.
    orig_gamma: Option<[Vec<u16>; 3]>,
    /// Declared last so it drops after the DrmDevice releases master; closing
    /// the seat first can wedge the handoff.
    _session: LibSeatSession,
}

/// The scene drawn offscreen, then put on the scanout buffer. For a panel
/// mounted sideways (Steam Deck), which scans out portrait but is held
/// landscape, the scene is drawn upright and turned. While supersampling for a
/// mirror the scene is larger than the panel and is scaled down; the mirrors
/// read it at full size.
struct PanelTurn {
    transform: Transform,
    mode_size: Size<i32, Physical>,
    scene: GlesTexture,
}

type PrimarySurface = GbmBufferedSurface<GbmAllocator<DrmDeviceFd>, FlipData>;

/// The main screen's swapchain on `crtc`: scanout buffers from the render
/// GPU, or the KMS device's where the display won't import those.
fn primary_surface(
    device: &mut DrmDevice,
    scanout_gbm: &GbmDevice<DrmDeviceFd>,
    kms_gbm: &GbmDevice<DrmDeviceFd>,
    renderer: &GlesRenderer,
    (crtc, mode, conn): (
        crtc::Handle,
        smithay::reexports::drm::control::Mode,
        connector::Handle,
    ),
) -> Result<PrimarySurface, Box<dyn std::error::Error>> {
    let flags = GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT;
    let formats = renderer.dmabuf_formats();
    let surface = device.create_surface(crtc, mode, &[conn])?;
    match GbmBufferedSurface::new(
        surface,
        GbmAllocator::new(scanout_gbm.clone(), flags),
        &[Fourcc::Argb8888, Fourcc::Xrgb8888],
        formats.clone(),
    ) {
        Ok(s) => Ok(s),
        Err(e) => {
            warn!("render-GPU scanout buffers rejected ({e}); falling back to the KMS device");
            let surface = device.create_surface(crtc, mode, &[conn])?;
            Ok(GbmBufferedSurface::new(
                surface,
                GbmAllocator::new(kms_gbm.clone(), flags),
                &[Fourcc::Argb8888, Fourcc::Xrgb8888],
                formats,
            )?)
        }
    }
}

fn is_builtin(device: &DrmDevice, conn: connector::Handle) -> bool {
    use smithay::reexports::drm::control::connector::Interface;
    device.get_connector(conn, false).is_ok_and(|c| {
        matches!(
            c.interface(),
            Interface::EmbeddedDisplayPort | Interface::LVDS | Interface::DSI
        )
    })
}

/// Per `drm_mode.h`.
const DPMS_ON: property::RawValue = 0;
const DPMS_OFF: property::RawValue = 3;

impl Drm {
    /// Allocates, resizes or drops the offscreen scene to match `output_size`.
    fn sync_offscreen(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        if self.turn == Transform::Normal && self.output_size == self.base_size {
            self.panel = None;
            return Ok(());
        }
        let want = self.output_size;
        if let Some(p) = &self.panel {
            let have = smithay::backend::renderer::Texture::size(&p.scene);
            if (have.w, have.h) == (want.w, want.h) {
                return Ok(());
            }
        }
        let scene = crate::capture::offscreen(
            &mut self.renderer,
            Fourcc::Xrgb8888,
            (want.w, want.h).into(),
        )
        .ok_or("offscreen scene: alloc failed")?;
        self.panel = Some(PanelTurn {
            transform: self.turn,
            mode_size: self.mode_size,
            scene,
        });
        Ok(())
    }

    /// Panel input (in the mode's pixels) to the shell's space.
    fn input_to_view(&self, x: f64, y: f64) -> (f32, f32) {
        let (vx, vy) = panel_to_view(self.turn, self.mode_size, x, y);
        let kx = self.output_size.w as f32 / self.base_size.w as f32;
        let ky = self.output_size.h as f32 / self.base_size.h as f32;
        (vx * kx, vy * ky)
    }

    fn set_connector_dpms(
        &self,
        conn: connector::Handle,
        prop: Option<property::Handle>,
        on: bool,
    ) {
        let Some(prop) = prop else { return };
        let value = if on { DPMS_ON } else { DPMS_OFF };
        if let Err(e) = self.device_fd.set_property(conn, prop, value) {
            warn!("set DPMS {}: {e}", if on { "on" } else { "off" });
        }
    }

    /// The connector called `name`, while it is connected.
    fn handle_of(&self, name: &str) -> Option<connector::Handle> {
        self.heads.iter().find(|(_, n)| n == name).map(|(h, _)| *h)
    }

    fn set_primary_dpms(&self, on: bool) {
        self.set_connector_dpms(self.connector, self.dpms_prop, on);
    }

    fn set_mirror_dpms(&mut self, on: bool) {
        for m in &self.mirrors {
            self.set_connector_dpms(m.connector, m.dpms, on);
        }
        for m in &mut self.mirrors {
            m.lit = on;
        }
    }

    /// Blanking the phone still leaves something needing frames. A mirror
    /// powered down for suspend doesn't count: its CRTC refuses flips.
    fn mirroring(&self) -> bool {
        self.mirrors.iter().any(|m| m.lit)
    }

    /// External when the main connector isn't a built-in panel, or something mirrors it.
    fn displays(&self) -> sc_status::Displays {
        if is_builtin(&self.device, self.connector) && !self.mirroring() {
            sc_status::Displays::BUILT_IN
        } else {
            sc_status::Displays::EXTERNAL
        }
    }
}

pub fn find_dpms_prop(
    device: &DrmDeviceFd,
    connector: connector::Handle,
) -> Option<property::Handle> {
    let props = device.get_properties(connector).ok()?;
    let handles: Vec<property::Handle> = props.as_props_and_values().0.to_vec();
    handles.into_iter().find(|handle| {
        device
            .get_property(*handle)
            .is_ok_and(|info| info.name().to_str() == Ok("DPMS"))
    })
}

/// The connector's `panel orientation`, mapped as wlroots does.
/// `SPRINGCHICK_PANEL_TRANSFORM` (`90`/`180`/`270`/`normal`) overrides it.
fn panel_transform(device: &DrmDeviceFd, connector: connector::Handle) -> Transform {
    if let Ok(v) = std::env::var("SPRINGCHICK_PANEL_TRANSFORM") {
        return match v.as_str() {
            "90" => Transform::_90,
            "180" => Transform::_180,
            "270" => Transform::_270,
            _ => Transform::Normal,
        };
    }
    let Ok(props) = device.get_properties(connector) else {
        return Transform::Normal;
    };
    let (handles, values) = props.as_props_and_values();
    let value = handles.iter().zip(values).find_map(|(h, v)| {
        device
            .get_property(*h)
            .is_ok_and(|info| info.name().to_str() == Ok("panel orientation"))
            .then_some(*v)
    });
    match value {
        Some(1) => Transform::_180,
        Some(2) => Transform::_90,
        Some(3) => Transform::_270,
        _ => Transform::Normal,
    }
}

/// Panel coordinates to the upright view: the inverse of the scanout turn.
fn panel_to_view(turn: Transform, mode: Size<i32, Physical>, x: f64, y: f64) -> (f32, f32) {
    let p = turn
        .invert()
        .transform_point_in(Point::<f64, Physical>::from((x, y)), &mode.to_f64());
    (p.x as f32, p.y as f32)
}

pub fn run_drm() {
    if let Err(e) = run() {
        error!("DRM backend error: {e}");
    }
}

/// Render nodes need no DRM master, so they can be opened without libseat.
fn open_render_node(
    path: &std::path::Path,
) -> Result<std::os::fd::OwnedFd, Box<dyn std::error::Error>> {
    use smithay::reexports::rustix::fs::{open, Mode};
    let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NONBLOCK;
    Ok(open(path, flags, Mode::empty())?)
}

/// A GPU that isn't the scanout device (on the FP5 the DECON has no 3D
/// engine, so EGL there is llvmpipe). `None` when the scanout device is the
/// only GPU.
fn pick_render_node(seat: &str, scanout: &DrmDeviceFd) -> Option<std::path::PathBuf> {
    let scanout_node = DrmNode::from_file(scanout).ok()?;
    for card in udev::all_gpus(seat).ok()? {
        let node = match DrmNode::from_path(&card) {
            Ok(n) => n,
            Err(_) => continue,
        };
        if node.dev_id() == scanout_node.dev_id() {
            continue;
        }
        if let Some(render) = node.dev_path_with_type(NodeType::Render) {
            return Some(render);
        }
    }
    None
}

/// Without a PCI boot_vga GPU, smithay's primary GPU is the first card, which
/// on SoCs is often render-only (MT6768: card0 panfrost, card1 mediatek-drm).
/// Then take the first card with connectors.
fn pick_scanout_gpu(seat: &str) -> std::io::Result<Option<std::path::PathBuf>> {
    let has_connectors = |card: &std::path::Path| {
        let Some(name) = card.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        let prefix = format!("{name}-");
        std::fs::read_dir("/sys/class/drm").is_ok_and(|entries| {
            entries
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        })
    };
    let primary = udev::primary_gpu(seat)?;
    if primary.as_deref().is_some_and(has_connectors) {
        return Ok(primary);
    }
    Ok(udev::all_gpus(seat)?
        .into_iter()
        .find(|c| has_connectors(c))
        .or(primary))
}

/// Retries: at login the greeter may still hold DRM master and logind
/// answers EPERM until the handover finishes. Aborting there drops the user
/// back to the greeter.
fn open_drm_node(
    session: &mut LibSeatSession,
    path: &std::path::Path,
) -> Result<std::os::fd::OwnedFd, Box<dyn std::error::Error>> {
    const MAX_ATTEMPTS: u32 = 20;
    const BACKOFF: Duration = Duration::from_millis(150);
    let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let mut attempt = 1;
    loop {
        match session.open(path, flags) {
            Ok(fd) => {
                if attempt > 1 {
                    info!(attempt, "DRM node opened after retrying session handover");
                }
                return Ok(fd);
            }
            Err(e) if attempt < MAX_ATTEMPTS => {
                warn!(attempt, error = %e, "DRM open failed; retrying (session handover in progress?)");
                std::thread::sleep(BACKOFF);
                attempt += 1;
            }
            Err(e) => return Err(format!("open DRM node after {attempt} attempts: {e}").into()),
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut event_loop: EventLoop<'static, App> = EventLoop::try_new()?;

    let (mut session, session_notifier) = LibSeatSession::new()?;
    let seat_name = session.seat();
    info!(seat = %seat_name, "libseat session acquired");

    // `SPRINGCHICK_DRM_CARD` names the card to scan out on, for a machine
    // whose screens hang off another than the one udev calls primary (the
    // VM check that drives vkms's screens while rendering on virtio-gpu).
    let gpu_path = match std::env::var_os("SPRINGCHICK_DRM_CARD") {
        Some(card) => std::path::PathBuf::from(card),
        None => pick_scanout_gpu(&seat_name)?.ok_or("no primary GPU found")?,
    };
    info!(path = ?gpu_path, "scanout GPU");

    let fd = open_drm_node(&mut session, &gpu_path)?;
    let device_fd = DrmDeviceFd::new(DeviceFd::from(fd));

    let (mut drm_device, drm_notifier) = DrmDevice::new(device_fd.clone(), true)?;
    let gbm = GbmDevice::new(device_fd.clone())?;

    let flags = GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT;
    let render_gbm = match pick_render_node(&seat_name, &device_fd) {
        Some(path) => {
            let rfd = open_render_node(&path)?;
            let rgbm = GbmDevice::new(DrmDeviceFd::new(DeviceFd::from(rfd)))?;
            // kms_swrast on a render node (a second virtio-gpu) can't make dumb
            // BOs, and llvmpipe can't import another device's (mesa >= 26.2).
            match rgbm.create_buffer_object::<()>(64, 64, Fourcc::Xrgb8888, flags) {
                Ok(_) => {
                    info!(?path, "render GPU");
                    rgbm
                }
                Err(e) => {
                    warn!(?path, "render node can't allocate scanout buffers ({e}); rendering on the scanout GPU");
                    gbm.clone()
                }
            }
        }
        None => {
            info!("no separate render node; rendering on the scanout GPU");
            gbm.clone()
        }
    };
    let render_node = DrmNode::from_file(&render_gbm).ok();
    // Scanout BOs from the render GPU: writeback into the KMS device's linear
    // write-combine dumb buffers runs ~3x slower.
    let scanout_gbm = render_gbm.clone();
    let egl_display = unsafe { EGLDisplay::new(render_gbm.clone())? };
    let egl_context = EGLContext::new(&egl_display)?;
    // One context on one thread needs none of smithay's per-texture fences,
    // and mesa turns each into a CPU wait on the GPU, several per frame.
    let caps = unsafe { GlesRenderer::supported_capabilities(&egl_context)? }
        .into_iter()
        .filter(|c| *c != Capability::Fencing);
    let mut renderer = unsafe { GlesRenderer::with_capabilities(egl_context, caps)? };
    let rounded_tex_shader = crate::render::compile_rounded_tex_shader(&mut renderer)?;
    let nv12_shader = crate::capture::compile_nv12_shader(&mut renderer)?;

    // Every screen comes on at start; the main one is the built-in, else
    // the first connector.
    let connected = crate::mirror::connected(&drm_device);
    let mut screens = sc_heads::Screens::default();
    screens.connect(connected.iter().map(|(_, h)| h.clone()).collect());
    let heads: Vec<(connector::Handle, String)> = connected
        .iter()
        .map(|(c, h)| (*c, h.name.clone()))
        .collect();
    let main_conn = screens
        .main()
        .and_then(|m| heads.iter().find(|(_, n)| *n == m.name).map(|(c, _)| *c));
    let (connector_handle, crtc_handle, mode) = find_output(&drm_device, main_conn)?;
    let (mw, mh) = mode.size();
    let mode_size: Size<i32, Physical> = (mw as i32, mh as i32).into();
    info!(w = mw, h = mh, "selected mode");
    let turn = if is_builtin(&drm_device, connector_handle) {
        panel_transform(&device_fd, connector_handle)
    } else {
        Transform::Normal
    };
    let output_size = turn.transform_size(mode_size);
    let panel = if turn == Transform::Normal {
        None
    } else {
        info!(?turn, "panel mounted sideways; turning the scene onto it");
        let size = (output_size.w, output_size.h).into();
        let scene = crate::capture::offscreen(&mut renderer, Fourcc::Xrgb8888, size)
            .ok_or("panel turn: offscreen alloc failed")?;
        Some(PanelTurn {
            transform: turn,
            mode_size,
            scene,
        })
    };

    // Not every display imports the render GPU's buffers; fall back rather than
    // leave a console-less phone dark.
    let gbm_surface = primary_surface(
        &mut drm_device,
        &scanout_gbm,
        &gbm,
        &renderer,
        (crtc_handle, mode, connector_handle),
    )?;

    let (display, listener, socket_name) = create_display()?;
    // Publish to systemd/dbus so user services (wvkbd) find our socket.
    crate::publish_wayland_display(&socket_name, true);
    let mut state = State::new(&display, socket_name, (output_size.w, output_size.h));
    state.screens = screens;
    state.perf_log = true;
    state.record_requests = Some(Vec::new());
    // Nothing else draws a cursor on bare KMS.
    state.cursor_overlay = true;

    // With render-on-demand the panel would keep scanning out a frozen frame at
    // the mode's rate; VRR lets it stretch the vblank.
    let gbm_surface = Some(gbm_surface);
    let Some(primary) = gbm_surface.as_ref() else {
        unreachable!("just made");
    };
    match primary.vrr_supported(connector_handle) {
        Ok(VrrSupport::NotSupported) => info!("connector does not support VRR"),
        Ok(support) => {
            info!(?support, want = state.vrr, "connector supports VRR");
            if state.vrr {
                // `RequiresModeset` only stages it; the modeset rides the first
                // `queue_buffer`.
                match primary.use_vrr(true) {
                    Ok(()) => info!("VRR enabled"),
                    Err(e) => warn!("enabling VRR failed: {e}"),
                }
            }
        }
        Err(e) => warn!("VRR probe failed: {e}"),
    }
    // The render node (panthor) is the main device, so clients allocate where
    // we import zero-copy. v4 feedback is required by wl-screenrec.
    let main_device = render_node.map(|n| n.dev_id());
    state.init_dmabuf_global(&display.handle(), renderer.dmabuf_formats(), main_device);

    // Bounds for synthetic input; the render scale can grow the view to this.
    let max = crate::render_scale::MAX;
    let (pw, ph) = state.panel_size;
    let debug_chan = crate::debug_input::spawn_listener((
        (f64::from(pw) * max).round() as i32,
        (f64::from(ph) * max).round() as i32,
    ));
    let catalog_dirty = crate::catalog_watch::spawn();

    // Recorders allocate capture buffers against this; shm-only without a node.
    if let Some(node) = render_node {
        let cap_node = node
            .node_with_type(NodeType::Render)
            .and_then(Result::ok)
            .unwrap_or(node);
        state.capture_formats = Some((cap_node, group_formats(renderer.dmabuf_formats())));
    }

    let dpms_prop = find_dpms_prop(&device_fd, connector_handle);
    if dpms_prop.is_none() {
        warn!("connector exposes no DPMS property; blanking will freeze, not power off");
    }

    let gamma_size = device_fd
        .get_crtc(crtc_handle)
        .map(|info| info.gamma_length())
        .unwrap_or(0);
    let orig_gamma = capture_gamma(&device_fd, crtc_handle, gamma_size);
    if gamma_size > 0 {
        state.gamma.size = gamma_size;
    } else {
        warn!("CRTC exposes no gamma LUT; gamma-control uploads will be ignored");
    }

    // Later hotplug is handled by the udev source.
    let mut mirrors = Vec::new();
    crate::mirror::refresh(
        &mut mirrors,
        &mut Vec::new(),
        &mut drm_device,
        &gbm,
        &renderer,
        (connector_handle, crtc_handle),
        &[],
    );

    let drm = Drm {
        _session: session,
        device: drm_device,
        gbm_surface,
        gbm,
        mirrors,
        mirrors_stale: false,
        refused_mirrors: Vec::new(),
        heads,
        refused_size: None,
        renderer,
        rounded_tex_shader,
        nv12_shader,
        render_gbm,
        recorder: None,
        output_size,
        base_size: output_size,
        mode_size,
        turn,
        // The GBM scanout buffer is Y-flipped vs winit's framebuffer, so apps
        // composite with Normal while Skia gets flip_y.
        transform: Transform::Normal,
        panel,
        active: true,
        flip: Flip::default(),
        pending_presentation: Vec::new(),
        wlr_readbacks: Vec::new(),
        refresh_mhz: mode_refresh_mhz(&mode),
        device_fd: device_fd.clone(),
        connector: connector_handle,
        dpms_prop,
        crtc: crtc_handle,
        orig_gamma,
    };
    // A blanked phone panel with a mirror isn't asleep; the key path needs this.
    state.external_display = drm.mirroring();
    state.rail_status.set_displays(Some(drm.displays()));

    // Dup before `display`/`listener` move into `app`, so client traffic can
    // wake the loop instead of being polled.
    let display_fd = display
        .as_fd()
        .try_clone_to_owned()
        .map_err(|e| format!("dup wayland display fd: {e}"))?;
    let listener_fd = listener
        .as_fd()
        .try_clone_to_owned()
        .map_err(|e| format!("dup wayland listener fd: {e}"))?;

    let pointing = state.pointers;
    let mut app = App {
        state,
        drm,
        display,
        listener,
        last_frame: Instant::now(),
        clock: Clock::new(),
        touch_devices: Vec::new(),
        keyboards: Vec::new(),
        pointers: Vec::new(),
        pointing,
        waking_button: None,
        fell_back: false,
    };

    event_loop
        .handle()
        .insert_source(drm_notifier, |event, meta, app| match event {
            DrmEvent::VBlank(crtc) => {
                let stamp = meta.as_ref().and_then(|m| match m.time {
                    DrmEventTime::Monotonic(time) => Some(time),
                    DrmEventTime::Realtime(_) => None,
                });
                // A mirror's vblank only releases its own buffer; mirrors follow the
                // primary.
                if crtc != app.drm.crtc {
                    if let Some(m) = app.drm.mirrors.iter_mut().find(|m| m.crtc == crtc) {
                        if !m.flip.is_stale(stamp) {
                            m.flip_landed();
                        }
                    } else {
                        warn!(?crtc, main = ?app.drm.crtc, "flip event for a CRTC that is neither main nor a mirror");
                    }
                    // Except while the phone is blanked: its CRTC issues no vblank, so the
                    // mirror's is the only clock.
                    if app.state.blank.is_blanked() && app.state.is_animating(Instant::now()) {
                        app.render();
                    }
                    return;
                }
                // The event of a flip already given up on.
                if app.drm.flip.is_stale(stamp) {
                    return;
                }
                // The swapchain knows its flip in flight; one since let go has none.
                match app.main_flip_landed() {
                    Landed::Ignored => return,
                    Landed::Shown => app.present_feedback(meta.take()),
                    Landed::Dropped => app.drop_frame(),
                }
                // Only re-prime while something changes, so a static screen lets the loop
                // stop (idle cost was ~60% of a core). `needs_render` re-arms it.
                if app.state.is_animating(Instant::now()) {
                    app.render();
                }
            }
            DrmEvent::Error(err) => warn!("DRM error: {err}"),
        })
        .map_err(|e| format!("insert drm source: {e}"))?;

    let mut libinput =
        Libinput::new_with_udev(LibinputSessionInterface::from(app.drm._session.clone()));
    libinput
        .udev_assign_seat(&seat_name)
        .map_err(|_| "libinput assign seat")?;
    let libinput_backend = LibinputInputBackend::new(libinput);
    event_loop
        .handle()
        .insert_source(libinput_backend, |event, _, app| {
            app.handle_input(event);
        })
        .map_err(|e| format!("insert libinput source: {e}"))?;

    // udev display hotplug on our GPU. The rescan is idempotent.
    let gpu_dev_id = device_fd.dev_id().ok();
    let udev_backend = udev::UdevBackend::new(&seat_name).map_err(|e| format!("udev: {e}"))?;
    event_loop
        .handle()
        .insert_source(udev_backend, move |event, _, app| {
            if let udev::UdevEvent::Changed { device_id } = event {
                if gpu_dev_id.is_some_and(|id| id != device_id) {
                    return;
                }
                // A real hotplug: a refused display may have come back properly.
                app.drm.refused_mirrors.clear();
                app.refresh_outputs();
            }
        })
        .map_err(|e| format!("insert udev source: {e}"))?;

    event_loop
        .handle()
        .insert_source(session_notifier, |event, _, app| match event {
            SessionEvent::PauseSession => {
                info!("session paused (VT switched away)");
                app.drm.active = false;
            }
            SessionEvent::ActivateSession => {
                info!("session activated (VT switched back)");
                app.drm.active = true;
                // Whatever was in flight when the VT went has landed or never will.
                app.forget_flip();
                app.forget_mirror_flips();
                if let Some(primary) = app.drm.gbm_surface.as_mut() {
                    primary.reset_buffers();
                }
                for m in &mut app.drm.mirrors {
                    m.surface.reset_buffers();
                }
                app.render();
            }
        })
        .map_err(|e| format!("insert session source: {e}"))?;

    // Client traffic, so an idle compositor sleeps.
    event_loop
        .handle()
        .insert_source(
            Generic::new(display_fd, Interest::READ, Mode::Level),
            |_, _, app: &mut App| {
                app.display.dispatch_clients(&mut app.state).ok();
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| format!("insert wayland display source: {e}"))?;

    event_loop
        .handle()
        .insert_source(
            Generic::new(listener_fd, Interest::READ, Mode::Level),
            |_, _, app: &mut App| {
                accept_client(&app.display, &app.listener);
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| format!("insert wayland listener source: {e}"))?;

    // Pre-suspend blanking; see `sleep`. Absent without logind.
    if let Some(sleep) = crate::sleep::spawn() {
        let acks = sleep.acks;
        event_loop
            .handle()
            .insert_source(sleep.events, move |event, _, app| {
                let calloop::channel::Event::Msg(event) = event else {
                    return;
                };
                match event {
                    crate::sleep::Event::AboutToSleep => {
                        // Blank here: the ack releases the inhibitor, so the commit must be done.
                        app.state.blank.set(true);
                        app.apply_blanking();
                        // Everything goes dark for suspend, external displays included.
                        app.drm.set_mirror_dpms(false);
                        app.forget_mirror_flips();
                        app.state.external_display = app.drm.mirroring();
                        let _ = acks.send(());
                    }
                    crate::sleep::Event::Resumed => app.resume_mirrors(),
                }
            })
            .map_err(|e| format!("insert sleep source: {e}"))?;
    }

    // What the Rex threads say, taken as each says it.
    if let Some(news) = app.state.rex.take_news() {
        event_loop
            .handle()
            .insert_source(news, |event, _, app| {
                if let calloop::channel::Event::Msg(news) = event {
                    app.state.rex_news(news);
                }
            })
            .map_err(|e| format!("insert rex news source: {e}"))?;
    }

    // What the tools say as the omnibar's providers, likewise.
    if let Some(news) = app.state.providers.take_news() {
        event_loop
            .handle()
            .insert_source(news, |event, _, app| {
                if let calloop::channel::Event::Msg(news) = event {
                    app.state.provider_news(news);
                }
            })
            .map_err(|e| format!("insert provider news source: {e}"))?;
    }

    // logind's lock requests: `loginctl lock-session`, and other programs'.
    event_loop
        .handle()
        .insert_source(crate::sleep::watch_lock(), |event, _, app| {
            if let calloop::channel::Event::Msg(()) = event {
                app.state.run_locker();
            }
        })
        .map_err(|e| format!("insert lock watch source: {e}"))?;

    // The main screen's remembered scale, and the heads for clients.
    if let Err(e) = app.reconcile_outputs() {
        warn!("screens at start: {e}");
    }
    info!("entering DRM frame loop");
    app.render();

    // READY pulls graphical-session.target active (Type=notify, BindsTo); the
    // portals and OSK wait on it. No-op without NOTIFY_SOCKET.
    if let Err(e) = sd_notify::notify(false, &[sd_notify::NotifyState::Ready]) {
        warn!(%e, "sd_notify READY failed");
    }

    // Tear down cleanly on SIGTERM/SIGINT. A SIGKILL mid-modeset can wedge the
    // msm DPU / Adreno GMU so the next compositor hard-resets the device.
    let signals =
        Signals::new(&[Signal::SIGTERM, Signal::SIGINT]).map_err(|e| format!("signals: {e}"))?;
    // Dispatched manually, so the stop needs its own flag.
    let running = Arc::new(AtomicBool::new(true));
    let stop = running.clone();
    event_loop
        .handle()
        .insert_source(signals, move |event, _, _app| {
            info!(signal = ?event.signal(), "termination signal; shutting down");
            stop.store(false, Ordering::Relaxed);
        })
        .map_err(|e| format!("insert signals source: {e}"))?;

    // Everything is an event source; the timeout only paces housekeeping. Tight
    // while animating (the render at the bottom primes frames when no flip is
    // in flight), 50ms idle to save battery. See `active_tick`.
    const ACTIVE_TIMEOUT: Duration = Duration::from_millis(2);
    const IDLE_TIMEOUT: Duration = Duration::from_millis(50);

    // This is the render thread.
    let mut uclamp = crate::uclamp::Uclamp::new(app.state.uclamp_min);
    let mut cpu_boost = crate::cpu_boost::CpuBoost::new(uclamp.adapts());
    let mut gpu_boost = crate::gpu_boost::GpuBoost::new(app.state.gpu_min_mhz);

    while running.load(Ordering::Relaxed) && app.state.running {
        let timeout = if active_tick(
            app.state.blank.is_blanked(),
            app.drm.mirroring(),
            app.state.is_animating(Instant::now()),
        ) {
            ACTIVE_TIMEOUT
        } else {
            IDLE_TIMEOUT
        };
        if let Err(e) = event_loop.dispatch(Some(timeout), &mut app) {
            error!("event loop dispatch error: {e}");
            break;
        }

        // A mirror that keeps refusing flips is dropped here, not mid-render.
        if app.drm.mirrors_stale {
            app.refresh_outputs();
        }
        // After hotplug and debug verbs, before anything lays out this tick.
        app.sync_render_scale(false);
        // Configurations clients applied, now that their requests are in.
        app.apply_output_configs();

        // Before housekeeping so a synthetic gesture lands this tick.
        if let Some(chan) = &debug_chan {
            crate::debug_input::drain(&mut app.state, chan);
        }
        app.sync_pointing();
        let requests = app.state.record_requests.as_mut().map(std::mem::take);
        for (cmd, reply) in requests.into_iter().flatten() {
            let _ = reply.send(app.record_cmd(cmd));
        }
        if crate::catalog_watch::take(&catalog_dirty) {
            app.state.reload_catalog();
        }
        // Long presses are polled here: page-flips stop on an idle screen.
        crate::keybinds::poll(&mut app.state);
        app.state.poll_notices();
        app.state.poll_rail_status();
        app.state.poll_launching();
        app.state.poll_rex();
        app.state.poll_providers();
        app.state.tick_freeze(Instant::now());
        app.state.drain_sensor();
        app.state.sync_keyboard_focus();
        app.state.refresh_foreign_toplevels();
        // An idle inhibitor (video) keeps the screen on and holds off client idle.
        let inhibited = app.state.is_idle_inhibited();
        if inhibited {
            // Keep the countdown fresh so it doesn't blank the moment the inhibitor goes.
            app.state.idle.activity(Instant::now());
        } else if app.state.idle.should_blank(Instant::now()) && !app.state.blank.is_blanked() {
            app.state.blank.toggle();
        }
        app.state.idle_notify.refresh(Instant::now(), inhibited);
        // Tell a wlr-output-power client about blanks it didn't cause.
        let blanked = app.state.blank.is_blanked();
        app.state.output_power.sync(blanked);
        app.apply_blanking();
        // A lock engaged while dark gets no frame to confirm from, and a
        // locker that died in the dark none to be missed in.
        if blanked && !app.drm.mirroring() {
            app.state.session_lock.confirm_dark();
            app.state.revive_locker();
        }
        app.apply_gamma();
        app.give_up_lost_flips();
        // Frames no vblank is priming. Raise the uclamp and GPU floors before
        // rendering so the first frame of a touch benefits.
        let now = Instant::now();
        let drawing = app.state.is_animating(now);
        if let (Some((dt, interval)), Ok(mhz @ 1..)) = (
            app.state.last_frame_dt.take(),
            u64::try_from(app.drm.refresh_mhz),
        ) {
            uclamp.observe(dt, interval, Duration::from_nanos(1_000_000_000_000 / mhz));
        }
        // Dark, `render` never settles the animations, so `drawing` alone
        // would hold the floors until the panel is back.
        let boosting = active_tick(blanked, app.drm.mirroring(), drawing);
        uclamp.update(boosting, now);
        let (level, levels) = uclamp.boost();
        cpu_boost.set(level, levels);
        gpu_boost.update(boosting, now);
        if drawing {
            app.render();
        }

        // Flush last: the render emits frame callbacks and housekeeping emits
        // configures; flushing earlier stalls clients until the next wake.
        app.display.flush_clients().ok();
    }

    // Drop order: renderer, surface, DrmDevice (master), then the seat.
    app.shutdown();

    Ok(())
}

/// Whether a touchscreen reaches the screen shown on; see `App::touch_shown`.
fn touch_reaches(screens: &sc_heads::Screens) -> bool {
    screens.main().is_none_or(|m| m.builtin) || !screens.heads().iter().any(|h| h.builtin)
}

/// One warning per run of failures; the frame loop would otherwise log each one.
fn note_mirror_failure(
    connector: connector::Handle,
    verdict: crate::mirror::Verdict,
    what: &str,
    e: &dyn std::fmt::Display,
) {
    use crate::mirror::Verdict;
    match verdict {
        Verdict::Failing => warn!(?connector, "mirror {what} failed: {e}"),
        Verdict::GiveUp => warn!(
            ?connector,
            failures = crate::mirror::GIVE_UP_AFTER,
            "mirror {what} still failing; dropping it: {e}"
        ),
        Verdict::Fine | Verdict::StillFailing => {}
    }
}

/// Dark with no mirror: nothing can be shown, and `render` returns before
/// `advance_frame`, so unsettled animations would pin the tight timeout.
fn active_tick(blanked: bool, mirroring: bool, animating: bool) -> bool {
    animating && (!blanked || mirroring)
}

struct App {
    state: State,
    drm: Drm,
    display: Display<State>,
    listener: ListeningSocket,
    last_frame: Instant,
    clock: Clock<Monotonic>,
    touch_devices: Vec<Device>,
    keyboards: Vec<Device>,
    pointers: Vec<Device>,
    /// What `pointers` were last told, to notice a reload.
    pointing: sc_config::Pointers,
    waking_button: Option<u32>,
    /// The screen asked for wouldn't light, so the last `reconcile_outputs` lit another.
    fell_back: bool,
}

/// Bluetooth, or USB on a port firmware doesn't call `fixed` (the Deck's
/// built-in controller is on a fixed one).
fn is_external(device: &Device) -> bool {
    let Ok(dev) = std::fs::canonicalize(format!("/sys/class/input/{}/device", device.sysname()))
    else {
        return false;
    };
    match std::fs::read_to_string(dev.join("id/bustype"))
        .as_deref()
        .map(str::trim)
    {
        Ok("0005") => true,
        Ok("0003") => dev
            .ancestors()
            .find_map(|p| std::fs::read_to_string(p.join("removable")).ok())
            .is_some_and(|r| r.trim() != "fixed"),
        _ => false,
    }
}

/// Only touchpads report tap fingers; anything else that points is a mouse.
fn apply_pointing(device: &mut Device, pointers: sc_config::Pointers) {
    let want = pointers.of(device.config_tap_finger_count() > 0);
    if device.config_scroll_has_natural_scroll() {
        if let Err(e) = device.config_scroll_set_natural_scroll_enabled(want.natural_scroll) {
            warn!("natural scroll on {}: {e:?}", device.name());
        }
    }
    if device.config_left_handed_is_available() {
        if let Err(e) = device.config_left_handed_set(want.left_handed) {
            warn!("left-handed on {}: {e:?}", device.name());
        }
    }
}

impl App {
    /// Hand over a sane device: panel on, original gamma. Master and seat are
    /// released as `App` drops.
    fn shutdown(&mut self) {
        self.stop_recording();
        info!("restoring DRM state for clean handoff");
        self.drm.set_primary_dpms(true);
        self.drm.set_mirror_dpms(true);
        if let Some([r, g, b]) = &self.drm.orig_gamma {
            if let Err(e) = self.drm.device_fd.set_gamma(self.drm.crtc, r, g, b) {
                warn!("restore gamma on shutdown: {e}");
            }
        }
    }

    fn handle_input(&mut self, event: InputEvent<LibinputInputBackend>) {
        // Prime a render for the next wake.
        self.state.needs_render = true;
        let now = Instant::now();
        self.state.idle.activity(now);
        self.state.idle_notify.activity(now);
        let (w, h) = (self.drm.mode_size.w, self.drm.mode_size.h);
        self.track_keyboards(&event);
        if self.pointer_woke_panel(&event) {
            return;
        }
        match event {
            // The built-in touchscreen is the built-in panel's: while that
            // isn't the screen shown on, it drives nothing.
            InputEvent::TouchDown { .. }
            | InputEvent::TouchMotion { .. }
            | InputEvent::TouchUp { .. }
            | InputEvent::TouchFrame { .. }
            | InputEvent::TouchCancel { .. }
                if !self.touch_shown() => {}
            InputEvent::TouchDown { event } => {
                use smithay::backend::input::{Event as _, TouchEvent as _};
                let (x, y) = self
                    .drm
                    .input_to_view(event.x_transformed(w), event.y_transformed(h));
                let slot = event.slot();
                crate::touch::down(&mut self.state, x, y, slot, event.time());
            }
            InputEvent::TouchMotion { event } => {
                use smithay::backend::input::{Event as _, TouchEvent as _};
                let (x, y) = self
                    .drm
                    .input_to_view(event.x_transformed(w), event.y_transformed(h));
                let slot = event.slot();
                crate::touch::motion(&mut self.state, x, y, slot, event.time());
            }
            InputEvent::TouchUp { event } => {
                use smithay::backend::input::{Event as _, TouchEvent as _};
                let slot = event.slot();
                crate::touch::up(&mut self.state, slot, event.time());
            }
            // The client's `wl_touch.frame` follows libinput's frame event.
            InputEvent::TouchFrame { .. } => {
                crate::touch::frame(&mut self.state);
            }
            // Palm rejection can drop a sequence with no `up`; see `touch::cancel`.
            InputEvent::TouchCancel { .. } => {
                crate::touch::cancel(&mut self.state);
            }
            InputEvent::Keyboard { event } => {
                crate::keybinds::on_key_event(
                    &mut self.state,
                    event.key_code(),
                    event.state(),
                    event.time(),
                );
            }
            InputEvent::PointerButton { event } => {
                let pressed = event.state() == ButtonState::Pressed;
                debug!(
                    target: "springchick::debug",
                    "pointer button: code={} pressed={}",
                    event.button_code(),
                    pressed
                );
                crate::touch::pointer_button(
                    &mut self.state,
                    pressed,
                    event.button_code(),
                    event.time(),
                );
            }
            InputEvent::PointerMotionAbsolute { event } => {
                let (x, y) = self
                    .drm
                    .input_to_view(event.x_transformed(w), event.y_transformed(h));
                trace!(target: "springchick::debug", "pointer motion: abs x={x} y={y}");
                crate::touch::pointer_motion(&mut self.state, x, y, event.time());
            }
            InputEvent::PointerMotion { event } => {
                // Device units are panel pixels; keep the speed when the shell renders finer.
                let d = event.delta();
                let k = self.state.render_scale;
                let d =
                    smithay::utils::Point::<f64, smithay::utils::Logical>::from((d.x * k, d.y * k));
                trace!(target: "springchick::debug", "pointer motion: dx={} dy={}", d.x, d.y);
                crate::touch::pointer_motion_relative(&mut self.state, d.x, d.y, event.time());
            }
            InputEvent::PointerAxis { event } => {
                crate::touch::pointer_axis_event::<LibinputInputBackend, _>(
                    &mut self.state,
                    &event,
                    event.time(),
                );
            }
            InputEvent::GestureHoldBegin { event } => {
                use smithay::backend::input::GestureBeginEvent as _;
                crate::touch::pointer_hold_begin(&mut self.state, event.fingers(), event.time());
            }
            InputEvent::GestureHoldEnd { event } => {
                use smithay::backend::input::GestureEndEvent as _;
                crate::touch::pointer_hold_end(&mut self.state, event.cancelled(), event.time());
            }
            InputEvent::GestureSwipeBegin { event } => {
                use smithay::backend::input::GestureBeginEvent as _;
                use smithay::reexports::input::event::gesture::GestureEventTrait;
                self.state
                    .swipe_begin(event.fingers(), GestureEventTrait::time(&event));
            }
            InputEvent::GestureSwipeUpdate { event } => {
                use smithay::reexports::input::event::gesture::{
                    GestureEventCoordinates as _, GestureEventTrait,
                };
                let time = GestureEventTrait::time(&event);
                self.state
                    .swipe_update(event.dx_unaccelerated(), event.dy_unaccelerated(), time);
            }
            InputEvent::GestureSwipeEnd { event } => {
                use smithay::backend::input::GestureEndEvent as _;
                use smithay::reexports::input::event::gesture::GestureEventTrait;
                self.state
                    .swipe_end(event.cancelled(), GestureEventTrait::time(&event));
            }
            InputEvent::DeviceAdded { device }
                if device.has_capability(DeviceCapability::Touch) =>
            {
                self.touch_devices.push(device);
            }
            InputEvent::SwitchToggle { event } => {
                use smithay::backend::input::{Switch, SwitchState, SwitchToggleEvent as Toggle};
                if Toggle::switch(&event) == Some(Switch::Lid) {
                    self.set_lid(Toggle::state(&event) == SwitchState::On);
                }
            }
            InputEvent::DeviceRemoved { device } => {
                self.touch_devices.retain(|d| *d != device);
                self.pointers.retain(|d| *d != device);
            }
            // A tablet's left-handed setting turns it around; leave those be.
            InputEvent::DeviceAdded { mut device }
                if device.has_capability(DeviceCapability::Pointer) =>
            {
                apply_pointing(&mut device, self.state.pointers);
                self.pointers.push(device);
            }
            _ => {}
        }
    }

    /// `[main]`'s pointing options after a reload, on the devices already here.
    fn sync_pointing(&mut self) {
        if self.pointing == self.state.pointers {
            return;
        }
        self.pointing = self.state.pointers;
        for d in &mut self.pointers {
            apply_pointing(d, self.pointing);
        }
    }

    /// Like `Blank::on_key_press`, for touchpads; the waking event is dropped.
    fn pointer_woke_panel(&mut self, event: &InputEvent<LibinputInputBackend>) -> bool {
        if let InputEvent::PointerButton { event } = event {
            if event.state() == ButtonState::Released
                && self.waking_button == Some(event.button_code())
            {
                self.waking_button = None;
                return true;
            }
        }
        if !self.state.blank.is_blanked() || !self.state.hw_keyboard || self.state.external_display
        {
            return false;
        }
        match event {
            InputEvent::PointerButton { event } if event.state() == ButtonState::Pressed => {
                self.waking_button = Some(event.button_code());
            }
            InputEvent::PointerMotion { .. }
            | InputEvent::PointerMotionAbsolute { .. }
            | InputEvent::PointerAxis { .. } => {}
            // Resting fingers aren't a wish to see; moving them wakes.
            InputEvent::GestureHoldBegin { .. } | InputEvent::GestureHoldEnd { .. } => return true,
            _ => return false,
        }
        info!("pointer woke the panel");
        self.state.blank.set(false);
        true
    }

    /// Built-in controllers and virtual devices (Steam Deck: i8042, lizard
    /// mode, uinput) claim full keymaps, so only external ones count on sight;
    /// anything else once it types a letter, except our own on-screen keyboard.
    fn track_keyboards(&mut self, event: &InputEvent<LibinputInputBackend>) {
        const KEY_A: u32 = 30;
        let is_letter = |evdev: u32| matches!(evdev, 16..=25 | 30..=38 | 44..=50);
        match event {
            InputEvent::DeviceAdded { device }
                if is_external(device)
                    && device.has_capability(DeviceCapability::Keyboard)
                    && device.keyboard_has_key(KEY_A) == Ok(true) =>
            {
                self.keyboards.push(device.clone());
            }
            InputEvent::Keyboard { event }
                if is_letter(event.key_code().raw() - 8)
                    && event.device().name() != sc_config::OSK_DEVICE_NAME
                    && !self.keyboards.contains(&event.device()) =>
            {
                self.keyboards.push(event.device());
            }
            InputEvent::DeviceRemoved { device } => self.keyboards.retain(|d| d != device),
            _ => return,
        }
        self.state.set_hw_keyboard(!self.keyboards.is_empty());
    }

    /// DPMS off/on; without DPMS we can only stop flipping.
    fn apply_blanking(&mut self) {
        let Some(blanked) = self.state.blank.take_change() else {
            return;
        };
        // A dark panel can't act on orientation; drop the claim.
        self.state.sync_sensor_claim();
        // Disabling closes the evdev fd; libinput cancels any touch in flight.
        let mode = if blanked {
            SendEventsMode::DISABLED
        } else {
            SendEventsMode::ENABLED
        };
        for d in &mut self.touch_devices {
            if let Err(e) = d.config_send_events_set_mode(mode) {
                warn!("send-events on {}: {e:?}", d.name());
            }
        }
        if blanked {
            if self.state.lock_on_blank {
                self.state.run_locker();
                // logind too: a locker that is up goes back to its first
                // screen, and whatever else follows the session hears of it.
                crate::sleep::lock_session();
            }
            self.stop_recording();
            // External displays keep power and frames while the phone panel sleeps.
            let mirroring = self.drm.mirroring();
            info!(mirroring, "blanking panel");
            // A flip in flight as its CRTC goes off may never report: take it
            // first, and retire what is left once the CRTC is dark.
            self.drain_flips();
            self.drm.set_primary_dpms(false);
            self.forget_flip();
            if mirroring {
                // Mirrors' vblanks become the clock; prime the first.
                self.render();
            } else {
                // No frames while dark, so a slide-out would hold the client's buffer.
                self.state.layers.end_slides();
                self.drm.set_mirror_dpms(false);
                self.forget_mirror_flips();
                // Drop GPU texture and dmabuf import caches while dark; they're rebuilt on
                // the first frame after unblanking.
                if let Err(err) = self.drm.renderer.invalidate_caches() {
                    warn!("invalidate_caches on blank failed: {err}");
                }
            }
        } else {
            info!("unblanking panel");
            self.drm.set_primary_dpms(true);
            self.drm.set_mirror_dpms(true);
            if let Some(primary) = self.drm.gbm_surface.as_mut() {
                primary.reset_buffers();
            }
            for m in &mut self.drm.mirrors {
                m.surface.reset_buffers();
            }
            self.render();
        }
    }

    /// `Reset` restores the startup ramp.
    fn apply_gamma(&mut self) {
        let Some(update) = self.state.gamma.take_pending() else {
            return;
        };
        let crtc = self.drm.crtc;
        let res = match &update {
            crate::gamma_control::GammaUpdate::Set([r, g, b]) => {
                self.drm.device_fd.set_gamma(crtc, r, g, b)
            }
            crate::gamma_control::GammaUpdate::Reset => match &self.drm.orig_gamma {
                Some([r, g, b]) => self.drm.device_fd.set_gamma(crtc, r, g, b),
                None => Ok(()),
            },
        };
        if let Err(e) = res {
            warn!("set_gamma failed: {e}");
        }
    }

    /// A fence the KMS commit can wait on instead of the CPU. `None` falls back
    /// to glFinish.
    fn frame_fence(&mut self) -> Option<SyncPoint> {
        if !self
            .drm
            .renderer
            .capabilities()
            .contains(&Capability::ExportFence)
        {
            return None;
        }
        let fence = EGLFence::create(self.drm.renderer.egl_context().display()).ok()?;
        // The fence only signals once the commands ahead of it reach the hardware.
        self.state.skia.flush_gpu();
        Some(SyncPoint::from(fence))
    }

    fn render(&mut self) {
        if !self.drm.active || self.drm.flip.in_flight() {
            return;
        }
        // Blanked with no mirror: no target, no frame.
        if self.state.blank.is_blanked() {
            // No primary flip to rate-limit while dark; if every mirror is still
            // waiting, the frame would be dropped anyway.
            if !self
                .drm
                .mirrors
                .iter()
                .any(|m| m.lit && !m.flip.in_flight())
            {
                // Clear the request, or `is_animating` pins the loop at 2ms while dark.
                self.state.needs_render = false;
                return;
            }
        }
        // A commit after this point re-sets the flag and gets its own render.
        self.state.needs_render = false;
        let frame_start = Instant::now();
        let frame_time = self.clock.now();

        // Clamped so a stall can't fling the springs.
        let dt = self.last_frame.elapsed().as_secs_f32().min(1.0 / 30.0);
        self.last_frame = Instant::now();
        let prep = self.state.advance_frame(dt);

        // `draw_scene` narrows only when nothing but the app surface was drawn.
        // ponytail: a turned panel always flips full damage.
        let report_partial = self.drm.panel.is_none()
            && prep.scene.window_covers_screen()
            && prep.app_surface.is_some();

        let Some(primary) = self.drm.gbm_surface.as_mut() else {
            return;
        };
        let (mut dmabuf, _age) = match primary.next_buffer() {
            Ok(b) => b,
            Err(e) => {
                warn!("next_buffer failed: {e}");
                return;
            }
        };
        // GlesTexture is a refcounted handle; the clone frees `self` for the draw.
        let scene = self.drm.panel.as_ref().map(|p| p.scene.clone());
        let mut target = scene.clone();
        let drawn = {
            let framebuffer = match &mut target {
                Some(tex) => self.drm.renderer.bind(tex),
                None => self.drm.renderer.bind(&mut dmabuf),
            };
            let mut framebuffer = match framebuffer {
                Ok(fb) => fb,
                Err(e) => {
                    warn!("renderer.bind failed: {e}");
                    return;
                }
            };
            self.draw_scene_into(&mut framebuffer, &prep, report_partial)
        };
        let Some((mut flip_damage, presented)) = drawn else {
            return;
        };
        if let (Some(panel), Some(tex)) = (&self.drm.panel, &scene) {
            let (turn, mode, src) = (panel.transform, panel.mode_size, self.drm.output_size);
            if let Err(e) =
                turn_onto_panel(&mut self.drm.renderer, &mut dmabuf, tex, src, turn, mode)
            {
                warn!("panel turn failed: {e}");
                crate::presentation::discard(presented);
                return;
            }
            flip_damage = vec![Rectangle::from_size(mode)];
        }

        // An exportable fence goes to the atomic commit as IN_FENCE_FD so the
        // display controller waits; glFinish is the fallback and stalls the CPU.
        let sync = self.frame_fence();
        if sync.is_none() {
            self.state.skia.finish_gpu();
        }

        // Skipped while blanked with a mirror: the primary CRTC is off, a flip
        // would error. `next_buffer` keeps returning this un-queued slot, which the
        // mirrors read.
        if self.state.blank.is_blanked() {
            debug!(target: "springchick::debug", "mirror-only frame (panel blanked)");
            // Panel off: no vblank to time this frame.
            crate::presentation::discard(presented);
        } else {
            // `next_buffer` above came from this swapchain, so it is there.
            let Some(primary) = self.drm.gbm_surface.as_mut() else {
                unreachable!("a frame was drawn into the main swapchain");
            };
            match primary.queue_buffer(sync, Some(flip_damage), ()) {
                Ok(()) => {
                    self.drm.flip.queued(Instant::now());
                    // Anything still held from an earlier frame never got a vblank (refused
                    // flip, VT switch); discard it so clients stop waiting.
                    let stale = std::mem::replace(&mut self.drm.pending_presentation, presented);
                    crate::presentation::discard(stale);
                }
                Err(e) => {
                    warn!("queue_buffer failed: {e}");
                    crate::presentation::discard(presented);
                }
            }
        }

        // After the primary flip is queued, so a mirror can't delay the phone.
        self.present_mirrors(&dmabuf, scene.as_ref());

        self.state.record_and_log_frame(frame_start);

        // A turned view is drawn sideways, so its captures re-render upright.
        let drawn = (!self.state.view_rotation().swaps_axes()).then(|| match scene {
            Some(tex) => FrameSrc::Tex(tex),
            None => FrameSrc::Buf(dmabuf),
        });
        self.record_frame(drawn.as_ref(), frame_time);
        self.capture_pending_frames(&prep, drawn.as_ref());
        self.wlr_capture_pending_frames(&prep, drawn.as_ref());
        self.take_screenshot(&prep);
    }

    fn record_cmd(&mut self, cmd: Option<(String, f64)>) -> String {
        let stopped = self
            .drm
            .recorder
            .take()
            .map(crate::record::Recorder::finish);
        let Some((path, scale)) = cmd else {
            return match stopped {
                Some(stats) => format!("ok {stats}\n"),
                None => "err not recording\n".into(),
            };
        };
        if self.state.blank.is_blanked() || self.state.view_rotation().swaps_axes() {
            return "err screen is dark or turned\n".into();
        }
        // ponytail: no fence, no recording; a glFinish per frame is the fallback if a GPU needs it.
        let caps = self.drm.renderer.capabilities();
        if !caps.contains(&Capability::ExportFence) {
            return "err GPU exports no fences\n".into();
        }
        let out = self.drm.output_size;
        let size = crate::record::record_size((out.w, out.h), scale);
        let fps = (self.drm.refresh_mhz / 1000).max(1) as u32;
        match crate::record::Recorder::start(&self.drm.render_gbm, &path, size, fps) {
            Ok(rec) => {
                let answer = format!("ok {}x{} {}\n", rec.size.0, rec.size.1, rec.device);
                self.drm.recorder = Some(rec);
                // The stream opens on what is showing.
                self.state.needs_render = true;
                answer
            }
            Err(e) => format!("err {e}\n"),
        }
    }

    fn stop_recording(&mut self) {
        if let Some(rec) = self.drm.recorder.take() {
            info!("recording stopped: {}", rec.finish());
        }
    }

    /// Converts the frame into a free buffer pair and hands it to the encoder
    /// thread. Never waits: with every pair busy the frame is dropped.
    fn record_frame(&mut self, drawn: Option<&FrameSrc>, time: smithay::utils::Time<Monotonic>) {
        let Some(mut rec) = self.drm.recorder.take() else {
            return;
        };
        let start = Instant::now();
        let renderer = &mut self.drm.renderer;
        let src = match drawn {
            Some(FrameSrc::Tex(t)) => t.clone(),
            Some(FrameSrc::Buf(b)) => match renderer.import_dmabuf(b, None) {
                Ok(t) => t,
                Err(e) => {
                    warn!("record: scanout import failed: {e}");
                    self.drm.recorder = Some(rec);
                    return;
                }
            },
            // A turned view changes the frame's shape; the stream ends here.
            None => {
                info!("recording stopped by rotation: {}", rec.finish());
                return;
            }
        };
        let (w, h) = (rec.size.0 as i32, rec.size.1 as i32);
        if let Some((index, y, c)) = rec.acquire() {
            let shader = &self.drm.nv12_shader;
            let drew = crate::capture::nv12_plane(renderer, shader, &src, y, (w, h).into(), false)
                .and_then(|()| {
                    let half = (w / 2, h / 2).into();
                    crate::capture::nv12_plane(renderer, shader, &src, c, half, true)
                });
            match (drew, self.frame_fence().and_then(|s| s.export())) {
                (Ok(()), Some(fence)) => {
                    let ns = Duration::from(time).as_nanos() as u64;
                    rec.submit(index, ns, fence);
                }
                (drew, _) => {
                    rec.abandon(index);
                    let why = drew.err().map_or("no fence".into(), |e| e.to_string());
                    warn!(
                        "recording stopped, frame not converted ({why}): {}",
                        rec.finish()
                    );
                    return;
                }
            }
        }
        trace!(
            target: "springchick::perf",
            "record ms={:.2}",
            start.elapsed().as_secs_f64() * 1000.0
        );
        self.drm.recorder = Some(rec);
    }

    fn take_screenshot(&mut self, prep: &crate::FramePrep) {
        let Some(pending) = self.state.screenshot_due(prep) else {
            return;
        };
        let fourcc = smithay::backend::allocator::Fourcc::Xrgb8888;
        let Some((mut tex, size)) = self.capture_scene(prep, fourcc) else {
            return;
        };
        let Some(src) = crate::screenshot::capture_rect(pending.region, size) else {
            return;
        };
        let pixels = match self.drm.renderer.bind(&mut tex) {
            Ok(fb) => crate::capture::readback_rgba(&mut self.drm.renderer, &fb, src),
            Err(e) => {
                warn!("screenshot: readback bind failed: {e}");
                return;
            }
        };
        if let Some(pixels) = pixels {
            crate::screenshot::to_clipboard(&mut self.state, &pixels, src.size, pending);
        }
    }

    /// All mirrors draw, fence once, then flip; one still waiting skips the
    /// frame. The app rotation is undone for the external panel.
    /// `scene` is the upright frame when the panel is turned.
    fn present_mirrors(&mut self, scanout: &Dmabuf, scene: Option<&GlesTexture>) {
        if self.drm.mirrors.is_empty() {
            return;
        }
        let imported;
        let src = match scene {
            Some(tex) => tex,
            None => match self.drm.renderer.import_dmabuf(scanout, None) {
                Ok(tex) => {
                    imported = tex;
                    &imported
                }
                Err(e) => {
                    warn!("mirror import failed: {e}");
                    return;
                }
            },
        };
        let size = self.drm.output_size;
        let rotation = self.state.view_rotation();
        let mut drawn = false;
        let mut ready = vec![false; self.drm.mirrors.len()];
        for (i, m) in self.drm.mirrors.iter_mut().enumerate() {
            if m.flip.in_flight() || !m.lit {
                continue;
            }
            match m.render_into(&mut self.drm.renderer, src, size, rotation) {
                Ok(()) => {
                    ready[i] = true;
                    drawn = true;
                }
                Err(e) => {
                    let verdict = m.health.record(false);
                    note_mirror_failure(m.connector, verdict, "render", &*e);
                    self.drm.mirrors_stale |= verdict == crate::mirror::Verdict::GiveUp;
                }
            }
        }
        if !drawn {
            return;
        }
        let sync = self.frame_fence();
        if sync.is_none() {
            self.state.skia.finish_gpu();
        }
        for (m, ready) in self.drm.mirrors.iter_mut().zip(ready) {
            if !ready {
                continue;
            }
            match m.queue(sync.clone()) {
                Ok(()) => {
                    if m.health != Default::default() {
                        info!(connector = ?m.connector, "external display accepting frames again");
                    }
                    m.health.record(true);
                }
                Err(e) => {
                    let verdict = m.health.record(false);
                    note_mirror_failure(m.connector, verdict, "queue_buffer", &*e);
                    self.drm.mirrors_stale |= verdict == crate::mirror::Verdict::GiveUp;
                }
            }
        }
    }

    /// Renders finer than the panel while a larger mirror is attached (or a
    /// debug verb forces it), so the mirror gets its pixels 1:1.
    fn sync_render_scale(&mut self, force: bool) {
        let base = (self.drm.base_size.w, self.drm.base_size.h);
        let want = self.state.forced_render_scale.unwrap_or_else(|| {
            crate::render_scale::for_mirrors(
                base,
                self.drm.mirrors.iter().map(|m| (m.size.w, m.size.h)),
            )
        });
        let r = crate::render_scale::resolve(self.state.base_dpi, base, want);
        let current =
            r.size == (self.drm.output_size.w, self.drm.output_size.h) && r.dpi == self.state.dpi;
        if !force && (current || self.drm.refused_size == Some(r.size)) {
            return;
        }
        let before = self.drm.output_size;
        self.drm.output_size = r.size.into();
        if let Err(e) = self.drm.sync_offscreen() {
            warn!("render scale {:.3}: {e}; staying at {before:?}", r.scale);
            self.drm.output_size = before;
            // Don't retry every tick; a different size gets a fresh try.
            self.drm.refused_size = Some(r.size);
            return;
        }
        info!(
            scale = r.scale,
            dpi = r.dpi,
            w = r.size.0,
            h = r.size.1,
            "render scale"
        );
        self.state.set_render_scale(r);
        self.state.needs_render = true;
    }

    /// Back from suspend: the mirrors were powered down for it, and a display
    /// unplugged while asleep may have left no hotplug behind. Rescan, then
    /// light whatever is still there; the phone panel stays as it was.
    fn resume_mirrors(&mut self) {
        info!("resumed; rescanning external displays");
        for m in &mut self.drm.mirrors {
            m.surface.reset_buffers();
        }
        self.refresh_outputs();
        self.drm.set_mirror_dpms(true);
        self.state.external_display = self.drm.mirroring();
        self.state.needs_render = true;
        self.render();
    }

    /// Uses the kernel's timestamp and sequence when they're on a monotonic
    /// clock (flagged `HW_CLOCK`/`HW_COMPLETION`); otherwise reads our clock and
    /// drops the hardware flags.
    fn present_feedback(&mut self, meta: Option<DrmEventMetadata>) {
        let callbacks = std::mem::take(&mut self.drm.pending_presentation);
        if callbacks.is_empty() {
            return;
        }
        let hw_time = meta.and_then(|m| match m.time {
            DrmEventTime::Monotonic(time) => Some((time, m.sequence)),
            DrmEventTime::Realtime(_) => None,
        });
        let (time, seq, flags) = match hw_time {
            Some((time, sequence)) => (
                time,
                u64::from(sequence),
                wp_presentation_feedback::Kind::Vsync
                    | wp_presentation_feedback::Kind::HwClock
                    | wp_presentation_feedback::Kind::HwCompletion,
            ),
            None => (
                self.clock.now().into(),
                0,
                wp_presentation_feedback::Kind::Vsync,
            ),
        };
        crate::presentation::present(
            callbacks,
            &self.state.output,
            time,
            crate::presentation::refresh_from_mhz(self.drm.refresh_mhz),
            seq,
            flags,
        );
    }

    /// Re-reads what is plugged in after hotplug, and makes the screens so.
    fn refresh_outputs(&mut self) {
        self.drm.mirrors_stale = false;
        let connected = crate::mirror::connected(&self.drm.device);
        self.drm.heads = connected
            .iter()
            .map(|(c, h)| (*c, h.name.clone()))
            .collect();
        let heads = connected.into_iter().map(|(_, h)| h).collect();
        if let Some(rescued) = self.state.screens.connect(heads) {
            info!(
                gone = rescued.gone,
                back = rescued.back,
                "the only screen on was unplugged"
            );
        }
        if let Err(e) = self.reconcile_outputs() {
            warn!("screens after hotplug: {e}");
        }
    }

    /// Whether a touchscreen reaches the screen shown on: the built-in
    /// panel's is mapped onto it while it is main, and a computer with no
    /// built-in panel has only touchscreens of its monitors.
    fn touch_shown(&self) -> bool {
        touch_reaches(&self.state.screens)
    }

    /// The main swapchain's answer to a flip event on its CRTC.
    fn main_flip_landed(&mut self) -> Landed {
        let answer = self.drm.gbm_surface.as_mut().map(|s| s.frame_submitted());
        let said = match &answer {
            Some(answer) => Said::of(answer),
            None => Said::Nothing,
        };
        if let Some(Err(e)) = &answer {
            warn!("frame_submitted error: {e}");
        }
        self.drm.flip.landed(said)
    }

    /// The last frame queued never reached the screen.
    fn drop_frame(&mut self) {
        crate::presentation::discard(std::mem::take(&mut self.drm.pending_presentation));
        self.state.needs_render = true;
    }

    /// Retires the main flip in flight without its event: it is lost, or its
    /// CRTC has been off or away since.
    fn forget_flip(&mut self) {
        if !self.drm.flip.in_flight() {
            return;
        }
        let at = self.clock.now().into();
        match self.main_flip_landed() {
            Landed::Dropped => self.drop_frame(),
            Landed::Shown | Landed::Ignored => self.present_feedback(None),
        }
        self.drm.flip.forget(at);
    }

    fn forget_mirror_flips(&mut self) {
        let at = self.clock.now().into();
        for m in &mut self.drm.mirrors {
            m.forget_flip(at);
        }
    }

    /// A flip whose event never comes (seen after resume) would freeze its
    /// screen for good; past `flip::LOST` it counts as landed.
    fn give_up_lost_flips(&mut self) {
        if !self.drm.active {
            return;
        }
        let now = Instant::now();
        let at = self.clock.now().into();
        for m in &mut self.drm.mirrors {
            if let Some(out) = m.flip.overdue(now) {
                warn!(crtc = ?m.crtc, "no event for the mirror flip queued {out:?} ago; going on without it");
                m.forget_flip(at);
                self.state.needs_render = true;
            }
        }
        let Some(out) = self.drm.flip.overdue(now) else {
            return;
        };
        let unread = {
            use rustix::event::{poll, PollFd, PollFlags, Timespec};
            let mut fds = [PollFd::new(&self.drm.device_fd, PollFlags::IN)];
            let now = Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            matches!(poll(&mut fds, Some(&now)), Ok(1..))
        };
        warn!(
            crtc = ?self.drm.crtc,
            unread,
            "no event for the flip queued {out:?} ago; going on without it"
        );
        self.forget_flip();
        self.state.needs_render = true;
        self.render();
    }

    /// Waits, a short while at most, for the flips in flight on the main
    /// swapchain and the mirrors, and takes them here. A CRTC handed to
    /// another swapchain would otherwise credit it with the old one's flip.
    fn drain_flips(&mut self) {
        use rustix::event::{poll, PollFd, PollFlags};
        use smithay::reexports::drm::control::Event;
        const DRAIN: Duration = Duration::from_millis(200);
        let until = Instant::now() + DRAIN;
        let pending =
            |drm: &Drm| drm.flip.in_flight() || drm.mirrors.iter().any(|m| m.flip.in_flight());
        while pending(&self.drm) && self.drm.active {
            let left = until.saturating_duration_since(Instant::now());
            // The flags stay: a flip still in flight is still owed its
            // `frame_submitted`, or its swapchain never queues again. A
            // swapchain let go clears its own.
            if left.is_zero() {
                warn!("flips still pending as the screens change; going on without them");
                return;
            }
            let timeout = rustix::event::Timespec {
                tv_sec: 0,
                tv_nsec: left.as_nanos().min(999_999_999) as _,
            };
            let mut fds = [PollFd::new(&self.drm.device_fd, PollFlags::IN)];
            if !matches!(poll(&mut fds, Some(&timeout)), Ok(1..)) {
                continue;
            }
            let Ok(events) = self.drm.device_fd.receive_events() else {
                continue;
            };
            for event in events {
                let Event::PageFlip(flip) = event else {
                    continue;
                };
                if flip.crtc == self.drm.crtc {
                    match self.main_flip_landed() {
                        Landed::Ignored => {}
                        Landed::Shown => self.present_feedback(None),
                        Landed::Dropped => self.drop_frame(),
                    }
                } else if let Some(m) = self.drm.mirrors.iter_mut().find(|m| m.crtc == flip.crtc) {
                    m.flip_landed();
                }
            }
        }
    }

    /// Applies what clients asked of the screens over wlr-output-management,
    /// and answers them. One that can't be made so is undone.
    fn apply_output_configs(&mut self) {
        for config in self.state.take_output_configs() {
            let before = self.state.screens.clone();
            // Checked against these screens already.
            let _ = self.state.screens.apply(&config.change.wanted);
            let scales_before = self.state.model.scales.clone();
            self.state.remember_scales(&config.change.scales);
            let done = self.reconcile_outputs();
            let done = match done {
                Ok(()) if self.fell_back => Err("the screen asked for won't light".to_string()),
                done => done,
            };
            match done {
                Ok(()) => config.succeeded(),
                Err(e) => {
                    warn!("output configuration failed: {e}; going back");
                    self.state.screens = before;
                    if self.state.model.scales != scales_before {
                        self.state.model.scales = scales_before;
                        let path = sc_shell_model::persist::state_path();
                        let _ = sc_shell_model::persist::save(&self.state.model, &path);
                    }
                    if let Err(e) = self.reconcile_outputs() {
                        error!("could not go back to the screens as they were: {e}");
                    }
                    config.failed();
                }
            }
        }
    }

    /// The lid closed or opened: the built-in screen goes off under it and comes back.
    fn set_lid(&mut self, closed: bool) {
        if !self.state.screens.set_lid(closed) {
            return;
        }
        info!(closed, "lid");
        if let Err(e) = self.reconcile_outputs() {
            warn!("screens after the lid: {e}");
        }
    }

    /// Makes the connectors what `State::screens` says, then tells apps and clients.
    fn reconcile_outputs(&mut self) -> Result<(), String> {
        let lit: Vec<connector::Handle> = self
            .state
            .screens
            .lit()
            .iter()
            .filter_map(|h| self.drm.handle_of(&h.name))
            .collect();
        let main = self
            .state
            .screens
            .main()
            .and_then(|h| self.drm.handle_of(&h.name))
            .ok_or("no screen to show on")?;
        let before = self.drm.mirrors.len();
        let was_mirroring = self.drm.mirroring();
        self.fell_back = false;
        let swapped = main != self.drm.connector || self.drm.gbm_surface.is_none();
        let dropping = self
            .drm
            .mirrors
            .iter()
            .any(|m| m.connector == main || !lit.contains(&m.connector));
        // No flip may be in flight on a CRTC about to change hands. None
        // changes hands when the same swapchains go on.
        if swapped || dropping {
            self.drain_flips();
        }
        // Those going dark, or about to be main, first: their CRTCs may be
        // the ones free for it.
        self.drm
            .mirrors
            .retain(|m| m.connector != main && lit.contains(&m.connector));
        if swapped {
            crate::touch::cancel(&mut self.state);
            if let Err(e) = self.swap_primary(main) {
                warn!("the screen chosen won't light ({e}); trying the others");
                let lit = self.light_any(main)?;
                return self.reconcile_with(lit, before, was_mirroring, true);
            }
        }
        self.reconcile_with(lit, before, was_mirroring, swapped)
    }

    /// The chosen main won't light: keep the old one if lit, else the first that will.
    fn light_any(&mut self, failed: connector::Handle) -> Result<Vec<connector::Handle>, String> {
        let old = self.drm.connector;
        let mut others: Vec<(connector::Handle, String)> = self
            .drm
            .heads
            .iter()
            .filter(|(c, _)| *c != failed)
            .cloned()
            .collect();
        others.sort_by_key(|(c, _)| *c != old);
        for (conn, name) in others {
            let lit = match conn == old && self.drm.gbm_surface.is_some() {
                true => true,
                false => {
                    self.drm.mirrors.retain(|m| m.connector != conn);
                    self.swap_primary(conn).is_ok()
                }
            };
            if !lit {
                continue;
            }
            warn!(screen = name, "lit in place of the screen chosen");
            self.fell_back = true;
            self.state.screens.fall_back(&name);
            return Ok(vec![conn]);
        }
        Err("no screen would light".into())
    }

    /// The rest of `reconcile_outputs`, with the main screen in place.
    fn reconcile_with(
        &mut self,
        lit: Vec<connector::Handle>,
        before: usize,
        was_mirroring: bool,
        swapped: bool,
    ) -> Result<(), String> {
        let off: Vec<connector::Handle> = self
            .drm
            .heads
            .iter()
            .map(|(c, _)| *c)
            .filter(|c| !lit.contains(c))
            .collect();
        crate::mirror::refresh(
            &mut self.drm.mirrors,
            &mut self.drm.refused_mirrors,
            &mut self.drm.device,
            &self.drm.gbm,
            &self.drm.renderer,
            (self.drm.connector, self.drm.crtc),
            &off,
        );

        // The main screen's own scale, remembered for it.
        let scale = self.state.main_scale();
        let rescale = scale != self.state.base_dpi;
        if rescale {
            info!(scale, "main screen's scale");
            self.state.base_dpi = scale;
        }
        if swapped {
            let mode = smithay::output::Mode {
                size: (self.drm.base_size.w, self.drm.base_size.h).into(),
                refresh: self.drm.refresh_mhz,
            };
            self.state
                .output
                .change_current_state(Some(mode), None, None, None);
        }
        self.sync_render_scale(swapped || rescale);

        self.state.external_display = self.drm.mirroring();
        let lost = crate::blank::wake_for_lost_mirror(
            was_mirroring,
            self.drm.mirroring(),
            self.state.blank.is_blanked(),
        );
        if lost || (swapped && self.state.blank.is_blanked()) {
            info!("the screen shown on changed while dark; waking it");
            self.state.blank.set(false);
            self.state.idle.activity(Instant::now());
            self.apply_blanking();
        }
        if self
            .state
            .rail_status
            .set_displays(Some(self.drm.displays()))
        {
            self.state.needs_render = true;
        }
        self.state.publish_heads();
        if swapped || self.drm.mirrors.len() != before {
            self.state.needs_render = true;
            self.render();
        }
        Ok(())
    }

    /// Makes `conn` the main screen: its own CRTC and swapchain, the old
    /// main's let go. What the old one owed clients is answered now.
    fn swap_primary(&mut self, conn: connector::Handle) -> Result<(), Box<dyn std::error::Error>> {
        let info = self.drm.device.get_connector(conn, false)?;
        let mode = info
            .modes()
            .iter()
            .find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED))
            .or(info.modes().first())
            .copied()
            .ok_or("the screen has no mode")?;
        let res = self.drm.device.resource_handles()?;
        let taken: Vec<crtc::Handle> = self.drm.mirrors.iter().map(|m| m.crtc).collect();
        let mut free: Vec<crtc::Handle> = info
            .encoders()
            .iter()
            .filter_map(|&enc| self.drm.device.get_encoder(enc).ok())
            .flat_map(|enc| res.filter_crtcs(enc.possible_crtcs()))
            .filter(|c| !taken.contains(c))
            .collect();
        // The old main's CRTC last: it is free only once its swapchain goes,
        // and then the old main is dark whatever happens.
        free.sort_by_key(|c| *c == self.drm.crtc);
        free.dedup();
        let crtc = *free.first().ok_or("no CRTC is free for it")?;
        let old = self.drm.crtc;
        let let_go = |drm: &mut Drm| {
            crate::presentation::discard(std::mem::take(&mut drm.pending_presentation));
            // The old CRTC's own ramp back before it goes dark.
            if let Some([r, g, b]) = &drm.orig_gamma {
                let _ = drm.device_fd.set_gamma(old, r, g, b);
            }
            // Dropping the old swapchain switches its CRTC off.
            drm.gbm_surface = None;
            drm.flip.let_go();
        };
        if crtc == old {
            let_go(&mut self.drm);
        }
        let surface = primary_surface(
            &mut self.drm.device,
            &self.drm.render_gbm,
            &self.drm.gbm,
            &self.drm.renderer,
            (crtc, mode, conn),
        )?;
        let name = crate::mirror::connector_name(&info);
        info!(screen = name, "main screen");
        if crtc != old {
            let_go(&mut self.drm);
        }
        self.drm.gbm_surface = Some(surface);
        self.drm.flip.let_go();
        self.drm.connector = conn;
        self.drm.crtc = crtc;
        let (mw, mh) = mode.size();
        self.drm.mode_size = (i32::from(mw), i32::from(mh)).into();
        self.drm.turn = if is_builtin(&self.drm.device, conn) {
            panel_transform(&self.drm.device_fd, conn)
        } else {
            Transform::Normal
        };
        self.drm.base_size = self.drm.turn.transform_size(self.drm.mode_size);
        self.drm.output_size = self.drm.base_size;
        self.drm.refused_size = None;
        self.drm.refresh_mhz = mode_refresh_mhz(&mode);
        self.drm.dpms_prop = find_dpms_prop(&self.drm.device_fd, conn);
        let gamma_size = self
            .drm
            .device_fd
            .get_crtc(crtc)
            .map(|info| info.gamma_length())
            .unwrap_or(0);
        self.drm.orig_gamma = capture_gamma(&self.drm.device_fd, crtc, gamma_size);
        if gamma_size > 0 {
            self.state.gamma.size = gamma_size;
        }
        if let Some(primary) = self.drm.gbm_surface.as_ref() {
            let vrr = primary.vrr_supported(conn);
            if self.state.vrr && !matches!(vrr, Ok(VrrSupport::NotSupported) | Err(_)) {
                if let Err(e) = primary.use_vrr(true) {
                    warn!("enabling VRR failed: {e}");
                }
            }
        }
        self.drm.panel = None;
        self.drm.sync_offscreen()?;
        Ok(())
    }

    /// Shared by scanout and screencopy so captures are pixel-identical.
    /// `None` if the draw failed.
    fn draw_scene_into(
        &mut self,
        framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
        prep: &crate::FramePrep,
        report_partial: bool,
    ) -> Option<DrawnFrame> {
        let size = self.drm.output_size;

        // Scanout is Y-flipped vs Skia's BottomLeft surface.
        let mut sinks = crate::render::FrameSinks::default();
        let mut ctx = self.state.draw_ctx(
            prep,
            self.drm.transform,
            true,
            report_partial,
            &self.drm.rounded_tex_shader,
            &mut sinks,
        );
        let drawn =
            match crate::render::draw_scene(&mut self.drm.renderer, framebuffer, size, &mut ctx) {
                Ok(damage) => Some((damage, std::mem::take(&mut ctx.sinks.presented))),
                Err(e) => {
                    warn!("draw_scene failed: {e}");
                    crate::presentation::discard(std::mem::take(&mut ctx.sinks.presented));
                    None
                }
            };
        crate::pacing::clear_blockers(&mut self.state, sinks.unblocked);
        drawn
    }

    /// dmabuf capture keeps the GPU→CPU download in the recorder process.
    fn capture_pending_frames(&mut self, prep: &crate::FramePrep, drawn: Option<&FrameSrc>) {
        if self.state.pending_captures.is_empty() {
            return;
        }
        let present = self.clock.now();
        let transform = self.drm.transform;
        for frame in std::mem::take(&mut self.state.pending_captures) {
            let buffer = frame.buffer();
            let mut dmabuf = match get_dmabuf(&buffer) {
                Ok(d) => d.clone(),
                Err(_) => {
                    // grim and friends allocate shm.
                    match self.capture_frame_shm(&buffer, prep, drawn) {
                        Some(true) => frame.success(transform, None, present),
                        Some(false) => frame.fail(CaptureFailureReason::Unknown),
                        None => frame.fail(CaptureFailureReason::BufferConstraints),
                    }
                    continue;
                }
            };
            let fourcc = smithay::backend::allocator::Buffer::format(&dmabuf).code;
            let mut fb = match self.drm.renderer.bind(&mut dmabuf) {
                Ok(fb) => fb,
                Err(e) => {
                    warn!("capture bind failed: {e}");
                    frame.fail(CaptureFailureReason::Unknown);
                    continue;
                }
            };
            let drawn = self.draw_scene_upright(&mut fb, prep, fourcc).is_some();
            drop(fb);
            if drawn {
                self.state.skia.finish_gpu();
                frame.success(transform, None, present);
            } else {
                frame.fail(CaptureFailureReason::Unknown);
            }
        }
    }

    /// `None`: not usable shm (constraints failure). `Some(false)`: real failure.
    fn capture_frame_shm(
        &mut self,
        buffer: &smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer,
        prep: &crate::FramePrep,
        drawn: Option<&FrameSrc>,
    ) -> Option<bool> {
        let target = crate::capture::shm_target(buffer)?;
        let src = Rectangle::from_size(target.size);
        self.capture_region_shm(buffer, prep, &target, src, drawn)
    }

    fn capture_region_shm(
        &mut self,
        buffer: &smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer,
        prep: &crate::FramePrep,
        target: &crate::capture::ShmTarget,
        src: Rectangle<i32, smithay::utils::Buffer>,
        drawn: Option<&FrameSrc>,
    ) -> Option<bool> {
        let ok = self
            .capture_start(prep, target, src, drawn)
            .is_some_and(|mapping| {
                crate::capture::readback_finish(&mut self.drm.renderer, &mapping, buffer, target)
            });
        Some(ok)
    }

    /// Queues the readback of `src`.
    fn capture_start(
        &mut self,
        prep: &crate::FramePrep,
        target: &crate::capture::ShmTarget,
        src: Rectangle<i32, smithay::utils::Buffer>,
        drawn: Option<&FrameSrc>,
    ) -> Option<smithay::backend::renderer::gles::GlesMapping> {
        let renderer = &mut self.drm.renderer;
        let (mut tex, mut buf);
        let fb = match drawn {
            Some(FrameSrc::Buf(b)) => {
                buf = b.clone();
                renderer.bind(&mut buf)
            }
            Some(FrameSrc::Tex(t)) => {
                tex = t.clone();
                renderer.bind(&mut tex)
            }
            None => {
                tex = self.capture_scene(prep, target.fourcc)?.0;
                self.drm.renderer.bind(&mut tex)
            }
        };
        let fb = match fb {
            Ok(fb) => fb,
            Err(e) => {
                warn!("screencopy: readback bind failed: {e}");
                return None;
            }
        };
        let mapping = crate::capture::readback_start(&mut self.drm.renderer, &fb, target, src);
        drop(fb);
        // A scanout buffer the driver won't read back: draw the scene again.
        if mapping.is_none() && drawn.is_some() {
            return self.capture_start(prep, target, src, None);
        }
        mapping
    }

    /// Draws into `fb`, which is sized like the output clients are told about:
    /// a turned view goes through a panel-sized offscreen and is blitted
    /// upright, so clients get the landscape image their landscape buffer was
    /// sized for. `fourcc` must match `fb`.
    fn draw_scene_upright(
        &mut self,
        fb: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
        prep: &crate::FramePrep,
        fourcc: smithay::backend::allocator::Fourcc,
    ) -> Option<()> {
        let panel = self.drm.output_size;
        let rotation = self.state.view_rotation();
        if !rotation.swaps_axes() {
            self.draw_scene_into(fb, prep, false)?;
            return Some(());
        }
        let view: smithay::utils::Size<i32, smithay::utils::Physical> =
            rotation.app_size((panel.w, panel.h)).into();
        let mut scene =
            crate::capture::offscreen(&mut self.drm.renderer, fourcc, (panel.w, panel.h).into())?;
        {
            let mut scene_fb = match self.drm.renderer.bind(&mut scene) {
                Ok(fb) => fb,
                Err(e) => {
                    warn!("capture: offscreen bind failed: {e}");
                    return None;
                }
            };
            self.draw_scene_into(&mut scene_fb, prep, false)?;
        }
        if let Err(e) =
            crate::capture::blit_upright(&mut self.drm.renderer, fb, view, &scene, panel, rotation)
        {
            warn!("capture: upright blit failed: {e}");
            return None;
        }
        Some(())
    }

    /// The scene in an offscreen texture, for the readback paths.
    fn capture_scene(
        &mut self,
        prep: &crate::FramePrep,
        fourcc: smithay::backend::allocator::Fourcc,
    ) -> Option<(
        GlesTexture,
        smithay::utils::Size<i32, smithay::utils::Buffer>,
    )> {
        let panel = self.drm.output_size;
        let (vw, vh) = self.state.view_rotation().app_size((panel.w, panel.h));
        let mut out = crate::capture::offscreen(&mut self.drm.renderer, fourcc, (vw, vh).into())?;
        {
            let mut fb = match self.drm.renderer.bind(&mut out) {
                Ok(fb) => fb,
                Err(e) => {
                    warn!("capture: offscreen bind failed: {e}");
                    return None;
                }
            };
            self.draw_scene_upright(&mut fb, prep, fourcc)?;
        }
        Some((out, (vw, vh).into()))
    }

    fn wlr_capture_pending_frames(&mut self, prep: &crate::FramePrep, drawn: Option<&FrameSrc>) {
        // Mapped a frame after the copy was queued, when the GPU is done with
        // it: mapping at once stalls this thread for the whole frame's render.
        for (mapping, frame, present) in std::mem::take(&mut self.drm.wlr_readbacks) {
            let target = frame.target();
            if crate::capture::readback_finish(
                &mut self.drm.renderer,
                &mapping,
                &frame.buffer,
                &target,
            ) {
                frame.success(present);
            } else {
                frame.failed();
            }
        }
        let present = self.clock.now();
        for frame in std::mem::take(&mut self.state.wlr_captures) {
            let target = frame.target();
            match self.capture_start(prep, &target, frame.region, drawn) {
                Some(mapping) => self.drm.wlr_readbacks.push((mapping, frame, present)),
                None => frame.failed(),
            }
        }
        // The next frame delivers them.
        self.state.needs_render |= !self.drm.wlr_readbacks.is_empty();
    }
}

/// The frame `render` just drew, upright in view space.
enum FrameSrc {
    Tex(GlesTexture),
    Buf(Dmabuf),
}

/// `src` is the scene's size: the view's, or larger while supersampling, when
/// it is scaled down.
fn turn_onto_panel(
    renderer: &mut GlesRenderer,
    scanout: &mut Dmabuf,
    scene: &GlesTexture,
    src: Size<i32, Physical>,
    turn: Transform,
    mode: Size<i32, Physical>,
) -> Result<(), Box<dyn std::error::Error>> {
    let view = Rectangle::from_size(turn.transform_size(mode));
    let mut fb = renderer.bind(scanout)?;
    let mut frame = renderer.render(&mut fb, mode, turn)?;
    frame.render_texture_from_to(
        scene,
        Rectangle::from_size((src.w as f64, src.h as f64).into()),
        view,
        &[view],
        &[],
        Transform::Normal,
        1.0,
        None,
        &[],
    )?;
    let _sync = frame.finish()?;
    Ok(())
}

fn group_formats(
    formats: smithay::backend::allocator::format::FormatSet,
) -> Vec<(Fourcc, Vec<Modifier>)> {
    let mut by_code: std::collections::HashMap<Fourcc, Vec<Modifier>> =
        std::collections::HashMap::new();
    for f in formats.iter() {
        by_code.entry(f.code).or_default().push(f.modifier);
    }
    by_code.into_iter().collect()
}

fn capture_gamma(device: &DrmDeviceFd, crtc: crtc::Handle, size: u32) -> Option<[Vec<u16>; 3]> {
    if size == 0 {
        return None;
    }
    let n = size as usize;
    let (mut r, mut g, mut b) = (vec![0u16; n], vec![0u16; n], vec![0u16; n]);
    match device.get_gamma(crtc, &mut r, &mut g, &mut b) {
        Ok(()) => Some([r, g, b]),
        Err(e) => {
            warn!("read original gamma failed: {e}");
            None
        }
    }
}

/// Computed from the mode timings: `vrefresh()` rounds 89.6Hz to 90. 0 for
/// a degenerate mode.
pub(crate) fn mode_refresh_mhz(mode: &smithay::reexports::drm::control::Mode) -> i32 {
    let clock = u64::from(mode.clock());
    let htotal = u64::from(mode.hsync().2);
    let vtotal = u64::from(mode.vsync().2);
    if htotal == 0 || vtotal == 0 {
        return 0;
    }
    // kHz clock to mHz.
    ((clock * 1_000_000) / (htotal * vtotal)) as i32
}

fn find_output(
    drm: &DrmDevice,
    want: Option<connector::Handle>,
) -> Result<
    (
        connector::Handle,
        crtc::Handle,
        smithay::reexports::drm::control::Mode,
    ),
    Box<dyn std::error::Error>,
> {
    let found = crate::mirror::scan(drm, &[], &[])?;
    let first = match found.iter().position(|c| Some(c.connector) == want) {
        Some(at) => found.into_iter().nth(at),
        None => found.into_iter().next(),
    }
    .ok_or("no connected connector with a usable crtc")?;
    // Log all modes: same-resolution modes at other rates are the fallback for
    // adaptive cadence on a panel without VRR.
    if let Ok(conn) = drm.get_connector(first.connector, false) {
        for m in conn.modes() {
            let (w, h) = m.size();
            info!(
                target: "springchick::debug",
                "connector mode {}x{}@{:.3} preferred={}",
                w,
                h,
                mode_refresh_mhz(m) as f64 / 1000.0,
                m.mode_type().contains(ModeTypeFlags::PREFERRED),
            );
        }
    }
    Ok((first.connector, first.crtc, first.mode))
}

#[cfg(test)]
mod tick_tests {
    use super::active_tick;

    #[test]
    fn the_built_in_touchscreen_drives_only_the_built_in_panel() {
        let head = |name: &str| sc_heads::Head {
            name: name.into(),
            builtin: sc_heads::is_builtin(name),
            ..sc_heads::Head::default()
        };
        let mut s = sc_heads::Screens::default();
        s.connect(vec![head("eDP-1"), head("DP-3")]);
        assert!(super::touch_reaches(&s));
        s.apply(&[("eDP-1".into(), false)]).unwrap();
        assert!(!super::touch_reaches(&s));
        s.apply(&[("eDP-1".into(), true)]).unwrap();
        s.set_lid(true);
        assert!(!super::touch_reaches(&s));
        // A desktop's touchscreens are its monitors'.
        let mut desk = sc_heads::Screens::default();
        desk.connect(vec![head("DP-1")]);
        assert!(super::touch_reaches(&desk));
    }

    #[test]
    fn dark_panel_never_takes_the_tight_timeout() {
        assert!(!active_tick(true, false, true));
        assert!(!active_tick(true, false, false));
    }

    #[test]
    fn a_mirror_is_still_a_target_while_dark() {
        assert!(active_tick(true, true, true));
        assert!(!active_tick(true, true, false));
    }

    #[test]
    fn lit_panel_follows_the_animation() {
        assert!(active_tick(false, false, true));
        assert!(!active_tick(false, false, false));
    }
}

#[cfg(test)]
mod panel_tests {
    use super::*;

    #[test]
    fn touch_lands_where_the_turned_scene_drew() {
        let mode: Size<i32, Physical> = (800, 1280).into();
        for turn in [Transform::_90, Transform::_180, Transform::_270] {
            let view = turn.transform_size(mode);
            let p = Point::<i32, Physical>::from((100, 30));
            // Where the renderer puts a view point on the panel.
            let on_panel = turn.transform_point_in(p, &view);
            let back = panel_to_view(turn, mode, on_panel.x as f64, on_panel.y as f64);
            assert_eq!(back, (100.0, 30.0), "{turn:?}");
        }
    }
}
