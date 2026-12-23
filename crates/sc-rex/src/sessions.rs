//! The sessions attached on a desktop, kept from what their watches tell
//! and what is asked of them there. Pure: [`Sessions::transition`] takes
//! what happened and gives what to do about it, in windows and in asks to
//! the watches.
//!
//! It takes one thing at a time, and the one order it counts on is that
//! what a watch tells is taken in the order the watch told it. A session
//! is attached from [`Event::Attach`], or from a block here moving into it,
//! until its last window here is gone ([`Event::Closed`]).

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::link::{self, Link};
use crate::verbs::Went;
use crate::view::{Block, Kind};
use crate::watch::Seen;

/// The host of a session on this machine.
pub const HERE: &str = "here";

/// What a block is called until its server says.
const SHELL: &str = "shell";
const PAGE: &str = "page";

/// A window, as the desktop names it.
pub type Window = usize;

/// A block by its server's endpoint and its id.
type Key = (String, String);

/// A session with blocks open here, or on their way.
#[derive(Clone, Debug, PartialEq)]
pub struct Attached {
    pub name: String,
    pub host: String,
    pub endpoint: String,
    /// The blocks shown, terminals and web pages, in the session's order.
    pub blocks: Vec<Block>,
    /// Other clients attached to it, as its watch told last.
    pub others: Vec<String>,
    /// Its server said it is gone, or it was detached: its windows are
    /// closing.
    pub ended: bool,
    /// Labels asked for here that the watch has not yet sent: until then it
    /// may still tell the old one.
    pub labelling: u32,
}

/// A change to where a block is in its session's splits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Arrange {
    /// Stacked directly under `above`: a split in the vertical direction.
    Under { block: String, above: String },
    /// Out of the splits it is in, into a window of its own.
    Out(String),
    /// The two swap places.
    Swap { block: String, other: String },
    /// The blocks' windows go in this order among the session's windows.
    Order(Vec<String>),
}

/// What a watch is asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// The sessions to follow, and no other.
    Follow(Vec<String>),
    /// Name the session; empty gives back the server's own label.
    Label { session: String, label: String },
    /// Move the block's window into session `to`, or into a new session.
    Move {
        session: String,
        block: String,
        to: Option<String>,
    },
    /// End the session for every client.
    End(String),
    /// Arrange a block of the session as it was arranged here.
    Arrange { session: String, how: Arrange },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    /// What was asked for happened.
    Done(String),
    /// It did not, or nobody asked.
    News(String),
}

#[derive(Debug)]
pub enum Event {
    /// Open the session's blocks that aren't open yet; `show` goes to them.
    Attach {
        id: String,
        about: Attached,
        show: bool,
    },
    /// Go to an attached session; its blocks still coming map as usual.
    Show(String),
    /// A watch was started for the server, at `clock` by the wall.
    Watching { endpoint: String, clock: String },
    /// The server answered a beat, this fast.
    Heard {
        endpoint: String,
        rtt: Duration,
        clock: String,
    },
    /// The followed sessions as the server has them.
    Seen { endpoint: String, seen: Seen },
    /// The label asked for the session went to its server, or failed to.
    Labelled { endpoint: String, session: String },
    /// The session asked to end did, or why not.
    Ended {
        session: String,
        how: Result<(), String>,
    },
    /// The session had no window left, and its watch ended it.
    Emptied(String),
    /// Where the block asked to move went, or why it stayed.
    Moved {
        endpoint: String,
        block: String,
        went: Result<Went, String>,
    },
    /// The server made the blocks of one kind, asked for here, in the
    /// session.
    Made {
        session: String,
        blocks: Vec<String>,
        kind: Kind,
    },
    /// Name the session as its workspace was named here.
    Relabel { session: String, label: String },
    /// A block of the session was stacked, pulled out or swapped here.
    Arrange { session: String, how: Arrange },
    /// End the session for every client.
    End(String),
    /// A window of the session is closed here by hand.
    Closing(String),
    /// The block's window in the session, here or on its way, is gone.
    Closed { session: String, block: String },
    /// Take a remote session out of the stack.
    Detach(String),
    /// Move the block into session `to`, or a new one; its window goes
    /// beside `beside`.
    Move {
        session: String,
        block: String,
        to: Option<String>,
        beside: Option<Window>,
    },
    /// The watch is gone, and never took the ask.
    Unsent { endpoint: String, ask: Ask },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Start a watch for the server, and say [`Event::Watching`].
    Watch(String),
    /// Drop the server's watch.
    Unwatch(String),
    Ask {
        endpoint: String,
        ask: Ask,
    },
    Say(Said),
    /// Open a window on the block, unless one is here or on its way: beside
    /// the focused window with `beside`, else where the session has it.
    Open {
        session: String,
        block: String,
        beside: bool,
    },
    /// Go to the session's windows.
    Show(String),
    /// Go to where the session's windows will land.
    Land(String),
    /// Close the session's windows.
    Close(String),
    /// The search's answer no longer holds the session.
    Forget(String),
    /// The block is session `to`'s now: its window, here or on its way,
    /// goes to that session's workspace, which is `name` when new.
    Rehome {
        endpoint: String,
        block: String,
        to: String,
        name: String,
        beside: Option<Window>,
        follow: bool,
    },
    /// The block's window refuses.
    Shake {
        endpoint: String,
        block: String,
    },
    /// The blocks' places in their columns' stacks changed on the server:
    /// each window goes under the one of the block it now names, or out
    /// of its stack.
    Stack {
        session: String,
        blocks: Vec<String>,
    },
    /// A web page's block is no longer in its session, closed or taken out
    /// of every window there: its window, here or on its way, closes.
    Shut {
        session: String,
        block: String,
    },
    /// The session's workspace takes its server's label.
    Rename {
        session: String,
        label: String,
    },
}

/// A block asked to move, until its watch answers.
#[derive(Debug)]
struct Moving {
    from: String,
    host: String,
    beside: Option<Window>,
}

/// A server's watch: what it was asked to follow, and when it last
/// answered, by the wall's clock too.
#[derive(Debug)]
struct Watched {
    asked: Vec<String>,
    heard: Instant,
    clock: String,
    rtt: Duration,
}

#[derive(Debug, Default)]
pub struct Sessions {
    /// By session id.
    attached: HashMap<String, Attached>,
    /// By endpoint.
    watches: HashMap<String, Watched>,
    /// Blocks asked to move to another session.
    moving: HashMap<Key, Moving>,
    /// Blocks back on start, by session, whose windows map without moving
    /// the screen.
    quiet: HashSet<(String, String)>,
    /// Blocks made elsewhere, whose windows take their place in the session
    /// without moving the view or the focus: which block made them, and so
    /// whether the user is in it, is not known.
    aside: HashSet<(String, String)>,
    /// Web pages made from here, by session, that no view has shown yet: a
    /// view read before one was made does not say it is gone.
    unseen: HashSet<(String, String)>,
}

impl<'a> IntoIterator for &'a Sessions {
    type Item = (&'a String, &'a Attached);
    type IntoIter = std::collections::hash_map::Iter<'a, String, Attached>;

    fn into_iter(self) -> Self::IntoIter {
        self.attached.iter()
    }
}

/// The blocks in `seen` that aren't in `known`, in `seen`'s order.
fn unknown_blocks(known: &[Block], seen: Vec<Block>) -> Vec<Block> {
    seen.into_iter()
        .filter(|b| !known.iter().any(|k| k.id == b.id))
        .collect()
}

/// Whether a watch's `label` renames the session: none of ours is on its way.
fn takes_label(session: &Attached, endpoint: &str, label: &str) -> bool {
    session.endpoint == endpoint
        && session.labelling == 0
        && !label.is_empty()
        && label != session.name
}

fn sorted<V>(map: HashMap<String, V>) -> Vec<(String, V)> {
    let mut entries: Vec<(String, V)> = map.into_iter().collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}

impl Sessions {
    /// Takes `event` at `now`. `open` is the session and block of every
    /// block's window here or on its way, as they are when it is taken.
    pub fn transition(
        &mut self,
        event: Event,
        open: &[(String, String)],
        now: Instant,
    ) -> Vec<Effect> {
        let mut effects = self.take(event, open, now);
        effects.extend(self.follow());
        effects
    }

    fn take(&mut self, event: Event, open: &[(String, String)], now: Instant) -> Vec<Effect> {
        match event {
            Event::Attach { id, about, show } => self.attach(&id, about, show, open),
            Event::Show(id) => {
                self.quiet.retain(|(s, _)| *s != id);
                vec![Effect::Show(id)]
            }
            Event::Watching { endpoint, clock } => {
                let watch = Watched {
                    asked: Vec::new(),
                    heard: now,
                    clock,
                    rtt: Duration::ZERO,
                };
                self.watches.insert(endpoint, watch);
                Vec::new()
            }
            Event::Heard {
                endpoint,
                rtt,
                clock,
            } => {
                if let Some(watch) = self.watches.get_mut(&endpoint) {
                    (watch.heard, watch.rtt, watch.clock) = (now, rtt, clock);
                }
                Vec::new()
            }
            Event::Seen { endpoint, seen } => self.seen(&endpoint, seen, open),
            Event::Labelled { endpoint, session } => {
                let session = self.attached.get_mut(&session);
                if let Some(session) = session.filter(|s| s.endpoint == endpoint) {
                    session.labelling = session.labelling.saturating_sub(1);
                }
                Vec::new()
            }
            Event::Ended { session, how } => self.ended(&session, how, open),
            Event::Emptied(id) => {
                self.closing(&id, open);
                vec![Effect::Forget(id.clone()), Effect::Close(id)]
            }
            Event::Moved {
                endpoint,
                block,
                went,
            } => self.moved(endpoint, block, went),
            Event::Made {
                session,
                blocks,
                kind,
            } => self.made(&session, &blocks, kind),
            Event::Relabel { session, label } => self.relabel(session, label),
            Event::Arrange { session, how } => self.arrange(session, how),
            Event::End(session) => self.end(session),
            Event::Closing(session) => {
                let ended = self.attached.get(&session).is_none_or(|about| about.ended);
                if ended || open.iter().filter(|(s, _)| *s == session).count() > 1 {
                    return Vec::new();
                }
                self.end(session)
            }
            Event::Closed { session, block } => {
                let gone = (session, block);
                self.quiet.remove(&gone);
                self.aside.remove(&gone);
                self.unseen.remove(&gone);
                if !open.iter().any(|(s, _)| *s == gone.0) {
                    self.attached.remove(&gone.0);
                }
                Vec::new()
            }
            Event::Detach(session) => match self.attached.get(&session) {
                Some(about) if about.host != HERE => {
                    self.closing(&session, open);
                    vec![Effect::Close(session)]
                }
                _ => Vec::new(),
            },
            Event::Move {
                session,
                block,
                to,
                beside,
            } => self.move_block(session, block, to, beside),
            Event::Unsent { endpoint, ask } => self.unsent(endpoint, ask),
        }
    }

    pub fn get(&self, id: &str) -> Option<&Attached> {
        self.attached.get(id)
    }

    pub fn contains_key(&self, id: &str) -> bool {
        self.attached.contains_key(id)
    }

    pub fn is_empty(&self) -> bool {
        self.attached.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &Attached)> {
        self.attached.iter()
    }

    /// Nothing is attached and no server is watched.
    pub fn is_idle(&self) -> bool {
        self.attached.is_empty() && self.watches.is_empty()
    }

    /// Whether the block was asked to move and its watch has not answered.
    pub fn is_moving(&self, endpoint: &str, block: &str) -> bool {
        let key = (endpoint.to_owned(), block.to_owned());
        self.moving.contains_key(&key)
    }

    /// The block's window is to map without moving the screen.
    pub fn hush(&mut self, block: (String, String)) {
        self.quiet.insert(block);
    }

    /// Whether the block came back on start, to map without moving the
    /// screen; asked once.
    pub fn take_quiet(&mut self, block: &(String, String)) -> bool {
        self.quiet.remove(block)
    }

    /// Whether the block was made elsewhere; asked once.
    pub fn take_aside(&mut self, block: &(String, String)) -> bool {
        self.aside.remove(block)
    }

    /// What the session is in. `attaching` while a block of it is on its way.
    pub fn state(&self, session: &Attached, attaching: bool, now: Instant) -> link::State {
        let link = match self.watches.get(&session.endpoint) {
            Some(w) => Link::after(now.saturating_duration_since(w.heard), w.rtt),
            None => Link::Ok {
                rtt: Duration::ZERO,
            },
        };
        link::State::of(attaching, link, &session.others)
    }

    /// When the session's machine last answered, by the clock.
    pub fn heard(&self, session: &Attached) -> &str {
        let watch = self.watches.get(&session.endpoint);
        watch.map_or("", |w| w.clock.as_str())
    }

    /// `ask` for the server's watch, if it has one.
    fn ask(&self, endpoint: String, ask: Ask) -> Option<Effect> {
        let watched = self.watches.contains_key(&endpoint);
        watched.then_some(Effect::Ask { endpoint, ask })
    }

    /// Each open block by its endpoint: its session.
    fn open_in(&self, open: &[(String, String)]) -> HashMap<Key, String> {
        let known = open.iter().filter_map(|(s, b)| {
            let endpoint = self.attached.get(s)?.endpoint.clone();
            Some(((endpoint, b.clone()), s.clone()))
        });
        known.collect()
    }

    fn attach(
        &mut self,
        id: &str,
        about: Attached,
        show: bool,
        open: &[(String, String)],
    ) -> Vec<Effect> {
        let about = Attached {
            others: Vec::new(),
            ended: false,
            labelling: 0,
            ..about
        };
        let (endpoint, blocks) = (about.endpoint.clone(), about.blocks.clone());
        // One still closing after it was ended is not the one attached now.
        match self.attached.get_mut(id) {
            Some(known) if !known.ended => {}
            Some(known) => *known = about,
            None => drop(self.attached.insert(id.to_owned(), about)),
        }
        let mut effects = Vec::new();
        if !self.watches.contains_key(&endpoint) {
            effects.push(Effect::Watch(endpoint.clone()));
        }
        if show {
            self.quiet.retain(|(s, _)| s != id);
            effects.push(Effect::Land(id.to_owned()));
        } else {
            let here = |b: &Block| open.iter().any(|(s, o)| s == id && *o == b.id);
            let quiet = blocks.iter().filter(|b| !here(b));
            self.quiet
                .extend(quiet.map(|b| (id.to_owned(), b.id.clone())));
        }
        effects.extend(blocks.into_iter().map(|block| Effect::Open {
            session: id.to_owned(),
            block: block.id,
            beside: false,
        }));
        effects
    }

    fn seen(&mut self, endpoint: &str, seen: Seen, open: &[(String, String)]) -> Vec<Effect> {
        let open_in = self.open_in(open);
        let mut effects = Vec::new();
        for (id, others) in seen.sessions {
            let Some(session) = self.attached.get_mut(&id) else {
                continue;
            };
            match others {
                Some(others) => session.others = others,
                None if !session.ended => {
                    let text = format!("{} was ended on {}", session.name, session.host);
                    effects.push(Effect::Say(Said::News(text)));
                    self.closing(&id, open);
                }
                None => {}
            }
        }
        // Open in one session and in another on the server: it moved, and
        // not from here. One asked to move goes when its answer comes.
        for (from, block) in open {
            let key = (endpoint.to_owned(), block.clone());
            let to = seen.homes.get(block).filter(|to| *to != from);
            let (Some(to), Some(about)) = (to, self.attached.get(from)) else {
                continue;
            };
            if open_in.get(&key) != Some(from) || self.moving.contains_key(&key) {
                continue;
            }
            if !self.attached.get(to).is_some_and(|a| !a.ended) {
                let name = seen.labels.get(to).cloned().unwrap_or_default();
                self.take_in(endpoint, to, name, about.host.clone());
            }
            effects.extend(self.rehome(key.0, key.1, to.clone(), None, false));
        }
        for (id, blocks) in sorted(seen.blocks) {
            let Some(session) = self.attached.get_mut(&id) else {
                continue;
            };
            if session.endpoint != endpoint || session.ended {
                continue;
            }
            // Only what the server changed: a stack made here stays until
            // the session's layout says otherwise.
            let mut restacked = Vec::new();
            for known in &mut session.blocks {
                let now = blocks.iter().find(|b| b.id == known.id);
                if let Some(now) = now.filter(|now| now.over != known.over) {
                    known.over.clone_from(&now.over);
                    restacked.push(known.id.clone());
                }
            }
            if !restacked.is_empty() {
                effects.push(Effect::Stack {
                    session: id.clone(),
                    blocks: restacked,
                });
            }
            // A page the view showed and shows no more, and that went to no
            // other session, has nothing left to show. A terminal's window
            // is its client's to close.
            let shows = |block: &str| blocks.iter().any(|b| b.id == block);
            self.unseen.retain(|(s, b)| *s != id || !shows(b));
            let unseen = &self.unseen;
            let shut = |known: &Block| {
                let here = seen.homes.get(&known.id).is_none_or(|home| *home == id);
                let made = unseen.contains(&(id.clone(), known.id.clone()));
                known.kind == Kind::Web && here && !made && !shows(&known.id)
            };
            let (gone, kept): (Vec<Block>, Vec<Block>) = session.blocks.drain(..).partition(shut);
            session.blocks = kept;
            effects.extend(gone.into_iter().map(|block| Effect::Shut {
                session: id.clone(),
                block: block.id,
            }));
            let new = unknown_blocks(&session.blocks, blocks);
            session.blocks.extend(new.iter().cloned());
            for block in new {
                let key = (endpoint.to_owned(), block.id.clone());
                if open_in.get(&key).is_some_and(|from| *from != id) {
                    continue;
                }
                // Made elsewhere (`rex run`).
                self.aside.insert((id.clone(), block.id.clone()));
                effects.push(Effect::Open {
                    session: id.clone(),
                    block: block.id,
                    beside: false,
                });
            }
        }
        for (id, label) in sorted(seen.labels) {
            let Some(session) = self.attached.get_mut(&id) else {
                continue;
            };
            if takes_label(session, endpoint, &label) {
                session.name.clone_from(&label);
                effects.push(Effect::Rename { session: id, label });
            }
        }
        effects
    }

    /// Asks each watch what to follow when that changed, and drops the
    /// watch of a server with no session attached.
    fn follow(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        let mut endpoints: Vec<String> = self.watches.keys().cloned().collect();
        endpoints.sort();
        for endpoint in endpoints {
            let mine = |s: &&Attached| s.endpoint == endpoint;
            let followed = self.attached.iter().filter(|(_, s)| mine(s) && !s.ended);
            let mut follow: Vec<String> = followed.map(|(id, _)| id.clone()).collect();
            follow.sort();
            let watch = self.watches.get_mut(&endpoint);
            if let Some(watch) = watch.filter(|watch| watch.asked != follow) {
                watch.asked.clone_from(&follow);
                effects.push(Effect::Ask {
                    endpoint: endpoint.clone(),
                    ask: Ask::Follow(follow),
                });
            }
            if !self.attached.values().any(|s| mine(&s)) {
                self.watches.remove(&endpoint);
                self.moving.retain(|(of, _), _| *of != endpoint);
                effects.push(Effect::Unwatch(endpoint));
            }
        }
        effects
    }

    /// The session is attached no more: it is kept, flagged, while its
    /// windows here close.
    fn closing(&mut self, id: &str, open: &[(String, String)]) {
        if !open.iter().any(|(s, _)| s == id) {
            self.attached.remove(id);
        } else if let Some(session) = self.attached.get_mut(id) {
            session.ended = true;
        }
    }

    /// A watch answered an [`Ask::End`]: the windows close.
    fn ended(
        &mut self,
        id: &str,
        how: Result<(), String>,
        open: &[(String, String)],
    ) -> Vec<Effect> {
        let name = self.attached.get(id).map(|session| &session.name);
        match (how, name) {
            (Ok(()), Some(name)) => {
                let text = format!("ended {name}");
                self.closing(id, open);
                vec![
                    Effect::Forget(id.to_owned()),
                    Effect::Close(id.to_owned()),
                    Effect::Say(Said::Done(text)),
                ]
            }
            // Its last window, closed by hand, is gone already.
            (Ok(()), None) => vec![Effect::Forget(id.to_owned())],
            (Err(why), Some(name)) => {
                let text = format!("{name} was not ended · {why}");
                vec![Effect::Say(Said::News(text))]
            }
            (Err(_), None) => Vec::new(),
        }
    }

    /// A watch answered an [`Ask::Move`]: the window goes along, or shakes.
    fn moved(
        &mut self,
        endpoint: String,
        block: String,
        went: Result<Went, String>,
    ) -> Vec<Effect> {
        let key = (endpoint, block);
        let Some(moving) = self.moving.remove(&key) else {
            return Vec::new();
        };
        let (endpoint, block) = key;
        let Ok(went) = went else {
            return vec![Effect::Shake { endpoint, block }];
        };
        let mut effects = Vec::new();
        if went.ended {
            // Followed no more, so no watch says it was ended.
            if let Some(left) = self.attached.get_mut(&moving.from) {
                left.ended = true;
            }
            effects.push(Effect::Forget(moving.from));
        }
        if went.made.is_some() || !self.attached.contains_key(&went.to) {
            let name = went.made.unwrap_or_default();
            self.take_in(&endpoint, &went.to, name, moving.host);
        }
        effects.extend(self.rehome(endpoint, block, went.to, moving.beside, true));
        effects
    }

    /// Attaches a session a block of ours went to.
    fn take_in(&mut self, endpoint: &str, session: &str, name: String, host: String) {
        let about = Attached {
            name,
            host,
            endpoint: endpoint.to_owned(),
            blocks: Vec::new(),
            others: Vec::new(),
            ended: false,
            labelling: 0,
        };
        self.attached.insert(session.to_owned(), about);
    }

    /// Files `block` under attached session `to`.
    fn rehome(
        &mut self,
        endpoint: String,
        block: String,
        to: String,
        beside: Option<Window>,
        follow: bool,
    ) -> Option<Effect> {
        let mut known = None;
        for (id, about) in &mut self.attached {
            if about.endpoint == endpoint && *id != to {
                if let Some(i) = about.blocks.iter().position(|b| b.id == block) {
                    // It left its stack with its session.
                    let left = about.blocks.remove(i);
                    known = Some(Block { over: None, ..left });
                }
            }
        }
        let about = self.attached.get_mut(&to)?;
        if !about.blocks.iter().any(|b| b.id == block) {
            about.blocks.push(known.unwrap_or_else(|| Block {
                id: block.clone(),
                label: SHELL.into(),
                kind: Kind::Terminal,
                over: None,
            }));
        }
        Some(Effect::Rehome {
            name: about.name.clone(),
            endpoint,
            block,
            to,
            beside,
            follow,
        })
    }

    /// The blocks the server just made in an attached session open.
    fn made(&mut self, session: &str, blocks: &[String], kind: Kind) -> Vec<Effect> {
        let Some(about) = self.attached.get_mut(session) else {
            return Vec::new();
        };
        let label = match kind {
            Kind::Terminal => SHELL,
            Kind::Web => PAGE,
        };
        let new: Vec<Block> = blocks
            .iter()
            .filter(|b| !about.blocks.iter().any(|known| known.id == **b))
            .map(|id| Block {
                id: id.clone(),
                label: label.into(),
                kind,
                over: None,
            })
            .collect();
        if kind == Kind::Web {
            let made = new.iter().map(|b| (session.to_owned(), b.id.clone()));
            self.unseen.extend(made);
        }
        about.blocks.extend(new);
        let open = |block: &String| Effect::Open {
            session: session.to_owned(),
            block: block.clone(),
            beside: true,
        };
        blocks.iter().map(open).collect()
    }

    /// Asks the session's server to arrange a block as it was arranged
    /// here. What is known of its blocks waits for the server to show it:
    /// until then the arrangement here stands, and it stands alone if the
    /// server is away or refuses.
    fn arrange(&self, session: String, how: Arrange) -> Vec<Effect> {
        let Some(about) = self.attached.get(&session).filter(|a| !a.ended) else {
            return Vec::new();
        };
        let asked = self.ask(about.endpoint.clone(), Ask::Arrange { session, how });
        asked.into_iter().collect()
    }

    fn relabel(&mut self, session: String, label: String) -> Vec<Effect> {
        let Some(about) = self.attached.get_mut(&session) else {
            return Vec::new();
        };
        let label = label.trim().to_owned();
        about.name.clone_from(&label);
        if !self.watches.contains_key(&about.endpoint) {
            return Vec::new();
        }
        about.labelling += 1;
        vec![Effect::Ask {
            endpoint: about.endpoint.clone(),
            ask: Ask::Label { session, label },
        }]
    }

    /// Asks the session's watch to end it, or says why it can't be asked.
    fn end(&self, session: String) -> Vec<Effect> {
        let Some(about) = self.attached.get(&session) else {
            return Vec::new();
        };
        let asked = self.ask(about.endpoint.clone(), Ask::End(session));
        let effect = asked.unwrap_or_else(|| Effect::Say(Self::not_ended(about)));
        vec![effect]
    }

    fn not_ended(about: &Attached) -> Said {
        Said::News(format!(
            "{} was not ended · its machine is not answering",
            about.name
        ))
    }

    fn move_block(
        &mut self,
        session: String,
        block: String,
        to: Option<String>,
        beside: Option<Window>,
    ) -> Vec<Effect> {
        let Some(about) = self.attached.get(&session) else {
            return Vec::new();
        };
        let endpoint = about.endpoint.clone();
        let key = (endpoint.clone(), block.clone());
        if self.moving.contains_key(&key) {
            return Vec::new();
        }
        if !self.watches.contains_key(&endpoint) {
            return vec![Effect::Shake { endpoint, block }];
        }
        let moving = Moving {
            from: session.clone(),
            host: about.host.clone(),
            beside,
        };
        self.moving.insert(key, moving);
        let ask = Ask::Move { session, block, to };
        vec![Effect::Ask { endpoint, ask }]
    }

    fn unsent(&mut self, endpoint: String, ask: Ask) -> Vec<Effect> {
        match ask {
            Ask::Label { session, .. } => {
                if let Some(about) = self.attached.get_mut(&session) {
                    about.labelling = about.labelling.saturating_sub(1);
                }
                Vec::new()
            }
            Ask::End(session) => {
                let about = self.attached.get(&session);
                let said = about.map(|about| Effect::Say(Self::not_ended(about)));
                said.into_iter().collect()
            }
            Ask::Move { block, .. } => {
                let key = (endpoint, block);
                self.moving.remove(&key);
                let (endpoint, block) = key;
                vec![Effect::Shake { endpoint, block }]
            }
            Ask::Follow(_) | Ask::Arrange { .. } => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOX: &str = "https://fox.example.ts.net:7297";
    const SOCK: &str = "/run/user/1000/rex/server.sock";
    const A: &str = "session:a";
    const B: &str = "session:b";

    fn block(id: &str) -> Block {
        Block {
            id: id.into(),
            label: "shell".into(),
            kind: Kind::Terminal,
            over: None,
        }
    }

    fn page(id: &str) -> Block {
        Block {
            kind: Kind::Web,
            ..block(id)
        }
    }

    fn about(name: &str, endpoint: &str, blocks: &[&str]) -> Attached {
        Attached {
            name: name.into(),
            host: if endpoint == SOCK { HERE } else { "fox" }.into(),
            endpoint: endpoint.into(),
            blocks: blocks.iter().map(|b| block(b)).collect(),
            others: Vec::new(),
            ended: false,
            labelling: 0,
        }
    }

    fn ask(endpoint: &str, ask: Ask) -> Effect {
        Effect::Ask {
            endpoint: endpoint.into(),
            ask,
        }
    }

    fn follow(endpoint: &str, sessions: &[&str]) -> Effect {
        ask(
            endpoint,
            Ask::Follow(sessions.iter().map(|s| (*s).to_owned()).collect()),
        )
    }

    fn opens(session: &str, _endpoint: &str, block: &str, beside: bool) -> Effect {
        Effect::Open {
            session: session.into(),
            block: block.into(),
            beside,
        }
    }

    fn rehome(block: &str, to: &str, name: &str, beside: Option<Window>, follow: bool) -> Effect {
        Effect::Rehome {
            endpoint: FOX.into(),
            block: block.into(),
            to: to.into(),
            name: name.into(),
            beside,
            follow,
        }
    }

    fn news(text: &str) -> Effect {
        Effect::Say(Said::News(text.into()))
    }

    fn went(to: &str, made: Option<&str>, ended: bool) -> Result<Went, String> {
        Ok(Went {
            to: to.into(),
            made: made.map(str::to_owned),
            ended,
            left: None,
        })
    }

    fn move_block(session: &str, block: &str, to: Option<&str>, beside: Option<Window>) -> Event {
        Event::Move {
            session: session.into(),
            block: block.into(),
            to: to.map(str::to_owned),
            beside,
        }
    }

    fn moved(block: &str, went: Result<Went, String>) -> Event {
        Event::Moved {
            endpoint: FOX.into(),
            block: block.into(),
            went,
        }
    }

    fn ended(session: &str) -> Event {
        Event::Ended {
            session: session.into(),
            how: Ok(()),
        }
    }

    /// The sessions, and a desktop that does what they say with its windows.
    struct Desk {
        sessions: Sessions,
        now: Instant,
        open: Vec<(String, String)>,
    }

    impl Desk {
        fn new() -> Desk {
            Desk {
                sessions: Sessions::default(),
                now: Instant::now(),
                open: Vec::new(),
            }
        }

        fn take(&mut self, event: Event) -> Vec<Effect> {
            let mut effects = self.sessions.transition(event, &self.open, self.now);
            let mut told = Vec::new();
            for effect in &effects {
                match effect {
                    Effect::Watch(endpoint) => told.push(Event::Watching {
                        endpoint: endpoint.clone(),
                        clock: "14:02".into(),
                    }),
                    Effect::Open { session, block, .. } => {
                        let block = (session.clone(), block.clone());
                        if !self.open.contains(&block) {
                            self.open.push(block);
                        }
                    }
                    Effect::Close(session) => {
                        let gone = self.open.extract_if(.., |(s, _)| s == session);
                        told.extend(gone.map(|(session, block)| Event::Closed { session, block }));
                    }
                    Effect::Rehome { block, to, .. } => {
                        match self.open.iter_mut().find(|(_, b)| b == block) {
                            Some(open) => {
                                let session = std::mem::replace(&mut open.0, to.clone());
                                let block = block.clone();
                                told.push(Event::Closed { session, block });
                            }
                            None => self.open.push((to.clone(), block.clone())),
                        }
                    }
                    _ => {}
                }
            }
            for event in told {
                effects.extend(self.take(event));
            }
            effects
        }

        fn attach(&mut self, id: &str, about: Attached, show: bool) -> Vec<Effect> {
            let id = id.to_owned();
            self.take(Event::Attach { id, about, show })
        }

        fn seen(&mut self, endpoint: &str, sessions: &[(&str, &[&str])]) -> Vec<Effect> {
            self.seen_with(endpoint, sessions, &[])
        }

        fn seen_with(
            &mut self,
            endpoint: &str,
            sessions: &[(&str, &[&str])],
            elsewhere: &[(&str, &str)],
        ) -> Vec<Effect> {
            let mut seen = Seen::default();
            for (id, blocks) in sessions {
                seen.sessions.push(((*id).to_owned(), Some(Vec::new())));
                let homes = blocks.iter().map(|b| ((*b).to_owned(), (*id).to_owned()));
                seen.homes.extend(homes);
                let blocks = blocks.iter().map(|b| block(b)).collect();
                seen.blocks.insert((*id).to_owned(), blocks);
            }
            for (block, session) in elsewhere {
                seen.homes.insert((*block).into(), (*session).into());
                seen.labels.insert((*session).into(), "three".into());
            }
            let endpoint = endpoint.to_owned();
            self.take(Event::Seen { endpoint, seen })
        }

        fn closed(&mut self, block: &str) -> Vec<Effect> {
            let gone: Vec<_> = self.open.extract_if(.., |(_, b)| b == block).collect();
            let mut effects = Vec::new();
            for (session, block) in gone {
                effects.extend(self.take(Event::Closed { session, block }));
            }
            effects
        }

        fn windows_of(&self, block: &str) -> Vec<&str> {
            let of = self.open.iter().filter(|(_, b)| b == block);
            of.map(|(s, _)| s.as_str()).collect()
        }

        fn blocks(&self, id: &str) -> Vec<&str> {
            let about = self.sessions.get(id).unwrap();
            about.blocks.iter().map(|b| b.id.as_str()).collect()
        }

        fn state(&self, id: &str) -> link::State {
            let about = self.sessions.get(id).unwrap();
            self.sessions.state(about, false, self.now)
        }
    }

    /// `A` with `block:1` and `block:2` and `B` with `block:3`, on fox, all
    /// with windows and followed.
    fn desk() -> Desk {
        let mut desk = Desk::new();
        desk.attach(A, about("one", FOX, &["block:1", "block:2"]), true);
        let effects = desk.attach(B, about("two", FOX, &["block:3"]), true);
        assert_eq!(effects.last(), Some(&follow(FOX, &[A, B])));
        desk
    }

    #[test]
    fn attaching_starts_one_watch_and_opens_each_block() {
        let mut desk = Desk::new();
        let effects = desk.attach(A, about("one", FOX, &["block:1", "block:2"]), true);
        assert_eq!(
            effects,
            [
                Effect::Watch(FOX.into()),
                Effect::Land(A.into()),
                opens(A, FOX, "block:1", false),
                opens(A, FOX, "block:2", false),
                follow(FOX, &[A]),
            ]
        );
        let effects = desk.attach(B, about("two", FOX, &["block:3"]), true);
        assert_eq!(
            effects,
            [
                Effect::Land(B.into()),
                opens(B, FOX, "block:3", false),
                follow(FOX, &[A, B]),
            ]
        );
    }

    #[test]
    fn a_session_back_on_start_maps_quietly_until_it_is_shown() {
        let mut desk = Desk::new();
        let effects = desk.attach(A, about("one", SOCK, &["block:1", "block:2"]), false);
        assert!(!effects.contains(&Effect::Land(A.into())));
        let first = (A.to_owned(), "block:1".to_owned());
        let second = (A.to_owned(), "block:2".to_owned());
        assert!(desk.sessions.take_quiet(&first));
        assert!(!desk.sessions.take_quiet(&first), "asked once");
        assert_eq!(desk.take(Event::Show(A.into())), [Effect::Show(A.into())]);
        assert!(!desk.sessions.take_quiet(&second));
    }

    #[test]
    fn a_block_already_open_is_not_hushed_and_a_closed_one_is_forgotten() {
        let mut desk = Desk::new();
        desk.open.push((A.into(), "block:1".into()));
        desk.attach(A, about("one", SOCK, &["block:1", "block:2"]), false);
        assert!(!desk
            .sessions
            .take_quiet(&(A.to_owned(), "block:1".to_owned())));
        desk.closed("block:2");
        assert!(!desk
            .sessions
            .take_quiet(&(A.to_owned(), "block:2".to_owned())));
    }

    #[test]
    fn a_session_is_detached_with_its_last_window_and_its_watch_dropped_with_the_last() {
        let mut desk = desk();
        assert!(desk.closed("block:1").is_empty());
        assert!(desk.sessions.contains_key(A));
        assert_eq!(desk.closed("block:2"), [follow(FOX, &[B])]);
        assert!(!desk.sessions.contains_key(A));
        assert_eq!(
            desk.closed("block:3"),
            [follow(FOX, &[]), Effect::Unwatch(FOX.into())]
        );
        assert!(desk.sessions.is_idle());
    }

    #[test]
    fn a_session_stays_attached_while_its_windows_are_yet_to_come() {
        let mut sessions = Sessions::default();
        let now = Instant::now();
        let attach = Event::Attach {
            id: A.into(),
            about: about("one", FOX, &["block:1", "block:2"]),
            show: true,
        };
        sessions.transition(attach, &[], now);
        let mut seen = Seen::default();
        seen.sessions.push((A.to_owned(), Some(Vec::new())));
        let seen = Event::Seen {
            endpoint: FOX.into(),
            seen,
        };
        sessions.transition(seen, &[], now);
        assert!(sessions.contains_key(A));
        let gone = |block: &str| Event::Closed {
            session: A.into(),
            block: block.into(),
        };
        let coming = [(A.to_owned(), "block:2".to_owned())];
        sessions.transition(gone("block:1"), &coming, now);
        assert!(sessions.contains_key(A));
        sessions.transition(gone("block:2"), &[], now);
        assert!(!sessions.contains_key(A));
    }

    #[test]
    fn a_session_ended_from_here_closes_and_is_followed_no_more() {
        let mut desk = desk();
        assert_eq!(
            desk.take(Event::End(A.into())),
            [ask(FOX, Ask::End(A.into()))]
        );
        assert_eq!(
            desk.take(ended(A)),
            [
                Effect::Forget(A.into()),
                Effect::Close(A.into()),
                Effect::Say(Said::Done("ended one".into())),
                follow(FOX, &[B]),
            ]
        );
        assert!(!desk.sessions.contains_key(A));
    }

    #[test]
    fn a_watch_goes_with_the_last_session_ended_on_its_server() {
        let mut desk = Desk::new();
        desk.attach(A, about("one", FOX, &["block:1"]), true);
        assert_eq!(
            desk.take(ended(A))[3..],
            [follow(FOX, &[]), Effect::Unwatch(FOX.into())]
        );
        assert!(desk.sessions.is_idle());
    }

    #[test]
    fn a_session_that_would_not_end_is_said() {
        let mut desk = desk();
        let refused = Event::Ended {
            session: A.into(),
            how: Err("conflict".into()),
        };
        assert_eq!(desk.take(refused), [news("one was not ended · conflict")]);
        assert!(!desk.sessions.get(A).unwrap().ended);
    }

    #[test]
    fn a_detached_session_is_followed_no_more_and_attached_anew_while_its_windows_close() {
        let mut sessions = Sessions::default();
        let now = Instant::now();
        let attach = || Event::Attach {
            id: A.into(),
            about: about("one", FOX, &["block:1"]),
            show: true,
        };
        sessions.transition(attach(), &[], now);
        let watching = Event::Watching {
            endpoint: FOX.into(),
            clock: "14:02".into(),
        };
        sessions.transition(watching, &[], now);
        let open = [(A.to_owned(), "block:1".to_owned())];
        assert_eq!(
            sessions.transition(Event::Detach(A.into()), &open, now),
            [Effect::Close(A.into()), follow(FOX, &[])]
        );
        let mut seen = Seen::default();
        seen.blocks
            .insert(A.to_owned(), vec![block("block:1"), block("block:9")]);
        let seen = Event::Seen {
            endpoint: FOX.into(),
            seen,
        };
        assert!(sessions.transition(seen, &open, now).is_empty());
        assert!(sessions
            .transition(Event::Closing(A.into()), &open, now)
            .is_empty());
        let effects = sessions.transition(attach(), &open, now);
        assert!(effects.contains(&Effect::Land(A.into())));
        assert!(effects.contains(&follow(FOX, &[A])));
        assert!(!sessions.get(A).unwrap().ended);
    }

    #[test]
    fn a_session_with_no_watch_cannot_be_ended() {
        let mut sessions = Sessions::default();
        let id = A.to_owned();
        let about = about("one", FOX, &["block:1"]);
        let attach = Event::Attach {
            id,
            about,
            show: true,
        };
        let now = Instant::now();
        sessions.transition(attach, &[], now);
        assert_eq!(
            sessions.transition(Event::End(A.into()), &[], now),
            [news("one was not ended · its machine is not answering")]
        );
    }

    #[test]
    fn closing_a_session_s_last_window_by_hand_ends_it() {
        let mut desk = desk();
        assert!(desk.take(Event::Closing(A.into())).is_empty());
        assert_eq!(
            desk.take(Event::Closing(B.into())),
            [ask(FOX, Ask::End(B.into()))]
        );
        assert_eq!(desk.closed("block:3"), [follow(FOX, &[A])]);
        assert_eq!(desk.take(ended(B)), [Effect::Forget(B.into())]);
        assert!(desk.take(Event::Closing(B.into())).is_empty());
        assert!(desk.take(Event::Closing("session:none".into())).is_empty());
    }

    #[test]
    fn a_session_emptied_by_its_watch_closes() {
        let mut desk = desk();
        assert_eq!(
            desk.take(Event::Emptied(B.into())),
            [
                Effect::Forget(B.into()),
                Effect::Close(B.into()),
                follow(FOX, &[A]),
            ]
        );
        assert!(!desk.sessions.contains_key(B));
    }

    #[test]
    fn a_stack_changed_on_the_server_is_told_once_for_the_blocks_it_changed() {
        let mut desk = desk();
        let seen = |over: &[(&str, Option<&str>)]| {
            let mut seen = Seen::default();
            seen.sessions.push((A.to_owned(), Some(Vec::new())));
            let blocks = over.iter().map(|(id, over)| Block {
                over: over.map(str::to_owned),
                ..block(id)
            });
            seen.blocks.insert(A.to_owned(), blocks.collect());
            let endpoint = FOX.to_owned();
            Event::Seen { endpoint, seen }
        };
        let apart = [("block:1", None), ("block:2", None)];
        let stacked = [("block:1", None), ("block:2", Some("block:1"))];
        assert!(desk.take(seen(&apart)).is_empty(), "as it was known");
        let stack = Effect::Stack {
            session: A.into(),
            blocks: vec!["block:2".into()],
        };
        assert_eq!(desk.take(seen(&stacked)), std::slice::from_ref(&stack));
        assert_eq!(
            desk.sessions.get(A).unwrap().blocks[1].over.as_deref(),
            Some("block:1")
        );
        assert!(desk.take(seen(&stacked)).is_empty(), "told once");
        assert_eq!(
            desk.take(seen(&apart)),
            [stack],
            "and when it is pulled out"
        );
    }

    #[test]
    fn a_block_arranged_here_is_asked_of_its_session_s_server() {
        let mut desk = desk();
        let how = Arrange::Under {
            block: "block:2".into(),
            above: "block:1".into(),
        };
        let arrange = |session: &str| Event::Arrange {
            session: session.into(),
            how: how.clone(),
        };
        let asked = Ask::Arrange {
            session: A.into(),
            how: how.clone(),
        };
        assert_eq!(desk.take(arrange(A)), [ask(FOX, asked)]);
        let known = &desk.sessions.get(A).unwrap().blocks;
        assert!(
            known.iter().all(|b| b.over.is_none()),
            "until the server shows it"
        );
        assert!(desk.take(arrange("session:none")).is_empty());
    }

    #[test]
    fn a_session_ended_elsewhere_is_said_once_and_followed_no_more() {
        let mut desk = desk();
        let gone = || {
            let mut seen = Seen::default();
            seen.sessions.push((A.to_owned(), None));
            Event::Seen {
                endpoint: FOX.into(),
                seen,
            }
        };
        assert_eq!(
            desk.take(gone()),
            [news("one was ended on fox"), follow(FOX, &[B])]
        );
        assert!(desk.take(gone()).is_empty());
        assert!(desk.sessions.get(A).unwrap().ended);
    }

    #[test]
    fn who_else_is_on_a_session_is_kept_as_its_watch_tells() {
        let mut desk = desk();
        let mut seen = Seen::default();
        seen.sessions
            .push((A.to_owned(), Some(vec!["studio".into()])));
        let seen = Event::Seen {
            endpoint: FOX.into(),
            seen,
        };
        assert!(desk.take(seen).is_empty());
        let others = vec!["studio".to_owned()];
        assert_eq!(
            desk.state(A),
            link::State::Shared {
                rtt: Duration::ZERO,
                others
            }
        );
    }

    #[test]
    fn a_block_moved_from_here_takes_its_window_along_and_the_view_follows() {
        let mut desk = desk();
        let ask_move = |beside| move_block(A, "block:2", Some(B), beside);
        let asked = Ask::Move {
            session: A.into(),
            block: "block:2".into(),
            to: Some(B.into()),
        };
        assert_eq!(desk.take(ask_move(Some(7))), [ask(FOX, asked)]);
        assert!(desk.sessions.is_moving(FOX, "block:2"));
        assert!(desk.take(ask_move(None)).is_empty(), "asked once");

        let there: &[(&str, &[&str])] = &[(A, &["block:1"]), (B, &["block:3", "block:2"])];
        assert!(desk.seen(FOX, there).is_empty());
        assert_eq!(desk.windows_of("block:2"), [A]);
        assert_eq!(
            desk.take(moved("block:2", went(B, None, false))),
            [rehome("block:2", B, "two", Some(7), true)]
        );
        assert!(!desk.sessions.is_moving(FOX, "block:2"));
        assert!(desk.seen(FOX, there).is_empty());
        assert_eq!(desk.blocks(A), ["block:1"]);
        assert_eq!(desk.blocks(B), ["block:3", "block:2"]);
        assert_eq!(desk.windows_of("block:2"), [B]);
    }

    #[test]
    fn a_block_moved_past_the_last_session_gets_a_new_one_attached() {
        let mut desk = desk();
        desk.take(move_block(A, "block:2", None, None));
        assert_eq!(
            desk.take(moved(
                "block:2",
                went("session:new", Some("quiet-meadow"), false)
            )),
            [
                rehome("block:2", "session:new", "quiet-meadow", None, true),
                follow(FOX, &[A, B, "session:new"]),
            ]
        );
        let new = desk.sessions.get("session:new").unwrap();
        assert_eq!((new.host.as_str(), new.endpoint.as_str()), ("fox", FOX));
        assert_eq!(desk.blocks("session:new"), ["block:2"]);
    }

    #[test]
    fn the_session_a_moved_block_emptied_is_ended_here_too() {
        let mut desk = desk();
        desk.take(move_block(B, "block:3", Some(A), None));
        assert_eq!(
            desk.take(moved("block:3", went(A, None, true))),
            [
                Effect::Forget(B.into()),
                rehome("block:3", A, "one", None, true),
                follow(FOX, &[A]),
            ]
        );
        assert!(!desk.sessions.contains_key(B));
        assert_eq!(desk.windows_of("block:3"), [A]);
        assert_eq!(desk.take(move_block(A, "block:3", None, None)).len(), 1);
    }

    #[test]
    fn a_block_that_would_not_move_shakes() {
        let mut desk = desk();
        desk.take(move_block(A, "block:2", Some(B), None));
        let moved = moved("block:2", Err("conflict".into()));
        let shake = Effect::Shake {
            endpoint: FOX.into(),
            block: "block:2".into(),
        };
        assert_eq!(desk.take(moved), [shake]);
        assert!(!desk.sessions.is_moving(FOX, "block:2"));
        assert_eq!(desk.blocks(A), ["block:1", "block:2"]);
    }

    #[test]
    fn an_answer_to_a_move_nobody_asked_for_does_nothing() {
        let mut desk = desk();
        assert!(desk.take(moved("block:2", went(B, None, false))).is_empty());
        assert_eq!(desk.blocks(A), ["block:1", "block:2"]);
    }

    #[test]
    fn a_block_moved_from_here_keeps_its_label() {
        let mut desk = desk();
        desk.sessions.attached.get_mut(A).unwrap().blocks[1].label = "vim".into();
        desk.take(move_block(A, "block:2", Some(B), None));
        desk.take(moved("block:2", went(B, None, false)));
        assert_eq!(desk.sessions.get(B).unwrap().blocks[1].label, "vim");
    }

    #[test]
    fn a_block_moved_out_of_a_session_ended_next_keeps_its_window() {
        let mut desk = desk();
        desk.take(move_block(A, "block:2", Some(B), None));
        desk.take(Event::End(A.into()));
        desk.take(moved("block:2", went(B, None, false)));
        assert!(desk.take(ended(A)).contains(&Effect::Close(A.into())));
        assert!(desk.seen(FOX, &[(B, &["block:3", "block:2"])]).is_empty());
        assert_eq!(desk.windows_of("block:1"), [""; 0]);
        assert_eq!(desk.windows_of("block:2"), [B]);
        assert!(!desk.sessions.contains_key(A));
    }

    #[test]
    fn a_block_moved_elsewhere_between_attached_sessions_goes_without_the_view() {
        let mut desk = desk();
        assert_eq!(
            desk.seen(FOX, &[(A, &["block:1"]), (B, &["block:3", "block:2"])]),
            [rehome("block:2", B, "two", None, false)]
        );
        assert_eq!(desk.blocks(A), ["block:1"]);
        assert_eq!(desk.blocks(B), ["block:3", "block:2"]);
        assert!(desk
            .seen(FOX, &[(A, &["block:1"]), (B, &["block:3", "block:2"])])
            .is_empty());
    }

    #[test]
    fn a_session_s_only_block_moved_while_its_watch_was_away_keeps_its_window() {
        let mut desk = Desk::new();
        desk.attach(A, about("one", FOX, &["block:1"]), true);
        assert!(desk.seen(FOX, &[(A, &[])]).is_empty());
        let away = [("block:1", "session:c")];
        assert_eq!(
            desk.seen_with(FOX, &[(A, &[])], &away),
            [
                rehome("block:1", "session:c", "three", None, false),
                follow(FOX, &[A, "session:c"]),
                follow(FOX, &["session:c"]),
            ]
        );
        let taken = desk.sessions.get("session:c").unwrap();
        assert_eq!((taken.name.as_str(), taken.host.as_str()), ("three", "fox"));
        assert_eq!(desk.blocks("session:c"), ["block:1"]);
        assert!(!desk.sessions.contains_key(A));
        desk.take(Event::Emptied(A.into()));
        assert_eq!(desk.open, [("session:c".to_owned(), "block:1".to_owned())]);
        assert!(desk.seen_with(FOX, &[], &away).is_empty());
    }

    #[test]
    fn a_block_asked_to_move_goes_where_the_server_has_it_once_its_answer_failed() {
        let mut desk = desk();
        desk.take(move_block(A, "block:2", Some(B), None));
        let (seen, away): (&[(&str, &[&str])], _) =
            (&[(A, &["block:1"])], [("block:2", "session:c")]);
        assert!(desk.seen_with(FOX, seen, &away).is_empty());
        desk.take(moved("block:2", Err("not found".into())));
        assert_eq!(
            desk.seen_with(FOX, seen, &away)[0],
            rehome("block:2", "session:c", "three", None, false)
        );
    }

    #[test]
    fn a_block_no_session_holds_stays_where_it_is() {
        let mut desk = desk();
        assert!(desk.seen(FOX, &[(A, &["block:1"])]).is_empty());
        assert!(desk.seen(SOCK, &[(B, &["block:2"])]).is_empty());
        assert_eq!(desk.blocks(A), ["block:1", "block:2"]);
    }

    #[test]
    fn a_block_made_elsewhere_opens_aside() {
        let mut desk = desk();
        assert_eq!(
            desk.seen(FOX, &[(A, &["block:1", "block:run", "block:2"])]),
            [opens(A, FOX, "block:run", false)]
        );
        assert_eq!(desk.blocks(A), ["block:1", "block:2", "block:run"]);
        let made = (A.to_owned(), "block:run".to_owned());
        assert!(desk.sessions.take_aside(&made));
        assert!(!desk.sessions.take_aside(&made), "asked once");
        desk.closed("block:run");
        assert!(
            desk.seen(FOX, &[(A, &["block:1", "block:run", "block:2"])])
                .is_empty(),
            "closed here, it stays closed"
        );
    }

    #[test]
    fn a_block_with_no_label_made_elsewhere_is_a_shell() {
        let mut desk = desk();
        let mut seen = Seen::default();
        let unnamed = Block {
            id: "block:run".into(),
            label: String::new(),
            kind: Kind::Terminal,
            over: None,
        };
        seen.blocks.insert(A.to_owned(), vec![unnamed]);
        let seen = Event::Seen {
            endpoint: FOX.into(),
            seen,
        };
        assert_eq!(desk.take(seen), [opens(A, FOX, "block:run", false)]);
    }

    #[test]
    fn blocks_made_from_here_open_beside_the_focused_window() {
        let mut desk = desk();
        let made = Event::Made {
            session: A.into(),
            blocks: vec!["block:new".into()],
            kind: Kind::Terminal,
        };
        assert_eq!(desk.take(made), [opens(A, FOX, "block:new", true)]);
        assert_eq!(desk.blocks(A), ["block:1", "block:2", "block:new"]);
        assert!(desk
            .seen(FOX, &[(A, &["block:1", "block:2", "block:new"])])
            .is_empty());
        let nowhere = Event::Made {
            session: "session:none".into(),
            blocks: vec!["block:x".into()],
            kind: Kind::Terminal,
        };
        assert!(desk.take(nowhere).is_empty());
    }

    /// What a watch tells of session `A`: its blocks, each at home there.
    fn showing(blocks: Vec<Block>) -> Event {
        let mut seen = Seen::default();
        seen.sessions.push((A.to_owned(), Some(Vec::new())));
        let homes = blocks.iter().map(|b| (b.id.clone(), A.to_owned()));
        seen.homes.extend(homes);
        seen.blocks.insert(A.to_owned(), blocks);
        let endpoint = FOX.to_owned();
        Event::Seen { endpoint, seen }
    }

    fn shut(block: &str) -> Effect {
        Effect::Shut {
            session: A.into(),
            block: block.into(),
        }
    }

    #[test]
    fn a_session_of_one_page_attaches_and_opens_it() {
        let mut desk = Desk::new();
        let about = Attached {
            blocks: vec![page("block:p")],
            ..about("one", FOX, &[])
        };
        let effects = desk.attach(A, about, true);
        assert!(effects.contains(&opens(A, FOX, "block:p", false)));
        assert_eq!(desk.sessions.get(A).unwrap().blocks[0].kind, Kind::Web);
    }

    #[test]
    fn a_page_made_elsewhere_opens_in_its_place_as_a_terminal_does() {
        let mut desk = desk();
        let all = vec![block("block:1"), page("block:p"), block("block:2")];
        assert_eq!(desk.take(showing(all)), [opens(A, FOX, "block:p", false)]);
        let known = &desk.sessions.get(A).unwrap().blocks;
        assert_eq!(known.last().map(|b| b.kind), Some(Kind::Web));
        assert!(desk
            .sessions
            .take_aside(&(A.to_owned(), "block:p".to_owned())));
    }

    #[test]
    fn a_page_made_from_here_opens_beside_and_is_not_shut_by_a_view_read_before_it() {
        let mut desk = desk();
        let made = Event::Made {
            session: A.into(),
            blocks: vec!["block:p".into()],
            kind: Kind::Web,
        };
        assert_eq!(desk.take(made), [opens(A, FOX, "block:p", true)]);
        let known = desk.sessions.get(A).unwrap().blocks.last().unwrap();
        assert_eq!((known.kind, known.label.as_str()), (Kind::Web, "page"));
        let before = || vec![block("block:1"), block("block:2")];
        assert!(desk.take(showing(before())).is_empty(), "read before it");
        let with = vec![block("block:1"), block("block:2"), page("block:p")];
        assert!(desk.take(showing(with)).is_empty());
        assert_eq!(desk.take(showing(before())), [shut("block:p")]);
        assert_eq!(desk.blocks(A), ["block:1", "block:2"]);
        assert!(desk.take(showing(before())).is_empty(), "told once");
    }

    #[test]
    fn a_page_gone_from_its_session_is_shut_and_a_terminal_is_its_client_s() {
        let mut desk = desk();
        let all = vec![block("block:1"), block("block:2"), page("block:p")];
        desk.take(showing(all));
        // The terminal and the page both closed on the server.
        let left = vec![block("block:1")];
        assert_eq!(desk.take(showing(left)), [shut("block:p")]);
        assert_eq!(desk.blocks(A), ["block:1", "block:2"]);
    }

    #[test]
    fn a_page_that_went_to_another_session_moves_and_is_not_shut() {
        let mut desk = desk();
        let all = vec![block("block:1"), block("block:2"), page("block:p")];
        desk.take(showing(all));
        let Event::Seen { endpoint, mut seen } = showing(vec![block("block:1"), block("block:2")])
        else {
            unreachable!()
        };
        seen.homes.insert("block:p".into(), B.into());
        let effects = desk.take(Event::Seen { endpoint, seen });
        assert_eq!(effects, [rehome("block:p", B, "two", None, false)]);
        let moved = desk.sessions.get(B).unwrap().blocks.last().unwrap();
        assert_eq!((moved.id.as_str(), moved.kind), ("block:p", Kind::Web));
    }

    fn labelled(desk: &mut Desk, id: &str, label: &str) -> Vec<Effect> {
        let mut seen = Seen::default();
        seen.labels.insert(id.to_owned(), label.to_owned());
        let endpoint = FOX.to_owned();
        desk.take(Event::Seen { endpoint, seen })
    }

    #[test]
    fn a_label_from_the_server_renames_the_session_s_workspace() {
        let mut desk = desk();
        let rename = Effect::Rename {
            session: A.into(),
            label: "play".into(),
        };
        assert_eq!(labelled(&mut desk, A, "play"), [rename]);
        assert_eq!(desk.sessions.get(A).unwrap().name, "play");
        assert!(labelled(&mut desk, A, "play").is_empty());
        assert!(labelled(&mut desk, A, "").is_empty());
        assert!(labelled(&mut desk, "session:none", "x").is_empty());
    }

    #[test]
    fn a_label_given_here_goes_to_the_server_and_the_old_one_is_not_taken_back() {
        let mut desk = desk();
        let relabel = Event::Relabel {
            session: A.into(),
            label: " work ".into(),
        };
        let asked = Ask::Label {
            session: A.into(),
            label: "work".into(),
        };
        assert_eq!(desk.take(relabel), [ask(FOX, asked)]);
        assert_eq!(desk.sessions.get(A).unwrap().name, "work");
        assert!(
            labelled(&mut desk, A, "one").is_empty(),
            "the watch is behind"
        );
        assert_eq!(desk.sessions.get(A).unwrap().name, "work");
        let sent = Event::Labelled {
            endpoint: FOX.into(),
            session: A.into(),
        };
        desk.take(sent);
        assert_eq!(labelled(&mut desk, A, "quiet-meadow").len(), 1);
    }

    #[test]
    fn a_label_renames_only_its_own_server_s_session_once_ours_has_gone() {
        let mut session = about("work", FOX, &[]);
        assert!(takes_label(&session, FOX, "play"));
        assert!(!takes_label(&session, SOCK, "play"));
        assert!(!takes_label(&session, FOX, "work"));
        assert!(!takes_label(&session, FOX, ""));
        session.labelling = 1;
        assert!(!takes_label(&session, FOX, "play"));
    }

    #[test]
    fn a_watch_brings_only_blocks_not_known_here() {
        let known = [block("a"), block("closed-here")];
        let seen = vec![
            block("a"),
            block("run"),
            block("closed-here"),
            block("run-2"),
        ];
        let ids: Vec<String> = unknown_blocks(&known, seen)
            .into_iter()
            .map(|b| b.id)
            .collect();
        assert_eq!(ids, ["run", "run-2"]);
    }

    #[test]
    fn a_server_gone_silent_reconnects_then_is_offline_until_it_answers() {
        let mut desk = desk();
        let heard = |desk: &mut Desk, clock: &str| {
            let heard = Event::Heard {
                endpoint: FOX.into(),
                rtt: Duration::from_millis(14),
                clock: clock.into(),
            };
            desk.take(heard);
        };
        heard(&mut desk, "14:03");
        let attached = link::State::Attached {
            rtt: Duration::from_millis(14),
        };
        assert_eq!(desk.state(A), attached);

        desk.now += link::STALL + Duration::from_secs(3);
        assert_eq!(desk.state(A), link::State::Reconnecting { secs: 3 });
        assert!(desk.state(B).cut(), "every session of the server");
        desk.now += link::GIVE_UP;
        assert_eq!(desk.state(A), link::State::Offline);
        let about = desk.sessions.get(A).unwrap();
        assert_eq!(desk.sessions.heard(about), "14:03");
        assert_eq!(
            desk.sessions.state(about, true, desk.now),
            link::State::Offline,
            "a block on its way does not hide it"
        );
        assert_eq!(desk.blocks(A), ["block:1", "block:2"]);

        heard(&mut desk, "14:09");
        assert_eq!(desk.state(A), attached);
        let about = desk.sessions.get(A).unwrap();
        assert_eq!(desk.sessions.heard(about), "14:09");
    }

    #[test]
    fn a_session_with_no_watch_is_taken_to_answer() {
        let mut sessions = Sessions::default();
        let about = about("one", FOX, &[]);
        let state = sessions.state(&about, false, Instant::now());
        let rtt = Duration::ZERO;
        assert_eq!(state, link::State::Attached { rtt });
        assert_eq!(sessions.heard(&about), "");
        sessions.hush((A.into(), "block:1".into()));
        assert!(sessions.take_quiet(&(A.to_owned(), "block:1".to_owned())));
    }

    #[test]
    fn only_a_remote_session_is_detached() {
        let mut desk = desk();
        desk.attach("session:l", about("local", SOCK, &["block:9"]), true);
        assert_eq!(
            desk.take(Event::Detach(A.into())),
            [Effect::Close(A.into()), follow(FOX, &[B])]
        );
        assert!(desk.take(Event::Detach("session:l".into())).is_empty());
        assert!(desk.take(Event::Detach("session:none".into())).is_empty());
    }

    #[test]
    fn a_watch_that_is_gone_leaves_nothing_waiting_on_its_answer() {
        let mut desk = desk();
        let unsent = |ask: Ask| Event::Unsent {
            endpoint: FOX.into(),
            ask,
        };
        let relabel = Event::Relabel {
            session: A.into(),
            label: "work".into(),
        };
        let Some(Effect::Ask { ask: label, .. }) = desk.take(relabel).pop() else {
            panic!("no ask");
        };
        desk.take(unsent(label));
        assert_eq!(desk.sessions.get(A).unwrap().labelling, 0);

        assert_eq!(
            desk.take(unsent(Ask::End(A.into()))),
            [news("work was not ended · its machine is not answering")]
        );

        let Some(Effect::Ask { ask: moving, .. }) =
            desk.take(move_block(A, "block:2", None, None)).pop()
        else {
            panic!("no ask");
        };
        let shake = Effect::Shake {
            endpoint: FOX.into(),
            block: "block:2".into(),
        };
        assert_eq!(desk.take(unsent(moving)), [shake]);
        assert!(!desk.sessions.is_moving(FOX, "block:2"));
    }

    #[test]
    fn a_block_of_a_session_with_no_watch_shakes_when_asked_to_move() {
        let mut sessions = Sessions::default();
        let now = Instant::now();
        let attach = Event::Attach {
            id: A.into(),
            about: about("one", FOX, &["block:1"]),
            show: true,
        };
        sessions.transition(attach, &[], now);
        let ask_move = move_block(A, "block:1", None, None);
        let shake = Effect::Shake {
            endpoint: FOX.into(),
            block: "block:1".into(),
        };
        assert_eq!(sessions.transition(ask_move, &[], now), [shake]);
        assert!(!sessions.is_moving(FOX, "block:1"));
    }
}
