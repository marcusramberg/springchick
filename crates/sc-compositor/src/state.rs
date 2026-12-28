//! The central [`State`]. Behaviour lives in sibling modules that `impl State`.

use std::collections::{HashMap, HashSet};
use std::process::Child;
use std::time::Duration;

use smithay::backend::allocator::Format as DrmFormat;
use smithay::backend::allocator::{Fourcc, Modifier};
use smithay::backend::drm::DrmNode;
use smithay::desktop::{PopupKind, PopupManager};
use smithay::input::keyboard::XkbConfig;
use smithay::input::{Seat, SeatState};
use smithay::output::{Mode as OutputMode, Output, PhysicalProperties, Subpixel};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Display, DisplayHandle};
use smithay::utils::{Clock, Monotonic};
use smithay::wayland::compositor::{CompositorClientState, CompositorState};
use smithay::wayland::dmabuf::{DmabufFeedbackBuilder, DmabufGlobal, DmabufState};
use smithay::wayland::fractional_scale::FractionalScaleManagerState;
use smithay::wayland::image_capture_source::{ImageCaptureSourceState, OutputCaptureSourceState};
use smithay::wayland::image_copy_capture::{
    Frame as CaptureFrame, ImageCopyCaptureState, Session as CaptureSession,
};
use smithay::wayland::output::OutputManagerState;
use smithay::wayland::selection::data_device::DataDeviceState;
use smithay::wayland::selection::ext_data_control::DataControlState;
use smithay::wayland::selection::primary_selection::PrimarySelectionState;
use smithay::wayland::selection::wlr_data_control::DataControlState as WlrDataControlState;
use smithay::wayland::shell::xdg::decoration::XdgDecorationState;
use smithay::wayland::shell::xdg::dialog::XdgDialogState;
use smithay::wayland::shell::xdg::{ToplevelSurface, XdgShellState};
use smithay::wayland::shm::ShmState;
use smithay::wayland::viewporter::ViewporterState;
use smithay::wayland::xdg_activation::XdgActivationState;
use smithay::wayland::xdg_toplevel_tag::XdgToplevelTagManager;

use sc_catalog::AppEntry;
use sc_icons::IconPixels;
use sc_shell_model::{persist, ShellModel};

use tracing::{debug, info, trace, warn};

use crate::arrange::ArrangeState;
use crate::opening::Opening;
use crate::ui_state::{ToplevelId, UiState, ZoomOrigin};
use crate::workspaces::Workspaces;
use crate::{
    background_effect, blank, content_type, debug_input, frame_stats, gamma_control, idle_inhibit,
    idle_notify, input_common, keybinds, layer_shell, osd, output_power, region_select, resources,
    rotation, scene, screenshot, sensor, session_lock, skia_gl::SkiaGl, switcher, touch_viz,
};
use smithay::reexports::wayland_server::Resource;

pub(crate) struct AppToplevel {
    pub surface: ToplevelSurface,
    /// The launch it was attributed to ([`crate::provenance`]), else the
    /// client's id, else `unknown_N`. Drives icon, running dot and tap-to-raise.
    pub app_id: String,
    /// A launch-owned id is authoritative: `resolve_app_id` must not replace it
    /// with what the client announces (`foot` for `Terminal=true`).
    pub id_from_launch: bool,
    /// The client's own xdg `app_id`; icon fallback when no launch claimed it.
    pub wl_app_id: String,
    /// So the size log fires on change, not every commit.
    pub logged_size: Option<(i32, i32)>,
    /// The rotation this window was last configured at, i.e. how its buffer is
    /// oriented. Differs from the view once the app is backgrounded; a card
    /// drawn from the buffer is turned by the difference.
    pub rotation: crate::rotation::Rotation,
    /// Sticky: `set_parent` and the dialog hint are gone by `toplevel_destroyed`.
    pub dialog: bool,
    /// A dialog that outgrew the screen; maximized like an app from then on.
    pub oversize: bool,
    /// First frame it floated; the fade-in counts from here.
    pub shown_at: Option<std::time::Instant>,
    /// For when it is placed ([`State::place`]).
    pub opening: Opening,
    /// When it was placed.
    pub opened_at: std::time::Instant,
    /// Whether it came forward then.
    pub came_forward: bool,
}

/// Spawned but not yet mapped; its icon pulses at first. Several can overlap
/// ("new window"), so attribution must pick the right one.
pub(crate) struct Launching {
    pub app_id: String,
    pub child: Child,
    /// Kept apart from `child` because reaping consumes the handle.
    pub pid: u32,
    /// Handed to the child's env; a client presenting it names its launch.
    pub token: String,
    pub started: std::time::Instant,
    /// The session and block of a page, which it opens the window of.
    pub block: Option<(String, String)>,
}

impl Launching {
    pub(crate) fn pulsing(&self) -> bool {
        self.started.elapsed() < crate::provenance::PULSE
    }
}

/// Per-app icon overlays for the home pass. Refilled in place each frame:
/// rebuilding cost ~30 `String` allocations per frame at 90 Hz.
#[derive(Default)]
pub(crate) struct IconOverlays {
    /// Screen space: spring position minus the page scroll.
    pub grid_positions: HashMap<String, (f32, f32)>,
    /// `(app_id, seconds since spawn)`.
    pub launch_pulses: Vec<(String, f32)>,
    pub running_apps: HashSet<String>,
}

/// Render snapshot from [`State::advance_frame`]. Backends add only their
/// output transform, Skia flip and framebuffer.
pub(crate) struct FramePrep {
    pub scene: scene::Scene,
    /// The front app, or the app behind a floating dialog.
    pub app_surface: Option<WlSurface>,
    /// A floating dialog, its buffer origin, draw scale and fade-in alpha,
    /// over the blurred app.
    pub dialog: Option<(WlSurface, (i32, i32), f64, f32)>,
    /// Picture-in-picture panels, back to front, and the stashed ones' tabs.
    pub pips: Vec<crate::pip::PipView>,
    pub pip_tabs: Vec<crate::pip::PipTab>,
    pub frame_time: u32,
    pub osd_view: Option<osd::View>,
    pub omnibar_view: Option<crate::omnibar::OmnibarView>,
    pub drawer_view: Option<crate::drawer::DrawerView>,
    /// A wide output has no Home: an empty workspace is the wallpaper,
    /// and the omnibar opens on it.
    pub bare_home: bool,
    /// The shell's own strips over Home.
    pub chrome: sc_layout::Chrome,
    /// The omnibar at rest along a phone's foot, while Home is drawn.
    pub rest: Option<crate::omnibar_draw::RestView>,
    /// The toolbar along a phone's foot, while the recents are up.
    pub toolbar: Option<crate::foot::ToolbarView>,
    /// What a phone's recents say of the workspace in front.
    pub recents: Option<crate::recents::RecentsView>,
    /// While the rail is shown.
    pub rail: Option<crate::columns::Rail>,
    pub rex_view: Option<crate::rex_view::RexView>,
    pub web_bands: Vec<crate::web::BandView>,
    /// With its alpha.
    pub minimap_view: Option<(crate::minimap::Minimap, f32)>,
    /// Post-screenshot scan flash, with the captured rect.
    pub screenshot_flash: Option<screenshot::FlashView>,
    /// Region-screenshot scrim and marked rectangle.
    pub region_select: Option<crate::region_select::Overlay>,
    /// Home's scale and alpha while it comes in after an unlock.
    pub home_arrival: Option<(f32, f32)>,
    pub bar_alpha: f32,
    pub layers_below: layer_shell::RenderList,
    pub layers_above: layer_shell::RenderList,
    /// Docked members of `layers_above` (the OSK) and the app whose card they
    /// ride; drawn scaled into that card instead of over the view.
    pub card_layers: (Vec<WlSurface>, Option<WlSurface>),
    /// Root→leaf, clamped physical origins. Above the app, below top layers.
    pub app_popups: layer_shell::RenderList,
    /// Root→leaf. Above the layers, below springchick chrome.
    pub layer_popups: layer_shell::RenderList,
    /// Physical coords.
    pub touch_marks: Vec<touch_viz::TouchMark>,
    /// Physical px. `None` until a pointer moves, or after a finger takes over.
    pub cursor: Option<(f32, f32)>,
    /// Anything but `Unlocked` replaces the whole scene.
    pub lock_view: session_lock::LockView,
    pub lock_surface: Option<WlSurface>,
    pub icon_menu: Option<crate::render::MenuView>,
    pub library: Option<crate::render::LibraryView>,
    pub folder: Option<crate::render::FolderView>,
    /// The OSK sliding out: its held buffer and where it's drawn.
    pub closing: Option<(
        smithay::backend::renderer::utils::Buffer,
        sc_layout::Rect,
        sc_layout::Rect,
    )>,
    pub card_chrome: crate::render::CardChromeView,
    /// 0..=1 black over everything: the rotation dip.
    pub dim: f32,
}

/// `(kind, origin, size)`, physical. Chains are root→leaf.
pub(crate) type PopupRect = (PopupKind, (i32, i32), (i32, i32));

/// `(render node, [(fourcc, modifiers)])`.
pub(crate) type CaptureFormats = (DrmNode, Vec<(Fourcc, Vec<Modifier>)>);

#[derive(Default)]
pub(crate) struct ClientState {
    pub compositor_state: CompositorClientState,
    /// May see the privileged globals; see [`crate::trust`].
    pub trusted: bool,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, client_id: ClientId, reason: DisconnectReason) {
        match reason {
            DisconnectReason::ConnectionClosed => {
                debug!(?client_id, "client disconnected (connection closed)")
            }
            other => tracing::warn!(?client_id, ?other, "client disconnected"),
        }
    }
}

/// The icon-theme search path is built once, not per icon.
fn scan_catalog() -> (
    HashMap<String, AppEntry>,
    HashMap<String, IconPixels>,
    Vec<AppEntry>,
) {
    let entries = sc_catalog::scan_apps();
    let app_catalog: HashMap<String, AppEntry> =
        entries.iter().map(|e| (e.id.clone(), e.clone())).collect();
    let icon_dirs = sc_icons::theme_dirs(&sc_env::data_dirs(std::env::var_os));
    let icon_cache = app_catalog
        .iter()
        .map(|(id, entry)| {
            (
                id.clone(),
                sc_icons::resolve_with_dirs(&entry.icon, &icon_dirs),
            )
        })
        .collect();
    (app_catalog, icon_cache, entries)
}

/// After `reconcile`, so Recent only names installed apps.
fn build_folders(entries: &[AppEntry], model: &ShellModel) -> Vec<sc_catalog::Folder> {
    sc_catalog::folders(entries, &model.frecency.recent(RECENT_APPS))
}

const RECENT_APPS: usize = 20;

fn reconcile_catalog(model: &mut ShellModel, catalog: &HashMap<String, AppEntry>, first_run: bool) {
    let mut catalog_ids: Vec<String> = catalog.keys().cloned().collect();
    catalog_ids.sort(); // deterministic seeding
    model.reconcile(&catalog_ids, sc_env::unix_secs(), first_run);
}

pub(crate) struct State {
    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub popups: PopupManager,
    #[allow(dead_code)] // Keeps the global registered.
    pub xdg_decoration_state: XdgDecorationState,
    #[allow(dead_code)] // Keeps the global registered.
    pub xdg_dialog_state: XdgDialogState,
    /// termxy's windows say which block they are with it.
    pub _toplevel_tags: XdgToplevelTagManager,
    pub shm_state: ShmState,
    /// Global created by the backend once importable formats are known.
    pub dmabuf_state: DmabufState,
    #[allow(dead_code)] // Keeps the global registered.
    pub dmabuf_global: Option<DmabufGlobal>,
    /// `focus_changed` doesn't get a `DisplayHandle`, but pointing the selection
    /// devices needs one.
    pub dh: DisplayHandle,
    pub data_device_state: DataDeviceState,
    /// Middle-click paste; terminals expect it.
    pub primary_selection_state: PrimarySelectionState,
    pub data_control_state: DataControlState,
    /// For wlr-era clients (wl-clipboard < 2.2, clipman, cliphist).
    #[allow(dead_code)]
    pub wlr_data_control_state: WlrDataControlState,
    pub seat_state: SeatState<Self>,
    #[allow(dead_code)]
    pub seat: Seat<Self>,
    pub keyboard: smithay::input::keyboard::KeyboardHandle<Self>,
    /// The virtual keyboard keymap the seat is switched to; `None` is the default.
    pub vk_keymap: Option<std::sync::Arc<str>>,
    /// The seat's default keymap; see [`crate::keybinds::set_xkb`].
    pub xkb: sc_config::Xkb,
    /// A physical keyboard is attached: text-input never reaches the IME, so the OSK stays down.
    pub hw_keyboard: bool,
    /// To avoid re-sending focus.
    pub focused_surface: Option<WlSurface>,
    /// The one toplevel told it is `activated`: the app in front.
    pub activated: Option<usize>,
    pub keys: keybinds::Keys,
    /// Acted on by DRM; inert under winit.
    pub blank: blank::Blank,
    pub idle: blank::Idle,
    /// With a second screen lit, a blanked phone panel isn't "asleep", so typing
    /// must reach the app. Maintained by DRM on hotplug.
    pub external_display: bool,
    /// Makes the vblank-driven DRM loop render on the next wake. Inert under
    /// winit.
    pub needs_render: bool,
    /// Logical app size last sent while following an OSK slide.
    pub slide_size: Option<(i32, i32)>,
    /// Served by the backends, which own the renderer.
    pub screenshot_pending: Option<screenshot::Pending>,
    /// `ipc screenshot PATH`: where the pending capture goes instead of the
    /// clipboard.
    pub file_shot: Option<screenshot::FileShot>,
    pub screenshot_flash: Option<screenshot::Flash>,
    /// Region-screenshot mode: input is the shell's until the drag releases.
    pub region_select: Option<region_select::RegionSelect>,
    /// See [`crate::render::DrawCtx::last_present`].
    pub last_present: Option<(WlSurface, smithay::backend::renderer::utils::CommitCounter)>,
    pub osd: osd::Osd,
    pub omnibar: crate::omnibar::OmnibarState,
    pub notices: crate::notices::NoticesState,
    pub minimap: crate::minimap::Minimap,
    pub layer_shell_state: smithay::wayland::shell::wlr_layer::WlrLayerShellState,
    /// Held to keep the globals advertised.
    #[allow(dead_code)]
    pub fractional_scale_manager_state: FractionalScaleManagerState,
    #[allow(dead_code)]
    pub viewporter_state: ViewporterState,
    #[allow(dead_code)]
    pub output_manager_state: OutputManagerState,
    #[allow(dead_code)]
    pub image_capture_source: ImageCaptureSourceState,
    #[allow(dead_code)]
    pub output_capture_source: OutputCaptureSourceState,
    pub image_copy_capture: ImageCopyCaptureState,
    /// Set by the DRM backend; `None` under winit.
    pub capture_formats: Option<CaptureFormats>,
    pub pending_captures: Vec<CaptureFrame>,
    /// Separate because the two protocols reply differently.
    pub wlr_captures: Vec<crate::wlr_screencopy::PendingCopy>,
    /// `ipc record` commands for the backend to answer. `None` where there is
    /// no recorder (winit).
    pub record_requests: Option<Vec<crate::debug_input::RecordRequest>>,
    /// Dropping a `Session` sends `stopped` and fails the client's frames.
    pub capture_sessions: Vec<CaptureSession>,
    pub layers: layer_shell::LayerShell,
    pub touch: smithay::input::touch::TouchHandle<Self>,
    /// Client-routed touch slots and their coord scale (`dpi`). Per slot, so one
    /// finger's up never clears another's; slots on empty space are absent and
    /// drive the gesture funnel.
    pub touch_targets: HashMap<smithay::backend::input::TouchSlot, f64>,
    /// The one slot driving the single-touch gesture funnel.
    pub gesture_slot: Option<smithay::backend::input::TouchSlot>,
    /// Every finger down on the touchscreen, whoever has it.
    pub fingers: sc_input::fingers::Fingers,
    pub two_finger_tap: sc_input::fingers::TwoFingerTap,
    /// The focus there was when the first of them came down.
    pub front_before_fingers: Option<ToplevelId>,
    /// A client-routed slot that landed in an app's bar band, with its start:
    /// moving past the tap slop hands it to the shell.
    pub bar_candidate: Option<(
        smithay::backend::input::TouchSlot,
        f32,
        f32,
        std::time::Instant,
    )>,
    /// Whose copy is on the clipboard.
    pub clipboard_unit: Option<resources::AppCgroup>,
    /// Pointer press held on a client surface.
    pub pointer_grab: bool,
    /// The pointer carries a client's drag and drop.
    pub dragging: bool,
    /// False under winit, where the host draws the cursor.
    pub cursor_overlay: bool,
    /// Off until a pointer device moves; a touch-down hides it again.
    pub cursor_visible: bool,
    /// Popups that issued `xdg_popup.grab()`. Only these capture touch and
    /// dismiss on outside presses; non-grab popups (wvkbd's hack popup,
    /// tooltips) must not, or OSK and app input break.
    pub popup_grabs: std::collections::HashSet<WlSurface>,
    /// Occlusion fade: 0 when a Top/Overlay surface covers the pill.
    pub bar_alpha: f32,
    pub show_touches: bool,
    pub save_screenshots: bool,
    pub touch_viz: touch_viz::TouchViz,

    pub ui: UiState,
    pub model: ShellModel,
    pub app_catalog: HashMap<String, AppEntry>,
    pub icon_cache: HashMap<String, IconPixels>,
    /// Derived from the catalog, never persisted.
    pub folders: Vec<sc_catalog::Folder>,
    pub folder: Option<crate::library::OpenFolder>,
    /// `(target, start pos)`; opens on a release within the tap slop.
    pub pending_folder: Option<(usize, (f32, f32))>,
    /// Icon textures are keyed by app id alone; a new generation drops them.
    pub catalog_gen: u64,
    pub toplevels: Vec<Option<AppToplevel>>,
    /// Commits from anything else can't change the screen.
    pub drawn_toplevels: Vec<ToplevelId>,
    pub children: Vec<Child>,
    pub launching: Vec<Launching>,
    /// Catalog is rescanned when one exits.
    pub uninstalling: Vec<Child>,
    pub xdg_activation_state: XdgActivationState,
    /// Presented tokens by surface, matched against `launching` at register.
    /// The token, not the app id, so two launches of one app stay distinct.
    pub pending_activation: HashMap<WlSurface, String>,
    pub workspaces: Workspaces,
    pub last_origin: ZoomOrigin,
    /// Physical, fixed at construction. The shell lays out in
    /// [`Self::output_size`], which is this turned by the view rotation.
    pub panel_size: (i32, i32),
    /// Surfaces `enter` it to learn the scale.
    pub output: Output,
    /// May be fractional. Client buffers are `logical * dpi`. `base_dpi`
    /// times the render scale.
    pub dpi: f64,
    /// The configured dpi: `dpi` at render scale 1.
    pub base_dpi: f64,
    /// How much finer than the panel the shell renders, so a larger mirror
    /// gets its pixels 1:1; see [`crate::render_scale`]. `panel_size` and
    /// `dpi` are both multiplied by it, so the logical layout never moves.
    pub render_scale: f64,
    /// `render-scale` debug verb; `None` follows the mirrors.
    pub forced_render_scale: Option<f64>,
    /// The panel at render scale 1, before fitting; `panel` is refitted from it.
    pub panel_detected: Option<sc_panel::Panel>,
    /// `[main] card_radius`, kept to rescale it.
    pub card_radius_config: Option<f32>,
    pub card_radius: f32,
    /// Fitted to `panel_size`; `None` off the database or on another display.
    pub panel: Option<sc_panel::Panel>,
    /// Dialogs always keep CSD so their action buttons survive.
    pub prefer_no_csd: bool,
    /// `[main]`'s pointing options; the DRM backend tells libinput.
    pub pointers: sc_config::Pointers,
    pub swipe: sc_config::Swipe,
    pub lock_on_blank: bool,
    /// `[main] locker`; empty is sc-lock.
    pub locker: String,
    /// Startup only.
    pub uclamp_min: sc_config::UclampMin,
    pub gpu_min_mhz: sc_config::GpuMinMhz,
    /// DRM only, startup only.
    pub vrr: bool,
    pub resources: sc_config::Resources,
    /// `None` for no pinning.
    pub bg_allowed_cpus: Option<String>,
    /// The scopes in the foreground tier, for demotion once out of view.
    pub tiers: resources::Tiers,
    pub freezer: resources::Freezer,
    /// Toplevels whose scope is frozen, as of the last freezer tick.
    pub frozen_toplevels: HashSet<usize>,
    pub last_fg_toplevel: Option<usize>,
    /// Most recent app to have been in front; follows usable-area changes
    /// along with the foreground so its card is right when it reappears.
    pub last_app_toplevel: Option<usize>,
    pub gamma: gamma_control::GammaControl,
    pub output_power: output_power::OutputPower,
    pub output_management: crate::output_management::OutputManagement,
    /// The screens connected, which are on and which is main; the backend
    /// fills it in and makes it so.
    pub screens: sc_heads::Screens,
    /// `[main] dpi`: the scale of a screen not seen before.
    pub default_scale: f64,
    pub foreign_toplevels: crate::foreign_toplevel::ForeignToplevels,
    pub idle_notify: idle_notify::IdleNotify,
    pub idle_inhibit: idle_inhibit::IdleInhibit,
    pub shortcuts_inhibit:
        smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState,
    #[allow(dead_code)]
    pub content_type: content_type::ContentType,
    #[allow(dead_code)]
    pub background_effect: background_effect::BackgroundEffect,
    pub session_lock: session_lock::SessionLock,
    /// Held to keep the globals alive; the work is in [`crate::pacing`].
    _fifo_manager: smithay::wayland::fifo::FifoManagerState,
    _commit_timing_manager: smithay::wayland::commit_timing::CommitTimingManagerState,
    /// Read through [`Self::view_rotation`].
    pub rotation: rotation::Rotation,
    /// From the accelerometer or the `orientation` ipc verb. `Normal` without a
    /// sensor.
    pub device_orientation: rotation::DeviceOrientation,
    pub orientation_settle: rotation::Settle,
    /// Turn Home and ordinary windows too. From `rotate_ui`, overridden by the
    /// `rotation` ipc verb.
    pub rotate_ui: bool,
    pub rotation_fade: rotation::Fade,
    /// Size configured by the turn being faded through; the first commit at it
    /// ends the dark stretch early.
    pub rotation_await_size: Option<(i32, i32)>,
    /// `None` without an accelerometer (dev box, VM).
    pub sensor: Option<sensor::Sensor>,
    pub rail_status: crate::rail_status::RailStatus,
    pub drawer: crate::drawer::DrawerState,
    /// `None` without a session bus.
    pub haptics: Option<sc_haptics::Haptics>,
    /// Foreground app is fullscreen landscape content
    /// ([`content_type::wants_landscape`]).
    pub landscape_hint: bool,

    pub skia: SkiaGl,
    pub fx: crate::gles_fx::GlesFx,
    pub wallpaper: crate::wallpaper::Wallpaper,
    pub wayland_socket: String,

    pub last_pointer_pos: Option<(f32, f32)>,
    /// The surface and surface-local point the pointer last reported.
    pub pointer_sent: Option<(
        WlSurface,
        smithay::utils::Point<f64, smithay::utils::Logical>,
    )>,
    /// A touchpad hold began on the pointer focus and hasn't ended.
    pub pointer_holding: bool,
    /// Physical, including touches routed to clients, so the compositor can
    /// take a sequence over ([`State::lift_from_search`], by the `drag` verb).
    pub last_touch_pos: Option<(f32, f32)>,
    pub pointer_down: bool,
    /// A client got touch events since the last libinput frame.
    pub touch_frame_due: bool,
    pub page_drag: Option<input_common::FingerDrag>,
    /// Feeds the tracker real elapsed time. Seeded on press.
    pub last_motion: Option<std::time::Instant>,
    pub bar_drag_start: Option<(f32, f32)>,
    /// Pending tap-to-launch; cleared if the finger starts a page swipe.
    pub pending_launch: Option<input_common::PendingLaunch>,
    pub icon_press: Option<crate::arrange::IconPress>,
    pub arrange: Option<ArrangeState>,
    pub icon_menu: Option<crate::icon_menu::IconMenu>,
    pub bg_press: Option<crate::arrange::BgPress>,
    /// Start of an empty-space Home press that may become the search pull-down.
    pub search_arm: Option<(f32, f32)>,
    pub switcher_drag: Option<crate::switcher_input::SwitcherDrag>,
    pub pinch: Option<crate::switcher_input::Pinch>,
    /// `side = "left"`: the deck fans to the right, dots on the left.
    pub deck_mirror: bool,
    pub layout: sc_config::Layout,
    pub center_focused_column: bool,
    pub minimap_names: bool,
    /// Columns on screen at the app level of a wide output, left to right.
    pub columns: Vec<(usize, sc_layout::Rect)>,
    /// The wide view's left edge, in area widths, and the workspace it is over.
    pub column_scroll: sc_anim::Spring,
    pub column_row: usize,
    pub column_motion: crate::columns::ColumnMotion,
    pub row_slide: crate::columns::RowSlide,
    /// Wide outputs: windows that join their workspace with their first
    /// buffer, so the slide-in has something to show.
    pub awaiting_buffer: Vec<usize>,
    /// Picture-in-picture panels, back to front.
    pub pips: Vec<crate::pip::Panel>,
    pub pip_drag: Option<crate::pip::PipDrag>,
    /// A touch a panel's client has, which it may hand back as a drag.
    pub pip_touch: Option<(smithay::backend::input::TouchSlot, ToplevelId, (f32, f32))>,
    /// The client of the panel last pressed, and when: its "back to tab"
    /// asks to raise the browser window.
    pub pip_pressed: Option<(
        smithay::reexports::wayland_server::backend::ClientId,
        std::time::Instant,
    )>,
    /// The UI as it was before the last window mapped in front of it, and
    /// the workspace in view then, for a window that turns out to be a
    /// picture-in-picture panel.
    pub before_map: Option<(
        ToplevelId,
        crate::ui_state::UiState,
        crate::workspaces::RowId,
    )>,
    /// The Rex block each window is; see [`crate::rex_blocks`].
    pub rex_windows: HashMap<usize, sc_rex::place::Shown>,
    pub rex: crate::rex::Rex,
    pub web: crate::web::Web,
    /// While fingers swipe the columns or between workspaces.
    pub swiping: Option<crate::columns::Swiping>,
    /// For hit-testing during a drag.
    pub switcher_cards: Vec<switcher::CardRect>,
    pub card_chrome: switcher::CardChrome,
    pub kbd_switch: Option<crate::kbd_switch::KbdSwitch>,
    pub tab_walk: Option<crate::kbd_switch::TabWalk>,
    /// Multiplied into `bar_alpha`.
    pub bar_hint: crate::bar_hint::BarHint,
    /// The app whose card the OSK rides, kept through its slide-out.
    pub card_layer_host: Option<WlSurface>,
    pub active_gesture: Option<debug_input::ActiveGesture>,
    pub active_key: Option<debug_input::ActiveKey>,
    pub active_touch: Option<debug_input::ActiveTouch>,
    pub pending_settle: Option<(std::sync::mpsc::SyncSender<String>, std::time::Instant)>,
    /// `keyboard` verbs held until the shell wants another state than theirs.
    pub keyboard_waiters: Vec<(bool, std::sync::mpsc::SyncSender<String>)>,
    /// Variant plus front toplevel: an app swap stays in `App` and would
    /// otherwise log nothing.
    pub last_log_state: Option<(std::mem::Discriminant<UiState>, Option<ToplevelId>)>,
    /// Seeded lazily, kept in sync with `model.pages` by `reflow_grid`.
    pub grid_anim: HashMap<String, (sc_anim::Spring, sc_anim::Spring)>,
    pub icon_overlays: IconOverlays,

    /// CLOCK_MONOTONIC for every client timestamp: frame callbacks, input times
    /// and presentation feedback. Clients mix them, so they must share a base.
    pub clock: Clock<Monotonic>,

    pub stats: frame_stats::FrameStats,
    pub perf_log: bool,
    pub last_perf_log: std::time::Instant,
    /// For the per-frame `gap_ms` trace.
    pub last_frame_end: Option<std::time::Instant>,
    /// For the backend's uclamp controller.
    /// Render time, and mid-animation the time since the previous frame
    /// started. Client-paced frames have no cadence to miss.
    pub last_frame_dt: Option<(Duration, Option<Duration>)>,
    pub last_anim_frame: Option<std::time::Instant>,

    pub running: bool,
}

impl State {
    pub(crate) fn new(
        display: &Display<Self>,
        wayland_socket: String,
        output_size: (i32, i32),
    ) -> Self {
        let dh = display.handle();
        let (out_w, out_h) = output_size;

        // Read once; `[main]` and `[keybinds]` must see the same file.
        let config = sc_config::load();
        let dpi = config.dpi.max(1.0);
        let idle_blank_secs = config.idle_blank_secs;
        let panel_detected = sc_panel::detect();
        let panel = panel_detected.clone().and_then(|p| {
            let fitted = p.fit(out_w, out_h);
            match &fitted {
                Some(f) => info!(name = %f.name, radius = f.corner_radius, cutouts = ?f.cutouts, "display panel"),
                None => info!(name = %p.name, "display panel doesn't match the output; ignoring its shape"),
            }
            fitted
        });
        let card_radius_config = config.card_radius;
        let card_radius = resolve_card_radius(config.card_radius, panel.as_ref(), 1.0);
        let show_touches = config.show_touches;
        let mut wallpaper = crate::wallpaper::Wallpaper::default();
        wallpaper.set(
            config.wallpaper.clone(),
            config.wallpaper_light.clone(),
            config.wallpaper_behind_windows,
        );
        let save_screenshots = config.save_screenshots;
        let reduce_motion = config.bar.reduce_motion;
        let rail_order = config.bar.rail.clone();
        let prefer_no_csd = config.prefer_no_csd;
        let pointers = config.pointers;
        let swipe = config.swipe;
        let deck_mirror = config.side == sc_config::Side::Left;
        let (layout, center_focused_column) = (config.layout, config.center_focused_column);
        let minimap_names = config.minimap_names;
        let lock_on_blank = config.lock_on_blank;
        let locker = config.locker.clone();
        let rex = crate::rex::Rex::with_config(&config.rex);
        let drawer = crate::drawer::DrawerState::with_clock(&config.clock);
        let uclamp_min = config.uclamp_min;
        let gpu_min_mhz = config.gpu_min_mhz;
        let vrr = config.vrr;
        let theme = config.theme;
        let resources = config.resources.clone();
        let bg_allowed_cpus = resources::resolve_allowed_cpus(&resources.bg_allowed_cpus);
        resources::thaw_stale_scopes();
        let config_rotation_settle_ms = config.rotation_settle_ms;
        let config_rotation_fade_ms = config.rotation_fade_ms;
        let config_rotate_ui = config.rotate_ui;

        // They inherit `WAYLAND_DISPLAY` from our env.
        let mut children = Vec::new();
        for command in &config.startup {
            crate::keybinds::spawn_command(command, None, &mut children);
        }

        // v6: wvkbd binds wl_compositor@6.
        let compositor_state = CompositorState::new_v6::<Self>(&dh);
        // Only Fullscreen: hinting the rest absent makes GTK drop those buttons from
        // CSD dialogs.
        let xdg_shell_state = XdgShellState::new_with_capabilities::<Self>(
            &dh,
            [xdg_toplevel::WmCapabilities::Fullscreen],
        );
        let xdg_decoration_state = XdgDecorationState::new::<Self>(&dh);
        // Portal file choosers have no in-process parent; the dialog hint is the
        // only thing marking them for CSD.
        let xdg_dialog_state = XdgDialogState::new::<Self>(&dh);
        let toplevel_tags = XdgToplevelTagManager::new::<Self>(&dh);
        let xdg_activation_state = XdgActivationState::new::<Self>(&dh);
        let shm_state = ShmState::new::<Self>(&dh, vec![]);
        let dmabuf_state = DmabufState::new();
        let data_device_state = DataDeviceState::new::<Self>(&dh);
        let primary_selection_state = PrimarySelectionState::new::<Self>(&dh);
        // Both ext- and wlr- flavours; clients pick one.
        let data_control_state =
            DataControlState::new::<Self, _>(&dh, Some(&primary_selection_state), |_client| true);
        let wlr_data_control_state =
            WlrDataControlState::new::<Self, _>(&dh, Some(&primary_selection_state), |_client| {
                true
            });
        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(&dh, "springchick");
        let mut xkb = config.xkb.clone();
        let (delay, rate) = (xkb.repeat_delay as i32, xkb.repeat_rate as i32);
        let keyboard = match seat.add_keyboard(crate::keybinds::xkb_config(&xkb), delay, rate) {
            Ok(k) => k,
            Err(e) => {
                warn!(
                    ?e,
                    ?xkb,
                    "keymap doesn't compile; using xkbcommon's default"
                );
                xkb = sc_config::Xkb {
                    repeat_delay: xkb.repeat_delay,
                    repeat_rate: xkb.repeat_rate,
                    ..Default::default()
                };
                seat.add_keyboard(XkbConfig::default(), delay, rate)
                    .expect("add keyboard")
            }
        };
        seat.add_pointer();
        let touch = seat.add_touch();

        let layer_shell_state =
            smithay::wayland::shell::wlr_layer::WlrLayerShellState::new::<Self>(&dh);
        // wvkbd ignores integer output scale; it needs fractional scale.
        let fractional_scale_manager_state = FractionalScaleManagerState::new::<Self>(&dh);
        let viewporter_state = ViewporterState::new::<Self>(&dh);
        // Hold lets clients stop or skip kinetic scrolling when fingers rest.
        smithay::wayland::pointer_gestures::PointerGesturesState::new::<Self>(&dh);
        smithay::wayland::relative_pointer::RelativePointerManagerState::new::<Self>(&dh);
        smithay::wayland::pointer_constraints::PointerConstraintsState::new::<Self>(&dh);
        let image_capture_source = ImageCaptureSourceState::new();
        let output_capture_source = OutputCaptureSourceState::new::<Self>(&dh);
        let image_copy_capture = ImageCopyCaptureState::new::<Self>(&dh);
        smithay::wayland::virtual_keyboard::VirtualKeyboardManagerState::new::<Self, _>(
            &dh,
            |_client| true,
        );
        let fifo_manager = smithay::wayland::fifo::FifoManagerState::new::<Self>(&dh);
        let commit_timing_manager =
            smithay::wayland::commit_timing::CommitTimingManagerState::new::<Self>(&dh);
        smithay::wayland::presentation::PresentationState::new::<Self>(
            &dh,
            libc::CLOCK_MONOTONIC as u32,
        );
        smithay::wayland::text_input::TextInputManagerState::new::<Self>(&dh);
        smithay::wayland::input_method::InputMethodManagerState::new::<Self, _>(&dh, |_client| {
            true
        });

        // 256 is a placeholder; DRM sets the real CRTC gamma_length.
        let gamma = gamma_control::GammaControl::new(&dh, 256);

        let output_power = output_power::OutputPower::new(&dh);
        let output_management = crate::output_management::OutputManagement::new(&dh);
        let foreign_toplevels = crate::foreign_toplevel::ForeignToplevels::new(&dh);

        // Gamma and output-power managers must come before wl_output: dms binds its
        // per-output controls from its wl_output callback and reports "no outputs"
        // otherwise.
        let output = Output::new(
            "springchick-0".into(),
            PhysicalProperties {
                size: (70, 155).into(), // ~FP5 physical mm
                subpixel: Subpixel::Unknown,
                make: "springchick".into(),
                model: "dev".into(),
                serial_number: "0".into(),
            },
        );
        let mode = OutputMode {
            size: (out_w, out_h).into(),
            refresh: 90_000,
        };
        output.change_current_state(
            Some(mode),
            None,
            Some(smithay::output::Scale::Fractional(dpi)),
            None,
        );
        output.set_preferred(mode);
        output.create_global::<Self>(&dh);
        // wl-screenrec needs xdg-output to pick the output.
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&dh);

        crate::wlr_screencopy::init(&dh);

        let idle_notify = idle_notify::IdleNotify::new(&dh, std::time::Instant::now());
        let idle_inhibit = idle_inhibit::IdleInhibit::new(&dh);
        let shortcuts_inhibit = crate::shortcuts_inhibit::new_state(&dh);
        let content_type = content_type::ContentType::new(&dh);
        let background_effect = background_effect::BackgroundEffect::new(&dh);
        let session_lock = session_lock::SessionLock::new(&dh);

        let model = persist::load(&persist::state_path()).unwrap_or_default();
        let (app_catalog, icon_cache, entries) = scan_catalog();

        let mut model = model;
        let first_run = model.frecency.apps.is_empty();
        reconcile_catalog(&mut model, &app_catalog, first_run);
        let folders = build_folders(&entries, &model);
        let workspaces = Workspaces::with_locked(&model.locked_workspaces, &model.locked_sessions);

        // +1 for the library page.
        let page_count = model.pages.len().max(1) + 1;
        let start = if model.grid_is_empty() {
            page_count - 1
        } else {
            0
        };
        let ui = UiState::home(start, page_count);

        State {
            compositor_state,
            xdg_shell_state,
            popups: PopupManager::default(),
            xdg_decoration_state,
            xdg_dialog_state,
            _toplevel_tags: toplevel_tags,
            shm_state,
            dmabuf_state,
            dmabuf_global: None,
            dh: dh.clone(),
            data_device_state,
            primary_selection_state,
            data_control_state,
            wlr_data_control_state,
            seat_state,
            seat,
            keyboard,
            focused_surface: None,
            activated: None,
            vk_keymap: None,
            xkb,
            hw_keyboard: false,
            keys: keybinds::Keys::from_config(config),
            blank: blank::Blank::new(),
            idle: blank::Idle::new(idle_blank_secs, std::time::Instant::now()),
            external_display: false,
            needs_render: false,
            slide_size: None,
            screenshot_pending: None,
            file_shot: None,
            screenshot_flash: None,
            region_select: None,
            last_present: None,
            osd: osd::Osd::new(),
            omnibar: Default::default(),
            notices: Default::default(),
            minimap: crate::minimap::Minimap::default(),
            layer_shell_state,
            fractional_scale_manager_state,
            viewporter_state,
            output_manager_state,
            image_capture_source,
            output_capture_source,
            image_copy_capture,
            capture_formats: None,
            pending_captures: Vec::new(),
            capture_sessions: Vec::new(),
            wlr_captures: Vec::new(),
            record_requests: None,
            layers: layer_shell::LayerShell::new(output.clone(), out_w as f32, out_h as f32),
            touch,
            touch_targets: HashMap::new(),
            gesture_slot: None,
            fingers: Default::default(),
            two_finger_tap: Default::default(),
            front_before_fingers: None,
            bar_candidate: None,
            clipboard_unit: None,
            pointer_grab: false,
            dragging: false,
            cursor_overlay: false,
            cursor_visible: false,
            popup_grabs: std::collections::HashSet::new(),
            bar_alpha: 1.0,
            show_touches,
            save_screenshots,
            touch_viz: touch_viz::TouchViz::new(),
            ui,
            model,
            app_catalog,
            icon_cache,
            folders,
            folder: None,
            pending_folder: None,
            catalog_gen: 0,
            toplevels: Vec::new(),
            drawn_toplevels: Vec::new(),
            children,
            launching: Vec::new(),
            uninstalling: Vec::new(),
            xdg_activation_state,
            pending_activation: HashMap::new(),
            workspaces,
            last_origin: ZoomOrigin::icon((out_w as f32 / 2.0, out_h as f32 / 2.0)),
            panel_size: output_size,
            output,
            dpi,
            base_dpi: dpi,
            render_scale: 1.0,
            forced_render_scale: None,
            panel_detected,
            card_radius_config,
            card_radius,
            panel,
            prefer_no_csd,
            pointers,
            swipe,
            lock_on_blank,
            locker,
            uclamp_min,
            gpu_min_mhz,
            vrr,
            resources,
            bg_allowed_cpus,
            tiers: resources::Tiers::default(),
            freezer: resources::Freezer::default(),
            frozen_toplevels: HashSet::new(),
            last_fg_toplevel: None,
            last_app_toplevel: None,
            gamma,
            output_power,
            output_management,
            screens: sc_heads::Screens::default(),
            default_scale: dpi,
            foreign_toplevels,
            idle_notify,
            idle_inhibit,
            shortcuts_inhibit,
            content_type,
            background_effect,
            session_lock,
            _fifo_manager: fifo_manager,
            _commit_timing_manager: commit_timing_manager,
            rotation: rotation::Rotation::None,
            device_orientation: rotation::DeviceOrientation::Normal,
            orientation_settle: rotation::Settle::new(
                config_rotation_settle_ms,
                rotation::DeviceOrientation::Normal,
            ),
            rotate_ui: config_rotate_ui,
            rotation_fade: rotation::Fade::new(config_rotation_fade_ms),
            rotation_await_size: None,
            sensor: sensor::spawn(),
            rail_status: crate::rail_status::RailStatus::new(reduce_motion, rail_order),
            drawer,
            haptics: sc_haptics::Haptics::new("springchick")
                .map_err(|e| info!("no session bus ({e}); no haptics"))
                .ok(),
            landscape_hint: false,
            skia: SkiaGl::new(theme, dpi as f32),
            fx: crate::gles_fx::GlesFx::new(),
            wallpaper,
            wayland_socket,
            last_pointer_pos: None,
            pointer_sent: None,
            pointer_holding: false,
            last_touch_pos: None,
            pointer_down: false,
            touch_frame_due: false,
            page_drag: None,
            last_motion: None,
            bar_drag_start: None,
            pending_launch: None,
            icon_press: None,
            arrange: None,
            icon_menu: None,
            bg_press: None,
            search_arm: None,
            switcher_drag: None,
            pinch: None,
            deck_mirror,
            layout,
            center_focused_column,
            minimap_names,
            columns: Vec::new(),
            column_scroll: sc_anim::Spring::new(0.0),
            column_row: 0,
            column_motion: Default::default(),
            row_slide: Default::default(),
            awaiting_buffer: Vec::new(),
            pips: Vec::new(),
            pip_drag: None,
            pip_touch: None,
            pip_pressed: None,
            before_map: None,
            rex_windows: HashMap::new(),
            web: Default::default(),
            rex,
            swiping: None,
            switcher_cards: Vec::new(),
            card_chrome: switcher::CardChrome::new(),
            kbd_switch: None,
            tab_walk: None,
            bar_hint: crate::bar_hint::BarHint::new(),
            card_layer_host: None,
            active_gesture: None,
            active_key: None,
            active_touch: None,
            pending_settle: None,
            keyboard_waiters: Vec::new(),
            last_log_state: None,
            grid_anim: HashMap::new(),
            icon_overlays: IconOverlays::default(),
            clock: Clock::new(),
            stats: frame_stats::FrameStats::new(Duration::from_micros(11_111)),
            perf_log: false,
            last_perf_log: std::time::Instant::now(),
            last_frame_end: None,
            last_frame_dt: None,
            last_anim_frame: None,
            running: true,
        }
    }

    /// Called once the renderer exists. With `main_device` (DRM) it binds v4
    /// with feedback; wl-screenrec rejects a v3 global.
    pub(crate) fn init_dmabuf_global(
        &mut self,
        dh: &DisplayHandle,
        formats: impl IntoIterator<Item = DrmFormat>,
        main_device: Option<libc::dev_t>,
    ) {
        let formats: Vec<DrmFormat> = formats.into_iter().collect();
        let feedback = main_device.and_then(|dev| {
            DmabufFeedbackBuilder::new(dev, formats.iter().copied())
                .build()
                .ok()
        });
        let global = match feedback {
            Some(feedback) => self
                .dmabuf_state
                .create_global_with_default_feedback::<Self>(dh, &feedback),
            None => self.dmabuf_state.create_global::<Self>(dh, formats),
        };
        self.dmabuf_global = Some(global);
    }

    /// Drop every in-flight gesture without acting on it (e.g. the session
    /// locked mid-gesture). Client slots are dropped too.
    pub(crate) fn cancel_gestures(&mut self) {
        // The release that would end it is no longer passed on.
        if self.dragging {
            crate::touch::take_from_client(self, crate::pip::DragInput::Pointer);
        }
        self.pointer_down = false;
        self.pointer_grab = false;
        self.gesture_slot = None;
        self.bar_candidate = None;
        self.touch_targets.clear();
        self.page_drag = None;
        self.last_motion = None;
        self.bar_drag_start = None;
        self.pending_launch = None;
        self.icon_press = None;
        self.bg_press = None;
        self.search_arm = None;
        self.switcher_drag = None;
        self.pip_touch = None;
        self.pip_drag = None;
        self.pinch = None;
        self.swiping = None;
        self.region_select = None;
        if let Some(arrange) = self.arrange.as_mut() {
            arrange.drag = None;
        }
    }

    /// `dpi` isn't re-applied: it's baked into committed buffer sizes.
    /// `prefer_no_csd` applies to the next window that negotiates.
    /// `Err` is a file that doesn't load; the running config stays. `Ok` is
    /// the bindings the file had dropped.
    pub(crate) fn reload_config(&mut self) -> Result<Vec<String>, String> {
        let config = sc_config::try_load().inspect_err(|e| warn!(%e, "config not reloaded"))?;
        let skipped = config.skipped.clone();
        self.card_radius_config = config.card_radius;
        self.card_radius =
            resolve_card_radius(config.card_radius, self.panel.as_ref(), self.render_scale);
        self.prefer_no_csd = config.prefer_no_csd;
        self.pointers = config.pointers;
        self.swipe = config.swipe;
        self.deck_mirror = config.side == sc_config::Side::Left;
        self.layout = config.layout;
        self.center_focused_column = config.center_focused_column;
        self.minimap_names = config.minimap_names;
        self.lock_on_blank = config.lock_on_blank;
        self.locker = config.locker.clone();
        self.rex.set_config(&config.rex);
        self.show_touches = config.show_touches;
        self.save_screenshots = config.save_screenshots;
        self.rail_status.reduce_motion = config.bar.reduce_motion;
        self.rail_status.order = config.bar.rail.clone();
        self.drawer.rescan();
        self.drawer.clock.configure(&config.clock);
        self.skia.theme = config.theme;
        self.wallpaper.set(
            config.wallpaper.clone(),
            config.wallpaper_light.clone(),
            config.wallpaper_behind_windows,
        );
        self.needs_render = true;
        self.idle = blank::Idle::new(config.idle_blank_secs, std::time::Instant::now());
        self.orientation_settle.set_hold(config.rotation_settle_ms);
        // A fade in flight keeps its duration.
        self.rotation_fade.set_duration(config.rotation_fade_ms);
        self.set_rotate_ui(config.rotate_ui);
        crate::keybinds::set_xkb(self, config.xkb.clone());
        self.resources = config.resources.clone();
        self.bg_allowed_cpus = resources::resolve_allowed_cpus(&self.resources.bg_allowed_cpus);
        // `children` stays on the existing `Keys`.
        let keys = keybinds::Keys::from_config(config);
        self.keys.tracker = keys.tracker;
        self.keys.hints = keys.hints;
        // Re-apply to the promoted apps now.
        if self.resources.enable {
            for cg in self.tiers.promoted() {
                self.apply_tier(&cg, resources::Tier::Foreground);
            }
        }
        self.apply_resource_tiers();
        Ok(skipped)
    }

    /// Only resting states: transitions are left alone since each tier change
    /// forks `systemctl`. Not gated on `needs_animation`, or a stalled nested
    /// window would never tier. Demotion waits for [`Self::tick_tiers`].
    pub(crate) fn apply_resource_tiers(&mut self) {
        if !self.resources.enable {
            return;
        }
        let focused = match &self.ui {
            UiState::App { toplevel, .. } => Some(*toplevel),
            UiState::Home { .. } => None,
            _ => return,
        };
        // A window in view is in the foreground whether or not it has focus,
        // and so is the app whose video is in a picture-in-picture panel.
        let tids = focused
            .into_iter()
            .chain(self.columns.iter().map(|(t, _)| *t))
            .chain(self.pips.iter().map(|p| p.tid));
        let mut want: Vec<resources::AppCgroup> = Vec::new();
        for tid in tids {
            let Some(tl) = self.toplevels.get(tid).and_then(|t| t.as_ref()) else {
                continue;
            };
            if self.policy_of(&tl.app_id) == sc_config::AppPolicy::Ignore {
                continue;
            }
            if let Some(unit) = self.toplevel_unit(tid) {
                if !want.contains(&unit) {
                    want.push(unit);
                }
            }
        }
        for cg in self.tiers.set_wanted(want) {
            self.apply_tier(&cg, resources::Tier::Foreground);
        }
    }

    fn apply_tier(&mut self, cg: &resources::AppCgroup, tier: resources::Tier) {
        let children = resources::apply(cg, tier, &self.resources, self.bg_allowed_cpus.as_deref());
        self.children.extend(children);
    }

    /// Demotes what left the foreground, once its streams have been looked at.
    fn tick_tiers(&mut self, now: std::time::Instant) {
        for cg in self.tiers.tick(now) {
            if self.resources.enable {
                self.apply_tier(&cg, resources::Tier::Background);
            }
        }
    }

    pub(crate) fn policy_of(&self, app_id: &str) -> sc_config::AppPolicy {
        let cats = self
            .app_catalog
            .get(app_id)
            .map(|e| e.categories.as_slice());
        resources::policy_for(cats, &self.resources, app_id)
    }

    /// Everything mapped except the foreground app's scope is a freeze
    /// candidate. Polled from the backend loop: page-flips stop on a static
    /// screen, which is exactly when this matters.
    pub(crate) fn tick_freeze(&mut self, now: std::time::Instant) {
        self.tick_tiers(now);
        let fg_tid = self.ui.foreground_toplevel();
        if fg_tid != self.last_fg_toplevel {
            self.last_fg_toplevel = fg_tid;
            if let Some(tid) = fg_tid {
                self.last_app_toplevel = Some(tid);
                self.resize_if_stale(tid);
            }
            self.freezer.force();
        }
        if !self.freezer.due(now) {
            return;
        }
        let fg = fg_tid.and_then(|tid| self.toplevel_unit(tid));
        let pip_units: Vec<_> = self
            .pips
            .iter()
            .filter_map(|p| self.toplevel_unit(p.tid))
            .collect();
        let mut bg = Vec::new();
        let mut units = Vec::new();
        if self.resources.enable && self.resources.freeze {
            for (tid, tl) in self.toplevels.iter().enumerate() {
                let Some(tl) = tl else { continue };
                let policy = self.policy_of(&tl.app_id);
                if !matches!(
                    policy,
                    sc_config::AppPolicy::Freeze | sc_config::AppPolicy::Messenger
                ) {
                    continue;
                }
                let Some(unit) = self.toplevel_unit(tid) else {
                    continue;
                };
                // A visible window never sleeps, nor the app whose video is
                // in a picture-in-picture panel, nor the one a paste asks.
                if fg.as_ref() == Some(&unit)
                    || self.clipboard_unit.as_ref() == Some(&unit)
                    || self.columns.iter().any(|(t, _)| *t == tid)
                    || pip_units.contains(&unit)
                {
                    continue;
                }
                // Caught up with the last configure it was sent (not the current
                // usable area: background apps don't follow the OSK).
                let sent = tl
                    .surface
                    .with_pending_state(|st| st.size.map(|sz| (sz.w, sz.h)));
                let ready = sent.is_some() && sent == tl.logged_size;
                units.push((tid, unit.unit.clone()));
                match bg.iter_mut().find(|(u, _, _)| *u == unit) {
                    // One scope, several windows: all must be current.
                    Some((_, _, r)) => *r &= ready,
                    None => bg.push((unit, policy, ready)),
                }
            }
        }
        self.freezer.tick(now, &self.resources, bg);
        self.frozen_toplevels = units
            .into_iter()
            .filter(|(_, u)| self.freezer.is_frozen(u))
            .map(|(tid, _)| tid)
            .collect();
    }

    /// Background apps don't follow usable-area changes (`reconfigure_toplevels`),
    /// so one coming to the front may have been sized for a stale area.
    pub(crate) fn resize_if_stale(&mut self, tid: usize) {
        let Some(tl) = self.toplevels.get(tid).and_then(|t| t.as_ref()) else {
            return;
        };
        let target = self.window_logical(Some(tid), self.layers.settled_usable());
        let (sent, fullscreen) = tl.surface.with_pending_state(|st| {
            (
                st.size.map(|sz| (sz.w, sz.h)),
                st.states.contains(xdg_toplevel::State::Fullscreen),
            )
        });
        if fullscreen || sent == Some(target) {
            return;
        }
        let surface = tl.surface.clone();
        self.configure_maximized(&surface);
    }

    pub(crate) fn toplevel_unit(&self, tid: usize) -> Option<resources::AppCgroup> {
        let tl = self.toplevels.get(tid)?.as_ref()?;
        self.client_unit(tl.surface.wl_surface())
    }

    pub(crate) fn client_unit(&self, surface: &WlSurface) -> Option<resources::AppCgroup> {
        let pid = surface.client()?.get_credentials(&self.dh).ok()?.pid;
        resources::unit_of_pid(pid)
    }

    /// `first_run` seeding is never re-triggered; new apps seed cold.
    pub(crate) fn reload_catalog(&mut self) {
        let (app_catalog, icon_cache, entries) = scan_catalog();
        self.app_catalog = app_catalog;
        self.icon_cache = icon_cache;
        // Folder indices refer to a list that just changed.
        self.folder = None;
        self.catalog_gen = self.catalog_gen.wrapping_add(1);
        reconcile_catalog(&mut self.model, &self.app_catalog, false);
        self.folders = build_folders(&entries, &self.model);
        if let Err(e) = persist::save(&self.model, &persist::state_path()) {
            warn!(?e, "failed to persist shell model after catalog reload");
        }
        // The grid draws from the springs, not the model.
        self.reflow_grid();
        // A pruned page can leave the shell past the end.
        let page_count = self.home_page_count();
        if let UiState::Home {
            page,
            page_count: pc,
            ..
        } = &mut self.ui
        {
            *pc = page_count;
            *page = (*page).min(page_count - 1);
        }
        self.needs_render = true;
    }

    /// The panel, axis-swapped while turned.
    pub(crate) fn output_size(&self) -> (i32, i32) {
        self.view_rotation().app_size(self.panel_size)
    }

    /// Logical size a non-fullscreen window is configured to, from a usable
    /// area in physical px (view space).
    pub(crate) fn maximized_logical(&self, usable: sc_layout::Rect) -> (i32, i32) {
        (
            (usable.w as f64 / self.dpi).round() as i32,
            (usable.h as f64 / self.dpi).round() as i32,
        )
    }

    /// Mapped into view space: the panel's own rects are upright panel px.
    pub(crate) fn shell_cutouts(&self) -> Vec<sc_layout::Rect> {
        let rotation = self.view_rotation();
        match &self.panel {
            Some(p) => p
                .cutouts
                .iter()
                .map(|c| rotation.map_rect(*c, self.panel_size))
                .collect(),
            None => Vec::new(),
        }
    }

    pub(crate) fn output_size_f(&self) -> (f32, f32) {
        let (w, h) = self.output_size();
        (w as f32, h as f32)
    }

    /// Below/right of exclusive zones.
    pub(crate) fn app_origin(&self) -> (f32, f32) {
        if self.foreground_is_fullscreen() {
            return (0.0, 0.0);
        }
        if let Some(column) = self.focused_column() {
            return (column.x, column.y);
        }
        let u = self.layers.usable(self.dpi);
        (u.x, u.y)
    }

    /// The lock screen is always upright.
    pub(crate) fn view_rotation(&self) -> rotation::Rotation {
        if self.session_lock.is_locked() {
            rotation::Rotation::None
        } else {
            self.rotation
        }
    }

    /// For commit-timing targets. Falls back to 60Hz: a zero would release
    /// everything at once.
    pub(crate) fn output_refresh_interval(&self) -> Duration {
        const FALLBACK: Duration = Duration::from_nanos(16_666_666);
        let Some(mode) = self.output.current_mode() else {
            return FALLBACK;
        };
        if mode.refresh <= 0 {
            return FALLBACK;
        }
        Duration::from_nanos(1_000_000_000_000u64 / mode.refresh as u64)
    }

    pub(crate) fn current_home_page(&self) -> usize {
        if let UiState::Home { page, .. } = &self.ui {
            *page
        } else {
            0
        }
    }

    /// Logs a perf summary at most once a second.
    pub(crate) fn record_and_log_frame(&mut self, frame_start: std::time::Instant) {
        let dt = frame_start.elapsed();
        self.stats.record_frame(dt);
        let animating = self.ui.needs_animation();
        let interval = self
            .last_anim_frame
            .filter(|_| animating)
            .map(|t| frame_start - t);
        self.last_anim_frame = animating.then_some(frame_start);
        self.last_frame_dt = Some((dt, interval));
        // `springchick::perf=trace`. A large `gap_ms` marks the first frame after
        // idle, the one that pays schedutil's ramp; the aggregate can't show it.
        let now = std::time::Instant::now();
        trace!(
            target: "springchick::perf",
            "frame dt_ms={:.2} gap_ms={:.1}",
            dt.as_secs_f64() * 1000.0,
            self.last_frame_end
                .map(|t| (frame_start - t).as_secs_f64() * 1000.0)
                .unwrap_or(0.0),
        );
        self.last_frame_end = Some(now);
        if self.perf_log && self.last_perf_log.elapsed() >= Duration::from_secs(1) {
            debug!(target: "springchick::perf", "{}", self.stats.format_line());
            self.last_perf_log = std::time::Instant::now();
        }
    }
}

/// `panel` is already fitted to the render size; the configured and default
/// radii are panel pixels, so they take the render scale.
pub(crate) fn resolve_card_radius(
    cfg: Option<f32>,
    panel: Option<&sc_panel::Panel>,
    scale: f64,
) -> f32 {
    let scale = scale as f32;
    cfg.map(|r| r * scale)
        .or(panel.map(|p| p.corner_radius).filter(|r| *r > 0.0))
        .unwrap_or(sc_config::DEFAULT_CARD_RADIUS * scale)
}
