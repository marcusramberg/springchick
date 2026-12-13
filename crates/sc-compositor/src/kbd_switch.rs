//! Held-modifier app switching (Super+Tab). Steps drive the same [`UiState`]
//! springs as the gestures. The modifier may come up before the deck has
//! animated in, so steps and the release are queued and applied by
//! [`State::poll_kbd_switch`].

use crate::state::State;
use crate::switcher;
use crate::ui_state::{transition, ToplevelId, UiEvent, UiState, ZoomOrigin};
use sc_input::NavTarget;
use tracing::debug;

/// A wide output has no deck: Super+Tab goes straight to each window in its
/// place, through the order they were last used in when Super went down.
#[derive(Clone, Debug)]
pub struct TabWalk {
    order: Vec<ToplevelId>,
    at: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct KbdSwitch {
    /// Steps requested before the deck existed.
    pending: i32,
    commit: bool,
}

impl State {
    /// Positive walks toward the cards fanned behind the front one.
    pub(crate) fn switcher_step(&mut self, delta: i32) {
        if self.columns_mode() && matches!(self.ui, UiState::App { .. } | UiState::Home { .. }) {
            return self.tab_walk_step(delta);
        }
        match &self.ui {
            // Adopt the session so releasing the modifier commits.
            UiState::Switcher { .. } => {
                transition(&mut self.ui, UiEvent::SwitcherStep { delta });
                self.kbd_switch.get_or_insert_default();
            }
            UiState::App { .. } => {
                // The settle only draws the fan; the deck arrives on `EnterSwitcher`.
                let cards = self.workspaces.fan();
                if cards.is_empty() {
                    return;
                }
                // Land in the front slot so the shrinking app flows into the fan.
                let (cx, cy, scale) = switcher::front_slot(self.output_size_f(), self.deck_mirror);
                transition(
                    &mut self.ui,
                    UiEvent::OpenSwitcherFromApp {
                        cards,
                        origin: ZoomOrigin::card((cx, cy), scale),
                    },
                );
                self.kbd_switch = Some(KbdSwitch {
                    pending: delta,
                    commit: false,
                });
            }
            UiState::Home { .. } => {
                let (decks, row) = self.workspaces.decks();
                if self.workspaces.focused().is_none() {
                    transition(&mut self.ui, UiEvent::HomeBounce);
                    return;
                }
                transition(&mut self.ui, UiEvent::OpenSwitcherFromHome { decks, row });
                // The deck opens on the focused window; Tab lands there, Shift+Tab
                // steps the other way.
                self.kbd_switch = Some(KbdSwitch {
                    pending: if delta > 0 { delta - 1 } else { delta },
                    commit: false,
                });
            }
            // Mid-animation. If it's this session's own settle into the deck, queue the
            // step, or a quick second Tab is swallowed.
            _ => {
                if let Some(session) = self.kbd_switch.as_mut() {
                    session.pending += delta;
                    self.needs_render = true;
                }
                return;
            }
        }
        self.needs_render = true;
    }

    /// A no-op without a session, so a bare Super tap does nothing.
    pub(crate) fn switcher_release(&mut self) {
        if let Some(walk) = self.tab_walk.take() {
            if let Some(&tid) = walk.at.and_then(|i| walk.order.get(i)) {
                self.workspaces.used(tid);
            }
            return;
        }
        let Some(session) = self.kbd_switch.as_mut() else {
            return;
        };
        session.commit = true;
        self.poll_kbd_switch();
    }

    /// Called once per frame, after the tick.
    pub(crate) fn poll_kbd_switch(&mut self) {
        let Some(mut session) = self.kbd_switch else {
            return;
        };
        match &self.ui {
            UiState::Switcher { .. } => {}
            UiState::Settling {
                target: NavTarget::Switcher,
                ..
            } => return,
            // The deck was left some other way; the session must not steal the
            // destination.
            _ => {
                self.kbd_switch = None;
                return;
            }
        }
        if session.pending != 0 {
            transition(
                &mut self.ui,
                UiEvent::SwitcherStep {
                    delta: session.pending,
                },
            );
            session.pending = 0;
        }
        if session.commit {
            self.kbd_switch = None;
            self.open_focused_card();
        } else {
            self.kbd_switch = Some(session);
        }
    }

    fn tab_walk_step(&mut self, delta: i32) {
        let walk = self.tab_walk.get_or_insert_with(|| {
            let order = self.workspaces.recent();
            let front = crate::ui_state::desired_focus(&self.ui);
            let at = front.and_then(|f| order.iter().position(|&w| w == f));
            TabWalk { order, at }
        });
        let len = walk.order.len() as i32;
        if len == 0 {
            return;
        }
        let next = match walk.at {
            Some(i) => (i as i32 + delta).rem_euclid(len),
            None if delta > 0 => 0,
            None => len - 1,
        } as usize;
        walk.at = Some(next);
        let tid = walk.order[next];
        self.go_to_window(tid);
    }

    /// Zooms from wherever the card is now; it may still be flying.
    fn open_focused_card(&mut self) {
        if let Some(toplevel) = self.ui.foreground_toplevel() {
            debug!(target: "springchick::debug", "kbd switch commit toplevel={toplevel}");
            self.open_card(toplevel);
        }
    }
}
