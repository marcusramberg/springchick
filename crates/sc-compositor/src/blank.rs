//! Display blanking policy. The CRTC side lives in `drm_backend.rs`; winit
//! ignores it.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyWhileBlanked {
    /// The press woke the screen and must not fire its binding.
    Woke,
    /// Nobody is watching: a pocket press must not fire a binding.
    Swallow,
    /// Screen on, or an external display shows the session.
    Normal,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Blank {
    blanked: bool,
    dirty: bool,
}

impl Blank {
    pub fn new() -> Self {
        Blank::default()
    }

    pub fn is_blanked(&self) -> bool {
        self.blanked
    }

    pub fn toggle(&mut self) {
        self.blanked = !self.blanked;
        self.dirty = true;
    }

    /// Idempotent.
    pub fn set(&mut self, blanked: bool) {
        if self.blanked == blanked {
            return;
        }
        self.blanked = blanked;
        self.dirty = true;
    }

    pub fn take_change(&mut self) -> Option<bool> {
        self.dirty.then(|| {
            self.dirty = false;
            self.blanked
        })
    }

    /// `wake_key` wakes the panel; with a physical keyboard, any key does, since
    /// logind may own the power key. Other keys are swallowed as pocket presses.
    pub fn on_key_press(
        &mut self,
        wake_key: bool,
        external_display: bool,
        hw_keyboard: bool,
    ) -> KeyWhileBlanked {
        if !self.blanked {
            return KeyWhileBlanked::Normal;
        }
        if wake_key || (hw_keyboard && !external_display) {
            self.blanked = false;
            self.dirty = true;
            return KeyWhileBlanked::Woke;
        }
        if external_display {
            KeyWhileBlanked::Normal
        } else {
            KeyWhileBlanked::Swallow
        }
    }
}

/// The last lit mirror went away (unplugged, or dropped for refusing frames)
/// while the panel was dark. Nothing shows anything any more, and the keyboard
/// that would wake the panel may have been on the dock, so wake it.
pub fn wake_for_lost_mirror(was_mirroring: bool, mirroring: bool, blanked: bool) -> bool {
    was_mirroring && !mirroring && blanked
}

/// Idle-blank timer. Acting on it is the backend's job.
#[derive(Clone, Copy, Debug)]
pub struct Idle {
    /// `None` disables idle blanking.
    timeout: Option<std::time::Duration>,
    last_activity: std::time::Instant,
}

impl Idle {
    /// `secs == 0` disables. `now` seeds the clock so it waits a full timeout.
    pub fn new(secs: u64, now: std::time::Instant) -> Self {
        Idle {
            timeout: (secs > 0).then(|| std::time::Duration::from_secs(secs)),
            last_activity: now,
        }
    }

    pub fn activity(&mut self, now: std::time::Instant) {
        self.last_activity = now;
    }

    /// The caller must still check the panel isn't already blanked.
    pub fn should_blank(&self, now: std::time::Instant) -> bool {
        match self.timeout {
            Some(timeout) => now.duration_since(self.last_activity) >= timeout,
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn the_power_key_wakes_the_screen_instead_of_firing() {
        let mut b = Blank::new();
        assert!(!b.is_blanked());
        b.toggle();
        assert!(b.is_blanked());
        assert_eq!(b.on_key_press(true, false, false), KeyWhileBlanked::Woke);
        assert!(!b.is_blanked());
        assert_eq!(b.on_key_press(true, false, false), KeyWhileBlanked::Normal);
    }

    #[test]
    fn other_keys_never_wake_the_panel() {
        let mut b = Blank::new();
        b.set(true);
        assert_eq!(b.take_change(), Some(true));
        assert_eq!(
            b.on_key_press(false, false, false),
            KeyWhileBlanked::Swallow
        );
        assert_eq!(b.on_key_press(false, true, false), KeyWhileBlanked::Normal);
        assert!(b.is_blanked());
        assert_eq!(b.take_change(), None);
    }

    #[test]
    fn a_physical_keyboard_wakes_the_panel_with_any_key() {
        let mut b = Blank::new();
        b.set(true);
        assert_eq!(b.take_change(), Some(true));
        assert_eq!(b.on_key_press(false, false, true), KeyWhileBlanked::Woke);
        assert!(!b.is_blanked());
        assert_eq!(b.take_change(), Some(false));
    }

    #[test]
    fn typing_at_an_external_display_leaves_the_panel_dark() {
        let mut b = Blank::new();
        b.set(true);
        assert_eq!(b.on_key_press(false, true, true), KeyWhileBlanked::Normal);
        assert!(b.is_blanked());
    }

    #[test]
    fn setting_a_state_is_idempotent() {
        let mut b = Blank::new();
        b.set(true);
        assert!(b.is_blanked());
        assert_eq!(b.take_change(), Some(true));

        b.set(true);
        assert!(b.is_blanked());
        assert_eq!(b.take_change(), None);

        assert_eq!(b.on_key_press(true, false, false), KeyWhileBlanked::Woke);
        assert!(!b.is_blanked());
    }

    #[test]
    fn changes_are_reported_once() {
        let mut b = Blank::new();
        assert_eq!(b.take_change(), None);
        b.toggle();
        assert_eq!(b.take_change(), Some(true));
        assert_eq!(b.take_change(), None);
        b.on_key_press(true, false, false);
        assert_eq!(b.take_change(), Some(false));
        assert_eq!(b.take_change(), None);
    }

    #[test]
    fn idle_fires_only_after_the_timeout_elapses() {
        let t0 = Instant::now();
        let idle = Idle::new(600, t0);
        assert!(!idle.should_blank(t0 + Duration::from_secs(599)));
        assert!(idle.should_blank(t0 + Duration::from_secs(600)));
        assert!(idle.should_blank(t0 + Duration::from_secs(601)));
    }

    #[test]
    fn activity_resets_the_idle_countdown() {
        let t0 = Instant::now();
        let mut idle = Idle::new(600, t0);
        idle.activity(t0 + Duration::from_secs(500));
        assert!(!idle.should_blank(t0 + Duration::from_secs(590)));
        assert!(idle.should_blank(t0 + Duration::from_secs(1100)));
    }

    #[test]
    fn zero_timeout_disables_idle_blanking() {
        let t0 = Instant::now();
        let idle = Idle::new(0, t0);
        assert!(!idle.should_blank(t0 + Duration::from_secs(100_000)));
    }
}

#[cfg(test)]
mod lost_mirror_tests {
    use super::wake_for_lost_mirror;

    #[test]
    fn unplugging_the_last_mirror_wakes_a_dark_panel() {
        assert!(wake_for_lost_mirror(true, false, true));
    }

    #[test]
    fn otherwise_the_panel_is_left_alone() {
        // Lit panel, or another mirror still showing, or none to begin with
        // (a mirror powered down for suspend doesn't count as mirroring).
        assert!(!wake_for_lost_mirror(true, false, false));
        assert!(!wake_for_lost_mirror(true, true, true));
        assert!(!wake_for_lost_mirror(false, false, true));
    }
}
