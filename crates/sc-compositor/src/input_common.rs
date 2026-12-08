//! Backend-agnostic pointer/touch handling. Measures the finger, asks
//! [`sc_input::home`] / [`sc_input::nav`] for a verdict, and applies it.
//! Keys go through `keybinds`.

use crate::arrange::BgPress;
use crate::icon_menu;
use crate::input_dispatch::{self, DownAction};
use crate::library::LibraryTarget;
use crate::scene::{Corners, WindowTransform};
use crate::switcher;
use crate::ui_state::{transition, ToplevelId, UiEvent, UiState, ZoomOrigin};
use crate::{DragItem, IconPress, State};
use sc_input::{home, Pt, Tracker};
use tracing::debug;

/// Cleared once movement exceeds the tap slop.
#[derive(Clone, Debug)]
pub struct PendingLaunch {
    pub app_id: String,
    pub origin: ZoomOrigin,
    pub start_x: f32,
    pub start_y: f32,
}

/// A shell drag (page swipe, card close). Unlike the grab, these are only
/// touched on input, so they time themselves and decay lazily; otherwise
/// drag-hold-release reads as a flick. Normalized, y positive downward.
#[derive(Clone, Copy, Debug)]
pub struct FingerDrag {
    tracker: Tracker,
    last_t: std::time::Instant,
}

impl FingerDrag {
    pub fn begin(p: Pt) -> Self {
        Self {
            tracker: Tracker::begin(p),
            last_t: std::time::Instant::now(),
        }
    }

    pub fn update(&mut self, p: Pt) {
        let now = std::time::Instant::now();
        let dt = now.duration_since(self.last_t).as_secs_f32();
        self.tracker.update(p, dt);
        self.last_t = now;
    }

    pub fn start(&self) -> Pt {
        self.tracker.start
    }

    /// Decayed over the time since the last motion event.
    pub fn velocity(&self) -> Pt {
        let mut t = self.tracker;
        t.decay(self.last_t.elapsed().as_secs_f32().min(1.0));
        t.velocity
    }
}

fn norm(state: &State, x: f32, y: f32) -> Pt {
    let (w, h) = state.output_size_f();
    Pt { x: x / w, y: y / h }
}

impl State {
    /// Seconds since the previous motion event; consumes the timestamp. Must be
    /// measured: dividing by an assumed 1/90s turns a slow drag on a slow output
    /// into a flick. Floored at 1ms.
    pub(crate) fn motion_dt(&mut self) -> f32 {
        let now = std::time::Instant::now();
        let dt = self
            .last_motion
            .map_or(1.0 / 90.0, |t| now.duration_since(t).as_secs_f32());
        self.last_motion = Some(now);
        dt.max(0.001)
    }
}

/// Ordered chain. `-> Stage` steps can claim the movement; `-> ()` steps
/// always run if reached. A Home press arms both pull-down and page drag, and
/// the pull-down falls through until the drag turns downward.
pub fn on_motion(state: &mut State, x: f32, y: f32) {
    state.last_pointer_pos = Some((x, y));
    if !state.pointer_down {
        return;
    }

    // Region-select owns the gesture. Real input is claimed in `touch`
    // before it gets here; this serves the debug socket's gesture verbs.
    if state.region_select.is_some() {
        state.region_update(x, y);
        return;
    }
    if motion_icon_menu(state, x, y) == Stage::Done {
        return;
    }
    if state.folder_motion(x, y) {
        return;
    }
    if motion_arrange_drag(state, x, y) == Stage::Done {
        return;
    }
    if crate::switcher_input::motion(state, x, y) {
        return;
    }
    motion_cancel_icon_press(state, x, y);
    if motion_pull_down_search(state, x, y) == Stage::Done {
        return;
    }
    motion_page_drag(state, x, y);
    motion_live_gesture(state, x, y);
}

/// Only claims once a row is pressed: the drift after the opening long press
/// must not pick a row. Sliding off a row disarms it.
fn motion_icon_menu(state: &mut State, x: f32, y: f32) -> Stage {
    let Some(menu) = &state.icon_menu else {
        return Stage::Fallthrough;
    };
    if menu.pressed.is_none() {
        return Stage::Done;
    }
    let (w, h) = state.output_size_f();
    let hit = sc_layout::menu::hit_test(&menu.layout(w, h), x, y);
    if let Some(m) = &mut state.icon_menu {
        if m.pressed != hit {
            m.pressed = hit;
            state.needs_render = true;
        }
    }
    Stage::Done
}

fn motion_arrange_drag(state: &mut State, x: f32, y: f32) -> Stage {
    if state
        .arrange
        .as_ref()
        .and_then(|a| a.drag.as_ref())
        .is_none()
    {
        return Stage::Fallthrough;
    }
    let (w, h) = state.output_size_f();
    let page = state.current_home_page();
    let layout = sc_layout::compute(w, h, page, &state.model);
    let hover = (!layout.dock_zone.contains(x, y))
        .then(|| (page, sc_layout::nearest_grid_index(w, h, x, y)));
    if let Some(drag) = state.arrange.as_mut().and_then(|a| a.drag.as_mut()) {
        drag.cur = (x, y);
        drag.hover = hover;
    }
    Stage::Done
}

/// Never consumes: the swipe it became still needs later stages.
fn motion_cancel_icon_press(state: &mut State, x: f32, y: f32) {
    if let Some(p) = &state.bg_press {
        if home::exceeds_icon_hold_slop(x - p.start.0, y - p.start.1) {
            state.bg_press = None;
        }
    }
    if let Some(p) = &state.icon_press {
        // Looser than the launch slop: a held finger drifts more than a tap.
        if home::exceeds_icon_hold_slop(x - p.start.0, y - p.start.1) {
            state.icon_press = None;
        }
    }
    if let Some((_, start)) = state.pending_folder {
        if home::exceeds_icon_tap_slop(x - start.0, y - start.1) {
            state.pending_folder = None;
        }
    }
    let Some(p) = &state.pending_launch else {
        return;
    };
    if home::exceeds_icon_tap_slop(x - p.start_x, y - p.start_y) {
        state.pending_launch = None;
    }
}

/// A sideways drag falls through to paging.
fn motion_pull_down_search(state: &mut State, x: f32, y: f32) -> Stage {
    if !matches!(state.ui, UiState::Home { .. }) {
        return Stage::Fallthrough;
    }
    let Some((sx, sy)) = state.search_arm else {
        return Stage::Fallthrough;
    };
    let (_, h) = state.output_size_f();
    if home::is_pull_down_search(x - sx, y - sy, h) {
        state.open_search(false);
        return Stage::Done;
    }
    Stage::Fallthrough
}

fn motion_page_drag(state: &mut State, x: f32, y: f32) {
    let (w, h) = state.output_size_f();
    let Some(drag) = &mut state.page_drag else {
        return;
    };
    drag.update(Pt { x: x / w, y: y / h });
    let dx = x - drag.start().x * w;
    if let UiState::Home {
        page,
        page_spring,
        page_count,
        ..
    } = &mut state.ui
    {
        // Leaves `target == value`, so the spring reads settled: whoever abandons
        // the drag must retarget it (`State::cancel_page_drag`).
        let value = home::page_drag_value(dx, w, *page, *page_count);
        page_spring.value = value;
        page_spring.target = value;
        page_spring.velocity = 0.0;
    }
}

fn motion_live_gesture(state: &mut State, x: f32, y: f32) {
    let dt = state.motion_dt();
    if let Some(ev) = input_dispatch::on_move(&state.ui, x, y, dt, state.output_size()) {
        if matches!(
            transition(&mut state.ui, ev),
            crate::ui_state::Effect::Haptic
        ) {
            if let Some(h) = &state.haptics {
                h.tap();
            }
        }
    }

    // A grab turning horizontal while still low becomes a quick-switch slide.
    if let UiState::Grabbing { tracker, .. } = &state.ui {
        if sc_input::live_state(tracker) == sc_input::NavState::QuickSwitching {
            let (w, _) = state.output_size_f();
            let start_x = x - tracker.dx() * w;
            let origin = tracker.start;
            enter_quick_switch(state, start_x, origin);
        }
    }
    // Pulling up past the reveal point turns a quick-switch back into the grab.
    if let UiState::QuickSwitch { origin, .. } = &state.ui {
        let (_, h) = state.output_size_f();
        let up = (origin.y - y / h).max(0.0);
        if up > sc_input::thresholds::SWITCHER_REVEAL_PROGRESS {
            revert_quick_switch(state, x, y);
        } else {
            update_quick_switch(state, x);
        }
    }
}

/// Commit past the threshold (moving the row focus), else spring back. `Tick` finishes it.
fn settle_quick_switch(state: &mut State) {
    let f = match &state.ui {
        UiState::QuickSwitch { offset, .. } => offset.value,
        _ => return,
    };
    let (commit, target, dir) = match &state.ui {
        UiState::QuickSwitch { prev, next, .. } => {
            match home::classify_quick_switch_release(f, prev.is_some(), next.is_some()) {
                home::QuickSwitchRelease::Commit { dir, target } => {
                    let app = if dir > 0 { prev.clone() } else { next.clone() };
                    (app, target, dir)
                }
                home::QuickSwitchRelease::Reject => (None, 0.0, 0),
            }
        }
        _ => return,
    };

    if dir != 0 {
        // A rightward swipe (`dir > 0`) brings in the window on the left.
        state.workspaces.step(-dir);
        state.show_minimap();
    }
    if let UiState::QuickSwitch {
        offset,
        commit: c,
        releasing,
        ..
    } = &mut state.ui
    {
        *c = commit;
        *releasing = true;
        *offset = offset.zoomed();
        offset.retarget(target);
    }
}

/// Snap to the neighbour on distance or speed. `vx` (widths/s, positive
/// right) also seeds the page spring; the drag pins velocity to 0, so the
/// flip would otherwise start from standstill.
fn commit_page_swipe(state: &mut State, dx: f32, vx: f32) {
    let w = state.output_size().0 as f32;
    if let UiState::Home {
        page,
        page_spring,
        page_count,
        ..
    } = &mut state.ui
    {
        let target_page = home::page_after_swipe(dx, vx, w, *page, *page_count);
        *page = target_page;
        // Clamped so an estimate spike can't overshoot a page.
        page_spring.velocity = (-vx).clamp(-4.0, 4.0);
        page_spring.retarget(target_page as f32);
    }
}

fn app_id_of(state: &State, tid: ToplevelId) -> Option<(ToplevelId, String)> {
    state
        .toplevels
        .get(tid)
        .and_then(|slot| slot.as_ref())
        .map(|tl| (tid, tl.app_id.clone()))
}

/// `start_x` is where `offset` is zero; `origin` is the normalized grab
/// start. No-op if already switching.
fn enter_quick_switch(state: &mut State, start_x: f32, origin: Pt) {
    let (current, current_app) = match &state.ui {
        UiState::Grabbing {
            toplevel, app_id, ..
        }
        | UiState::App { toplevel, app_id } => (*toplevel, app_id.clone()),
        _ => return,
    };
    // Rightward (`prev`) reveals the window on the left, leftward the one on
    // the right.
    let prev = state.workspaces.peek(-1).and_then(|t| app_id_of(state, t));
    let next = state.workspaces.peek(1).and_then(|t| app_id_of(state, t));
    state.ui = UiState::QuickSwitch {
        current,
        current_app,
        prev,
        next,
        offset: sc_anim::Spring::new(0.0),
        commit: None,
        releasing: false,
        start_x,
        origin,
    };
}

/// Rebuilds a `Tracker` from `origin` so `up_progress` stays continuous.
fn revert_quick_switch(state: &mut State, x: f32, y: f32) {
    let (current, app_id, origin) = match &state.ui {
        UiState::QuickSwitch {
            current,
            current_app,
            origin,
            ..
        } => (*current, current_app.clone(), *origin),
        _ => return,
    };
    let (w, h) = state.output_size_f();
    // Anchor x at the finger so earlier sideways travel can't classify as a
    // quick-switch; keep start.y for continuity.
    let mut tracker = Tracker::begin(Pt {
        x: x / w,
        y: origin.y,
    });
    tracker.current = Pt { x: x / w, y: y / h };
    let cards = state.workspaces.fan();
    state.ui = UiState::Grabbing {
        toplevel: current,
        app_id,
        tapped: false,
        tracker,
        cards,
    };
}

/// Rubber-bands when there is no app in that direction.
fn update_quick_switch(state: &mut State, x: f32) {
    let (w, _) = state.output_size_f();
    if let UiState::QuickSwitch {
        prev,
        next,
        offset,
        releasing,
        start_x,
        ..
    } = &mut state.ui
    {
        if *releasing {
            return;
        }
        let f = home::quick_switch_offset(x - *start_x, w, prev.is_some(), next.is_some());
        offset.value = f;
        offset.target = f;
        offset.velocity = 0.0;
    }
}

/// Arrange and the switcher are modal and claim every press. Otherwise the
/// press only arms things; motion and release decide.
pub fn on_press(state: &mut State) {
    let Some((x, y)) = state.last_pointer_pos else {
        return;
    };
    // Region-select owns the press (see `on_motion`).
    if state.region_select.is_some() {
        state.pointer_down = true;
        state.region_begin(x, y);
        return;
    }
    // Nothing is drawn there to press but the rail.
    if state.on_bare_home() {
        state.press_rail(x, y);
        return;
    }
    state.pointer_down = true;
    // Time the first motion from the press, not a stale instant.
    state.last_motion = Some(std::time::Instant::now());

    if press_icon_menu(state, x, y) == Stage::Done {
        return;
    }
    if state.folder_press(x, y) {
        return;
    }
    state.library_press(x, y);
    if press_arrange(state, x, y) == Stage::Done {
        return;
    }
    if state.press_columns(x, y) {
        return;
    }
    if crate::switcher_input::press(state, x, y) {
        return;
    }
    press_arm_gesture(state, x, y);
}

/// While open the menu owns every press; outside dismisses without
/// falling through.
fn press_icon_menu(state: &mut State, x: f32, y: f32) -> Stage {
    let Some(menu) = &state.icon_menu else {
        return Stage::Fallthrough;
    };
    let (w, h) = state.output_size_f();
    let layout = menu.layout(w, h);
    match sc_layout::menu::hit_test(&layout, x, y) {
        Some(i) => {
            if let Some(m) = &mut state.icon_menu {
                m.pressed = Some(i);
            }
        }
        None if layout.panel.contains(x, y) => {
            if let Some(m) = &mut state.icon_menu {
                m.pressed = None;
            }
        }
        None => state.icon_menu = None,
    }
    state.needs_render = true;
    Stage::Done
}

fn press_arrange(state: &mut State, x: f32, y: f32) -> Stage {
    if state.arrange.is_none() {
        return Stage::Fallthrough;
    }
    let (w, h) = state.output_size_f();
    let page = state.current_home_page();
    let mut layout = sc_layout::compute(w, h, page, &state.model);
    layout.avoid_cutouts(&state.shell_cutouts());
    match sc_layout::hit_test_arrange(&layout, x, y) {
        sc_layout::Hit::RemoveBadge { app_id } => {
            state.model.delete(&app_id);
            state.after_arrange_edit();
        }
        sc_layout::Hit::AddButton => {
            let anchor = (layout.add_button.x, layout.add_button.center_y());
            state.icon_menu = Some(icon_menu::IconMenu::new(
                String::new(),
                anchor,
                icon_menu::add_items(),
            ));
            state.needs_render = true;
        }
        sc_layout::Hit::DoneButton | sc_layout::Hit::Bar => state.exit_arrange(),
        sc_layout::Hit::Miss => {
            // A swipe pages (in on_release); a still tap exits.
            state.page_drag = Some(FingerDrag::begin(norm(state, x, y)));
        }
        sc_layout::Hit::GridIcon { app_id, .. } => {
            if let Some(a) = &mut state.arrange {
                a.drag = Some(lift(app_id, input_dispatch::IconSource::Grid, (x, y)));
            }
        }
        sc_layout::Hit::DockIcon { app_id, .. } => {
            if let Some(a) = &mut state.arrange {
                a.drag = Some(lift(app_id, input_dispatch::IconSource::Dock, (x, y)));
            }
        }
    }
    Stage::Done
}

fn lift(app_id: String, source: input_dispatch::IconSource, at: (f32, f32)) -> DragItem {
    DragItem {
        app_id,
        source,
        cur: at,
        hover: None,
        edge_since: None,
    }
}

/// Arms whatever the gesture might become; the release decides.
fn press_arm_gesture(state: &mut State, x: f32, y: f32) {
    let (w, h) = state.output_size_f();
    if state.columns_mode() && sc_layout::bar_rect(w, h).contains(x, y) {
        return;
    }
    match input_dispatch::on_press(&state.ui, x, y, &state.model, state.output_size()) {
        DownAction::Event(ev) => {
            transition(&mut state.ui, ev);
            // Seed the live fan.
            if matches!(state.ui, UiState::Grabbing { ref cards, .. } if cards.is_empty()) {
                let deck = state.workspaces.fan();
                if let UiState::Grabbing { cards, .. } = &mut state.ui {
                    *cards = deck;
                }
            }
        }
        DownAction::PressIcon {
            app_id,
            origin,
            start_x,
            start_y,
            source,
        } => {
            // Arm a launch, page drag and pull-down from the same point.
            state.pending_launch = Some(PendingLaunch {
                app_id: app_id.clone(),
                origin,
                start_x,
                start_y,
            });
            state.page_drag = Some(FingerDrag::begin(norm(state, start_x, start_y)));
            state.search_arm = Some((start_x, start_y));
            state.icon_press = Some(IconPress {
                app_id,
                source,
                start: (start_x, start_y),
                at: std::time::Instant::now(),
            });
        }
        DownAction::StartPageDrag { start_x } => {
            state.page_drag = Some(FingerDrag::begin(norm(state, start_x, y)));
            // A dominant downward drag opens search.
            state.search_arm = Some((x, y));
            // Not on the library page: nothing to rearrange there.
            if !state.on_library_page() {
                state.bg_press = Some(BgPress {
                    start: (x, y),
                    at: std::time::Instant::now(),
                });
            }
        }
        DownAction::StartBarDrag { start_x, start_y } => {
            state.bar_drag_start = Some((start_x, start_y));
            // Touching the bar brings a faded pill back.
            state.bar_hint.touched(std::time::Instant::now());
        }
        DownAction::None => {}
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[must_use]
enum Stage {
    /// Skips later stages, including the release's page-count refresh.
    Done,
    Fallthrough,
}

/// Stages run in order. An armed icon tap outranks the page swipe from the
/// same press, and the bar drag must classify before the page swipe takes
/// `page_drag`. `Stage::Done` also skips the trailing `page_count` refresh,
/// which only paths that can land on Home need.
pub fn on_release(state: &mut State) {
    let Some((x, y)) = state.last_pointer_pos else {
        return;
    };
    state.pointer_down = false;
    let still_for = state
        .last_motion
        .take()
        .map_or(0.0, |t| t.elapsed().as_secs_f32());
    state.search_arm = None;

    state.bg_press = None;

    // Region-select owns the release (see `on_motion`).
    if state.region_select.is_some() {
        state.region_commit();
        return;
    }
    if release_icon_menu(state) == Stage::Done {
        return;
    }
    if state.folder_release() {
        return;
    }
    if release_folder_tap(state) == Stage::Done {
        return;
    }
    if release_quick_switch(state) == Stage::Done {
        return;
    }
    if release_arrange(state, x) == Stage::Done {
        return;
    }
    if release_icon_tap(state) == Stage::Done {
        return;
    }
    release_bar_drag(state, x, y);
    release_page_swipe(state, x);
    if crate::switcher_input::release(state, x, y) {
        return;
    }
    release_grab(state, still_for);

    state.refresh_home_pages();
}

/// With no row armed the menu stays open: the opening long press ends in a
/// release over the icon.
fn release_icon_menu(state: &mut State) -> Stage {
    let Some(menu) = &state.icon_menu else {
        return Stage::Fallthrough;
    };
    let Some(action) = menu
        .pressed
        .and_then(|i| menu.items.get(i))
        .map(|i| i.action)
    else {
        return Stage::Done;
    };
    let Some(menu) = state.icon_menu.take() else {
        return Stage::Fallthrough;
    };
    state.run_menu_action(&menu, action);
    state.needs_render = true;
    Stage::Done
}

fn release_quick_switch(state: &mut State) -> Stage {
    if !matches!(state.ui, UiState::QuickSwitch { .. }) {
        return Stage::Fallthrough;
    }
    state.bar_drag_start = None;
    settle_quick_switch(state);
    Stage::Done
}

/// Stays in arrange; only Done or an empty-area tap exits.
fn release_arrange(state: &mut State, x: f32) -> Stage {
    if state.arrange.is_none() {
        return Stage::Fallthrough;
    }
    // The release of the engaging long press is not an exit tap.
    if let Some(a) = state.arrange.as_mut() {
        if a.just_engaged {
            a.just_engaged = false;
            state.page_drag = None;
            return Stage::Done;
        }
    }
    if let Some(drag) = state.arrange.as_mut().and_then(|a| a.drag.take()) {
        resolve_arrange_drop(state, drag);
        return Stage::Done;
    }
    // No drag: the press hit a button or badge, which acted already.
    if let Some(drag) = state.page_drag.take() {
        let w = state.output_size().0 as f32;
        let dx = x - drag.start().x * w;
        if home::is_arrange_page_swipe(dx, w) {
            commit_page_swipe(state, dx, drag.velocity().x);
        } else {
            state.exit_arrange(); // still tap
        }
    }
    Stage::Done
}

fn resolve_arrange_drop(state: &mut State, drag: DragItem) {
    let (w, h) = state.output_size_f();
    let page = state.current_home_page();
    let layout = sc_layout::compute(w, h, page, &state.model);
    // The library page is where unplaced apps live, so dropping there removes
    // it. The dock, drawn over it, still wins.
    if page == state.library_page() && !layout.dock_zone.contains(drag.cur.0, drag.cur.1) {
        debug!(
            target: "springchick::debug",
            "arrange drop app_id={} action=RemoveToLibrary", drag.app_id
        );
        if drag.source != input_dispatch::IconSource::Library {
            state.model.delete(&drag.app_id);
            state.after_arrange_edit();
        } else {
            state.reflow_grid();
            state.reflow_dock();
        }
        return;
    }
    let action = input_dispatch::resolve_drop(drag.cur, &layout, page, (w, h));
    // The VM test asserts this.
    debug!(
        target: "springchick::debug",
        "arrange drop app_id={} action={:?}", drag.app_id, action
    );
    let edited = match action {
        input_dispatch::DropAction::Pin { cell } => state.model.pin(&drag.app_id, cell),
        input_dispatch::DropAction::Reorder { page, index } => {
            // `page`, not `drag.hover.page`: edge-dwell flips don't refresh the hover.
            // `hover.index` is against the hole-removed order.
            let ix = drag.hover.map_or(index, |h| h.1);
            state.model.move_to(&drag.app_id, page, ix);
            true
        }
    };
    if edited {
        state.after_arrange_edit();
    } else {
        // Re-seed the dock so a snapped-back dock icon returns.
        state.reflow_grid();
        state.reflow_dock();
    }
}

/// Armed by `State::library_press`; the slop check drops it so a swipe
/// starting on a tile pages instead.
fn release_folder_tap(state: &mut State) -> Stage {
    let Some((target, _)) = state.pending_folder.take() else {
        return Stage::Fallthrough;
    };
    state.cancel_page_drag();
    let index = match target {
        LibraryTarget::Folder(index) => index,
        LibraryTarget::Search => {
            state.open_search(true);
            return Stage::Done;
        }
    };
    // The VM test greps this; Home stays Home, so no state-change line fires.
    debug!(
        target: "springchick::debug",
        "folder opened index={index} name={} members={}",
        state.folders.get(index).map_or("?", |f| f.name),
        state.folders.get(index).map_or(0, |f| f.apps.len()),
    );
    state.open_folder(index);
    state.needs_render = true;
    Stage::Done
}

/// The pending launch survived the tap slop, so this was a tap: launch.
fn release_icon_tap(state: &mut State) -> Stage {
    if let Some(p) = state.pending_launch.take() {
        // Settle the page drag armed by the same press, or the grid stays parked
        // off-page behind the opening app.
        state.cancel_page_drag();
        state.icon_press = None;
        state.launch_or_raise(&p.app_id, p.origin);
        return Stage::Done;
    }
    state.icon_press = None;
    Stage::Fallthrough
}

/// Release-classified: up opens the switcher, right slides onto the top
/// card. Bounces Home when there is no app.
fn release_bar_drag(state: &mut State, x: f32, y: f32) {
    let Some((start_x, start_y)) = state.bar_drag_start.take() else {
        return;
    };
    let dx = x - start_x;
    let dy = start_y - y; // positive = up
    let (w, h) = state.output_size_f();

    let verdict = home::classify_bar_release(dx, dy, w, h);
    if matches!(verdict, home::BarRelease::None) {
        return;
    }
    let (decks, row) = state.workspaces.decks();
    let any = decks.iter().any(|(cards, _)| !cards.is_empty());
    debug!(target: "springchick::debug", "bar release {:?} decks={:?}", verdict, decks);

    match (verdict, state.workspaces.focused()) {
        (home::BarRelease::OpenSwitcher, _) if any => {
            transition(&mut state.ui, UiEvent::OpenSwitcherFromHome { decks, row });
        }
        (_, None) => {
            transition(&mut state.ui, UiEvent::HomeBounce);
        }
        (home::BarRelease::OpenSwitcher, Some(_)) => unreachable!("matched above"),
        (home::BarRelease::SlideToTop, Some(tid)) => {
            state.slide_toplevel_from_home(tid);
        }
        (home::BarRelease::None, _) => unreachable!("returned above"),
    }
}

fn release_page_swipe(state: &mut State, x: f32) {
    if let Some(drag) = state.page_drag.take() {
        let w = state.output_size().0 as f32;
        commit_page_swipe(state, x - drag.start().x * w, drag.velocity().x);
    }
}

/// `still_for`: seconds since the last motion, so a drag-and-hold doesn't
/// release as a flick.
fn release_grab(state: &mut State, still_for: f32) {
    if let UiState::Grabbing { tracker, .. } = &mut state.ui {
        tracker.decay(still_for);
    }
    let UiState::Grabbing {
        tracker,
        toplevel,
        app_id,
        ..
    } = &state.ui
    else {
        return;
    };
    let (target, cur_tid, cur_app) = (
        sc_input::classify_release(tracker),
        *toplevel,
        app_id.clone(),
    );
    // Only center and scale matter; the settle redoes the radius.
    let (w, h) = state.output_size_f();
    let pose = WindowTransform::from_tracker(
        tracker,
        w,
        h,
        Corners {
            card: 0.0,
            screen: 0.0,
            mirror: false,
        },
    );
    let release = ZoomOrigin::card((pose.center_x, pose.center_y), pose.scale);
    debug!(target: "springchick::debug", "on_release grab target={:?}", target);

    match target {
        sc_input::NavTarget::QuickSwitch(dir) => {
            // A rightward swipe brings in the window on the left; snap back with
            // no neighbour.
            let adj = state
                .workspaces
                .step(-dir)
                .filter(|tid| matches!(state.toplevels.get(*tid), Some(Some(_))));
            let (toplevel, app_id) = match adj {
                Some(tid) => (tid, state.toplevels[tid].as_ref().unwrap().app_id.clone()),
                None => (cur_tid, cur_app),
            };
            transition(&mut state.ui, UiEvent::RaiseApp { toplevel, app_id });
            state.show_minimap();
        }
        _ => {
            let home_origin = state.home_origin();
            let size = state.output_size_f();
            let mirror = state.deck_mirror;
            transition(&mut state.ui, UiEvent::GrabRelease);
            // Toward the switcher, settle into the front slot so the shrink flows into
            // the fan.
            if let UiState::Settling { origin, target, .. } = &mut state.ui {
                *origin = match target {
                    sc_input::NavTarget::Switcher => {
                        let (cx, cy, s) = switcher::front_slot(size, mirror);
                        ZoomOrigin::card((cx, cy), s)
                    }
                    sc_input::NavTarget::BackToApp => release,
                    _ => home_origin,
                };
            }
        }
    }
}
