//! Which sessions to end for having no window left. Pure.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// The sessions read with no window, and since when. One with a window, or
/// left out of a read, starts over: a session is made before its first
/// window, and one a window is moving into is empty for a moment.
#[derive(Debug, Default)]
pub struct Empties {
    since: HashMap<String, Instant>,
}

impl Empties {
    /// Takes a read at `now` of each session and whether it has no window
    /// ([`crate::view::is_empty`]). Gives the sessions to end: those empty
    /// on every read for `hold` or longer.
    pub fn read(
        &mut self,
        sessions: impl IntoIterator<Item = (String, bool)>,
        now: Instant,
        hold: Duration,
    ) -> Vec<String> {
        let mut since = HashMap::new();
        let mut end = Vec::new();
        for (id, empty) in sessions {
            if !empty {
                since.remove(&id);
                end.retain(|e| *e != id);
                continue;
            }
            let first = self.since.get(&id).copied().unwrap_or(now);
            if now.saturating_duration_since(first) < hold {
                since.insert(id, first);
            } else if !end.contains(&id) {
                end.push(id);
            }
        }
        self.since = since;
        end
    }

    /// The sessions the next read is to tell of again.
    pub fn pending(&self) -> impl Iterator<Item = &str> {
        self.since.keys().map(String::as_str)
    }

    pub fn clear(&mut self) {
        self.since.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOLD: Duration = Duration::from_secs(2);

    fn read(empties: &mut Empties, sessions: &[(&str, bool)], at: Instant) -> Vec<String> {
        let sessions = sessions
            .iter()
            .map(|(id, empty)| ((*id).to_owned(), *empty));
        empties.read(sessions, at, HOLD)
    }

    #[test]
    fn a_session_ends_once_empty_on_two_reads_a_beat_apart() {
        let start = Instant::now();
        let mut empties = Empties::default();
        assert!(read(&mut empties, &[("a", true), ("b", false)], start).is_empty());
        assert_eq!(empties.pending().collect::<Vec<_>>(), ["a"]);
        assert_eq!(
            read(&mut empties, &[("a", true), ("b", false)], start + HOLD),
            ["a"]
        );
        assert_eq!(empties.pending().count(), 0);
    }

    #[test]
    fn two_reads_closer_than_a_beat_end_nothing() {
        let start = Instant::now();
        let soon = start + Duration::from_millis(50);
        let mut empties = Empties::default();
        assert!(read(&mut empties, &[("a", true)], start).is_empty());
        assert!(read(&mut empties, &[("a", true)], soon).is_empty());
        assert_eq!(read(&mut empties, &[("a", true)], start + HOLD), ["a"]);
    }

    #[test]
    fn a_session_with_a_window_is_never_ended() {
        let start = Instant::now();
        let mut empties = Empties::default();
        for beat in 0..5 {
            assert!(read(&mut empties, &[("a", false)], start + HOLD * beat).is_empty());
        }
    }

    #[test]
    fn a_window_between_two_empty_reads_starts_over() {
        let start = Instant::now();
        let mut empties = Empties::default();
        assert!(read(&mut empties, &[("a", true)], start).is_empty());
        assert!(read(&mut empties, &[("a", false)], start + HOLD).is_empty());
        assert!(read(&mut empties, &[("a", true)], start + HOLD * 2).is_empty());
        assert_eq!(read(&mut empties, &[("a", true)], start + HOLD * 3), ["a"]);
    }

    #[test]
    fn a_session_left_out_of_a_read_starts_over() {
        let start = Instant::now();
        let mut empties = Empties::default();
        assert!(read(&mut empties, &[("a", true)], start).is_empty());
        assert!(read(&mut empties, &[], start + HOLD).is_empty());
        assert!(read(&mut empties, &[("a", true)], start + HOLD * 2).is_empty());
    }

    #[test]
    fn a_session_read_twice_at_once_counts_as_its_last() {
        let start = Instant::now();
        let mut empties = Empties::default();
        assert!(read(&mut empties, &[("a", true), ("b", true)], start).is_empty());
        let later = start + HOLD;
        assert_eq!(
            read(
                &mut empties,
                &[("a", true), ("a", false), ("b", true), ("b", true)],
                later
            ),
            ["b"]
        );
    }

    #[test]
    fn cleared_it_starts_over() {
        let start = Instant::now();
        let mut empties = Empties::default();
        assert!(read(&mut empties, &[("a", true)], start).is_empty());
        empties.clear();
        assert!(read(&mut empties, &[("a", true)], start + HOLD).is_empty());
    }
}
