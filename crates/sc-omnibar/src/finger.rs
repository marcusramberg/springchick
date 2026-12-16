//! A finger on a row of the phone's sheet. The row runs when the finger
//! lifts, unless it moved away first; an app's row held long enough is
//! lifted off the sheet instead, to be dragged onto Home.

use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finger {
    row: usize,
    /// What a hold lifts: the row's app. `None` on any other row.
    app: Option<String>,
    /// It moved too far to be a tap or a hold.
    strayed: bool,
}

impl Finger {
    /// Down on `row`, an app's when `app` is its id.
    pub fn down(row: usize, app: Option<String>) -> Self {
        Finger {
            row,
            app,
            strayed: false,
        }
    }

    /// It moved, `far` when past the slop from where it came down: then it
    /// is neither a tap nor a hold, wherever it goes next.
    pub fn moved(&mut self, far: bool) {
        self.strayed |= far;
    }

    /// Whether resting longer can still lift an app, so time has to pass.
    pub fn waits(&self) -> bool {
        self.app.is_some() && !self.strayed
    }

    /// The app to lift, once it has rested for `hold`. The finger is spent
    /// when this answers. Any other row is only ever a tap, however long held.
    pub fn held(&self, down_for: Duration, hold: Duration) -> Option<&str> {
        self.app
            .as_deref()
            .filter(|_| !self.strayed && down_for >= hold)
    }

    /// It lifted: the row to run, unless it strayed.
    pub fn up(self) -> Option<usize> {
        (!self.strayed).then_some(self.row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOLD: Duration = Duration::from_millis(500);
    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn on_app() -> Finger {
        Finger::down(2, Some("org.gnome.Maps".into()))
    }

    #[test]
    fn a_tap_runs_its_row_when_it_lifts() {
        let mut f = on_app();
        assert_eq!(f.held(ms(0), HOLD), None);
        f.moved(false);
        assert_eq!(f.up(), Some(2));
    }

    #[test]
    fn released_before_the_hold_it_is_a_tap() {
        let f = on_app();
        assert!(f.waits());
        assert_eq!(f.held(ms(499), HOLD), None);
        assert_eq!(f.up(), Some(2));
    }

    #[test]
    fn an_app_s_row_held_is_lifted() {
        let mut f = on_app();
        // A resting finger still trembles.
        f.moved(false);
        assert_eq!(f.held(ms(500), HOLD), Some("org.gnome.Maps"));
        assert_eq!(f.held(ms(900), HOLD), Some("org.gnome.Maps"));
    }

    #[test]
    fn moved_away_before_the_hold_it_is_neither() {
        let mut f = on_app();
        f.moved(true);
        assert!(!f.waits());
        assert_eq!(f.held(ms(800), HOLD), None);
        // Back where it came down, it is still no tap.
        f.moved(false);
        assert_eq!(f.held(ms(900), HOLD), None);
        assert_eq!(f.up(), None);
    }

    #[test]
    fn held_then_moved_the_app_is_lifted_before_the_move() {
        // The hold answers first and spends the finger: the move after it
        // is the drag's, not this finger's.
        let mut f = on_app();
        assert_eq!(f.held(ms(600), HOLD), Some("org.gnome.Maps"));
        f.moved(true);
        assert_eq!(f.held(ms(700), HOLD), None, "one that is kept by mistake");
    }

    #[test]
    fn another_row_held_is_still_only_a_tap() {
        let f = Finger::down(4, None);
        assert!(!f.waits(), "nothing to wait for");
        assert_eq!(f.held(ms(5000), HOLD), None);
        assert_eq!(f.up(), Some(4));
        let mut f = Finger::down(4, None);
        f.moved(true);
        assert_eq!(f.up(), None);
    }
}
