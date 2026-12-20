//! `config.toml` and its `include`s. Lenient: a bad entry is dropped with a
//! warning and the rest applies, because a compositor that won't start over a
//! typo on a phone means a recovery session.
#![forbid(unsafe_code)]

pub mod style;

use serde::Deserialize;
use std::collections::BTreeMap;
use tracing::warn;

/// No lock modifiers: a stuck Caps Lock must not disable every binding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ModMask {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub logo: bool,
}

impl ModMask {
    pub const NONE: ModMask = ModMask {
        ctrl: false,
        alt: false,
        shift: false,
        logo: false,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PressKind {
    Short,
    Long,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Run through `sh -c`.
    Command(String),
    CloseApp,
    Home,
    /// DRM backend only.
    ToggleDisplay,
    VolumeUp,
    VolumeDown,
    VolumeMute,
    /// The built-in panel's backlight, through logind.
    BrightnessUp,
    BrightnessDown,
    /// The playing MPRIS player, else the first one on the bus.
    MediaPlayPause,
    MediaNext,
    MediaPrevious,
    /// Fullscreen (immersive, rotates) vs. maximized.
    ToggleFullscreen,
    Search,
    /// Toward the cards fanned behind the front one, opening the deck if
    /// needed. Hold it on a modifier: releasing the modifier commits the
    /// focused card.
    SwitcherNext,
    SwitcherPrev,
    WorkspaceUp,
    WorkspaceDown,
    /// Wide outputs: moves the front window up or down its column's stack.
    /// At the stack's ends, and everywhere else, carries it to the
    /// neighbouring workspace.
    MoveWindowUp,
    MoveWindowDown,
    /// Workspace 1 to 9, from the top.
    Workspace(u8),
    /// Locks the current workspace so it stays when it empties, or unlocks
    /// it. Locked workspaces come back on start.
    WorkspaceLock,
    /// The neighbouring column in the workspace, at the window of it that
    /// last had the focus. Stops at its ends. Without columns, the
    /// neighbouring window.
    WindowLeft,
    WindowRight,
    /// Wide outputs: the neighbouring window in the front column's stack.
    /// At the stack's ends, and everywhere else, the neighbouring workspace.
    WindowUp,
    WindowDown,
    /// Wide outputs: the first window of the column to the right joins the
    /// bottom of the front column, a vertical split. The focus stays.
    ConsumeWindowIntoColumn,
    /// Wide outputs: the front window leaves its column's stack for a
    /// column of its own directly to the right.
    ExpelWindowFromColumn,
    /// Swaps the front column with its neighbour in the workspace. Stops at
    /// its ends. Without columns, the front window with the one beside it.
    MoveWindowLeft,
    MoveWindowRight,
    /// Wide outputs: the front column's next preset width.
    CycleColumnWidth,
    /// Wide outputs: the front column one step wider or narrower, through
    /// quarters and thirds.
    GrowColumnWidth,
    ShrinkColumnWidth,
    /// Wide outputs: the front column to the whole width, and back to the
    /// width it had.
    MaximizeColumnWidth,
    /// Zoom out to every workspace, or back.
    Overview,
    /// The launcher bar across the top, or away again.
    Omnibar,
    /// The same bar listing every window by workspace.
    OmnibarOverview,
    /// The same bar naming the focused workspace.
    OmnibarRename,
    /// The same bar listing notices; with a banner up, at its notice.
    OmnibarNotices,
    /// Sends the notice banner back up.
    DismissBanner,
    /// PNG to the clipboard.
    Screenshot,
    /// Drag out a rectangle; a PNG of it to the clipboard. Escape cancels.
    ScreenshotRegion,
    /// End the session, as `ipc quit`.
    Logout,
    /// Lock the session: sc-lock, or `[main] locker`.
    Lock,
    /// Suspend, restart and power off, through logind.
    Sleep,
    Restart,
    PowerOff,
    /// Every notice, screenshot and copy goes.
    ClearNotices,
    /// The Wi-Fi drawer by the rail, or away again.
    Wifi,
    /// The drawer of any tool that is installed, the same way:
    /// `drawer:NAME`, by its id or short name. `drawer:clock` is the
    /// clock's, which has no tool.
    Drawer(String),
}

/// An action by name: what a binding's `action`, `springchick run`
/// and the omnibar call it.
#[derive(Debug)]
pub struct Named {
    pub action: Action,
    pub name: &'static str,
    /// Its omnibar row. Empty keeps it off the omnibar: the steps and holds
    /// that only make sense on a key, and what the omnibar has rows for.
    pub label: &'static str,
}

const fn named(action: Action, name: &'static str, label: &'static str) -> Named {
    Named {
        action,
        name,
        label,
    }
}

/// Every action but `Command`, which has no name; it is spelled
/// `command = "..."`.
pub const ACTIONS: &[Named] = &[
    named(Action::CloseApp, "close-app", "close window"),
    named(Action::Home, "home", "home"),
    named(Action::ToggleDisplay, "toggle-display", "screen off"),
    named(Action::VolumeUp, "volume-up", ""),
    named(Action::VolumeDown, "volume-down", ""),
    named(Action::VolumeMute, "volume-mute", "mute"),
    named(Action::BrightnessUp, "brightness-up", ""),
    named(Action::BrightnessDown, "brightness-down", ""),
    named(Action::MediaPlayPause, "media-play-pause", "play or pause"),
    named(Action::MediaNext, "media-next", "next track"),
    named(Action::MediaPrevious, "media-previous", "previous track"),
    named(Action::ToggleFullscreen, "toggle-fullscreen", "fullscreen"),
    named(Action::Search, "search", ""),
    named(Action::SwitcherNext, "switcher-next", ""),
    named(Action::SwitcherPrev, "switcher-prev", ""),
    named(Action::WorkspaceUp, "workspace-up", ""),
    named(Action::WorkspaceDown, "workspace-down", ""),
    named(Action::MoveWindowUp, "move-window-up", "move window up"),
    named(
        Action::MoveWindowDown,
        "move-window-down",
        "move window down",
    ),
    named(Action::WindowLeft, "window-left", ""),
    named(Action::WindowRight, "window-right", ""),
    named(Action::WindowUp, "window-up", ""),
    named(Action::WindowDown, "window-down", ""),
    named(
        Action::ConsumeWindowIntoColumn,
        "consume-window-into-column",
        "stack window into column",
    ),
    named(
        Action::ExpelWindowFromColumn,
        "expel-window-from-column",
        "pull window out of column",
    ),
    named(
        Action::MoveWindowLeft,
        "move-window-left",
        "move window left",
    ),
    named(
        Action::MoveWindowRight,
        "move-window-right",
        "move window right",
    ),
    named(
        Action::CycleColumnWidth,
        "cycle-column-width",
        "cycle column width",
    ),
    named(Action::GrowColumnWidth, "grow-column-width", ""),
    named(Action::ShrinkColumnWidth, "shrink-column-width", ""),
    named(
        Action::MaximizeColumnWidth,
        "maximize-column-width",
        "maximize column",
    ),
    named(Action::Overview, "overview", "zoom out"),
    named(Action::Omnibar, "omnibar", ""),
    named(Action::OmnibarOverview, "omnibar-overview", ""),
    named(Action::OmnibarRename, "omnibar-rename", ""),
    named(Action::WorkspaceLock, "workspace-lock", "lock workspace"),
    named(Action::OmnibarNotices, "omnibar-notices", ""),
    named(Action::DismissBanner, "dismiss-banner", ""),
    named(Action::Workspace(1), "workspace-1", ""),
    named(Action::Workspace(2), "workspace-2", ""),
    named(Action::Workspace(3), "workspace-3", ""),
    named(Action::Workspace(4), "workspace-4", ""),
    named(Action::Workspace(5), "workspace-5", ""),
    named(Action::Workspace(6), "workspace-6", ""),
    named(Action::Workspace(7), "workspace-7", ""),
    named(Action::Workspace(8), "workspace-8", ""),
    named(Action::Workspace(9), "workspace-9", ""),
    named(Action::Screenshot, "screenshot", "screenshot"),
    named(
        Action::ScreenshotRegion,
        "screenshot-region",
        "screenshot a region",
    ),
    named(Action::Logout, "logout", "log out"),
    named(Action::Lock, "lock", "lock"),
    named(Action::Sleep, "sleep", "sleep"),
    named(Action::Restart, "restart", "restart"),
    named(Action::PowerOff, "power-off", "power off"),
    named(
        Action::ClearNotices,
        "clear-notices",
        "clear notice history",
    ),
    named(Action::Wifi, "wifi", "wi-fi"),
];

impl Action {
    pub fn from_name(name: &str) -> Option<Action> {
        if let Some(drawer) = name.strip_prefix("drawer:") {
            return drawer_name(drawer).then(|| Action::Drawer(drawer.into()));
        }
        ACTIONS
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.action.clone())
    }

    /// `command` for a `Command`, `drawer` for a `Drawer`.
    pub fn name(&self) -> &'static str {
        if let Action::Drawer(_) = self {
            return "drawer";
        }
        ACTIONS
            .iter()
            .find(|a| &a.action == self)
            .map_or("command", |a| a.name)
    }

    /// The omnibar asks twice: there is no way back from these.
    pub fn confirms(&self) -> bool {
        matches!(self, Action::Logout | Action::Restart | Action::PowerOff)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    /// xkb keysym name.
    pub key: String,
    /// Chord partners: fires as soon as `key` and all of these are down, in any
    /// order. `mods` and `press` don't apply.
    pub with: Vec<String>,
    pub mods: ModMask,
    pub press: PressKind,
    pub action: Action,
}

/// What fires a binding: the keys (a chord's in any order), mods and press.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
    keys: Vec<String>,
    mods: ModMask,
    press: PressKind,
}

/// Shift is only a modifier, so `p` and `P` name the same trigger. Keysym
/// resolution does the same fold, so this only has to cover what triggers
/// compare by: single-character names and the one shifted name xkb hands out
/// for a non-letter (Shift+Tab's ISO_Left_Tab).
pub fn fold_key_name(name: &str) -> String {
    if name == "ISO_Left_Tab" {
        return "Tab".to_string();
    }
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => c.to_lowercase().collect(),
        _ => name.to_string(),
    }
}

impl Trigger {
    fn new(key: &str, with: &[String], mods: ModMask, press: PressKind) -> Trigger {
        if with.is_empty() {
            return Trigger {
                keys: vec![fold_key_name(key)],
                mods,
                press,
            };
        }
        let mut keys: Vec<String> = std::iter::once(key)
            .chain(with.iter().map(String::as_str))
            .map(fold_key_name)
            .collect();
        keys.sort();
        // A chord fires on press, with no mods.
        Trigger {
            keys,
            mods: ModMask::NONE,
            press: PressKind::Short,
        }
    }
}

impl Binding {
    pub fn trigger(&self) -> Trigger {
        Trigger::new(&self.key, &self.with, self.mods, self.press)
    }

    /// The keys as the omnibar shows them: `Super+Shift+f`, `hold
    /// XF86PowerOff`, a chord's keys joined the same way.
    pub fn keys(&self) -> String {
        if !self.with.is_empty() {
            let keys: Vec<&str> = std::iter::once(&self.key)
                .chain(&self.with)
                .map(String::as_str)
                .collect();
            return keys.join("+");
        }
        let mods = [
            (self.mods.logo, "Super"),
            (self.mods.ctrl, "Ctrl"),
            (self.mods.alt, "Alt"),
            (self.mods.shift, "Shift"),
        ];
        let keys: Vec<&str> = mods
            .iter()
            .filter_map(|&(held, name)| held.then_some(name))
            .chain([self.key.as_str()])
            .collect();
        match self.press {
            PressKind::Short => keys.join("+"),
            PressKind::Long => format!("hold {}", keys.join("+")),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub long_press_ms: u64,
    /// Advertised via `wp_fractional_scale`; fractional values are fine.
    pub dpi: f64,
    /// `0` disables idle blanking.
    pub idle_blank_secs: u64,
    /// Physical px, for the switcher deck and drag-lift card; other radii scale
    /// from it. `None` (`"auto"`): the panel's corner radius, else
    /// [`DEFAULT_CARD_RADIUS`].
    pub card_radius: Option<f32>,
    /// An image behind Home, over `[theme] background`.
    pub wallpaper: Option<PathBuf>,
    /// Replaces `wallpaper` while the colour scheme is light.
    pub wallpaper_light: Option<PathBuf>,
    /// Also draw the wallpaper behind the columns, in place of `[theme]
    /// background` in the gaps.
    pub wallpaper_behind_windows: bool,
    /// For demo recordings.
    pub show_touches: bool,
    /// Also write each screenshot to `$XDG_PICTURES_DIR/Screenshots/`.
    pub save_screenshots: bool,
    pub pointers: Pointers,
    /// The touchpad swipe that scrolls through columns and workspaces.
    pub swipe: Swipe,
    /// The hand the switcher is laid out for.
    pub side: Side,
    pub layout: Layout,
    /// Keep the focused column mid-view on a wide output, instead of
    /// scrolling only as far as needed.
    pub center_focused_column: bool,
    /// Workspace names beside the minimap's strips.
    pub minimap_names: bool,
    /// Lock the session whenever the panel goes dark.
    pub lock_on_blank: bool,
    /// A `sh -c` command that locks the session (an `ext-session-lock-v1`
    /// client such as swaylock), run when logind asks the session to lock and
    /// for the `lock` action. Empty: sc-lock.
    pub locker: String,
    /// Tell top-level windows to drop client-side titlebars. Dialogs keep CSD
    /// so GTK file choosers still get their Open/Cancel header bar.
    pub prefer_no_csd: bool,
    pub uclamp_min: UclampMin,
    pub gpu_min_mhz: GpuMinMhz,
    /// Only where the connector reports `vrr_capable`.
    pub vrr: bool,
    /// How long an accelerometer reading must hold before turning. `0` turns
    /// immediately.
    pub rotation_settle_ms: u64,
    /// Each half of the rotation dip-to-black. `0` swaps instantly.
    pub rotation_fade_ms: u64,
    /// Turn Home and ordinary windows too, not just fullscreen apps. The
    /// `rotation` ipc verb overrides it for the session.
    pub rotate_ui: bool,
    /// Run via `sh -c` once the Wayland socket exists, for setups without
    /// systemd user units. Ignored on reload.
    pub startup: Vec<String>,
    pub resources: Resources,
    pub xkb: Xkb,
    pub predict: Predict,
    pub rex: Rex,
    pub clock: Clock,
    pub omnibar: Omnibar,
    pub bar: Bar,
    pub theme: Theme,
    pub osk: OskColors,
    /// `[osk] haptics`: a feedbackd `button-pressed` on each key down.
    pub osk_haptics: bool,
    pub bindings: Vec<Binding>,
    /// `action = "none"`: triggers the file takes away from the built-ins.
    pub freed: Vec<Trigger>,
    /// Why each dropped `[[keybinds.binding]]` was dropped, for the reload reply.
    pub skipped: Vec<String>,
}

/// What libinput is asked of one kind of pointing device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pointing {
    /// Content follows the fingers, or the wheel.
    pub natural_scroll: bool,
    /// The primary and secondary buttons swap. Taps keep theirs.
    pub left_handed: bool,
}

/// `[main]`'s pointing options, applied to a device as it is added and to
/// all of them on reload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pointers {
    pub touchpad: Pointing,
    /// Anything else that points: mice, trackballs, pointing sticks.
    pub mouse: Pointing,
}

impl Pointers {
    pub fn of(&self, touchpad: bool) -> Pointing {
        if touchpad {
            self.touchpad
        } else {
            self.mouse
        }
    }
}

/// Which edge the switcher keeps its front card, title row and workspace
/// dots by. `Left` mirrors all three for left-handed use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Side {
    Left,
    #[default]
    Right,
}

/// How an app level shows a workspace: one window at a time (the phone), or
/// its windows tiled as columns beside a rail (a desktop).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layout {
    /// Columns on a wide output ([`Layout::columns`]).
    #[default]
    Auto,
    Deck,
    Columns,
}

impl Layout {
    /// A wide output's height is at most 70% of its width.
    const WIDE_MAX_HEIGHT: f32 = 0.7;

    /// Whether a view of this size (any unit) is wide.
    pub fn wide(width: f32, height: f32) -> bool {
        height <= width * Self::WIDE_MAX_HEIGHT
    }

    /// Whether a panel of this size (any unit) tiles columns. The panel as
    /// mounted, not as held: a phone on its side is still a phone.
    pub fn columns(self, width: f32, height: f32) -> bool {
        match self {
            Layout::Auto => Self::wide(width, height),
            Layout::Deck => false,
            Layout::Columns => true,
        }
    }
}

/// The uinput device name of springchick's on-screen keyboard. It types
/// letters like hardware, but must not count as one and hide itself.
pub const OSK_DEVICE_NAME: &str = "springchick osk";

/// Word completion on the on-screen keyboard. It always completes words you
/// have typed before; `dictionaries` adds cold-start suggestions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Predict {
    /// Word list names (`"nb"`, `"en_US"`), each `springchick/predict/NAME.txt`
    /// in the XDG data dirs. Several make the keyboard bilingual.
    pub dictionaries: Vec<String>,
}

/// A drawer's tool can be called this in `drawer:NAME`: its id, such as
/// `org.example.mpd`, or its short name.
pub fn drawer_name(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    !name.is_empty() && name.chars().all(plain)
}

/// How Rex sessions are made and shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rex {
    /// The terminal key makes a session on this machine's server rather
    /// than a plain terminal, and that server's sessions come back on start.
    pub local_terminals: bool,
}

impl Default for Rex {
    fn default() -> Self {
        Self {
            local_terminals: true,
        }
    }
}

/// The drawer under the rail's clock.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Clock {
    /// `[clock] zones`: other places to tell the time of, in the file's
    /// order, each a name in the tz database with what `[clock] names`
    /// calls it, if anything.
    pub zones: Vec<(String, Option<String>)>,
}

/// `[omnibar]`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Omnibar {
    /// `[omnibar] providers`: which installed tools may add rows to the
    /// launcher, and so are sent what is typed there.
    pub providers: Providers,
}

/// Which tools may add rows to the omnibar's launcher.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Providers {
    /// Every tool whose manifest says it answers.
    #[default]
    All,
    /// No tool.
    None,
    /// These, by id, their rows in this order.
    Only(Vec<String>),
}

impl Providers {
    /// Where the tool `id`'s rows come among the providers', or `None` when
    /// it is not to be asked. With [`Providers::All`] every tool is at 0, for
    /// the caller to order by id.
    pub fn place(&self, id: &str) -> Option<usize> {
        match self {
            Providers::All => Some(0),
            Providers::None => None,
            Providers::Only(ids) => ids.iter().position(|i| i == id),
        }
    }
}

/// `[bar]`: the rail.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bar {
    /// Hold still what would otherwise fade: the charging battery dot.
    pub reduce_motion: bool,
    /// `[bar] rail`: the icons at the rail's foot, top to bottom. `None`
    /// shows every one the machine has.
    pub rail: Option<Vec<RailIcon>>,
}

/// An icon at the foot of the rail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RailIcon {
    Assistant,
    /// The coding agents in attached Rex sessions: the controls'
    /// Agents tool.
    Agents,
    Tailscale,
    /// The controls' Switches tool: airplane mode, the torch and the like.
    Switches,
    Displays,
    Sound,
    Bluetooth,
    Cellular,
    Wifi,
    Battery,
}

impl RailIcon {
    /// Top to bottom, as the rail shows them unconfigured.
    pub const ALL: [RailIcon; 10] = [
        RailIcon::Assistant,
        RailIcon::Agents,
        RailIcon::Tailscale,
        RailIcon::Switches,
        RailIcon::Displays,
        RailIcon::Sound,
        RailIcon::Bluetooth,
        RailIcon::Cellular,
        RailIcon::Wifi,
        RailIcon::Battery,
    ];

    pub fn name(self) -> &'static str {
        match self {
            RailIcon::Assistant => "assistant",
            RailIcon::Agents => "agents",
            RailIcon::Tailscale => "tailscale",
            RailIcon::Switches => "switches",
            RailIcon::Displays => "displays",
            RailIcon::Sound => "sound",
            RailIcon::Bluetooth => "bluetooth",
            RailIcon::Cellular => "cellular",
            RailIcon::Wifi => "wifi",
            RailIcon::Battery => "battery",
        }
    }
}

/// Shell and search colours, `0xRRGGBB`. Alpha stays with each use, so one
/// colour can be a solid label and a faint highlight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    pub background: u32,
    pub surface: u32,
    pub foreground: u32,
    pub muted: u32,
    /// Fainter than `muted`: the rail's empty workspaces.
    pub dim: u32,
    pub danger: u32,
    pub badge: u32,
    pub warning: u32,
    pub highlight: u32,
    /// Fills that carry a `foreground` symbol: a control that is on.
    pub accent: u32,
    pub positive: u32,
    /// The rail's battery dot while charging.
    pub charging: u32,
}

impl Default for Theme {
    fn default() -> Self {
        Theme {
            background: 0x141210,
            surface: 0x1a1815,
            foreground: 0xede8de,
            muted: 0x857e75,
            dim: 0x4a4640,
            danger: 0xd95050,
            badge: 0xd95050,
            warning: 0xe07800,
            highlight: 0xe07800,
            accent: 0x4a9f82,
            positive: 0x48a068,
            charging: 0x6aa3f0,
        }
    }
}

/// On-screen keyboard colours, `0xRRGGBB`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OskColors {
    pub bg: u32,
    pub key: u32,
    pub function_key: u32,
    pub pressed: u32,
    pub latched: u32,
    pub ink: u32,
    pub ink_on_latched: u32,
    pub selected: u32,
}

impl Default for OskColors {
    fn default() -> Self {
        OskColors {
            bg: 0x1c1c1e,
            key: 0x6b6b70,
            function_key: 0x46464a,
            pressed: 0x9a9aa0,
            latched: 0xe5e5ea,
            ink: 0xffffff,
            ink_on_latched: 0x000000,
            selected: 0x0a84ff,
        }
    }
}

fn parse_rail(names: &[String]) -> Vec<RailIcon> {
    let mut icons = Vec::new();
    for name in names {
        match RailIcon::ALL.into_iter().find(|i| i.name() == name) {
            Some(icon) if !icons.contains(&icon) => icons.push(icon),
            Some(_) => {}
            None => warn!(%name, "unknown rail icon, ignored"),
        }
    }
    icons
}

/// `"#rrggbb"`; anything else keeps `default`.
fn parse_color(key: &str, v: Option<&toml::Value>, default: u32) -> u32 {
    let Some(v) = v else { return default };
    v.as_str()
        .and_then(|s| s.strip_prefix('#'))
        .filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .and_then(|h| u32::from_str_radix(h, 16).ok())
        .unwrap_or_else(|| {
            warn!(key, value = %v, "colour is not #rrggbb, using default");
            default
        })
}

fn parse_theme(raw: Option<RawTheme>) -> Theme {
    let d = Theme::default();
    let Some(t) = raw else { return d };
    Theme {
        background: parse_color("background", t.background.as_ref(), d.background),
        surface: parse_color("surface", t.surface.as_ref(), d.surface),
        foreground: parse_color("foreground", t.foreground.as_ref(), d.foreground),
        muted: parse_color("muted", t.muted.as_ref(), d.muted),
        dim: parse_color("dim", t.dim.as_ref(), d.dim),
        danger: parse_color("danger", t.danger.as_ref(), d.danger),
        badge: parse_color("badge", t.badge.as_ref(), d.badge),
        warning: parse_color("warning", t.warning.as_ref(), d.warning),
        highlight: parse_color("highlight", t.highlight.as_ref(), d.highlight),
        accent: parse_color("accent", t.accent.as_ref(), d.accent),
        positive: parse_color("positive", t.positive.as_ref(), d.positive),
        charging: parse_color("charging", t.charging.as_ref(), d.charging),
    }
}

/// The seat keymap, as xkbcommon names it. Empty fields fall back to
/// `XKB_DEFAULT_*`, then xkbcommon's own defaults (`us`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Xkb {
    pub model: String,
    /// Comma-separated; switch between them with a `grp:` option.
    pub layout: String,
    pub variant: String,
    pub options: String,
    /// Milliseconds a key is held before it repeats.
    pub repeat_delay: u32,
    /// Repeats per second; `0` turns repeat off.
    pub repeat_rate: u32,
}

impl Default for Xkb {
    fn default() -> Self {
        Self {
            model: String::new(),
            layout: String::new(),
            variant: String::new(),
            options: String::new(),
            repeat_delay: DEFAULT_REPEAT_DELAY_MS,
            repeat_rate: DEFAULT_REPEAT_RATE,
        }
    }
}

pub const DEFAULT_REPEAT_DELAY_MS: u32 = 500;
pub const DEFAULT_REPEAT_RATE: u32 = 25;

/// Focused app vs. background resource limits, applied as properties on each
/// app's systemd scope cgroup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resources {
    /// Off leaves every app at the systemd defaults.
    pub enable: bool,
    /// Proportional: only decides who yields under contention, never caps.
    pub fg_cpu_weight: u32,
    pub bg_cpu_weight: u32,
    /// Systemd spelling (`"512M"`, `"infinity"`). Throttle-and-reclaim, not a
    /// kill. Set below real usage it reclaims continuously and costs power,
    /// hence `"infinity"` until measured per device.
    pub bg_memory_high: String,
    /// Percentage of one core (`"30%"`, `"infinity"`), shared by the whole
    /// cgroup. This is what saves power: a weight does nothing for an app
    /// spinning alone on an idle phone. Too low slows legitimate background work.
    pub bg_cpu_quota: String,
    /// `"auto"` (the efficiency cluster, derived from `cpu_capacity`), `"off"`,
    /// or a list (`"0-3"`). Auto disables itself on symmetric CPUs.
    pub bg_allowed_cpus: String,
    /// Freeze background apps (`cgroup.freeze`) after `freeze_delay_secs`.
    pub freeze: bool,
    pub freeze_delay_secs: u64,
    /// Messengers thaw for `freeze_wake_for_secs` every `freeze_wake_secs` so
    /// notifications get through.
    pub freeze_wake_secs: u64,
    pub freeze_wake_for_secs: u64,
    /// Per-app policy by catalog id, overriding the category default.
    pub apps: BTreeMap<String, AppPolicy>,
}

/// What a background app gets. The default comes from its `.desktop`
/// categories (`sc_compositor::resources`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppPolicy {
    /// Never touched, not even throttled.
    Ignore,
    /// CPU weight/quota/pinning only.
    Throttle,
    /// Throttle, then freeze after the delay.
    Freeze,
    /// Freeze with periodic wake-ups.
    Messenger,
}

impl std::str::FromStr for AppPolicy {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, ()> {
        Ok(match s {
            "ignore" => AppPolicy::Ignore,
            "throttle" => AppPolicy::Throttle,
            "freeze" => AppPolicy::Freeze,
            "messenger" => AppPolicy::Messenger,
            _ => return Err(()),
        })
    }
}

/// Without a floor the render thread decays onto the little cluster at a low
/// OPP and the first frames of a touch are slow (FP5: 11.78ms vs 11.11ms
/// budget, 6/6 over; with a floor 8.88ms, 0/6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UclampMin {
    /// Just above the little cluster's `cpu_capacity`, the migration knee.
    /// Disables itself on symmetric CPUs.
    Auto,
    Off,
    /// Kernel 0..=1024 scale.
    Fixed(u32),
}

/// GPU devfreq `min_freq` held while drawing, for the same ramp-up reason as
/// [`UclampMin`]. Needs `min_freq` writable (the NixOS module's udev rule).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuMinMhz {
    /// The lowest OPP at or above half the GPU's top clock.
    Auto,
    Off,
    Fixed(u32),
}

/// 800ms so a volume nudge doesn't cross into the long press.
pub const DEFAULT_LONG_PRESS_MS: u64 = 800;

/// The FP5 panel is illegible at 1:1.
pub const DEFAULT_DPI: f64 = 3.0;

pub const DEFAULT_IDLE_BLANK_SECS: u64 = 600;

/// Without a known panel shape.
pub const DEFAULT_CARD_RADIUS: f32 = 120.0;

pub const DEFAULT_SHOW_TOUCHES: bool = false;

pub const DEFAULT_SAVE_SCREENSHOTS: bool = true;

pub const DEFAULT_POINTERS: Pointers = Pointers {
    touchpad: Pointing {
        natural_scroll: true,
        left_handed: false,
    },
    mouse: Pointing {
        natural_scroll: false,
        left_handed: false,
    },
};

/// A touchpad swipe through columns or between workspaces.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Swipe {
    pub fingers: u32,
    /// View movement per unit of finger movement, unaccelerated.
    pub speed: f64,
    /// Logical px the view moves before letting go changes column or
    /// workspace.
    pub threshold: f64,
}

impl Default for Swipe {
    fn default() -> Self {
        Self {
            fingers: 3,
            speed: 1.0,
            threshold: 40.0,
        }
    }
}

fn parse_swipe(main: &RawMain) -> Swipe {
    let d = Swipe::default();
    let fingers = match main.swipe_fingers {
        None => d.fingers,
        Some(n @ 3..=5) => n,
        Some(n) => {
            warn!(swipe_fingers = n, "swipe_fingers must be 3..=5, using 3");
            d.fingers
        }
    };
    let speed = match main.swipe_speed {
        None => d.speed,
        Some(v) if v.is_finite() && v > 0.0 => v,
        Some(v) => {
            warn!(swipe_speed = v, "swipe_speed must be above 0, using 1");
            d.speed
        }
    };
    let threshold = match main.swipe_threshold {
        None => d.threshold,
        Some(v) if v.is_finite() && v >= 0.0 => v,
        Some(v) => {
            warn!(
                swipe_threshold = v,
                "swipe_threshold must be 0 or more, using 40"
            );
            d.threshold
        }
    };
    Swipe {
        fingers,
        speed,
        threshold,
    }
}

pub const DEFAULT_PREFER_NO_CSD: bool = true;

pub const DEFAULT_UCLAMP_MIN: UclampMin = UclampMin::Auto;

pub const DEFAULT_GPU_MIN_MHZ: GpuMinMhz = GpuMinMhz::Auto;

pub const DEFAULT_VRR: bool = true;

pub const DEFAULT_ROTATION_SETTLE_MS: u64 = 400;

pub const DEFAULT_ROTATION_FADE_MS: u64 = 130;
pub const DEFAULT_ROTATE_UI: bool = false;

impl Default for Resources {
    /// The compositor sits above both CPU weights at 200 (`nix/module.nix`).
    fn default() -> Resources {
        Resources {
            enable: true,
            fg_cpu_weight: 100,
            bg_cpu_weight: 20,
            bg_memory_high: "infinity".to_string(),
            bg_cpu_quota: "30%".to_string(),
            bg_allowed_cpus: "auto".to_string(),
            freeze: true,
            freeze_delay_secs: 60,
            freeze_wake_secs: 30,
            freeze_wake_for_secs: 3,
            apps: BTreeMap::new(),
        }
    }
}

fn parse_resources(raw: Option<RawResources>) -> Resources {
    let d = Resources::default();
    let Some(raw) = raw else { return d };
    // systemd's CPUWeight range.
    let weight = |v: Option<u32>, name: &str, default: u32| match v {
        Some(w) if (1..=10_000).contains(&w) => w,
        Some(w) => {
            warn!(value = w, name, "cpu weight must be 1..=10000");
            default
        }
        None => default,
    };
    let bg_memory_high = match raw.bg_memory_high {
        Some(s) if is_memory_size(&s) => s,
        Some(s) => {
            warn!(value = %s, "bg_memory_high must be a systemd size (\"512M\") or \"infinity\"");
            d.bg_memory_high
        }
        None => d.bg_memory_high,
    };
    let bg_cpu_quota = match raw.bg_cpu_quota {
        Some(s) if is_cpu_quota(&s) => s,
        Some(s) => {
            warn!(value = %s, "bg_cpu_quota must be a percentage (\"30%\") or \"infinity\"");
            d.bg_cpu_quota
        }
        None => d.bg_cpu_quota,
    };
    let bg_allowed_cpus = match raw.bg_allowed_cpus {
        Some(s) if is_cpu_list(&s) => s,
        Some(s) => {
            warn!(value = %s, "bg_allowed_cpus must be \"auto\", \"off\", or a CPU list (\"0-3\")");
            d.bg_allowed_cpus
        }
        None => d.bg_allowed_cpus,
    };
    let apps = raw
        .apps
        .into_iter()
        .filter_map(|(id, policy)| match policy.as_str().map(str::parse) {
            Some(Ok(p)) => Some((id, p)),
            _ => {
                warn!(app = %id, value = %policy, "app policy must be ignore, throttle, freeze or messenger");
                None
            }
        })
        .collect();
    Resources {
        enable: raw.enable.unwrap_or(d.enable),
        fg_cpu_weight: weight(raw.fg_cpu_weight, "fg_cpu_weight", d.fg_cpu_weight),
        bg_cpu_weight: weight(raw.bg_cpu_weight, "bg_cpu_weight", d.bg_cpu_weight),
        bg_memory_high,
        bg_cpu_quota,
        bg_allowed_cpus,
        freeze: raw.freeze.unwrap_or(d.freeze),
        freeze_delay_secs: raw.freeze_delay_secs.unwrap_or(d.freeze_delay_secs),
        freeze_wake_secs: raw.freeze_wake_secs.unwrap_or(d.freeze_wake_secs),
        freeze_wake_for_secs: raw.freeze_wake_for_secs.unwrap_or(d.freeze_wake_for_secs),
        apps,
    }
}

/// `auto`, `off`, or an `AllowedCPUs` list (`0`, `0-3`, `0-1,4`).
fn is_cpu_list(s: &str) -> bool {
    if s == "auto" || s == "off" {
        return true;
    }
    !s.is_empty()
        && s.split(',').all(|part| {
            let mut ends = part.split('-');
            let ok = |v: Option<&str>| {
                v.is_some_and(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()))
            };
            ok(ends.next()) && ends.next().is_none_or(|e| !e.is_empty() && ok(Some(e)))
        })
}

/// `infinity` or a percentage; over 100% means more than one core.
fn is_cpu_quota(s: &str) -> bool {
    if s.eq_ignore_ascii_case("infinity") {
        return true;
    }
    match s.strip_suffix('%') {
        Some(n) => !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

/// `infinity`, a percentage, or bytes with an optional suffix. Checked here
/// because the `systemctl` call is fire-and-forget.
fn is_memory_size(s: &str) -> bool {
    if s.eq_ignore_ascii_case("infinity") {
        return true;
    }
    let (digits, suffix) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    !digits.is_empty()
        && matches!(
            suffix,
            "" | "%" | "K" | "M" | "G" | "T" | "Ki" | "Mi" | "Gi" | "Ti"
        )
}

/// `"auto"` or px; negative clamps to 0.
fn parse_card_radius(v: Option<&toml::Value>) -> Option<f32> {
    match v? {
        toml::Value::Float(f) => Some((*f as f32).max(0.0)),
        toml::Value::Integer(n) => Some((*n as f32).max(0.0)),
        toml::Value::String(s) if s.eq_ignore_ascii_case("auto") => None,
        other => {
            warn!(value = %other, "card_radius must be \"auto\" or px");
            None
        }
    }
}

/// `"all"`, `"none"`, or a list of tool ids. A value that can't be read asks
/// nobody, not everybody: what is typed goes to these programs.
fn parse_providers(v: &toml::Value) -> Providers {
    match v {
        toml::Value::String(s) if s == "all" => Providers::All,
        toml::Value::String(s) if s == "none" => Providers::None,
        toml::Value::Array(items) => {
            let mut ids: Vec<String> = Vec::new();
            for item in items {
                match item.as_str().map(str::trim) {
                    Some(id) if !id.is_empty() => {
                        if !ids.iter().any(|i| i == id) {
                            ids.push(id.to_string());
                        }
                    }
                    _ => warn!(value = %item, "omnibar providers entries must be tool ids"),
                }
            }
            Providers::Only(ids)
        }
        other => {
            warn!(value = %other, "omnibar providers must be \"all\", \"none\" or a list of tool ids");
            Providers::None
        }
    }
}

/// `"auto"`, `"off"`, or MHz (`0` = off).
fn parse_gpu_min_mhz(v: Option<&toml::Value>) -> GpuMinMhz {
    let Some(v) = v else {
        return DEFAULT_GPU_MIN_MHZ;
    };
    match v {
        toml::Value::String(s) => match s.to_ascii_lowercase().as_str() {
            "auto" => GpuMinMhz::Auto,
            "off" | "false" | "none" => GpuMinMhz::Off,
            _ => {
                warn!(value = %s, "gpu_min_mhz must be \"auto\", \"off\", or MHz");
                DEFAULT_GPU_MIN_MHZ
            }
        },
        toml::Value::Integer(0) => GpuMinMhz::Off,
        toml::Value::Integer(n) if (1..=100_000).contains(n) => GpuMinMhz::Fixed(*n as u32),
        other => {
            warn!(value = %other, "gpu_min_mhz must be \"auto\", \"off\", or MHz");
            DEFAULT_GPU_MIN_MHZ
        }
    }
}

/// `"auto"`, `"off"`, or 0..=1024 (`0` = off).
fn parse_uclamp_min(v: Option<&toml::Value>) -> UclampMin {
    let Some(v) = v else {
        return DEFAULT_UCLAMP_MIN;
    };
    match v {
        toml::Value::String(s) => match s.to_ascii_lowercase().as_str() {
            "auto" => UclampMin::Auto,
            "off" | "false" | "none" => UclampMin::Off,
            _ => {
                warn!(value = %s, "uclamp_min must be \"auto\", \"off\", or 0..=1024");
                DEFAULT_UCLAMP_MIN
            }
        },
        toml::Value::Integer(0) => UclampMin::Off,
        toml::Value::Integer(n) if (1..=1024).contains(n) => UclampMin::Fixed(*n as u32),
        other => {
            warn!(value = %other, "uclamp_min must be \"auto\", \"off\", or 0..=1024");
            DEFAULT_UCLAMP_MIN
        }
    }
}

/// The documented example is the built-in behavior, so the two can't drift.
const DEFAULT_TOML: &str = include_str!("../../../config.example.toml");

/// The `[keybinds]` table.
#[derive(Deserialize, Default)]
struct RawConfig {
    long_press_ms: Option<u64>,
    #[serde(default)]
    binding: Vec<RawBinding>,
    #[serde(flatten)]
    unknown: toml::Table,
}

#[derive(Deserialize, Default)]
struct RawConfigFile {
    main: Option<RawMain>,
    keybinds: Option<RawConfig>,
    resources: Option<RawResources>,
    xkb: Option<RawXkb>,
    predict: Option<RawPredict>,
    rex: Option<RawRex>,
    clock: Option<RawClock>,
    omnibar: Option<RawOmnibar>,
    bar: Option<RawBar>,
    theme: Option<RawTheme>,
    osk: Option<RawOsk>,
    #[serde(flatten)]
    unknown: toml::Table,
}

#[derive(Deserialize, Default)]
struct RawTheme {
    background: Option<toml::Value>,
    surface: Option<toml::Value>,
    foreground: Option<toml::Value>,
    muted: Option<toml::Value>,
    dim: Option<toml::Value>,
    danger: Option<toml::Value>,
    badge: Option<toml::Value>,
    warning: Option<toml::Value>,
    highlight: Option<toml::Value>,
    accent: Option<toml::Value>,
    positive: Option<toml::Value>,
    charging: Option<toml::Value>,
    #[serde(flatten)]
    unknown: toml::Table,
}

#[derive(Deserialize, Default)]
struct RawOsk {
    bg: Option<toml::Value>,
    key: Option<toml::Value>,
    function_key: Option<toml::Value>,
    pressed: Option<toml::Value>,
    latched: Option<toml::Value>,
    ink: Option<toml::Value>,
    ink_on_latched: Option<toml::Value>,
    selected: Option<toml::Value>,
    haptics: Option<bool>,
    #[serde(flatten)]
    unknown: toml::Table,
}

#[derive(Deserialize, Default)]
struct RawPredict {
    dictionaries: Option<Vec<String>>,
    #[serde(flatten)]
    unknown: toml::Table,
}

#[derive(Deserialize, Default)]
struct RawRex {
    local_terminals: Option<bool>,
    #[serde(flatten)]
    unknown: toml::Table,
}

#[derive(Deserialize, Default)]
struct RawClock {
    zones: Option<Vec<String>>,
    names: Option<BTreeMap<String, String>>,
    #[serde(flatten)]
    unknown: toml::Table,
}

#[derive(Deserialize, Default)]
struct RawOmnibar {
    providers: Option<toml::Value>,
    #[serde(flatten)]
    unknown: toml::Table,
}

#[derive(Deserialize, Default)]
struct RawBar {
    reduce_motion: Option<bool>,
    rail: Option<Vec<String>>,
    #[serde(flatten)]
    unknown: toml::Table,
}

#[derive(Deserialize, Default)]
struct RawXkb {
    model: Option<String>,
    layout: Option<String>,
    variant: Option<String>,
    options: Option<String>,
    repeat_delay: Option<u32>,
    repeat_rate: Option<u32>,
    #[serde(flatten)]
    unknown: toml::Table,
}

#[derive(Deserialize, Default)]
struct RawResources {
    enable: Option<bool>,
    fg_cpu_weight: Option<u32>,
    bg_cpu_weight: Option<u32>,
    bg_memory_high: Option<String>,
    bg_cpu_quota: Option<String>,
    bg_allowed_cpus: Option<String>,
    freeze: Option<bool>,
    freeze_delay_secs: Option<u64>,
    freeze_wake_secs: Option<u64>,
    freeze_wake_for_secs: Option<u64>,
    #[serde(default)]
    apps: BTreeMap<String, toml::Value>,
    #[serde(flatten)]
    unknown: toml::Table,
}

#[derive(Deserialize, Default)]
struct RawMain {
    dpi: Option<f64>,
    idle_blank_secs: Option<u64>,
    card_radius: Option<toml::Value>,
    wallpaper: Option<PathBuf>,
    wallpaper_light: Option<PathBuf>,
    wallpaper_behind_windows: Option<bool>,
    show_touches: Option<bool>,
    save_screenshots: Option<bool>,
    natural_scroll: Option<bool>,
    mouse_natural_scroll: Option<bool>,
    touchpad_left_handed: Option<bool>,
    mouse_left_handed: Option<bool>,
    swipe_fingers: Option<u32>,
    swipe_speed: Option<f64>,
    swipe_threshold: Option<f64>,
    side: Option<String>,
    layout: Option<String>,
    center_focused_column: Option<bool>,
    minimap_names: Option<bool>,
    lock_on_blank: Option<bool>,
    locker: Option<String>,
    prefer_no_csd: Option<bool>,
    uclamp_min: Option<toml::Value>,
    gpu_min_mhz: Option<toml::Value>,
    vrr: Option<bool>,
    rotation_settle_ms: Option<u64>,
    rotation_fade_ms: Option<u64>,
    rotate_ui: Option<bool>,
    #[serde(default)]
    startup: Vec<String>,
    #[serde(flatten)]
    unknown: toml::Table,
}

#[derive(Deserialize)]
struct RawBinding {
    key: String,
    #[serde(default)]
    with: Vec<String>,
    #[serde(default)]
    mods: Vec<String>,
    press: Option<String>,
    command: Option<String>,
    action: Option<String>,
    #[serde(flatten)]
    unknown: toml::Table,
}

/// Keys serde ignored, dotted. Returned rather than logged so the test can see
/// them; `[xkbd]` instead of `[xkb]` is silent otherwise.
fn unknown_keys(file: &RawConfigFile) -> Vec<String> {
    let mut out = Vec::new();
    let mut add = |prefix: &str, table: &toml::Table| {
        out.extend(table.keys().map(|k| format!("{prefix}{k}")));
    };
    add("", &file.unknown);
    if let Some(main) = &file.main {
        add("main.", &main.unknown);
    }
    if let Some(xkb) = &file.xkb {
        add("xkb.", &xkb.unknown);
    }
    if let Some(predict) = &file.predict {
        add("predict.", &predict.unknown);
    }
    if let Some(rex) = &file.rex {
        add("rex.", &rex.unknown);
    }
    if let Some(clock) = &file.clock {
        add("clock.", &clock.unknown);
    }
    if let Some(omnibar) = &file.omnibar {
        add("omnibar.", &omnibar.unknown);
    }
    if let Some(bar) = &file.bar {
        add("bar.", &bar.unknown);
    }
    if let Some(theme) = &file.theme {
        add("theme.", &theme.unknown);
    }
    if let Some(osk) = &file.osk {
        add("osk.", &osk.unknown);
    }
    if let Some(resources) = &file.resources {
        add("resources.", &resources.unknown);
    }
    if let Some(keybinds) = &file.keybinds {
        add("keybinds.", &keybinds.unknown);
        for (i, b) in keybinds.binding.iter().enumerate() {
            add(&format!("keybinds.binding[{i}]."), &b.unknown);
        }
    }
    out
}

impl Config {
    pub fn defaults() -> Config {
        Config::parse(DEFAULT_TOML)
    }

    /// A whole-file parse error yields an empty config, unlike a file on disk:
    /// see [`try_read`]. `include` is only honoured there.
    pub fn parse(text: &str) -> Config {
        Config::from_raw(toml::from_str(text).unwrap_or_else(|e| {
            warn!(%e, "config is not valid TOML");
            RawConfigFile::default()
        }))
    }

    fn from_raw(file: RawConfigFile) -> Config {
        for key in unknown_keys(&file) {
            warn!(%key, "unknown config key, ignored");
        }
        let main = file.main.unwrap_or_default();
        let dpi = main.dpi.unwrap_or(DEFAULT_DPI);
        let idle_blank_secs = main.idle_blank_secs.unwrap_or(DEFAULT_IDLE_BLANK_SECS);
        let card_radius = parse_card_radius(main.card_radius.as_ref());
        let show_touches = main.show_touches.unwrap_or(DEFAULT_SHOW_TOUCHES);
        let save_screenshots = main.save_screenshots.unwrap_or(DEFAULT_SAVE_SCREENSHOTS);
        let pointing =
            |natural_scroll: Option<bool>, left_handed: Option<bool>, d: Pointing| Pointing {
                natural_scroll: natural_scroll.unwrap_or(d.natural_scroll),
                left_handed: left_handed.unwrap_or(d.left_handed),
            };
        let pointers = Pointers {
            touchpad: pointing(
                main.natural_scroll,
                main.touchpad_left_handed,
                DEFAULT_POINTERS.touchpad,
            ),
            mouse: pointing(
                main.mouse_natural_scroll,
                main.mouse_left_handed,
                DEFAULT_POINTERS.mouse,
            ),
        };
        let swipe = parse_swipe(&main);
        let side = match main.side.as_deref() {
            None | Some("right") => Side::Right,
            Some("left") => Side::Left,
            Some(other) => {
                warn!(
                    side = other,
                    "side must be \"left\" or \"right\", using right"
                );
                Side::Right
            }
        };
        let layout = match main.layout.as_deref() {
            None | Some("auto") => Layout::Auto,
            Some("deck") => Layout::Deck,
            Some("columns") => Layout::Columns,
            Some(other) => {
                warn!(
                    layout = other,
                    "layout must be \"auto\", \"deck\" or \"columns\", using auto"
                );
                Layout::Auto
            }
        };
        let lock_on_blank = main.lock_on_blank.unwrap_or(false);
        let locker = main.locker.unwrap_or_default().trim().to_owned();
        let prefer_no_csd = main.prefer_no_csd.unwrap_or(DEFAULT_PREFER_NO_CSD);
        let uclamp_min = parse_uclamp_min(main.uclamp_min.as_ref());
        let gpu_min_mhz = parse_gpu_min_mhz(main.gpu_min_mhz.as_ref());
        let vrr = main.vrr.unwrap_or(DEFAULT_VRR);
        let rotation_settle_ms = main
            .rotation_settle_ms
            .unwrap_or(DEFAULT_ROTATION_SETTLE_MS);
        let rotation_fade_ms = main.rotation_fade_ms.unwrap_or(DEFAULT_ROTATION_FADE_MS);
        let rotate_ui = main.rotate_ui.unwrap_or(DEFAULT_ROTATE_UI);
        let startup = main.startup;
        let resources = parse_resources(file.resources);
        let xkb = file.xkb.map_or_else(Xkb::default, |x| Xkb {
            model: x.model.unwrap_or_default(),
            layout: x.layout.unwrap_or_default(),
            variant: x.variant.unwrap_or_default(),
            options: x.options.unwrap_or_default(),
            repeat_delay: x.repeat_delay.unwrap_or(DEFAULT_REPEAT_DELAY_MS),
            repeat_rate: x.repeat_rate.unwrap_or(DEFAULT_REPEAT_RATE),
        });
        let predict = file.predict.map_or_else(Predict::default, |p| Predict {
            dictionaries: p.dictionaries.unwrap_or_default(),
        });
        let rex = file.rex.map_or_else(Rex::default, |r| Rex {
            local_terminals: r.local_terminals.unwrap_or(true),
        });
        let clock = file.clock.map_or_else(Clock::default, |c| {
            let mut names = c.names.unwrap_or_default();
            let named = |zone: String| {
                let name = names.remove(&zone).filter(|name| !name.is_empty());
                (zone, name)
            };
            Clock {
                zones: c.zones.unwrap_or_default().into_iter().map(named).collect(),
            }
        });
        let omnibar = file.omnibar.map_or_else(Omnibar::default, |o| Omnibar {
            providers: o
                .providers
                .as_ref()
                .map_or_else(Providers::default, parse_providers),
        });
        let mut bar = Bar::default();
        if let Some(raw) = file.bar {
            bar.reduce_motion = raw.reduce_motion.unwrap_or(false);
            bar.rail = raw.rail.map(|names| parse_rail(&names));
        }
        let theme = parse_theme(file.theme);
        let osk_haptics = file.osk.as_ref().and_then(|o| o.haptics).unwrap_or(false);
        // The popup's chosen accent follows the theme unless `[osk]` says.
        let osk = {
            let o = file.osk.unwrap_or_default();
            let d = OskColors {
                selected: theme.accent,
                ..OskColors::default()
            };
            OskColors {
                bg: parse_color("bg", o.bg.as_ref(), d.bg),
                key: parse_color("key", o.key.as_ref(), d.key),
                function_key: parse_color("function_key", o.function_key.as_ref(), d.function_key),
                pressed: parse_color("pressed", o.pressed.as_ref(), d.pressed),
                latched: parse_color("latched", o.latched.as_ref(), d.latched),
                ink: parse_color("ink", o.ink.as_ref(), d.ink),
                ink_on_latched: parse_color(
                    "ink_on_latched",
                    o.ink_on_latched.as_ref(),
                    d.ink_on_latched,
                ),
                selected: parse_color("selected", o.selected.as_ref(), d.selected),
            }
        };
        let raw = file.keybinds.unwrap_or_default();

        let mut skipped = Vec::new();
        let mut bindings = Vec::new();
        let mut freed = Vec::new();
        for binding in raw.binding {
            match convert(binding) {
                Ok(Converted::Bind(binding)) => bindings.push(binding),
                Ok(Converted::Free(trigger)) => freed.push(trigger),
                Err(reason) => {
                    warn!(%reason, "skipping keybinding");
                    skipped.push(reason);
                }
            }
        }
        Config {
            long_press_ms: raw.long_press_ms.unwrap_or(DEFAULT_LONG_PRESS_MS),
            dpi,
            idle_blank_secs,
            card_radius,
            wallpaper: main.wallpaper,
            wallpaper_light: main.wallpaper_light,
            wallpaper_behind_windows: main.wallpaper_behind_windows.unwrap_or(false),
            show_touches,
            save_screenshots,
            pointers,
            swipe,
            side,
            layout,
            center_focused_column: main.center_focused_column.unwrap_or(false),
            minimap_names: main.minimap_names.unwrap_or(true),
            lock_on_blank,
            locker,
            prefer_no_csd,
            uclamp_min,
            gpu_min_mhz,
            vrr,
            rotation_settle_ms,
            rotation_fade_ms,
            rotate_ui,
            startup,
            resources,
            xkb,
            predict,
            rex,
            clock,
            omnibar,
            bar,
            theme,
            osk,
            osk_haptics,
            bindings,
            freed,
            skipped,
        }
    }

    /// Bindings over the built-ins: a shared trigger replaces, `none` frees.
    fn over_defaults(mut self) -> Config {
        let defaults = Config::defaults().bindings;
        let taken = |b: &Binding| {
            let t = b.trigger();
            self.freed.contains(&t) || self.bindings.iter().any(|o| o.trigger() == t)
        };
        let mut layered: Vec<Binding> = defaults.into_iter().filter(|b| !taken(b)).collect();
        layered.append(&mut self.bindings);
        self.bindings = layered;
        self
    }
}

enum Converted {
    Bind(Binding),
    /// `action = "none"`.
    Free(Trigger),
}

/// `Err` is why the binding is dropped, naming its key.
fn convert(raw: RawBinding) -> Result<Converted, String> {
    let key = &raw.key;
    if !raw.with.is_empty() && raw.press.as_deref() == Some("long") {
        return Err(format!(
            "binding {key:?}: a chord (`with`) fires on press, it can't be long"
        ));
    }
    let press = match raw.press.as_deref().unwrap_or("short") {
        "short" => PressKind::Short,
        "long" => PressKind::Long,
        other => {
            return Err(format!(
                "binding {key:?}: press {other:?} must be short or long"
            ))
        }
    };

    let action = match (raw.command, raw.action) {
        (Some(cmd), None) => Some(Action::Command(cmd)),
        (None, Some(name)) if name == "none" => None,
        (None, Some(name)) => match Action::from_name(&name) {
            Some(action) => Some(action),
            None => return Err(format!("binding {key:?}: unknown action {name:?}")),
        },
        (Some(_), Some(_)) => {
            return Err(format!(
                "binding {key:?}: command and action are mutually exclusive"
            ))
        }
        (None, None) => return Err(format!("binding {key:?}: needs either command or action")),
    };

    let mut mods = ModMask::NONE;
    for name in &raw.mods {
        match name.as_str() {
            "Ctrl" | "Control" => mods.ctrl = true,
            "Alt" => mods.alt = true,
            "Shift" => mods.shift = true,
            "Super" | "Logo" | "Mod" => mods.logo = true,
            other => return Err(format!("binding {key:?}: unknown modifier {other:?}")),
        }
    }

    Ok(match action {
        Some(action) => Converted::Bind(Binding {
            key: raw.key,
            with: raw.with,
            mods,
            press,
            action,
        }),
        None => Converted::Free(Trigger::new(&raw.key, &raw.with, mods, press)),
    })
}

use std::path::{Path, PathBuf};
use tracing::info;

/// If set, the only path tried. Injectable so tests don't mutate process env.
fn env_override(env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    env("SPRINGCHICK_CONFIG").map(PathBuf::from)
}

/// The user's `springchick/config.toml` (XDG, else `~/.config`), then `/etc`'s.
fn candidate_paths(env: impl Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    let xdg = sc_env::config_home(&env).map(|base| base.join("springchick/config.toml"));

    let mut paths = Vec::new();
    if let Some(path) = xdg {
        paths.push(path);
    }
    paths.push(PathBuf::from("/etc/springchick/config.toml"));
    paths
}

/// `$XDG_PICTURES_DIR`, then xdg-user-dirs' `user-dirs.dirs`, then `~/Pictures`.
fn pictures_dir(
    env: impl Fn(&str) -> Option<String>,
    read: impl Fn(&Path) -> Option<String>,
) -> Option<PathBuf> {
    if let Some(dir) = env("XDG_PICTURES_DIR") {
        return Some(dir.into());
    }
    let home = env("HOME")?;
    let from_user_dirs = sc_env::config_home(&env)
        .and_then(|c| read(&c.join("user-dirs.dirs")))
        .and_then(|dirs| {
            let v = dirs
                .lines()
                .find_map(|l| l.trim().strip_prefix("XDG_PICTURES_DIR="))?
                .trim()
                .trim_matches('"')
                .to_string();
            let v = match v.strip_prefix("$HOME") {
                Some(rest) => format!("{home}{rest}"),
                None => v,
            };
            v.starts_with('/').then(|| PathBuf::from(v))
        });
    Some(from_user_dirs.unwrap_or_else(|| Path::new(&home).join("Pictures")))
}

/// Where `save_screenshots` writes. `None` without `$HOME`.
pub fn screenshot_dir() -> Option<PathBuf> {
    pictures_dir(
        |k| std::env::var(k).ok(),
        |p| std::fs::read_to_string(p).ok(),
    )
    .map(|p| p.join("Screenshots"))
}

/// Tables merge key by key, `[[tables]]` append; anything else `over` replaces.
fn merge(base: &mut toml::Table, over: toml::Table) {
    use toml::Value;
    for (key, value) in over {
        match (base.get_mut(&key), value) {
            (Some(Value::Table(b)), Value::Table(o)) => merge(b, o),
            (Some(Value::Array(b)), Value::Array(o)) if o.first().is_some_and(Value::is_table) => {
                b.extend(o)
            }
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

/// Files merged per load, since repeating an include at each level is exponential.
const MAX_INCLUDES: usize = 256;

/// `text` over its includes, later ones winning. `Err` is `text` itself bad.
fn expand(
    text: &str,
    path: &Path,
    chain: &mut Vec<PathBuf>,
    reads: &mut usize,
) -> Result<toml::Table, toml::de::Error> {
    toml::from_str::<RawConfigFile>(text)?;
    let mut own: toml::Table = text.parse()?;
    let includes: Vec<String> = own
        .remove("include")
        .and_then(|v| {
            v.try_into()
                .inspect_err(|e| warn!(%e, "include must be a list of paths"))
                .ok()
        })
        .unwrap_or_default();
    let mut merged = toml::Table::new();
    for include in includes {
        // Beside `path`, not its target: a config symlinked in from the nix
        // store still finds its neighbours.
        let target = path.with_file_name(include);
        if let Some(table) = read_include(&target, chain, reads) {
            merge(&mut merged, table);
        }
    }
    merge(&mut merged, own);
    Ok(merged)
}

fn read_include(path: &Path, chain: &mut Vec<PathBuf>, reads: &mut usize) -> Option<toml::Table> {
    let read = std::fs::canonicalize(path).and_then(|real| {
        let text = std::fs::read_to_string(&real)?;
        Ok((real, text))
    });
    let (real, text) = match read {
        Ok(found) => found,
        Err(e) => {
            warn!(%e, path = %path.display(), "cannot read include");
            return None;
        }
    };
    if chain.contains(&real) {
        warn!(path = %path.display(), "include cycle, skipped");
        return None;
    }
    if *reads == MAX_INCLUDES {
        warn!(path = %path.display(), "too many includes, skipped");
        return None;
    }
    *reads += 1;
    chain.push(real);
    let table = expand(&text, path, chain, reads);
    chain.pop();
    table
        .inspect_err(|e| warn!(%e, path = %path.display(), "bad include, skipped"))
        .ok()
}

/// `Err` is the file rejected whole. Its bindings layer over the built-in ones.
fn parse_strict(text: &str, path: &Path) -> Result<Config, toml::de::Error> {
    let mut chain = Vec::from_iter(std::fs::canonicalize(path));
    let table = expand(text, path, &mut chain, &mut 0)?;
    Ok(Config::from_raw(table.try_into()?).over_defaults())
}

/// An unparseable file keeps the defaults so hardware buttons still work.
fn parse_file(text: &str, path: &Path) -> Config {
    parse_strict(text, path).unwrap_or_else(|e| {
        warn!(%e, path = %path.display(), "bad config; using defaults");
        Config::defaults()
    })
}

/// `e` on one line, as an ipc reply has to be.
fn one_line(e: &toml::de::Error, text: &str) -> String {
    let message = e.message().replace('\n', " ");
    match e.span().and_then(|span| text.get(..span.start)) {
        Some(before) => {
            let line = before.matches('\n').count() + 1;
            let column = before.chars().rev().take_while(|c| *c != '\n').count() + 1;
            format!("line {line}, column {column}: {message}")
        }
        None => message,
    }
}

/// A missing file is silent; other read errors warn.
fn try_read(path: &Path) -> Option<Config> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            info!(path = %path.display(), "loading config");
            Some(parse_file(&text, path))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            warn!(%e, path = %path.display(), "cannot read config");
            None
        }
    }
}

pub fn load() -> Config {
    let real_env = |k: &str| std::env::var(k).ok();

    if let Some(path) = env_override(real_env) {
        return try_read(&path).unwrap_or_else(Config::defaults);
    }

    for path in candidate_paths(real_env) {
        if let Some(config) = try_read(&path) {
            return config;
        }
    }
    Config::defaults()
}

/// [`load`] for a reload, where falling back to the defaults would throw away
/// a working config: `Err` is the file `load` would use being unreadable or
/// rejected whole, on one line.
pub fn try_load() -> Result<Config, String> {
    let real_env = |k: &str| std::env::var(k).ok();
    match env_override(real_env) {
        Some(path) => try_load_from(&[path]),
        None => try_load_from(&candidate_paths(real_env)),
    }
}

fn try_load_from(paths: &[PathBuf]) -> Result<Config, String> {
    for path in paths {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                info!(path = %path.display(), "loading config");
                return parse_strict(&text, path)
                    .map_err(|e| format!("{}: {}", path.display(), one_line(&e, &text)));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    Ok(Config::defaults())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bars_motion_can_be_reduced() {
        assert!(!Config::parse("").bar.reduce_motion);
        assert!(
            Config::parse("[bar]\nreduce_motion = true")
                .bar
                .reduce_motion
        );
    }

    #[test]
    fn the_rail_lists_its_icons_top_to_bottom() {
        assert_eq!(Config::parse("").bar.rail, None);
        let rail = Config::parse("[bar]\nrail = [\"sound\", \"nope\", \"battery\", \"sound\"]")
            .bar
            .rail;
        assert_eq!(rail, Some(vec![RailIcon::Sound, RailIcon::Battery]));
    }

    #[test]
    fn lock_on_blank_is_opt_in() {
        assert!(!Config::parse("").lock_on_blank);
        assert!(Config::parse("[main]\nlock_on_blank = true").lock_on_blank);
    }

    #[test]
    fn locker_defaults_to_our_own_and_is_trimmed() {
        assert_eq!(Config::parse("").locker, "");
        assert_eq!(
            Config::parse("[main]\nlocker = \" swaylock -f \"").locker,
            "swaylock -f"
        );
    }

    #[test]
    fn lock_is_an_action() {
        assert_eq!(Action::from_name("lock"), Some(Action::Lock));
    }

    #[test]
    fn every_action_has_one_name() {
        for (i, a) in ACTIONS.iter().enumerate() {
            assert_eq!(Action::from_name(a.name).as_ref(), Some(&a.action));
            assert_eq!(a.action.name(), a.name);
            let labelled = |b: &&Named| !a.label.is_empty() && b.label == a.label;
            assert!(ACTIONS[..i].iter().find(labelled).is_none(), "{}", a.label);
        }
        assert_eq!(Action::from_name("power-off"), Some(Action::PowerOff));
        assert_eq!(Action::Workspace(3).name(), "workspace-3");
        assert_eq!(Action::Command("true".into()).name(), "command");
        assert_eq!(Action::from_name("command"), None);
    }

    #[test]
    fn a_bindings_keys_read_as_they_are_pressed() {
        let keys = |rest: &str| {
            let toml = format!("[[keybinds.binding]]\nkey = \"F9\"\naction = \"lock\"\n{rest}");
            Config::parse(&toml).bindings[0].keys()
        };
        assert_eq!(keys("mods = [\"Shift\", \"Super\"]"), "Super+Shift+F9");
        assert_eq!(keys("press = \"long\""), "hold F9");
        assert_eq!(keys("with = [\"F10\"]"), "F9+F10");
    }

    #[test]
    fn layout_is_columns_on_a_wide_output_unless_told_otherwise() {
        let auto = Config::parse("").layout;
        assert!(auto.columns(1280.0, 800.0));
        assert!(auto.columns(1920.0, 1080.0));
        assert!(!auto.columns(1024.0, 768.0), "4:3 is not wide");
        assert!(!auto.columns(720.0, 1440.0));
        let deck = Config::parse("[main]\nlayout = \"deck\"").layout;
        assert!(!deck.columns(1920.0, 1080.0));
        let columns = Config::parse("[main]\nlayout = \"columns\"").layout;
        assert!(columns.columns(720.0, 1440.0));
        assert_eq!(
            Config::parse("[main]\nlayout = \"grid\"").layout,
            Layout::Auto
        );
        assert!(Config::parse("[main]\ncenter_focused_column = true").center_focused_column);
        assert!(Config::parse("").minimap_names);
        assert!(!Config::parse("[main]\nminimap_names = false").minimap_names);
    }

    #[test]
    fn side_defaults_right_and_a_bad_value_falls_back() {
        assert_eq!(Config::parse("").side, Side::Right);
        assert_eq!(Config::parse("[main]\nside = \"left\"").side, Side::Left);
        assert_eq!(Config::parse("[main]\nside = \"up\"").side, Side::Right);
    }

    #[test]
    fn natural_scroll_defaults_on_for_touchpads_and_off_for_mice() {
        let p = Config::parse("").pointers;
        assert!(p.touchpad.natural_scroll);
        assert!(!p.mouse.natural_scroll);
        let p =
            Config::parse("[main]\nnatural_scroll = false\nmouse_natural_scroll = true").pointers;
        assert!(!p.touchpad.natural_scroll);
        assert!(p.mouse.natural_scroll);
    }

    #[test]
    fn left_handed_is_set_per_kind_of_pointer() {
        let p = Config::parse("[main]\nmouse_left_handed = true").pointers;
        assert!(p.mouse.left_handed);
        assert!(!p.touchpad.left_handed);
        assert_eq!(p.of(false), p.mouse);
        let p = Config::parse("[main]\ntouchpad_left_handed = true").pointers;
        assert!(p.touchpad.left_handed);
        assert!(!p.mouse.left_handed);
        assert_eq!(p.of(true), p.touchpad);
    }

    #[test]
    fn swipe_settings_default_and_reject_nonsense() {
        assert_eq!(Config::parse("").swipe, Swipe::default());
        let cfg =
            Config::parse("[main]\nswipe_fingers = 4\nswipe_speed = 1.5\nswipe_threshold = 0");
        assert_eq!(
            cfg.swipe,
            Swipe {
                fingers: 4,
                speed: 1.5,
                threshold: 0.0
            }
        );
        let bad = Config::parse("[main]\nswipe_fingers = 2\nswipe_speed = 0\nswipe_threshold = -1");
        assert_eq!(bad.swipe, Swipe::default());
    }

    #[test]
    fn parses_a_command_binding() {
        let cfg = Config::parse(
            r#"
            [keybinds]
            [[keybinds.binding]]
            key = "XF86AudioRaiseVolume"
            command = "wpctl set-volume @DEFAULT_SINK@ 5%+"
            "#,
        );
        assert_eq!(cfg.long_press_ms, DEFAULT_LONG_PRESS_MS);
        assert_eq!(cfg.bindings.len(), 1);
        let b = &cfg.bindings[0];
        assert_eq!(b.key, "XF86AudioRaiseVolume");
        assert_eq!(b.press, PressKind::Short);
        assert_eq!(b.mods, ModMask::NONE);
        assert_eq!(
            b.action,
            Action::Command("wpctl set-volume @DEFAULT_SINK@ 5%+".into())
        );
    }

    #[test]
    fn parses_an_internal_action_with_mods() {
        let cfg = Config::parse(
            r#"
            [keybinds]
            [[keybinds.binding]]
            key = "Return"
            mods = ["Super", "Shift"]
            press = "long"
            action = "close-app"
            "#,
        );
        let b = &cfg.bindings[0];
        assert_eq!(b.press, PressKind::Long);
        assert!(b.mods.logo && b.mods.shift && !b.mods.ctrl && !b.mods.alt);
        assert_eq!(b.action, Action::CloseApp);
    }

    #[test]
    fn skips_invalid_entries_without_failing() {
        let cfg = Config::parse(
            r#"
            [keybinds]
            [[keybinds.binding]]
            key = "A"
            press = "sideways"
            command = "true"

            [[keybinds.binding]]
            key = "B"
            press = "short"

            [[keybinds.binding]]
            key = "C"
            press = "short"
            command = "true"
            action = "home"

            [[keybinds.binding]]
            key = "D"
            press = "short"
            action = "not-a-real-action"

            [[keybinds.binding]]
            key = "E"
            press = "short"
            command = "true"
            "#,
        );
        assert_eq!(cfg.bindings.len(), 1);
        assert_eq!(cfg.skipped.len(), 4);
        assert_eq!(
            cfg.skipped[3],
            r#"binding "D": unknown action "not-a-real-action""#
        );
        assert_eq!(cfg.bindings[0].key, "E");
    }

    #[test]
    fn parses_a_chord_and_rejects_a_long_one() {
        let cfg = Config::parse(
            r#"
            [keybinds]
            [[keybinds.binding]]
            key = "XF86PowerOff"
            with = ["XF86AudioLowerVolume"]
            action = "screenshot"

            [[keybinds.binding]]
            key = "XF86PowerOff"
            with = ["XF86AudioRaiseVolume"]
            press = "long"
            action = "home"
            "#,
        );
        assert_eq!(cfg.bindings.len(), 1);
        assert_eq!(cfg.bindings[0].with, vec!["XF86AudioLowerVolume"]);
        assert_eq!(cfg.bindings[0].action, Action::Screenshot);
    }

    #[test]
    fn malformed_toml_yields_empty_not_panic() {
        let cfg = Config::parse("this is not toml {{{");
        assert!(cfg.bindings.is_empty());
    }

    #[test]
    fn malformed_file_falls_back_to_defaults() {
        let cfg = parse_file(
            "this is not toml {{{",
            Path::new("/nonexistent/config.toml"),
        );
        assert_eq!(cfg.bindings.len(), Config::defaults().bindings.len());
    }

    #[test]
    fn a_reload_names_the_file_and_place_of_a_syntax_error() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.toml");
        let bad = dir.path().join("config.toml");
        std::fs::write(&bad, "[main]\ndpi = 2\nlayout = \"auto\";\n").unwrap();
        let err = try_load_from(&[missing.clone(), bad.clone()]).unwrap_err();
        assert!(
            err.starts_with(&format!("{}: line 3, column 16: ", bad.display())),
            "{err}"
        );
        assert!(!err.contains('\n'), "{err}");

        std::fs::write(&bad, "[main]\ndpi = \"big\"\n").unwrap();
        assert!(try_load_from(&[bad])
            .unwrap_err()
            .contains("line 2, column 7"));
        assert!(try_load_from(&[missing]).is_ok());
    }

    const BIND: &str = "[[keybinds.binding]]\nkey = \"a\"\naction = \"home\"\n";

    fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    fn read(path: &Path) -> Config {
        try_read(path).unwrap()
    }

    fn built_in() -> usize {
        Config::defaults().bindings.len()
    }

    #[test]
    fn wrong_typed_include_is_skipped_and_the_rest_applies() {
        for bad in [
            "theme = \"nord\"\n",
            "[[keybinds.binding]]\naction = \"home\"\n",
            "[main]\ndpi = \"big\"\n",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let d = dir.path();
            write(d, "bad.toml", bad);
            write(d, "good.toml", "[theme]\nmuted = \"#000001\"\n");
            let main = write(
                d,
                "config.toml",
                &format!("include = [\"bad.toml\", \"good.toml\"]\n[main]\ndpi = 2\n{BIND}"),
            );
            let cfg = read(&main);
            assert_eq!(cfg.dpi, 2.0, "{bad}");
            assert_eq!(cfg.theme.muted, 0x000001, "{bad}");
            assert_eq!(cfg.bindings.len(), built_in() + 1, "{bad}");
        }
    }

    #[test]
    fn wrong_typed_main_file_falls_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let main = write(dir.path(), "config.toml", "[main]\ndpi = \"big\"\n");
        assert_eq!(
            read(&main).bindings.len(),
            Config::defaults().bindings.len()
        );
    }

    #[test]
    fn a_bad_colour_drops_only_itself() {
        for bad in ["0x102030", "5", "\"#+12345\"", "\"#12345\"", "[1]"] {
            let cfg = Config::parse(&format!(
                "[main]\ndpi = 2\n[theme]\nsurface = {bad}\nmuted = \"#000001\"\n\
                 [osk]\nbg = {bad}\nkey = \"#000002\"\n"
            ));
            assert_eq!(cfg.dpi, 2.0, "{bad}");
            assert_eq!(cfg.theme.surface, Theme::default().surface, "{bad}");
            assert_eq!(cfg.theme.muted, 0x000001, "{bad}");
            assert_eq!(cfg.osk.bg, OskColors::default().bg, "{bad}");
            assert_eq!(cfg.osk.key, 0x000002, "{bad}");
        }
    }

    #[test]
    fn the_example_states_the_code_defaults() {
        let mut example = Config::defaults();
        example.bindings.clear();
        assert_eq!(format!("{example:?}"), format!("{:?}", Config::parse("")));
    }

    #[test]
    fn built_ins_return_when_no_binding_survives() {
        let dir = tempfile::tempdir().unwrap();
        let main = write(
            dir.path(),
            "config.toml",
            "[[keybinds.binding]]\nkey = \"a\"\naction = \"no-such-action\"\n",
        );
        assert_eq!(
            read(&main).bindings.len(),
            Config::defaults().bindings.len()
        );
    }

    #[test]
    fn a_file_layers_its_bindings_over_the_built_ins() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write(d, "theme.toml", "[theme]\nmuted = \"#000001\"\n");
        let theme_only = write(d, "theme-only.toml", "include = [\"theme.toml\"]\n");
        assert_eq!(read(&theme_only).bindings, Config::defaults().bindings);

        let added = read(&write(d, "added.toml", BIND));
        assert_eq!(added.bindings.len(), built_in() + 1);
        assert_eq!(added.bindings.last().unwrap().key, "a");

        let empty = write(d, "empty.toml", "[keybinds]\nbinding = []\n");
        assert_eq!(read(&empty).bindings.len(), built_in());
    }

    #[test]
    fn a_binding_on_a_built_in_trigger_replaces_it() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = read(&write(
            dir.path(),
            "config.toml",
            "[[keybinds.binding]]\nkey = \"f\"\nmods = [\"Super\"]\naction = \"overview\"\n",
        ));
        assert_eq!(cfg.bindings.len(), built_in());
        let super_f: Vec<_> = cfg
            .bindings
            .iter()
            .filter(|b| b.key == "f" && b.mods.logo && !b.mods.shift)
            .collect();
        assert_eq!(super_f.len(), 1);
        assert_eq!(super_f[0].action, Action::Overview);
    }

    #[test]
    fn triggers_fold_key_case() {
        assert_eq!(fold_key_name("P"), "p");
        assert_eq!(fold_key_name("Ø"), "ø");
        assert_eq!(fold_key_name("ISO_Left_Tab"), "Tab");
        assert_eq!(fold_key_name("Print"), "Print");
        assert_eq!(fold_key_name("space"), "space");
    }

    #[test]
    fn a_capital_spelling_overrides_the_lowercase_built_in() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = read(&write(
            dir.path(),
            "config.toml",
            "[[keybinds.binding]]\nkey = \"P\"\nmods = [\"Super\", \"Shift\"]\naction = \"overview\"\n",
        ));
        assert_eq!(cfg.bindings.len(), built_in());
        let bound: Vec<_> = cfg
            .bindings
            .iter()
            .filter(|b| b.key.eq_ignore_ascii_case("p") && b.mods.logo && b.mods.shift)
            .collect();
        assert_eq!(bound.len(), 1);
        assert_eq!(bound[0].action, Action::Overview);
    }

    #[test]
    fn none_frees_a_built_in_trigger() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = read(&write(
            dir.path(),
            "config.toml",
            "[[keybinds.binding]]\nkey = \"f\"\nmods = [\"Super\"]\naction = \"none\"\n\
             [[keybinds.binding]]\nkey = \"XF86AudioLowerVolume\"\nwith = [\"XF86PowerOff\"]\naction = \"none\"\n",
        ));
        assert_eq!(cfg.bindings.len(), built_in() - 2);
        assert!(!cfg
            .bindings
            .iter()
            .any(|b| b.key == "f" && b.mods.logo && !b.mods.shift));
        assert!(
            cfg.bindings.iter().all(|b| b.with.is_empty()),
            "the chord, written in the other order"
        );
        assert!(cfg.skipped.is_empty());
    }

    #[test]
    fn long_and_short_presses_are_separate_triggers() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = read(&write(
            dir.path(),
            "config.toml",
            "[[keybinds.binding]]\nkey = \"XF86PowerOff\"\npress = \"long\"\naction = \"logout\"\n",
        ));
        let power: Vec<_> = cfg
            .bindings
            .iter()
            .filter(|b| b.key == "XF86PowerOff" && b.with.is_empty())
            .map(|b| (b.press, b.action.clone()))
            .collect();
        assert!(power.contains(&(PressKind::Short, Action::ToggleDisplay)));
        assert!(power.contains(&(PressKind::Long, Action::Logout)));
        assert_eq!(power.len(), 2);
    }

    #[test]
    fn a_non_string_app_policy_drops_only_that_entry() {
        let cfg = Config::parse(
            "[main]\ndpi = 2\n[resources.apps]\nfoo = 1\ninclude = [\"x\"]\nmaps = \"ignore\"\n",
        );
        assert_eq!(cfg.dpi, 2.0);
        assert_eq!(cfg.resources.apps.len(), 1);
        assert!(cfg.resources.apps.contains_key("maps"));
    }

    #[test]
    fn includes_stop_at_the_read_limit() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let names: Vec<String> = (0..MAX_INCLUDES + 2).map(|i| format!("{i}.toml")).collect();
        for (i, name) in names.iter().enumerate() {
            write(d, name, &format!("[main]\nidle_blank_secs = {i}\n"));
        }
        let main = write(d, "config.toml", &format!("include = {names:?}\n"));
        assert_eq!(read(&main).idle_blank_secs, MAX_INCLUDES as u64 - 1);
    }

    #[test]
    fn missing_includes_and_cycles_spend_no_reads() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write(d, "last.toml", "[main]\ndpi = 2\n");
        let mut names: Vec<String> = (0..MAX_INCLUDES).map(|i| format!("no-{i}.toml")).collect();
        names.extend(std::iter::repeat_n("config.toml".to_string(), MAX_INCLUDES));
        names.push("last.toml".to_string());
        let main = write(d, "config.toml", &format!("include = {names:?}\n"));
        assert_eq!(read(&main).dpi, 2.0);
    }

    #[test]
    fn includer_overrides_and_later_includes_win() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write(
            d,
            "a.toml",
            "[theme]\nsurface = \"#000001\"\nmuted = \"#000001\"\n",
        );
        write(
            d,
            "b.toml",
            "[theme]\nmuted = \"#000002\"\nwarning = \"#000002\"\n",
        );
        let main = write(
            d,
            "config.toml",
            "include = [\"a.toml\", \"b.toml\"]\n[theme]\nwarning = \"#000003\"\n",
        );
        let t = read(&main).theme;
        assert_eq!(t.surface, 1);
        assert_eq!(t.muted, 2);
        assert_eq!(t.warning, 3);
    }

    #[test]
    fn included_bindings_add_up_and_plain_arrays_replace() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let inc = format!("[main]\nstartup = [\"x\"]\n{BIND}");
        write(d, "binds.toml", &inc);
        let main = write(
            d,
            "config.toml",
            &format!("include = [\"binds.toml\"]\n[main]\nstartup = []\n{BIND}"),
        );
        let cfg = read(&main);
        assert_eq!(cfg.bindings.len(), built_in() + 2);
        assert!(cfg.startup.is_empty());
    }

    #[test]
    fn nested_includes_resolve_against_their_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write(d, "themes/base.toml", "[main]\ndpi = 2\n");
        write(d, "themes/nord.toml", "include = [\"base.toml\"]\n");
        let main = write(d, "config.toml", "include = [\"themes/nord.toml\"]\n");
        assert_eq!(read(&main).dpi, 2.0);
    }

    #[test]
    fn a_symlinked_config_includes_from_beside_the_link() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let store = write(d, "store/config.toml", "include = [\"local.toml\"]\n");
        write(d, "etc/local.toml", "[main]\ndpi = 2\n");
        let link = d.join("etc/config.toml");
        std::os::unix::fs::symlink(store, &link).unwrap();
        assert_eq!(read(&link).dpi, 2.0);
    }

    #[test]
    fn a_bad_include_is_skipped_and_the_rest_applies() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write(d, "broken.toml", "{{{");
        let main = write(
            d,
            "config.toml",
            "include = [\"missing.toml\", \"broken.toml\"]\n[main]\ndpi = 2\n",
        );
        assert_eq!(read(&main).dpi, 2.0);

        let main = write(d, "c2.toml", "include = \"broken.toml\"\n[main]\ndpi = 2\n");
        assert_eq!(read(&main).dpi, 2.0);
    }

    #[test]
    fn include_cycles_terminate_but_diamonds_keep_both_paths() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let a = write(d, "a.toml", "include = [\"b.toml\"]\n[main]\ndpi = 2\n");
        write(
            d,
            "b.toml",
            "include = [\"a.toml\"]\n[main]\nidle_blank_secs = 5\n",
        );
        let cfg = read(&a);
        assert_eq!((cfg.dpi, cfg.idle_blank_secs), (2.0, 5));

        write(d, "shared.toml", BIND);
        write(d, "l.toml", "include = [\"shared.toml\"]\n");
        write(d, "r.toml", "include = [\"shared.toml\"]\n");
        let main = write(d, "config.toml", "include = [\"l.toml\", \"r.toml\"]\n");
        assert_eq!(read(&main).bindings.len(), built_in() + 2);
    }

    #[test]
    fn theme_parses_and_drops_bad_values() {
        let t = Config::parse("[theme]\nsurface = \"#102030\"\nforeground = \"red\"\n").theme;
        assert_eq!(t.surface, 0x102030);
        assert_eq!(t.foreground, Theme::default().foreground);
        assert_eq!(Config::parse("").theme, Theme::default());
    }

    #[test]
    fn custom_long_press_ms_is_read() {
        let cfg = Config::parse("[keybinds]\nlong_press_ms = 800\n");
        assert_eq!(cfg.long_press_ms, 800);
    }

    #[test]
    fn dpi_defaults_to_3_when_main_section_absent() {
        let cfg = Config::parse("[keybinds]\nlong_press_ms = 800\n");
        assert_eq!(cfg.dpi, 3.0);
    }

    #[test]
    fn dpi_is_read_from_main_section() {
        let cfg = Config::parse("[main]\ndpi = 2\n");
        assert_eq!(cfg.dpi, 2.0);
    }

    #[test]
    fn fractional_dpi_is_read_from_main_section() {
        let cfg = Config::parse("[main]\ndpi = 2.5\n");
        assert_eq!(cfg.dpi, 2.5);
    }

    #[test]
    fn idle_blank_defaults_to_600_when_main_section_absent() {
        let cfg = Config::parse("[keybinds]\nlong_press_ms = 800\n");
        assert_eq!(cfg.idle_blank_secs, 600);
    }

    #[test]
    fn idle_blank_is_read_from_main_section() {
        let cfg = Config::parse("[main]\nidle_blank_secs = 120\n");
        assert_eq!(cfg.idle_blank_secs, 120);
    }

    #[test]
    fn idle_blank_zero_is_kept_as_disabled() {
        let cfg = Config::parse("[main]\nidle_blank_secs = 0\n");
        assert_eq!(cfg.idle_blank_secs, 0);
    }

    #[test]
    fn dpi_and_idle_blank_read_together_from_main() {
        let cfg = Config::parse("[main]\ndpi = 2\nidle_blank_secs = 90\n");
        assert_eq!(cfg.dpi, 2.0);
        assert_eq!(cfg.idle_blank_secs, 90);
    }

    #[test]
    fn rotation_timings_default_when_main_section_absent() {
        let cfg = Config::parse("[keybinds]\nlong_press_ms = 800\n");
        assert_eq!(cfg.rotation_settle_ms, DEFAULT_ROTATION_SETTLE_MS);
        assert_eq!(cfg.rotation_fade_ms, DEFAULT_ROTATION_FADE_MS);
        assert_eq!(cfg.rotate_ui, DEFAULT_ROTATE_UI);
    }

    #[test]
    fn rotation_timings_are_read_from_main_section() {
        let cfg = Config::parse("[main]\nrotation_settle_ms = 250\nrotation_fade_ms = 0\n");
        assert_eq!(cfg.rotation_settle_ms, 250);
        assert_eq!(cfg.rotation_fade_ms, 0);
        assert!(Config::parse("[main]\nrotate_ui = true\n").rotate_ui);
    }

    #[test]
    fn predict_section_is_optional() {
        assert!(Config::parse("").predict.dictionaries.is_empty());
        assert_eq!(
            Config::parse("[predict]\ndictionaries = [\"nb_NO\", \"en_US\"]\n")
                .predict
                .dictionaries,
            ["nb_NO", "en_US"]
        );
    }

    #[test]
    fn rex_hosts_are_no_longer_an_option() {
        let text = "[rex]\nhosts = [\"fox\"]\nlocal_terminals = false\n";
        assert!(!Config::parse(text).rex.local_terminals);
        assert_eq!(unknown_keys(&toml::from_str(text).unwrap()), ["rex.hosts"]);
    }

    #[test]
    fn rex_terminal_is_a_key_no_longer_known_and_the_rest_still_reads() {
        let text = "[rex]\nterminal = \"ghostty\"\nlocal_terminals = false\n";
        assert_eq!(
            unknown_keys(&toml::from_str(text).unwrap()),
            ["rex.terminal"]
        );
        assert!(!Config::parse(text).rex.local_terminals);
    }

    #[test]
    fn rex_local_terminals_are_on_unless_turned_off() {
        assert!(Config::parse("").rex.local_terminals);
        assert!(Config::parse("[rex]\n").rex.local_terminals);
        assert!(
            !Config::parse("[rex]\nlocal_terminals = false\n")
                .rex
                .local_terminals
        );
    }

    #[test]
    fn the_clock_s_zones_are_optional_and_named_by_the_file_or_not_at_all() {
        assert!(Config::parse("").clock.zones.is_empty());
        assert!(Config::defaults().clock.zones.is_empty());
        let text = "[clock]\nzones = [\"America/New_York\", \"Asia/Tokyo\"]\n\
            names = { \"America/New_York\" = \"New York\", \"Asia/Tokyo\" = \"\" }\n";
        let zone = |id: &str, name: Option<&str>| (id.to_string(), name.map(String::from));
        assert_eq!(
            Config::parse(text).clock.zones,
            [
                zone("America/New_York", Some("New York")),
                zone("Asia/Tokyo", None)
            ]
        );
        let text = "[clock]\nnames = { \"Asia/Tokyo\" = \"Tokyo\" }\n";
        assert!(Config::parse(text).clock.zones.is_empty());
        let keys = unknown_keys(&toml::from_str("[clock]\nzone = [\"UTC\"]\n").unwrap());
        assert_eq!(keys, ["clock.zone"]);
    }

    #[test]
    fn the_omnibar_asks_every_provider_unless_told_otherwise() {
        assert_eq!(Config::parse("").omnibar.providers, Providers::All);
        assert_eq!(
            Config::parse("[omnibar]\n").omnibar.providers,
            Providers::All
        );
        assert_eq!(Config::defaults().omnibar.providers, Providers::All);
    }

    fn providers(value: &str) -> Providers {
        Config::parse(&format!("[omnibar]\nproviders = {value}\n"))
            .omnibar
            .providers
    }

    #[test]
    fn providers_are_all_none_or_a_list() {
        assert_eq!(providers("\"all\""), Providers::All);
        assert_eq!(providers("\"none\""), Providers::None);
        assert_eq!(
            providers("[\"b.x\", \" a.y \", \"b.x\", \"\", \"  \", 3, \"c.z\"]"),
            Providers::Only(vec!["b.x".into(), "a.y".into(), "c.z".into()])
        );
    }

    #[test]
    fn an_empty_list_of_providers_asks_nobody() {
        let none = providers("[]");
        assert_eq!(none, Providers::Only(vec![]));
        assert_eq!(none.place("no.azf.fjordxy.apps"), None);
        assert_eq!(providers("[\"\", 1]"), Providers::Only(vec![]));
    }

    #[test]
    fn providers_that_cannot_be_read_ask_nobody() {
        for bad in ["\"non\"", "3", "true", "{ a = 1 }"] {
            assert_eq!(providers(bad), Providers::None, "{bad}");
        }
    }

    #[test]
    fn a_provider_s_place_is_its_position_in_the_list() {
        assert_eq!(Providers::All.place("any.id"), Some(0));
        assert_eq!(Providers::None.place("any.id"), None);
        let only = Providers::Only(vec!["a.x".into(), "b.y".into()]);
        assert_eq!(only.place("a.x"), Some(0));
        assert_eq!(only.place("b.y"), Some(1));
        assert_eq!(only.place("c.z"), None);
    }

    #[test]
    fn an_unknown_omnibar_key_is_reported() {
        let text = "[omnibar]\nprovider = \"all\"\n";
        assert_eq!(
            unknown_keys(&toml::from_str(text).unwrap()),
            ["omnibar.provider"]
        );
    }

    #[test]
    fn osk_colors_parse_hex_and_drop_bad_values() {
        let c = Config::parse("[osk]\nbg = \"#102030\"\nink = \"red\"\n").osk;
        assert_eq!(c.bg, 0x102030);
        assert_eq!(c.ink, OskColors::default().ink);
        assert_eq!(c.key, OskColors::default().key);
        let accent = "[theme]\naccent = \"#000001\"\n";
        assert_eq!(Config::parse(accent).osk.selected, 0x000001);
        let own = format!("{accent}[osk]\nselected = \"#000002\"\n");
        assert_eq!(Config::parse(&own).osk.selected, 0x000002);
        assert!(!Config::parse("").osk_haptics);
        assert!(Config::parse("[osk]\nhaptics = true\n").osk_haptics);
    }

    #[test]
    fn a_drawer_is_an_action_by_its_name() {
        assert_eq!(
            Action::from_name("drawer:tailscale"),
            Some(Action::Drawer("tailscale".into()))
        );
        assert_eq!(
            Action::from_name("drawer:org.example.mpd"),
            Some(Action::Drawer("org.example.mpd".into()))
        );
        assert_eq!(Action::from_name("drawer:"), None);
        assert_eq!(Action::from_name("drawer:not a name"), None);
        assert_eq!(Action::from_name("drawer:../etc"), None);
        assert_eq!(Action::Drawer("tailscale".into()).name(), "drawer");
        assert_eq!(Action::from_name("wifi"), Some(Action::Wifi));
        let config = Config::parse(
            "[[keybinds.binding]]\nkey = \"t\"\nmods = [\"Super\"]\naction = \"drawer:tailscale\"\n",
        );
        let bound = config
            .bindings
            .iter()
            .any(|b| b.action == Action::Drawer("tailscale".into()));
        assert!(bound && config.skipped.is_empty());
    }

    #[test]
    fn unknown_keys_are_collected_for_the_warning() {
        let keys = |t: &str| unknown_keys(&toml::from_str(t).unwrap());
        assert!(keys("[xkb]\nlayout = \"no\"\n").is_empty());
        assert_eq!(keys("[xkbd]\nlayout = \"no\"\n"), ["xkbd"]);
        assert_eq!(keys("[main]\ndpy = 3\n"), ["main.dpy"]);
        assert_eq!(
            keys("[keybinds]\n[[keybinds.binding]]\nkey = \"a\"\nmod = [\"Super\"]\n"),
            ["keybinds.binding[0].mod"]
        );
    }

    #[test]
    fn xkb_section_is_optional_and_partial() {
        assert_eq!(Config::parse("").xkb, Xkb::default());
        let x =
            Config::parse("[xkb]\nlayout = \"us,de\"\noptions = \"grp:win_space_toggle\"\n").xkb;
        assert_eq!(x.layout, "us,de");
        assert_eq!(x.options, "grp:win_space_toggle");
        assert_eq!(x.variant, "");
        assert_eq!(x.repeat_delay, 500);
        assert_eq!(x.repeat_rate, 25);
    }

    #[test]
    fn xkb_repeat_is_configurable() {
        let x = Config::parse("[xkb]\nrepeat_delay = 650\nrepeat_rate = 0\n").xkb;
        assert_eq!((x.repeat_delay, x.repeat_rate), (650, 0));
        assert_eq!(x.layout, "");
    }

    #[test]
    fn wallpaper_is_read_from_main_section() {
        let p = |s: &str| Config::parse(s).wallpaper;
        assert_eq!(p(""), None);
        assert_eq!(
            p("[main]\nwallpaper = \"~/w.jpg\"\n"),
            Some(PathBuf::from("~/w.jpg"))
        );
        assert_eq!(
            Config::parse("[main]\nwallpaper_light = \"/l.webp\"\n").wallpaper_light,
            Some(PathBuf::from("/l.webp"))
        );
        assert!(!Config::parse("").wallpaper_behind_windows);
        assert!(
            Config::parse("[main]\nwallpaper_behind_windows = true\n").wallpaper_behind_windows
        );
    }

    #[test]
    fn card_radius_defaults_when_main_section_absent() {
        let cfg = Config::parse("[keybinds]\nlong_press_ms = 800\n");
        assert_eq!(cfg.card_radius, None);
    }

    #[test]
    fn card_radius_is_read_from_main_section() {
        let p = |s: &str| Config::parse(s).card_radius;
        assert_eq!(p("[main]\ncard_radius = 12.5\n"), Some(12.5));
        assert_eq!(p("[main]\ncard_radius = 90\n"), Some(90.0));
        assert_eq!(p("[main]\ncard_radius = \"auto\"\n"), None);
        assert_eq!(p("[main]\ncard_radius = \"round\"\n"), None);
    }

    #[test]
    fn negative_card_radius_clamped_to_zero() {
        let cfg = Config::parse("[main]\ncard_radius = -4.0\n");
        assert_eq!(cfg.card_radius, Some(0.0));
    }

    #[test]
    fn missing_keybinds_table_yields_empty_not_defaults() {
        let cfg = Config::parse("");
        assert_eq!(cfg.long_press_ms, DEFAULT_LONG_PRESS_MS);
        assert!(cfg.bindings.is_empty());
    }

    #[test]
    fn vrr_defaults_on_and_parses() {
        assert!(Config::parse("[main]\n").vrr);
        assert!(Config::defaults().vrr);
        assert!(!Config::parse("[main]\nvrr = false\n").vrr);
    }

    #[test]
    fn uclamp_min_defaults_to_auto() {
        assert_eq!(Config::parse("[main]\n").uclamp_min, UclampMin::Auto);
        assert_eq!(Config::defaults().uclamp_min, UclampMin::Auto);
    }

    #[test]
    fn uclamp_min_accepts_auto_off_and_numbers() {
        let p = |s: &str| Config::parse(s).uclamp_min;
        assert_eq!(p("[main]\nuclamp_min = \"auto\"\n"), UclampMin::Auto);
        assert_eq!(p("[main]\nuclamp_min = \"AUTO\"\n"), UclampMin::Auto);
        assert_eq!(p("[main]\nuclamp_min = \"off\"\n"), UclampMin::Off);
        assert_eq!(p("[main]\nuclamp_min = 0\n"), UclampMin::Off);
        assert_eq!(p("[main]\nuclamp_min = 450\n"), UclampMin::Fixed(450));
        assert_eq!(p("[main]\nuclamp_min = 1024\n"), UclampMin::Fixed(1024));
    }

    #[test]
    fn uclamp_min_rejects_out_of_range_and_nonsense() {
        let p = |s: &str| Config::parse(s).uclamp_min;
        assert_eq!(p("[main]\nuclamp_min = 2000\n"), UclampMin::Auto);
        assert_eq!(p("[main]\nuclamp_min = -5\n"), UclampMin::Auto);
        assert_eq!(p("[main]\nuclamp_min = \"fast\"\n"), UclampMin::Auto);
        assert_eq!(p("[main]\nuclamp_min = 1.5\n"), UclampMin::Auto);
    }

    #[test]
    fn gpu_min_mhz_parses_auto_off_and_numbers() {
        let p = |s: &str| Config::parse(s).gpu_min_mhz;
        assert_eq!(p("[main]\n"), GpuMinMhz::Auto);
        assert_eq!(p("[main]\ngpu_min_mhz = \"off\"\n"), GpuMinMhz::Off);
        assert_eq!(p("[main]\ngpu_min_mhz = 0\n"), GpuMinMhz::Off);
        assert_eq!(p("[main]\ngpu_min_mhz = 450\n"), GpuMinMhz::Fixed(450));
        assert_eq!(p("[main]\ngpu_min_mhz = -1\n"), GpuMinMhz::Auto);
        assert_eq!(p("[main]\ngpu_min_mhz = \"fast\"\n"), GpuMinMhz::Auto);
    }

    #[test]
    fn a_bad_uclamp_min_does_not_break_the_rest_of_main() {
        let cfg = Config::parse("[main]\nuclamp_min = \"nope\"\ncard_radius = 42.0\n");
        assert_eq!(cfg.uclamp_min, UclampMin::Auto);
        assert_eq!(cfg.card_radius, Some(42.0));
    }

    #[test]
    fn defaults_cover_the_labelled_keyboard_keys() {
        let cfg = Config::defaults();
        let action = |key: &str| {
            cfg.bindings
                .iter()
                .find(|b| b.key == key && b.mods == ModMask::NONE)
                .map(|b| b.action.clone())
        };
        for (key, expected) in [
            ("XF86AudioMute", Action::VolumeMute),
            ("XF86MonBrightnessUp", Action::BrightnessUp),
            ("XF86MonBrightnessDown", Action::BrightnessDown),
            ("XF86AudioPlay", Action::MediaPlayPause),
            ("XF86AudioPause", Action::MediaPlayPause),
            ("XF86AudioNext", Action::MediaNext),
            ("XF86AudioPrev", Action::MediaPrevious),
        ] {
            assert_eq!(action(key), Some(expected), "{key}");
        }
    }

    #[test]
    fn defaults_cover_the_fp5_buttons() {
        let cfg = Config::defaults();
        let find = |key: &str, press: PressKind| {
            cfg.bindings
                .iter()
                .find(|b| b.key == key && b.press == press)
                .cloned()
        };
        assert_eq!(
            find("XF86AudioRaiseVolume", PressKind::Short)
                .unwrap()
                .action,
            Action::VolumeUp
        );
        assert_eq!(
            find("XF86AudioLowerVolume", PressKind::Short)
                .unwrap()
                .action,
            Action::VolumeDown
        );
        assert_eq!(
            find("XF86AudioRaiseVolume", PressKind::Long)
                .unwrap()
                .action,
            Action::CloseApp
        );
        assert!(matches!(
            find("XF86AudioLowerVolume", PressKind::Long).unwrap().action,
            Action::Command(ref c) if c.contains("sc-osk|wvkbd-mobintl")
        ));
        assert_eq!(
            find("XF86PowerOff", PressKind::Short).unwrap().action,
            Action::ToggleDisplay
        );
        assert!(matches!(
            find("XF86PowerOff", PressKind::Long).unwrap().action,
            Action::Command(ref c) if c.contains("poweroff")
        ));
        let left = find("h", PressKind::Short).unwrap();
        assert_eq!(left.action, Action::WindowLeft);
        assert!(left.mods.logo && !left.mods.shift, "Super+h, not a bare h");
        let carry = cfg
            .bindings
            .iter()
            .find(|b| b.key == "j" && b.mods.shift)
            .unwrap();
        assert_eq!(carry.action, Action::MoveWindowDown);
        assert!(carry.mods.logo && carry.mods.shift);
        let arrow = |key: &str, shift: bool| {
            cfg.bindings
                .iter()
                .find(|b| b.key == key && b.mods.logo && b.mods.shift == shift)
                .map(|b| b.action.clone())
        };
        assert_eq!(arrow("Left", false), Some(Action::WindowLeft));
        assert_eq!(arrow("Right", false), Some(Action::WindowRight));
        assert_eq!(arrow("Up", false), Some(Action::WindowUp));
        assert_eq!(arrow("Down", false), Some(Action::WindowDown));
        assert_eq!(arrow("Left", true), Some(Action::MoveWindowLeft));
        assert_eq!(arrow("Down", true), Some(Action::MoveWindowDown));
        let super_key = |key: &str| {
            cfg.bindings
                .iter()
                .find(|b| b.key == key && b.mods.logo && !b.mods.shift)
                .map(|b| b.action.clone())
        };
        assert_eq!(super_key("j"), Some(Action::WindowDown));
        assert_eq!(super_key("k"), Some(Action::WindowUp));
        assert_eq!(super_key("comma"), Some(Action::ConsumeWindowIntoColumn));
        assert_eq!(super_key("period"), Some(Action::ExpelWindowFromColumn));
        assert_eq!(super_key("m"), Some(Action::MaximizeColumnWidth));
        assert_eq!(super_key("f"), Some(Action::ToggleFullscreen));
        assert_eq!(super_key("plus"), Some(Action::GrowColumnWidth));
        assert_eq!(super_key("equal"), Some(Action::GrowColumnWidth));
        assert_eq!(super_key("minus"), Some(Action::ShrinkColumnWidth));
        assert!(
            cfg.bindings
                .iter()
                .find(|b| b.key == "plus" && b.mods.logo && b.mods.shift)
                .is_some_and(|b| b.action == Action::GrowColumnWidth),
            "Super+Shift+= on a US layout is Super+Shift+plus"
        );
        let quit = find("q", PressKind::Short).unwrap();
        assert_eq!(quit.action, Action::CloseApp);
        assert!(quit.mods.logo && !quit.mods.shift, "Super+q, not a bare q");
        assert_eq!(
            find("space", PressKind::Short).unwrap().action,
            Action::Omnibar
        );
        assert_eq!(
            find("o", PressKind::Short).unwrap().action,
            Action::OmnibarOverview
        );
        assert_eq!(
            find("n", PressKind::Short).unwrap().action,
            Action::OmnibarNotices
        );
        assert_eq!(
            find("Tab", PressKind::Short).unwrap().action,
            Action::SwitcherNext
        );
        // Bound as Tab, not ISO_Left_Tab.
        let prev = cfg
            .bindings
            .iter()
            .find(|b| b.key == "Tab" && b.mods.shift)
            .unwrap();
        assert_eq!(prev.action, Action::SwitcherPrev);
        assert!(prev.mods.logo && prev.mods.shift);
        let shot = cfg
            .bindings
            .iter()
            .find(|b| b.key == "p" && !b.mods.shift)
            .unwrap();
        assert_eq!(shot.action, Action::Screenshot);
        assert!(shot.mods.logo);
        let region = cfg
            .bindings
            .iter()
            .find(|b| b.key == "p" && b.mods.shift)
            .unwrap();
        assert_eq!(region.action, Action::ScreenshotRegion);
        assert!(region.mods.logo);
        let lock = cfg
            .bindings
            .iter()
            .find(|b| b.key == "l" && b.mods.ctrl)
            .unwrap();
        assert_eq!(lock.action, Action::Lock);
        assert!(lock.mods.logo && !lock.mods.shift);
    }

    #[test]
    fn parses_startup_commands() {
        let cfg = Config::parse("[main]\nstartup = [\"foo\", \"bar --baz\"]\n");
        assert_eq!(cfg.startup, vec!["foo", "bar --baz"]);
        assert!(Config::defaults().startup.is_empty());
    }

    #[test]
    fn parses_volume_actions() {
        let cfg = Config::parse(
            r#"
            [keybinds]
            [[keybinds.binding]]
            key = "XF86AudioRaiseVolume"
            press = "short"
            action = "volume-up"

            [[keybinds.binding]]
            key = "XF86AudioLowerVolume"
            press = "short"
            action = "volume-down"

            [[keybinds.binding]]
            key = "XF86AudioMute"
            press = "short"
            action = "volume-mute"
            "#,
        );
        assert_eq!(cfg.bindings.len(), 3);
        assert_eq!(cfg.bindings[0].action, Action::VolumeUp);
        assert_eq!(cfg.bindings[1].action, Action::VolumeDown);
        assert_eq!(cfg.bindings[2].action, Action::VolumeMute);
    }

    #[test]
    fn env_override_short_circuits_on_missing_var() {
        let env = |_: &str| None;
        assert_eq!(env_override(env), None);
    }

    #[test]
    fn env_override_uses_springchick_config_only() {
        let env = |k: &str| match k {
            "SPRINGCHICK_CONFIG" => Some("/tmp/x.toml".to_string()),
            _ => None,
        };
        assert_eq!(env_override(env), Some(PathBuf::from("/tmp/x.toml")));
    }

    #[test]
    fn candidate_paths_orders_xdg_then_etc() {
        let env = |k: &str| match k {
            "XDG_CONFIG_HOME" => Some("/home/u/.config".to_string()),
            _ => None,
        };
        assert_eq!(
            candidate_paths(env),
            vec![
                PathBuf::from("/home/u/.config/springchick/config.toml"),
                PathBuf::from("/etc/springchick/config.toml"),
            ]
        );
    }

    #[test]
    fn candidate_paths_falls_back_to_home_for_xdg() {
        let env = |k: &str| match k {
            "HOME" => Some("/home/u".to_string()),
            _ => None,
        };
        assert_eq!(
            candidate_paths(env),
            vec![
                PathBuf::from("/home/u/.config/springchick/config.toml"),
                PathBuf::from("/etc/springchick/config.toml"),
            ]
        );
    }

    #[test]
    fn candidate_paths_omits_xdg_when_neither_var_set() {
        let env = |_: &str| None;
        assert_eq!(
            candidate_paths(env),
            vec![PathBuf::from("/etc/springchick/config.toml")],
        );
    }

    #[test]
    fn pictures_dir_prefers_env_then_user_dirs_then_home() {
        let home = |k: &str| (k == "HOME").then(|| "/home/u".to_string());
        let none = |_: &Path| None;
        assert_eq!(
            pictures_dir(home, none),
            Some(PathBuf::from("/home/u/Pictures"))
        );
        let user_dirs = |p: &Path| {
            assert_eq!(p, Path::new("/home/u/.config/user-dirs.dirs"));
            Some("# c\nXDG_DESKTOP_DIR=\"$HOME/D\"\nXDG_PICTURES_DIR=\"$HOME/Bilder\"\n".into())
        };
        assert_eq!(
            pictures_dir(home, user_dirs),
            Some(PathBuf::from("/home/u/Bilder"))
        );
        let env = |k: &str| match k {
            "XDG_PICTURES_DIR" => Some("/srv/pics".to_string()),
            _ => home(k),
        };
        assert_eq!(
            pictures_dir(env, user_dirs),
            Some(PathBuf::from("/srv/pics"))
        );
        assert_eq!(pictures_dir(|_| None, none), None);
    }

    #[test]
    fn resources_default_when_section_absent() {
        assert_eq!(Config::parse("").resources, Resources::default());
    }

    #[test]
    fn resources_section_parses() {
        let c = Config::parse(
            "[resources]\nenable = false\nfg_cpu_weight = 500\nbg_cpu_weight = 5\nbg_memory_high = \"512M\"\nbg_cpu_quota = \"10%\"\nbg_allowed_cpus = \"0-3\"\n",
        );
        assert_eq!(
            c.resources,
            Resources {
                enable: false,
                fg_cpu_weight: 500,
                bg_cpu_weight: 5,
                bg_memory_high: "512M".to_string(),
                bg_cpu_quota: "10%".to_string(),
                bg_allowed_cpus: "0-3".to_string(),
                ..Resources::default()
            }
        );
    }

    #[test]
    fn resources_freeze_and_app_policies() {
        let c = Config::parse(
            "[resources]\nfreeze = false\nfreeze_delay_secs = 5\n[resources.apps]\n\"org.gnome.Maps\" = \"ignore\"\n\"x\" = \"bogus\"\n",
        );
        assert!(!c.resources.freeze);
        assert_eq!(c.resources.freeze_delay_secs, 5);
        assert_eq!(
            c.resources.apps.get("org.gnome.Maps"),
            Some(&AppPolicy::Ignore)
        );
        assert!(!c.resources.apps.contains_key("x"));
    }

    #[test]
    fn resources_bad_values_drop_to_defaults() {
        let c = Config::parse(
            "[resources]\nfg_cpu_weight = 99999\nbg_cpu_weight = 7\nbg_memory_high = \"lots\"\n",
        );
        let d = Resources::default();
        assert_eq!(c.resources.fg_cpu_weight, d.fg_cpu_weight);
        assert_eq!(c.resources.bg_memory_high, d.bg_memory_high);
        assert_eq!(c.resources.bg_cpu_weight, 7);
    }

    #[test]
    fn memory_sizes_systemd_accepts() {
        for ok in [
            "infinity", "Infinity", "512M", "1G", "2Gi", "80%", "1048576",
        ] {
            assert!(is_memory_size(ok), "{ok} should be accepted");
        }
        for bad in ["", "lots", "M", "512MB", "-1", "1.5G"] {
            assert!(!is_memory_size(bad), "{bad} should be rejected");
        }
    }

    #[test]
    fn cpu_lists_systemd_accepts() {
        for ok in ["auto", "off", "0", "0-3", "0-1,4", "2,5,7"] {
            assert!(is_cpu_list(ok), "{ok} should be accepted");
        }
        for bad in ["", "0-", "-3", "0,,1", "big", "0-3%"] {
            assert!(!is_cpu_list(bad), "{bad} should be rejected");
        }
    }

    #[test]
    fn cpu_quotas_systemd_accepts() {
        for ok in ["infinity", "30%", "5%", "200%"] {
            assert!(is_cpu_quota(ok), "{ok} should be accepted");
        }
        for bad in ["", "30", "%", "30.5%", "-30%", "lots"] {
            assert!(!is_cpu_quota(bad), "{bad} should be rejected");
        }
    }
}
