//! The sessions attached on a desktop, kept from what their watches tell
//! and what is asked of them there. Pure: [`Sessions::transition`] takes
//! what happened and gives what to do about it, in windows and in asks to
//! the watches.
//!
//! It takes one thing at a time, and the one order it counts on is that
//! what a watch tells is taken in the order the watch told it. A session
//! is attached from [`Event::Attach`], or from a block here moving into it,
//! until nothing here keeps it ([`Sessions::unkept`]).
//!
//! Each block opens a window here. The block of an app's window is a note of
//! one that some desktop has or had: what opens for it is a placeholder,
//! unless the window is this desktop's own, which the block goes with.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::link::{self, Link};
use crate::program::Program;
use crate::view::{Block, Kind};
use crate::watch::Seen;
use crate::wayland::Place;

/// The host of a session on this machine.
pub const HERE: &str = "here";

/// How long a session that ended keeps its workspace, for its windows to
/// close in. One that stays open is another session's then.
const CLOSING: Duration = Duration::from_secs(3);

/// A window, as the desktop names it.
pub type Window = usize;

/// A block by its server's endpoint and its id.
type Key = (String, String);

/// What is known of a session that is attached here.
#[derive(Clone, Debug, PartialEq)]
pub struct Attached {
    pub name: String,
    pub host: String,
    pub endpoint: String,
    pub blocks: Vec<Block>,
    /// Other clients attached to it, as its watch told last.
    pub others: Vec<String>,
    /// When its server said it is gone, or it was detached: its windows are
    /// closing.
    pub ended: Option<Instant>,
    /// Labels asked for here that the watch has not yet sent: until then it
    /// may still tell the old one.
    pub labelling: u32,
    /// It came with blocks of apps, and its watch has yet to tell of them.
    apps: bool,
    /// Its blocks went in another order, which its windows have yet to take.
    reordered: bool,
}

impl Attached {
    pub fn new(name: String, host: String, endpoint: String, blocks: Vec<Block>) -> Attached {
        Attached {
            name,
            host,
            endpoint,
            blocks,
            others: Vec::new(),
            ended: None,
            labelling: 0,
            apps: false,
            reordered: false,
        }
    }

    /// What its machine is called when something is said of it.
    pub fn machine(&self) -> &str {
        match self.host.as_str() {
            HERE => "this machine",
            host => host,
        }
    }

    fn block(&self, id: &str) -> Option<&Block> {
        self.blocks.iter().find(|b| b.id == id)
    }
}

/// Where a block is in its session's splits. Its server may be told twice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Arrange {
    /// Stacked directly under `above`: a split in the vertical direction.
    Under { block: String, above: String },
    /// Out of the splits it is in, into a window of its own.
    Out(String),
    /// Two blocks change places, wherever each is.
    Swap([String; 2]),
    /// Two columns, each from top to bottom, change places.
    Trade([Vec<String>; 2]),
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
    /// Move the block's window into session `to`.
    Move {
        session: String,
        block: String,
        to: String,
    },
    /// End the session for every client.
    End(String),
    /// The session was let go of here: end it if it has no block a beat from
    /// now, when its last one has had time to close.
    EndEmpty(String),
    /// Close the block.
    Close(String),
    /// Close the block, whose window went, unless the whole desktop goes: the
    /// block then keeps the window's place.
    Went(String),
    /// Name the block as its window is called now.
    Title { block: String, label: String },
    /// Arrange a block of the session as it was arranged here.
    Arrange { session: String, how: Arrange },
}

/// Why a window opens on a block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// Its session was attached here.
    Attached,
    /// It is of an app's window that opened on its own machine since.
    Elsewhere,
    /// It was made elsewhere: by a program in terminal `by`, where that is
    /// known.
    Made { by: Option<String> },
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
    /// Open the session's blocks.
    Attach { id: String, about: Attached },
    /// A watch was started for the server, at `clock` by the wall.
    Watching { endpoint: String, clock: String },
    /// The server answered a beat, this fast.
    Heard {
        endpoint: String,
        rtt: Duration,
        clock: String,
    },
    /// The followed sessions as the server has them.
    Seen { endpoint: String, seen: Box<Seen> },
    /// The label asked for the session went to its server, or failed to.
    Labelled { endpoint: String, session: String },
    /// The session asked to end did, or why not.
    Ended {
        session: String,
        how: Result<(), String>,
    },
    /// The block asked to move did, or why it stayed.
    Moved {
        endpoint: String,
        block: String,
        went: Result<(), String>,
    },
    /// The server made the block, which was asked for here: whoever asked
    /// opens its window. An app's window here is the block already.
    Made { session: String, block: Block },
    /// Name the session as its workspace was named here.
    Relabel { session: String, label: String },
    /// Blocks of the session were stacked, pulled out or put in order here.
    Arrange { session: String, how: Arrange },
    /// End the session for every client.
    End(String),
    /// The block's window is closed here by hand.
    Closing { session: String, block: String },
    /// The block's window in the session, here or on its way, is gone.
    Closed { session: String, block: String },
    /// Nothing here keeps the session any more ([`Sessions::unkept`]).
    Left(String),
    /// The block's window is called this now.
    Title {
        session: String,
        block: String,
        label: String,
    },
    /// Take a remote session out of the stack.
    Detach(String),
    /// Move the block, whose window went there, into session `to`.
    Move {
        session: String,
        block: String,
        to: String,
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
    /// Open a window on the block, unless one is here or on its way.
    Open {
        session: String,
        block: String,
        why: Why,
    },
    /// The search's answer no longer holds the session.
    Forget(String),
    /// The block is session `to`'s now, whose workspace is `name` when new.
    /// `asked`, it follows its window there; else its window, here or on its
    /// way, follows it.
    Rehome {
        endpoint: String,
        block: String,
        to: String,
        name: String,
        asked: bool,
    },
    /// The block would not move: its window goes back to its session.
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
    /// The session's blocks are in another order on the server, and its
    /// windows go in that.
    Order(String),
    /// Close the block's window.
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
    to: String,
    host: String,
}

/// A server's watch: what it was asked to follow, when it last answered, by
/// the wall's clock too, what the terminals it follows run, and what the
/// blocks of apps say of their windows.
#[derive(Debug)]
struct Watched {
    asked: Vec<String>,
    heard: Instant,
    clock: String,
    rtt: Duration,
    programs: HashMap<String, Program>,
    places: HashMap<String, Place>,
    /// How many arrangements it was asked for.
    arranged: u64,
}

#[derive(Debug, Default)]
pub struct Sessions {
    /// By session id.
    attached: HashMap<String, Attached>,
    /// By endpoint.
    watches: HashMap<String, Watched>,
    /// Blocks asked to move to another session.
    moving: HashMap<Key, Moving>,
    /// The blocks that apps' windows here are.
    ours: HashSet<String>,
}

impl<'a> IntoIterator for &'a Sessions {
    type Item = (&'a String, &'a Attached);
    type IntoIter = std::collections::hash_map::Iter<'a, String, Attached>;

    fn into_iter(self) -> Self::IntoIter {
        self.attached.iter()
    }
}

/// The block that `new` was opened from by the person in it, as a file from
/// Rex's file browser: the server says that only by where it puts it.
fn opened_from(order: &[String], blocks: &[Block], new: &Block) -> Option<String> {
    let at = order.iter().position(|id| *id == new.id)?;
    let before = order.get(at.checked_sub(1)?)?;
    let before = blocks.iter().find(|b| b.id == *before)?;
    let opens = matches!(before.kind, Kind::Screen(_)) && !before.alone && !new.alone;
    opens.then(|| before.id.clone())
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
            Event::Attach { id, about } => self.attach(&id, about),
            Event::Watching { endpoint, clock } => {
                let watch = Watched {
                    asked: Vec::new(),
                    heard: now,
                    clock,
                    rtt: Duration::ZERO,
                    programs: HashMap::new(),
                    places: HashMap::new(),
                    arranged: 0,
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
            Event::Seen { endpoint, seen } => self.seen(&endpoint, *seen, open, now),
            Event::Labelled { endpoint, session } => {
                let session = self.attached.get_mut(&session);
                if let Some(session) = session.filter(|s| s.endpoint == endpoint) {
                    session.labelling = session.labelling.saturating_sub(1);
                }
                Vec::new()
            }
            Event::Ended { session, how } => self.ended(&session, how, open, now),
            Event::Moved {
                endpoint,
                block,
                went,
            } => self.moved(endpoint, block, went),
            Event::Made { session, block } => {
                if block.kind == Kind::Wayland {
                    self.ours.insert(block.id.clone());
                }
                let about = self.attached.get_mut(&session);
                if let Some(about) = about.filter(|about| about.block(&block.id).is_none()) {
                    about.blocks.push(block);
                }
                Vec::new()
            }
            Event::Relabel { session, label } => self.relabel(session, label),
            Event::Arrange { session, how } => self.arrange(session, how),
            Event::End(session) => self.end(session),
            Event::Closing { session, block } => self.close_by_hand(&session, block),
            Event::Closed { session, block } => self.closed(&session, block),
            Event::Left(session) => self.leave(session),
            Event::Title {
                session,
                block,
                label,
            } => self.title(&session, block, label),
            Event::Detach(session) => match self.attached.get(&session) {
                Some(about) if about.host != HERE => self.closing(&session, open, now),
                _ => Vec::new(),
            },
            Event::Move { session, block, to } => self.move_block(session, block, to),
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

    /// The attached sessions that nothing here keeps, by id. What keeps one
    /// is a block of it, `open` here or on its way, blocks of apps that its
    /// watch has yet to tell of, and a workspace that `stays`. Once it ended
    /// or was detached, only its open blocks do.
    pub fn unkept(&self, open: impl Fn(&str) -> bool, stays: impl Fn(&str) -> bool) -> Vec<String> {
        let kept = |id: &str, about: &Attached| {
            open(id) || (about.ended.is_none() && (about.apps || stays(id)))
        };
        let unkept = self.attached.iter().filter(|(id, about)| !kept(id, about));
        let mut unkept: Vec<String> = unkept.map(|(id, _)| id.clone()).collect();
        unkept.sort();
        unkept
    }

    /// Whether the block was asked to move and its watch has not answered.
    pub fn is_moving(&self, endpoint: &str, block: &str) -> bool {
        let key = (endpoint.to_owned(), block.to_owned());
        self.moving.contains_key(&key)
    }

    /// Whether the session's workspace is still that session's, or is to be
    /// once the session is attached.
    pub fn holds(&self, id: &str, now: Instant) -> bool {
        let closing = |at: Instant| now.saturating_duration_since(at) < CLOSING;
        let ended = self.attached.get(id).and_then(|about| about.ended);
        ended.is_none_or(closing)
    }

    /// Whether the session has the block, as its server told last.
    pub fn has(&self, session: &str, block: &str) -> bool {
        let about = self.attached.get(session).filter(|a| a.ended.is_none());
        about.is_some_and(|about| about.block(block).is_some())
    }

    /// What the program in the terminal says of itself.
    pub fn program(&self, session: &str, block: &str) -> Option<&Program> {
        let about = self.attached.get(session)?;
        self.watches.get(&about.endpoint)?.programs.get(block)
    }

    /// What the block of an app says of its window.
    pub fn place(&self, session: &str, block: &str) -> Option<&Place> {
        let about = self.attached.get(session)?;
        self.watches.get(&about.endpoint)?.places.get(block)
    }

    /// The place of a window that this machine had, while none is there and
    /// its app can be opened again.
    pub fn empty(&self, session: &str, block: &str) -> Option<&Place> {
        let here = self.attached.get(session)?.host == HERE;
        let place = self.place(session, block);
        place.filter(|place| here && place.shown == Some(false) && place.name.is_some())
    }

    /// Whether the block's window may be closed here. A placeholder may not
    /// while its window is open or its block has yet to say: nobody here sees
    /// what the app asks then, as about unsaved work.
    pub fn closes(&self, session: &str, block: &str) -> bool {
        let about = self.attached.get(session).and_then(|a| a.block(block));
        let app = about.is_some_and(|b| b.kind == Kind::Wayland);
        let gone = |place: &Place| place.shown != Some(true);
        !app || self.ours.contains(block) || self.place(session, block).is_some_and(gone)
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

    fn attach(&mut self, id: &str, mut about: Attached) -> Vec<Effect> {
        let known = self.attached.get(id);
        if known.is_some_and(|known| known.ended.is_none()) {
            return Vec::new();
        }
        let apps = |b: &mut Block| b.kind == Kind::Wayland;
        about.apps = about.blocks.extract_if(.., apps).count() > 0;
        let (endpoint, blocks) = (about.endpoint.clone(), about.blocks.clone());
        self.attached.insert(id.to_owned(), about);
        let mut effects = Vec::new();
        if !self.watches.contains_key(&endpoint) {
            effects.push(Effect::Watch(endpoint));
        }
        effects.extend(blocks.into_iter().map(|block| Effect::Open {
            session: id.to_owned(),
            block: block.id,
            why: Why::Attached,
        }));
        effects
    }

    fn seen(
        &mut self,
        endpoint: &str,
        seen: Seen,
        open: &[(String, String)],
        now: Instant,
    ) -> Vec<Effect> {
        let open_in = self.open_in(open);
        let mut effects = Vec::new();
        for (id, others) in &seen.sessions {
            let Some(session) = self.attached.get_mut(id) else {
                continue;
            };
            match others {
                Some(others) => session.others.clone_from(others),
                None if session.ended.is_none() => {
                    if session.blocks.iter().any(|b| b.kind.portable()) {
                        let text = format!("{} was ended on {}", session.name, session.machine());
                        effects.push(Effect::Say(Said::News(text)));
                    }
                    session.ended = Some(now);
                }
                None => {}
            }
        }
        effects.extend(self.shut(endpoint, &seen));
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
            if self.attached.get(to).is_none_or(|a| a.ended.is_some()) {
                let name = seen.labels.get(to).cloned().unwrap_or_default();
                self.take_in(endpoint, to, name, about.host.clone());
            }
            effects.extend(self.rehome(key.0, key.1, to.clone(), false));
        }
        // Until all that was arranged here is so there, that stands.
        let watch = self.watches.get(endpoint);
        let latest = watch.is_some_and(|watch| watch.arranged == seen.arranged);
        for (id, blocks) in sorted(seen.blocks) {
            let Some(session) = self.attached.get_mut(&id) else {
                continue;
            };
            if session.endpoint != endpoint || session.ended.is_some() {
                continue;
            }
            // Only what the server changed: a stack made here stays until
            // the session's layout says otherwise.
            let mut restacked = Vec::new();
            for known in &mut session.blocks {
                let now = blocks.iter().find(|b| b.id == known.id);
                known.alone = now.map_or(known.alone, |now| now.alone);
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
            let order: Vec<String> = blocks.iter().map(|b| b.id.clone()).collect();
            let place = |known: &Block| order.iter().position(|id| *id == known.id);
            session.reordered |= !session.blocks.iter().filter_map(place).is_sorted();
            if latest && std::mem::take(&mut session.reordered) {
                effects.push(Effect::Order(id.clone()));
            }
            let (came, here) = (session.apps, session.host == HERE);
            let told = |b: &Block| b.kind != Kind::Wayland || seen.places.contains_key(&b.id);
            session.apps = came && !blocks.iter().all(told);
            let mut new = blocks;
            new.retain(|b| session.block(&b.id).is_none() && !seen.closed.contains(&b.id));
            new.retain(told);
            session.blocks.extend(new.iter().cloned());
            session
                .blocks
                .sort_by_key(|known| place(known).unwrap_or(order.len()));
            for block in new {
                let opener = || opened_from(&order, &session.blocks, &block);
                let maker = seen.makers.get(&block.id).cloned().or_else(opener);
                let key = (endpoint.to_owned(), block.id);
                if open_in.contains_key(&key) {
                    continue;
                }
                let why = match seen.places.get(&key.1) {
                    // Made elsewhere (`rex run`).
                    None => Why::Made { by: maker },
                    // Left here by an app that nothing can open again.
                    Some(Place {
                        name: None,
                        shown: Some(false),
                        ..
                    }) if came && here => {
                        let (endpoint, block) = key;
                        let ask = Ask::Close(block);
                        effects.push(Effect::Ask { endpoint, ask });
                        continue;
                    }
                    Some(_) if came => Why::Attached,
                    Some(_) => Why::Elsewhere,
                };
                effects.push(Effect::Open {
                    session: id.clone(),
                    block: key.1,
                    why,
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
        if let Some(watch) = self.watches.get_mut(endpoint) {
            (watch.programs, watch.places) = (seen.programs, seen.places);
        }
        effects
    }

    /// Forgets the blocks the server no longer has. The window of a terminal,
    /// a page or a placeholder is its program's to close. An app runs here
    /// whatever the server lost: its window goes only with a block that was
    /// closed.
    fn shut(&mut self, endpoint: &str, seen: &Seen) -> Vec<Effect> {
        let mut effects = Vec::new();
        let ours = self.attached.iter_mut();
        for (id, about) in ours.filter(|(_, about)| about.endpoint == endpoint) {
            let read = seen.blocks.contains_key(id);
            let closed = |b: &Block| seen.closed.contains(&b.id);
            let gone = |b: &mut Block| closed(b) || (read && !seen.homes.contains_key(&b.id));
            for block in about.blocks.extract_if(.., gone) {
                if self.ours.remove(&block.id) && closed(&block) {
                    effects.push(Effect::Shut {
                        session: id.clone(),
                        block: block.id,
                    });
                }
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
            let followed = self.attached.iter();
            let followed = followed.filter(|(_, s)| mine(s) && s.ended.is_none());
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

    /// The session is over here: it stays attached, flagged, while its
    /// windows close.
    fn closing(&mut self, id: &str, open: &[(String, String)], now: Instant) -> Vec<Effect> {
        let Some(about) = self.attached.get_mut(id) else {
            return Vec::new();
        };
        about.ended.get_or_insert(now);
        let windows = open.iter().filter(|(s, _)| s == id);
        let shut = windows.map(|(session, block)| Effect::Shut {
            session: session.clone(),
            block: block.clone(),
        });
        shut.collect()
    }

    fn close_by_hand(&self, session: &str, block: String) -> Vec<Effect> {
        let about = self.attached.get(session).filter(|a| a.ended.is_none());
        let shown = about.filter(|a| a.block(&block).is_some() && !self.ours.contains(&block));
        let asked = shown.and_then(|a| self.ask(a.endpoint.clone(), Ask::Close(block)));
        asked.into_iter().collect()
    }

    /// The block of an app's window goes with it, however it closed. It is
    /// known until the server says that it is gone, so that nothing opens for
    /// it.
    fn closed(&mut self, session: &str, block: String) -> Vec<Effect> {
        // Of one that moved, the session it left has none.
        let about = self.attached.get(session);
        let about = about.filter(|a| a.block(&block).is_some() && self.ours.remove(&block));
        let asked = about.and_then(|a| self.ask(a.endpoint.clone(), Ask::Went(block)));
        asked.into_iter().collect()
    }

    fn leave(&mut self, id: String) -> Vec<Effect> {
        let left = self.attached.remove(&id);
        let Some(about) = left.filter(|about| about.ended.is_none()) else {
            return Vec::new();
        };
        let asked = self.ask(about.endpoint, Ask::EndEmpty(id.clone()));
        asked.into_iter().chain([Effect::Forget(id)]).collect()
    }

    fn title(&mut self, session: &str, block: String, label: String) -> Vec<Effect> {
        let about = self.attached.get_mut(session);
        let Some(about) = about.filter(|a| a.ended.is_none()) else {
            return Vec::new();
        };
        let known = about.blocks.iter_mut().find(|b| b.id == block);
        let Some(known) = known.filter(|known| known.label != label) else {
            return Vec::new();
        };
        known.label.clone_from(&label);
        let endpoint = about.endpoint.clone();
        let asked = self.ask(endpoint, Ask::Title { block, label });
        asked.into_iter().collect()
    }

    /// A watch answered an [`Ask::End`]: the windows close.
    fn ended(
        &mut self,
        id: &str,
        how: Result<(), String>,
        open: &[(String, String)],
        now: Instant,
    ) -> Vec<Effect> {
        let name = self.attached.get(id).map(|session| &session.name);
        match (how, name) {
            (Ok(()), Some(name)) => {
                let text = format!("ended {name}");
                let mut effects = self.closing(id, open, now);
                effects.push(Effect::Forget(id.to_owned()));
                effects.push(Effect::Say(Said::Done(text)));
                effects
            }
            (Ok(()), None) => vec![Effect::Forget(id.to_owned())],
            (Err(why), Some(name)) => {
                let text = format!("{name} was not ended · {why}");
                vec![Effect::Say(Said::News(text))]
            }
            (Err(_), None) => Vec::new(),
        }
    }

    /// A watch answered an [`Ask::Move`]: the window stays where it went, or
    /// goes back.
    fn moved(&mut self, endpoint: String, block: String, went: Result<(), String>) -> Vec<Effect> {
        let key = (endpoint, block);
        let Some(Moving { to, host }) = self.moving.remove(&key) else {
            return Vec::new();
        };
        let (endpoint, block) = key;
        if went.is_err() {
            return vec![Effect::Shake { endpoint, block }];
        }
        if !self.attached.contains_key(&to) {
            self.take_in(&endpoint, &to, String::new(), host);
        }
        let rehomed = self.rehome(endpoint, block, to, true);
        rehomed.into_iter().collect()
    }

    /// Attaches a session a block of ours went to.
    fn take_in(&mut self, endpoint: &str, session: &str, name: String, host: String) {
        let about = Attached::new(name, host, endpoint.to_owned(), Vec::new());
        self.attached.insert(session.to_owned(), about);
    }

    /// Files `block` under attached session `to`.
    fn rehome(
        &mut self,
        endpoint: String,
        block: String,
        to: String,
        asked: bool,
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
        about
            .blocks
            .extend(known.filter(|b| about.block(&b.id).is_none()));
        Some(Effect::Rehome {
            name: about.name.clone(),
            endpoint,
            block,
            to,
            asked,
        })
    }

    /// Asks the session's server to arrange a block as it was arranged
    /// here. What is known of its blocks waits for the server to show it:
    /// until then the arrangement here stands, and it stands alone if the
    /// server refuses.
    fn arrange(&mut self, session: String, how: Arrange) -> Vec<Effect> {
        let about = self.attached.get(&session).filter(|a| a.ended.is_none());
        let Some(endpoint) = about.map(|about| about.endpoint.clone()) else {
            return Vec::new();
        };
        let Some(watch) = self.watches.get_mut(&endpoint) else {
            return Vec::new();
        };
        watch.arranged += 1;
        let ask = Ask::Arrange { session, how };
        vec![Effect::Ask { endpoint, ask }]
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

    fn move_block(&mut self, session: String, block: String, to: String) -> Vec<Effect> {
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
            to: to.clone(),
            host: about.host.clone(),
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
            Ask::Arrange { .. } => {
                if let Some(watch) = self.watches.get_mut(&endpoint) {
                    watch.arranged = watch.arranged.saturating_sub(1);
                }
                Vec::new()
            }
            Ask::Follow(_)
            | Ask::EndEmpty(_)
            | Ask::Close(_)
            | Ask::Went(_)
            | Ask::Title { .. } => Vec::new(),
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
            alone: true,
        }
    }

    fn page(id: &str) -> Block {
        Block {
            kind: Kind::Web,
            ..block(id)
        }
    }

    fn app(id: &str) -> Block {
        Block {
            kind: Kind::Wayland,
            ..block(id)
        }
    }

    /// What the block of a window of Maps says on its own machine.
    const MAPS: Place = Place {
        app: String::new(),
        name: None,
        shown: Some(true),
    };

    fn of_apps(endpoint: &str, blocks: &[&str]) -> Attached {
        Attached {
            blocks: blocks.iter().map(|b| app(b)).collect(),
            ..about("one", endpoint, &[])
        }
    }

    fn about(name: &str, endpoint: &str, blocks: &[&str]) -> Attached {
        let host = if endpoint == SOCK { HERE } else { "fox" };
        let blocks = blocks.iter().map(|b| block(b)).collect();
        Attached::new(name.into(), host.into(), endpoint.into(), blocks)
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

    fn opens(session: &str, block: &str, why: Why) -> Effect {
        Effect::Open {
            session: session.into(),
            block: block.into(),
            why,
        }
    }

    const ELSEWHERE: Why = Why::Made { by: None };

    fn rehome(block: &str, to: &str, name: &str, asked: bool) -> Effect {
        Effect::Rehome {
            endpoint: FOX.into(),
            block: block.into(),
            to: to.into(),
            name: name.into(),
            asked,
        }
    }

    fn shut(session: &str, block: &str) -> Effect {
        Effect::Shut {
            session: session.into(),
            block: block.into(),
        }
    }

    fn close(block: &str) -> Effect {
        ask(FOX, Ask::Close(block.into()))
    }

    fn went(block: &str) -> Effect {
        ask(FOX, Ask::Went(block.into()))
    }

    /// What comes of a session on fox that nothing here keeps.
    fn let_go(session: &str) -> [Effect; 2] {
        let id = session.to_owned();
        [ask(FOX, Ask::EndEmpty(id.clone())), Effect::Forget(id)]
    }

    fn news(text: &str) -> Effect {
        Effect::Say(Said::News(text.into()))
    }

    fn move_block(session: &str, block: &str, to: &str) -> Event {
        Event::Move {
            session: session.into(),
            block: block.into(),
            to: to.into(),
        }
    }

    fn moved(block: &str, went: Result<(), String>) -> Event {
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
        /// The sessions whose workspaces stay with nothing of them open.
        staying: Vec<&'static str>,
    }

    impl Desk {
        fn new() -> Desk {
            Desk {
                sessions: Sessions::default(),
                now: Instant::now(),
                open: Vec::new(),
                staying: Vec::new(),
            }
        }

        fn take(&mut self, event: Event) -> Vec<Effect> {
            let mut effects = self.act(event);
            effects.extend(self.let_go());
            effects
        }

        fn let_go(&mut self) -> Vec<Effect> {
            let open = |id: &str| self.open.iter().any(|(s, _)| s == id);
            let unkept = self.sessions.unkept(open, |id| self.staying.contains(&id));
            let left = unkept.into_iter().map(Event::Left);
            left.flat_map(|event| self.act(event)).collect()
        }

        fn act(&mut self, event: Event) -> Vec<Effect> {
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
                    Effect::Shut { session, block } => {
                        let of = |(s, b): &mut (String, String)| s == session && b == block;
                        let gone = self.open.extract_if(.., of);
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
                effects.extend(self.act(event));
            }
            effects
        }

        fn attach(&mut self, id: &str, about: Attached) -> Vec<Effect> {
            let id = id.to_owned();
            self.take(Event::Attach { id, about })
        }

        /// An app's window that became a block of the session here.
        fn app(&mut self, session: &str, id: &str) {
            let (session, block) = (session.to_owned(), app(id));
            self.open.push((session.clone(), id.to_owned()));
            assert!(self.take(Event::Made { session, block }).is_empty());
        }

        fn close_by_hand(&mut self, session: &str, block: &str) -> Vec<Effect> {
            self.take(Event::Closing {
                session: session.into(),
                block: block.into(),
            })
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
            let mut seen = Box::<Seen>::default();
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

        /// The session as its server has it, `closed` closed there since.
        fn shows(&mut self, id: &str, blocks: Vec<Block>, closed: &[&str]) -> Vec<Effect> {
            let mut seen = Box::<Seen>::default();
            seen.sessions.push((id.to_owned(), Some(Vec::new())));
            let homes = blocks.iter().map(|b| (b.id.clone(), id.to_owned()));
            seen.homes.extend(homes);
            seen.blocks.insert(id.to_owned(), blocks);
            seen.closed.extend(closed.iter().map(|b| (*b).to_owned()));
            let endpoint = FOX.to_owned();
            self.take(Event::Seen { endpoint, seen })
        }

        /// Session [`A`] as its server has it, and what of its blocks of apps
        /// said what they are.
        fn told(
            &mut self,
            endpoint: &str,
            blocks: Vec<Block>,
            places: &[(&str, Place)],
        ) -> Vec<Effect> {
            self.told_in(A, endpoint, blocks, places)
        }

        fn told_in(
            &mut self,
            id: &str,
            endpoint: &str,
            blocks: Vec<Block>,
            places: &[(&str, Place)],
        ) -> Vec<Effect> {
            let mut seen = Box::<Seen>::default();
            seen.sessions.push((id.to_owned(), Some(Vec::new())));
            let homes = blocks.iter().map(|b| (b.id.clone(), id.to_owned()));
            seen.homes.extend(homes);
            seen.blocks.insert(id.to_owned(), blocks);
            let places = places.iter().cloned();
            seen.places
                .extend(places.map(|(block, place)| (block.to_owned(), place)));
            let endpoint = endpoint.to_owned();
            self.take(Event::Seen { endpoint, seen })
        }

        /// The session is gone from its server, `closed` closed first.
        fn gone(&mut self, id: &str, closed: &[&str]) -> Vec<Effect> {
            let mut seen = Box::<Seen>::default();
            seen.sessions.push((id.to_owned(), None));
            seen.closed.extend(closed.iter().map(|b| (*b).to_owned()));
            let endpoint = FOX.to_owned();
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
        desk.attach(A, about("one", FOX, &["block:1", "block:2"]));
        let effects = desk.attach(B, about("two", FOX, &["block:3"]));
        assert_eq!(effects.last(), Some(&follow(FOX, &[A, B])));
        desk
    }

    #[test]
    fn attaching_starts_one_watch_and_opens_each_block() {
        let mut desk = Desk::new();
        let effects = desk.attach(A, about("one", FOX, &["block:1", "block:2"]));
        assert_eq!(
            effects,
            [
                Effect::Watch(FOX.into()),
                opens(A, "block:1", Why::Attached),
                opens(A, "block:2", Why::Attached),
                follow(FOX, &[A]),
            ]
        );
        let effects = desk.attach(B, about("two", FOX, &["block:3"]));
        assert_eq!(
            effects,
            [opens(B, "block:3", Why::Attached), follow(FOX, &[A, B]),]
        );
    }

    #[test]
    fn a_session_attached_already_is_as_it_was_known() {
        let mut desk = desk();
        let again = about("renamed", FOX, &["block:1", "block:9"]);
        assert!(desk.attach(A, again).is_empty(), "its watch tells the rest");
        assert_eq!(desk.sessions.get(A).unwrap().name, "one");
        assert_eq!(desk.blocks(A), ["block:1", "block:2"]);
    }

    #[test]
    fn a_placeholder_opens_for_another_desktop_s_window_once_it_said_what_it_is() {
        let mut desk = Desk::new();
        let mixed = Attached {
            blocks: vec![app("block:maps"), block("block:1")],
            ..about("one", FOX, &[])
        };
        let effects = desk.attach(A, mixed);
        assert!(effects.contains(&opens(A, "block:1", Why::Attached)));
        let blocks = || vec![app("block:maps"), block("block:1")];
        assert!(desk.shows(A, blocks(), &[]).is_empty());
        let maps = opens(A, "block:maps", Why::Attached);
        assert_eq!(desk.told(FOX, blocks(), &[("block:maps", MAPS)]), [maps]);
        assert_eq!(desk.blocks(A), ["block:maps", "block:1"]);
    }

    #[test]
    fn a_placeholder_for_a_window_that_opened_since_comes_from_nobody_here() {
        let mut desk = desk();
        let blocks = || vec![block("block:1"), block("block:2"), app("block:maps")];
        assert!(desk.shows(A, blocks(), &[]).is_empty());
        let maps = opens(A, "block:maps", Why::Elsewhere);
        assert_eq!(desk.told(FOX, blocks(), &[("block:maps", MAPS)]), [maps]);
    }

    #[test]
    fn a_session_of_apps_alone_stays_until_they_said_what_they_are() {
        let mut desk = Desk::new();
        let effects = desk.attach(A, of_apps(FOX, &["block:maps"]));
        assert_eq!(effects, [Effect::Watch(FOX.into()), follow(FOX, &[A])]);
        let maps = || vec![app("block:maps")];
        assert!(desk.shows(A, maps(), &[]).is_empty());
        desk.told(FOX, maps(), &[("block:maps", MAPS)]);
        assert_eq!(desk.windows_of("block:maps"), [A]);
        assert_eq!(desk.closed("block:maps")[..2], let_go(A));
    }

    #[test]
    fn what_a_window_left_goes_when_its_own_machine_cannot_open_it_again() {
        let left = |name, shown| Place {
            name,
            shown,
            ..Place::default()
        };
        let comes_back = |endpoint, place| {
            let mut desk = Desk::new();
            desk.attach(A, of_apps(endpoint, &["block:maps"]));
            desk.told(endpoint, vec![app("block:maps")], &[("block:maps", place)])
        };
        let named = || Some("Maps".to_owned());
        let gone = Some(false);
        let effects = comes_back(SOCK, left(None, gone));
        assert_eq!(effects[0], ask(SOCK, Ask::Close("block:maps".into())));
        assert_eq!(effects[1], ask(SOCK, Ask::EndEmpty(A.into())));
        let stays = [opens(A, "block:maps", Why::Attached)];
        assert_eq!(comes_back(SOCK, left(named(), gone)), stays);
        assert_eq!(comes_back(SOCK, left(None, Some(true))), stays);
        assert_eq!(comes_back(SOCK, left(None, None)), stays, "it may be there");
        assert_eq!(comes_back(FOX, left(None, gone)), stays, "not ours to say");
    }

    #[test]
    fn no_placeholder_opens_for_a_window_that_is_here_nor_while_its_block_closes() {
        let mut desk = desk();
        desk.app(B, "block:maps");
        let blocks = || vec![block("block:3"), app("block:maps")];
        let mut told = || desk.told_in(B, FOX, blocks(), &[("block:maps", MAPS)]);
        assert!(told().is_empty());
        desk.closed("block:maps");
        let mut told = || desk.told_in(B, FOX, blocks(), &[("block:maps", MAPS)]);
        assert!(told().is_empty());
    }

    #[test]
    fn a_placeholder_is_closed_here_only_once_its_window_is_gone() {
        let mut desk = Desk::new();
        desk.attach(A, of_apps(FOX, &["block:maps"]));
        let maps = || vec![app("block:maps")];
        desk.told(FOX, maps(), &[("block:maps", MAPS)]);
        assert!(!desk.sessions.closes(A, "block:maps"));
        // A new connection, on which it has yet to be asked.
        desk.told(FOX, maps(), &[]);
        assert_eq!(desk.windows_of("block:maps"), [A]);
        assert!(!desk.sessions.closes(A, "block:maps"));
        let shown = Some(false);
        let left = [("block:maps", Place { shown, ..MAPS })];
        desk.told(FOX, maps(), &left);
        assert!(desk.sessions.closes(A, "block:maps"));
        assert_eq!(desk.close_by_hand(A, "block:maps"), [close("block:maps")]);
        desk.app(A, "block:gimp");
        let blocks = vec![block("block:1"), app("block:gimp")];
        desk.told(FOX, blocks, &[("block:gimp", MAPS)]);
        assert!(
            desk.sessions.closes(A, "block:gimp"),
            "a window here may be"
        );
        assert!(desk.sessions.closes(A, "block:1"), "and a terminal");
    }

    #[test]
    fn a_place_is_empty_where_its_window_was_while_no_desktop_has_it() {
        let left = Place {
            name: Some("Maps".into()),
            shown: Some(false),
            ..MAPS
        };
        let empty = |endpoint, place| {
            let mut desk = Desk::new();
            desk.attach(A, of_apps(endpoint, &["block:maps"]));
            desk.told(endpoint, vec![app("block:maps")], &[("block:maps", place)]);
            desk.sessions.empty(A, "block:maps").is_some()
        };
        assert!(empty(SOCK, left.clone()));
        assert!(!empty(FOX, left.clone()), "its app is on fox");
        let shown = Some(true);
        assert!(!empty(SOCK, Place { shown, ..left }));
    }

    #[test]
    fn a_block_that_does_not_say_whether_its_window_is_there_is_closed_by_hand_alone() {
        let mut desk = Desk::new();
        desk.attach(A, of_apps(SOCK, &["block:maps"]));
        let about = serde_json::json!({"app": "maps", "host": "fox", "desktop": "1/2/3/4"});
        let of_before = [("block:maps", Place::of(&about))];
        desk.told(SOCK, vec![app("block:maps")], &of_before);
        assert_eq!(desk.windows_of("block:maps"), [A]);
        assert!(desk.sessions.empty(A, "block:maps").is_none());
        assert!(desk.sessions.closes(A, "block:maps"));
    }

    #[test]
    fn a_session_with_no_window_left_is_to_end_and_its_watch_goes_with_the_last() {
        let mut desk = desk();
        assert!(desk.closed("block:1").is_empty());
        assert!(desk.sessions.contains_key(A));
        let mut effects = let_go(A).to_vec();
        effects.push(follow(FOX, &[B]));
        assert_eq!(desk.closed("block:2"), effects);
        assert!(!desk.sessions.contains_key(A));
        let mut effects = let_go(B).to_vec();
        effects.extend([follow(FOX, &[]), Effect::Unwatch(FOX.into())]);
        assert_eq!(desk.closed("block:3"), effects);
        assert!(desk.sessions.is_idle());
    }

    #[test]
    fn a_session_with_nothing_open_is_kept_while_its_workspace_stays_unless_it_ended() {
        let mut desk = desk();
        desk.staying = vec![A, B];
        assert!(desk.closed("block:3").is_empty());
        assert!(desk.sessions.contains_key(B));
        desk.take(ended(A));
        assert!(!desk.sessions.contains_key(A));
        desk.staying.clear();
        assert_eq!(desk.let_go()[..2], let_go(B));
    }

    #[test]
    fn a_session_detached_or_ended_is_not_to_end_with_its_last_window() {
        let mut desk = desk();
        let mut effects = desk.take(Event::Detach(A.into()));
        effects.extend(desk.take(ended(B)));
        assert!(desk.open.is_empty() && desk.sessions.is_idle());
        let ends = |ask: &Ask| matches!(ask, Ask::EndEmpty(_));
        assert!(!effects
            .iter()
            .any(|e| matches!(e, Effect::Ask { ask, .. } if ends(ask))));
    }

    #[test]
    fn a_session_that_comes_back_with_nothing_to_open_is_to_end() {
        let mut desk = desk();
        let effects = desk.attach("session:c", about("three", FOX, &[]));
        assert_eq!(effects[1..3], let_go("session:c"));
        assert!(!desk.sessions.contains_key("session:c"));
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
                shut(A, "block:1"),
                shut(A, "block:2"),
                Effect::Forget(A.into()),
                Effect::Say(Said::Done("ended one".into())),
                follow(FOX, &[B]),
            ]
        );
        assert!(!desk.sessions.contains_key(A));
    }

    #[test]
    fn a_watch_goes_with_the_last_session_ended_on_its_server() {
        let mut desk = Desk::new();
        desk.attach(A, about("one", FOX, &["block:1"]));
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
        assert_eq!(desk.sessions.get(A).unwrap().ended, None);
    }

    #[test]
    fn a_detached_session_is_followed_no_more_and_attached_anew_while_its_windows_close() {
        let mut sessions = Sessions::default();
        let now = Instant::now();
        let attach = || Event::Attach {
            id: A.into(),
            about: about("one", FOX, &["block:1"]),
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
            [shut(A, "block:1"), follow(FOX, &[])]
        );
        let mut seen = Box::<Seen>::default();
        seen.blocks
            .insert(A.to_owned(), vec![block("block:1"), block("block:9")]);
        let seen = Event::Seen {
            endpoint: FOX.into(),
            seen,
        };
        assert!(sessions.transition(seen, &open, now).is_empty());
        let effects = sessions.transition(attach(), &open, now);
        assert!(effects.contains(&opens(A, "block:1", Why::Attached)));
        assert!(effects.contains(&follow(FOX, &[A])));
        assert_eq!(sessions.get(A).unwrap().ended, None);
    }

    #[test]
    fn a_session_that_ended_keeps_its_workspace_only_while_its_windows_close() {
        let mut desk = desk();
        let now = desk.now;
        assert!(desk.sessions.holds(A, now));
        assert!(desk.sessions.holds("session:awaited", now));
        let open = desk.open.clone();
        desk.sessions.transition(ended(A), &open, now);
        assert!(desk.sessions.holds(A, now));
        assert!(!desk.sessions.has(A, "block:1"), "its blocks are gone");
        assert!(!desk.sessions.holds(A, now + CLOSING));
    }

    #[test]
    fn a_session_with_no_watch_cannot_be_ended() {
        let mut sessions = Sessions::default();
        let id = A.to_owned();
        let about = about("one", FOX, &["block:1"]);
        let attach = Event::Attach { id, about };
        let now = Instant::now();
        sessions.transition(attach, &[], now);
        assert_eq!(
            sessions.transition(Event::End(A.into()), &[], now),
            [news("one was not ended · its machine is not answering")]
        );
    }

    #[test]
    fn a_terminal_or_a_page_takes_its_block_along_only_when_closed_by_hand() {
        let mut desk = desk();
        let kept = || vec![block("block:1"), page("block:p"), app("block:theirs")];
        let mut all = kept();
        all.push(block("block:2"));
        desk.shows(A, all, &[]);
        assert!(desk.closed("block:2").is_empty(), "as at logout");
        for closed in ["block:1", "block:p"] {
            assert_eq!(desk.close_by_hand(A, closed), [close(closed)]);
        }
        desk.closed("block:1");
        assert!(desk.shows(A, kept(), &[]).is_empty(), "yet to be told");
        assert!(desk.close_by_hand(A, "block:none").is_empty());
        assert!(desk.close_by_hand("session:none", "block:1").is_empty());
    }

    #[test]
    fn a_window_closed_after_its_session_was_detached_leaves_its_block() {
        let mut desk = desk();
        let (open, now) = (desk.open.clone(), desk.now);
        desk.sessions
            .transition(Event::Detach(B.into()), &open, now);
        assert!(desk.close_by_hand(B, "block:3").is_empty());
    }

    #[test]
    fn only_a_session_ended_on_purpose_is_said_to_have_ended() {
        let says = |effects: &[Effect]| effects.iter().any(|e| matches!(e, Effect::Say(_)));
        let mut desk = desk();
        let mut told = desk.close_by_hand(B, "block:3");
        told.extend(desk.closed("block:3"));
        assert!(!says(&told), "{told:?}");
        assert!(says(&desk.take(ended(A))));
    }

    #[test]
    fn an_app_s_window_takes_its_block_along_however_it_closes() {
        let mut desk = desk();
        desk.app(B, "block:maps");
        assert_eq!(desk.blocks(B), ["block:3", "block:maps"]);
        assert!(desk.close_by_hand(B, "block:maps").is_empty());
        assert_eq!(desk.closed("block:maps"), [went("block:maps")]);
        assert_eq!(
            desk.blocks(B),
            ["block:3", "block:maps"],
            "until it is gone"
        );
        desk.app(B, "block:gimp");
        desk.closed("block:3");
        assert!(desk.sessions.contains_key(B), "it still has a window");
        let effects = desk.closed("block:gimp");
        assert_eq!(effects[0], went("block:gimp"), "before it is to end");
        assert_eq!(effects[1..3], let_go(B));
    }

    #[test]
    fn a_session_stays_attached_while_a_block_is_made_in_it() {
        let mut desk = desk();
        let making = (B.to_owned(), String::new());
        desk.open.push(making.clone());
        assert!(desk.closed("block:3").is_empty());
        assert!(desk.sessions.contains_key(B));
        desk.open.retain(|open| *open != making);
        let (session, block) = making;
        let effects = desk.take(Event::Closed { session, block });
        assert_eq!(effects[..2], let_go(B));
    }

    #[test]
    fn an_app_s_window_is_closed_with_its_session() {
        let mut desk = desk();
        desk.app(A, "block:maps");
        let effects = desk.take(ended(A));
        assert!(effects.contains(&shut(A, "block:maps")));
    }

    #[test]
    fn an_app_s_window_closes_when_its_block_is_closed_and_not_when_it_is_lost() {
        let mut desk = desk();
        desk.app(A, "block:maps");
        desk.app(A, "block:gimp");
        let left = || vec![block("block:1"), block("block:2")];
        assert_eq!(
            desk.shows(A, left(), &["block:maps"]),
            [shut(A, "block:maps")]
        );
        assert_eq!(desk.windows_of("block:gimp"), [A]);
        assert!(!desk.sessions.has(A, "block:gimp"));
        assert!(desk.sessions.has(A, "block:1"));
    }

    #[test]
    fn an_app_s_window_closes_with_a_session_ended_elsewhere_and_outlives_one_lost() {
        let mut desk = desk();
        desk.app(A, "block:maps");
        desk.app(B, "block:gimp");
        let effects = desk.gone(A, &["block:1", "block:2", "block:maps"]);
        assert!(effects.contains(&shut(A, "block:maps")));
        desk.gone(B, &[]);
        assert_eq!(desk.windows_of("block:gimp"), [B]);
        assert!(!desk.sessions.has(B, "block:gimp"));
    }

    #[test]
    fn a_window_s_new_title_is_told_once_as_its_block_s_label() {
        let mut desk = desk();
        desk.app(A, "block:maps");
        let title = |block: &str| Event::Title {
            session: A.into(),
            block: block.into(),
            label: "Oslo".into(),
        };
        let told = Ask::Title {
            block: "block:maps".into(),
            label: "Oslo".into(),
        };
        assert_eq!(desk.take(title("block:maps")), [ask(FOX, told)]);
        assert!(desk.take(title("block:maps")).is_empty());
        assert!(desk.take(title("block:none")).is_empty());
    }

    #[test]
    fn what_a_terminal_runs_is_known_while_its_server_tells() {
        let mut desk = desk();
        let claude = Program {
            app: "claude".into(),
            ..Program::default()
        };
        let mut seen = Box::<Seen>::default();
        seen.programs.insert("block:1".into(), claude.clone());
        let tell = |seen| Event::Seen {
            endpoint: FOX.into(),
            seen,
        };
        desk.take(tell(seen));
        assert_eq!(desk.sessions.program(A, "block:1"), Some(&claude));
        assert_eq!(desk.sessions.program(A, "block:2"), None);
        assert_eq!(desk.sessions.program("session:none", "block:1"), None);
        desk.take(tell(Box::default()));
        assert_eq!(desk.sessions.program(A, "block:1"), None);
    }

    #[test]
    fn a_stack_changed_on_the_server_is_told_once_for_the_blocks_it_changed() {
        let mut desk = desk();
        let apart = || vec![block("block:1"), block("block:2")];
        let stacked = || {
            let mut blocks = apart();
            blocks[1].over = Some("block:1".into());
            blocks
        };
        assert!(desk.shows(A, apart(), &[]).is_empty(), "as it was known");
        let stack = Effect::Stack {
            session: A.into(),
            blocks: vec!["block:2".into()],
        };
        assert_eq!(desk.shows(A, stacked(), &[]), std::slice::from_ref(&stack));
        assert_eq!(
            desk.sessions.get(A).unwrap().blocks[1].over.as_deref(),
            Some("block:1")
        );
        assert!(desk.shows(A, stacked(), &[]).is_empty(), "told once");
        assert_eq!(
            desk.shows(A, apart(), &[]),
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
            let mut seen = Box::<Seen>::default();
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
        assert!(desk.sessions.get(A).unwrap().ended.is_some());
    }

    #[test]
    fn a_session_of_apps_alone_that_ended_elsewhere_is_no_news() {
        let mut desk = Desk::new();
        desk.attach(A, of_apps(FOX, &["block:maps"]));
        desk.told(FOX, vec![app("block:maps")], &[("block:maps", MAPS)]);
        assert_eq!(desk.gone(A, &["block:maps"]), [follow(FOX, &[])]);
    }

    #[test]
    fn a_session_s_machine_is_called_what_a_person_calls_it() {
        assert_eq!(about("one", FOX, &[]).machine(), "fox");
        assert_eq!(about("one", SOCK, &[]).machine(), "this machine");
    }

    #[test]
    fn who_else_is_on_a_session_is_kept_as_its_watch_tells() {
        let mut desk = desk();
        let mut seen = Box::<Seen>::default();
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
    fn a_block_asked_to_move_is_its_new_session_s_once_the_server_says_so() {
        let mut desk = desk();
        let ask_move = || move_block(A, "block:2", B);
        let asked = Ask::Move {
            session: A.into(),
            block: "block:2".into(),
            to: B.into(),
        };
        assert_eq!(desk.take(ask_move()), [ask(FOX, asked)]);
        assert!(desk.sessions.is_moving(FOX, "block:2"));
        assert!(desk.take(ask_move()).is_empty(), "asked once");

        let there: &[(&str, &[&str])] = &[(A, &["block:1"]), (B, &["block:3", "block:2"])];
        assert!(desk.seen(FOX, there).is_empty());
        assert_eq!(desk.windows_of("block:2"), [A]);
        assert_eq!(
            desk.take(moved("block:2", Ok(()))),
            [rehome("block:2", B, "two", true)]
        );
        assert!(!desk.sessions.is_moving(FOX, "block:2"));
        assert!(desk.seen(FOX, there).is_empty());
        assert_eq!(desk.blocks(A), ["block:1"]);
        assert_eq!(desk.blocks(B), ["block:3", "block:2"]);
        assert_eq!(desk.windows_of("block:2"), [B]);
    }

    #[test]
    fn windows_go_in_the_order_that_another_client_gives_their_blocks() {
        let mut desk = desk();
        let there: &[(&str, &[&str])] = &[(A, &["block:2", "block:1"])];
        assert_eq!(desk.seen(FOX, there), [Effect::Order(A.into())]);
        assert_eq!(desk.blocks(A), ["block:2", "block:1"]);
        assert!(desk.seen(FOX, there).is_empty());
    }

    #[test]
    fn until_what_was_arranged_here_is_so_on_the_server_no_window_goes_elsewhere() {
        let mut desk = desk();
        let how = || Arrange::Order(vec!["block:2".into(), "block:1".into()]);
        let session = || A.to_owned();
        let arrange = || Event::Arrange {
            session: session(),
            how: how(),
        };
        let asked = Ask::Arrange {
            session: session(),
            how: how(),
        };
        assert_eq!(desk.take(arrange()), [ask(FOX, asked.clone())]);
        let there: &[(&str, &[&str])] = &[(A, &["block:2", "block:1"])];
        assert!(desk.seen(FOX, there).is_empty());
        let endpoint = FOX.to_owned();
        desk.take(Event::Unsent {
            endpoint,
            ask: asked,
        });
        let there: &[(&str, &[&str])] = &[(A, &["block:1", "block:2"])];
        assert_eq!(desk.seen(FOX, there), [Effect::Order(A.into())]);
    }

    #[test]
    fn an_order_told_before_what_was_arranged_here_is_followed_after_it() {
        let mut desk = desk();
        let session = || B.to_owned();
        let how = || Arrange::Out("block:3".into());
        desk.take(Event::Arrange {
            session: session(),
            how: how(),
        });
        let there: &[(&str, &[&str])] = &[(A, &["block:2", "block:1"])];
        assert!(desk.seen(FOX, there).is_empty());
        let endpoint = FOX.to_owned();
        let ask = Ask::Arrange {
            session: session(),
            how: how(),
        };
        desk.take(Event::Unsent { endpoint, ask });
        assert_eq!(desk.seen(FOX, there), [Effect::Order(A.into())]);
        assert!(desk.seen(FOX, there).is_empty(), "once");
    }

    #[test]
    fn an_app_s_window_that_is_moved_takes_its_block_along() {
        let mut desk = desk();
        desk.app(A, "block:maps");
        desk.take(move_block(A, "block:maps", B));
        let there = [rehome("block:maps", B, "two", true)];
        assert_eq!(desk.take(moved("block:maps", Ok(()))), there);
        assert_eq!(desk.blocks(B), ["block:3", "block:maps"]);
        assert_eq!(desk.closed("block:maps"), [went("block:maps")]);
    }

    #[test]
    fn a_session_let_go_since_a_block_was_asked_into_it_is_attached_again() {
        let mut desk = desk();
        desk.take(move_block(A, "block:2", B));
        desk.closed("block:3");
        assert!(!desk.sessions.contains_key(B));
        assert_eq!(
            desk.take(moved("block:2", Ok(()))),
            [rehome("block:2", B, "", true), follow(FOX, &[A, B]),]
        );
        let again = desk.sessions.get(B).unwrap();
        assert_eq!((again.host.as_str(), again.endpoint.as_str()), ("fox", FOX));
        assert_eq!(desk.blocks(B), ["block:2"]);
    }

    #[test]
    fn a_block_that_would_not_move_shakes() {
        let mut desk = desk();
        desk.take(move_block(A, "block:2", B));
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
        assert!(desk.take(moved("block:2", Ok(()))).is_empty());
        assert_eq!(desk.blocks(A), ["block:1", "block:2"]);
    }

    #[test]
    fn a_block_moved_from_here_keeps_its_label() {
        let mut desk = desk();
        desk.sessions.attached.get_mut(A).unwrap().blocks[1].label = "vim".into();
        desk.take(move_block(A, "block:2", B));
        desk.take(moved("block:2", Ok(())));
        assert_eq!(desk.sessions.get(B).unwrap().blocks[1].label, "vim");
    }

    #[test]
    fn a_block_moved_out_of_a_session_ended_next_keeps_its_window() {
        let mut desk = desk();
        desk.take(move_block(A, "block:2", B));
        desk.take(Event::End(A.into()));
        desk.take(moved("block:2", Ok(())));
        assert!(desk.take(ended(A)).contains(&shut(A, "block:1")));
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
            [rehome("block:2", B, "two", false)]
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
        desk.attach(A, about("one", FOX, &["block:1"]));
        let away = [("block:1", "session:c")];
        assert_eq!(
            desk.seen_with(FOX, &[(A, &[])], &away),
            [
                &[
                    rehome("block:1", "session:c", "three", false),
                    follow(FOX, &[A, "session:c"]),
                ],
                &let_go(A)[..],
                &[follow(FOX, &["session:c"])],
            ]
            .concat()
        );
        let taken = desk.sessions.get("session:c").unwrap();
        assert_eq!((taken.name.as_str(), taken.host.as_str()), ("three", "fox"));
        assert_eq!(desk.blocks("session:c"), ["block:1"]);
        assert!(!desk.sessions.contains_key(A));
        assert_eq!(desk.open, [("session:c".to_owned(), "block:1".to_owned())]);
        assert!(desk.seen_with(FOX, &[], &away).is_empty());
    }

    #[test]
    fn a_session_that_closes_here_is_attached_anew_when_a_block_open_here_goes_into_it() {
        let mut desk = desk();
        desk.app(B, "block:maps");
        desk.take(Event::Detach(B.into()));
        let away = [("block:2", B)];
        let effects = desk.seen_with(FOX, &[(A, &["block:1"])], &away);
        assert_eq!(effects[0], rehome("block:2", B, "three", false));
        assert_eq!(desk.sessions.get(B).unwrap().ended, None);
        assert_eq!(desk.windows_of("block:2"), [B]);
    }

    #[test]
    fn a_block_asked_to_move_goes_where_the_server_has_it_once_its_answer_failed() {
        let mut desk = desk();
        desk.take(move_block(A, "block:2", B));
        let (seen, away): (&[(&str, &[&str])], _) =
            (&[(A, &["block:1"])], [("block:2", "session:c")]);
        assert!(desk.seen_with(FOX, seen, &away).is_empty());
        desk.take(moved("block:2", Err("not found".into())));
        assert_eq!(
            desk.seen_with(FOX, seen, &away)[0],
            rehome("block:2", "session:c", "three", false)
        );
    }

    #[test]
    fn a_terminal_no_session_holds_is_its_client_s_to_close() {
        let mut desk = desk();
        assert!(desk.seen(FOX, &[(A, &["block:1"])]).is_empty());
        assert!(desk.seen(SOCK, &[(B, &["block:2"])]).is_empty());
        assert_eq!(desk.windows_of("block:2"), [A]);
        assert_eq!(desk.blocks(A), ["block:1"]);
    }

    #[test]
    fn a_block_made_elsewhere_opens_once() {
        let mut desk = desk();
        let run: &[(&str, &[&str])] = &[(A, &["block:1", "block:run", "block:2"])];
        assert_eq!(desk.seen(FOX, run), [opens(A, "block:run", ELSEWHERE)]);
        desk.closed("block:run");
        assert!(desk.seen(FOX, run).is_empty(), "its window went by itself");
    }

    #[test]
    fn a_session_s_blocks_go_in_the_server_s_order_and_one_it_shows_not_yet_is_last() {
        let mut desk = desk();
        desk.app(A, "block:app");
        let view: &[(&str, &[&str])] = &[(A, &["block:2", "block:split", "block:1"])];
        desk.seen_with(FOX, view, &[("block:app", A)]);
        assert_eq!(
            desk.blocks(A),
            ["block:2", "block:split", "block:1", "block:app"]
        );
    }

    #[test]
    fn a_block_opened_from_a_file_browser_says_so_by_being_split_from_it() {
        for (kind, alone, by) in [
            (Kind::Screen("files".into()), false, Some("block:2")),
            (Kind::Screen("files".into()), true, None),
            (Kind::Terminal, false, None),
        ] {
            let mut desk = desk();
            let beside = |id: &str, kind| Block {
                kind,
                alone,
                ..block(id)
            };
            let file = beside("block:file", Kind::Screen("viewer".into()));
            let blocks = vec![block("block:1"), beside("block:2", kind.clone()), file];
            let mut seen = Box::<Seen>::default();
            seen.homes = blocks.iter().map(|b| (b.id.clone(), A.into())).collect();
            seen.blocks.insert(A.to_owned(), blocks);
            let known = &mut desk.sessions.attached.get_mut(A).unwrap().blocks;
            known.iter_mut().for_each(|b| b.kind = kind.clone());
            let endpoint = FOX.to_owned();
            let by = by.map(str::to_owned);
            assert_eq!(
                desk.take(Event::Seen { endpoint, seen }),
                [opens(A, "block:file", Why::Made { by })]
            );
        }
    }

    #[test]
    fn a_block_made_elsewhere_says_which_terminal_made_it() {
        let mut desk = desk();
        let mut seen = Box::<Seen>::default();
        let blocks = vec![block("block:1"), block("block:2"), block("block:run")];
        seen.blocks.insert(A.to_owned(), blocks);
        for id in ["block:1", "block:2", "block:run"] {
            seen.homes.insert(id.into(), A.into());
        }
        seen.makers.insert("block:run".into(), "block:1".into());
        let endpoint = FOX.to_owned();
        let by = Some("block:1".to_owned());
        assert_eq!(
            desk.take(Event::Seen { endpoint, seen }),
            [opens(A, "block:run", Why::Made { by })]
        );
    }

    #[test]
    fn a_block_made_from_here_is_opened_by_whoever_asked_for_it() {
        let mut desk = desk();
        let made = |session: &str| Event::Made {
            session: session.into(),
            block: page("block:new"),
        };
        assert!(desk.take(made(A)).is_empty());
        assert!(desk.take(made(A)).is_empty());
        assert_eq!(desk.blocks(A), ["block:1", "block:2", "block:new"]);
        assert!(desk
            .seen(FOX, &[(A, &["block:1", "block:2", "block:new"])])
            .is_empty());
        assert!(desk.take(made("session:none")).is_empty());
    }

    #[test]
    fn a_block_closed_just_after_it_was_seen_opens_no_window() {
        let mut desk = desk();
        let blocks = vec![block("block:1"), block("block:2"), block("block:run")];
        assert!(desk.shows(A, blocks, &["block:run"]).is_empty());
        assert_eq!(desk.blocks(A), ["block:1", "block:2"]);
    }

    #[test]
    fn a_session_of_one_page_attaches_and_opens_it() {
        let mut desk = Desk::new();
        let about = Attached {
            blocks: vec![page("block:p")],
            ..about("one", FOX, &[])
        };
        let effects = desk.attach(A, about);
        assert!(effects.contains(&opens(A, "block:p", Why::Attached)));
        assert_eq!(desk.sessions.get(A).unwrap().blocks[0].kind, Kind::Web);
    }

    #[test]
    fn a_page_made_elsewhere_opens_as_a_terminal_does() {
        let mut desk = desk();
        let all = vec![block("block:1"), page("block:p"), block("block:2")];
        assert_eq!(desk.shows(A, all, &[]), [opens(A, "block:p", ELSEWHERE)]);
        assert_eq!(desk.sessions.get(A).unwrap().blocks[1].kind, Kind::Web);
    }

    #[test]
    fn the_window_of_a_terminal_or_a_page_that_is_gone_is_its_program_s_to_close() {
        let mut desk = desk();
        let all = vec![block("block:1"), block("block:2"), page("block:p")];
        desk.shows(A, all, &[]);
        let left = vec![block("block:1")];
        assert!(desk.shows(A, left, &["block:p"]).is_empty());
        assert_eq!(desk.blocks(A), ["block:1"]);
    }

    #[test]
    fn a_page_told_gone_from_one_session_before_it_is_told_of_in_another_is_moved() {
        let mut desk = desk();
        let left = || vec![block("block:1"), block("block:2")];
        let mut all = left();
        all.push(page("block:p"));
        desk.shows(A, all, &[]);
        assert!(desk.shows(A, left(), &["block:p"]).is_empty());
        let there = vec![block("block:3"), page("block:p")];
        assert_eq!(
            desk.shows(B, there, &[]),
            [rehome("block:p", B, "two", false)]
        );
        assert_eq!(desk.blocks(B), ["block:3", "block:p"]);
    }

    #[test]
    fn nothing_is_shut_in_a_session_the_watch_has_not_read() {
        let mut desk = desk();
        desk.shows(
            A,
            vec![block("block:1"), block("block:2"), page("block:p")],
            &[],
        );
        assert!(desk.seen(FOX, &[(B, &["block:3"])]).is_empty());
        assert_eq!(desk.blocks(A), ["block:1", "block:2", "block:p"]);
    }

    #[test]
    fn a_page_that_went_to_another_session_moves_and_is_not_shut() {
        let mut desk = desk();
        let all = vec![block("block:1"), block("block:2"), page("block:p")];
        desk.shows(A, all, &[]);
        let mut seen = Box::<Seen>::default();
        let left = vec![block("block:1"), block("block:2")];
        seen.homes
            .extend(left.iter().map(|b| (b.id.clone(), A.into())));
        seen.homes.insert("block:p".into(), B.into());
        seen.blocks.insert(A.to_owned(), left);
        let endpoint = FOX.to_owned();
        let effects = desk.take(Event::Seen { endpoint, seen });
        assert_eq!(effects, [rehome("block:p", B, "two", false)]);
        let moved = desk.sessions.get(B).unwrap().blocks.last().unwrap();
        assert_eq!((moved.id.as_str(), &moved.kind), ("block:p", &Kind::Web));
    }

    fn labelled(desk: &mut Desk, id: &str, label: &str) -> Vec<Effect> {
        let mut seen = Box::<Seen>::default();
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
        let sessions = Sessions::default();
        let about = about("one", FOX, &[]);
        let state = sessions.state(&about, false, Instant::now());
        let rtt = Duration::ZERO;
        assert_eq!(state, link::State::Attached { rtt });
        assert_eq!(sessions.heard(&about), "");
    }

    #[test]
    fn only_a_remote_session_is_detached() {
        let mut desk = desk();
        desk.attach("session:l", about("local", SOCK, &["block:9"]));
        assert_eq!(
            desk.take(Event::Detach(A.into())),
            [shut(A, "block:1"), shut(A, "block:2"), follow(FOX, &[B])]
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

        let Some(Effect::Ask { ask: moving, .. }) = desk.take(move_block(A, "block:2", B)).pop()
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
        };
        sessions.transition(attach, &[], now);
        let ask_move = move_block(A, "block:1", B);
        let shake = Effect::Shake {
            endpoint: FOX.into(),
            block: "block:1".into(),
        };
        assert_eq!(sessions.transition(ask_move, &[], now), [shake]);
        assert!(!sessions.is_moving(FOX, "block:1"));
    }
}
