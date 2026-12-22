//! zwp_keyboard_shortcuts_inhibit_manager_v1. While the focused surface holds an
//! active inhibitor (a VM or remote desktop that has grabbed the keyboard), its
//! keys skip the bindings; the labelled hardware keys still work.

use smithay::reexports::wayland_server::DisplayHandle;
use smithay::wayland::keyboard_shortcuts_inhibit::{
    KeyboardShortcutsInhibitHandler, KeyboardShortcutsInhibitState, KeyboardShortcutsInhibitor,
    KeyboardShortcutsInhibitorSeat,
};

use crate::State;

pub fn new_state(dh: &DisplayHandle) -> KeyboardShortcutsInhibitState {
    KeyboardShortcutsInhibitState::new::<State>(dh)
}

impl State {
    pub(crate) fn shortcuts_inhibited(&self) -> bool {
        self.keyboard.current_focus().is_some_and(|focus| {
            self.seat
                .keyboard_shortcuts_inhibitor_for_surface(&focus)
                .is_some_and(|i| i.is_active())
        })
    }
}

/// Whether a press skips the bindings and goes straight to the client.
pub fn bypasses_bindings(inhibited: bool, hardware: bool, locked: bool) -> bool {
    inhibited && !hardware && !locked
}

impl KeyboardShortcutsInhibitHandler for State {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.shortcuts_inhibit
    }

    fn new_inhibitor(&mut self, inhibitor: KeyboardShortcutsInhibitor) {
        inhibitor.activate();
    }
}

#[cfg(test)]
mod tests {
    use super::bypasses_bindings;

    #[test]
    fn inhibited_press_bypasses_bindings() {
        assert!(bypasses_bindings(true, false, false));
    }

    #[test]
    fn uninhibited_press_reaches_bindings() {
        assert!(!bypasses_bindings(false, false, false));
    }

    #[test]
    fn hardware_keys_keep_their_bindings() {
        assert!(!bypasses_bindings(true, true, false));
    }

    #[test]
    fn locked_session_keeps_its_bindings() {
        assert!(!bypasses_bindings(true, false, true));
    }
}
