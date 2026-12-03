//! Pure UI state machine: `transition(state, event) -> Effect`.

use crate::switcher::DeckRow;
use sc_anim::Spring;
use sc_input::{NavTarget, Tracker};
use tracing::debug;

/// Index into the compositor's toplevel vec.
pub type ToplevelId = usize;

/// A card leaving by its close button. `progress` is its lift in screen
/// heights; the toplevel is closed once it has flown off.
#[derive(Clone, Copy, Debug)]
pub struct CardClose {
    pub toplevel: ToplevelId,
    pub progress: Spring,
}

/// Past the top edge from the deck's front slot.
const CLOSE_GONE: f32 = 0.85;

/// A card picked up by a long press, to drop on another workspace. Offsets
/// are px from its slot: pinned to the finger while `held`, then sprung back.
#[derive(Clone, Copy, Debug)]
pub struct Carry {
    pub toplevel: ToplevelId,
    pub dx: Spring,
    pub dy: Spring,
    pub held: bool,
}

/// Under-damped (critical ≈ 36) for one small bounce past rest.
fn card_spring(value: f32, target: f32) -> Spring {
    let mut s = Spring::new(value);
    s.stiffness = 320.0;
    s.damping = 26.0;
    s.retarget(target);
    s
}

impl Carry {
    pub fn held(toplevel: ToplevelId) -> Self {
        Self {
            toplevel,
            dx: card_spring(0.0, 0.0),
            dy: card_spring(0.0, 0.0),
            held: true,
        }
    }

    /// Pins the card `(dx, dy)` px from its slot.
    pub fn pin(&mut self, dx: f32, dy: f32) {
        self.dx = card_spring(dx, dx);
        self.dy = card_spring(dy, dy);
    }

    /// Lets go: the card springs to its slot from where it is.
    pub fn release(&mut self) {
        self.held = false;
        self.dx.retarget(0.0);
        self.dy.retarget(0.0);
    }
}

/// Every workspace as a deck and its focused index, for seeding the
/// switcher (`Workspaces::decks`).
pub type Decks = Vec<(Vec<ToplevelId>, usize)>;

/// Window → icon shrink, much stiffer than `Spring::zoom`: there's nothing
/// to watch while it runs. `MINIMIZE_HANDOVER` cuts the tail.
fn minimize_spring(from: f32, to: f32) -> Spring {
    let mut s = Spring::new(from);
    s.stiffness = 760.0;
    s.damping = 55.0;
    s.retarget(to);
    s
}

/// Heights/s, for a ~3% lift settling in under a third of a second.
const HOME_BOUNCE_KICK: f32 = 1.1;

/// Hand over to the deck here instead of waiting for `is_settled`; the rest
/// is sub-pixel and the deck can't be stepped until it exists.
const SWITCHER_HANDOVER: f32 = 0.985;

/// The shrink's tail reads as a hitch before Home appears.
const MINIMIZE_HANDOVER: f32 = 0.95;

/// A few pixels from fullscreen; the spring itself takes 0.2 s more to settle.
const OPEN_HANDOVER: f32 = 0.999;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomOrigin {
    /// Logical px.
    pub center: (f32, f32),
    /// Icon ≈ 0.1, switcher card ≈ 0.62.
    pub scale: f32,
}

impl ZoomOrigin {
    pub fn icon(center: (f32, f32)) -> Self {
        Self { center, scale: 0.1 }
    }
    pub fn card(center: (f32, f32), scale: f32) -> Self {
        Self { center, scale }
    }
    // ponytail: told apart by size; carry the kind if a third origin appears.
    pub fn is_card(&self) -> bool {
        self.scale > 0.3
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OpenMode {
    Zoom,
    /// In place over a still Home: search from the library's search bar.
    Fade,
    /// The search app; it has no icon origin.
    SlideUp,
    /// Home-bar rightward swipe: Home slides right, uncovering the top card.
    SlideFromLeft,
}

#[derive(Clone, Debug)]
pub enum UiState {
    Home {
        page: usize,
        page_spring: Spring,
        page_count: usize,
        /// Fractions of screen height, positive = up. Kicked by
        /// [`UiEvent::HomeBounce`].
        bounce: Spring,
    },
    App {
        toplevel: ToplevelId,
        app_id: String,
    },
    AppOpening {
        toplevel: ToplevelId,
        app_id: String,
        /// 0 = icon size, 1 = fullscreen.
        progress: Spring,
        origin: ZoomOrigin,
        open_mode: OpenMode,
    },
    AppClosing {
        toplevel: ToplevelId,
        app_id: String,
        progress: Spring,
        origin: ZoomOrigin,
    },
    /// Finger on the bar, dragging the window.
    Grabbing {
        toplevel: ToplevelId,
        app_id: String,
        tracker: Tracker,
        /// The switcher haptic has fired on this drag.
        tapped: bool,
        /// The live fan: this window, then its left neighbours. Filled in by
        /// the caller after the grab starts.
        cards: Vec<ToplevelId>,
    },
    Settling {
        toplevel: ToplevelId,
        app_id: String,
        target: NavTarget,
        /// 0 = app fullscreen, 1 = target reached.
        progress: Spring,
        origin: ZoomOrigin,
        /// Kept only for a `Switcher` target, so the fan stays up through the
        /// settle.
        cards: Vec<ToplevelId>,
    },
    /// The current app follows the finger sideways, revealing its neighbour
    /// in the row. Rubber-bands at the ends.
    QuickSwitch {
        current: ToplevelId,
        current_app: String,
        /// Revealed by a rightward swipe: the window on the left.
        prev: Option<(ToplevelId, String)>,
        /// Revealed by a leftward swipe: the window on the right.
        next: Option<(ToplevelId, String)>,
        /// Fraction of screen width; `+` slides right, revealing `prev`.
        offset: Spring,
        /// `Some` = settling onto this app, `None` = springing back. Read once
        /// `releasing`.
        commit: Option<(ToplevelId, String)>,
        releasing: bool,
        /// Where `offset` is 0.
        start_x: f32,
        /// Normalized grab origin, so an upward drag can return to `Grabbing` with a
        /// continuous `up_progress`.
        origin: sc_input::Pt,
    },
    Switcher {
        /// Every workspace, the empty one last.
        rows: Vec<DeckRow>,
        /// The workspace in front.
        row: usize,
        /// Continuous row index.
        row_pos: Spring,
        /// 0 = the deck, 1 = the overview.
        zoom: Spring,
        close: Option<CardClose>,
        carry: Option<Carry>,
        /// 0 = below the bottom edge, 1 = at rest. Starts at 1 from a grab (the
        /// settle already placed it); only the Home-bar swipe-up plays the rise.
        /// Retargeted to 0 to leave; settled at 0 tells `Tick` the exit is done.
        enter: Spring,
        /// Exit off the left edge instead of sinking. Set by tap-outside dismiss.
        exit_left: bool,
    },
}

/// Stiff and under-damped, so a kick reads as a rebound.
fn bounce_spring() -> Spring {
    let mut s = Spring::new(0.0);
    s.stiffness = 500.0;
    s.damping = 26.0;
    s
}

impl UiState {
    pub(crate) fn switcher(decks: Decks, row: usize, enter: Spring) -> Self {
        let row = row.min(decks.len().saturating_sub(1));
        UiState::Switcher {
            rows: decks
                .into_iter()
                .map(|(cards, focus)| DeckRow::new(cards, focus))
                .collect(),
            row,
            row_pos: Spring::new(row as f32),
            zoom: Spring::new(0.0).zoomed(),
            close: None,
            carry: None,
            enter,
            exit_left: false,
        }
    }

    pub fn home(page: usize, page_count: usize) -> Self {
        let mut spring = Spring::new(page as f32);
        spring.retarget(page as f32);
        UiState::Home {
            page,
            page_spring: spring,
            page_count,
            bounce: bounce_spring(),
        }
    }

    /// Clients set their xdg `app_id` after map, so retag the live UI.
    pub fn retag_app(&mut self, toplevel: ToplevelId, app_id: &str) {
        let set = |a: &mut String| *a = app_id.to_string();
        match self {
            UiState::App {
                toplevel: t,
                app_id: a,
                ..
            }
            | UiState::AppOpening {
                toplevel: t,
                app_id: a,
                ..
            }
            | UiState::AppClosing {
                toplevel: t,
                app_id: a,
                ..
            }
            | UiState::Grabbing {
                toplevel: t,
                app_id: a,
                ..
            }
            | UiState::Settling {
                toplevel: t,
                app_id: a,
                ..
            } if *t == toplevel => {
                set(a);
            }
            UiState::QuickSwitch {
                current,
                current_app,
                prev,
                next,
                commit,
                ..
            } => {
                if *current == toplevel {
                    set(current_app);
                }
                for (t, a) in [prev, next, commit].into_iter().flatten() {
                    if *t == toplevel {
                        set(a);
                    }
                }
            }
            _ => {}
        }
    }

    pub fn foreground_toplevel(&self) -> Option<ToplevelId> {
        match self {
            UiState::App { toplevel, .. }
            | UiState::AppOpening { toplevel, .. }
            | UiState::AppClosing { toplevel, .. }
            | UiState::Grabbing { toplevel, .. }
            | UiState::Settling { toplevel, .. } => Some(*toplevel),
            UiState::QuickSwitch { current, .. } => Some(*current),
            UiState::Home { .. } => None,
            UiState::Switcher { rows, row, .. } => rows.get(*row).and_then(DeckRow::focused),
        }
    }

    pub fn needs_animation(&self) -> bool {
        match self {
            UiState::AppOpening { progress, .. } => !progress.is_settled(),
            UiState::AppClosing { progress, .. } => !progress.is_settled(),
            UiState::Settling { progress, .. } => !progress.is_settled(),
            UiState::Home {
                page_spring,
                bounce,
                ..
            } => !page_spring.is_settled() || !bounce.is_settled(),
            UiState::Grabbing { .. } => true,
            // Dragging repaints on move; releasing must tick until settled.
            UiState::QuickSwitch {
                releasing, offset, ..
            } => *releasing && !offset.is_settled(),
            UiState::App { .. } => false,
            UiState::Switcher {
                rows,
                row_pos,
                zoom,
                close,
                carry,
                enter,
                ..
            } => {
                rows.iter().any(|r| !r.scroll.is_settled())
                    || !row_pos.is_settled()
                    || !zoom.is_settled()
                    || !enter.is_settled()
                    || close.is_some()
                    || carry.is_some_and(|c| !c.held)
            }
        }
    }
}

#[derive(Clone, Debug)]
pub enum UiEvent {
    AppMapped {
        toplevel: ToplevelId,
        app_id: String,
        origin: ZoomOrigin,
        open_mode: OpenMode,
    },
    /// No zoom animation.
    RaiseApp {
        toplevel: ToplevelId,
        app_id: String,
    },
    ReturnHome {
        origin: ZoomOrigin,
    },
    /// `next` is the fallback when the closed one was in front, resolved by the
    /// caller from the workspace; `None` lands Home.
    ToplevelClosed {
        toplevel: ToplevelId,
        next: Option<(ToplevelId, String)>,
    },
    GrabStart {
        point: sc_input::Pt,
    },
    GrabMove {
        point: sc_input::Pt,
        dt: f32,
    },
    GrabRelease,
    /// Touch-down while animating.
    Interrupt {
        point: sc_input::Pt,
    },
    Tick {
        dt: f32,
    },
    /// From a grab release: the settle already fanned it open, so no entrance.
    EnterSwitcher {
        decks: Decks,
        row: usize,
    },
    /// From Home (bar swipe-up): the deck rises from below.
    OpenSwitcherFromHome {
        decks: Decks,
        row: usize,
    },
    /// The workspaces changed under the switcher (a window closed or moved).
    SwitcherSync {
        decks: Decks,
        row: usize,
    },
    /// From an app without a gesture (Super+Tab): the app shrinks into the
    /// front slot via the same `Settling` path as a grab release.
    OpenSwitcherFromApp {
        cards: Vec<ToplevelId>,
        origin: ZoomOrigin,
    },
    /// Positive = toward the cards fanned behind. Wraps both ways.
    SwitcherStep {
        delta: i32,
    },
    /// Bring a workspace in front. Clamped.
    SwitcherGoRow {
        row: usize,
    },
    SwitcherZoom {
        overview: bool,
    },
    /// Rubber-band Home and stay.
    HomeBounce,
    /// `app_id` is resolved by the caller; the deck tracks only ids.
    SwitcherTapCard {
        toplevel: ToplevelId,
        app_id: String,
        origin: ZoomOrigin,
    },
    /// The card flies off first; `Tick` then answers `CloseToplevel`.
    SwitcherCloseCard {
        toplevel: ToplevelId,
    },
    /// Tap on empty area.
    SwitcherDismiss,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    CloseToplevel {
        toplevel: ToplevelId,
    },
    /// The caller populates the cards.
    EnterSwitcher,
    /// The drag just reached the switcher line.
    Haptic,
    None,
}

/// Only the settled `App` state focuses a client; a hidden app must not eat
/// keys.
pub fn desired_focus(state: &UiState) -> Option<ToplevelId> {
    match state {
        UiState::App { toplevel, .. } => Some(*toplevel),
        _ => None,
    }
}

/// The keyboard also follows an app on its way in, so the OSK rises with
/// the zoom instead of after it.
pub fn keyboard_focus(state: &UiState) -> Option<ToplevelId> {
    match state {
        UiState::App { toplevel, .. } | UiState::AppOpening { toplevel, .. } => Some(*toplevel),
        _ => None,
    }
}

pub fn transition(state: &mut UiState, event: UiEvent) -> Effect {
    match event {
        UiEvent::AppMapped {
            toplevel,
            app_id,
            origin,
            open_mode,
        } => {
            *state = UiState::AppOpening {
                toplevel,
                app_id,
                progress: Spring::zoom(0.0, 1.0),
                origin,
                open_mode,
            };
            Effect::None
        }
        UiEvent::RaiseApp { toplevel, app_id } => {
            *state = UiState::App { toplevel, app_id };
            Effect::None
        }
        UiEvent::ReturnHome { origin } => {
            match state {
                UiState::App {
                    toplevel, app_id, ..
                }
                | UiState::Grabbing {
                    toplevel, app_id, ..
                }
                | UiState::Settling {
                    toplevel, app_id, ..
                } => {
                    let toplevel = *toplevel;
                    let app_id = app_id.clone();
                    *state = UiState::AppClosing {
                        toplevel,
                        app_id,
                        progress: minimize_spring(1.0, 0.0),
                        origin,
                    };
                }
                // From the deck, play its entrance backwards and land Home.
                UiState::Switcher { enter, .. } => enter.retarget(0.0),
                _ => {}
            }
            Effect::None
        }
        UiEvent::ToplevelClosed { toplevel, next } => {
            let is_foreground = match state {
                UiState::App { toplevel: t, .. }
                | UiState::AppOpening { toplevel: t, .. }
                | UiState::AppClosing { toplevel: t, .. }
                | UiState::Grabbing { toplevel: t, .. }
                | UiState::Settling { toplevel: t, .. }
                | UiState::QuickSwitch { current: t, .. } => *t == toplevel,
                _ => false,
            };
            if is_foreground {
                // Already on its way Home (search exits mid-close after a drag handoff).
                let next = next.filter(|_| !matches!(state, UiState::AppClosing { .. }));
                *state = match next {
                    Some((t, app_id)) => UiState::App {
                        toplevel: t,
                        app_id,
                    },
                    None => UiState::home(0, 1),
                };
            }
            // The switcher is re-seeded by the caller (`SwitcherSync`).
            Effect::None
        }
        UiEvent::GrabStart { point } => {
            if let UiState::App {
                toplevel, app_id, ..
            } = state
            {
                let toplevel = *toplevel;
                let app_id = app_id.clone();
                *state = UiState::Grabbing {
                    toplevel,
                    app_id,
                    tracker: Tracker::begin(point),
                    tapped: false,
                    cards: Vec::new(),
                };
            }
            Effect::None
        }
        UiEvent::GrabMove { point, dt } => {
            if let UiState::Grabbing {
                tracker, tapped, ..
            } = state
            {
                tracker.update(point, dt);
                // Once a drag, when letting go would open the switcher: not
                // on a flick through the band on the way Home.
                if !*tapped && sc_input::classify_release(tracker) == NavTarget::Switcher {
                    *tapped = true;
                    return Effect::Haptic;
                }
            }
            Effect::None
        }
        UiEvent::GrabRelease => {
            if let UiState::Grabbing {
                toplevel,
                app_id,
                tracker,
                cards,
                ..
            } = state
            {
                let target = sc_input::classify_release(tracker);
                debug!(target: "springchick::debug", "GrabRelease target={:?} progress={} vel={}", target, tracker.up_progress(), tracker.velocity.y);
                let toplevel = *toplevel;
                let app_id = app_id.clone();
                let cards = if matches!(target, NavTarget::Switcher) {
                    std::mem::take(cards)
                } else {
                    Vec::new()
                };
                let current_progress = tracker.up_progress().clamp(0.0, 1.0);
                let mut progress = if matches!(target, NavTarget::Home) {
                    minimize_spring(current_progress, current_progress)
                } else if matches!(target, NavTarget::BackToApp) {
                    // 1 = the release pose (the caller puts it in `origin`), 0 = fullscreen.
                    let mut s = Spring::zoom(1.0, 0.0);
                    s.velocity = -tracker.velocity.y / current_progress.max(0.05);
                    s
                } else {
                    Spring::new(current_progress).zoomed()
                };
                if !matches!(target, NavTarget::BackToApp) {
                    progress.velocity = -tracker.velocity.y; // upward velocity → positive progress
                    progress.retarget(1.0);
                }
                *state = UiState::Settling {
                    toplevel,
                    app_id,
                    target,
                    progress,
                    origin: ZoomOrigin::icon((0.5, 0.5)), // overridden by the caller
                    cards,
                };
            }
            Effect::None
        }
        UiEvent::Interrupt { point } => {
            match state {
                UiState::Settling {
                    toplevel, app_id, ..
                }
                | UiState::AppClosing {
                    toplevel, app_id, ..
                } => {
                    let toplevel = *toplevel;
                    let app_id = app_id.clone();
                    *state = UiState::Grabbing {
                        toplevel,
                        app_id,
                        tracker: Tracker::begin(point),
                        tapped: false,
                        cards: Vec::new(),
                    };
                }
                UiState::AppOpening {
                    toplevel, app_id, ..
                } => {
                    let toplevel = *toplevel;
                    let app_id = app_id.clone();
                    *state = UiState::App { toplevel, app_id };
                }
                _ => {}
            }
            Effect::None
        }
        UiEvent::Tick { dt } => {
            match state {
                UiState::AppOpening {
                    toplevel,
                    app_id,
                    progress,
                    ..
                } => {
                    progress.step(dt);
                    if progress.is_settled() || progress.value >= OPEN_HANDOVER {
                        let toplevel = *toplevel;
                        let app_id = app_id.clone();
                        *state = UiState::App { toplevel, app_id };
                    }
                }
                UiState::AppClosing { progress, .. } => {
                    progress.step(dt);
                    if progress.is_settled() || progress.value <= 1.0 - MINIMIZE_HANDOVER {
                        *state = UiState::home(0, 1);
                    }
                }
                UiState::Settling {
                    toplevel,
                    app_id,
                    target,
                    progress,
                    ..
                } => {
                    progress.step(dt);
                    // Hand over just before the asymptotic tail, which only delays the first
                    // card step or touch.
                    let handover = progress.value
                        >= match target {
                            NavTarget::Switcher => SWITCHER_HANDOVER,
                            NavTarget::Home => MINIMIZE_HANDOVER,
                            _ => f32::INFINITY,
                        };
                    if progress.is_settled() || handover {
                        debug!(target: "springchick::debug", "Settling resolved target={:?}", target);
                        match target {
                            NavTarget::BackToApp => {
                                let toplevel = *toplevel;
                                let app_id = app_id.clone();
                                *state = UiState::App { toplevel, app_id };
                            }
                            NavTarget::Home => {
                                *state = UiState::home(0, 1);
                            }
                            NavTarget::Switcher => {
                                *state = UiState::home(0, 1);
                                return Effect::EnterSwitcher;
                            }
                            NavTarget::QuickSwitch(_) => {
                                // The caller raises the adjacent app.
                                *state = UiState::home(0, 1);
                            }
                        }
                    }
                }
                UiState::Home {
                    page_spring,
                    bounce,
                    ..
                } => {
                    page_spring.step(dt);
                    bounce.step(dt);
                }
                UiState::Switcher {
                    rows,
                    row_pos,
                    zoom,
                    close,
                    carry,
                    enter,
                    ..
                } => {
                    for r in rows.iter_mut() {
                        r.scroll.step(dt);
                    }
                    row_pos.step(dt);
                    zoom.step(dt);
                    enter.step(dt);
                    // Settled at 0: the deck has finished sinking.
                    if enter.target == 0.0 && enter.is_settled() {
                        *state = UiState::home(0, 1);
                        return Effect::None;
                    }
                    if let Some(c) = carry.as_mut().filter(|c| !c.held) {
                        c.dx.step(dt);
                        c.dy.step(dt);
                        if c.dx.is_settled() && c.dy.is_settled() {
                            *carry = None;
                        }
                    }
                    if let Some(c) = close {
                        c.progress.step(dt);
                        if c.progress.value >= CLOSE_GONE {
                            let toplevel = c.toplevel;
                            *close = None;
                            return Effect::CloseToplevel { toplevel };
                        }
                    }
                }
                UiState::QuickSwitch {
                    current,
                    current_app,
                    commit,
                    offset,
                    releasing,
                    ..
                } if *releasing => {
                    offset.step(dt);
                    if offset.is_settled() {
                        // The committed neighbour, or back to where we started.
                        let (toplevel, app_id) = commit
                            .take()
                            .unwrap_or_else(|| (*current, current_app.clone()));
                        *state = UiState::App { toplevel, app_id };
                    }
                }
                _ => {}
            }
            Effect::None
        }
        UiEvent::EnterSwitcher { decks, row } => {
            debug!(target: "springchick::debug", "EnterSwitcher decks={:?}", decks);
            // Already fanned by the settle, so no entrance.
            *state = UiState::switcher(decks, row, Spring::new(1.0));
            Effect::None
        }
        UiEvent::OpenSwitcherFromHome { decks, row } => {
            debug!(target: "springchick::debug", "OpenSwitcherFromHome decks={:?}", decks);
            // Only from Home; the grab path has its own entry.
            if matches!(state, UiState::Home { .. }) && decks.iter().any(|(c, _)| !c.is_empty()) {
                *state = UiState::switcher(decks, row, Spring::zoom(0.0, 1.0));
            }
            Effect::None
        }
        UiEvent::SwitcherSync { decks, row } => {
            if let UiState::Switcher {
                rows,
                row: cur,
                row_pos,
                close,
                carry,
                ..
            } = state
            {
                if decks.iter().all(|(c, _)| c.is_empty()) {
                    *state = UiState::home(0, 1);
                    return Effect::None;
                }
                let row = row.min(decks.len() - 1);
                // A workspace went away: the ones below it move up without the
                // view paging after them.
                if decks.len() < rows.len() {
                    row_pos.value += row as f32 - *cur as f32;
                }
                let mut old = std::mem::take(rows).into_iter();
                *rows = decks
                    .into_iter()
                    .map(|(cards, focus)| {
                        let mut scroll = old.next().map_or(Spring::new(focus as f32), |r| r.scroll);
                        scroll.retarget(focus as f32);
                        DeckRow {
                            cards,
                            scroll,
                            spans: Vec::new(),
                        }
                    })
                    .collect();
                *cur = row;
                row_pos.retarget(row as f32);
                let gone = |t: ToplevelId| !rows.iter().any(|r| r.cards.contains(&t));
                if close.is_some_and(|c| gone(c.toplevel)) {
                    *close = None;
                }
                if carry.is_some_and(|c| gone(c.toplevel)) {
                    *carry = None;
                }
            }
            Effect::None
        }
        UiEvent::OpenSwitcherFromApp { cards, origin } => {
            if let UiState::App { toplevel, app_id } = state {
                if !cards.is_empty() {
                    let toplevel = *toplevel;
                    let app_id = app_id.clone();
                    // Much stiffer than a finger's settle: the first Tab step waits for the
                    // handover.
                    let mut progress = Spring::zoom(0.0, 1.0);
                    progress.stiffness = 2000.0;
                    progress.damping = 90.0;
                    *state = UiState::Settling {
                        toplevel,
                        app_id,
                        target: NavTarget::Switcher,
                        progress,
                        origin,
                        cards,
                    };
                }
            }
            Effect::None
        }
        UiEvent::SwitcherStep { delta } => {
            if let UiState::Switcher { rows, row, .. } = state {
                if let Some(DeckRow { cards, scroll, .. }) = rows.get_mut(*row) {
                    let n = cards.len() as i32;
                    if n > 0 {
                        // Step from the target, so repeats mid-flight each add a card.
                        let from = scroll.target.round() as i32;
                        scroll.retarget((from + delta).rem_euclid(n) as f32);
                    }
                }
            }
            Effect::None
        }
        UiEvent::SwitcherGoRow { row: to } => {
            if let UiState::Switcher {
                rows, row, row_pos, ..
            } = state
            {
                *row = to.min(rows.len().saturating_sub(1));
                row_pos.retarget(*row as f32);
            }
            Effect::None
        }
        UiEvent::SwitcherZoom { overview } => {
            if let UiState::Switcher { zoom, .. } = state {
                zoom.retarget(if overview { 1.0 } else { 0.0 });
            }
            Effect::None
        }
        UiEvent::HomeBounce => {
            if let UiState::Home { bounce, .. } = state {
                bounce.velocity = HOME_BOUNCE_KICK;
            }
            Effect::None
        }
        UiEvent::SwitcherTapCard {
            toplevel,
            app_id,
            origin,
        } => {
            if let UiState::Switcher { rows, .. } = state {
                if rows.iter().any(|r| r.cards.contains(&toplevel)) {
                    *state = UiState::AppOpening {
                        toplevel,
                        app_id,
                        progress: Spring::zoom(0.0, 1.0),
                        origin,
                        open_mode: OpenMode::Zoom,
                    };
                }
            }
            Effect::None
        }
        UiEvent::SwitcherCloseCard { toplevel } => {
            if let UiState::Switcher { rows, close, .. } = state {
                if close.is_none() && rows.iter().any(|r| r.cards.contains(&toplevel)) {
                    *close = Some(CardClose {
                        toplevel,
                        progress: card_spring(0.0, 1.2),
                    });
                }
            }
            Effect::None
        }
        UiEvent::SwitcherDismiss => {
            // Slide off the left edge; `Tick` lands Home when it settles at 0.
            if let UiState::Switcher {
                enter, exit_left, ..
            } = state
            {
                *exit_left = true;
                enter.retarget(0.0);
            } else {
                *state = UiState::home(0, 1);
            }
            Effect::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_input::Pt;

    #[test]
    fn app_mapped_starts_opening_animation() {
        let mut state = UiState::home(0, 1);
        transition(
            &mut state,
            UiEvent::AppMapped {
                toplevel: 1,
                app_id: "foo".into(),
                origin: ZoomOrigin::icon((100.0, 200.0)),
                open_mode: OpenMode::Zoom,
            },
        );
        assert!(matches!(state, UiState::AppOpening { toplevel: 1, .. }));
    }

    #[test]
    fn opening_settles_to_app() {
        let mut state = UiState::home(0, 1);
        transition(
            &mut state,
            UiEvent::AppMapped {
                toplevel: 1,
                app_id: "foo".into(),
                origin: ZoomOrigin::icon((100.0, 200.0)),
                open_mode: OpenMode::Zoom,
            },
        );
        for _ in 0..500 {
            transition(&mut state, UiEvent::Tick { dt: 1.0 / 90.0 });
            if matches!(state, UiState::App { .. }) {
                break;
            }
        }
        assert!(matches!(state, UiState::App { toplevel: 1, .. }));
    }

    #[test]
    fn grab_start_from_app() {
        let mut state = UiState::App {
            toplevel: 1,
            app_id: "x".into(),
        };
        transition(
            &mut state,
            UiEvent::GrabStart {
                point: Pt { x: 0.5, y: 0.97 },
            },
        );
        assert!(matches!(state, UiState::Grabbing { toplevel: 1, .. }));
    }

    #[test]
    fn grab_release_back_to_app() {
        let mut state = UiState::App {
            toplevel: 1,
            app_id: "x".into(),
        };
        transition(
            &mut state,
            UiEvent::GrabStart {
                point: Pt { x: 0.5, y: 0.95 },
            },
        );
        transition(
            &mut state,
            UiEvent::GrabMove {
                point: Pt { x: 0.5, y: 0.92 },
                dt: 1.0 / 90.0,
            },
        );
        transition(&mut state, UiEvent::GrabRelease);
        assert!(matches!(state, UiState::Settling { .. }));
        if let UiState::Settling { target, .. } = &state {
            assert_eq!(*target, NavTarget::BackToApp);
        }
        for _ in 0..500 {
            transition(&mut state, UiEvent::Tick { dt: 1.0 / 90.0 });
            if matches!(state, UiState::App { .. }) {
                break;
            }
        }
        assert!(matches!(state, UiState::App { toplevel: 1, .. }));
    }

    /// Lift the card, then flick from below HOME_MIN: frames ticking between
    /// motion events must not eat the flick's velocity.
    #[test]
    fn grab_lift_then_flick_goes_home() {
        let mut state = UiState::App {
            toplevel: 1,
            app_id: "x".into(),
        };
        transition(
            &mut state,
            UiEvent::GrabStart {
                point: Pt { x: 0.5, y: 0.95 },
            },
        );
        let dt = 1.0 / 60.0;
        let mut y = 0.95;
        for step in [0.002; 25].into_iter().chain([0.0; 30]).chain([0.018; 8]) {
            y -= step;
            transition(
                &mut state,
                UiEvent::GrabMove {
                    point: Pt { x: 0.5, y },
                    dt,
                },
            );
            transition(&mut state, UiEvent::Tick { dt });
        }
        transition(&mut state, UiEvent::GrabRelease);
        match &state {
            UiState::Settling { target, .. } => assert_eq!(*target, NavTarget::Home),
            other => panic!("expected Settling, got {other:?}"),
        }
    }

    #[test]
    fn grab_release_home_on_flick() {
        let mut state = UiState::App {
            toplevel: 1,
            app_id: "x".into(),
        };
        transition(
            &mut state,
            UiEvent::GrabStart {
                point: Pt { x: 0.5, y: 0.95 },
            },
        );
        if let UiState::Grabbing { tracker, .. } = &mut state {
            tracker.current = Pt { x: 0.5, y: 0.70 };
            tracker.velocity = Pt { x: 0.0, y: -3.0 };
        }
        transition(&mut state, UiEvent::GrabRelease);
        if let UiState::Settling { target, .. } = &state {
            assert_eq!(*target, NavTarget::Home);
        }
        for _ in 0..500 {
            transition(&mut state, UiEvent::Tick { dt: 1.0 / 90.0 });
            if matches!(state, UiState::Home { .. }) {
                break;
            }
        }
        assert!(matches!(state, UiState::Home { .. }));
    }

    #[test]
    fn grab_crossing_the_switcher_line_taps_once() {
        let start = |state: &mut UiState| {
            *state = UiState::App {
                toplevel: 1,
                app_id: "x".into(),
            };
            transition(
                state,
                UiEvent::GrabStart {
                    point: Pt { x: 0.5, y: 0.95 },
                },
            );
        };
        let mv = |y, dt| UiEvent::GrabMove {
            point: Pt { x: 0.5, y },
            dt,
        };
        let mut state = UiState::home(0, 1);
        start(&mut state);
        assert!(matches!(
            transition(&mut state, mv(0.90, 0.3)),
            Effect::None
        ));
        assert!(matches!(
            transition(&mut state, mv(0.80, 0.3)),
            Effect::Haptic
        ));
        assert!(matches!(
            transition(&mut state, mv(0.75, 0.3)),
            Effect::None
        ));
        assert!(matches!(
            transition(&mut state, mv(0.90, 0.3)),
            Effect::None
        ));
        assert!(
            matches!(transition(&mut state, mv(0.80, 0.3)), Effect::None),
            "once a drag"
        );

        // A flick Home passes through the band without a tap.
        start(&mut state);
        for y in [0.85, 0.75, 0.65, 0.55, 0.45] {
            assert!(matches!(transition(&mut state, mv(y, 0.008)), Effect::None));
        }
    }

    #[test]
    fn interrupt_settling_returns_to_grab() {
        let mut state = UiState::App {
            toplevel: 1,
            app_id: "x".into(),
        };
        transition(
            &mut state,
            UiEvent::GrabStart {
                point: Pt { x: 0.5, y: 0.95 },
            },
        );
        if let UiState::Grabbing { tracker, .. } = &mut state {
            tracker.current = Pt { x: 0.5, y: 0.70 };
            tracker.velocity = Pt { x: 0.0, y: -3.0 };
        }
        transition(&mut state, UiEvent::GrabRelease);
        assert!(matches!(state, UiState::Settling { .. }));
        transition(
            &mut state,
            UiEvent::Interrupt {
                point: Pt { x: 0.5, y: 0.80 },
            },
        );
        assert!(matches!(state, UiState::Grabbing { toplevel: 1, .. }));
    }

    #[test]
    fn interrupt_opening_jumps_to_app() {
        let mut state = UiState::home(0, 1);
        transition(
            &mut state,
            UiEvent::AppMapped {
                toplevel: 1,
                app_id: "foo".into(),
                origin: ZoomOrigin::icon((100.0, 200.0)),
                open_mode: OpenMode::Zoom,
            },
        );
        assert!(matches!(state, UiState::AppOpening { .. }));
        transition(
            &mut state,
            UiEvent::Interrupt {
                point: Pt { x: 0.5, y: 0.5 },
            },
        );
        assert!(matches!(state, UiState::App { toplevel: 1, .. }));
    }

    #[test]
    fn toplevel_closed_during_grab() {
        let mut state = UiState::Grabbing {
            toplevel: 3,
            app_id: "x".into(),
            tapped: false,
            tracker: Tracker::begin(Pt { x: 0.5, y: 0.9 }),
            cards: Vec::new(),
        };
        transition(
            &mut state,
            UiEvent::ToplevelClosed {
                toplevel: 3,
                next: None,
            },
        );
        assert!(matches!(state, UiState::Home { .. }));
    }

    /// The portal file chooser case: closing it returns to the app that asked.
    #[test]
    fn toplevel_closed_returns_to_previous_app() {
        let mut state = UiState::App {
            toplevel: 7,
            app_id: "org.example.Picker".into(),
        };
        transition(
            &mut state,
            UiEvent::ToplevelClosed {
                toplevel: 7,
                next: Some((2, "org.example.Editor".into())),
            },
        );
        match state {
            UiState::App { toplevel, app_id } => {
                assert_eq!(toplevel, 2);
                assert_eq!(app_id, "org.example.Editor");
            }
            other => panic!("expected App, got {other:?}"),
        }
    }

    #[test]
    fn toplevel_closed_while_closing_still_goes_home() {
        let mut state = UiState::App {
            toplevel: 7,
            app_id: "search".into(),
        };
        transition(
            &mut state,
            UiEvent::ReturnHome {
                origin: ZoomOrigin::icon((200.0, 400.0)),
            },
        );
        assert!(matches!(state, UiState::AppClosing { .. }));
        transition(
            &mut state,
            UiEvent::ToplevelClosed {
                toplevel: 7,
                next: Some((2, "org.example.Editor".into())),
            },
        );
        assert!(matches!(state, UiState::Home { .. }));
    }

    #[test]
    fn toplevel_closed_without_next_goes_home() {
        let mut state = UiState::App {
            toplevel: 7,
            app_id: "org.example.Picker".into(),
        };
        transition(
            &mut state,
            UiEvent::ToplevelClosed {
                toplevel: 7,
                next: None,
            },
        );
        assert!(matches!(state, UiState::Home { .. }));
    }

    #[test]
    fn return_home_starts_closing() {
        let mut state = UiState::App {
            toplevel: 2,
            app_id: "x".into(),
        };
        transition(
            &mut state,
            UiEvent::ReturnHome {
                origin: ZoomOrigin::icon((200.0, 400.0)),
            },
        );
        assert!(matches!(state, UiState::AppClosing { toplevel: 2, .. }));
    }

    #[test]
    fn closing_settles_to_home() {
        let mut state = UiState::App {
            toplevel: 2,
            app_id: "x".into(),
        };
        transition(
            &mut state,
            UiEvent::ReturnHome {
                origin: ZoomOrigin::icon((200.0, 400.0)),
            },
        );
        for _ in 0..500 {
            transition(&mut state, UiEvent::Tick { dt: 1.0 / 90.0 });
            if matches!(state, UiState::Home { .. }) {
                break;
            }
        }
        assert!(matches!(state, UiState::Home { .. }));
    }

    #[test]
    fn settling_to_switcher_emits_effect() {
        let mut state = UiState::Settling {
            toplevel: 1,
            app_id: "a".into(),
            target: NavTarget::Switcher,
            progress: Spring::new(1.0),
            origin: ZoomOrigin::icon((0.5, 0.5)),
            cards: vec![1, 2, 3],
        };
        let eff = transition(&mut state, UiEvent::Tick { dt: 1.0 / 60.0 });
        assert!(matches!(eff, Effect::EnterSwitcher));
        assert!(matches!(state, UiState::Home { .. }));
    }

    #[test]
    fn super_tab_from_an_app_settles_into_the_deck() {
        let mut state = UiState::App {
            toplevel: 1,
            app_id: "a".into(),
        };
        transition(
            &mut state,
            UiEvent::OpenSwitcherFromApp {
                cards: vec![1, 2],
                origin: ZoomOrigin::card((900.0, 1350.0), 0.62),
            },
        );
        let UiState::Settling { target, cards, .. } = &state else {
            panic!("expected a settle, got {state:?}");
        };
        assert!(matches!(target, NavTarget::Switcher));
        assert_eq!(cards, &vec![1, 2], "the fan is carried through the settle");

        for _ in 0..500 {
            if matches!(
                transition(&mut state, UiEvent::Tick { dt: 1.0 / 90.0 }),
                Effect::EnterSwitcher
            ) {
                return;
            }
        }
        panic!("settle never reached the switcher");
    }

    #[test]
    fn super_tab_reaches_the_deck_within_a_few_frames() {
        let mut state = UiState::App {
            toplevel: 1,
            app_id: "a".into(),
        };
        transition(
            &mut state,
            UiEvent::OpenSwitcherFromApp {
                cards: vec![1, 2],
                origin: ZoomOrigin::card((900.0, 1350.0), 0.62),
            },
        );
        let mut frames = 0;
        loop {
            assert!(frames < 20, "deck took {frames} frames at 90Hz to appear");
            frames += 1;
            if matches!(
                transition(&mut state, UiEvent::Tick { dt: 1.0 / 90.0 }),
                Effect::EnterSwitcher
            ) {
                break;
            }
        }
    }

    #[test]
    fn super_tab_from_an_app_needs_cards() {
        let mut state = UiState::App {
            toplevel: 1,
            app_id: "a".into(),
        };
        transition(
            &mut state,
            UiEvent::OpenSwitcherFromApp {
                cards: Vec::new(),
                origin: ZoomOrigin::icon((0.5, 0.5)),
            },
        );
        assert!(matches!(state, UiState::App { .. }));
    }

    #[test]
    fn home_from_the_switcher_sinks_the_deck_instead_of_cutting() {
        let mut state = deck(vec![1, 2], Spring::new(1.0));
        transition(
            &mut state,
            UiEvent::ReturnHome {
                origin: ZoomOrigin::icon((100.0, 200.0)),
            },
        );
        assert!(
            matches!(state, UiState::Switcher { .. }),
            "the deck plays its exit first"
        );
        assert!(state.needs_animation());

        for _ in 0..500 {
            transition(&mut state, UiEvent::Tick { dt: 1.0 / 90.0 });
            if matches!(state, UiState::Home { .. }) {
                return;
            }
        }
        panic!("the deck never landed on Home");
    }

    #[test]
    fn home_bar_swipe_up_with_one_app_still_opens_the_switcher() {
        let mut state = UiState::home(0, 1);
        transition(
            &mut state,
            UiEvent::OpenSwitcherFromHome {
                decks: vec![(vec![7], 0)],
                row: 0,
            },
        );
        assert!(matches!(state, UiState::Switcher { .. }));
    }

    #[test]
    fn opening_an_empty_switcher_is_a_noop() {
        let mut state = UiState::home(0, 1);
        transition(
            &mut state,
            UiEvent::OpenSwitcherFromHome {
                decks: vec![(vec![], 0)],
                row: 0,
            },
        );
        assert!(matches!(state, UiState::Home { .. }));
    }

    #[test]
    fn home_bounce_rings_and_settles_back_to_rest() {
        let mut state = UiState::home(0, 1);
        assert!(!state.needs_animation());
        transition(&mut state, UiEvent::HomeBounce);
        assert!(state.needs_animation());

        let mut peak = 0.0_f32;
        for _ in 0..1000 {
            transition(&mut state, UiEvent::Tick { dt: 1.0 / 90.0 });
            let UiState::Home { bounce, .. } = &state else {
                panic!("bounce must not leave Home");
            };
            peak = peak.max(bounce.value);
            if !state.needs_animation() {
                break;
            }
        }
        assert!(!state.needs_animation(), "bounce never settled");
        assert!((0.01..0.08).contains(&peak), "peak lift was {peak}");
        let UiState::Home { bounce, .. } = &state else {
            unreachable!()
        };
        assert!(bounce.value.abs() < 0.001, "returned to rest");
    }

    #[test]
    fn home_bar_swipe_right_slides_in_from_the_side() {
        let mut state = UiState::home(0, 1);
        transition(
            &mut state,
            UiEvent::AppMapped {
                toplevel: 3,
                app_id: "x".into(),
                origin: ZoomOrigin::icon((100.0, 200.0)),
                open_mode: OpenMode::SlideFromLeft,
            },
        );
        assert!(matches!(
            state,
            UiState::AppOpening {
                toplevel: 3,
                open_mode: OpenMode::SlideFromLeft,
                ..
            }
        ));
        for _ in 0..500 {
            transition(&mut state, UiEvent::Tick { dt: 1.0 / 90.0 });
            if matches!(state, UiState::App { .. }) {
                break;
            }
        }
        assert!(matches!(state, UiState::App { toplevel: 3, .. }));
    }

    #[test]
    fn tap_card_opens_that_toplevel() {
        let mut state = deck(vec![1, 2, 3], Spring::new(1.0));
        // Events carry the toplevel id, not a positional index, so z-order and MRU
        // order can't desync.
        let _eff = transition(
            &mut state,
            UiEvent::SwitcherTapCard {
                toplevel: 3,
                app_id: "org.foo.Bar".into(),
                origin: ZoomOrigin::card((600.0, 1350.0), 0.62),
            },
        );
        assert!(matches!(
            &state,
            UiState::AppOpening { toplevel: 3, app_id, .. } if app_id == "org.foo.Bar"
        ));
    }

    #[test]
    fn tap_unknown_toplevel_is_noop() {
        let mut state = deck(vec![1, 2, 3], Spring::new(1.0));
        transition(
            &mut state,
            UiEvent::SwitcherTapCard {
                toplevel: 99,
                app_id: "nope".into(),
                origin: ZoomOrigin::card((600.0, 1350.0), 0.62),
            },
        );
        assert!(matches!(state, UiState::Switcher { .. }));
    }

    #[test]
    fn dismiss_slides_the_deck_out_left_then_lands_home() {
        let mut state = deck(vec![1, 2], Spring::new(1.0));
        transition(&mut state, UiEvent::SwitcherDismiss);
        let UiState::Switcher {
            enter, exit_left, ..
        } = &state
        else {
            panic!("still on the deck while it slides out");
        };
        assert!(*exit_left && enter.target == 0.0);

        for _ in 0..600 {
            transition(&mut state, UiEvent::Tick { dt: 1.0 / 60.0 });
        }
        assert!(matches!(state, UiState::Home { .. }));
    }

    #[test]
    fn released_quick_switch_lands_on_commit() {
        let mut offset = Spring::new(0.0);
        offset.retarget(-1.0);
        let mut state = UiState::QuickSwitch {
            current: 1,
            current_app: "a".into(),
            prev: None,
            next: Some((2, "b".into())),
            offset,
            commit: Some((2, "b".into())),
            releasing: true,
            start_x: 0.0,
            origin: sc_input::Pt { x: 0.5, y: 1.0 },
        };
        assert!(state.needs_animation());
        for _ in 0..600 {
            transition(&mut state, UiEvent::Tick { dt: 1.0 / 60.0 });
        }
        assert!(matches!(state, UiState::App { toplevel: 2, .. }));
    }

    #[test]
    fn keyboard_focus_leads_the_opening_app_in() {
        let opening = UiState::AppOpening {
            toplevel: 3,
            app_id: "foot".into(),
            progress: Spring::zoom(0.0, 1.0),
            origin: ZoomOrigin::icon((0.5, 0.5)),
            open_mode: OpenMode::Zoom,
        };
        assert_eq!(keyboard_focus(&opening), Some(3));
        assert_eq!(desired_focus(&opening), None);
        let app = UiState::App {
            toplevel: 3,
            app_id: "foot".into(),
        };
        assert_eq!(keyboard_focus(&app), Some(3));
    }

    #[test]
    fn opening_hands_over_a_pixel_from_fullscreen() {
        let mut state = UiState::AppOpening {
            toplevel: 1,
            app_id: "foot".into(),
            progress: Spring::zoom(0.0, 1.0),
            origin: ZoomOrigin::icon((0.5, 0.5)),
            open_mode: OpenMode::Zoom,
        };
        let mut frames = 0;
        while matches!(state, UiState::AppOpening { .. }) {
            transition(&mut state, UiEvent::Tick { dt: 1.0 / 120.0 });
            frames += 1;
            assert!(frames < 200);
        }
        // The spring alone takes 87 frames at 120 Hz.
        assert!((55..70).contains(&frames), "frames={frames}");
    }

    /// One workspace (plus the empty one), front card first.
    fn deck(cards: Vec<ToplevelId>, enter: Spring) -> UiState {
        UiState::switcher(vec![(cards, 0), (vec![], 0)], 0, enter)
    }

    fn two_rows() -> UiState {
        UiState::switcher(
            vec![(vec![2, 1], 1), (vec![3], 0), (vec![], 0)],
            0,
            Spring::new(1.0),
        )
    }

    fn settle(state: &mut UiState) -> Effect {
        for _ in 0..900 {
            let eff = transition(state, UiEvent::Tick { dt: 1.0 / 90.0 });
            if eff != Effect::None || !state.needs_animation() {
                return eff;
            }
        }
        panic!("never settled: {state:?}");
    }

    #[test]
    fn entering_the_deck_keeps_the_focused_window_in_front() {
        let mut state = UiState::App {
            toplevel: 1,
            app_id: "a".into(),
        };
        let decks = vec![(vec![2, 1, 0], 1), (vec![], 0)];
        transition(&mut state, UiEvent::EnterSwitcher { decks, row: 0 });
        let UiState::Switcher { rows, enter, .. } = &state else {
            panic!("not in switcher");
        };
        assert_eq!(rows[0].cards, vec![2, 1, 0]);
        assert_eq!((rows[0].scroll.value, rows[0].scroll.target), (1.0, 1.0));
        assert_eq!(enter.value, 1.0, "the settle already placed it");
        assert_eq!(state.foreground_toplevel(), Some(1));
        assert!(!state.needs_animation());
    }

    #[test]
    fn home_bar_swipe_up_opens_the_switcher_rising_from_below() {
        let mut state = UiState::home(0, 1);
        let decks = vec![(vec![4, 2], 1), (vec![], 0)];
        transition(&mut state, UiEvent::OpenSwitcherFromHome { decks, row: 0 });
        let UiState::Switcher { enter, .. } = &state else {
            panic!("expected switcher, got {state:?}");
        };
        assert_eq!(enter.value, 0.0, "deck starts below the bottom edge");
        assert_eq!(state.foreground_toplevel(), Some(2));
        settle(&mut state);
        let UiState::Switcher { enter, .. } = &state else {
            panic!("left the switcher");
        };
        assert!((enter.value - 1.0).abs() < 0.01, "enter={}", enter.value);
    }

    #[test]
    fn the_switcher_opens_on_an_empty_workspace_when_others_have_windows() {
        let mut state = UiState::home(0, 1);
        let decks = vec![(vec![4], 0), (vec![], 0)];
        transition(&mut state, UiEvent::OpenSwitcherFromHome { decks, row: 1 });
        assert!(matches!(state, UiState::Switcher { row: 1, .. }));
        assert_eq!(state.foreground_toplevel(), None);
    }

    #[test]
    fn switcher_step_springs_the_focus_and_wraps() {
        let mut state = deck(vec![1, 2, 3], Spring::new(1.0));
        let target = |state: &UiState| match state {
            UiState::Switcher { rows, .. } => rows[0].scroll.target,
            _ => panic!("left the switcher"),
        };
        transition(&mut state, UiEvent::SwitcherStep { delta: 1 });
        assert_eq!(target(&state), 1.0);
        assert!(
            state.needs_animation(),
            "it springs there rather than jumping"
        );
        transition(&mut state, UiEvent::SwitcherStep { delta: 1 });
        assert_eq!(target(&state), 2.0);
        transition(&mut state, UiEvent::SwitcherStep { delta: 1 });
        assert_eq!(target(&state), 0.0);
        transition(&mut state, UiEvent::SwitcherStep { delta: -1 });
        assert_eq!(target(&state), 2.0);
    }

    #[test]
    fn paging_brings_another_workspace_in_front() {
        let mut state = two_rows();
        assert_eq!(state.foreground_toplevel(), Some(1));
        transition(&mut state, UiEvent::SwitcherGoRow { row: 1 });
        assert_eq!(state.foreground_toplevel(), Some(3));
        assert!(state.needs_animation());
        settle(&mut state);
        let UiState::Switcher { row_pos, .. } = &state else {
            panic!("left the switcher");
        };
        assert!((row_pos.value - 1.0).abs() < 0.01);
        transition(&mut state, UiEvent::SwitcherGoRow { row: 9 });
        assert!(matches!(state, UiState::Switcher { row: 2, .. }), "clamped");
    }

    #[test]
    fn overview_zooms_out_and_back() {
        let mut state = two_rows();
        transition(&mut state, UiEvent::SwitcherZoom { overview: true });
        settle(&mut state);
        let UiState::Switcher { zoom, .. } = &state else {
            panic!("left the switcher");
        };
        assert!((zoom.value - 1.0).abs() < 0.01);
        transition(&mut state, UiEvent::SwitcherZoom { overview: false });
        assert!(state.needs_animation());
    }

    #[test]
    fn close_button_flies_the_card_off_then_closes_it() {
        let mut state = two_rows();
        assert_eq!(
            transition(&mut state, UiEvent::SwitcherCloseCard { toplevel: 1 }),
            Effect::None,
            "nothing closes until the card has left"
        );
        assert_eq!(settle(&mut state), Effect::CloseToplevel { toplevel: 1 });
        assert!(matches!(state, UiState::Switcher { close: None, .. }));
        transition(&mut state, UiEvent::SwitcherCloseCard { toplevel: 77 });
        assert!(matches!(state, UiState::Switcher { close: None, .. }));
    }

    #[test]
    fn sync_keeps_the_view_when_a_workspace_above_goes_away() {
        let mut state = two_rows();
        transition(&mut state, UiEvent::SwitcherGoRow { row: 1 });
        settle(&mut state);
        // Row 0's windows closed: row 1 is now row 0.
        let decks = vec![(vec![3], 0), (vec![], 0)];
        transition(&mut state, UiEvent::SwitcherSync { decks, row: 0 });
        let UiState::Switcher {
            rows, row, row_pos, ..
        } = &state
        else {
            panic!("left the switcher");
        };
        assert_eq!((rows.len(), *row), (2, 0));
        assert!(row_pos.value.abs() < 0.01, "no page animation");
        assert_eq!(state.foreground_toplevel(), Some(3));
    }

    #[test]
    fn sync_scrolls_to_the_new_focus_and_pages_after_a_moved_card() {
        let mut state = two_rows();
        // 1 was carried from row 0 onto row 1.
        let decks = vec![(vec![2], 0), (vec![1, 3], 0), (vec![], 0)];
        transition(&mut state, UiEvent::SwitcherSync { decks, row: 1 });
        let UiState::Switcher { rows, row_pos, .. } = &state else {
            panic!("left the switcher");
        };
        assert_eq!(rows[0].scroll.target, 0.0);
        assert_eq!(rows[0].scroll.value, 1.0, "the row slides over");
        assert_eq!(
            (row_pos.value, row_pos.target),
            (0.0, 1.0),
            "the view follows"
        );
    }

    #[test]
    fn sync_with_nothing_left_goes_home() {
        let mut state = two_rows();
        let decks = vec![(vec![], 0)];
        transition(&mut state, UiEvent::SwitcherSync { decks, row: 0 });
        assert!(matches!(state, UiState::Home { .. }));
    }

    #[test]
    fn sync_drops_a_carry_whose_window_is_gone() {
        let mut state = two_rows();
        if let UiState::Switcher { carry, .. } = &mut state {
            *carry = Some(Carry::held(1));
        }
        let decks = vec![(vec![2], 0), (vec![3], 0), (vec![], 0)];
        transition(&mut state, UiEvent::SwitcherSync { decks, row: 0 });
        assert!(matches!(state, UiState::Switcher { carry: None, .. }));
    }

    #[test]
    fn a_released_carry_springs_back_and_ends() {
        let mut state = two_rows();
        let mut c = Carry::held(1);
        c.pin(40.0, -300.0);
        if let UiState::Switcher { carry, .. } = &mut state {
            *carry = Some(c);
        }
        assert!(!state.needs_animation(), "a held card moves on input only");
        c.release();
        if let UiState::Switcher { carry, .. } = &mut state {
            *carry = Some(c);
        }
        assert!(state.needs_animation());
        settle(&mut state);
        assert!(matches!(state, UiState::Switcher { carry: None, .. }));
    }

    #[test]
    fn switcher_foreground_is_the_current_rows_focused_card() {
        let state = two_rows();
        assert_eq!(state.foreground_toplevel(), Some(1));
    }
}
