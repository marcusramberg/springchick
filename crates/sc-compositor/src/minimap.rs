//! The workspace minimap: one row of marks per workspace, shown briefly when
//! a step changes the window or workspace under an app. Timed like the
//! volume OSD.

use std::time::Instant;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Minimap {
    /// Windows per workspace.
    pub rows: Vec<usize>,
    /// `(row, column)` of the window in front.
    pub current: (usize, usize),
    shown_at: Option<Instant>,
}

impl Minimap {
    pub fn show(&mut self, rows: Vec<usize>, current: (usize, usize), now: Instant) {
        self.rows = rows;
        self.current = current;
        self.shown_at = Some(now);
    }

    pub fn alpha(&self, now: Instant) -> f32 {
        crate::osd::fade_alpha(self.shown_at, now)
    }

    pub fn is_active(&self, now: Instant) -> bool {
        self.alpha(now) > 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn shows_holds_and_fades_like_the_volume_osd() {
        let mut m = Minimap::default();
        let t0 = Instant::now();
        assert!(!m.is_active(t0));
        m.show(vec![2, 1, 0], (1, 0), t0);
        assert_eq!(m.alpha(t0 + Duration::from_millis(1500)), 1.0);
        let mid = m.alpha(t0 + Duration::from_millis(1650));
        assert!((0.4..=0.6).contains(&mid), "{mid}");
        assert!(!m.is_active(t0 + Duration::from_millis(1800)));
    }
}
