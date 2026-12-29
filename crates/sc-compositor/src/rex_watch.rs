//! A thread per Rex server with a session attached here. It reads the
//! server's sessions once, takes its events from there, and asks of it what
//! the desktop does, all on one connection.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, SendError, Sender, TryRecvError};
use std::time::{Duration, Instant};

use sc_rex::proto::Incoming;
use sc_rex::sessions::{self, Arrange};
use sc_rex::verbs::{self, Emptied};
use sc_rex::view;
use sc_rex::watch::{self, Effect as Call, Input, Seen};
use sc_rex::{link, Control, Error};
use serde_json::Value;
use tracing::{debug, info, warn};

use crate::provenance;
use crate::rex::RexNews;

/// For each call.
const TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) enum Ask {
    Session(sessions::Ask),
    /// The windows here that are blocks: by session and block.
    Show(BTreeSet<(String, String)>),
    /// Always answered, with [`RexNews::Made`].
    Make(Box<Make>),
}

/// A block to make in a session.
pub(crate) struct Make {
    /// Who asked, until they are told.
    pub ask: Option<u64>,
    pub key: String,
    pub session: String,
    /// Of the Rex window it gets.
    pub label: Option<String>,
    pub block: Value,
    /// When whoever asked does without it, unless the answer is lost before.
    /// With none they wait until the server says.
    pub until: Option<Instant>,
}

/// What a watch tells. A failure comes as the words to say.
pub(crate) enum Told {
    /// The server answered a beat, this fast.
    Heard(Duration),
    /// The followed sessions: on each beat, and when an event changed them.
    Seen(Box<Seen>),
    /// The session asked to end.
    Ended(String, Result<(), String>),
    /// The label asked for the session went to its server, or failed to.
    Labelled(String),
    /// The block asked to move, or why it stayed.
    Moved(String, Result<(), String>),
}

struct Teller {
    news: calloop::channel::Sender<RexNews>,
    endpoint: String,
    watch: u64,
}

impl Teller {
    fn tell(&self, told: Told) {
        let _ = self.news.send(RexNews::Watch {
            endpoint: self.endpoint.clone(),
            watch: self.watch,
            told,
        });
    }

    fn made(&self, ask: Option<u64>, made: Result<String, Error>) {
        if let Some(ask) = ask {
            let _ = self.news.send(RexNews::Made { ask, made });
        }
    }
}

/// The thread's handle. Dropped, the thread does what it was asked and ends.
pub(crate) struct Watch {
    asks: Sender<Ask>,
    /// A byte here has the thread look.
    wake: UnixStream,
    /// What it tells is marked with; a watch before it may still be telling.
    pub id: u64,
    /// The windows here that it was told of last.
    pub shows: BTreeSet<(String, String)>,
}

impl Watch {
    pub(crate) fn start(
        endpoint: &str,
        here: bool,
        id: u64,
        news: calloop::channel::Sender<RexNews>,
    ) -> Option<Watch> {
        let started = || {
            let (wake, woken) = UnixStream::pair()?;
            wake.set_nonblocking(true)?;
            woken.set_nonblocking(true)?;
            let (asks, asked) = channel();
            let watcher = Watcher {
                told: Teller {
                    news,
                    endpoint: endpoint.to_owned(),
                    watch: id,
                },
                here,
                following: Vec::new(),
                server: None,
                token: None,
                owed: Owed::default(),
                unanswered: Vec::new(),
            };
            std::thread::Builder::new()
                .name("rex-watch".into())
                .spawn(move || watcher.run(&asked, &woken))?;
            Ok(Watch {
                asks,
                wake,
                id,
                shows: BTreeSet::new(),
            })
        };
        started()
            .map_err(|e: std::io::Error| warn!(%e, endpoint, "cannot start the Rex watch"))
            .ok()
    }

    pub(crate) fn ask(&self, ask: Ask) -> Result<(), SendError<Ask>> {
        self.asks.send(ask)?;
        let _ = (&self.wake).write(&[0]);
        Ok(())
    }
}

fn away() -> Error {
    Error::Io(ErrorKind::NotConnected.into())
}

/// The server answered, if not as hoped.
fn refused(e: &Error) -> bool {
    matches!(e, Error::Rpc(_) | Error::Protocol(_))
}

/// Fails only when the server may not have been told.
fn told(done: Result<(), Error>, about: &str) -> Result<(), Error> {
    match done {
        Err(e) if refused(&e) => debug!(%e, about, "the Rex server would not"),
        done => return done,
    }
    Ok(())
}

/// Why a watch could not do what it was asked, as it is said.
fn why(e: Error) -> String {
    match e {
        Error::Rpc(e) if e.code == "not_found" => "Rex no longer holds it".to_owned(),
        Error::Rpc(e) => e.message,
        _ => "its machine is not answering".to_owned(),
    }
}

/// A server a watch has joined, and what it knows of the sessions there.
struct Joined {
    control: Control<sc_rex::Link>,
    /// The connection's socket, to wait on.
    socket: OwnedFd,
    /// On this machine, whose processes can be looked up.
    here: bool,
    /// How the server knows us, as the last beat told.
    me: Value,
    sessions: watch::Server,
    /// The calls the sessions asked for, not yet made.
    calls: VecDeque<Call>,
    told: Option<Seen>,
    /// The windows here that this connection told the server of.
    shown: BTreeSet<(String, String)>,
}

impl Joined {
    fn take(&mut self, input: Input) {
        for effect in self.sessions.transition(input) {
            if !self.calls.contains(&effect) {
                self.calls.push_back(effect);
            }
        }
    }

    /// The beat: whether the server answers, and how fast.
    fn ping(&mut self) -> Result<Duration, Error> {
        let start = Instant::now();
        self.me = verbs::whoami(&mut self.control)?;
        self.told = None;
        let rtt = start.elapsed();
        self.take(Input::Beat);
        Ok(rtt)
    }

    /// Takes the events that have come, without waiting for more.
    fn drain(&mut self) -> Result<(), Error> {
        let link = self.control.get_ref();
        link.set_nonblocking(true).map_err(Error::Io)?;
        let end = loop {
            match self.control.poll() {
                Ok(Some(Incoming::Event { seq, payload })) => {
                    let (event, now) = (&payload, Instant::now());
                    self.take(Input::Event { seq, event, now });
                    self.meet(event);
                }
                Ok(Some(_)) => {}
                Ok(None) => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        let link = self.control.get_ref();
        link.set_nonblocking(false).map_err(Error::Io)?;
        end
    }

    /// Learns which terminal a client that joined runs in, while it is
    /// there to ask: `rex run` lives for a few milliseconds.
    fn meet(&mut self, event: &Value) {
        let Some((id, pid)) = watch::joined(event).filter(|_| self.here) else {
            return;
        };
        let (_, block) = provenance::inside(provenance::ancestry(pid), provenance::block_of);
        if let Some(block) = &block {
            self.take(Input::Client { id, block });
        }
    }

    /// False once the server let the call's time run out.
    fn make(&mut self, call: Call) -> Result<bool, Error> {
        match call {
            Call::List => {
                let (list, seq) = verbs::list(&mut self.control)?;
                self.take(Input::Listed { list: &list, seq });
            }
            Call::View(id) => {
                let id = id.as_str();
                match verbs::view(&mut self.control, id) {
                    Ok((view, seq)) => {
                        let left = verbs::close_left(&mut self.control, id, view::placed(&view));
                        let view = &view;
                        self.take(Input::Viewed { id, view, seq });
                        told(left.map(|_| ()), id)?;
                    }
                    Err(e) if verbs::gone(&e) => self.take(Input::Gone(id)),
                    Err(Error::Rpc(_)) => {}
                    Err(e) => return Err(e),
                }
            }
            Call::Clients(id) => {
                let id = id.as_str();
                let ours = [crate::term_link::NAME, sc_rex::page::PROGRAM];
                let (others, seq) = match verbs::clients(&mut self.control, id) {
                    Ok((clients, seq)) => (link::others(&clients, &self.me, &ours), seq),
                    Err(e) if verbs::gone(&e) => {
                        self.take(Input::Gone(id));
                        return Ok(true);
                    }
                    // The server answered, and the session is there.
                    Err(Error::Rpc(_)) => (Vec::new(), 0),
                    Err(e) => return Err(e),
                };
                self.take(Input::Clients { id, others, seq });
            }
            Call::Ports { session, block } => {
                let Some(ports) = verbs::ports(&mut self.control, &session, &block)? else {
                    debug!(block, "the Rex server did not list a block's ports in time");
                    return Ok(false);
                };
                self.take(Input::Ports {
                    block: &block,
                    ports,
                });
            }
            Call::Program { session, block } => {
                let Some(program) = verbs::program(&mut self.control, &session, &block)? else {
                    debug!(
                        block,
                        "the Rex server did not say in time what a block runs"
                    );
                    return Ok(false);
                };
                self.take(Input::Program {
                    block: &block,
                    program,
                });
            }
            Call::Place { session, block } => {
                let (place, in_time) = match verbs::place(&mut self.control, &session, &block) {
                    Ok(place) => (Some(place), true),
                    Err(e) if refused(&e) => (None, true),
                    Err(e) if e.is_late() => (None, false),
                    Err(e) => return Err(e),
                };
                let block = block.as_str();
                self.take(Input::Place { block, place });
                return Ok(in_time);
            }
        }
        Ok(true)
    }

    /// Makes the next call there is to make. False when there is none, or once
    /// the server let a call's time run out: the beat is due by then, and its
    /// ping tells a slow server from one that is gone.
    fn step(&mut self, owed: &mut Owed) -> Result<bool, Error> {
        self.drain()?;
        if let Some((session, how)) = owed.arranged.front() {
            self.arrange(session, how)?;
            owed.arranged.pop_front();
            owed.made += 1;
        } else if let Some(block) = owed.close(&self.sessions) {
            self.pay(owed, &block)?;
        } else if let Some(call) = Call::next(&mut self.calls) {
            if let Call::View(id) = &call {
                owed.read_again(id);
            }
            return self.make(call);
        } else if let Some((session, block)) = self.untold(owed) {
            told(verbs::show(&mut self.control, &session, &block), &block)?;
            self.take(Input::Shown(&block));
            self.shown.insert((session, block));
        } else if let Some(block) = owed.block(&self.sessions) {
            self.pay(owed, &block)?;
        } else if let Some(session) = owed.due(Instant::now()) {
            match self.end_empty(&session)? {
                true => owed.sessions.insert(session, None),
                false => owed.sessions.remove(&session),
            };
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// A window here that the server was not told of on this connection, or
    /// says that no desktop has.
    fn untold(&self, owed: &Owed) -> Option<(String, String)> {
        let known =
            |at: &(String, String)| self.shown.contains(at) && self.sessions.is_shown(&at.1);
        owed.windows.iter().find(|at| !known(at)).cloned()
    }

    fn arrange(&mut self, session: &str, how: &Arrange) -> Result<(), Error> {
        let c = &mut self.control;
        let done = match how {
            Arrange::Under { block, above } => verbs::stack_under(c, session, block, above),
            Arrange::Out(block) => verbs::own_window(c, session, block),
            Arrange::Swap([one, other]) => verbs::swap_blocks(c, session, one, other),
            Arrange::Trade(columns) => verbs::trade_columns(c, session, columns),
            Arrange::Order(blocks) => verbs::order_windows(c, session, blocks),
        };
        told(done, session)
    }

    /// Still owed when the block has left the session it was in.
    fn pay(&mut self, owed: &mut Owed, block: &str) -> Result<(), Error> {
        if let Some(session) = self.sessions.home(block) {
            let done = match &owed.blocks[block] {
                Some(label) => verbs::set_block_label(&mut self.control, &session, block, label),
                None => verbs::close_block(&mut self.control, &session, block),
            };
            if done.as_ref().is_err_and(verbs::lacks) {
                let (id, now) = (session.as_str(), Instant::now());
                self.take(Input::Left { id, block, now });
                return Ok(());
            }
            told(done, block)?;
        }
        owed.blocks.remove(block);
        Ok(())
    }

    /// Whether it is still to end, once a client at work in it is gone.
    fn end_empty(&mut self, session: &str) -> Result<bool, Error> {
        let done = verbs::end_empty(&mut self.control, session);
        if matches!(done, Ok(Emptied::Ended)) {
            info!(session, "ended a Rex session with no block left");
        }
        let held = matches!(done, Ok(Emptied::Held));
        told(done.map(|_| ()), session).map(|()| held)
    }

    /// Tells the sessions when they changed, or were not told since the beat.
    fn tell(&mut self, told: &Teller, arranged: u64) {
        let seen = Seen {
            arranged,
            ..self.sessions.seen()
        };
        self.sessions.told();
        if self.told.as_ref() != Some(&seen) {
            told.tell(Told::Seen(Box::new(seen.clone())));
        }
        self.told = Some(Seen {
            closed: Default::default(),
            ..seen
        });
    }
}

/// What a server is told however often the connection to it is lost.
#[derive(Default)]
struct Owed {
    /// How the blocks of each session are arranged, the latest last.
    arranged: VecDeque<(String, Arrange)>,
    /// How many of those were made.
    made: u64,
    /// The blocks to give a label or, without one, to close, as soon as the
    /// server says which session has them.
    blocks: BTreeMap<String, Option<String>>,
    /// The sessions let go of, and when each is to end if it has no block:
    /// `None` until one that a client is at work in is read again.
    sessions: BTreeMap<String, Option<Instant>>,
    /// The windows here that are blocks, for as long as they are.
    windows: BTreeSet<(String, String)>,
}

impl Owed {
    fn is_empty(&self) -> bool {
        self.arranged.is_empty() && self.blocks.is_empty() && self.sessions.is_empty()
    }

    /// The next block to close that is known to be in a session.
    fn close(&self, sessions: &watch::Server) -> Option<String> {
        let mut blocks = self.blocks.iter();
        let known = blocks.find(|(b, label)| label.is_none() && sessions.home(b).is_some());
        known.map(|(block, _)| block.clone())
    }

    /// The next block that is in a session, or will be in none.
    fn block(&self, sessions: &watch::Server) -> Option<String> {
        let now = Instant::now();
        let mut blocks = self.blocks.keys();
        blocks.find(|b| !sessions.on_its_way(b, now)).cloned()
    }

    fn due(&self, now: Instant) -> Option<String> {
        let mut sessions = self.sessions.iter();
        let due = sessions.find(|(_, at)| at.is_some_and(|at| at <= now));
        due.map(|(session, _)| session.clone())
    }

    fn read_again(&mut self, session: &str) {
        if let Some(at @ None) = self.sessions.get_mut(session) {
            *at = Some(Instant::now());
        }
    }
}

struct Watcher {
    told: Teller,
    here: bool,
    following: Vec<String>,
    server: Option<Joined>,
    /// Continues the client of a connection that dropped.
    token: Option<String>,
    owed: Owed,
    /// The blocks a server that was lost since may have made.
    unanswered: Vec<Make>,
}

impl Watcher {
    /// Lasts until every handle is dropped and nothing is owed or unanswered.
    /// A silent server is rejoined on each beat.
    fn run(mut self, asked: &Receiver<Ask>, wake: &UnixStream) {
        let mut beat = Instant::now();
        let mut closing = false;
        loop {
            let mut woken = [0; 64];
            while matches!((&*wake).read(&mut woken), Ok(n) if n > 0) {}
            let now = Instant::now();
            let due = now >= beat;
            if due {
                beat = now + link::BEAT;
            }
            if due && self.server.is_none() {
                self.join();
            }
            loop {
                match asked.try_recv() {
                    Ok(ask) => self.take(ask),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        closing = true;
                        break;
                    }
                }
            }
            let more = self.hear(due);
            if closing && self.owed.is_empty() && self.unanswered.is_empty() {
                break;
            }
            if more {
                continue;
            }
            let server = self.server.as_ref();
            let due = self.owed.sessions.values().flatten().min().copied();
            let settles = server.map(|joined| &joined.sessions);
            let settles = settles.filter(|s| s.caught_up()).and_then(|s| s.settles());
            let sooner = due.filter(|_| server.is_some()).into_iter().chain(settles);
            let until = sooner.fold(beat, Instant::min);
            let socket = server.map(|joined| &joined.socket);
            wait(socket, (!closing).then_some(wake), until);
        }
        if let Some(joined) = self.server {
            joined.control.close();
        }
    }

    /// Joins the server as a client that can act on every session and is
    /// sent their events.
    fn join(&mut self) {
        let endpoint = &self.told.endpoint;
        let joined = || -> Result<(Joined, Value, u64), Error> {
            let link = sc_rex::connect(endpoint).map_err(Error::Io)?;
            link.set_timeout(Some(TIMEOUT)).map_err(Error::Io)?;
            let mut control = Control::open(link, link::WATCH, self.token.as_deref())?;
            let (list, seq) = verbs::watch_all(&mut control)?;
            let joined = Joined {
                socket: control.get_ref().fd().map_err(Error::Io)?,
                control,
                here: self.here,
                me: Value::Null,
                sessions: Default::default(),
                calls: VecDeque::new(),
                told: None,
                shown: BTreeSet::new(),
            };
            Ok((joined, list, seq))
        };
        let (mut joined, list, seq) = match joined() {
            Ok(joined) => joined,
            Err(e) => return debug!(%e, endpoint, "the Rex server is not answering"),
        };
        let fresh = joined.control.welcome["client"]["reconnect_token"].as_str();
        self.token = fresh.map(str::to_owned).or(self.token.take());
        joined.take(Input::Watch(&self.following));
        joined.take(Input::Listed { list: &list, seq });
        self.server = Some(joined);
        while let Some(make) = self.unanswered.pop_if(|_| self.server.is_some()) {
            self.make(make);
        }
    }

    fn lost(&mut self, e: &Error) {
        debug!(%e, endpoint = self.told.endpoint, "the Rex server stopped answering");
        self.server = None;
    }

    /// Makes `call`. One the connection fails has the next beat join again.
    fn call<T>(
        &mut self,
        call: impl FnOnce(&mut Control<sc_rex::Link>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let Some(joined) = &mut self.server else {
            return Err(away());
        };
        let answer = call(&mut joined.control);
        if let Some(e) = answer.as_ref().err().filter(|e| !refused(e)) {
            self.lost(e);
        }
        answer
    }

    fn follow(&mut self, sessions: Vec<String>) {
        self.owed.sessions.retain(|id, _| !sessions.contains(id));
        self.following = sessions;
        if let Some(joined) = &mut self.server {
            joined.take(Input::Watch(&self.following));
        }
    }

    /// The session ended by our own asking.
    fn ended(&mut self, session: &str) {
        self.following.retain(|s| s != session);
        if let Some(joined) = &mut self.server {
            joined.take(Input::Ended(session));
        }
    }

    fn take(&mut self, ask: Ask) {
        match ask {
            Ask::Session(ask) => {
                if let Some(told) = self.session(ask) {
                    self.told.tell(told);
                }
            }
            Ask::Show(windows) => self.owed.windows = windows,
            Ask::Make(make) => {
                let late = make.until.is_some_and(|until| until <= Instant::now());
                match late || self.server.is_none() {
                    true => self.told.made(make.ask, Err(away())),
                    false => self.make(*make),
                }
            }
        }
    }

    /// Has the server make the block, or say that it did when it was asked
    /// before. One that nobody waits for any more is closed.
    fn make(&mut self, mut make: Make) {
        let (key, session, label) = (&make.key, &make.session, make.label.as_deref());
        let made = self.call(|c| verbs::make_block(c, key, session, label, &make.block));
        if let Ok(block) = &made {
            // Refused where this connection is not attached, and owns nothing.
            let _ = self.call(|c| verbs::disown(c, session, block));
        }
        let Some(joined) = &mut self.server else {
            let waits = make.until.is_none();
            if !waits {
                self.told.made(make.ask.take(), made);
            }
            // On another machine somebody may be using it by the next answer.
            if waits || self.here {
                self.unanswered.push(make);
            }
            return;
        };
        if let Ok(block) = &made {
            let id = &make.session;
            joined.take(Input::Made { id, block });
            if make.ask.is_none() {
                self.owed.blocks.insert(block.clone(), None);
            }
        }
        self.told.made(make.ask, made);
    }

    fn session(&mut self, ask: sessions::Ask) -> Option<Told> {
        use sessions::Ask;
        match ask {
            Ask::Follow(latest) => {
                self.follow(latest);
                None
            }
            Ask::Label { session, label } => {
                if let Err(e) = self.call(|c| verbs::set_label(c, &session, &label)) {
                    debug!(%e, session, "the Rex server would not take the label");
                }
                Some(Told::Labelled(session))
            }
            Ask::Move { session, block, to } => {
                let went = self.call(|c| verbs::move_block(c, &session, &block, &to));
                if let (Ok(()), Some(joined)) = (&went, &mut self.server) {
                    let (id, block) = (to.as_str(), block.as_str());
                    joined.take(Input::Made { id, block });
                }
                Some(Told::Moved(block, went.map_err(|e| e.to_string())))
            }
            Ask::Arrange { session, how } => {
                self.owed.arranged.push_back((session, how));
                None
            }
            Ask::End(id) => {
                let ended = self.call(|c| verbs::end(c, &id));
                if ended.is_ok() {
                    self.ended(&id);
                }
                Some(Told::Ended(id, ended.map_err(why)))
            }
            Ask::EndEmpty(id) => {
                let at = Instant::now() + link::BEAT;
                self.owed.sessions.insert(id, Some(at));
                None
            }
            Ask::Close(block) => {
                self.owed.blocks.insert(block, None);
                None
            }
            Ask::Went(block) => {
                if !stopping() {
                    self.owed.blocks.insert(block, None);
                }
                None
            }
            Ask::Title { block, label } => {
                self.owed.blocks.insert(block, Some(label));
                None
            }
        }
    }

    /// Takes what the server says; on a beat, asks whether it still answers.
    /// True when there is more to do, so that what is asked for meanwhile does
    /// not wait for all of it.
    fn hear(&mut self, due: bool) -> bool {
        let Some(joined) = &mut self.server else {
            return false;
        };
        let heard = match due {
            true => joined.ping().map(Some),
            false => Ok(None),
        };
        let more = heard.and_then(|rtt| {
            if let Some(rtt) = rtt {
                self.told.tell(Told::Heard(rtt));
            }
            joined.step(&mut self.owed)
        });
        match more {
            Ok(false) => {}
            Ok(true) => return true,
            Err(e) => {
                self.lost(&e);
                return false;
            }
        }
        let settles = joined.sessions.settles();
        if joined.sessions.caught_up() && settles.is_none_or(|at| at <= Instant::now()) {
            joined.tell(&self.told, self.owed.made);
        }
        false
    }
}

/// Whether the machine, or what runs on it for this user, is being stopped.
fn stopping() -> bool {
    let mut asked = Command::new("systemctl");
    asked.args(["--user", "is-system-running"]);
    let said = asked.stderr(Stdio::null()).output();
    said.is_ok_and(|said| said.stdout.starts_with(b"stopping"))
}

/// Sleeps until `until`, or until the server or the compositor says something.
fn wait(socket: Option<&OwnedFd>, wake: Option<&UnixStream>, until: Instant) {
    use rustix::event::{poll, PollFd, PollFlags, Timespec};
    let mut fds: Vec<PollFd> = Vec::new();
    fds.extend(socket.map(|fd| PollFd::new(fd, PollFlags::IN)));
    fds.extend(wake.map(|fd| PollFd::new(fd, PollFlags::IN)));
    let left = until.saturating_duration_since(Instant::now());
    let timeout = Timespec {
        tv_sec: left.as_secs() as i64,
        tv_nsec: left.subsec_nanos().into(),
    };
    let _ = poll(&mut fds, Some(&timeout));
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::os::unix::net::UnixListener;
    use std::path::Path;
    use std::sync::mpsc::sync_channel;

    use sc_rex::proto::terminal::CREATOR;
    use sc_rex::proto::wayland::ABOUT;
    use serde_json::json;

    use super::*;

    #[test]
    fn a_watch_let_go_ends_only_once_it_owes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("rex.sock");
        let server = UnixListener::bind(&socket).unwrap();
        server.set_nonblocking(true).unwrap();
        let dialled_and_hung_up_on = || {
            let start = Instant::now();
            while server.accept().is_err() {
                if start.elapsed() > link::BEAT * 2 {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            true
        };
        let watch = || {
            let (news, told) = calloop::channel::channel();
            let watch = Watch::start(socket.to_str().unwrap(), true, 1, news).unwrap();
            (watch, told)
        };
        let (idle, told) = watch();
        drop(idle);
        assert!(dialled_and_hung_up_on());
        assert!(told.recv().is_err(), "it ended");
        let (owing, _told) = watch();
        let close = sessions::Ask::Close("block:1".into());
        owing.ask(Ask::Session(close)).unwrap();
        drop(owing);
        assert!(dialled_and_hung_up_on());
        assert!(dialled_and_hung_up_on(), "it dials again");
    }

    /// The server hangs up, the first time, in place of saying that it made
    /// `block:1`.
    fn ask_a_slow_server(
        dir: &Path,
        here: bool,
        until: Option<Instant>,
    ) -> (Watch, calloop::channel::Channel<RexNews>, Receiver<Value>) {
        let socket = dir.join("rex.sock");
        let server = UnixListener::bind(&socket).unwrap();
        let (tell, asked) = channel();
        std::thread::spawn(move || {
            let mut lost = true;
            for stream in server.incoming() {
                sc_rex::fake::serve(stream.unwrap(), |msg| {
                    let _ = tell.send(msg.clone());
                    let make = msg["method"] == "session.new_window";
                    let first = make && std::mem::take(&mut lost);
                    (!first).then(|| json!({"payload": {"block_ids": ["block:1"]}}))
                });
            }
        });
        let (news, told) = calloop::channel::channel();
        let watch = Watch::start(socket.to_str().unwrap(), here, 1, news).unwrap();
        let make = Make {
            ask: Some(7),
            key: "key".into(),
            session: "session:a".into(),
            label: None,
            block: json!({"label": "Oslo"}),
            until,
        };
        watch.ask(Ask::Make(Box::new(make))).unwrap();
        (watch, told, asked)
    }

    #[test]
    fn a_block_is_told_with_its_maker_though_the_view_comes_before_the_events() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("rex.sock");
        let server = UnixListener::bind(&socket).unwrap();
        std::thread::spawn(move || {
            let (stream, _) = server.accept().unwrap();
            let info = json!({"label": "asked:7"});
            let client = json!({"client_id": "client:1", "info": info});
            let of_session = |kind: &str, fields: Value| {
                json!({"type": "session_event", "payload": {
                    "session_id": "session:a",
                    "event": {"type": kind, "payload": fields},
                }})
            };
            let owned = json!({"block_id": "block:1", "owner": "client:1", "reason": "create"});
            let late = [
                json!({"type": "client_joined", "payload": {"client": client}}),
                of_session("block_created", json!({"block_id": "block:1"})),
                of_session("block_owner_changed", owned),
            ];
            let mut views = 0;
            sc_rex::fake::serve(stream, |msg| {
                Some(match msg["method"].as_str().unwrap() {
                    "session.attach_all" => {
                        let listed = json!({"session_id": "session:a", "label": "x"});
                        json!({"payload": {"sessions": [listed]}})
                    }
                    "session.list_clients" if views == 1 => {
                        json!({"payload": {}, "then": [of_session("block_created", json!({}))]})
                    }
                    "session.view" => {
                        views += 1;
                        let mut view = json!({"session_id": "session:a", "revision": views});
                        if views != 2 {
                            return Some(json!({"payload": view}));
                        }
                        let block =
                            json!({"block_id": "block:1", "creator_name": "x", "ui": ["terminal"]});
                        view["windows"] = json!([{"layers": [{"blocks": [block]}]}]);
                        json!({"payload": view, "ahead": late.len(), "then": late})
                    }
                    _ => json!({"payload": {}}),
                })
            });
        });
        let (news, told) = calloop::channel::channel();
        let watch = Watch::start(socket.to_str().unwrap(), true, 1, news).unwrap();
        let follow = sessions::Ask::Follow(vec!["session:a".into()]);
        watch.ask(Ask::Session(follow)).unwrap();
        let has = |s: &Seen| s.blocks.get("session:a").is_some_and(|b| !b.is_empty());
        let first = seen(&told, has).unwrap();
        let maker = first.makers.get("block:1");
        assert_eq!(maker.map(String::as_str), Some("asked:7"));
    }

    /// The next answer to an ask, `None` when the watch ends without one.
    fn made(told: &calloop::channel::Channel<RexNews>) -> Option<(u64, Option<String>)> {
        std::iter::from_fn(|| told.recv().ok()).find_map(|news| match news {
            RexNews::Made { ask, made } => Some((ask, made.ok())),
            _ => None,
        })
    }

    /// The sessions as they are first told so that it `holds`.
    fn seen(
        told: &calloop::channel::Channel<RexNews>,
        holds: impl Fn(&Seen) -> bool,
    ) -> Option<Seen> {
        std::iter::from_fn(|| told.recv().ok()).find_map(|news| match news {
            RexNews::Watch {
                told: Told::Seen(seen),
                ..
            } => Some(*seen).filter(&holds),
            _ => None,
        })
    }

    fn asked_to(asked: &Receiver<Value>, method: &str) -> Vec<Value> {
        let calls = asked.try_iter().filter(|call| call["method"] == method);
        calls.map(|call| call["payload"].clone()).collect()
    }

    #[test]
    fn a_block_whose_answer_was_lost_is_asked_for_again_as_the_same_one() {
        let dir = tempfile::tempdir().unwrap();
        let (_watch, told, asked) = ask_a_slow_server(dir.path(), true, None);
        assert_eq!(made(&told), Some((7, Some("block:1".to_owned()))));
        let asked = asked_to(&asked, "session.new_window");
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[0], asked[1]);
        assert_eq!(asked[0]["idempotency_key"], "key");
    }

    #[test]
    fn a_block_made_here_is_left_for_the_client_that_shows_it_to_size() {
        let dir = tempfile::tempdir().unwrap();
        let (_watch, told, asked) = ask_a_slow_server(dir.path(), true, None);
        assert_eq!(made(&told), Some((7, Some("block:1".to_owned()))));
        let left = json!({"session_id": "session:a", "block_ids": ["block:1"]});
        assert_eq!(asked_to(&asked, "session.disown_block"), [left]);
    }

    #[test]
    fn a_block_whoever_asked_did_without_is_closed_when_the_server_says_it_was_made() {
        let dir = tempfile::tempdir().unwrap();
        let until = Instant::now() + Duration::from_secs(60);
        let (watch, told, asked) = ask_a_slow_server(dir.path(), true, Some(until));
        assert_eq!(made(&told), Some((7, None)));
        drop(watch);
        assert_eq!(made(&told), None, "they are told once");
        let closed = asked_to(&asked, "block.close");
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0]["block_id"], "block:1");
    }

    #[test]
    fn a_block_whoever_asked_did_without_is_never_closed_on_another_machine() {
        let dir = tempfile::tempdir().unwrap();
        let until = Instant::now() + Duration::from_secs(60);
        let (watch, told, asked) = ask_a_slow_server(dir.path(), false, Some(until));
        assert_eq!(made(&told), Some((7, None)));
        drop(watch);
        assert_eq!(made(&told), None);
        assert!(asked_to(&asked, "block.close").is_empty());
    }

    /// A server whose `held` says what each session has, and the calls that
    /// name a session, as they come: the call, the session and the block. Each
    /// is answered once it is taken.
    fn holding(
        socket: &std::path::Path,
        held: &[(&str, &[&str])],
    ) -> Receiver<(String, String, String)> {
        let server = UnixListener::bind(socket).unwrap();
        let own = |(id, blocks): &(&str, &[&str])| {
            let blocks: Vec<String> = blocks.iter().map(|b| (*b).to_owned()).collect();
            ((*id).to_owned(), blocks)
        };
        let mut held: BTreeMap<String, Vec<String>> = held.iter().map(own).collect();
        let (tell, asked) = sync_channel(0);
        std::thread::spawn(move || {
            for stream in server.incoming() {
                sc_rex::fake::serve(stream.unwrap(), |msg| {
                    let (method, ask) = (msg["method"].as_str().unwrap(), &msg["payload"]);
                    let of = |key: &str| ask[key].as_str().unwrap_or_default().to_owned();
                    let (session, block) = (of("session_id"), of("block_id"));
                    if !session.is_empty() {
                        let call = (method.to_owned(), session.clone(), block.clone());
                        tell.send(call).unwrap();
                    }
                    let answer = match method {
                        "session.attach_all" | "session.list" => {
                            let listed = |id| json!({"session_id": id, "label": "x"});
                            json!({"sessions": held.keys().map(listed).collect::<Vec<_>>()})
                        }
                        "session.view" => {
                            let window = |id: &String| {
                                let block = json!({"block_id": id, "creator_name": CREATOR});
                                json!({"window_id": id, "layers": [{"blocks": [block]}]})
                            };
                            let windows: Vec<Value> = held[&session].iter().map(window).collect();
                            json!({"session_id": session, "revision": 1, "windows": windows})
                        }
                        "session.list_blocks" => {
                            let block = |id| json!({"block_id": id});
                            json!({"blocks": held[&session].iter().map(block).collect::<Vec<_>>()})
                        }
                        "block.close" => {
                            held.get_mut(&session).unwrap().retain(|b| *b != block);
                            json!({})
                        }
                        "session.transfer_window" => {
                            let window = of("window_id");
                            held.get_mut(&session).unwrap().retain(|b| *b != window);
                            held.get_mut(&of("to_session_id")).unwrap().push(window);
                            json!({})
                        }
                        _ => json!({}),
                    };
                    Some(json!({"payload": answer}))
                });
            }
        });
        asked
    }

    #[test]
    fn a_block_moved_from_here_is_closed_where_it_went_before_an_event_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("rex.sock");
        let asked = holding(&socket, &[("session:a", &["block:1"]), ("session:b", &[])]);
        let (news, _told) = calloop::channel::channel();
        let watch = Watch::start(socket.to_str().unwrap(), true, 1, news).unwrap();
        let calls = || std::iter::from_fn(|| asked.recv_timeout(link::BEAT * 2).ok());
        assert_eq!(calls().take(2).count(), 2, "both sessions are read");
        let moved = sessions::Ask::Move {
            session: "session:a".into(),
            block: "block:1".into(),
            to: "session:b".into(),
        };
        watch.ask(Ask::Session(moved)).unwrap();
        let close = sessions::Ask::Close("block:1".into());
        watch.ask(Ask::Session(close)).unwrap();
        let closed = calls().find(|(method, ..)| method == "block.close");
        let closed = closed
            .as_ref()
            .map(|(m, s, b)| (m.as_str(), s.as_str(), b.as_str()));
        let there = ("block.close", "session:b", "block:1");
        assert_eq!(closed, Some(there));
    }

    #[test]
    fn a_close_does_not_wait_until_every_session_is_read_and_a_title_does() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("rex.sock");
        let held: &[(&str, &[&str])] = &[
            ("session:a", &["block:1", "block:2"]),
            ("session:b", &[]),
            ("session:c", &[]),
            ("session:d", &[]),
        ];
        let asked = holding(&socket, held);
        let (news, _told) = calloop::channel::channel();
        let watch = Watch::start(socket.to_str().unwrap(), true, 1, news).unwrap();
        let mut calls = std::iter::from_fn(|| asked.recv_timeout(link::BEAT * 2).ok());
        assert!(calls.any(|(_, session, _)| session == "session:b"));
        let (block, label) = ("block:1".to_owned(), "new".to_owned());
        let title = sessions::Ask::Title { block, label };
        for ask in [title, sessions::Ask::Close("block:2".into())] {
            watch.ask(Ask::Session(ask)).unwrap();
        }
        let next: Vec<_> = calls.map(|(call, ..)| call).take(4).collect();
        let at = |call: &str| next.iter().position(|c| c == call);
        assert!(matches!(at("block.close"), Some(0 | 1)), "{next:?}");
        assert_eq!(at("session.set_block_label"), Some(3), "{next:?}");
    }

    #[test]
    fn windows_put_in_another_order_while_the_server_is_away_are_so_there_once_it_is_back() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("rex.sock");
        let (news, _told) = calloop::channel::channel();
        let watch = Watch::start(socket.to_str().unwrap(), true, 1, news).unwrap();
        let how = Arrange::Order(vec!["block:2".into(), "block:1".into()]);
        let session = "session:a".to_owned();
        let arrange = sessions::Ask::Arrange { session, how };
        watch.ask(Ask::Session(arrange)).unwrap();
        drop(watch);
        std::thread::sleep(link::BEAT / 2);
        let asked = holding(&socket, &[("session:a", &["block:1", "block:2"])]);
        let mut calls = std::iter::from_fn(|| asked.recv_timeout(link::BEAT * 2).ok());
        assert!(calls.any(|(method, ..)| method == "session.move_window"));
    }

    #[test]
    fn it_tells_how_many_arrangements_it_has_made() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("rex.sock");
        let asked = holding(&socket, &[("session:a", &["block:1", "block:2"])]);
        std::thread::spawn(move || asked.iter().count());
        let (news, told) = calloop::channel::channel();
        let watch = Watch::start(socket.to_str().unwrap(), true, 1, news).unwrap();
        assert_eq!(seen(&told, |_| true).unwrap().arranged, 0);
        let how = Arrange::Order(vec!["block:2".into(), "block:1".into()]);
        let session = "session:a".to_owned();
        let arrange = sessions::Ask::Arrange { session, how };
        watch.ask(Ask::Session(arrange)).unwrap();
        assert_eq!(seen(&told, |s| s.arranged > 0).unwrap().arranged, 1);
    }

    /// The sessions that a block of `session:a` is closed in, one after the
    /// other, on a server whose answer to the first close is `first`: it hangs
    /// up without one.
    fn closed_in(mut first: Option<Value>) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("rex.sock");
        let server = UnixListener::bind(&socket).unwrap();
        let (tell, closed) = channel();
        std::thread::spawn(move || {
            let joined = 1 + usize::from(first.is_none());
            for stream in server.incoming().take(joined) {
                sc_rex::fake::serve(stream.unwrap(), |msg| {
                    let id = msg["payload"]["session_id"].as_str().unwrap_or_default();
                    let answer = match msg["method"].as_str().unwrap() {
                        "session.attach_all" => {
                            let listed = |id| json!({"session_id": id, "label": "x"});
                            let all = ["session:a", "session:b"].map(listed);
                            json!({"sessions": all})
                        }
                        "session.view" if id == "session:a" => {
                            let block = json!({"block_id": "block:1", "creator_name": CREATOR});
                            let windows = json!([{"layers": [{"blocks": [block]}]}]);
                            json!({"session_id": id, "revision": 1, "windows": windows})
                        }
                        "block.close" => {
                            tell.send(id.to_owned()).unwrap();
                            return first.replace(json!({"payload": {}}));
                        }
                        _ => json!({}),
                    };
                    Some(json!({"payload": answer}))
                });
            }
        });
        let (news, _told) = calloop::channel::channel();
        let watch = Watch::start(socket.to_str().unwrap(), true, 1, news).unwrap();
        let close = sessions::Ask::Close("block:1".into());
        watch.ask(Ask::Session(close)).unwrap();
        drop(watch);
        std::iter::from_fn(|| closed.recv_timeout(link::BEAT * 2).ok()).collect()
    }

    #[test]
    fn a_close_goes_after_a_block_that_another_client_moves_just_then() {
        let went = json!({"type": "session_event", "payload": {
            "session_id": "session:b",
            "event": {"type": "block_created", "payload": {"block_id": "block:1"}},
        }});
        let lacks = json!({"code": "not_found", "message": "block not found"});
        let answer = json!({"error": lacks, "then": [went]});
        assert_eq!(closed_in(Some(answer)), ["session:a", "session:b"]);
    }

    #[test]
    fn a_close_is_told_again_after_the_connection_failed() {
        assert_eq!(closed_in(None), ["session:a", "session:a"]);
    }

    #[test]
    fn a_block_another_client_moves_is_not_told_as_closed() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("rex.sock");
        let server = UnixListener::bind(&socket).unwrap();
        std::thread::spawn(move || {
            let event = |id: &str, kind: &str, block: &str| {
                json!({"type": "session_event", "payload": {
                    "session_id": id,
                    "event": {"type": kind, "payload": {"block_id": block}},
                }})
            };
            let (stream, _) = server.accept().unwrap();
            sc_rex::fake::serve(stream, |msg| {
                let of = |id: &str| json!({"session_id": id, "label": id, "revision": 1});
                Some(match msg["method"].as_str().unwrap() {
                    "session.attach_all" => {
                        json!({"payload": {"sessions": [of("session:a"), of("session:b")]}})
                    }
                    "session.view" if msg["payload"]["session_id"] == "session:b" => {
                        let then = [
                            event("session:a", "block_closed", "block:moved"),
                            event("session:b", "block_created", "block:moved"),
                            event("session:a", "block_closed", "block:closed"),
                        ];
                        json!({"payload": of("session:b"), "then": then})
                    }
                    "session.view" => json!({"payload": of("session:a")}),
                    _ => json!({"payload": {}}),
                })
            });
        });
        let (news, told) = calloop::channel::channel();
        let _watch = Watch::start(socket.to_str().unwrap(), true, 1, news).unwrap();
        let seen = seen(&told, |seen| !seen.closed.is_empty()).unwrap();
        assert_eq!(seen.closed, HashSet::from(["block:closed".to_owned()]));
        assert_eq!(seen.homes["block:moved"], "session:b");
    }

    #[test]
    fn what_an_app_s_block_is_is_known_in_the_end_though_its_plugin_was_gone_and_slow_first() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("rex.sock");
        let server = UnixListener::bind(&socket).unwrap();
        std::thread::spawn(move || {
            let block = json!({"block_id": "block:w", "creator_name": "org.fjordxy.wayland"});
            let windows = json!([{"window_id": "window:1", "layers": [{"blocks": [block]}]}]);
            let a =
                json!({"session_id": "session:a", "label": "a", "revision": 1, "windows": windows});
            let mut asked = 0;
            let (stream, _) = server.accept().unwrap();
            sc_rex::fake::serve(stream, |msg| {
                let method = msg["method"].as_str().unwrap();
                asked += u32::from(method == ABOUT);
                Some(match (method, asked) {
                    ("session.attach_all", _) => json!({"payload": {"sessions": [a]}}),
                    ("session.view", _) => json!({"payload": a}),
                    (ABOUT, 1) => json!({"error": {"code": "block_unavailable", "message": "no"}}),
                    (ABOUT, _) => {
                        let late = TIMEOUT + Duration::from_millis(100);
                        std::thread::sleep(late * u32::from(asked == 2));
                        json!({"payload": {"app": "maps"}})
                    }
                    _ => json!({"payload": {}}),
                })
            });
        });
        let (news, told) = calloop::channel::channel();
        let watch = Watch::start(socket.to_str().unwrap(), true, 1, news).unwrap();
        let follow = sessions::Ask::Follow(vec!["session:a".into()]);
        watch.ask(Ask::Session(follow)).unwrap();
        let told = std::iter::from_fn(|| seen(&told, |_| true)).take(5);
        let mut places = told.filter_map(|mut seen| seen.places.remove("block:w"));
        assert_eq!(places.next().unwrap().app, "maps");
    }

    #[test]
    fn a_session_let_go_of_that_a_client_is_at_work_in_waits_until_it_is_read_again() {
        let mut owed = Owed::default();
        owed.sessions.insert("session:a".into(), None);
        assert!(owed.due(Instant::now()).is_none() && !owed.is_empty());
        owed.read_again("session:a");
        assert_eq!(owed.due(Instant::now()).as_deref(), Some("session:a"));
    }

    #[test]
    fn only_an_empty_session_let_go_of_a_beat_ago_and_not_opened_since_ends() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("rex.sock");
        let held: &[(&str, &[&str])] = &[
            ("session:empty", &[]),
            ("session:full", &["block:1"]),
            ("session:again", &[]),
            ("session:theirs", &[]),
        ];
        let asked = holding(&socket, held);
        let (news, _told) = calloop::channel::channel();
        let watch = Watch::start(socket.to_str().unwrap(), true, 1, news).unwrap();
        let start = Instant::now();
        for id in ["session:empty", "session:full", "session:again"] {
            let let_go = sessions::Ask::EndEmpty(id.into());
            watch.ask(Ask::Session(let_go)).unwrap();
        }
        let again = sessions::Ask::Follow(vec!["session:again".into()]);
        watch.ask(Ask::Session(again)).unwrap();
        let mut ended = Vec::new();
        while let Some(left) = (link::BEAT * 2).checked_sub(start.elapsed()) {
            match asked.recv_timeout(left) {
                Ok((method, id, _)) if method == "session.destroy" => {
                    assert!(start.elapsed() >= link::BEAT);
                    ended.push(id);
                }
                _ => {}
            }
        }
        assert_eq!(ended, ["session:empty"]);
    }

    #[test]
    fn a_server_that_was_away_is_told_how_blocks_are_stacked_then_which_closed_then_what_ends() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("rex.sock");
        let (news, _told) = calloop::channel::channel();
        let watch = Watch::start(socket.to_str().unwrap(), true, 1, news).unwrap();
        let (block, above) = ("block:2".into(), "block:1".into());
        let how = Arrange::Under { block, above };
        for ask in [
            sessions::Ask::EndEmpty("session:a".into()),
            sessions::Ask::Close("block:1".into()),
            sessions::Ask::Close("block:2".into()),
            sessions::Ask::Arrange {
                session: "session:a".into(),
                how,
            },
        ] {
            watch.ask(Ask::Session(ask)).unwrap();
        }
        drop(watch);
        std::thread::sleep(link::BEAT);
        let asked = holding(&socket, &[("session:a", &["block:1", "block:2"])]);
        let calls = std::iter::from_fn(|| asked.recv_timeout(link::BEAT * 2).ok());
        let methods = calls.map(|(method, ..)| method);
        let order = [
            "session.move_block",
            "block.close",
            "block.close",
            "session.destroy",
        ];
        let done: Vec<String> = methods
            .filter(|m| order.contains(&m.as_str()))
            .take(4)
            .collect();
        assert_eq!(done, order);
    }
}
