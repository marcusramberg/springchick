//! What tools share on their own side of the model: text made safe to show,
//! the line about what just happened, and whether a model is news.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::{Status, Tone};

/// A line about what just happened stays this long, in ms.
pub const LAPSE: u64 = 10_000;

/// Milliseconds since 1970.
pub fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as u64)
}

/// The characters that turn text's direction around, with which a name can
/// be made to read as another: embeddings, overrides and isolates.
fn bidi(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Text someone else chose, made safe to show: no control characters,
/// nothing that turns its direction around, and `max` characters at most.
pub fn clean(text: &str, max: usize) -> String {
    let safe = text.chars().filter(|c| !c.is_control() && !bidi(*c));
    safe.take(max).collect::<String>().trim().to_string()
}

/// A row's verbs, by their ids.
pub fn ids(verbs: &[&str]) -> Vec<String> {
    verbs.iter().map(|v| v.to_string()).collect()
}

/// A line about what just happened, and when it goes by itself.
pub struct Note {
    pub status: Status,
    pub until: Option<u64>,
}

impl Note {
    /// One that goes after [`LAPSE`].
    pub fn say(text: impl Into<String>, tone: Option<Tone>, now: u64) -> Note {
        Note {
            status: Status::new(text, tone),
            until: Some(now + LAPSE),
        }
    }

    pub fn lapsed(&self, now: u64) -> bool {
        self.until.is_some_and(|at| now >= at)
    }
}

/// The model the shells have, when they were sent it, and when they are
/// owed the next.
pub struct Sent<M> {
    model: Option<M>,
    at: u64,
    owed: Option<u64>,
}

impl<M> Default for Sent<M> {
    fn default() -> Self {
        Sent {
            model: None,
            at: 0,
            owed: None,
        }
    }
}

impl<M: Clone + PartialEq> Sent<M> {
    /// `model`, if it differs from the one last sent.
    pub fn news(&mut self, model: M) -> Option<M> {
        self.tell(model, 0, None, |_, _| true)
    }

    /// `model`, if it differs from the one last sent in a way `urgent`
    /// says can't wait. The first always goes.
    pub fn news_when(&mut self, model: M, urgent: impl FnOnce(&M, &M) -> bool) -> Option<M> {
        self.tell(model, 0, None, urgent)
    }

    /// [`Sent::news_when`], and whatever the difference once the last is
    /// `apart` ms old: until then the model is owed.
    pub fn paced(
        &mut self,
        model: M,
        now: u64,
        apart: u64,
        urgent: impl FnOnce(&M, &M) -> bool,
    ) -> Option<M> {
        self.tell(model, now, Some(self.at + apart), urgent)
    }

    /// When a model held back by [`Sent::paced`] is due.
    pub fn owed(&self) -> Option<u64> {
        self.owed
    }

    fn tell(
        &mut self,
        model: M,
        now: u64,
        due: Option<u64>,
        urgent: impl FnOnce(&M, &M) -> bool,
    ) -> Option<M> {
        let tell = match &self.model {
            None => true,
            Some(sent) if *sent == model => {
                self.owed = None;
                return None;
            }
            Some(sent) => urgent(sent, &model) || due.is_some_and(|due| now >= due),
        };
        self.owed = due.filter(|_| !tell);
        tell.then(|| {
            self.model = Some(model.clone());
            self.at = now;
            model
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_loses_its_control_characters_and_what_is_over_the_length() {
        assert_eq!(clean("Your\u{1b}[2J keyboard\n", 248), "Your[2J keyboard");
        assert_eq!(clean("WH-1000XM5", 248), "WH-1000XM5");
        // A right-to-left override would show this as "Keyboard.exe".
        assert_eq!(clean("Key\u{202E}exe.draob\u{2069}", 248), "Keyexe.draob");
        // The length is in characters, whatever their size.
        let cut = clean(&"ø".repeat(300), 248);
        assert_eq!(cut.chars().count(), 248);
        assert!(cut.chars().all(|c| c == 'ø'));
        assert_eq!(clean("  kept awake  by this", 12), "kept awake");
        assert_eq!(clean(" \t ", 40), "");
    }

    #[test]
    fn a_note_goes_after_its_time_and_one_without_stays() {
        let note = Note::say("kept", None, 1_000);
        assert_eq!(note.status, Status::new("kept", None));
        assert_eq!(note.until, Some(1_000 + LAPSE));
        assert!(!note.lapsed(1_000 + LAPSE - 1) && note.lapsed(1_000 + LAPSE));
        let waits = Note {
            until: None,
            ..note
        };
        assert!(!waits.lapsed(u64::MAX));
    }

    #[test]
    fn a_model_is_news_when_it_differs_from_the_one_last_sent() {
        let mut sent = Sent::default();
        assert_eq!(sent.news(1), Some(1));
        assert_eq!(sent.news(1), None);
        assert_eq!(sent.news(2), Some(2));
        // What can wait is compared with what the shells have, not with
        // what was held back.
        let tens = |sent: &i32, model: &i32| sent / 10 != model / 10;
        assert_eq!(sent.news_when(3, tens), None);
        assert_eq!(sent.news_when(12, tens), Some(12));
        assert_eq!(sent.news_when(2, |_, _| false), None);
        assert_eq!(sent.owed(), None);
        let mut first = Sent::default();
        assert_eq!(first.news_when(1, |_, _| false), Some(1));
    }

    #[test]
    fn a_paced_model_is_owed_until_the_last_is_old_enough() {
        let never = |_: &i32, _: &i32| false;
        let mut sent = Sent::default();
        assert_eq!(sent.paced(1, 1_000, 50, never), Some(1));
        assert_eq!(sent.paced(2, 1_020, 50, never), None);
        assert_eq!(sent.owed(), Some(1_050));
        // A change that came and went is not owed.
        assert_eq!(sent.paced(1, 1_030, 50, never), None);
        assert_eq!(sent.owed(), None);
        assert_eq!(sent.paced(3, 1_040, 50, never), None);
        assert_eq!(sent.paced(4, 1_050, 50, never), Some(4));
        assert_eq!(sent.owed(), None);
        // What can't wait goes at once, and the next is paced from then.
        assert_eq!(sent.paced(5, 1_060, 50, |_, _| true), Some(5));
        assert_eq!(sent.paced(6, 1_100, 50, never), None);
        assert_eq!(sent.owed(), Some(1_110));
    }
}
