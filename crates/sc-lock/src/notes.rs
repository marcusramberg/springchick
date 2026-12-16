//! The notifications a phone's cover lists: who, what, and how long ago.

use sc_notices::{Event, Item, Kind};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub id: u32,
    pub source: String,
    pub title: String,
    /// On one line.
    pub body: String,
    /// Unix seconds.
    pub at: u64,
}

/// Newest first.
#[derive(Default)]
pub struct Notes(Vec<Note>);

/// What the cover lists: an app's notification that stays.
fn note(item: Item) -> Option<Note> {
    (item.kind == Kind::Notification && !item.transient).then(|| Note {
        id: item.id,
        source: item.source,
        title: item.title,
        body: item.body.split_whitespace().collect::<Vec<_>>().join(" "),
        at: item.at,
    })
}

impl Notes {
    pub fn list(&self) -> &[Note] {
        &self.0
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// What the daemon said; whether the list changed.
    pub fn apply(&mut self, event: Event) -> bool {
        match event {
            Event::Snapshot { items } => {
                self.0 = items.into_iter().filter_map(note).collect();
                true
            }
            // Sent again under its id, it is the newest again.
            Event::Added { item } => {
                let Some(new) = note(item) else {
                    return false;
                };
                self.0.retain(|n| n.id != new.id);
                self.0.insert(0, new);
                true
            }
            Event::Updated { item } => {
                let Some(new) = note(item) else {
                    return false;
                };
                let old = self.0.iter_mut().find(|n| n.id == new.id);
                old.map(|old| *old = new).is_some()
            }
            Event::Removed { ids } => {
                let before = self.0.len();
                self.0.retain(|n| !ids.contains(&n.id));
                self.0.len() != before
            }
            Event::Data { .. } => false,
        }
    }
}

/// How long ago `at` was at `now`, both in unix seconds.
pub fn ago(now: u64, at: u64) -> String {
    match now.saturating_sub(at) {
        0..60 => "now".into(),
        s @ 60..3600 => format!("{}m", s / 60),
        s @ 3600..86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: u32, title: &str) -> Item {
        let json = format!(
            r#"{{"id":{id},"kind":"notification","source":"Chat","title":"{title}","at":{id}}}"#
        );
        serde_json::from_str(&json).unwrap()
    }

    fn titles(notes: &Notes) -> Vec<&str> {
        notes.list().iter().map(|n| n.title.as_str()).collect()
    }

    #[test]
    fn the_list_follows_the_daemon_newest_first() {
        let mut notes = Notes::default();
        let items = vec![item(2, "two"), item(1, "one")];
        assert!(notes.apply(Event::Snapshot { items }));
        assert!(notes.apply(Event::Added {
            item: item(3, "three")
        }));
        assert_eq!(titles(&notes), ["three", "two", "one"]);
        // Sent again, one moves to the top; changed in place, it stays.
        assert!(notes.apply(Event::Added {
            item: item(1, "one again")
        }));
        assert!(notes.apply(Event::Updated {
            item: item(2, "two, read")
        }));
        assert_eq!(titles(&notes), ["one again", "three", "two, read"]);
        assert!(notes.apply(Event::Removed { ids: vec![3, 9] }));
        assert!(!notes.apply(Event::Removed { ids: vec![9] }));
        assert!(!notes.apply(Event::Updated {
            item: item(9, "gone")
        }));
        assert_eq!(titles(&notes), ["one again", "two, read"]);
        notes.clear();
        assert!(notes.list().is_empty());
    }

    #[test]
    fn only_notifications_that_stay_are_listed_with_their_body_on_one_line() {
        let mut notes = Notes::default();
        let shot = Item {
            kind: Kind::Screenshot,
            ..item(1, "shot")
        };
        let passing = Item {
            transient: true,
            ..item(2, "volume")
        };
        let said = Item {
            body: "first line\n  second\tline ".into(),
            ..item(3, "said")
        };
        assert!(!notes.apply(Event::Added { item: shot }));
        assert!(!notes.apply(Event::Added { item: passing }));
        assert!(notes.apply(Event::Added { item: said }));
        assert_eq!(notes.list().len(), 1);
        assert_eq!(notes.list()[0].body, "first line second line");
        assert_eq!(notes.list()[0].source, "Chat");
    }

    #[test]
    fn an_age_is_said_in_its_largest_unit() {
        assert_eq!(ago(130, 100), "now");
        assert_eq!(ago(100, 130), "now");
        assert_eq!(ago(100 + 45 * 60, 100), "45m");
        assert_eq!(ago(100 + 2 * 3600 + 5, 100), "2h");
        assert_eq!(ago(100 + 3 * 86_400, 100), "3d");
    }
}
