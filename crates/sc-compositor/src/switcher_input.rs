//! Touch and pointer handling inside the switcher: scroll a workspace's
//! cards, page workspaces, tap, and pick a card up to carry it to another
//! workspace. Geometry is [`crate::switcher`]'s, decisions [`sc_input::home`]'s.

use crate::input_common::FingerDrag;
use crate::switcher::{self, CardHit, CardRect, DeckView};
use crate::ui_state::{transition, Carry, ToplevelId, UiEvent, UiState, ZoomOrigin};
use crate::State;
use sc_input::{home, DragAxis, Pt};
use tracing::debug;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Card(ToplevelId),
    /// The front card's close button.
    Close(ToplevelId),
    Dots,
    /// A phone's foot under the recents: the toolbar and the handle.
    Foot,
    /// A session listed in the empty workspace's outline, to attach.
    Attach,
    Empty,
}

/// One press in the switcher, until its release.
#[derive(Clone, Copy, Debug)]
pub struct SwitcherDrag {
    start: (f32, f32),
    finger: FingerDrag,
    target: Target,
    /// `None` while it may still be a tap or a hold.
    axis: Option<DragAxis>,
    /// The workspace a sideways drag scrolls, and its scroll at the press.
    row: usize,
    start_scroll: f32,
    start_row_pos: f32,
    pressed_at: std::time::Instant,
    carrying: bool,
}

impl SwitcherDrag {
    /// A still finger on a card: the hold timer needs frames.
    pub fn awaiting_hold(&self) -> bool {
        matches!(self.target, Target::Card(_)) && self.axis.is_none() && !self.carrying
    }
}

fn in_overview(ui: &UiState) -> bool {
    matches!(ui, UiState::Switcher { zoom, .. } if zoom.target > 0.5)
}

impl State {
    fn deck_view(&self) -> Option<DeckView<'_>> {
        self.ui.deck_view(self.deck_mirror, self.card_radius)
    }

    fn card_rect(&self, toplevel: ToplevelId) -> Option<CardRect> {
        self.switcher_cards
            .iter()
            .find(|c| c.toplevel == toplevel)
            .copied()
    }

    /// The close button belongs to the card in front, and only in the deck.
    fn close_button_hit(&self, x: f32, y: f32) -> Option<ToplevelId> {
        if in_overview(&self.ui) {
            return None;
        }
        let front = self.ui.foreground_toplevel()?;
        let card = self.card_rect(front)?;
        let (w, h) = self.output_size_f();
        let (cw, ch) = (w * card.scale, h * card.scale);
        let span = |c: &CardRect| (c.center_x - w * c.scale / 2.0, w * c.scale);
        let over = self
            .switcher_cards
            .iter()
            .filter(|c| c.row == card.row && c.z > card.z)
            .map(span);
        let (_, close) = switcher::chrome_rects(
            card.center_x - cw / 2.0,
            card.center_y - ch / 2.0,
            cw,
            switcher::shown_width(span(&card), over, self.deck_mirror),
            self.dpi as f32,
            self.deck_mirror,
        );
        close.contains(x, y).then_some(front)
    }

    /// Hands the switcher's view (row in front, focus per row) back to the
    /// workspaces. Run before anything changes them.
    pub(crate) fn pull_switcher_view(&mut self) {
        if let UiState::Switcher { rows, row, .. } = &self.ui {
            let focus: Vec<usize> = rows.iter().map(|r| r.focus()).collect();
            self.workspaces.set_view(*row, &focus);
        }
    }

    /// Re-seeds the switcher after the workspaces changed under it.
    pub(crate) fn sync_switcher(&mut self) {
        if matches!(self.ui, UiState::Switcher { .. }) {
            let (decks, row) = self.workspaces.decks();
            transition(&mut self.ui, UiEvent::SwitcherSync { decks, row });
            self.needs_render = true;
        }
    }

    /// Called every frame: a card held still long enough is picked up.
    pub(crate) fn poll_card_hold(&mut self) {
        let Some(drag) = &mut self.switcher_drag else {
            return;
        };
        let Target::Card(toplevel) = drag.target else {
            return;
        };
        if !self.pointer_down
            || !drag.awaiting_hold()
            || drag.pressed_at.elapsed().as_millis() < sc_input::thresholds::CARD_HOLD_MS
        {
            return;
        }
        let UiState::Switcher { carry, .. } = &mut self.ui else {
            return;
        };
        drag.carrying = true;
        *carry = Some(Carry::held(toplevel));
        debug!(target: "springchick::debug", "switcher picked up toplevel={toplevel}");
        if let Some(h) = &self.haptics {
            h.tap();
        }
        self.needs_render = true;
    }

    /// Zooms the card open from wherever it is drawn.
    pub(crate) fn open_card(&mut self, toplevel: ToplevelId) {
        let origin = match self.card_rect(toplevel) {
            Some(c) => ZoomOrigin::card((c.center_x, c.center_y), c.scale),
            None => {
                let (cx, cy, scale) = switcher::front_slot(self.output_size_f(), self.deck_mirror);
                ZoomOrigin::card((cx, cy), scale)
            }
        };
        let app_id = self
            .toplevels
            .get(toplevel)
            .and_then(|t| t.as_ref())
            .map(|t| t.app_id.clone())
            .unwrap_or_default();
        self.workspaces.focus(toplevel);
        transition(
            &mut self.ui,
            UiEvent::SwitcherTapCard {
                toplevel,
                app_id,
                origin,
            },
        );
        self.needs_render = true;
    }
}

/// False outside the switcher.
pub fn press(state: &mut State, x: f32, y: f32) -> bool {
    let UiState::Switcher {
        rows, row, row_pos, ..
    } = &state.ui
    else {
        return false;
    };
    let size = state.output_size_f();
    let overview = in_overview(&state.ui);
    let hit = match switcher::hit_test(&state.switcher_cards, x, y, size) {
        CardHit::Card(i) => state.switcher_cards.get(i).copied(),
        CardHit::Empty => None,
    };
    let target = if state.on_toolbar(x, y) {
        Target::Foot
    } else if state.recents_session_at(x, y).is_some() {
        Target::Attach
    } else if let Some(t) = state.close_button_hit(x, y) {
        Target::Close(t)
    } else if !overview && switcher::dots_rect(size, state.deck_mirror).contains(x, y) {
        Target::Dots
    } else {
        hit.map_or(Target::Empty, |c| Target::Card(c.toplevel))
    };
    // The overview scrolls the strip under the finger, the deck its own row.
    let drag_row = match hit {
        Some(c) if overview => c.row,
        _ => *row,
    };
    state.switcher_drag = Some(SwitcherDrag {
        start: (x, y),
        finger: FingerDrag::begin(Pt {
            x: x / size.0,
            y: y / size.1,
        }),
        target,
        axis: None,
        row: drag_row,
        start_scroll: rows.get(drag_row).map_or(0.0, |r| r.scroll.value),
        start_row_pos: row_pos.value,
        pressed_at: std::time::Instant::now(),
        carrying: false,
    });
    true
}

/// False if no switcher press is live.
pub fn motion(state: &mut State, x: f32, y: f32) -> bool {
    let Some(mut drag) = state.switcher_drag else {
        return false;
    };
    let Some(view) = state.deck_view() else {
        return false;
    };
    let (w, h) = state.output_size_f();
    let (col_pitch, row_pitch) = (view.col_pitch(w), view.row_pitch(h));
    // The overview's strips run left to right whichever way the deck fans.
    let dir = if state.deck_mirror && !in_overview(&state.ui) {
        -1.0
    } else {
        1.0
    };
    drag.finger.update(Pt { x: x / w, y: y / h });
    state.needs_render = true;
    let (dx, dy) = (x - drag.start.0, y - drag.start.1);
    if !drag.carrying && drag.axis.is_none() {
        drag.axis = home::switcher_drag_axis(dx, dy);
    }
    state.switcher_drag = Some(drag);

    let UiState::Switcher {
        rows,
        row_pos,
        carry,
        ..
    } = &mut state.ui
    else {
        return false;
    };
    if drag.carrying {
        if let Some(c) = carry {
            c.pin(dx, dy);
        }
        return true;
    }
    // The foot scrolls nothing: its swipe is read when it lifts.
    if drag.target == Target::Foot {
        return true;
    }
    match drag.axis {
        Some(DragAxis::Cards) => {
            if let Some(r) = rows.get_mut(drag.row) {
                r.scroll.pin(drag.start_scroll + dir * dx / col_pitch);
            }
        }
        Some(DragAxis::Rows) => {
            let n = rows.len();
            row_pos.pin(home::row_drag_value(drag.start_row_pos, dy, row_pitch, n));
        }
        None => {}
    }
    true
}

/// False if no switcher press is live.
pub fn release(state: &mut State, x: f32, y: f32) -> bool {
    let Some(drag) = state.switcher_drag.take() else {
        return false;
    };
    if !matches!(state.ui, UiState::Switcher { .. }) {
        return false;
    }
    state.needs_render = true;
    if drag.carrying {
        drop_card(state, y - drag.start.1);
        return true;
    }
    let (_, h) = state.output_size_f();
    if drag.target == Target::Foot {
        match drag.axis {
            None => state.tap_toolbar(x, y),
            // Up or down along the foot, as the handle's tap: Home.
            Some(DragAxis::Rows) => state.leave_recents(),
            Some(DragAxis::Cards) => {}
        }
        return true;
    }
    match drag.axis {
        None => tap(state, drag.target, x, y),
        Some(DragAxis::Cards) => {
            if let UiState::Switcher { rows, .. } = &mut state.ui {
                if let Some(r) = rows.get_mut(drag.row) {
                    let max = r.cards.len().saturating_sub(1) as f32;
                    r.scroll.retarget(r.scroll.value.round().clamp(0.0, max));
                }
            }
        }
        Some(DragAxis::Rows) => {
            let overview = in_overview(&state.ui);
            let Some(view) = state.deck_view() else {
                return true;
            };
            let n = view.rows.len();
            let to = home::row_after_drag(
                view.row_pos,
                drag.finger.velocity().y * h,
                view.row_pitch(h),
                drag.start_row_pos.round().max(0.0) as usize,
                n,
                // The deck pages one workspace per swipe; the overview scrolls freely.
                if overview { n } else { 1 },
            );
            transition(&mut state.ui, UiEvent::SwitcherGoRow { row: to });
        }
    }
    true
}

fn tap(state: &mut State, target: Target, x: f32, y: f32) {
    let overview = in_overview(&state.ui);
    let current = match &state.ui {
        UiState::Switcher { row, .. } => *row,
        _ => return,
    };
    match target {
        Target::Close(toplevel) => {
            transition(&mut state.ui, UiEvent::SwitcherCloseCard { toplevel });
        }
        Target::Dots => {
            transition(&mut state.ui, UiEvent::SwitcherZoom { overview: true });
        }
        // Handled where it lifts.
        Target::Foot => {}
        Target::Attach => {
            if let Some(id) = state.recents_session_at(x, y) {
                state.attach_session(&id);
            }
        }
        Target::Card(toplevel) => {
            let row = state.card_rect(toplevel).map_or(current, |c| c.row);
            // A card peeking in from another workspace brings that one in front.
            if overview || row == current {
                state.open_card(toplevel);
            } else {
                transition(&mut state.ui, UiEvent::SwitcherGoRow { row });
            }
        }
        Target::Empty if overview => {
            let size = state.output_size_f();
            let row = state.deck_view().and_then(|v| v.overview_row_at(y, size));
            if let Some(row) = row {
                transition(&mut state.ui, UiEvent::SwitcherGoRow { row });
            }
            if state.columns_mode() {
                // No deck to zoom into: straight to that workspace.
                state.leave_overview();
            } else {
                transition(&mut state.ui, UiEvent::SwitcherZoom { overview: false });
            }
        }
        Target::Empty => {
            let size = state.output_size_f();
            let ghost = state.deck_view().and_then(|v| {
                v.ghosts(size).into_iter().find_map(|(row, g)| {
                    let hit = (x - g.center_x).abs() <= size.0 * g.scale / 2.0
                        && (y - g.center_y).abs() <= size.1 * g.scale / 2.0;
                    hit.then_some(row)
                })
            });
            match ghost {
                // The empty workspace is Home, to launch something onto it.
                Some(row) if row == current => state.handle_return_home(),
                Some(row) => {
                    transition(&mut state.ui, UiEvent::SwitcherGoRow { row });
                }
                None => {
                    transition(&mut state.ui, UiEvent::SwitcherDismiss);
                }
            }
        }
    }
}

/// Lets a carried card go `dy` px down: onto the nearer workspace, or back.
fn drop_card(state: &mut State, dy: f32) {
    let size = state.output_size_f();
    let Some(held) = (match &state.ui {
        UiState::Switcher { carry, .. } => *carry,
        _ => None,
    }) else {
        return;
    };
    let slot = |state: &State| {
        let rects = state.deck_view()?.layout(size);
        rects.into_iter().find(|c| c.toplevel == held.toplevel)
    };
    let Some(before) = slot(state) else {
        return;
    };
    let to = state
        .deck_view()
        .map_or(before.row, |v| v.drop_row(before.row, dy, size.1));
    let mut held = held;
    state.pull_switcher_view();
    let allowed = state.may_move_to(held.toplevel, to);
    let column = state.workspaces.column_of(held.toplevel);
    if to != before.row && allowed && state.workspaces.move_to(held.toplevel, to) {
        state.rex_carried(held.toplevel, &column);
        debug!(target: "springchick::debug", "switcher moved toplevel={} to row {to}", held.toplevel);
        state.sync_switcher();
        // Keep the card under the finger: its slot moved, so the offset does too.
        if let Some(after) = slot(state) {
            held.pin(
                before.center_x + held.dx.value - after.center_x,
                before.center_y + held.dy.value - after.center_y,
            );
        }
    }
    held.release();
    if let UiState::Switcher { carry, .. } = &mut state.ui {
        *carry = Some(held);
    }
}

/// Two fingers in the switcher: the gesture finger and a second one.
#[derive(Clone, Copy, Debug)]
pub struct Pinch {
    slot: smithay::backend::input::TouchSlot,
    first: (f32, f32),
    second: (f32, f32),
    start_distance: f32,
    start_zoom: f32,
}

fn distance(a: (f32, f32), b: (f32, f32)) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// A second finger landed while the first is down in the switcher. Whatever
/// the first was doing ends: a carried card goes back to its slot.
pub fn pinch_begin(state: &mut State, slot: smithay::backend::input::TouchSlot, x: f32, y: f32) {
    let (Some(first), UiState::Switcher { zoom, carry, .. }) =
        (state.last_pointer_pos, &mut state.ui)
    else {
        return;
    };
    if let Some(c) = carry {
        c.release();
    }
    zoom.pin(zoom.value);
    state.pinch = Some(Pinch {
        slot,
        first,
        second: (x, y),
        start_distance: distance(first, (x, y)),
        start_zoom: zoom.value,
    });
    state.switcher_drag = None;
}

/// True if `slot` is one of a live pinch's fingers.
pub fn pinch_motion(
    state: &mut State,
    slot: smithay::backend::input::TouchSlot,
    x: f32,
    y: f32,
) -> bool {
    let Some(p) = &mut state.pinch else {
        return false;
    };
    if p.slot == slot {
        p.second = (x, y);
    } else if state.gesture_slot == Some(slot) {
        p.first = (x, y);
    } else {
        return false;
    }
    if let UiState::Switcher { zoom, .. } = &mut state.ui {
        let z = home::pinch_zoom(p.start_zoom, p.start_distance, distance(p.first, p.second));
        zoom.pin(z);
        state.needs_render = true;
    }
    true
}

/// Either finger lifting ends the pinch. True if `slot` was one of them.
pub fn pinch_end(state: &mut State, slot: smithay::backend::input::TouchSlot) -> bool {
    let Some(p) = state.pinch else {
        return false;
    };
    if p.slot != slot && state.gesture_slot != Some(slot) {
        return false;
    }
    state.pinch = None;
    if let UiState::Switcher { zoom, .. } = &state.ui {
        let overview = home::pinch_lands_in_overview(p.start_zoom, zoom.value);
        transition(&mut state.ui, UiEvent::SwitcherZoom { overview });
        state.needs_render = true;
    }
    true
}
