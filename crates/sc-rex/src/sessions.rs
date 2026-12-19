//! The sessions attached on a desktop, kept from what their watches tell
//! and what is asked of them there. Pure: [`Sessions::transition`] takes
//! what happened and gives what to do about it, in windows and in asks to
//! the watches.
//!
//! It takes one thing at a time, as each comes. A watch tells in the order
//! things came about, and each [`Event::Seen`] and [`Event::Labelled`]
//! carries the `seq` its server was at, so that what was read earlier does
//! not take the place of what was read later. Two steps are not news and
//! are still fed: [`Event::Settle`] before anything else once the windows
//! changed or something was taken, and [`Event::Arrive`] after each
//! [`Event::Seen`].

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::link::{self, Link};
use crate::verbs::Went;
use crate::view::Block;
use crate::watch::{Fate, Seen};

/// The host of a session on this machine.
pub const HERE: &str = "here";

/// What a block is called until its server says.
const SHELL: &str = "shell";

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
    /// Terminal blocks, in the session's order.
    pub blocks: Vec<Block>,
    /// Other clients attached to it, as its watch told last.
    pub others: Vec<String>,
    /// The server said it is gone; blocks are closing.
    pub ended: bool,
    pub labelling: Labelling,
}

/// Which of what a watch tells may name a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Labelling {
    /// None of it: this many labels asked for here are on their way.
    Asked(u32),
    /// What was read at this `seq` or later: the last one asked for here
    /// was answered then.
    Since(u64),
}

impl Default for Labelling {
    fn default() -> Self {
        Labelling::Since(0)
    }
}

impl Labelling {
    fn asked(self) -> Labelling {
        match self {
            Labelling::Asked(n) => Labelling::Asked(n + 1),
            Labelling::Since(_) => Labelling::Asked(1),
        }
    }

    /// One asked for was answered at `seq`.
    fn answered(self, seq: u64) -> Labelling {
        match self {
            Labelling::Asked(n) if n > 1 => Labelling::Asked(n - 1),
            Labelling::Asked(_) => Labelling::Since(seq),
            since => since,
        }
    }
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
    /// The followed sessions as the server had them at `seq`.
    Seen {
        endpoint: String,
        seen: Seen,
        seq: u64,
    },
    /// The label asked for the session went to its server, or failed to,
    /// at `seq`.
    Labelled {
        endpoint: String,
        session: String,
        seq: u64,
    },
    /// What has no window left is forgotten, and the watches are asked what
    /// to follow.
    Settle,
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
    /// What became of a block, as its server's events told the watch.
    Fate { endpoint: String, fate: Fate },
    /// What the last [`Event::Seen`] saw arrive takes its place.
    Arrive,
    /// The server made the blocks, asked for here, in the session.
    Made {
        session: String,
        blocks: Vec<String>,
    },
    /// Name the session as its workspace was named here.
    Relabel { session: String, label: String },
    /// End the session for every client.
    End(String),
    /// A window of the session is closed here by hand.
    Closing(String),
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
        endpoint: String,
        block: String,
        label: String,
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
    /// The `seq` of the last [`Event::Seen`] taken.
    seen: u64,
    heard: Instant,
    clock: String,
    rtt: Duration,
}

/// What the watches saw that waits for their answers.
#[derive(Debug, Default)]
struct Arriving {
    /// Blocks seen in another attached session than the one they are open in.
    moved: Vec<(Key, String)>,
    /// Blocks made elsewhere (`rex run`), by session.
    made: Vec<(String, Block)>,
    relabelled: Vec<(String, String)>,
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
    arriving: Arriving,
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

/// Whether a watch's `label`, read at `seq`, renames the session: none of
/// ours is on its way, or was answered since.
fn takes_label(session: &Attached, endpoint: &str, label: &str, seq: u64) -> bool {
    session.endpoint == endpoint
        && matches!(session.labelling, Labelling::Since(at) if seq >= at)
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
        match event {
            Event::Attach { id, about, show } => self.attach(&id, about, show, open),
            Event::Show(id) => {
                self.quiet.retain(|(s, _)| *s != id);
                vec![Effect::Show(id)]
            }
            Event::Watching { endpoint, clock } => {
                let watch = Watched {
                    asked: Vec::new(),
                    seen: 0,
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
            Event::Seen {
                endpoint,
                seen,
                seq,
            } => self.seen(&endpoint, seen, seq, open),
            Event::Labelled {
                endpoint,
                session,
                seq,
            } => {
                let session = self.attached.get_mut(&session);
                if let Some(session) = session.filter(|s| s.endpoint == endpoint) {
                    session.labelling = session.labelling.answered(seq);
                }
                Vec::new()
            }
            Event::Settle => self.settle(open),
            Event::Ended { session, how } => self.ended(&session, how),
            Event::Emptied(id) => match self.attached.get_mut(&id) {
                Some(session) => {
                    session.ended = true;
                    vec![Effect::Forget(id.clone()), Effect::Close(id)]
                }
                None => Vec::new(),
            },
            Event::Moved {
                endpoint,
                block,
                went,
            } => self.moved(endpoint, block, went),
            Event::Fate { endpoint, fate } => self.fate(endpoint, fate, open),
            Event::Arrive => self.arrive(),
            Event::Made { session, blocks } => self.made(&session, &blocks),
            Event::Relabel { session, label } => self.relabel(session, label),
            Event::End(session) => self.end(session),
            Event::Closing(session) => {
                let ended = self.attached.get(&session).is_none_or(|about| about.ended);
                if ended || open.iter().filter(|(s, _)| *s == session).count() > 1 {
                    return Vec::new();
                }
                self.end(session)
            }
            Event::Detach(session) => match self.attached.get(&session) {
                Some(about) if about.host != HERE => vec![Effect::Close(session)],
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

    /// Nothing is attached and no server is watched: a turn has nothing to
    /// settle.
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
            labelling: Labelling::default(),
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
            endpoint: endpoint.clone(),
            block: block.id,
            label: block.label,
            beside: false,
        }));
        effects
    }

    fn seen(
        &mut self,
        endpoint: &str,
        seen: Seen,
        seq: u64,
        open: &[(String, String)],
    ) -> Vec<Effect> {
        if let Some(watch) = self.watches.get_mut(endpoint) {
            if seq < watch.seen {
                return Vec::new();
            }
            watch.seen = seq;
        }
        let open_in = self.open_in(open);
        let mut effects = Vec::new();
        for (id, others) in seen.sessions {
            let Some(session) = self.attached.get_mut(&id) else {
                continue;
            };
            match others {
                Some(others) => session.others = others,
                None if !session.ended => {
                    session.ended = true;
                    let text = format!("{} was ended on {}", session.name, session.host);
                    effects.push(Effect::Say(Said::News(text)));
                }
                None => {}
            }
        }
        for (id, blocks) in sorted(seen.blocks) {
            let Some(session) = self.attached.get_mut(&id) else {
                continue;
            };
            if session.endpoint != endpoint || session.ended {
                continue;
            }
            let new = unknown_blocks(&session.blocks, blocks);
            session.blocks.extend(new.iter().cloned());
            for block in new {
                let key = (endpoint.to_owned(), block.id.clone());
                match open_in.get(&key) {
                    // One asked to move goes when its answer comes.
                    Some(from) if *from != id => {
                        if !self.moving.contains_key(&key) {
                            self.arriving.moved.push((key, id.clone()));
                        }
                    }
                    _ => self.arriving.made.push((id.clone(), block)),
                }
            }
        }
        for (id, label) in sorted(seen.labels) {
            let Some(session) = self.attached.get_mut(&id) else {
                continue;
            };
            if takes_label(session, endpoint, &label, seq) {
                session.name.clone_from(&label);
                self.arriving.relabelled.push((id, label));
            }
        }
        effects
    }

    fn settle(&mut self, open: &[(String, String)]) -> Vec<Effect> {
        self.attached
            .retain(|id, _| open.iter().any(|(s, _)| s == id));
        self.quiet.retain(|block| open.contains(block));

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
                effects.push(Effect::Unwatch(endpoint));
            }
        }
        let watches = &self.watches;
        self.moving
            .retain(|(endpoint, _), _| watches.contains_key(endpoint));
        effects
    }

    /// A watch answered an [`Ask::End`]: the windows close.
    fn ended(&mut self, id: &str, how: Result<(), String>) -> Vec<Effect> {
        let Some(session) = self.attached.get_mut(id) else {
            return Vec::new();
        };
        match how {
            Ok(()) => {
                session.ended = true;
                let text = format!("ended {}", session.name);
                vec![
                    Effect::Forget(id.to_owned()),
                    Effect::Close(id.to_owned()),
                    Effect::Say(Said::Done(text)),
                ]
            }
            Err(why) => {
                let text = format!("{} was not ended · {why}", session.name);
                vec![Effect::Say(Said::News(text))]
            }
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

    /// A watch told what became of a block. One that closed is its
    /// session's no more; one made in another session has moved there, and
    /// its window here goes along.
    fn fate(&mut self, endpoint: String, fate: Fate, open: &[(String, String)]) -> Vec<Effect> {
        let (block, to, label) = match fate {
            Fate::Closed { block, session } => {
                let about = self.attached.get_mut(&session);
                if let Some(about) = about.filter(|a| a.endpoint == endpoint) {
                    about.blocks.retain(|b| b.id != block);
                }
                return Vec::new();
            }
            Fate::Moved {
                block, to, label, ..
            } => (block, to, label),
        };
        let key = (endpoint, block);
        // One asked to move goes when its answer comes.
        if self.moving.contains_key(&key) {
            return Vec::new();
        }
        let (endpoint, block) = key;
        let there = self.attached.get(&to).filter(|a| !a.ended);
        if there.is_some_and(|a| a.blocks.iter().any(|b| b.id == block)) {
            return Vec::new();
        }
        let host = open.iter().find_map(|(s, b)| {
            let about = self.attached.get(s)?;
            (*b == block && about.endpoint == endpoint).then(|| about.host.clone())
        });
        let Some(host) = host else {
            return Vec::new();
        };
        if there.is_none() {
            self.take_in(&endpoint, &to, label, host);
        }
        self.rehome(endpoint, block, to, None, false)
            .into_iter()
            .collect()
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
            labelling: Labelling::default(),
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
                    known = Some(about.blocks.remove(i));
                }
            }
        }
        let about = self.attached.get_mut(&to)?;
        if !about.blocks.iter().any(|b| b.id == block) {
            about.blocks.push(known.unwrap_or_else(|| Block {
                id: block.clone(),
                label: SHELL.into(),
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

    fn arrive(&mut self) -> Vec<Effect> {
        let arriving = std::mem::take(&mut self.arriving);
        let mut effects = Vec::new();
        for ((endpoint, block), to) in arriving.moved {
            effects.extend(self.rehome(endpoint, block, to, None, false));
        }
        for (session, block) in arriving.made {
            let Some(about) = self.attached.get(&session) else {
                continue;
            };
            self.aside.insert((session.clone(), block.id.clone()));
            let label = match block.label.is_empty() {
                true => SHELL.to_owned(),
                false => block.label,
            };
            effects.push(Effect::Open {
                endpoint: about.endpoint.clone(),
                session,
                block: block.id,
                label,
                beside: false,
            });
        }
        let renames = arriving.relabelled.into_iter();
        effects.extend(renames.map(|(session, label)| Effect::Rename { session, label }));
        effects
    }

    /// The blocks the server just made in an attached session open.
    fn made(&mut self, session: &str, blocks: &[String]) -> Vec<Effect> {
        let Some(about) = self.attached.get_mut(session) else {
            return Vec::new();
        };
        let new: Vec<Block> = blocks
            .iter()
            .filter(|b| !about.blocks.iter().any(|known| known.id == **b))
            .map(|id| Block {
                id: id.clone(),
                label: SHELL.into(),
            })
            .collect();
        about.blocks.extend(new);
        let open = |block: &String| Effect::Open {
            session: session.to_owned(),
            endpoint: about.endpoint.clone(),
            block: block.clone(),
            label: SHELL.into(),
            beside: true,
        };
        blocks.iter().map(open).collect()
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
        about.labelling = about.labelling.asked();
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
                    about.labelling = about.labelling.answered(0);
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
            Ask::Follow(_) => Vec::new(),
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
            labelling: Labelling::default(),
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

    fn opens(session: &str, endpoint: &str, block: &str, beside: bool) -> Effect {
        Effect::Open {
            session: session.into(),
            endpoint: endpoint.into(),
            block: block.into(),
            label: "shell".into(),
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

    fn closed(endpoint: &str, block: &str, session: &str) -> Event {
        Event::Fate {
            endpoint: endpoint.into(),
            fate: Fate::Closed {
                block: block.into(),
                session: session.into(),
            },
        }
    }

    fn moved_to(block: &str, to: &str, label: &str) -> Event {
        Event::Fate {
            endpoint: FOX.into(),
            fate: Fate::Moved {
                block: block.into(),
                from: A.into(),
                to: to.into(),
                label: label.into(),
            },
        }
    }

    fn went(to: &str, made: Option<&str>, ended: bool) -> Result<Went, String> {
        Ok(Went {
            to: to.into(),
            made: made.map(str::to_owned),
            ended,
            left: None,
        })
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
            let effects = self.sessions.transition(event, &self.open, self.now);
            for effect in &effects {
                match effect {
                    Effect::Watch(endpoint) => {
                        let event = Event::Watching {
                            endpoint: endpoint.clone(),
                            clock: "14:02".into(),
                        };
                        self.sessions.transition(event, &self.open, self.now);
                    }
                    Effect::Open { session, block, .. } => {
                        let block = (session.clone(), block.clone());
                        if !self.open.contains(&block) {
                            self.open.push(block);
                        }
                    }
                    Effect::Close(session) => self.open.retain(|(s, _)| s != session),
                    Effect::Rehome { block, to, .. } => {
                        match self.open.iter_mut().find(|(_, b)| b == block) {
                            Some(open) => open.0.clone_from(to),
                            None => self.open.push((to.clone(), block.clone())),
                        }
                    }
                    _ => {}
                }
            }
            effects
        }

        fn attach(&mut self, id: &str, about: Attached, show: bool) -> Vec<Effect> {
            let id = id.to_owned();
            self.take(Event::Attach { id, about, show })
        }

        fn seen(&mut self, endpoint: &str, sessions: &[(&str, &[&str])]) -> Vec<Effect> {
            self.seen_at(endpoint, sessions, 0)
        }

        fn seen_at(
            &mut self,
            endpoint: &str,
            sessions: &[(&str, &[&str])],
            seq: u64,
        ) -> Vec<Effect> {
            let mut seen = Seen::default();
            for (id, blocks) in sessions {
                seen.sessions.push(((*id).to_owned(), Some(Vec::new())));
                let blocks = blocks.iter().map(|b| block(b)).collect();
                seen.blocks.insert((*id).to_owned(), blocks);
            }
            let endpoint = endpoint.to_owned();
            self.take(Event::Seen {
                endpoint,
                seen,
                seq,
            })
        }

        fn closed(&mut self, block: &str) {
            self.open.retain(|(_, b)| b != block);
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
        desk.attach(B, about("two", FOX, &["block:3"]), true);
        assert_eq!(desk.take(Event::Settle), [follow(FOX, &[A, B])]);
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
            ]
        );
        let effects = desk.attach(B, about("two", FOX, &["block:3"]), true);
        assert_eq!(
            effects,
            [Effect::Land(B.into()), opens(B, FOX, "block:3", false)]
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
        desk.take(Event::Settle);
        assert!(!desk
            .sessions
            .take_quiet(&(A.to_owned(), "block:2".to_owned())));
    }

    #[test]
    fn a_watch_is_asked_what_to_follow_only_when_that_changes() {
        let mut desk = desk();
        assert!(desk.take(Event::Settle).is_empty());
        desk.closed("block:3");
        assert_eq!(desk.take(Event::Settle), [follow(FOX, &[A])]);
        assert!(!desk.sessions.contains_key(B));
    }

    #[test]
    fn a_session_whose_last_window_closed_is_forgotten_and_its_watch_dropped() {
        let mut desk = desk();
        desk.open.clear();
        assert_eq!(
            desk.take(Event::Settle),
            [follow(FOX, &[]), Effect::Unwatch(FOX.into())]
        );
        assert!(desk.sessions.is_idle());
    }

    #[test]
    fn a_session_ended_from_here_closes_and_is_followed_no_more() {
        let mut desk = desk();
        assert_eq!(
            desk.take(Event::End(A.into())),
            [ask(FOX, Ask::End(A.into()))]
        );
        let ended = Event::Ended {
            session: A.into(),
            how: Ok(()),
        };
        assert_eq!(
            desk.take(ended),
            [
                Effect::Forget(A.into()),
                Effect::Close(A.into()),
                Effect::Say(Said::Done("ended one".into())),
            ]
        );
        assert!(desk.sessions.get(A).unwrap().ended);
        assert_eq!(desk.take(Event::Settle), [follow(FOX, &[B])]);
        assert!(!desk.sessions.contains_key(A));
    }

    #[test]
    fn a_watch_goes_with_the_last_session_ended_on_its_server() {
        let mut desk = Desk::new();
        desk.attach(A, about("one", FOX, &["block:1"]), true);
        desk.take(Event::Settle);
        let ended = Event::Ended {
            session: A.into(),
            how: Ok(()),
        };
        desk.take(ended);
        assert_eq!(
            desk.take(Event::Settle),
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
    fn a_session_attached_while_its_ended_windows_close_is_attached_anew() {
        let mut desk = desk();
        let ended = Event::Ended {
            session: A.into(),
            how: Ok(()),
        };
        desk.take(ended);
        desk.open = vec![(A.into(), "block:1".into())];
        let attach = Event::Attach {
            id: A.into(),
            about: about("one", FOX, &["block:1", "block:2"]),
            show: true,
        };
        let effects = desk.take(attach);
        assert!(effects.contains(&Effect::Land(A.into())));
        assert!(!desk.sessions.get(A).unwrap().ended);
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
        desk.take(Event::Emptied(B.into()));
        assert!(desk.take(Event::Closing(B.into())).is_empty());
        assert!(desk.take(Event::Closing("session:none".into())).is_empty());
    }

    #[test]
    fn a_session_emptied_by_its_watch_closes() {
        let mut desk = desk();
        assert_eq!(
            desk.take(Event::Emptied(B.into())),
            [Effect::Forget(B.into()), Effect::Close(B.into())]
        );
        assert!(desk.sessions.get(B).unwrap().ended);
        assert_eq!(desk.take(Event::Settle), [follow(FOX, &[A])]);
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
                seq: 0,
            }
        };
        assert_eq!(desk.take(gone()), [news("one was ended on fox")]);
        assert!(desk.take(gone()).is_empty());
        assert_eq!(desk.take(Event::Settle), [follow(FOX, &[B])]);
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
            seq: 0,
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
        let ask_move = |beside| Event::Move {
            session: A.into(),
            block: "block:2".into(),
            to: Some(B.into()),
            beside,
        };
        let asked = Ask::Move {
            session: A.into(),
            block: "block:2".into(),
            to: Some(B.into()),
        };
        assert_eq!(desk.take(ask_move(Some(7))), [ask(FOX, asked)]);
        assert!(desk.sessions.is_moving(FOX, "block:2"));
        assert!(desk.take(ask_move(None)).is_empty(), "asked once");

        // The watch sees it there before it answers: the answer moves it.
        assert!(desk
            .seen(FOX, &[(A, &["block:1"]), (B, &["block:3", "block:2"])])
            .is_empty());
        desk.take(Event::Settle);
        let moved = Event::Moved {
            endpoint: FOX.into(),
            block: "block:2".into(),
            went: went(B, None, false),
        };
        assert_eq!(
            desk.take(moved),
            [rehome("block:2", B, "two", Some(7), true)]
        );
        assert!(desk.take(Event::Arrive).is_empty());
        assert_eq!(desk.blocks(A), ["block:1"]);
        assert_eq!(desk.blocks(B), ["block:3", "block:2"]);
        assert!(!desk.sessions.is_moving(FOX, "block:2"));
    }

    #[test]
    fn a_block_moved_past_the_last_session_gets_a_new_one_attached() {
        let mut desk = desk();
        let ask_move = Event::Move {
            session: A.into(),
            block: "block:2".into(),
            to: None,
            beside: None,
        };
        desk.take(ask_move);
        let moved = Event::Moved {
            endpoint: FOX.into(),
            block: "block:2".into(),
            went: went("session:new", Some("quiet-meadow"), false),
        };
        assert_eq!(
            desk.take(moved),
            [rehome("block:2", "session:new", "quiet-meadow", None, true)]
        );
        let new = desk.sessions.get("session:new").unwrap();
        assert_eq!((new.host.as_str(), new.endpoint.as_str()), ("fox", FOX));
        assert_eq!(desk.blocks("session:new"), ["block:2"]);
        assert_eq!(
            desk.take(Event::Settle),
            [follow(FOX, &[A, B, "session:new"])]
        );
    }

    #[test]
    fn the_session_a_moved_block_emptied_is_ended_here_too() {
        let mut desk = desk();
        let ask_move = Event::Move {
            session: B.into(),
            block: "block:3".into(),
            to: Some(A.into()),
            beside: None,
        };
        desk.take(ask_move);
        let moved = Event::Moved {
            endpoint: FOX.into(),
            block: "block:3".into(),
            went: went(A, None, true),
        };
        assert_eq!(
            desk.take(moved),
            [
                Effect::Forget(B.into()),
                rehome("block:3", A, "one", None, true)
            ]
        );
        assert!(desk.sessions.get(B).unwrap().ended);
        assert_eq!(desk.take(Event::Settle), [follow(FOX, &[A])]);
        assert!(!desk.sessions.contains_key(B));
    }

    #[test]
    fn a_block_that_would_not_move_shakes() {
        let mut desk = desk();
        let ask_move = Event::Move {
            session: A.into(),
            block: "block:2".into(),
            to: Some(B.into()),
            beside: None,
        };
        desk.take(ask_move);
        let moved = Event::Moved {
            endpoint: FOX.into(),
            block: "block:2".into(),
            went: Err("its window holds other blocks".into()),
        };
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
        let moved = Event::Moved {
            endpoint: FOX.into(),
            block: "block:2".into(),
            went: went(B, None, false),
        };
        assert!(desk.take(moved).is_empty());
        assert_eq!(desk.blocks(A), ["block:1", "block:2"]);
    }

    #[test]
    fn a_block_moved_elsewhere_between_attached_sessions_goes_without_the_view() {
        let mut desk = desk();
        let effects = desk.seen(FOX, &[(A, &["block:1"]), (B, &["block:3", "block:2"])]);
        assert!(effects.is_empty());
        assert!(desk.take(Event::Settle).is_empty());
        assert_eq!(
            desk.take(Event::Arrive),
            [rehome("block:2", B, "two", None, false)]
        );
        assert_eq!(desk.blocks(A), ["block:1"]);
        assert_eq!(desk.blocks(B), ["block:3", "block:2"]);
        assert!(desk.take(Event::Arrive).is_empty());
        assert!(desk
            .seen(FOX, &[(A, &["block:1"]), (B, &["block:3", "block:2"])])
            .is_empty());
    }

    #[test]
    fn a_block_moved_elsewhere_to_a_session_not_attached_takes_that_session_in() {
        let mut desk = desk();
        assert!(desk.seen(FOX, &[(A, &["block:1"])]).is_empty());
        desk.take(Event::Settle);
        assert!(desk.take(closed(FOX, "block:2", A)).is_empty());
        assert_eq!(desk.blocks(A), ["block:1"]);
        assert_eq!(
            desk.take(moved_to("block:2", "session:c", "three")),
            [rehome("block:2", "session:c", "three", None, false)]
        );
        let taken = desk.sessions.get("session:c").unwrap();
        assert_eq!((taken.name.as_str(), taken.host.as_str()), ("three", "fox"));
        assert_eq!(desk.blocks("session:c"), ["block:2"]);
        assert_eq!(
            desk.take(Event::Settle),
            [follow(FOX, &[A, B, "session:c"])]
        );
        assert!(desk
            .take(moved_to("block:2", "session:c", "three"))
            .is_empty());
    }

    #[test]
    fn a_block_that_closed_is_its_session_s_no_more() {
        let mut desk = desk();
        assert!(desk.take(closed(SOCK, "block:2", A)).is_empty());
        assert!(desk.take(closed(FOX, "block:2", B)).is_empty());
        assert_eq!(desk.blocks(A), ["block:1", "block:2"]);
        assert!(desk.take(closed(FOX, "block:2", A)).is_empty());
        assert_eq!(desk.blocks(A), ["block:1"]);
        assert!(desk.seen(FOX, &[(A, &["block:1"])]).is_empty());
        assert!(desk.take(Event::Arrive).is_empty());
    }

    #[test]
    fn a_move_told_of_a_block_asked_to_move_waits_for_its_answer() {
        let mut desk = desk();
        desk.take(Event::Move {
            session: A.into(),
            block: "block:2".into(),
            to: Some(B.into()),
            beside: Some(7),
        });
        assert!(desk.take(moved_to("block:2", B, "two")).is_empty());
        assert_eq!(desk.blocks(A), ["block:1", "block:2"]);
        let moved = Event::Moved {
            endpoint: FOX.into(),
            block: "block:2".into(),
            went: went(B, None, false),
        };
        assert_eq!(
            desk.take(moved),
            [rehome("block:2", B, "two", Some(7), true)]
        );
        assert!(desk.take(closed(FOX, "block:2", A)).is_empty());
        assert!(desk.take(moved_to("block:2", B, "two")).is_empty());
        assert_eq!(desk.blocks(B), ["block:3", "block:2"]);
    }

    #[test]
    fn a_move_told_of_a_block_with_no_window_here_does_nothing() {
        let mut desk = desk();
        desk.closed("block:2");
        assert!(desk
            .take(moved_to("block:2", "session:c", "three"))
            .is_empty());
        assert!(desk.take(moved_to("block:9", B, "two")).is_empty());
        assert!(!desk.sessions.contains_key("session:c"));
    }

    #[test]
    fn a_block_missing_from_what_a_watch_saw_is_left_to_its_events() {
        let mut desk = desk();
        assert!(desk.seen(FOX, &[(A, &["block:1"])]).is_empty());
        assert!(desk.seen(SOCK, &[(A, &[])]).is_empty());
        assert_eq!(desk.blocks(A), ["block:1", "block:2"]);
    }

    #[test]
    fn a_block_made_elsewhere_opens_aside_once_the_answers_are_in() {
        let mut desk = desk();
        let effects = desk.seen(FOX, &[(A, &["block:1", "block:run", "block:2"])]);
        assert!(effects.is_empty());
        assert_eq!(
            desk.take(Event::Arrive),
            [opens(A, FOX, "block:run", false)]
        );
        assert_eq!(desk.blocks(A), ["block:1", "block:2", "block:run"]);
        let made = (A.to_owned(), "block:run".to_owned());
        assert!(desk.sessions.take_aside(&made));
        assert!(!desk.sessions.take_aside(&made), "asked once");
        desk.closed("block:run");
        desk.seen(FOX, &[(A, &["block:1", "block:run", "block:2"])]);
        assert!(
            desk.take(Event::Arrive).is_empty(),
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
        };
        seen.blocks.insert(A.to_owned(), vec![unnamed]);
        let seen = Event::Seen {
            endpoint: FOX.into(),
            seen,
            seq: 0,
        };
        desk.take(seen);
        assert_eq!(
            desk.take(Event::Arrive),
            [opens(A, FOX, "block:run", false)]
        );
    }

    #[test]
    fn blocks_made_from_here_open_beside_the_focused_window() {
        let mut desk = desk();
        let made = Event::Made {
            session: A.into(),
            blocks: vec!["block:new".into()],
        };
        assert_eq!(desk.take(made), [opens(A, FOX, "block:new", true)]);
        assert_eq!(desk.blocks(A), ["block:1", "block:2", "block:new"]);
        // The watch sees it too: it is known, and no block made elsewhere.
        desk.seen(FOX, &[(A, &["block:1", "block:2", "block:new"])]);
        assert!(desk.take(Event::Arrive).is_empty());
        let nowhere = Event::Made {
            session: "session:none".into(),
            blocks: vec!["block:x".into()],
        };
        assert!(desk.take(nowhere).is_empty());
    }

    fn labelled(desk: &mut Desk, id: &str, label: &str) -> Vec<Effect> {
        labelled_at(desk, id, label, 0)
    }

    fn labelled_at(desk: &mut Desk, id: &str, label: &str, seq: u64) -> Vec<Effect> {
        let mut seen = Seen::default();
        seen.labels.insert(id.to_owned(), label.to_owned());
        let endpoint = FOX.to_owned();
        desk.take(Event::Seen {
            endpoint,
            seen,
            seq,
        });
        desk.take(Event::Arrive)
    }

    fn relabel(desk: &mut Desk, id: &str, label: &str) {
        let relabel = Event::Relabel {
            session: id.into(),
            label: label.into(),
        };
        desk.take(relabel);
    }

    fn answered(desk: &mut Desk, id: &str, seq: u64) {
        let sent = Event::Labelled {
            endpoint: FOX.into(),
            session: id.into(),
            seq,
        };
        desk.take(sent);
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
        answered(&mut desk, A, 0);
        assert_eq!(labelled(&mut desk, A, "quiet-meadow").len(), 1);
    }

    #[test]
    fn a_label_read_before_ours_was_answered_is_not_taken_back_whenever_it_comes() {
        let mut desk = desk();
        relabel(&mut desk, A, "work");
        answered(&mut desk, A, 7);
        assert!(labelled_at(&mut desk, A, "one", 6).is_empty());
        assert_eq!(desk.sessions.get(A).unwrap().name, "work");
        assert_eq!(labelled_at(&mut desk, A, "quiet-meadow", 7).len(), 1);
    }

    #[test]
    fn a_label_asked_for_twice_waits_for_both_answers() {
        let mut desk = desk();
        relabel(&mut desk, A, "work");
        relabel(&mut desk, A, "play");
        answered(&mut desk, A, 3);
        assert!(labelled_at(&mut desk, A, "work", 4).is_empty());
        answered(&mut desk, A, 5);
        assert!(labelled_at(&mut desk, A, "work", 4).is_empty());
        assert_eq!(labelled_at(&mut desk, A, "work", 5).len(), 1);
    }

    #[test]
    fn an_answer_to_a_label_nobody_asked_for_changes_nothing() {
        let mut desk = desk();
        answered(&mut desk, A, 9);
        assert_eq!(labelled_at(&mut desk, A, "play", 1).len(), 1);
    }

    #[test]
    fn what_a_watch_read_earlier_does_not_take_the_place_of_what_it_read_later() {
        let mut desk = desk();
        let both: &[(&str, &[&str])] = &[(A, &["block:1", "block:2"]), (B, &["block:3"])];
        assert!(desk.seen_at(FOX, both, 5).is_empty());
        let more: &[(&str, &[&str])] = &[(A, &["block:1", "block:2", "block:9"])];
        desk.seen_at(FOX, more, 4);
        assert!(desk.take(Event::Arrive).is_empty());
        desk.seen_at(FOX, more, 5);
        assert_eq!(desk.take(Event::Arrive), [opens(A, FOX, "block:9", false)]);
    }

    #[test]
    fn a_new_watch_s_news_counts_from_nought() {
        let mut desk = desk();
        assert!(desk
            .seen_at(FOX, &[(A, &["block:1", "block:2"])], 5)
            .is_empty());
        desk.open.clear();
        desk.take(Event::Settle);
        desk.attach(A, about("one", FOX, &["block:1", "block:2"]), true);
        desk.seen_at(FOX, &[(A, &["block:1", "block:2", "block:9"])], 0);
        assert_eq!(desk.take(Event::Arrive), [opens(A, FOX, "block:9", false)]);
    }

    #[test]
    fn a_label_renames_only_its_own_server_s_session_once_ours_has_gone() {
        let mut session = about("work", FOX, &[]);
        assert!(takes_label(&session, FOX, "play", 0));
        assert!(!takes_label(&session, SOCK, "play", 0));
        assert!(!takes_label(&session, FOX, "work", 0));
        assert!(!takes_label(&session, FOX, "", 0));
        session.labelling = Labelling::Asked(1);
        assert!(!takes_label(&session, FOX, "play", 9));
        session.labelling = Labelling::Since(4);
        assert!(!takes_label(&session, FOX, "play", 3));
        assert!(takes_label(&session, FOX, "play", 4));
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
            link::State::Attaching
        );
        // Silent, it tells nothing, and nothing here is forgotten.
        assert!(desk.take(Event::Settle).is_empty());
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
            [Effect::Close(A.into())]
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
        assert_eq!(desk.sessions.get(A).unwrap().labelling, Labelling::Since(0));

        assert_eq!(
            desk.take(unsent(Ask::End(A.into()))),
            [news("work was not ended · its machine is not answering")]
        );

        let ask_move = Event::Move {
            session: A.into(),
            block: "block:2".into(),
            to: None,
            beside: None,
        };
        let Some(Effect::Ask { ask: moving, .. }) = desk.take(ask_move).pop() else {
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
        let ask_move = Event::Move {
            session: A.into(),
            block: "block:1".into(),
            to: None,
            beside: None,
        };
        let shake = Effect::Shake {
            endpoint: FOX.into(),
            block: "block:1".into(),
        };
        assert_eq!(sessions.transition(ask_move, &[], now), [shake]);
        assert!(!sessions.is_moving(FOX, "block:1"));
    }
}
