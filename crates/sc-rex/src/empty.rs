//! Which sessions to end for having no window left. Pure.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// The sessions read with no window, and since when. One read with a
/// window, or not read, starts over: a session is made before its first
/// window, and one a window is moving into is empty for a moment.
#[derive(Debug, Default)]
pub struct Empties {
    since: HashMap<String, Instant>,
}

impl Empties {
    /// Takes a read at `now` of whether the session has no window
    /// ([`crate::view::is_empty`]). `true` when it is to end: empty on
    /// every read for `hold` or longer.
    pub fn read(&mut self, id: &str, empty: bool, now: Instant, hold: Duration) -> bool {
        if !empty {
            self.since.remove(id);
            return false;
        }
        let first = *self.since.entry(id.to_owned()).or_insert(now);
        if now.saturating_duration_since(first) < hold {
            return false;
        }
        self.since.remove(id);
        true
    }

    /// The session was not read, or is gone.
    pub fn forget(&mut self, id: &str) {
        self.since.remove(id);
    }

    /// Whether the session was read empty and waits for its next read.
    pub fn waits(&self, id: &str) -> bool {
        self.since.contains_key(id)
    }

    /// The sessions to read again at `now`: empty `hold` ago, in id order.
    pub fn due(&self, now: Instant, hold: Duration) -> Vec<String> {
        let due = |(_, first): &(&String, &Instant)| now.saturating_duration_since(**first) >= hold;
        let mut ids: Vec<String> = self
            .since
            .iter()
            .filter(due)
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// When the first of them is to be read again.
    pub fn next(&self, hold: Duration) -> Option<Instant> {
        self.since.values().min().map(|first| *first + hold)
    }

    pub fn clear(&mut self) {
        self.since.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOLD: Duration = Duration::from_secs(2);

    #[test]
    fn a_session_ends_once_empty_on_two_reads_a_beat_apart() {
        let start = Instant::now();
        let mut empties = Empties::default();
        assert!(!empties.read("a", true, start, HOLD));
        assert!(!empties.read("b", false, start, HOLD));
        assert!(empties.waits("a") && !empties.waits("b"));
        assert_eq!(empties.next(HOLD), Some(start + HOLD));
        assert!(empties.due(start + HOLD / 2, HOLD).is_empty());
        assert_eq!(empties.due(start + HOLD, HOLD), ["a"]);
        assert!(empties.read("a", true, start + HOLD, HOLD));
        assert!(!empties.waits("a"));
        assert_eq!(empties.next(HOLD), None);
    }

    #[test]
    fn two_reads_closer_than_a_beat_end_nothing() {
        let start = Instant::now();
        let soon = start + Duration::from_millis(50);
        let mut empties = Empties::default();
        assert!(!empties.read("a", true, start, HOLD));
        assert!(!empties.read("a", true, soon, HOLD));
        assert!(empties.read("a", true, start + HOLD, HOLD));
    }

    #[test]
    fn a_session_with_a_window_is_never_ended() {
        let start = Instant::now();
        let mut empties = Empties::default();
        for beat in 0..5 {
            assert!(!empties.read("a", false, start + HOLD * beat, HOLD));
            assert!(empties.due(start + HOLD * beat, HOLD).is_empty());
        }
    }

    #[test]
    fn a_window_between_two_empty_reads_starts_over() {
        let start = Instant::now();
        let mut empties = Empties::default();
        assert!(!empties.read("a", true, start, HOLD));
        assert!(!empties.read("a", false, start + HOLD, HOLD));
        assert!(!empties.read("a", true, start + HOLD * 2, HOLD));
        assert!(empties.read("a", true, start + HOLD * 3, HOLD));
    }

    #[test]
    fn a_session_not_read_starts_over() {
        let start = Instant::now();
        let mut empties = Empties::default();
        assert!(!empties.read("a", true, start, HOLD));
        empties.forget("a");
        assert!(!empties.read("a", true, start + HOLD, HOLD));
    }

    #[test]
    fn each_session_waits_from_its_own_first_empty_read() {
        let start = Instant::now();
        let later = start + HOLD / 2;
        let mut empties = Empties::default();
        assert!(!empties.read("b", true, start, HOLD));
        assert!(!empties.read("a", true, later, HOLD));
        assert_eq!(empties.due(start + HOLD, HOLD), ["b"]);
        assert_eq!(empties.due(later + HOLD, HOLD), ["a", "b"]);
        assert!(empties.read("b", true, start + HOLD, HOLD));
        assert!(!empties.read("a", true, start + HOLD, HOLD));
        assert_eq!(empties.next(HOLD), Some(later + HOLD));
    }

    #[test]
    fn cleared_it_starts_over() {
        let start = Instant::now();
        let mut empties = Empties::default();
        assert!(!empties.read("a", true, start, HOLD));
        empties.clear();
        assert!(!empties.read("a", true, start + HOLD, HOLD));
    }
}
