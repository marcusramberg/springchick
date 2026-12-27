//! What happens to notices, without the bus or the socket: each call says
//! what clients hear and what apps are told.

use std::collections::HashMap;

use crate::store::Store;
use crate::{Event, Item, Kind, Op, DEFAULT_ACTION};

/// Why a notification closed, as the specification numbers them.
pub const EXPIRED: u32 = 1;
pub const BY_USER: u32 = 2;
pub const BY_CALL: u32 = 3;

/// What an app hears on the bus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signal {
    /// Sent `to` one app, not to all: who has it can take the focus.
    Token {
        id: u32,
        token: String,
        to: String,
    },
    Action {
        id: u32,
        key: String,
    },
    Closed {
        id: u32,
        reason: u32,
    },
}

#[derive(Debug, Default, PartialEq)]
pub struct Out {
    pub events: Vec<Event>,
    pub signals: Vec<Signal>,
}

pub struct Notices {
    store: Store,
    /// Sent since the daemon started: their apps, by their names on the bus,
    /// can still hear.
    live: HashMap<u32, String>,
    /// The last id from before the daemon started.
    earlier: u32,
}

impl Notices {
    pub fn new(store: Store) -> Notices {
        let earlier = store.last_id();
        Notices {
            store,
            live: HashMap::new(),
            earlier,
        }
    }

    fn with_live(&self, mut item: Item) -> Item {
        item.live = self.live.contains_key(&item.id);
        item.earlier = item.id <= self.earlier;
        item
    }

    pub fn snapshot(&self) -> Event {
        Event::Snapshot {
            items: self
                .store
                .all()
                .into_iter()
                .map(|i| self.with_live(i))
                .collect(),
        }
    }

    /// The app `from` sent one, maybe to replace one of its own: the id it
    /// gets.
    pub fn notify(&mut self, mut item: Item, replaces: u32, from: &str) -> (u32, Out) {
        let mut out = Out::default();
        item.kind = Kind::Notification;
        if replaces != 0 && self.live.contains_key(&replaces) {
            item.id = replaces;
            if self.store.replace(&item) {
                self.live.insert(replaces, from.to_owned());
                // Under its old id, but news all the same: unread, announced.
                let item = self.store.get(replaces).map(|i| self.with_live(i));
                out.events.extend(item.map(|item| Event::Added { item }));
                return (replaces, out);
            }
        }
        item.read = false;
        self.store.insert(&mut item);
        let id = item.id;
        self.live.insert(id, from.to_owned());
        out.events.push(Event::Added {
            item: self.with_live(item),
        });
        let gone = self.store.prune();
        self.closed(gone, EXPIRED, &mut out);
        (id, out)
    }

    /// A client's own word. No app hears what becomes of it.
    pub fn say(&mut self, mut item: Item) -> Out {
        let mut out = Out::default();
        item.kind = Kind::Notification;
        item.read = false;
        self.store.insert(&mut item);
        out.events.push(Event::Added {
            item: self.with_live(item),
        });
        let gone = self.store.prune();
        self.closed(gone, EXPIRED, &mut out);
        out
    }

    /// A client kept something for later: a screenshot or a copy. Quiet:
    /// it comes in read. The same copy again moves to the top.
    pub fn add(
        &mut self,
        mut item: Item,
        parts: &[(String, Vec<u8>)],
        thumb: Option<&[u8]>,
    ) -> Out {
        let mut out = Out::default();
        if item.kind == Kind::Notification {
            return out;
        }
        let digest = digest(parts);
        if item.kind == Kind::Clip {
            if let Some(old) = self.store.same(Kind::Clip, digest) {
                let gone = self.store.remove(&[old]);
                self.closed(gone, BY_USER, &mut out);
            }
        }
        item.read = true;
        item.transient = false;
        item.thumb = thumb.is_some();
        self.store.insert(&mut item);
        self.store.set_data(item.id, parts, thumb, digest);
        out.events.push(Event::Added {
            item: self.with_live(item),
        });
        let gone = self.store.prune();
        self.closed(gone, EXPIRED, &mut out);
        out
    }

    pub fn data(&self, id: u32) -> Vec<(String, Vec<u8>)> {
        self.store.data(id)
    }

    pub fn thumbnail(&self, id: u32) -> Option<Vec<u8>> {
        self.store.thumbnail(id)
    }

    /// The app took it back. One the user opened and kept is no longer its
    /// to take: apps close theirs once their action ran.
    pub fn close(&mut self, id: u32) -> Out {
        let mut out = Out::default();
        let kept = id > self.earlier && !self.live.contains_key(&id);
        let gone = if kept {
            Vec::new()
        } else {
            self.store.remove(&[id])
        };
        if !gone.is_empty() {
            out.events.push(Event::Removed { ids: gone });
        }
        // Said even for one already gone, as apps wait for it.
        out.signals.push(Signal::Closed {
            id,
            reason: BY_CALL,
        });
        self.live.remove(&id);
        out
    }

    pub fn op(&mut self, op: Op) -> Out {
        let mut out = Out::default();
        match op {
            Op::Subscribe | Op::Add { .. } | Op::Get { .. } => {}
            Op::Say { item } => return self.say(*item),
            Op::Open {
                id,
                action,
                keep,
                token,
            } => {
                let Some(item) = self.store.get(id) else {
                    return out;
                };
                let Some(to) = self.live.get(&id).cloned() else {
                    // Its app can't hear any more: opening it reads it.
                    return self.op(Op::Read { ids: vec![id] });
                };
                let key = action.unwrap_or_else(|| DEFAULT_ACTION.into());
                if item.actions.iter().any(|(k, _)| *k == key) {
                    let token = token.map(|token| Signal::Token { id, token, to });
                    out.signals.extend(token);
                    out.signals.push(Signal::Action { id, key });
                }
                if keep {
                    self.live.remove(&id);
                    out.signals.push(Signal::Closed {
                        id,
                        reason: BY_USER,
                    });
                    self.store.mark_read(&[id]);
                    out.events
                        .extend(self.store.get(id).map(|item| Event::Updated {
                            item: self.with_live(item),
                        }));
                    return out;
                }
                let gone = self.store.remove(&[id]);
                self.closed(gone, BY_USER, &mut out);
            }
            Op::Dismiss { ids } => {
                let gone = self.store.remove(&ids);
                self.closed(gone, BY_USER, &mut out);
            }
            Op::Read { ids } => {
                for id in self.store.mark_read(&ids) {
                    if let Some(item) = self.store.get(id) {
                        out.events.push(Event::Updated {
                            item: self.with_live(item),
                        });
                    }
                }
            }
            Op::Clear => {
                let gone = self.store.clear();
                self.closed(gone, BY_USER, &mut out);
            }
        }
        out
    }

    fn closed(&mut self, gone: Vec<u32>, reason: u32, out: &mut Out) {
        if gone.is_empty() {
            return;
        }
        for &id in &gone {
            if self.live.remove(&id).is_some() {
                out.signals.push(Signal::Closed { id, reason });
            }
        }
        out.events.push(Event::Removed { ids: gone });
    }
}

/// FNV-1a over each type and its bytes, in type order whatever order they came.
fn digest(parts: &[(String, Vec<u8>)]) -> u64 {
    let mut sorted: Vec<_> = parts.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (mime, bytes) in sorted {
        for b in mime
            .bytes()
            .chain([0])
            .chain(bytes.iter().copied())
            .chain([0])
        {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::note;

    const APP: &str = ":1.7";

    fn added(out: &Out) -> &Item {
        match &out.events[0] {
            Event::Added { item } => item,
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn a_new_one_is_added_live() {
        let mut n = Notices::new(Store::memory());
        let (id, out) = n.notify(note("a"), 0, APP);
        assert_eq!(id, 1);
        assert!(added(&out).live);
        assert!(out.signals.is_empty());
    }

    #[test]
    fn a_replacement_keeps_its_id_and_is_announced_unread() {
        let mut n = Notices::new(Store::memory());
        let (id, _) = n.notify(note("a"), 0, APP);
        n.op(Op::Read { ids: vec![id] });
        let mut b = note("b");
        b.at = 9;
        let (again, out) = n.notify(b, id, APP);
        assert_eq!(again, id);
        assert_eq!(out.events.len(), 1);
        let item = added(&out);
        assert_eq!((item.id, item.title.as_str(), item.at), (id, "b", 9));
        assert!(!item.read && item.live);
        assert!(out.signals.is_empty());
    }

    #[test]
    fn replacing_one_from_an_earlier_session_adds_a_new_one() {
        let mut n = Notices::new(Store::memory());
        let (id, _) = n.notify(note("a"), 0, APP);
        n.live.clear();
        let (new, out) = n.notify(note("b"), id, APP);
        assert_ne!(new, id);
        assert_eq!(added(&out).title, "b");
    }

    #[test]
    fn opening_runs_the_default_action_and_closes_it() {
        let mut n = Notices::new(Store::memory());
        let (id, _) = n.notify(note("a"), 0, APP);
        let out = n.op(Op::Open {
            id,
            action: None,
            keep: false,
            token: None,
        });
        assert_eq!(
            out.signals,
            [
                Signal::Action {
                    id,
                    key: "default".into()
                },
                Signal::Closed {
                    id,
                    reason: BY_USER
                }
            ]
        );
        assert_eq!(out.events, [Event::Removed { ids: vec![id] }]);
    }

    #[test]
    fn an_action_comes_just_after_the_token_of_the_press_that_ran_it() {
        let mut n = Notices::new(Store::memory());
        let (id, _) = n.notify(note("a"), 0, APP);
        let out = n.op(Op::Open {
            id,
            action: None,
            keep: true,
            token: Some("pressed".into()),
        });
        assert_eq!(
            out.signals[..2],
            [
                Signal::Token {
                    id,
                    token: "pressed".into(),
                    to: APP.into()
                },
                Signal::Action {
                    id,
                    key: "default".into()
                }
            ]
        );
    }

    #[test]
    fn a_token_goes_to_the_app_that_sent_the_notice_last() {
        let mut n = Notices::new(Store::memory());
        let (id, _) = n.notify(note("a"), 0, APP);
        n.notify(note("again, on a new connection"), id, ":1.8");
        let out = n.op(Op::Open {
            id,
            action: None,
            keep: true,
            token: Some("pressed".into()),
        });
        let theirs = |s: &Signal| matches!(s, Signal::Token { to, .. } if to == ":1.8");
        assert!(theirs(&out.signals[0]), "{:?}", out.signals);
    }

    #[test]
    fn an_action_it_never_offered_is_not_sent() {
        let mut n = Notices::new(Store::memory());
        let (id, _) = n.notify(note("a"), 0, APP);
        let out = n.op(Op::Open {
            id,
            action: Some("reply".into()),
            keep: false,
            token: Some("pressed".into()),
        });
        assert_eq!(
            out.signals,
            [Signal::Closed {
                id,
                reason: BY_USER
            }]
        );
    }

    #[test]
    fn one_from_an_earlier_session_is_only_read_when_opened() {
        let mut n = Notices::new(Store::memory());
        let (id, _) = n.notify(note("a"), 0, APP);
        n.live.clear();
        let out = n.op(Op::Open {
            id,
            action: None,
            keep: false,
            token: None,
        });
        assert!(out.signals.is_empty());
        let Event::Updated { item } = &out.events[0] else {
            panic!("{out:?}")
        };
        assert!(item.read && !item.live);
    }

    #[test]
    fn opening_with_keep_runs_it_and_keeps_it_read() {
        let mut n = Notices::new(Store::memory());
        let (id, _) = n.notify(note("a"), 0, APP);
        let out = n.op(Op::Open {
            id,
            action: None,
            keep: true,
            token: None,
        });
        assert_eq!(out.signals.len(), 2);
        let Event::Updated { item } = &out.events[0] else {
            panic!("{out:?}")
        };
        assert!(item.read && !item.live && !item.earlier);
    }

    #[test]
    fn one_kept_stays_when_its_app_closes_it() {
        let mut n = Notices::new(Store::memory());
        let (id, _) = n.notify(note("a"), 0, APP);
        n.op(Op::Open {
            id,
            action: None,
            keep: true,
            token: None,
        });
        let out = n.close(id);
        assert!(out.events.is_empty());
        assert_eq!(
            out.signals,
            [Signal::Closed {
                id,
                reason: BY_CALL
            }]
        );
        assert!(n.store.get(id).is_some());
    }

    #[test]
    fn an_app_takes_back_its_own_live_or_earlier() {
        let mut store = Store::memory();
        store.insert(&mut note("old"));
        let mut n = Notices::new(store);
        let (new, _) = n.notify(note("new"), 0, APP);
        assert_eq!(n.close(1).events, [Event::Removed { ids: vec![1] }]);
        assert_eq!(n.close(new).events, [Event::Removed { ids: vec![new] }]);
    }

    #[test]
    fn a_replacement_comes_first_in_the_snapshot() {
        let mut n = Notices::new(Store::memory());
        let (a, _) = n.notify(note("a"), 0, APP);
        n.notify(note("b"), 0, APP);
        n.notify(note("a again"), a, APP);
        let Event::Snapshot { items } = n.snapshot() else {
            panic!()
        };
        let titles: Vec<_> = items.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, ["a again", "b"]);
    }

    #[test]
    fn what_was_there_at_start_is_earlier() {
        let mut store = Store::memory();
        store.insert(&mut note("old"));
        let mut n = Notices::new(store);
        n.notify(note("new"), 0, APP);
        let Event::Snapshot { items } = n.snapshot() else {
            panic!()
        };
        let earlier: Vec<_> = items
            .iter()
            .map(|i| (i.title.as_str(), i.earlier))
            .collect();
        assert_eq!(earlier, [("new", false), ("old", true)]);
    }

    fn clip(text: &str) -> (Item, Vec<(String, Vec<u8>)>) {
        let mut item = note(text);
        item.kind = Kind::Clip;
        item.source = "clipboard".into();
        (item, vec![("text/plain".into(), text.as_bytes().to_vec())])
    }

    #[test]
    fn a_clients_word_is_announced_unread_and_owned_by_no_app() {
        let mut n = Notices::new(Store::memory());
        let out = n.op(Op::Say {
            item: Box::new(note("detached")),
        });
        let item = added(&out);
        assert!(!item.read && !item.live);
        assert_eq!(item.kind, Kind::Notification);
        assert!(n.op(Op::Dismiss { ids: vec![item.id] }).signals.is_empty());
    }

    #[test]
    fn a_copy_comes_in_quiet_and_read() {
        let mut n = Notices::new(Store::memory());
        let (item, parts) = clip("hello");
        let out = n.add(item, &parts, None);
        let item = added(&out);
        assert!(item.read && !item.live);
        assert_eq!(n.data(item.id), parts);
        assert!(out.signals.is_empty());
    }

    #[test]
    fn the_same_copy_again_moves_to_the_top() {
        let mut n = Notices::new(Store::memory());
        let (a, pa) = clip("a");
        let (b, pb) = clip("b");
        n.add(a.clone(), &pa, None);
        n.add(b, &pb, None);
        let out = n.add(a, &pa, None);
        assert_eq!(out.events[0], Event::Removed { ids: vec![1] });
        assert!(out.signals.is_empty());
        let Event::Snapshot { items } = n.snapshot() else {
            panic!()
        };
        let titles: Vec<_> = items.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(titles, ["a", "b"]);
    }

    #[test]
    fn a_screenshot_keeps_its_thumbnail() {
        let mut n = Notices::new(Store::memory());
        let mut shot = note("Screenshot");
        shot.kind = Kind::Screenshot;
        let out = n.add(
            shot,
            &[("image/png".into(), b"full".to_vec())],
            Some(b"small"),
        );
        let item = added(&out);
        assert!(item.thumb);
        assert_eq!(n.thumbnail(item.id), Some(b"small".to_vec()));
    }

    #[test]
    fn the_digest_ignores_the_order_of_types() {
        let a = vec![("a".to_string(), vec![1]), ("b".to_string(), vec![2])];
        let b = vec![("b".to_string(), vec![2]), ("a".to_string(), vec![1])];
        assert_eq!(digest(&a), digest(&b));
        assert_ne!(digest(&a), digest(&[("a".to_string(), vec![2])]));
    }

    #[test]
    fn dismissing_tells_only_live_apps() {
        let mut n = Notices::new(Store::memory());
        let (old, _) = n.notify(note("old"), 0, APP);
        n.live.clear();
        let (new, _) = n.notify(note("new"), 0, APP);
        let out = n.op(Op::Dismiss {
            ids: vec![old, new],
        });
        assert_eq!(
            out.signals,
            [Signal::Closed {
                id: new,
                reason: BY_USER
            }]
        );
        assert_eq!(
            out.events,
            [Event::Removed {
                ids: vec![old, new]
            }]
        );
    }

    #[test]
    fn an_app_closing_one_is_told_even_if_it_was_gone() {
        let mut n = Notices::new(Store::memory());
        let out = n.close(9);
        assert!(out.events.is_empty());
        assert_eq!(
            out.signals,
            [Signal::Closed {
                id: 9,
                reason: BY_CALL
            }]
        );
    }

    #[test]
    fn reading_twice_says_it_once() {
        let mut n = Notices::new(Store::memory());
        let (id, _) = n.notify(note("a"), 0, APP);
        assert_eq!(n.op(Op::Read { ids: vec![id] }).events.len(), 1);
        assert!(n.op(Op::Read { ids: vec![id] }).events.is_empty());
    }
}
