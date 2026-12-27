//! One server's sessions, kept from a read and the events after it. Pure:
//! [`Server::transition`] takes what the server said and gives the calls
//! to make, whose answers come back the same way. Where each block is, in
//! any session, is kept from the views read and from `block_created` and
//! `block_closed`. What a followed session's terminals run and the ports they
//! listen on are asked for once, and then kept from the terminals' events.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::time::Instant;

use serde_json::Value;

use crate::empty::Empties;
use crate::link::BEAT;
use crate::program::Program;
use crate::view::{self, Block, Kind};

#[derive(Debug)]
pub enum Input<'a> {
    /// The sessions to follow from now on, and no other.
    Watch(&'a [String]),
    /// The answer of `session.list` or `session.attach_all`.
    Listed {
        list: &'a Value,
        seq: u64,
    },
    /// The answer of `session.view`.
    Viewed {
        id: &'a str,
        view: &'a Value,
        seq: u64,
    },
    /// Who else `session.list_clients` shows on the session.
    Clients {
        id: &'a str,
        others: Vec<String>,
        seq: u64,
    },
    Ports {
        block: &'a str,
        ports: Vec<u16>,
    },
    Program {
        block: &'a str,
        program: Option<Program>,
    },
    /// The client is a program in the block's terminal.
    Client {
        id: &'a str,
        block: &'a str,
    },
    /// The server would not show the session's view.
    Unread(&'a str),
    /// The server has no such session.
    Gone(&'a str),
    /// The session was ended from here.
    Ended(&'a str),
    /// The block was made in the session from here, or moved there. What is
    /// told from now on has it there, whether or not its event came yet.
    Made {
        id: &'a str,
        block: &'a str,
    },
    /// A block of the session was closed from here: it may have been the last.
    Closed(&'a str),
    /// An event as the server sent it, with its `type` and `payload`.
    Event {
        seq: u64,
        event: &'a Value,
    },
    /// Time passed.
    Tick,
}

/// A call to make. Its answer is an [`Input`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// `session.list`: every session is read again.
    List,
    View(String),
    Clients(String),
    Ports {
        session: String,
        block: String,
    },
    Program {
        session: String,
        block: String,
    },
    /// End the session: it had no window for a beat.
    End(String),
}

impl Effect {
    pub fn next(calls: &mut VecDeque<Effect>) -> Option<Effect> {
        let of_a_block =
            |call: &Effect| matches!(call, Effect::Ports { .. } | Effect::Program { .. });
        let at = calls.iter().position(|call| !of_a_block(call));
        calls.remove(at.unwrap_or(0))
    }
}

/// The followed sessions as they are now.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Seen {
    /// Each one's other clients, or `None` once it is gone.
    pub sessions: Vec<(String, Option<Vec<String>>)>,
    /// Every session's label on the server, by id.
    pub labels: HashMap<String, String>,
    pub blocks: HashMap<String, Vec<Block>>,
    /// Every block's session, by block id, followed or not.
    pub homes: HashMap<String, String>,
    /// The blocks closed since the last telling, each because someone asked:
    /// one that is merely in no view was lost, as with a server that came
    /// back without its state.
    pub closed: HashSet<String>,
    pub ports: HashMap<String, Vec<u16>>,
    /// What the followed terminals run, of those that say.
    pub programs: HashMap<String, Program>,
    /// By block: the terminal whose program made it.
    pub makers: HashMap<String, String>,
}

#[derive(Debug, Default)]
struct Session {
    label: String,
    /// Of the view read last.
    revision: u64,
    /// With the `seq` they were read at; only of a followed session.
    blocks: Option<(Vec<Block>, u64)>,
    others: Option<(Vec<String>, u64)>,
}

#[derive(Debug, Default)]
pub struct Server {
    /// The last event's.
    seq: u64,
    /// The `seq` the list of sessions was read at.
    listed: u64,
    sessions: BTreeMap<String, Session>,
    watched: BTreeSet<String>,
    /// Watched, and no longer on the server.
    gone: BTreeSet<String>,
    /// Watched until then: their last window may be closing still.
    left: BTreeMap<String, Instant>,
    empties: Empties,
    /// Each block's session, for every session.
    homes: HashMap<String, String>,
    closed: HashSet<String>,
    ports: HashMap<String, Vec<u16>>,
    programs: HashMap<String, Program>,
    /// The terminals asked for their ports and their program.
    asked: HashSet<String>,
    /// By client: the block it runs in.
    clients: HashMap<String, String>,
    makers: HashMap<String, String>,
}

impl Server {
    pub fn transition(&mut self, input: Input, now: Instant) -> Vec<Effect> {
        match input {
            Input::Watch(ids) => self.watch(ids, now),
            Input::Listed { list, seq } => self.listed(list, seq),
            Input::Viewed { id, view, seq } => self.viewed(id, view, seq, now),
            Input::Clients { id, others, seq } => {
                if self.watched.contains(id) {
                    self.gone.remove(id);
                    self.sessions.entry(id.to_owned()).or_default().others = Some((others, seq));
                }
                Vec::new()
            }
            Input::Ports { block, ports } => {
                if self.asked.contains(block) {
                    self.set_ports(block, ports);
                }
                Vec::new()
            }
            Input::Program { block, program } => {
                if self.asked.contains(block) {
                    self.set_program(block, program);
                }
                Vec::new()
            }
            Input::Client { id, block } => {
                self.clients.insert(id.to_owned(), block.to_owned());
                Vec::new()
            }
            Input::Unread(id) => {
                self.empties.forget(id);
                Vec::new()
            }
            Input::Gone(id) => {
                // An answer can overtake the events that say which of the
                // session's blocks were closed; its own end comes after them.
                if !self.sessions.contains_key(id) {
                    self.lose(id);
                }
                Vec::new()
            }
            Input::Ended(id) => {
                self.watched.remove(id);
                self.lose(id);
                Vec::new()
            }
            Input::Made { id, block } => {
                self.homes.insert(block.to_owned(), id.to_owned());
                let view = self.follows(id).then(|| Effect::View(id.to_owned()));
                view.into_iter().collect()
            }
            Input::Closed(id) => vec![Effect::View(id.to_owned())],
            Input::Event { seq, event } => self.event(seq, event),
            Input::Tick => self.tick(now),
        }
    }

    pub fn seen(&self) -> Seen {
        let mut seen = Seen::default();
        for id in &self.watched {
            let session = self.sessions.get(id);
            if self.gone.contains(id) {
                seen.sessions.push((id.clone(), None));
            } else if let Some((others, _)) = session.and_then(|s| s.others.as_ref()) {
                seen.sessions.push((id.clone(), Some(others.clone())));
            }
            if let Some((blocks, _)) = session.and_then(|s| s.blocks.as_ref()) {
                seen.blocks.insert(id.clone(), blocks.clone());
            }
        }
        let labelled = self.sessions.iter().filter(|(_, s)| !s.label.is_empty());
        seen.labels = labelled
            .map(|(id, s)| (id.clone(), s.label.clone()))
            .collect();
        seen.homes.clone_from(&self.homes);
        seen.closed.clone_from(&self.closed);
        seen.ports = self.of_blocks_there(&self.ports);
        seen.programs = self.of_blocks_there(&self.programs);
        seen.makers = self.of_blocks_there(&self.makers);
        seen
    }

    fn of_blocks_there<T: Clone>(&self, known: &HashMap<String, T>) -> HashMap<String, T> {
        let there = known.iter().filter(|(b, _)| self.homes.contains_key(*b));
        there.map(|(b, of)| (b.clone(), of.clone())).collect()
    }

    /// The session that has the block.
    pub fn home(&self, block: &str) -> Option<String> {
        self.homes.get(block).cloned()
    }

    /// What [`Self::seen`] gave was told.
    pub fn told(&mut self) {
        self.closed.clear();
    }

    /// When [`Input::Tick`] next has something to read.
    pub fn next(&self) -> Option<Instant> {
        let left = self.left.values().min().map(|at| *at + BEAT);
        [left, self.empties.next(BEAT)].into_iter().flatten().min()
    }

    fn follows(&self, id: &str) -> bool {
        self.watched.contains(id) || self.left.contains_key(id) || self.empties.waits(id)
    }

    fn lose(&mut self, id: &str) {
        self.sessions.remove(id);
        self.left.remove(id);
        self.empties.forget(id);
        self.forget_terminals(id);
        self.homes.retain(|_, home| home != id);
        if self.watched.contains(id) {
            self.gone.insert(id.to_owned());
        }
    }

    fn ask_terminals_again(&mut self, id: &str) {
        let homes = &self.homes;
        self.asked.retain(|block| !lives_in(homes, block, id));
    }

    fn forget_terminals(&mut self, id: &str) {
        self.ask_terminals_again(id);
        let homes = &self.homes;
        self.ports.retain(|block, _| !lives_in(homes, block, id));
        self.programs.retain(|block, _| !lives_in(homes, block, id));
    }

    fn watch(&mut self, ids: &[String], now: Instant) -> Vec<Effect> {
        let latest: BTreeSet<String> = ids.iter().cloned().collect();
        let mut effects = Vec::new();
        let dropped: Vec<String> = self.watched.difference(&latest).cloned().collect();
        for id in &dropped {
            self.forget_terminals(id);
            if let Some(session) = self.sessions.get_mut(id) {
                (session.blocks, session.others) = (None, None);
                self.left.insert(id.clone(), now);
                effects.push(Effect::View(id.clone()));
            }
        }
        for id in latest.difference(&self.watched) {
            self.left.remove(id);
            effects.extend([Effect::View(id.clone()), Effect::Clients(id.clone())]);
        }
        self.gone.retain(|id| latest.contains(id));
        self.watched = latest;
        effects
    }

    fn listed(&mut self, list: &Value, seq: u64) -> Vec<Effect> {
        let listed: BTreeMap<&str, &str> = list["sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| Some((s["session_id"].as_str()?, s["label"].as_str()?)))
            .collect();
        self.listed = seq;
        self.empties.clear();
        self.sessions
            .retain(|id, _| listed.contains_key(id.as_str()));
        self.left.retain(|id, _| listed.contains_key(id.as_str()));
        self.homes
            .retain(|_, home| listed.contains_key(home.as_str()));
        for (id, label) in &listed {
            self.sessions.entry((*id).to_owned()).or_default().label = (*label).to_owned();
        }
        let gone = self
            .watched
            .iter()
            .filter(|id| !listed.contains_key(id.as_str()));
        self.gone = gone.cloned().collect();
        let mut effects: Vec<Effect> = self.sessions.keys().cloned().map(Effect::View).collect();
        let here = self.watched.iter().filter(|id| !self.gone.contains(*id));
        effects.extend(here.cloned().map(Effect::Clients));
        effects
    }

    fn viewed(&mut self, id: &str, view: &Value, seq: u64, now: Instant) -> Vec<Effect> {
        let revision = view["revision"].as_u64();
        let Some(revision) = revision.filter(|_| view["session_id"] == id) else {
            self.empties.forget(id);
            return Vec::new();
        };
        self.gone.remove(id);
        let watched = self.watched.contains(id);
        let session = self.sessions.entry(id.to_owned()).or_default();
        if session.label.is_empty() {
            session.label = view["label"].as_str().unwrap_or_default().to_owned();
        }
        session.revision = revision;
        let blocks = view::blocks(view);
        // The events say where a block went after this was read.
        for block in &blocks {
            let home = self.homes.entry(block.id.clone());
            home.or_insert_with(|| id.to_owned());
            self.closed.remove(&block.id);
        }
        let mut effects = Vec::new();
        let terminals = blocks.iter().filter(|b| b.kind == Kind::Terminal);
        for block in terminals.filter(|_| watched) {
            if self.asked.insert(block.id.clone()) {
                let (session, block) = (id.to_owned(), block.id.clone());
                effects.push(Effect::Ports {
                    session: session.clone(),
                    block: block.clone(),
                });
                effects.push(Effect::Program { session, block });
            }
        }
        session.blocks = watched.then_some((blocks, seq));
        if self.empties.read(id, view::is_empty(view, id), now, BEAT) {
            effects.push(Effect::End(id.to_owned()));
        }
        effects
    }

    fn set_ports(&mut self, block: &str, ports: Vec<u16>) {
        if ports.is_empty() {
            self.ports.remove(block);
        } else {
            self.ports.insert(block.to_owned(), ports);
        }
    }

    fn set_program(&mut self, block: &str, program: Option<Program>) {
        match program {
            Some(program) => drop(self.programs.insert(block.to_owned(), program)),
            None => drop(self.programs.remove(block)),
        }
    }

    fn tick(&mut self, now: Instant) -> Vec<Effect> {
        let mut ids = self.empties.due(now, BEAT);
        let lingered = |at: &Instant| now.saturating_duration_since(*at) >= BEAT;
        self.left.retain(|id, at| {
            let over = lingered(at);
            if over && !ids.contains(id) {
                ids.push(id.clone());
            }
            !over
        });
        ids.into_iter().map(Effect::View).collect()
    }

    fn event(&mut self, seq: u64, event: &Value) -> Vec<Effect> {
        let expected = self.seq + 1;
        self.seq = seq;
        if seq != expected {
            self.homes.clear();
            self.asked.clear();
            return vec![Effect::List];
        }
        let fields = &event["payload"];
        let fresh = seq > self.listed;
        match event["type"].as_str().unwrap_or_default() {
            "session_created" if fresh => {
                let Some(id) = fields["session"]["session_id"].as_str() else {
                    return Vec::new();
                };
                let label = fields["session"]["label"].as_str().unwrap_or_default();
                self.gone.remove(id);
                self.sessions.entry(id.to_owned()).or_default().label = label.to_owned();
                self.reread(id)
            }
            "session_destroyed" if fresh => {
                if let Some(id) = fields["session_id"].as_str() {
                    self.lose(id);
                }
                Vec::new()
            }
            "event_dropped" => match fields["session_id"].as_str() {
                Some(id) => {
                    self.ask_terminals_again(id);
                    self.reread(id)
                }
                None => {
                    self.asked.clear();
                    vec![Effect::List]
                }
            },
            "session_event" => match fields["session_id"].as_str() {
                Some(id) => self.session_event(id, seq, &fields["event"]),
                None => Vec::new(),
            },
            "client_left" => {
                self.clients
                    .remove(fields["client_id"].as_str().unwrap_or_default());
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn session_event(&mut self, id: &str, seq: u64, event: &Value) -> Vec<Effect> {
        let fields = &event["payload"];
        let kind = event["type"].as_str().unwrap_or_default();
        match (kind, fields["block_id"].as_str()) {
            ("block_created", Some(block)) => {
                self.homes.insert(block.to_owned(), id.to_owned());
                self.closed.remove(block);
            }
            ("block_closed", Some(block)) if self.homes.get(block).is_none_or(|h| h == id) => {
                self.homes.remove(block);
                self.closed.insert(block.to_owned());
                self.ports.remove(block);
                self.programs.remove(block);
                self.makers.remove(block);
                self.asked.remove(block);
            }
            ("block_owner_changed", Some(block)) if fields["reason"] == "create" => {
                let maker = fields["owner"].as_str().and_then(|o| self.clients.get(o));
                if let Some(maker) = maker {
                    self.makers.insert(block.to_owned(), maker.clone());
                }
            }
            ("block_event", Some(block)) if self.watched.contains(id) => {
                self.terminal_event(block, fields["name"].as_str(), &fields["payload"]);
            }
            _ => {}
        }
        let session = self.sessions.get(id);
        let after = |read: Option<u64>| read.is_none_or(|at| seq > at);
        let view = match kind {
            "session_label_changed" => {
                let label = fields["label"].as_str().filter(|_| seq > self.listed);
                if let (Some(session), Some(label)) = (self.sessions.get_mut(id), label) {
                    session.label = label.to_owned();
                }
                return Vec::new();
            }
            "session_destroyed" => {
                if seq > self.listed {
                    self.lose(id);
                }
                return Vec::new();
            }
            "client_connected" | "client_disconnected" => {
                let read = session.and_then(|s| s.others.as_ref()).map(|(_, at)| *at);
                let ask = self.watched.contains(id) && after(read);
                return ask
                    .then(|| Effect::Clients(id.to_owned()))
                    .into_iter()
                    .collect();
            }
            // Out of revision order at times, and so compared.
            "session_view_changed" => {
                let held = session.map_or(0, |s| s.revision);
                fields["revision"].as_u64().is_none_or(|r| r > held)
            }
            "block_created" | "block_closed" => {
                after(session.and_then(|s| s.blocks.as_ref()).map(|(_, at)| *at))
            }
            _ => false,
        };
        let ask = view && self.follows(id);
        ask.then(|| Effect::View(id.to_owned()))
            .into_iter()
            .collect()
    }

    fn terminal_event(&mut self, block: &str, name: Option<&str>, told: &Value) {
        // The record with no id is the program's own.
        let own = |id: &Value| id.as_str().is_none_or(str::is_empty);
        match name {
            Some("ports_changed") => self.set_ports(block, crate::ports::listening(told)),
            Some("program_status_changed") if own(&told["id"]) => {
                self.set_program(block, Program::of(&told["record"]));
            }
            Some("program_status_removed")
                if told["ids"]
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(own)) =>
            {
                self.set_program(block, None);
            }
            _ => {}
        }
    }

    fn reread(&self, id: &str) -> Vec<Effect> {
        let mut effects = Vec::new();
        if self.follows(id) {
            effects.push(Effect::View(id.to_owned()));
        }
        if self.watched.contains(id) {
            effects.push(Effect::Clients(id.to_owned()));
        }
        effects
    }
}

fn lives_in(homes: &HashMap<String, String>, block: &str, id: &str) -> bool {
    homes.get(block).is_none_or(|home| home == id)
}

/// The client an event says joined the server, and its process.
pub fn joined(event: &Value) -> Option<(&str, u32)> {
    let client = &event["payload"]["client"];
    let joined = event["type"] == "client_joined";
    let pid = client["principal"]["pid"].as_u64().filter(|_| joined)?;
    Some((client["client_id"].as_str()?, u32::try_from(pid).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::terminal::CREATOR;
    use serde_json::json;

    const A: &str = "session:a";
    const B: &str = "session:b";

    fn view(id: &str, revision: u64, blocks: &[&str]) -> Value {
        let mut view = json!({"revision": revision, "session_id": id, "label": "one"});
        if !blocks.is_empty() {
            let blocks: Vec<Value> = blocks
                .iter()
                .map(|b| json!({"block_id": b, "label": "shell", "creator_name": CREATOR}))
                .collect();
            view["windows"] = json!([{"window_id": "window:1", "layers": [{"blocks": blocks}]}]);
            view["active_window_id"] = "window:1".into();
        }
        view
    }

    fn in_session(id: &str, kind: &str, fields: Value) -> Value {
        json!({"type": "session_event", "payload": {
            "session_id": id,
            "event": {"type": kind, "payload": fields},
        }})
    }

    fn destroyed(id: &str) -> Value {
        json!({"type": "session_destroyed", "payload": {"session_id": id}})
    }

    struct Watch {
        server: Server,
        now: Instant,
        seq: u64,
    }

    impl Watch {
        fn take(&mut self, input: Input) -> Vec<Effect> {
            self.server.transition(input, self.now)
        }

        fn event(&mut self, event: Value) -> Vec<Effect> {
            self.seq += 1;
            let seq = self.seq;
            self.take(Input::Event { seq, event: &event })
        }

        fn viewed(&mut self, id: &str, revision: u64, blocks: &[&str]) -> Vec<Effect> {
            let (view, seq) = (view(id, revision, blocks), self.seq);
            self.take(Input::Viewed {
                id,
                view: &view,
                seq,
            })
        }

        fn clients(&mut self, id: &str, others: &[&str]) {
            let others = others.iter().map(|o| (*o).to_owned()).collect();
            let seq = self.seq;
            self.take(Input::Clients { id, others, seq });
        }

        fn later(&mut self, by: std::time::Duration) -> Vec<Effect> {
            self.now += by;
            self.take(Input::Tick)
        }
    }

    /// Watching `A` on a server that has `A` with block `block:1` and `B`
    /// with `block:2`, all of it read.
    fn watching() -> Watch {
        let mut watch = Watch {
            server: Server::default(),
            now: Instant::now(),
            seq: 0,
        };
        watch.take(Input::Watch(&[A.to_owned()]));
        let list = json!({"sessions": [
            {"session_id": A, "label": "one"},
            {"session_id": B, "label": "two"},
        ]});
        let effects = watch.take(Input::Listed {
            list: &list,
            seq: 0,
        });
        assert_eq!(
            effects,
            [
                Effect::View(A.into()),
                Effect::View(B.into()),
                Effect::Clients(A.into())
            ]
        );
        assert_eq!(watch.viewed(A, 1, &["block:1"]), asks_of(A, "block:1"));
        assert!(watch.viewed(B, 1, &["block:2"]).is_empty());
        watch.clients(A, &[]);
        watch
    }

    fn ports_of(session: &str, block: &str) -> Effect {
        let (session, block) = (session.to_owned(), block.to_owned());
        Effect::Ports { session, block }
    }

    /// What a followed terminal is asked, once.
    fn asks_of(session: &str, block: &str) -> [Effect; 2] {
        let program = Effect::Program {
            session: session.to_owned(),
            block: block.to_owned(),
        };
        [ports_of(session, block), program]
    }

    fn view_of(id: &str) -> Vec<Effect> {
        vec![Effect::View(id.to_owned())]
    }

    #[test]
    fn a_read_gives_the_followed_sessions_and_every_label() {
        let watch = watching();
        let seen = watch.server.seen();
        assert_eq!(seen.sessions, [(A.to_owned(), Some(Vec::new()))]);
        assert_eq!(seen.labels.len(), 2);
        assert_eq!(seen.labels[B], "two");
        let ids: Vec<&str> = seen.blocks[A].iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids, ["block:1"]);
        assert!(!seen.blocks.contains_key(B));
    }

    #[test]
    fn a_session_is_told_only_once_it_was_read() {
        let mut watch = watching();
        let effects = watch.take(Input::Watch(&[A.to_owned(), B.to_owned()]));
        assert_eq!(effects, [Effect::View(B.into()), Effect::Clients(B.into())]);
        let seen = watch.server.seen();
        assert_eq!(seen.sessions.len(), 1);
        assert!(!seen.blocks.contains_key(B));
        watch.viewed(B, 1, &["block:2"]);
        watch.clients(B, &["mac"]);
        let seen = watch.server.seen();
        assert_eq!(
            seen.sessions[1],
            (B.to_owned(), Some(vec!["mac".to_owned()]))
        );
        assert!(seen.blocks.contains_key(B));
    }

    #[test]
    fn a_label_a_new_session_and_an_ended_one_need_no_read() {
        let mut watch = watching();
        let renamed = in_session(B, "session_label_changed", json!({"label": "dos"}));
        assert!(watch.event(renamed).is_empty());
        let created = json!({"type": "session_created", "payload": {
            "session": {"session_id": "session:c", "label": "three"},
        }});
        assert!(watch.event(created).is_empty());
        let seen = watch.server.seen();
        assert_eq!(
            (seen.labels[B].as_str(), seen.labels["session:c"].as_str()),
            ("dos", "three")
        );

        assert!(watch.event(destroyed(B)).is_empty());
        assert!(watch.event(destroyed(A)).is_empty());
        let seen = watch.server.seen();
        assert_eq!(seen.sessions, [(A.to_owned(), None)]);
        assert_eq!(seen.labels.len(), 1);
        assert!(seen.blocks.is_empty());
    }

    #[test]
    fn an_event_the_list_already_holds_changes_nothing() {
        let mut watch = watching();
        watch.seq = 3;
        watch.server.seq = 3;
        let list = json!({"sessions": [{"session_id": A, "label": "uno"}]});
        watch.take(Input::Listed {
            list: &list,
            seq: 5,
        });
        watch.event(in_session(
            A,
            "session_label_changed",
            json!({"label": "one"}),
        ));
        watch.event(destroyed(A));
        assert_eq!(watch.server.seen().labels[A], "uno");
        watch.event(in_session(
            A,
            "session_label_changed",
            json!({"label": "eins"}),
        ));
        assert_eq!(watch.server.seen().labels[A], "eins");
    }

    #[test]
    fn a_newer_view_of_a_followed_session_is_read() {
        let mut watch = watching();
        let changed = |id: &str, revision: u64| {
            in_session(id, "session_view_changed", json!({"revision": revision}))
        };
        assert!(watch.event(changed(A, 1)).is_empty());
        assert!(watch.event(changed(B, 2)).is_empty());
        assert_eq!(watch.event(changed(A, 2)), view_of(A));
        watch.viewed(A, 3, &["block:1", "block:3"]);
        assert!(watch.event(changed(A, 3)).is_empty());
        assert_eq!(watch.server.seen().blocks[A].len(), 2);
    }

    #[test]
    fn a_block_made_or_closed_after_the_view_was_read_is_a_read() {
        let mut watch = watching();
        // As a server at revision 46 sends them to a client at 31.
        let made = in_session(A, "block_created", json!({"block_id": "block:3"}));
        let closed = in_session(A, "block_closed", json!({"block_id": "block:3"}));
        assert_eq!(watch.event(made.clone()), view_of(A));
        assert_eq!(watch.event(closed.clone()), view_of(A));
        assert!(watch
            .event(in_session(
                B,
                "block_closed",
                json!({"block_id": "block:2"})
            ))
            .is_empty());
        watch.seq += 2;
        watch.viewed(A, 4, &["block:1"]);
        watch.seq -= 2;
        assert!(watch.event(made).is_empty());
        assert!(watch.event(closed).is_empty());
    }

    #[test]
    fn the_recorded_moves_put_each_block_in_the_session_it_went_to() {
        let events = include_str!("fixtures/transfer_window.jsonl").lines();
        let mut server = Server::default();
        let mut homes: HashMap<String, String> = HashMap::new();
        let mut went = Vec::new();
        let tail = |id: &str| id[id.len() - 6..].to_owned();
        for (seq, line) in (1..).zip(events) {
            let event: Value = serde_json::from_str(line).unwrap();
            server.transition(Input::Event { seq, event: &event }, Instant::now());
            let now = server.seen().homes;
            let mut gone: Vec<&String> = homes.keys().filter(|b| !now.contains_key(*b)).collect();
            let mut here: Vec<_> = now
                .iter()
                .filter(|(b, s)| homes.get(*b) != Some(s))
                .collect();
            gone.sort();
            here.sort();
            went.extend(gone.iter().map(|b| format!("{} closed", tail(b))));
            went.extend(
                here.iter()
                    .map(|(b, s)| format!("{} in {}", tail(b), tail(s))),
            );
            homes = now;
        }
        assert_eq!(
            went,
            [
                "7dd196 in ffb1f2",
                "7dd196 closed",
                "3ae67e in 750438",
                "7dd196 in 750438",
                "3ae67e closed",
                "7dd196 closed",
                "3ae67e in ffb1f2",
                "7dd196 in ffb1f2",
                "7dd196 closed",
                "4b50e1 in ffb1f2",
                "4b50e1 closed",
                "cce13c in ffb1f2",
                "cce13c closed",
                "3ae67e closed",
            ]
        );
    }

    #[test]
    fn where_a_block_is_comes_from_every_view_read_and_the_events_after() {
        let mut watch = watching();
        let homes = |watch: &Watch, block: &str| watch.server.seen().homes.get(block).cloned();
        assert_eq!(homes(&watch, "block:2").as_deref(), Some(B));
        let block = json!({"block_id": "block:2"});
        watch.event(in_session(A, "block_closed", block.clone()));
        assert_eq!(homes(&watch, "block:2").as_deref(), Some(B));
        watch.event(in_session(B, "block_closed", block.clone()));
        assert_eq!(homes(&watch, "block:2"), None);
        watch.event(in_session(A, "block_created", block));
        watch.viewed(B, 1, &["block:2"]);
        assert_eq!(homes(&watch, "block:2").as_deref(), Some(A));
        watch.event(destroyed(A));
        assert!(watch.server.seen().homes.is_empty());
    }

    #[test]
    fn a_block_made_from_here_is_there_before_its_event_and_read_with_its_session() {
        let mut watch = watching();
        let made = |id| Input::Made {
            id,
            block: "block:new",
        };
        assert_eq!(watch.take(made(A)), view_of(A));
        assert_eq!(watch.server.seen().homes["block:new"], A);
        assert!(watch.take(made(B)).is_empty(), "nobody follows it");
    }

    #[test]
    fn a_session_left_empty_by_a_close_from_here_ends_though_nobody_follows_it() {
        let mut watch = watching();
        assert_eq!(watch.take(Input::Closed(B)), view_of(B));
        assert!(watch.viewed(B, 3, &[]).is_empty());
        assert_eq!(watch.later(BEAT), view_of(B));
        assert_eq!(watch.viewed(B, 3, &[]), [Effect::End(B.into())]);
    }

    #[test]
    fn after_a_gap_where_each_block_is_is_read_again() {
        let mut watch = watching();
        watch.seq += 1;
        watch.event(in_session(
            A,
            "session_view_changed",
            json!({"revision": 2}),
        ));
        assert!(watch.server.seen().homes.is_empty());
        watch.viewed(A, 2, &[]);
        watch.viewed(B, 2, &["block:2", "block:1"]);
        assert_eq!(watch.server.seen().homes["block:1"], B);
    }

    #[test]
    fn a_client_coming_or_going_is_a_read_of_a_followed_session_s_clients() {
        let mut watch = watching();
        let client = json!({"client_id": "client:1", "principal": {"kind": "peer", "uid": 1000}});
        for kind in ["client_connected", "client_disconnected"] {
            assert!(watch.event(in_session(B, kind, client.clone())).is_empty());
            let effects = watch.event(in_session(A, kind, client.clone()));
            assert_eq!(effects, [Effect::Clients(A.into())]);
        }
        watch.clients(A, &["mac"]);
        assert_eq!(
            watch.server.seen().sessions[0].1,
            Some(vec!["mac".to_owned()])
        );
    }

    #[test]
    fn a_gap_in_the_events_reads_everything_again() {
        let mut watch = watching();
        watch.viewed(B, 2, &[]);
        watch.seq += 1;
        let renamed = in_session(B, "session_label_changed", json!({"label": "dos"}));
        assert_eq!(watch.event(renamed.clone()), [Effect::List]);
        assert!(watch.event(renamed).is_empty());
        let list = json!({"sessions": [{"session_id": B, "label": "dos"}]});
        let seq = watch.seq;
        let effects = watch.take(Input::Listed { list: &list, seq });
        assert_eq!(effects, view_of(B));
        assert_eq!(watch.server.seen().sessions, [(A.to_owned(), None)]);
        assert!(watch.later(BEAT).is_empty());
    }

    #[test]
    fn an_event_too_large_to_send_reads_its_session_again() {
        let mut watch = watching();
        let dropped = |session: Value| {
            let mut fields = json!({"event_type": "block_event", "size": 1 << 20});
            fields["session_id"] = session;
            json!({"type": "event_dropped", "payload": fields})
        };
        let effects = watch.event(dropped(A.into()));
        assert_eq!(effects, [Effect::View(A.into()), Effect::Clients(A.into())]);
        assert!(watch.event(dropped(B.into())).is_empty());
        assert_eq!(watch.event(dropped(Value::Null)), [Effect::List]);
    }

    #[test]
    fn a_followed_session_empty_for_a_beat_ends() {
        let mut watch = watching();
        let changed = in_session(A, "session_view_changed", json!({"revision": 2}));
        assert_eq!(watch.event(changed), view_of(A));
        assert!(watch.viewed(A, 2, &[]).is_empty());
        assert_eq!(watch.server.next(), Some(watch.now + BEAT));
        assert!(watch.later(BEAT / 2).is_empty());
        assert_eq!(watch.later(BEAT / 2), view_of(A));
        assert_eq!(watch.viewed(A, 2, &[]), [Effect::End(A.into())]);
        watch.take(Input::Ended(A));
        assert!(watch.server.seen().sessions.is_empty());
        assert_eq!(watch.server.next(), None);
    }

    #[test]
    fn a_window_within_the_beat_keeps_the_session() {
        let mut watch = watching();
        watch.viewed(A, 2, &[]);
        watch.later(BEAT / 2);
        let changed = in_session(A, "session_view_changed", json!({"revision": 3}));
        assert_eq!(watch.event(changed), view_of(A));
        assert_eq!(watch.viewed(A, 3, &["block:4"]), asks_of(A, "block:4"));
        assert!(watch.later(BEAT).is_empty());
        assert_eq!(watch.server.next(), None);
    }

    #[test]
    fn a_session_the_server_would_not_show_starts_over() {
        let mut watch = watching();
        watch.viewed(A, 2, &[]);
        assert_eq!(watch.later(BEAT), view_of(A));
        watch.take(Input::Unread(A));
        assert!(watch.later(BEAT).is_empty());
        assert!(watch.viewed(A, 2, &[]).is_empty());
        let other = view(B, 2, &[]);
        watch.now += BEAT;
        assert!(watch
            .take(Input::Viewed {
                id: A,
                view: &other,
                seq: 0
            })
            .is_empty());
        assert!(watch.later(BEAT).is_empty());
    }

    #[test]
    fn every_session_empty_on_connecting_ends_a_beat_later() {
        let mut watch = watching();
        let list = json!({"sessions": [
            {"session_id": A, "label": "one"},
            {"session_id": B, "label": "two"},
        ]});
        watch.take(Input::Listed {
            list: &list,
            seq: 0,
        });
        assert!(watch.viewed(A, 1, &["block:1"]).is_empty());
        assert!(watch.viewed(B, 2, &[]).is_empty());
        // Not followed, yet waited on: a window in time keeps it.
        let changed = in_session(B, "session_view_changed", json!({"revision": 3}));
        assert_eq!(watch.event(changed), view_of(B));
        assert!(watch.viewed(B, 3, &[]).is_empty());
        assert_eq!(watch.later(BEAT), view_of(B));
        assert_eq!(watch.viewed(B, 3, &[]), [Effect::End(B.into())]);
    }

    #[test]
    fn a_session_no_longer_followed_is_read_for_a_beat_more() {
        let mut watch = watching();
        assert_eq!(watch.take(Input::Watch(&[])), view_of(A));
        assert!(watch.viewed(A, 1, &["block:1"]).is_empty());
        assert!(watch.server.seen().sessions.is_empty());
        // Its last window closes after the compositor let go of it.
        let changed = in_session(A, "session_view_changed", json!({"revision": 2}));
        watch.now += BEAT / 2;
        assert_eq!(watch.event(changed), view_of(A));
        assert!(watch.viewed(A, 2, &[]).is_empty());
        assert_eq!(watch.later(BEAT / 2), view_of(A));
        assert!(watch.viewed(A, 2, &[]).is_empty());
        assert_eq!(watch.later(BEAT / 2), view_of(A));
        assert_eq!(watch.viewed(A, 2, &[]), [Effect::End(A.into())]);

        let mut watch = watching();
        watch.take(Input::Watch(&[]));
        watch.viewed(A, 1, &["block:1"]);
        assert_eq!(watch.later(BEAT), view_of(A));
        assert!(watch.viewed(A, 1, &["block:1"]).is_empty());
        assert_eq!(watch.server.next(), None);
        let changed = in_session(A, "session_view_changed", json!({"revision": 2}));
        assert!(watch.event(changed).is_empty());
    }

    #[test]
    fn a_page_is_one_of_a_session_s_blocks_and_is_not_asked_for_ports() {
        let mut watch = watching();
        let mut shown = view(A, 2, &["block:1", "block:p"]);
        shown["windows"][0]["layers"][0]["blocks"][1]["creator_name"] =
            crate::proto::web::CREATOR.into();
        let seq = watch.seq;
        let effects = watch.take(Input::Viewed {
            id: A,
            view: &shown,
            seq,
        });
        assert!(effects.is_empty(), "no ports of a page: {effects:?}");
        let seen = watch.server.seen();
        let kinds: Vec<(&str, Kind)> = seen.blocks[A]
            .iter()
            .map(|b| (b.id.as_str(), b.kind))
            .collect();
        assert_eq!(kinds, [("block:1", Kind::Terminal), ("block:p", Kind::Web)]);
        assert_eq!(seen.homes["block:p"], A);
        let fields = json!({"block_id": "block:p", "creator_name": "com.fjordxy.web",
            "flavor": "com.fjordxy.web.page", "label": "page", "reason": "request"});
        let effects = watch.event(in_session(A, "block_closed", fields));
        assert_eq!(effects, [Effect::View(A.into())]);
        assert!(!watch.server.seen().homes.contains_key("block:p"));
    }

    fn ports_changed(session: &str, block: &str, ports: &[u16]) -> Value {
        let ports: Vec<Value> = ports
            .iter()
            .map(|p| json!({"port": p, "address": "127.0.0.1", "protocol": "tcp"}))
            .collect();
        let fields = json!({"block_id": block, "creator_name": CREATOR,
            "name": "ports_changed", "payload": {"status": "ok", "ports": ports}});
        in_session(session, "block_event", fields)
    }

    #[test]
    fn a_followed_session_s_blocks_are_asked_for_their_ports_once() {
        let mut watch = watching();
        assert!(watch.server.seen().ports.is_empty());
        let ports = vec![8000];
        watch.take(Input::Ports {
            block: "block:1",
            ports,
        });
        assert_eq!(watch.server.seen().ports["block:1"], [8000]);
        assert_eq!(
            watch.viewed(A, 2, &["block:1", "block:3"]),
            asks_of(A, "block:3")
        );
        assert!(watch.viewed(B, 2, &["block:2", "block:5"]).is_empty());
    }

    #[test]
    fn ports_are_asked_for_after_every_other_call() {
        let (one, two) = (ports_of(A, "block:1"), ports_of(A, "block:2"));
        let view = Effect::View(A.into());
        let mut calls = VecDeque::from([one.clone(), view.clone(), two.clone(), Effect::List]);
        let order: Vec<Effect> = std::iter::from_fn(|| Effect::next(&mut calls)).collect();
        assert_eq!(order, [view, Effect::List, one, two]);
    }

    #[test]
    fn the_ports_follow_what_the_block_says_changed() {
        let mut watch = watching();
        watch.event(ports_changed(A, "block:1", &[3000, 8000]));
        assert_eq!(watch.server.seen().ports["block:1"], [3000, 8000]);
        watch.event(ports_changed(A, "block:1", &[]));
        assert!(watch.server.seen().ports.is_empty());
        watch.event(ports_changed(B, "block:2", &[8000]));
        assert!(watch.server.seen().ports.is_empty());
    }

    fn two_blocks_with_ports_and_then_a_gap() -> Watch {
        let mut watch = watching();
        watch.viewed(A, 2, &["block:1", "block:3"]);
        watch.event(ports_changed(A, "block:1", &[8000]));
        watch.event(ports_changed(A, "block:3", &[3000]));
        watch.seq += 1;
        assert_eq!(
            watch.event(ports_changed(A, "block:1", &[9000])),
            [Effect::List]
        );
        watch
    }

    #[test]
    fn after_a_gap_the_ports_are_asked_for_again() {
        let mut watch = two_blocks_with_ports_and_then_a_gap();
        assert_eq!(watch.viewed(A, 3, &["block:1"]), asks_of(A, "block:1"));
    }

    #[test]
    fn a_block_closed_during_a_gap_has_no_ports() {
        let mut watch = two_blocks_with_ports_and_then_a_gap();
        watch.viewed(A, 3, &["block:1"]);
        let known = HashMap::from([("block:1".to_owned(), vec![8000])]);
        assert_eq!(watch.server.seen().ports, known);
    }

    #[test]
    fn the_ports_known_before_a_gap_stand_until_the_new_answer() {
        let mut watch = two_blocks_with_ports_and_then_a_gap();
        watch.viewed(A, 3, &["block:1"]);
        assert_eq!(watch.server.seen().ports["block:1"], [8000]);
        watch.take(Input::Ports {
            block: "block:1",
            ports: vec![9000],
        });
        assert_eq!(watch.server.seen().ports["block:1"], [9000]);
    }

    #[test]
    fn an_event_dropped_from_a_session_asks_for_its_ports_again() {
        let mut watch = watching();
        watch.event(ports_changed(A, "block:1", &[8000]));
        let mut fields = json!({"event_type": "block_event", "size": 1 << 20});
        fields["session_id"] = A.into();
        watch.event(json!({"type": "event_dropped", "payload": fields}));
        assert_eq!(watch.viewed(A, 1, &["block:1"]), asks_of(A, "block:1"));
        fields["session_id"] = Value::Null;
        watch.event(json!({"type": "event_dropped", "payload": fields}));
        assert_eq!(watch.viewed(A, 1, &["block:1"]), asks_of(A, "block:1"));
    }

    #[test]
    fn a_session_that_is_back_is_asked_for_its_ports_again() {
        let mut watch = watching();
        watch.event(ports_changed(A, "block:1", &[8000]));
        watch.event(destroyed(A));
        assert!(watch.server.seen().ports.is_empty());
        assert_eq!(watch.viewed(A, 2, &["block:1"]), asks_of(A, "block:1"));
        assert!(watch.server.seen().ports.is_empty());
    }

    #[test]
    fn a_closed_block_and_a_session_no_longer_followed_have_no_ports() {
        let mut watch = watching();
        watch.event(ports_changed(A, "block:1", &[8000]));
        watch.event(in_session(
            A,
            "block_closed",
            json!({"block_id": "block:1"}),
        ));
        assert!(watch.server.seen().ports.is_empty());

        let mut watch = watching();
        watch.event(ports_changed(A, "block:1", &[8000]));
        watch.take(Input::Watch(&[]));
        assert!(watch.server.seen().ports.is_empty());
        watch.take(Input::Watch(&[A.to_owned()]));
        assert_eq!(watch.viewed(A, 2, &["block:1"]), asks_of(A, "block:1"));
    }

    #[test]
    fn a_session_the_server_no_longer_has_is_gone_until_it_is_back() {
        let mut watch = watching();
        watch.event(destroyed(A));
        assert_eq!(watch.server.seen().sessions, [(A.to_owned(), None)]);
        let created = json!({"type": "session_created", "payload": {
            "session": {"session_id": A, "label": "one"},
        }});
        let effects = watch.event(created);
        assert_eq!(effects, [Effect::View(A.into()), Effect::Clients(A.into())]);
        watch.viewed(A, 9, &["block:1"]);
        watch.clients(A, &[]);
        assert_eq!(
            watch.server.seen().sessions,
            [(A.to_owned(), Some(Vec::new()))]
        );
    }

    #[test]
    fn a_block_is_closed_only_when_the_server_says_so_and_is_told_so_once() {
        let mut watch = watching();
        watch.viewed(A, 2, &["block:1", "block:3"]);
        watch.viewed(A, 3, &[]);
        assert!(watch.server.seen().closed.is_empty(), "lost, not closed");
        let block = json!({"block_id": "block:3"});
        watch.event(in_session(A, "block_closed", block));
        assert_eq!(
            watch.server.seen().closed,
            HashSet::from(["block:3".into()])
        );
        watch.server.told();
        assert!(watch.server.seen().closed.is_empty());
    }

    #[test]
    fn a_block_that_went_to_another_session_was_not_closed() {
        let mut watch = watching();
        let block = json!({"block_id": "block:1"});
        watch.event(in_session(A, "block_closed", block.clone()));
        watch.event(in_session(B, "block_created", block));
        assert!(watch.server.seen().closed.is_empty());
    }

    #[test]
    fn the_blocks_of_a_session_that_was_ended_were_closed() {
        let mut watch = watching();
        // As a 1.1.0 server ends one.
        watch.event(in_session(
            A,
            "block_closed",
            json!({"block_id": "block:1"}),
        ));
        watch.event(destroyed(A));
        let seen = watch.server.seen();
        assert_eq!(seen.sessions, [(A.to_owned(), None)]);
        assert_eq!(seen.closed, HashSet::from(["block:1".into()]));
    }

    #[test]
    fn a_session_is_gone_no_sooner_than_its_blocks_are_known_to_be_closed() {
        let mut watch = watching();
        let there = watch.server.seen();
        watch.take(Input::Gone(A));
        assert_eq!(watch.server.seen(), there);
        let block = json!({"block_id": "block:1"});
        watch.event(in_session(A, "block_closed", block));
        watch.event(destroyed(A));
        let seen = watch.server.seen();
        assert_eq!(seen.sessions, [(A.to_owned(), None)]);
        assert_eq!(seen.closed, HashSet::from(["block:1".into()]));
    }

    #[test]
    fn a_session_followed_after_it_went_is_gone() {
        let mut watch = watching();
        let went = "session:went";
        watch.take(Input::Watch(&[went.to_owned()]));
        watch.take(Input::Gone(went));
        assert_eq!(watch.server.seen().sessions, [(went.to_owned(), None)]);
    }

    #[test]
    fn a_block_that_moved_while_events_were_dropped_was_not_closed() {
        let mut watch = watching();
        watch.seq += 1;
        let block = json!({"block_id": "block:1"});
        watch.event(in_session(A, "block_closed", block.clone()));
        watch.event(in_session(A, "block_closed", block));
        watch.viewed(B, 2, &["block:2", "block:1"]);
        assert!(watch.server.seen().closed.is_empty());
    }

    #[test]
    fn a_session_a_server_came_back_without_closed_nothing() {
        let mut watch = watching();
        let list = json!({"sessions": []});
        watch.take(Input::Listed {
            list: &list,
            seq: 0,
        });
        let seen = watch.server.seen();
        assert_eq!(seen.sessions, [(A.to_owned(), None)]);
        assert!(seen.closed.is_empty());
    }

    fn status(session: &str, name: &str, told: Value) -> Value {
        let fields = json!({"block_id": "block:1", "creator_name": CREATOR,
            "name": name, "payload": told});
        in_session(session, "block_event", fields)
    }

    #[test]
    fn a_terminal_s_program_is_asked_for_and_then_follows_what_it_says() {
        let mut watch = watching();
        let program = |app: &str, working| Program {
            app: app.into(),
            working,
            ..Program::default()
        };
        watch.take(Input::Program {
            block: "block:1",
            program: Some(program("claude-code", false)),
        });
        let known = |watch: &Watch| watch.server.seen().programs.get("block:1").cloned();
        assert_eq!(known(&watch), Some(program("claude-code", false)));
        let said = json!({"record": {"app": "claude-code", "state": "working"}});
        watch.event(status(A, "program_status_changed", said));
        assert_eq!(known(&watch), Some(program("claude-code", true)));
        let part = json!({"id": "task", "record": {"app": "cargo", "state": "done"}});
        watch.event(status(A, "program_status_changed", part));
        watch.event(status(
            A,
            "program_status_removed",
            json!({"ids": ["task"]}),
        ));
        assert_eq!(known(&watch), Some(program("claude-code", true)));
        watch.event(status(A, "program_status_removed", json!({"ids": [""]})));
        assert_eq!(known(&watch), None);
    }

    #[test]
    fn a_block_s_maker_is_the_terminal_its_client_runs_in() {
        let mut watch = watching();
        // As a 1.1.0 server tells a `rex run`.
        let client = json!({"client_id": "client:1", "principal": {"kind": "peer", "pid": 42}});
        let event = json!({"type": "client_joined", "payload": {"client": client}});
        assert_eq!(joined(&event), Some(("client:1", 42)));
        assert_eq!(
            joined(&json!({"type": "client_left", "payload": {"client": client}})),
            None
        );
        watch.event(event);
        watch.take(Input::Client {
            id: "client:1",
            block: "block:1",
        });
        let made = |watch: &mut Watch, block: &str, owner: &str, reason: &str| {
            watch.event(in_session(A, "block_created", json!({"block_id": block})));
            let owned = json!({"block_id": block, "owner": owner, "reason": reason});
            watch.event(in_session(A, "block_owner_changed", owned));
            watch.server.seen().makers.get(block).cloned()
        };
        assert_eq!(
            made(&mut watch, "block:8", "client:1", "create").as_deref(),
            Some("block:1")
        );
        assert_eq!(made(&mut watch, "block:9", "client:2", "create"), None);
        assert_eq!(made(&mut watch, "block:7", "client:1", "claim"), None);
        watch.event(json!({"type": "client_left", "payload": {"client_id": "client:1"}}));
        assert_eq!(made(&mut watch, "block:6", "client:1", "create"), None);
        assert_eq!(watch.server.seen().makers["block:8"], "block:1");
        watch.event(in_session(
            A,
            "block_closed",
            json!({"block_id": "block:8"}),
        ));
        assert!(watch.server.seen().makers.is_empty());
    }
}
