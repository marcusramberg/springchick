//! Providers: tools that add rows to the launcher. What they send is made
//! safe to show and merged under the built-in rows, and each one is asked
//! once the field has rested. No IO and no clock of its own: the caller passes
//! the time in milliseconds.

use std::borrow::Cow;

use sc_controls_model::manifest::GROUP;
use sc_controls_model::tool::clean;

use crate::{is_own_group, Found, Kind, Provided, Row, Target, PROVIDED, PROVIDED_ALL};

/// A provider's answer is waited for this long, in ms; rows that come later
/// are dropped.
pub const WINDOW: u64 = 2000;
/// Providers are asked this long after the last edit, in ms.
pub const DEBOUNCE: u64 = 150;
/// The most characters of a row's name.
pub const NAME: usize = 80;
/// The most characters of the text at the end of a row.
pub const META: usize = 60;
/// The most characters of a row's verb.
pub const VERB: usize = 16;
/// The most characters of a row's note.
pub const NOTE: usize = 160;
/// What Enter does on a row that doesn't say.
pub const VERB_DEFAULT: &str = "run";

/// `rows` made safe to show, without the ones that have no name, and at most
/// `limit` of them. The ids are the tool's own and stay as they came.
pub fn cleaned(rows: Vec<Found>, limit: usize) -> Vec<Found> {
    let kept = |text: Option<String>, max| text.map(|t| clean(&t, max)).filter(|t| !t.is_empty());
    rows.into_iter()
        .filter_map(|f| {
            let name = clean(&f.name, NAME);
            (!name.is_empty()).then(|| Found {
                id: f.id,
                name,
                meta: kept(f.meta, META),
                verb: kept(f.verb, VERB).or_else(|| Some(VERB_DEFAULT.into())),
                note: kept(f.note, NOTE),
                confirm: f.confirm,
            })
        })
        .take(limit)
        .collect()
}

/// The label over a provider's rows: its `group`, else its `short` name, else
/// its `id`, the first that is no group of the omnibar's own and not one of
/// `taken`, the labels other providers have.
pub fn label(group: &str, short: &str, id: &str, taken: &[String]) -> String {
    let short: String = short.to_lowercase().chars().take(GROUP).collect();
    let free = |l: &&str| !l.is_empty() && !is_own_group(l) && !taken.iter().any(|t| t == l);
    let label = [group, short.as_str()].into_iter().find(free);
    label.unwrap_or(id).to_string()
}

/// The providers' rows for the trimmed `text`, in the providers' order: each
/// adds at most [`PROVIDED`], all together at most [`PROVIDED_ALL`], and the
/// later ones lose.
pub(crate) fn rows(provided: &[Provided], text: &str) -> Vec<Row> {
    let text = text.trim();
    let mut room = PROVIDED_ALL;
    let mut found = Vec::new();
    if text.is_empty() {
        return found;
    }
    for p in provided.iter().filter(|p| p.text == text) {
        let rows = p.rows.iter().take(PROVIDED.min(room));
        room -= rows.len();
        for f in rows {
            found.push(Row {
                kind: Kind::Provided,
                group: p.group.clone(),
                name: f.name.clone(),
                meta: f.meta.clone().unwrap_or_default(),
                hits: sc_catalog::matches(text, &f.name).map_or_else(Vec::new, |m| m.hits),
                verb: Cow::Owned(f.verb.clone().unwrap_or_else(|| VERB_DEFAULT.into())),
                target: Target::Provider {
                    tool: p.tool.clone(),
                    id: f.id.clone(),
                },
                unread: false,
                score: 0.0,
            });
        }
    }
    found
}

/// What to send a provider. An empty `text` and a `limit` of 0 tell the tool
/// to stop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub seq: u64,
    pub text: String,
    pub limit: usize,
}

/// The query a provider's rows are being waited for.
#[derive(Debug)]
struct Live {
    seq: u64,
    text: String,
    /// When it was sent, or when a lot said another was coming, in ms.
    since: u64,
}

/// When one provider is asked, and which of its answers still count.
#[derive(Debug)]
pub struct Asking {
    min: usize,
    /// The text the field asks, when it is long enough.
    wanted: Option<String>,
    seq: u64,
    /// When the query for `wanted` is sent.
    due: Option<u64>,
    /// A query was sent and the tool has not been told to stop.
    sent: bool,
    /// The tool is to be told to stop now.
    stop: bool,
    live: Option<Live>,
    refused: bool,
}

impl Asking {
    /// For a provider that is sent no query shorter than `min` characters.
    pub fn new(min: usize) -> Asking {
        Asking {
            min: min.max(1),
            wanted: None,
            seq: 0,
            due: None,
            sent: false,
            stop: false,
            live: None,
            refused: false,
        }
    }

    /// The field asks `text`, trimmed: `None` with nothing to ask, as when the
    /// sheet closed, the mode changed or the field emptied.
    pub fn edited(&mut self, text: Option<&str>, now: u64) {
        let wanted = text
            .filter(|t| t.chars().count() >= self.min)
            .map(str::to_owned);
        if self.refused || wanted == self.wanted {
            return;
        }
        self.live = None;
        self.due = wanted.is_some().then_some(now + DEBOUNCE);
        // A query for the new text takes the old one's place.
        self.stop = wanted.is_none() && self.sent;
        self.wanted = wanted;
    }

    /// What to send now, if anything. Each query is handed out once.
    pub fn due(&mut self, now: u64) -> Option<Query> {
        if self.refused {
            return None;
        }
        if self.stop {
            self.stop = false;
            self.sent = false;
            self.seq += 1;
            return Some(Query {
                seq: self.seq,
                text: String::new(),
                limit: 0,
            });
        }
        let text = self.wanted.clone()?;
        if self.due? > now {
            return None;
        }
        self.due = None;
        self.sent = true;
        self.seq += 1;
        self.live = Some(Live {
            seq: self.seq,
            text: text.clone(),
            since: now,
        });
        Some(Query {
            seq: self.seq,
            text,
            limit: PROVIDED,
        })
    }

    /// How long until [`Self::due`] has something, in ms; `None` while it has
    /// nothing coming.
    pub fn wait(&self, now: u64) -> Option<u64> {
        if self.refused {
            None
        } else if self.stop {
            Some(0)
        } else {
            self.due.map(|at| at.saturating_sub(now))
        }
    }

    /// Whether rows for `seq` that arrive now are to be shown. `more` says the
    /// tool has another lot coming, which is waited for as the first was.
    pub fn answered(&mut self, seq: u64, more: bool, now: u64) -> bool {
        let Some(live) = self.live.as_mut().filter(|l| l.seq == seq) else {
            return false;
        };
        if now.saturating_sub(live.since) > WINDOW {
            return false;
        }
        if more {
            live.since = now;
        }
        true
    }

    /// The text of the query whose rows count.
    pub fn text(&self) -> Option<&str> {
        self.live.as_ref().map(|l| l.text.as_str())
    }

    /// The link to the tool went: what it was asked is asked again when it is
    /// back.
    pub fn lost(&mut self, now: u64) {
        if self.refused {
            return;
        }
        self.live = None;
        self.sent = false;
        self.stop = false;
        self.due = self.wanted.is_some().then_some(now + DEBOUNCE);
    }

    /// The tool said it has no such method: it is not asked again.
    pub fn refused(&mut self) {
        *self = Asking {
            refused: true,
            ..Asking::new(self.min)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(id: &str, name: &str) -> Found {
        Found {
            id: id.into(),
            name: name.into(),
            meta: None,
            verb: None,
            note: None,
            confirm: false,
        }
    }

    #[test]
    fn cleaning_takes_out_what_is_unsafe_and_cuts_to_what_the_list_keeps() {
        let long = |n| "x".repeat(n);
        let rows = cleaned(
            vec![Found {
                id: " odd\u{7}id ".into(),
                name: format!("A\u{202E}B\u{7}{}", long(100)),
                meta: Some(long(100)),
                verb: Some(long(30)),
                note: Some(long(300)),
                confirm: true,
            }],
            3,
        );
        let f = &rows[0];
        assert_eq!(f.id, " odd\u{7}id ");
        assert_eq!(f.name, format!("AB{}", long(78)));
        assert_eq!(f.meta, Some(long(META)));
        assert_eq!(f.verb, Some(long(VERB)));
        assert_eq!(f.note, Some(long(NOTE)));
        assert!(f.confirm);
    }

    #[test]
    fn cleaning_drops_nameless_rows_and_empties_and_says_run_when_there_is_no_verb() {
        let mut empty = found("1", "\u{7} \u{202E}");
        empty.meta = Some("x".into());
        let mut bare = found("2", "Firefox");
        bare.meta = Some(" \u{7}".into());
        bare.note = Some(String::new());
        bare.verb = Some("\u{202E}".into());
        let rows = cleaned(vec![empty, bare, found("3", "Other")], 10);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "2");
        assert_eq!((&rows[0].meta, &rows[0].note), (&None, &None));
        assert_eq!(rows[0].verb.as_deref(), Some("run"));
        assert_eq!(rows[1].verb.as_deref(), Some("run"));
    }

    #[test]
    fn cleaning_cuts_to_the_limit_after_the_nameless_are_gone() {
        let rows = cleaned(vec![found("0", ""), found("1", "a"), found("2", "b")], 1);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "1");
    }

    #[test]
    fn a_label_is_the_group_unless_the_omnibar_has_it() {
        let none: Vec<String> = Vec::new();
        assert_eq!(label("packages", "Store", "org.x.store", &none), "packages");
        for own in [
            "apps", "recent", "web", "windows", "spaces", "modes", "actions", "names", "notices",
            "sessions", "hosts",
        ] {
            assert_eq!(label(own, "Store", "org.x.store", &none), "store", "{own}");
        }
        assert_eq!(label("apps", "Apps", "org.x.store", &none), "org.x.store");
        assert_eq!(label("", "", "org.x.store", &none), "org.x.store");
    }

    #[test]
    fn a_label_another_provider_has_gives_way_the_same_way() {
        let taken = vec!["packages".to_string(), "store".to_string()];
        assert_eq!(
            label("packages", "Store", "org.x.store", &taken),
            "org.x.store"
        );
        let taken = vec!["packages".to_string()];
        assert_eq!(label("packages", "Store", "org.x.store", &taken), "store");
        let all = vec!["packages".into(), "store".into(), "org.x.store".into()];
        assert_eq!(
            label("packages", "Store", "org.x.store", &all),
            "org.x.store"
        );
    }

    #[test]
    fn a_short_name_is_cut_to_sixteen_characters() {
        let name = "A very long tool name";
        assert_eq!(label("apps", name, "org.x", &[]), "a very long tool");
    }

    #[test]
    fn every_group_of_the_omnibar_is_its_own_and_so_is_recent() {
        assert!(is_own_group("recent"));
        assert!(Kind::ALL.iter().all(|k| is_own_group(k.group())));
        assert!(!is_own_group("packages"));
    }

    fn asked(text: &str) -> Query {
        Query {
            seq: 1,
            text: text.into(),
            limit: PROVIDED,
        }
    }

    #[test]
    fn a_query_is_due_a_debounce_after_the_edit_and_handed_out_once() {
        let mut a = Asking::new(2);
        a.edited(Some("fire"), 1000);
        assert_eq!(a.due(1000), None);
        assert_eq!(a.due(1000 + DEBOUNCE - 1), None);
        assert_eq!(a.due(1000 + DEBOUNCE), Some(asked("fire")));
        assert_eq!(a.due(1000 + DEBOUNCE), None);
        assert_eq!(a.due(9000), None);
    }

    #[test]
    fn an_edit_restarts_the_wait() {
        let mut a = Asking::new(1);
        a.edited(Some("fi"), 0);
        a.edited(Some("fir"), 100);
        assert_eq!(a.due(DEBOUNCE), None);
        assert_eq!(a.due(100 + DEBOUNCE), Some(asked("fir")));
    }

    #[test]
    fn a_text_shorter_than_the_least_asks_nothing() {
        let mut a = Asking::new(3);
        a.edited(Some("fi"), 0);
        assert_eq!(a.due(5000), None);
        assert_eq!(a.wait(0), None);
        let mut a = Asking::new(0);
        a.edited(Some("f"), 0);
        assert_eq!(a.due(DEBOUNCE), Some(asked("f")));
        let mut a = Asking::new(2);
        a.edited(Some("éé"), 0);
        assert_eq!(a.due(DEBOUNCE), Some(asked("éé")));
    }

    #[test]
    fn the_same_text_again_asks_nothing_new_and_the_live_query_still_counts() {
        let mut a = Asking::new(1);
        a.edited(Some("fire"), 0);
        a.due(DEBOUNCE);
        a.edited(Some("fire"), 500);
        assert_eq!(a.due(5000), None);
        assert!(a.answered(1, false, 600));
        assert_eq!(a.text(), Some("fire"));
    }

    #[test]
    fn rows_for_a_stale_query_are_refused() {
        let mut a = Asking::new(1);
        a.edited(Some("fire"), 0);
        a.due(DEBOUNCE);
        assert!(!a.answered(2, false, 200));
        assert!(!a.answered(0, false, 200));
        // The field moved on before the new query went out.
        a.edited(Some("fires"), 300);
        assert!(!a.answered(1, false, 310));
        assert_eq!(a.text(), None);
        a.due(300 + DEBOUNCE);
        assert!(!a.answered(1, false, 500));
        assert!(a.answered(2, false, 500));
    }

    #[test]
    fn an_answer_is_waited_for_two_seconds() {
        let mut a = Asking::new(1);
        a.edited(Some("fire"), 0);
        a.due(DEBOUNCE);
        assert!(!a.answered(1, false, DEBOUNCE + WINDOW + 1));
        assert!(a.answered(1, false, DEBOUNCE + WINDOW));
        // Another lot without `more` does not extend it.
        assert!(a.answered(1, false, DEBOUNCE + WINDOW));
        assert!(!a.answered(1, false, DEBOUNCE + WINDOW + 1));
    }

    #[test]
    fn a_lot_with_more_keeps_the_wait_open_for_another_two_seconds() {
        let mut a = Asking::new(1);
        a.edited(Some("fire"), 0);
        a.due(DEBOUNCE);
        assert!(a.answered(1, true, 1500));
        assert!(a.answered(1, true, 1500 + WINDOW));
        assert!(a.answered(1, false, 1500 + 2 * WINDOW));
        assert!(!a.answered(1, false, 1500 + 2 * WINDOW + 1));
    }

    #[test]
    fn closing_stops_the_tool_at_once_and_once() {
        let mut a = Asking::new(1);
        a.edited(Some("fire"), 0);
        a.due(DEBOUNCE);
        a.edited(None, 400);
        assert_eq!(a.wait(400), Some(0));
        assert!(!a.answered(1, false, 410));
        let stop = Query {
            seq: 2,
            text: String::new(),
            limit: 0,
        };
        assert_eq!(a.due(400), Some(stop));
        assert_eq!(a.due(400), None);
        assert_eq!(a.wait(400), None);
        a.edited(None, 500);
        assert_eq!(a.due(500), None);
    }

    #[test]
    fn closing_with_nothing_sent_stops_nothing() {
        let mut a = Asking::new(1);
        a.edited(Some("fire"), 0);
        a.edited(None, 50);
        assert_eq!(a.due(5000), None);
        assert_eq!(a.wait(50), None);
    }

    #[test]
    fn a_new_query_takes_the_place_of_a_stop_not_yet_sent() {
        let mut a = Asking::new(2);
        a.edited(Some("fire"), 0);
        a.due(DEBOUNCE);
        a.edited(Some("f"), 300);
        a.edited(Some("fox"), 310);
        assert_eq!(a.wait(310), Some(DEBOUNCE));
        let q = a.due(310 + DEBOUNCE).unwrap();
        assert_eq!((q.seq, q.text.as_str()), (2, "fox"));
    }

    #[test]
    fn the_sequence_only_goes_up_across_queries_and_stops() {
        let mut a = Asking::new(1);
        let mut seqs = Vec::new();
        for (i, text) in [Some("a"), None, Some("b"), Some("bc"), None]
            .into_iter()
            .enumerate()
        {
            let now = i as u64 * 1000;
            a.edited(text, now);
            seqs.extend(a.due(now + DEBOUNCE).map(|q| q.seq));
        }
        assert_eq!(seqs, [1, 2, 3, 4, 5]);
    }

    #[test]
    fn a_lost_link_asks_again_after_the_debounce() {
        let mut a = Asking::new(1);
        a.edited(Some("fire"), 0);
        a.due(DEBOUNCE);
        a.lost(1000);
        assert!(!a.answered(1, false, 1010));
        assert_eq!(a.due(1000), None);
        assert_eq!(a.wait(1000), Some(DEBOUNCE));
        assert_eq!(a.due(1000 + DEBOUNCE).unwrap().seq, 2);
    }

    #[test]
    fn a_lost_link_has_nothing_to_stop() {
        let mut a = Asking::new(1);
        a.edited(Some("fire"), 0);
        a.due(DEBOUNCE);
        a.edited(None, 400);
        a.lost(410);
        assert_eq!(a.due(410), None);
        assert_eq!(a.wait(410), None);
        a.edited(Some("fire"), 500);
        assert_eq!(a.due(500 + DEBOUNCE).unwrap().seq, 2);
    }

    #[test]
    fn a_refused_method_ends_everything() {
        let mut a = Asking::new(1);
        a.edited(Some("fire"), 0);
        a.due(DEBOUNCE);
        a.refused();
        assert!(!a.answered(1, false, 200));
        a.edited(Some("firefox"), 300);
        assert_eq!(a.due(5000), None);
        assert_eq!(a.wait(300), None);
        a.edited(None, 400);
        assert_eq!(a.due(400), None);
        a.lost(500);
        assert_eq!(a.due(5000), None);
        assert_eq!(a.text(), None);
    }

    #[test]
    fn the_wait_is_nothing_or_what_is_left() {
        let mut a = Asking::new(1);
        assert_eq!(a.wait(0), None);
        a.edited(Some("fire"), 1000);
        assert_eq!(a.wait(1000), Some(DEBOUNCE));
        assert_eq!(a.wait(1100), Some(DEBOUNCE - 100));
        assert_eq!(a.wait(1000 + DEBOUNCE), Some(0));
        assert_eq!(a.wait(9000), Some(0));
        a.due(9000);
        assert_eq!(a.wait(9000), None);
    }
}
