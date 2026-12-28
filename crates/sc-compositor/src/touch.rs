//! Touch and pointer routing: client surfaces first, then the gesture funnel.
//! Client events aren't flushed here; the backend calls [`frame`] and
//! [`cancel`].

use crate::input_common;
use crate::pip::{DragInput, PipHit};
use crate::touch_viz;
use crate::ui_state::desired_focus;
use crate::State;
use sc_input::fingers::{Lift, Tapped};
use smithay::backend::input::{Axis, AxisRelativeDirection, AxisSource};
use smithay::backend::input::{InputTime, TouchSlot};
use smithay::desktop::utils::under_from_surface_tree;
use smithay::desktop::WindowSurfaceType;
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent,
    MotionEvent as PointerMotionEvent, RelativeMotionEvent,
};
use smithay::input::touch::{DownEvent, MotionEvent, UpEvent};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, SERIAL_COUNTER};
use smithay::wayland::pointer_constraints::{with_pointer_constraint, PointerConstraint};

/// The client surface at output px `(x, y)`; `None` goes to the gesture funnel.
fn surface_under(state: &State, x: f32, y: f32) -> Option<Target> {
    root_under(state, x, y).map(|t| descend(t, x, y))
}

/// `wl_touch`/`wl_pointer` enter must name the subsurface hit; Firefox's
/// doorhangers are subsurfaces and take no input otherwise. Respects input
/// regions.
fn descend(t: Target, x: f32, y: f32) -> Target {
    let local = to_local(t.scale, x, y) - t.focus();
    match under_from_surface_tree(&t.surface, local, (0, 0), WindowSurfaceType::ALL) {
        Some((surface, loc)) if surface != t.surface => Target {
            surface,
            origin: (
                t.origin.0 + loc.x as f64 * t.scale,
                t.origin.1 + loc.y as f64 * t.scale,
            ),
            scale: t.scale,
            bar: t.bar,
            app: t.app,
        },
        _ => t,
    }
}

fn root_under(state: &State, x: f32, y: f32) -> Option<Target> {
    // Locked: only the lock surface, or nowhere. Never the shell.
    if state.session_lock.is_locked() {
        return state
            .session_lock
            .wl_surface()
            .map(|s| Target::at(s.clone(), (0.0, 0.0), state.dpi));
    }
    // Popups first, topmost wins.
    if let Some(hit) = popup_under(state, x, y) {
        return Some(hit);
    }
    // Top/Overlay layers (OSK). Arrange hides the status bar for its own buttons.
    let under_arrange_buttons = state.arrange.is_some() && y < state.layers.usable(state.dpi).y;
    if !under_arrange_buttons {
        if let Some((surface, (ox, oy))) = state.layers.hit_test(x, y, state.dpi) {
            return Some(Target::at(surface, (ox as f64, oy as f64), state.dpi));
        }
    }
    // A picture-in-picture panel, over everything but those. Its border and
    // its tab are the shell's.
    match state.pip_at(x, y, false) {
        Some(PipHit::Body { tid, origin, scale }) => {
            return state
                .pip_surface(tid)
                .map(|surface| Target::at(surface, origin, scale));
        }
        Some(_) => return None,
        None => {}
    }
    // The rail's dots are the shell's, over a bar docked there.
    if !under_arrange_buttons && !state.foreground_is_fullscreen() && !state.on_rail(x, y) {
        if let Some((surface, (ox, oy))) = state.layers.hit_test_bottom(x, y, state.dpi) {
            return Some(Target::at(surface, (ox as f64, oy as f64), state.dpi));
        }
    }
    // The focused app, drawn at the usable-area origin, not (0, 0). The bar
    // band is the app's too: a touch there is handed over to the shell only
    // once it moves (`down`/`motion`), so the pill never eats a tap.
    if let crate::ui_state::UiState::App { toplevel, .. } = &state.ui {
        let (w, h) = state.output_size_f();
        let bar = !state.columns_mode() && sc_layout::bar_rect(w, h).contains(x, y);
        // A floating dialog is modal: outside it, nothing.
        if let Some((rect, origin, scale)) = state.floating_dialog(*toplevel) {
            return rect.contains(x, y).then(|| {
                let tl = state.toplevels[*toplevel].as_ref().unwrap();
                let mut t = Target::at(
                    tl.surface.wl_surface().clone(),
                    (origin.0 as f64, origin.1 as f64),
                    scale,
                );
                t.bar = bar;
                t.app = true;
                t
            });
        }
        // Beside the focused column the shell takes the press: another
        // column to focus, or the rail.
        if !bar && state.beside_focused_column(x, y) {
            let column = state.dragging.then(|| state.column_under(x, y));
            return column.flatten().and_then(|(tid, origin)| {
                let surface = state.toplevels[tid].as_ref()?.surface.wl_surface();
                Some(Target::at(surface.clone(), origin, state.dpi))
            });
        }
        if let Some(Some(tl)) = state.toplevels.get(*toplevel) {
            let (ox, oy) = state.app_origin();
            let mut t = Target::at(
                tl.surface.wl_surface().clone(),
                (ox as f64, oy as f64),
                state.dpi,
            );
            t.bar = bar;
            t.app = true;
            return Some(t);
        }
    }
    None
}

/// Positive `i32` range, so it never aliases [`touch_viz::POINTER_ID`].
fn slot_id(slot: TouchSlot) -> u64 {
    i32::from(slot) as u64
}

struct Target {
    surface: WlSurface,
    origin: (f64, f64),
    scale: f64,
    /// The app under the home-bar band: the shell may still claim the contact.
    bar: bool,
    /// The foreground app's own window.
    app: bool,
}

impl Target {
    fn at(surface: WlSurface, origin: (f64, f64), scale: f64) -> Self {
        Target {
            surface,
            origin,
            scale,
            bar: false,
            app: false,
        }
    }

    /// What smithay subtracts to get surface-local coordinates.
    fn focus(&self) -> Point<f64, smithay::utils::Logical> {
        Point::from((self.origin.0 / self.scale, self.origin.1 / self.scale))
    }
}

fn to_local(scale: f64, x: f32, y: f32) -> Point<f64, smithay::utils::Logical> {
    Point::from((x as f64 / scale, y as f64 / scale))
}

/// The one place input is rotated into view space.
fn to_view(state: &State, x: f32, y: f32) -> (f32, f32) {
    state.view_rotation().map_input(x, y, state.panel_size)
}

fn rect_contains(origin: (i32, i32), size: (i32, i32), x: f32, y: f32) -> bool {
    let (ox, oy) = (origin.0 as f32, origin.1 as f32);
    x >= ox && y >= oy && x < ox + size.0 as f32 && y < oy + size.1 as f32
}

fn popup_under(state: &State, x: f32, y: f32) -> Option<Target> {
    let popups = state.active_popups();
    let i = popups
        .iter()
        .rposition(|(_, origin, size)| rect_contains(*origin, *size, x, y))?;
    let (kind, origin, _) = &popups[i];
    Some(Target {
        surface: kind.wl_surface().clone(),
        origin: (origin.0 as f64, origin.1 as f64),
        scale: state.dpi,
        bar: false,
        app: false,
    })
}

/// What of a pip panel is at the point, unless something drawn over it is.
fn pip_hit(state: &State, x: f32, y: f32, touch: bool) -> Option<PipHit> {
    if state.pips.is_empty() || state.session_lock.is_locked() {
        return None;
    }
    if popup_under(state, x, y).is_some() || state.layers.hit_test(x, y, state.dpi).is_some() {
        return None;
    }
    state.pip_at(x, y, touch)
}

/// True for a press the shell keeps: a panel's border, its tab, or the panel
/// with Super held. Any other is its client's, which asks for moves itself.
fn pip_press(state: &mut State, x: f32, y: f32, input: DragInput) -> bool {
    if state.pip_drag.is_some() {
        return false;
    }
    let touch = matches!(input, DragInput::Touch(_));
    match pip_hit(state, x, y, touch) {
        None => false,
        Some(PipHit::Edge(tid, edges)) => {
            state.begin_pip_resize(tid, input, (x, y), edges);
            true
        }
        Some(PipHit::Tab(tid)) => {
            state.begin_pip_move(tid, input, (x, y));
            true
        }
        Some(PipHit::Body { tid, .. }) => {
            state.raise_pip(tid);
            state.pip_pressed = state
                .pip_surface(tid)
                .and_then(|s| smithay::reexports::wayland_server::Resource::client(&s))
                .map(|c| (c.id(), std::time::Instant::now()));
            if state.keyboard.modifier_state().logo {
                state.begin_pip_move(tid, input, (x, y));
                return true;
            }
            if let DragInput::Touch(slot) = input {
                state.pip_touch = Some((slot, tid, (x, y)));
            }
            false
        }
    }
}

/// Takes a press back from the client that has it, for the move or resize
/// it asked the shell to do: the touch is cancelled (seat-wide), the pointer
/// leaves.
pub(crate) fn take_from_client(state: &mut State, input: DragInput) {
    match input {
        DragInput::Touch(_) => {
            let touch = state.touch.clone();
            touch.cancel(state);
            state.touch_targets.clear();
            state.bar_candidate = None;
            state.pip_touch = None;
        }
        DragInput::Pointer => {
            let time = InputTime::now();
            let ptr = state.seat.get_pointer().unwrap();
            // The click grab holds the focus on the client until released.
            ptr.unset_grab(state, SERIAL_COUNTER.next_serial(), time);
            let (x, y) = cursor_pos(state);
            send_motion(state, None, x, y, time);
            state.pointer_grab = false;
        }
    }
}

enum PopupPress {
    /// No popup hit and none grabbing: the tap falls through. A non-grab popup
    /// stays open; the client dismisses it itself.
    None,
    /// Missed a grabbing chain: dismissed, and the tap is swallowed.
    Consumed,
    /// Grabbing submenus above the hit were dismissed first.
    Route(Target),
}

/// Hit-testing considers every popup; dismissal only grabbing ones. Non-grab
/// popups (wvkbd's hack popup, Firefox menus, tooltips) never swallow an
/// outside tap.
fn popup_press(state: &mut State, x: f32, y: f32) -> PopupPress {
    // Nothing is shown while locked; `surface_under` routes to the lock.
    if state.session_lock.is_locked() {
        return PopupPress::None;
    }
    let popups = state.active_popups();
    if popups.is_empty() {
        return PopupPress::None;
    }
    let grabs: Vec<bool> = popups
        .iter()
        .map(|(kind, _, _)| state.popup_has_grab(kind.wl_surface()))
        .collect();
    let hit = popups
        .iter()
        .rposition(|(_, origin, size)| rect_contains(*origin, *size, x, y));
    let dismiss: Vec<usize> = crate::popups::popups_to_dismiss(popups.len(), hit)
        .into_iter()
        .filter(|&i| grabs[i])
        .collect();
    for &i in &dismiss {
        if let smithay::desktop::PopupKind::Xdg(popup) = &popups[i].0 {
            popup.send_popup_done();
        }
    }
    if !dismiss.is_empty() {
        state.needs_render = true;
    }
    match hit {
        Some(i) => {
            let (kind, origin, _) = &popups[i];
            let t = Target {
                surface: kind.wl_surface().clone(),
                origin: (origin.0 as f64, origin.1 as f64),
                scale: state.dpi,
                bar: false,
                app: false,
            };
            PopupPress::Route(descend(t, x, y))
        }
        None if dismiss.is_empty() => PopupPress::None,
        None => PopupPress::Consumed,
    }
}

/// Only left-click drives shell gestures; right/middle on Home would launch
/// the icon under the cursor.
pub(crate) const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

/// Screen centre before any pointer event; (0, 0) would aim at a corner.
fn cursor_pos(state: &State) -> (f32, f32) {
    let (w, h) = state.output_size_f();
    state.last_pointer_pos.unwrap_or((w * 0.5, h * 0.5))
}

/// `None` leaves the current surface. A hold in progress ends cancelled on
/// the surface it began on before focus moves away.
fn aim(state: &mut State, target: Option<Target>, x: f32, y: f32, time: InputTime) {
    let ptr = state.seat.get_pointer().unwrap();
    let surface = target.as_ref().map(|t| &t.surface);
    if state.pointer_holding && ptr.current_focus().as_ref() != surface {
        state.pointer_holding = false;
        hold_end(state, true, time);
    }
    let (focus, location) = match &target {
        Some(t) => (
            Some((t.surface.clone(), t.focus())),
            to_local(t.scale, x, y),
        ),
        None => (None, Point::from((x as f64, y as f64))),
    };
    state.pointer_sent = target
        .as_ref()
        .map(|t| (t.surface.clone(), location - t.focus()));
    ptr.motion(
        state,
        focus,
        &PointerMotionEvent {
            location,
            serial: SERIAL_COUNTER.next_serial(),
            time,
        },
    );
    lock_pointer(state);
}

/// A confinement is never activated: a window fills the screen or its column.
pub(crate) fn lock_pointer(state: &mut State) {
    let ptr = state.seat.get_pointer().unwrap();
    let Some(surface) = ptr.current_focus() else {
        return;
    };
    let locked = with_pointer_constraint(&surface, &ptr, |constraint| match constraint {
        Some(c) if matches!(*c, PointerConstraint::Locked(_)) && !c.is_active() => {
            c.activate();
            true
        }
        _ => false,
    });
    if locked {
        tracing::info!("pointer locked");
        state.needs_render = true;
    }
}

pub(crate) fn pointer_locked(state: &State) -> bool {
    let ptr = state.seat.get_pointer().unwrap();
    let Some(focus) = ptr.current_focus() else {
        return false;
    };
    if !with_pointer_constraint(&focus, &ptr, |c| c.is_some_and(|c| c.is_active())) {
        return false;
    }
    let (x, y) = cursor_pos(state);
    surface_under(state, x, y).is_some_and(|t| t.surface == focus)
}

fn send_motion(state: &mut State, target: Option<Target>, x: f32, y: f32, time: InputTime) {
    aim(state, target, x, y, time);
    state.seat.get_pointer().unwrap().frame(state);
}

/// Chromium derives fling speed from frame timestamps, so a same-time motion
/// frame before each scroll step makes it fly; send one only when the
/// surface-local point changed, which includes the window moving.
fn refocus(state: &mut State, target: Target, x: f32, y: f32, time: InputTime) {
    let local = to_local(target.scale, x, y) - target.focus();
    let ptr = state.seat.get_pointer().unwrap();
    if ptr.current_focus().as_ref() == Some(&target.surface)
        && state.pointer_sent == Some((target.surface.clone(), local))
    {
        return;
    }
    send_motion(state, Some(target), x, y, time);
}

/// Aims the pointer at the client under the cursor; false if none gets it.
fn focus_under_cursor(state: &mut State, time: InputTime) -> bool {
    if state.region_select.is_some() || state.pointer_down {
        return false;
    }
    let (x, y) = cursor_pos(state);
    let Some(target) = surface_under(state, x, y) else {
        return false;
    };
    state.cursor_visible = true;
    refocus(state, target, x, y, time);
    true
}

pub fn pointer_motion(state: &mut State, x: f32, y: f32, time: InputTime) {
    if pointer_locked(state) {
        return;
    }
    let (x, y) = to_view(state, x, y);
    pointer_motion_view(state, x, y, time);
}

/// Tells whatever is under the pointer that it is there, as if it had moved.
pub(crate) fn pointer_again(state: &mut State) {
    let (x, y) = cursor_pos(state);
    pointer_motion_view(state, x, y, InputTime::now());
}

fn pointer_motion_view(state: &mut State, x: f32, y: f32, time: InputTime) {
    state.last_pointer_pos = Some((x, y));
    if !state.cursor_visible {
        state.cursor_visible = true;
    }
    state.needs_render = true;
    // Only mark while a button is held, so bare hover leaves no trace.
    if state.show_touches && (state.pointer_grab || state.pointer_down) {
        state
            .touch_viz
            .contact(touch_viz::POINTER_ID, x, y, std::time::Instant::now());
    }
    if state
        .pip_drag
        .as_ref()
        .is_some_and(|d| d.input == DragInput::Pointer)
    {
        state.pip_drag_motion(x, y);
        return;
    }
    if state.drawer_slide(x, y, DragInput::Pointer) {
        return;
    }
    if state.pointer_grab {
        if let Some(target) = surface_under(state, x, y) {
            send_motion(state, Some(target), x, y, time);
            return;
        }
    }
    // Region-select owns the pointer: no hover or gesture reaches anything
    // else while it's up. A no-op until a press begins the drag.
    if state.region_select.is_some() {
        state.region_update(x, y);
        return;
    }
    // Hover enters/leaves client surfaces, except while a shell gesture owns
    // the press.
    if !state.pointer_down {
        let target = surface_under(state, x, y);
        send_motion(state, target, x, y, time);
    }
    if state.session_lock.is_locked() {
        return;
    }
    input_common::on_motion(state, x, y);
}

pub fn pointer_button(state: &mut State, pressed: bool, button: u32, time: InputTime) {
    let (x, y) = cursor_pos(state);
    state.cursor_visible = true;
    if state.show_touches {
        if pressed {
            state
                .touch_viz
                .contact(touch_viz::POINTER_ID, x, y, std::time::Instant::now());
        } else {
            state
                .touch_viz
                .release(touch_viz::POINTER_ID, std::time::Instant::now());
        }
        state.needs_render = true;
    }
    if pressed {
        if state.region_select.is_some() {
            if button == BTN_LEFT {
                state.region_begin(x, y);
            }
            return;
        }
        // Only the left button drags a slider.
        let grip = (button == BTN_LEFT).then_some(DragInput::Pointer);
        if state.drawer_press(x, y, grip) || state.omnibar_press(x, y, None) {
            return;
        }
        if button == BTN_LEFT && pip_press(state, x, y, DragInput::Pointer) {
            return;
        }
        let target = match popup_press(state, x, y) {
            PopupPress::Consumed => return,
            PopupPress::Route(target) => Some(target),
            PopupPress::None => surface_under(state, x, y).filter(|t| !t.bar),
        };
        if let Some(target) = target {
            aim(state, Some(target), x, y, time);
            let ptr = state.seat.get_pointer().unwrap();
            ptr.button(
                state,
                &ButtonEvent {
                    button,
                    state: smithay::backend::input::ButtonState::Pressed,
                    serial: SERIAL_COUNTER.next_serial(),
                    time,
                },
            );
            ptr.frame(state);
            state.pointer_grab = true;
            return;
        }
        // Locked with no lock surface: drop it, never funnel it.
        if state.session_lock.is_locked() {
            return;
        }
        if button != BTN_LEFT {
            return;
        }
        input_common::on_press(state);
    } else {
        if button == BTN_LEFT && state.drawer_release(DragInput::Pointer) {
            return;
        }
        if let Some(drag) = state.pip_drag.as_ref() {
            if drag.input == DragInput::Pointer && button == drag.button {
                // The client that handed the press over never sees it end,
                // but the seat has to.
                if drag.from_client {
                    let ptr = state.seat.get_pointer().unwrap();
                    ptr.button(
                        state,
                        &ButtonEvent {
                            button,
                            state: smithay::backend::input::ButtonState::Released,
                            serial: SERIAL_COUNTER.next_serial(),
                            time,
                        },
                    );
                    ptr.frame(state);
                }
                state.pip_drag_end();
                return;
            }
        }
        if state.pointer_grab {
            let ptr = state.seat.get_pointer().unwrap();
            ptr.button(
                state,
                &ButtonEvent {
                    button,
                    state: smithay::backend::input::ButtonState::Released,
                    serial: SERIAL_COUNTER.next_serial(),
                    time,
                },
            );
            ptr.frame(state);
            state.pointer_grab = false;
            return;
        }
        if state.region_select.is_some() {
            if button == BTN_LEFT {
                state.region_commit();
            }
            return;
        }
        if state.session_lock.is_locked() {
            return;
        }
        if button != BTN_LEFT {
            return;
        }
        input_common::on_release(state);
    }
}

/// Accumulates relative motion (e.g. a Bluetooth mouse ring) into the cursor.
pub fn pointer_motion_relative(
    state: &mut State,
    delta: Point<f64, Logical>,
    delta_unaccel: Point<f64, Logical>,
    time: InputTime,
) {
    let ptr = state.seat.get_pointer().unwrap();
    // smithay returns to this focus when a button's grab ends; `None` would
    // leave the surface, and with it the lock, on every release.
    let focus = state
        .pointer_sent
        .clone()
        .map(|(surface, local)| (surface, ptr.current_location() - local));
    ptr.relative_motion(
        state,
        focus,
        &RelativeMotionEvent {
            delta,
            delta_unaccel,
            time,
        },
    );
    if pointer_locked(state) {
        ptr.frame(state);
        return;
    }
    let (w, h) = state.output_size_f();
    let (mut x, mut y) = cursor_pos(state);
    // Hit-testing is half-open, so clamp to `w - 1`, not `w`.
    x = (x + delta.x as f32).clamp(0.0, (w - 1.0).max(0.0));
    y = (y + delta.y as f32).clamp(0.0, (h - 1.0).max(0.0));
    pointer_motion_view(state, x, y, time);
}

#[derive(Clone, Copy, Debug)]
pub struct AxisMotion {
    /// Logical px, for finger and continuous sources. Zero means scrolling
    /// stopped and is sent as `axis_stop`.
    pub amount: Option<f64>,
    /// 1/120ths of a click, forwarded unscaled as `axis_value120`.
    pub v120: Option<f64>,
    pub direction: AxisRelativeDirection,
}

/// Both axes in one frame. `amount` is `Some(0.0)` on an untouched axis, so
/// picking "the non-`None` one" is wrong.
pub fn pointer_axis_event<B, E>(state: &mut State, event: &E, time: InputTime)
where
    B: smithay::backend::input::InputBackend,
    E: smithay::backend::input::PointerAxisEvent<B>,
{
    let source = event.source();
    let read = |axis: Axis| {
        let amount = event.amount(axis);
        let v120 = event.amount_v120(axis);
        if amount.is_none() && v120.is_none() {
            return None;
        }
        Some(AxisMotion {
            amount,
            v120,
            direction: event.relative_direction(axis),
        })
    };
    pointer_axis(
        state,
        source,
        read(Axis::Horizontal),
        read(Axis::Vertical),
        time,
    );
}

/// Dropped when no client is under the cursor; the shell has no scroll
/// gestures.
pub fn pointer_axis(
    state: &mut State,
    source: AxisSource,
    horizontal: Option<AxisMotion>,
    vertical: Option<AxisMotion>,
    time: InputTime,
) {
    if horizontal.is_none() && vertical.is_none() {
        return;
    }
    if !focus_under_cursor(state, time) {
        return;
    }

    let mut frame = AxisFrame::new(time).source(source);
    for (axis, motion) in [(Axis::Horizontal, horizontal), (Axis::Vertical, vertical)] {
        let Some(m) = motion else { continue };
        frame = frame.relative_direction(axis, m.direction);
        match m.amount {
            // Kinetic scrolling waits for `axis_stop`; a zero value won't end it.
            Some(v) if v == 0.0 && matches!(source, AxisSource::Finger) => {
                frame = frame.stop(axis);
            }
            Some(v) => frame = frame.value(axis, v),
            None => {}
        }
        if let Some(v120) = m.v120 {
            frame = frame.v120(axis, v120 as i32);
        }
    }
    let ptr = state.seat.get_pointer().unwrap();
    ptr.axis(state, frame);
    ptr.frame(state);
}

pub fn pointer_hold_begin(state: &mut State, fingers: u32, time: InputTime) {
    if !focus_under_cursor(state, time) {
        return;
    }
    let ptr = state.seat.get_pointer().unwrap();
    ptr.gesture_hold_begin(
        state,
        &GestureHoldBeginEvent {
            serial: SERIAL_COUNTER.next_serial(),
            time,
            fingers,
        },
    );
    state.pointer_holding = true;
}

pub fn pointer_hold_end(state: &mut State, cancelled: bool, time: InputTime) {
    if std::mem::take(&mut state.pointer_holding) {
        hold_end(state, cancelled, time);
    }
}

fn hold_end(state: &mut State, cancelled: bool, time: InputTime) {
    let ptr = state.seat.get_pointer().unwrap();
    ptr.gesture_hold_end(
        state,
        &GestureHoldEndEvent {
            serial: SERIAL_COUNTER.next_serial(),
            time,
            cancelled,
        },
    );
}

/// Per slot: a slot on a client surface goes there; on empty space only the
/// first slot (`gesture_slot`) drives the single-touch funnel.
pub fn down(state: &mut State, x: f32, y: f32, slot: TouchSlot, time: InputTime) {
    let (x, y) = to_view(state, x, y);
    state.last_touch_pos = Some((x, y));
    if state.cursor_visible {
        state.cursor_visible = false;
        state.needs_render = true;
    }
    if state.show_touches {
        state
            .touch_viz
            .contact(slot_id(slot), x, y, std::time::Instant::now());
        state.needs_render = true;
    }
    if state.fingers.is_empty() {
        state.front_before_fingers = desired_focus(&state.ui);
    }
    let over = !state.fingers.swiping() && land(state, x, y, slot, time);
    state.fingers.down(slot_id(slot), (x, y), over);
    let on_app = over && state.touch_targets.contains_key(&slot);
    state
        .two_finger_tap
        .down(slot_id(slot), (x, y), time.millis(), on_app);
    let fingers = state.swipe.fingers;
    if state.fingers.gathered(fingers) && state.gathers(fingers) {
        cancel_clients(state, time);
        state.cancel_gestures();
        // A finger that landed on another column took the focus there.
        let front = state.front_before_fingers;
        if let Some(tid) = front.filter(|t| desired_focus(&state.ui) != Some(*t)) {
            state.raise_toplevel_centered(tid, true);
        }
        state.fingers.begin();
        state.swipe_begin(fingers, time.millis());
    }
}

/// `wl_touch.cancel` to the clients that have a finger.
fn cancel_clients(state: &mut State, time: InputTime) {
    let held: Vec<(TouchSlot, f64)> = state.touch_targets.iter().map(|(s, k)| (*s, *k)).collect();
    if held.is_empty() {
        return;
    }
    let touch = state.touch.clone();
    for (slot, scale) in held {
        let Some((x, y)) = state.fingers.at(slot_id(slot)) else {
            continue;
        };
        let event = MotionEvent {
            slot,
            location: to_local(scale, x, y),
            time,
        };
        // smithay cancels only the slots with an event in the open frame.
        touch.motion(state, None, &event);
    }
    touch.cancel(state);
    state.touch_frame_due = false;
}

/// The pointer's right button, pressed and let go on the client at `x`, `y`.
fn right_click(state: &mut State, x: f32, y: f32, time: InputTime) {
    let target = match popup_press(state, x, y) {
        PopupPress::Consumed => return,
        PopupPress::Route(target) => Some(target),
        PopupPress::None => surface_under(state, x, y).filter(|t| !t.bar),
    };
    let Some(target) = target else {
        return;
    };
    state.last_pointer_pos = Some((x, y));
    aim(state, Some(target), x, y, time);
    let ptr = state.seat.get_pointer().unwrap();
    for pressed in [
        smithay::backend::input::ButtonState::Pressed,
        smithay::backend::input::ButtonState::Released,
    ] {
        ptr.button(
            state,
            &ButtonEvent {
                button: BTN_RIGHT,
                state: pressed,
                serial: SERIAL_COUNTER.next_serial(),
                time,
            },
        );
        ptr.frame(state);
    }
}

/// True where a swipe of several fingers may start: on the foreground app, or on nothing.
fn land(state: &mut State, x: f32, y: f32, slot: TouchSlot, time: InputTime) -> bool {
    // Region-select claims every contact; the first one drags the rectangle.
    if state.region_select.is_some() {
        if state.gesture_slot.is_none() {
            state.gesture_slot = Some(slot);
            state.region_begin(x, y);
        }
        return false;
    }
    if state.drawer_press(x, y, Some(DragInput::Touch(slot))) {
        return false;
    }
    let open = state.omnibar.open;
    if state.omnibar_press(x, y, Some(slot)) {
        // The one that opens on an empty workspace closes under the first finger.
        return open && !state.omnibar.open;
    }
    if pip_press(state, x, y, DragInput::Touch(slot)) {
        return false;
    }
    let target = match popup_press(state, x, y) {
        PopupPress::Consumed => return false,
        PopupPress::Route(target) => Some(target),
        PopupPress::None => surface_under(state, x, y),
    };
    if let Some(target) = target {
        // Presence marks the slot client-routed.
        state.touch_targets.insert(slot, target.scale);
        if target.bar && state.gesture_slot.is_none() {
            state.bar_candidate = Some((slot, x, y, std::time::Instant::now()));
        }
        state.layers.note_tap(&target.surface);
        let touch = state.touch.clone();
        let event = DownEvent {
            slot,
            location: to_local(target.scale, x, y),
            serial: SERIAL_COUNTER.next_serial(),
            time,
        };
        let focus = target.focus();
        touch.down(state, Some((target.surface, focus)), &event);
        state.touch_frame_due = true;
        return target.app;
    }
    // Locked: no gestures, or a swipe could open Home behind the lock.
    if state.gesture_slot.is_none() && !state.session_lock.is_locked() {
        state.gesture_slot = Some(slot);
        input_common::on_motion(state, x, y);
        input_common::on_press(state);
    } else if state.gesture_slot.is_some() && state.pinch.is_none() {
        // A second finger in the switcher pinches between deck and overview.
        crate::switcher_input::pinch_begin(state, slot, x, y);
    }
    !state.session_lock.is_locked()
}

pub fn motion(state: &mut State, x: f32, y: f32, slot: TouchSlot, time: InputTime) {
    let (x, y) = to_view(state, x, y);
    state.last_touch_pos = Some((x, y));
    if state.show_touches {
        state
            .touch_viz
            .contact(slot_id(slot), x, y, std::time::Instant::now());
        state.needs_render = true;
    }
    state.two_finger_tap.motion(slot_id(slot), (x, y));
    if state.fingers.motion(slot_id(slot), (x, y), time.millis()) {
        return;
    }
    if state.region_select.is_some() {
        if state.gesture_slot == Some(slot) {
            state.region_update(x, y);
        }
        return;
    }
    if state
        .pip_drag
        .as_ref()
        .is_some_and(|d| d.input == DragInput::Touch(slot))
    {
        state.pip_drag_motion(x, y);
        return;
    }
    if state.drawer_slide(x, y, DragInput::Touch(slot)) || state.omnibar_finger_moved(x, y, slot) {
        return;
    }
    if let Some((_, _, at)) = state.pip_touch.as_mut().filter(|(s, ..)| *s == slot) {
        *at = (x, y);
    }
    if let Some((cslot, sx, sy, at)) = state.bar_candidate {
        if cslot == slot && sc_input::home::exceeds_icon_tap_slop(x - sx, y - sy) {
            claim_bar_drag(state, slot, (sx, sy, at), x, y);
            return;
        }
    }
    if let Some(&scale) = state.touch_targets.get(&slot) {
        let touch = state.touch.clone();
        let location = to_local(scale, x, y);
        let event = MotionEvent {
            slot,
            location,
            time,
        };
        touch.motion(state, None, &event);
        state.touch_frame_due = true;
        return;
    }
    if crate::switcher_input::pinch_motion(state, slot, x, y) {
        return;
    }
    if state.gesture_slot == Some(slot) {
        input_common::on_motion(state, x, y);
    }
}

/// A bar-band contact that moved: the client's touch is cancelled (seat-wide,
/// so every client slot goes) and the shell grabs from the original point.
fn claim_bar_drag(
    state: &mut State,
    slot: TouchSlot,
    (sx, sy, at): (f32, f32, std::time::Instant),
    x: f32,
    y: f32,
) {
    state.bar_candidate = None;
    let touch = state.touch.clone();
    touch.cancel(state);
    state.touch_targets.clear();
    state.gesture_slot = Some(slot);
    input_common::on_motion(state, sx, sy);
    input_common::on_press(state);
    // Time the slop distance from the real down, or it reads as a flick.
    state.last_motion = Some(at);
    input_common::on_motion(state, x, y);
}

/// libinput `TOUCH_FRAME`. Batching on the real frame keeps multi-finger
/// updates atomic for toolkit pinch/scroll recognition. Safe with nothing
/// pending.
pub fn frame(state: &mut State) {
    swipe_moved(state);
    // Shell-consumed gestures forward nothing; smithay warns on an empty frame.
    if std::mem::take(&mut state.touch_frame_due) {
        let touch = state.touch.clone();
        touch.frame(state);
    }
}

/// Once a frame: its fingers share one time, and a swipe reads its speed between moves.
fn swipe_moved(state: &mut State) {
    if let Some((by, time)) = state.fingers.take_moved() {
        let spread = state.fingers.spread();
        state.swipe_spread(spread);
        state.swipe_move(by, time);
    }
}

/// libinput `TOUCH_CANCEL`. Without this `gesture_slot` stays claimed and
/// the next swipe is dropped, and client slots keep phantom contacts.
/// `wl_touch.cancel` is seat-wide, so every slot is cancelled.
pub fn cancel(state: &mut State) {
    if state.show_touches {
        let now = std::time::Instant::now();
        let slots: Vec<TouchSlot> = state
            .touch_targets
            .keys()
            .copied()
            .chain(state.gesture_slot)
            .collect();
        for slot in slots {
            state.touch_viz.release(slot_id(slot), now);
        }
    }
    let touch = state.touch.clone();
    touch.cancel(state);
    state.fingers.cancel();
    state.two_finger_tap.cancel();
    // A panel let go mid-drag settles from where it is.
    if state
        .pip_drag
        .as_ref()
        .is_some_and(|d| d.input != DragInput::Pointer)
    {
        state.pip_drag_end();
    }
    state.drawer_touch_cancelled();
    state.omnibar_finger_cancelled();
    state.cancel_gestures();
    state.needs_render = true;
}

pub fn up(state: &mut State, slot: TouchSlot, time: InputTime) {
    if state.show_touches {
        state
            .touch_viz
            .release(slot_id(slot), std::time::Instant::now());
        state.needs_render = true;
    }
    swipe_moved(state);
    match state.two_finger_tap.up(slot_id(slot), time.millis()) {
        Tapped::No => {}
        // The app sees neither finger's tap as one of its own.
        Tapped::Lifting => {
            cancel_clients(state, time);
            state.touch_targets.clear();
        }
        Tapped::At((x, y)) => right_click(state, x, y, time),
    }
    match state.fingers.up(slot_id(slot)) {
        Lift::Free => {}
        Lift::Swiping => {
            state.swipe_end(false, time.millis());
            return;
        }
        Lift::Spent => return,
    }
    if state.bar_candidate.is_some_and(|(s, ..)| s == slot) {
        state.bar_candidate = None;
    }
    if state.drawer_release(DragInput::Touch(slot)) || state.omnibar_finger_up(slot) {
        return;
    }
    if state.pip_touch.is_some_and(|(s, ..)| s == slot) {
        state.pip_touch = None;
    }
    if state
        .pip_drag
        .as_ref()
        .is_some_and(|d| d.input == DragInput::Touch(slot))
    {
        state.pip_drag_end();
        return;
    }
    // Only a drag the mode itself began commits; a finger held from before it
    // was armed is just dropped.
    if let Some(sel) = state.region_select {
        if state.gesture_slot == Some(slot) {
            state.gesture_slot = None;
            if matches!(sel, crate::region_select::RegionSelect::Dragging { .. }) {
                state.region_commit();
            }
            return;
        }
    }
    if state.touch_targets.remove(&slot).is_some() {
        let touch = state.touch.clone();
        let event = UpEvent {
            slot,
            serial: SERIAL_COUNTER.next_serial(),
            time,
        };
        touch.up(state, &event);
        state.touch_frame_due = true;
        return;
    }
    // The pinch has settled the zoom; the finger left down does nothing more.
    crate::switcher_input::pinch_end(state, slot);
    if state.gesture_slot == Some(slot) {
        state.gesture_slot = None;
        input_common::on_release(state);
    }
}
