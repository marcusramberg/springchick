//! One thread per [`Route`]. It owns the control connection, opens and resumes
//! the blocks' streams, and sends what is typed.

use std::collections::{HashMap, HashSet};
use std::os::unix::net::UnixStream;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use calloop::channel::{Channel, Event as ChannelEvent, Sender, channel};
use calloop::generic::Generic;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction, RegistrationToken};
use sc_rex::proto::{self, Incoming};
use sc_rex::transfer::Takes;
use sc_rex::{Control, Data, Error, Hangup, Link};
use serde_json::{Value, json};

use crate::event::{Event, Why};
use crate::rex;
use crate::term;

/// The blocks that `creator` draws on a server. They have a connection of their
/// own: no terminal waits for what a plugin is slow to answer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Route {
    pub endpoint: String,
    pub creator: String,
}

impl Route {
    fn method(&self, name: &str) -> String {
        format!("{}.{name}", self.creator)
    }

    /// Whether anything is typed there: not in what stands for an app's
    /// window.
    pub fn takes_text(&self) -> bool {
        self.creator != proto::wayland::CREATOR
    }
}

#[derive(Clone, Copy)]
struct Pace {
    tick: Duration,
    /// A server silent this long, pings unanswered, is away.
    silence: Duration,
}

const PACE: Pace = Pace {
    tick: Duration::from_secs(2),
    silence: Duration::from_secs(6),
};
/// How often a block that moves on while it is followed is followed again.
const FOLLOWS: usize = 3;
/// JSON escaping can grow text sixfold, and every server takes 64 KiB.
pub const TEXT_CHUNK: usize = 8 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
    pub cell_width: u32,
    pub cell_height: u32,
}

impl Size {
    fn args(self) -> Value {
        json!({
            "columns": self.cols,
            "rows": self.rows,
            "cell_width_px": self.cell_width,
            "cell_height_px": self.cell_height,
        })
    }
}

pub enum Request {
    Add {
        block: String,
        session: String,
        size: Size,
        stream: crossbeam_channel::Sender<term::Piece>,
    },
    Move {
        block: String,
        session: String,
    },
    Remove {
        block: String,
    },
    Resize {
        block: String,
        size: Size,
    },
    /// `client.key`'s `key` object.
    Key {
        block: String,
        key: Value,
    },
    /// At most [`TEXT_CHUNK`] bytes: the server wraps each in paste markers.
    Paste {
        block: String,
        text: String,
    },
    Focus {
        block: String,
        focused: bool,
    },
    /// Mouse reports and large pastes, already encoded.
    Write {
        block: String,
        text: String,
    },
    /// The block's program ended.
    Exited {
        block: String,
        code: i64,
    },
    /// The payload for `client.reply`.
    Reply(Value),
    Stopped {
        block: String,
        reader: u64,
        /// `None` when the stream is over for good.
        parked: Option<Box<Data<Link>>>,
    },
    Quit,
}

pub struct Server {
    requests: Sender<Request>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    pub fn spawn(route: Route, theme: Value, events: Sender<Event>) -> std::io::Result<Server> {
        Server::paced(route, theme, events, PACE)
    }

    fn paced(
        route: Route,
        theme: Value,
        events: Sender<Event>,
        pace: Pace,
    ) -> std::io::Result<Server> {
        let (requests, rx) = channel();
        let own = requests.clone();
        let thread = std::thread::Builder::new()
            .name("rex".into())
            .spawn(move || {
                if let Err(e) = run(route.clone(), theme, events, pace, own, rx) {
                    eprintln!("termxy: {}: {e}", route.endpoint);
                }
            })?;
        Ok(Server {
            requests,
            thread: Some(thread),
        })
    }

    pub fn send(&self, request: Request) {
        let _ = self.requests.send(request);
    }

    pub fn requests(&self) -> Sender<Request> {
        self.requests.clone()
    }
}

impl Server {
    /// Waits until the server has been left.
    pub fn leave(mut self) {
        self.send(Request::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.send(Request::Quit);
    }
}

/// Why a block could not be shown.
enum Fail {
    /// It isn't in the session it was looked for in.
    Moved,
    /// No session has it.
    Gone,
    /// The plugin that draws it is not running.
    Later,
    Away,
}

impl From<Error> for Fail {
    fn from(e: Error) -> Self {
        match e {
            Error::Rpc(e) if e.code == "block_unavailable" => Fail::Later,
            Error::Rpc(_) => Fail::Moved,
            _ => Fail::Away,
        }
    }
}

impl From<std::io::Error> for Fail {
    fn from(_: std::io::Error) -> Self {
        Fail::Away
    }
}

enum Stream {
    Closed,
    Open {
        reader: u64,
        hangup: Hangup,
    },
    /// Its connection failed; it waits on the server for a resume.
    Parked(Box<Data<Link>>),
}

struct Block {
    session: String,
    size: Size,
    pieces: crossbeam_channel::Sender<term::Piece>,
    stream: Stream,
    /// Encoded, not yet sent. Writes run side by side on the server, so they
    /// only keep their order with one in flight.
    unwritten: String,
    writing: Option<String>,
    /// The question whether the server still has the terminal, and the code
    /// its program ended with.
    ended: Option<(String, i64)>,
    /// The server gives it this client's size.
    ours: bool,
    /// It was used here, and the server has not said yet that it is ours.
    wanted: bool,
    taking: Option<String>,
}

struct Live {
    control: Control<Link>,
    source: RegistrationToken,
}

struct State {
    route: Route,
    theme: Value,
    events: Sender<Event>,
    pace: Pace,
    own: Sender<Request>,
    handle: LoopHandle<'static, State>,
    signal: LoopSignal,
    blocks: HashMap<String, Block>,
    live: Option<Live>,
    /// Continues this client on a new connection, for a minute after a drop.
    token: Option<String>,
    attached: HashSet<String>,
    readers: u64,
    tried: Option<Instant>,
}

fn run(
    route: Route,
    theme: Value,
    events: Sender<Event>,
    pace: Pace,
    own: Sender<Request>,
    rx: Channel<Request>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut event_loop: EventLoop<State> = EventLoop::try_new()?;
    let handle = event_loop.handle();
    let mut state = State {
        route,
        theme,
        events,
        pace,
        own,
        handle: handle.clone(),
        signal: event_loop.get_signal(),
        blocks: HashMap::new(),
        live: None,
        token: None,
        attached: HashSet::new(),
        readers: 0,
        tried: None,
    };
    handle
        .insert_source(rx, |event, _, state: &mut State| {
            if let ChannelEvent::Msg(request) = event {
                state.on_request(request);
            }
        })
        .map_err(|e| e.error)?;
    handle
        .insert_source(
            Timer::from_duration(pace.tick),
            |_, _, state: &mut State| {
                state.tick();
                TimeoutAction::ToDuration(state.pace.tick)
            },
        )
        .map_err(|e| e.error)?;
    event_loop.run(None, &mut state, |_| {})?;
    for block in state.blocks.values() {
        if let Stream::Open { hangup, .. } = &block.stream {
            hangup.hang_up();
        }
    }
    // Dropped instead, the server would keep this client, and its claim on
    // the blocks' sizes, for a minute.
    if let Some(live) = state.live.take() {
        live.control.close();
    }
    Ok(())
}

impl State {
    fn on_request(&mut self, request: Request) {
        match request {
            Request::Add {
                block,
                session,
                size,
                stream,
            } => {
                self.blocks.insert(
                    block.clone(),
                    Block {
                        session,
                        size,
                        pieces: stream,
                        stream: Stream::Closed,
                        unwritten: String::new(),
                        writing: None,
                        ended: None,
                        ours: false,
                        wanted: false,
                        taking: None,
                    },
                );
                if self.live.is_some() {
                    self.open(&block);
                } else if self.tried.is_none_or(|at| at.elapsed() > self.pace.tick) {
                    self.up();
                }
            }
            Request::Move { block, session } => {
                if let Some(b) = self.blocks.get_mut(&block)
                    && b.session != session
                {
                    b.session = session;
                    self.close_stream(&block);
                    if self.live.is_some() {
                        self.open(&block);
                    }
                }
            }
            Request::Remove { block } => {
                self.close_stream(&block);
                if let Some(b) = self.blocks.remove(&block) {
                    self.send(
                        "session.disown_block",
                        json!({"session_id": b.session, "block_ids": [block]}),
                    );
                }
            }
            Request::Resize { block, size } => {
                if let Some(b) = self.blocks.get_mut(&block) {
                    b.size = size;
                    let payload = proto::block(&b.session, &block, size.args());
                    self.send(&self.route.method("resize"), payload);
                }
            }
            Request::Key { block, key } => {
                self.used(&block);
                if let Some(b) = self.blocks.get(&block) {
                    let payload = json!({"session_id": b.session, "block_id": block, "key": key});
                    self.send("client.key", payload);
                }
            }
            Request::Paste { block, text } => {
                self.used(&block);
                self.event(&block, "paste", json!({"text": text}));
            }
            Request::Focus { block, focused } => {
                if focused {
                    self.take(&block);
                } else if let Some(b) = self.blocks.get_mut(&block) {
                    b.wanted = false;
                }
                let action = if focused { "in" } else { "out" };
                self.event(&block, "focus", json!({"action": action}));
            }
            Request::Write { block, text } => {
                if self.live.is_some()
                    && let Some(b) = self.blocks.get_mut(&block)
                {
                    b.unwritten.push_str(&text);
                    self.write_more(&block);
                }
            }
            Request::Exited { block, code } => {
                if let Some(b) = self.blocks.get(&block) {
                    let id = self.send("session.own_block", own(&b.session, &block, "request"));
                    if let Some(b) = self.blocks.get_mut(&block) {
                        b.ended = id.map(|id| (id, code));
                    }
                }
            }
            Request::Reply(reply) => {
                self.send("client.reply", reply);
            }
            Request::Stopped {
                block,
                reader,
                parked,
            } => self.on_stopped(&block, reader, parked),
            Request::Quit => self.signal.stop(),
        }
    }

    fn used(&mut self, block: &str) {
        let held = |b: &Block| b.ours || b.taking.is_some();
        if !self.blocks.get(block).is_none_or(held) {
            self.take(block);
        }
    }

    fn take(&mut self, block: &str) {
        let Some(b) = self.blocks.get_mut(block) else {
            return;
        };
        b.wanted = true;
        let ask = own(&b.session, block, "take");
        let resize = proto::block(&b.session, block, b.size.args());
        let id = self.send("session.own_block", ask);
        if let Some(b) = self.blocks.get_mut(block) {
            b.taking = id;
        }
        self.send(&self.route.method("resize"), resize);
    }

    /// Sends without waiting. Nothing is kept for a server that is away.
    fn send(&mut self, method: &str, payload: Value) -> Option<String> {
        let live = self.live.as_mut()?;
        match live.control.send(method, payload) {
            Ok(id) => Some(id),
            // Our own message was too large; the connection is fine.
            Err(Error::Protocol(e)) => {
                eprintln!("termxy: {e}");
                None
            }
            Err(_) => {
                self.down();
                None
            }
        }
    }

    fn event(&mut self, block: &str, kind: &str, payload: Value) {
        if let Some(b) = self.blocks.get(block) {
            let session = b.session.clone();
            self.send(
                "block.event",
                json!({
                    "session_id": session,
                    "block_id": block,
                    "event": {"type": kind, "payload": payload},
                }),
            );
        }
    }

    fn write_more(&mut self, block: &str) {
        let Some(b) = self.blocks.get_mut(block) else {
            return;
        };
        if b.writing.is_some() || b.unwritten.is_empty() {
            return;
        }
        let n = b.unwritten.floor_char_boundary(TEXT_CHUNK);
        let text: String = b.unwritten.drain(..n).collect();
        let payload = proto::block(&b.session, block, json!({"data": text}));
        let id = self.send(&self.route.method("write"), payload);
        if let Some(b) = self.blocks.get_mut(block) {
            b.writing = id;
        }
    }

    fn on_control(&mut self) {
        loop {
            let Some(live) = &mut self.live else { return };
            match live.control.poll() {
                Ok(Some(msg)) => self.on_message(msg),
                Ok(None) => return,
                Err(_) => return self.down(),
            }
        }
    }

    fn on_message(&mut self, msg: Incoming) {
        let Some(live) = &self.live else { return };
        let me = &live.control.welcome["client"]["id"];
        let (id, refused) = match msg {
            Incoming::Response { id, result, .. } => {
                let mut blocks = self.blocks.values_mut();
                if let Some(b) = blocks.find(|b| b.taking.as_ref() == Some(&id)) {
                    b.taking = None;
                    if let Ok(owned) = result {
                        (b.ours, b.wanted) = (owns(&owned["blocks"][0], me), false);
                    }
                    return;
                }
                (id, result.is_err())
            }
            Incoming::Event { mut payload, .. } => {
                let told = &payload["payload"]["event"];
                let changed = &told["payload"];
                // A block that is moved is made anew for whoever moved it, and
                // is ours to take again where it went.
                if told["type"] == "block_owner_changed"
                    && changed["reason"] != "create"
                    && let Some(b) = changed["block_id"]
                        .as_str()
                        .and_then(|id| self.blocks.get_mut(id))
                {
                    b.ours = owns(changed, me);
                }
                if payload["type"] == "event_dropped" {
                    self.blocks.values_mut().for_each(|b| b.ours = false);
                }
                if payload["type"] == "client_perform_requested" {
                    let _ = self.events.send(Event::Asked {
                        route: self.route.clone(),
                        request: payload["payload"].take(),
                    });
                }
                return;
            }
            _ => return,
        };
        let awaits = |b: &Block| {
            let ended = b.ended.as_ref().map(|(asked, _)| asked);
            [b.writing.as_ref(), ended].contains(&Some(&id))
        };
        let Some((block, b)) = self.blocks.iter_mut().find(|(_, b)| awaits(b)) else {
            return;
        };
        let block = block.clone();
        if b.writing.take_if(|asked| *asked == id).is_some() {
            return self.write_more(&block);
        }
        if let (Some((_, code)), true) = (b.ended.take(), refused) {
            self.close_stream(&block);
            self.blocks.remove(&block);
            let why = Why::Exited(code);
            let _ = self.events.send(Event::Closed { block, why });
        }
    }

    fn on_stopped(&mut self, block: &str, reader: u64, parked: Option<Box<Data<Link>>>) {
        let Some(b) = self.blocks.get_mut(block) else {
            return;
        };
        // From a reader since replaced.
        if !matches!(b.stream, Stream::Open { reader: r, .. } if r == reader) {
            return;
        }
        b.stream = match parked {
            Some(data) => Stream::Parked(data),
            None => Stream::Closed,
        };
        if self.live.is_some() && b.ended.is_none() {
            self.open(block);
        }
    }

    fn close_stream(&mut self, block: &str) {
        if let Some(b) = self.blocks.get_mut(block) {
            if let Stream::Open { hangup, .. } = &b.stream {
                hangup.hang_up();
            }
            b.stream = Stream::Closed;
        }
    }

    /// Lets the connection go and keeps the streams, which resume if they can.
    /// Nothing typed and unsent survives.
    fn down(&mut self) {
        let Some(live) = self.live.take() else {
            return;
        };
        self.handle.remove(live.source);
        for (id, b) in &mut self.blocks {
            b.unwritten.clear();
            (b.writing, b.ended, b.taking) = (None, None, None);
            b.ours = false;
            // The data connection goes the way of the control one. Its reader
            // hands the stream back as `Stopped`.
            if let Stream::Open { hangup, .. } = &b.stream {
                hangup.hang_up();
            }
            let _ = self.events.send(Event::Link {
                block: id.clone(),
                up: false,
            });
        }
    }

    fn tick(&mut self) {
        let Some(live) = &mut self.live else {
            if !self.blocks.is_empty() {
                self.up();
            }
            return;
        };
        if live.control.heard().elapsed() > self.pace.silence || live.control.ping().is_err() {
            return self.down();
        }
        let waiting: Vec<String> = self
            .blocks
            .iter()
            .filter(|(_, b)| !matches!(b.stream, Stream::Open { .. }))
            .map(|(id, _)| id.clone())
            .collect();
        for block in waiting {
            self.open(&block);
        }
    }

    fn up(&mut self) {
        self.tried = Some(Instant::now());
        let Ok(control) = rex::control(&self.route.endpoint, self.token.as_deref()) else {
            return;
        };
        let client = &control.welcome["client"];
        if client["resumed"] != true {
            self.attached.clear();
        }
        self.token = client["reconnect_token"].as_str().map(str::to_owned);
        let source = control
            .get_ref()
            .fd()
            .map_err(calloop::Error::from)
            .and_then(|fd| {
                self.handle
                    .insert_source(
                        Generic::new(fd, Interest::READ, Mode::Level),
                        |_, _, state: &mut State| {
                            state.on_control();
                            Ok(PostAction::Continue)
                        },
                    )
                    .map_err(|e| e.error)
            });
        let Ok(source) = source else { return };
        self.live = Some(Live { control, source });
        if self.blocking(false).is_err() {
            return self.down();
        }
        let blocks: Vec<String> = self.blocks.keys().cloned().collect();
        for block in blocks {
            self.open(&block);
        }
    }

    fn blocking(&mut self, on: bool) -> std::io::Result<()> {
        if let Some(live) = &self.live {
            let link = live.control.get_ref();
            link.set_nonblocking(!on)?;
            link.set_timeout(on.then_some(rex::HANDSHAKE))?;
        }
        Ok(())
    }

    /// Opens or resumes a block's stream, following the block to the session
    /// that holds it now.
    // shortcut: this waits for the server, so typing in other windows stalls
    // for the round trips. Needs a way to open `Data` from a ticket in sc-rex.
    fn open(&mut self, block: &str) {
        if matches!(
            self.blocks.get(block).map(|b| &b.stream),
            None | Some(Stream::Open { .. })
        ) {
            return;
        }
        let mut result = self.blocking(true).map_err(Fail::from);
        if result.is_ok() {
            result = self.try_open(block);
            for _ in 0..FOLLOWS {
                if !matches!(result, Err(Fail::Moved)) {
                    break;
                }
                result = match self.ask_holder(block) {
                    Ok(Some(session)) => {
                        if let Some(b) = self.blocks.get_mut(block) {
                            b.session = session;
                        }
                        self.try_open(block)
                    }
                    Ok(None) => Err(Fail::Gone),
                    Err(_) => Err(Fail::Away),
                };
            }
        }
        let restored = self.blocking(false);
        match result {
            Ok(()) => {
                let _ = self.events.send(Event::Link {
                    block: block.to_owned(),
                    up: true,
                });
            }
            // Looked for again at the next tick.
            Err(Fail::Moved | Fail::Later) => {}
            Err(Fail::Gone) => {
                self.blocks.remove(block);
                let _ = self.events.send(Event::Closed {
                    block: block.to_owned(),
                    why: Why::Gone,
                });
            }
            Err(Fail::Away) => return self.down(),
        }
        if restored.is_err() {
            return self.down();
        }
        // What came in while this waited may be buffered, and the socket quiet.
        self.on_control();
    }

    fn ask_holder(&self, block: &str) -> Result<Option<String>, Error> {
        let mut control = rex::control(&self.route.endpoint, None)?;
        let found = rex::find(&mut control, block);
        control.close();
        found
    }

    fn try_open(&mut self, block: &str) -> Result<(), Fail> {
        self.settle()?;
        let (Some(live), Some(b)) = (&mut self.live, self.blocks.get_mut(block)) else {
            return Err(Fail::Away);
        };
        let control = &mut live.control;
        if !self.attached.contains(&b.session) {
            control.call("session.attach", json!({"session_id": b.session}))?;
            self.attached.insert(b.session.clone());
        }
        let mode = if b.wanted || b.ours {
            "take"
        } else {
            "request"
        };
        let (owned, _) = control.call("session.own_block", own(&b.session, block, mode))?;
        let me = &control.welcome["client"]["id"];
        (b.ours, b.wanted) = (owns(&owned["blocks"][0], me), false);
        let ask = |args| proto::block(&b.session, block, args);
        control.call(&self.route.method("resize"), ask(b.size.args()))?;
        control.call(&self.route.method("set_theme"), ask(self.theme.clone()))?;

        let mut resumed = None;
        if let Stream::Parked(mut data) = std::mem::replace(&mut b.stream, Stream::Closed) {
            let (link, hangup, wait) = data_link(&self.route.endpoint)?;
            match data.resume(link) {
                Ok(()) => {
                    wait.set_read_timeout(None)?;
                    resumed = Some((data, hangup));
                }
                Err(Error::Rejected(_)) => {}
                Err(e) => {
                    b.stream = Stream::Parked(data);
                    return Err(e.into());
                }
            }
        }
        let (data, hangup) = match resumed {
            Some(resumed) => resumed,
            None => {
                let asked = json!({"session_id": b.session, "block_id": block});
                if let Ok((about, _)) = control.call("session.describe_block", asked) {
                    let _ = self.events.send(Event::Takes {
                        block: block.to_owned(),
                        takes: Takes::of(&about["block"]),
                    });
                }
                let (link, hangup, wait) = data_link(&self.route.endpoint)?;
                let data = control.terminal(link, &b.session, block)?;
                wait.set_read_timeout(None)?;
                let _ = b.pieces.send(term::Piece::Start(data.nonce()));
                (Box::new(data), hangup)
            }
        };
        self.readers += 1;
        let reader = self.readers;
        read(
            data,
            block.to_owned(),
            reader,
            b.pieces.clone(),
            self.own.clone(),
        )?;
        b.stream = Stream::Open { reader, hangup };
        Ok(())
    }

    /// Waits for the answers still due, which a blocking call would discard.
    fn settle(&mut self) -> Result<(), Error> {
        let started = Instant::now();
        let due = |b: &Block| b.writing.is_some() || b.ended.is_some() || b.taking.is_some();
        while self.blocks.values().any(due) {
            let Some(live) = &mut self.live else {
                return Ok(());
            };
            if started.elapsed() > rex::HANDSHAKE {
                return Err(Error::Io(std::io::ErrorKind::TimedOut.into()));
            }
            if let Some(msg) = live.control.poll()? {
                self.on_message(msg);
            }
        }
        Ok(())
    }
}

fn own(session: &str, block: &str, mode: &str) -> Value {
    json!({"session_id": session, "block_ids": [block], "mode": mode})
}

fn owns(told: &Value, me: &Value) -> bool {
    me.is_string() && told["owner"] == *me
}

/// A connection that times out until told not to through the last of these:
/// the stream is gone into `Data` by then.
fn data_link(endpoint: &str) -> std::io::Result<(Link, Hangup, UnixStream)> {
    let link = sc_rex::connect(endpoint)?;
    link.set_timeout(Some(rex::HANDSHAKE))?;
    let (hangup, socket) = (link.hangup()?, link.fd()?);
    Ok((link, hangup, UnixStream::from(socket)))
}

/// A stream only receives, so a thread can sit in `recv`. The channel is
/// bounded: a terminal that falls behind holds the server back.
fn read(
    mut data: Box<Data<Link>>,
    block: String,
    reader: u64,
    pieces: crossbeam_channel::Sender<term::Piece>,
    own: Sender<Request>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("rex-data".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let parked = loop {
                match data.recv() {
                    Ok(Some(chunk)) => {
                        if pieces.send(term::Piece::Chunk(chunk)).is_err() {
                            return;
                        }
                    }
                    Ok(None) => break None,
                    Err(_) => break Some(data),
                }
            };
            let stopped = Request::Stopped {
                block,
                reader,
                parked,
            };
            // Through the terminal, so that what it was still to show, an
            // exit above all, comes first.
            let _ = pieces.send(term::Piece::Then(Box::new(move || {
                let _ = own.send(stopped);
            })));
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;

    use sc_rex::proto::terminal::{CREATOR, RESIZE, WRITE};
    use tungstenite::handshake::server::{Request as Asked, Response};
    use tungstenite::{Message, WebSocket};

    use super::*;

    const WAIT: Duration = Duration::from_secs(5);
    const TICKET: &str = "AAECAwQFBgcICQoLDA0ODw";
    const SET_THEME: &str = "com.superlogical.terminal.set_theme";
    const SIZE: Size = Size {
        cols: 80,
        rows: 24,
        cell_width: 9,
        cell_height: 18,
    };
    const ME: &str = "client:me";
    const OTHER: &str = "client:other";
    const QUICK: Pace = Pace {
        tick: Duration::from_millis(50),
        silence: PACE.silence,
    };

    type Socket = WebSocket<UnixStream>;

    struct Rex {
        dir: tempfile::TempDir,
        listener: UnixListener,
    }

    impl Rex {
        fn new() -> Rex {
            let dir = tempfile::tempdir().unwrap();
            let listener = listen(&dir);
            Rex { dir, listener }
        }

        fn endpoint(&self) -> String {
            endpoint(&self.dir)
        }

        fn stream(&self) -> UnixStream {
            let started = Instant::now();
            let stream = loop {
                match self.listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(_) if started.elapsed() < WAIT => {
                        std::thread::sleep(Duration::from_millis(2))
                    }
                    Err(e) => panic!("nothing connected: {e}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(WAIT)).unwrap();
            stream
        }

        fn accept(&self, path: &str) -> Socket {
            let stream = self.stream();
            let mut asked = String::new();
            let ws = tungstenite::accept_hdr(stream, |request: &Asked, mut response: Response| {
                asked = request.uri().path().to_owned();
                let protocol = request.headers()["Sec-WebSocket-Protocol"].clone();
                response
                    .headers_mut()
                    .insert("Sec-WebSocket-Protocol", protocol);
                Ok(response)
            })
            .unwrap();
            assert_eq!(asked, path);
            ws
        }

        fn control(&self, client: Value) -> Peer {
            let mut ws = self.accept("/api/control");
            let Message::Text(hello) = ws.read().unwrap() else {
                panic!("no hello");
            };
            let hello: Value = serde_json::from_str(hello.as_str()).unwrap();
            assert_eq!(hello["type"], "hello");
            assert_eq!(hello["client"]["name"], "termxy");
            let welcome = json!({
                "type": "welcome",
                "protocol": proto::CONTROL,
                "limits": {"max_message_bytes": 65536},
                "client": client,
            });
            ws.send(Message::text(welcome.to_string())).unwrap();
            Peer { ws, hello, seq: 0 }
        }

        fn data(&self) -> (Vec<u8>, Socket) {
            let mut ws = self.accept("/api/data");
            let Message::Binary(first) = ws.read().unwrap() else {
                panic!("no data handshake");
            };
            (first.to_vec(), ws)
        }

        fn opens(&self, peer: &mut Peer, session: &str, block: &str, attach: bool) -> Socket {
            if attach {
                assert_eq!(peer.take("session.attach"), json!({"session_id": session}));
            }
            self.claims(peer, session, block);
            self.streams(peer, session, block)
        }

        fn streams(&self, peer: &mut Peer, session: &str, block: &str) -> Socket {
            peer.take("session.describe_block");
            let (id, asked) = peer.expect("data.connect");
            assert_eq!(
                asked,
                json!({
                    "session_id": session,
                    "block_id": block,
                    "data_ref_id": "terminal",
                    "subprotocol": proto::TERMINAL,
                })
            );
            peer.answer(&id, json!({"ticket": TICKET}));
            let (hello, mut data) = self.data();
            assert_eq!(hello[0], 0x01);
            assert_eq!(hello[1..], (0..16).collect::<Vec<u8>>()[..]);
            data.send(Message::binary(welcome([1; 16], 7))).unwrap();
            data
        }

        fn claims(&self, peer: &mut Peer, session: &str, block: &str) {
            self.asks(peer, session, block, "request", ME);
        }

        /// The block is asked for as `mode` says, and is `owner`'s after.
        fn asks(&self, peer: &mut Peer, session: &str, block: &str, mode: &str, owner: &str) {
            peer.owned(session, block, mode, owner);
            assert_eq!(
                peer.take(RESIZE),
                json!({
                    "session_id": session,
                    "block_id": block,
                    "args": {
                        "columns": 80,
                        "rows": 24,
                        "cell_width_px": 9,
                        "cell_height_px": 18,
                    },
                })
            );
            assert_eq!(
                peer.take(SET_THEME),
                json!({"session_id": session, "block_id": block, "args": {"dark": true}})
            );
        }
    }

    fn endpoint(dir: &tempfile::TempDir) -> String {
        dir.path().join("rex.sock").to_str().unwrap().to_owned()
    }

    fn listen(dir: &tempfile::TempDir) -> UnixListener {
        let listener = UnixListener::bind(endpoint(dir)).unwrap();
        listener.set_nonblocking(true).unwrap();
        listener
    }

    fn welcome(token: [u8; 16], nonce: u64) -> Vec<u8> {
        let mut welcome = vec![0x81];
        welcome.extend(token);
        welcome.extend([0; 3]);
        welcome.extend(60_000u32.to_le_bytes());
        welcome.extend(nonce.to_le_bytes());
        welcome
    }

    fn first() -> Value {
        json!({"id": ME, "reconnect_token": "token:1", "resumed": false})
    }

    struct Peer {
        ws: Socket,
        hello: Value,
        seq: u64,
    }

    impl Peer {
        fn next(&mut self) -> (String, String, Value) {
            let started = Instant::now();
            loop {
                assert!(started.elapsed() < WAIT, "asked for nothing");
                if let Message::Text(text) = self.ws.read().unwrap() {
                    let mut msg: Value = serde_json::from_str(text.as_str()).unwrap();
                    assert_eq!(msg["type"], "request");
                    let id = msg["id"].as_str().unwrap().to_owned();
                    let method = msg["method"].as_str().unwrap().to_owned();
                    return (id, method, msg["payload"].take());
                }
            }
        }

        fn expect(&mut self, method: &str) -> (String, Value) {
            let (id, asked, payload) = self.next();
            assert_eq!(asked, method, "{payload}");
            (id, payload)
        }

        fn take(&mut self, method: &str) -> Value {
            let (id, payload) = self.expect(method);
            self.answer(&id, json!({}));
            payload
        }

        fn owned(&mut self, session: &str, block: &str, mode: &str, owner: &str) {
            let (id, asked) = self.expect("session.own_block");
            let ask = json!({"session_id": session, "block_ids": [block], "mode": mode});
            assert_eq!(asked, ask);
            let blocks = json!([{"block_id": block, "owner": owner}]);
            self.answer(&id, json!({ "blocks": blocks }));
        }

        fn passes(&mut self, block: &str, owner: &str, reason: &str) {
            let changed = json!({"block_id": block, "owner": owner, "reason": reason});
            self.event(json!({"type": "session_event", "payload": {
                "session_id": "session:1",
                "event": {"type": "block_owner_changed", "payload": changed},
            }}));
        }

        fn say(&mut self, mut msg: Value) {
            self.seq += 1;
            msg["seq"] = self.seq.into();
            self.ws.send(Message::text(msg.to_string())).unwrap();
        }

        fn answer(&mut self, id: &str, payload: Value) {
            self.say(json!({"type": "response", "id": id, "payload": payload}));
        }

        fn refuse(&mut self, id: &str) {
            self.fail(id, "not_found");
        }

        fn fail(&mut self, id: &str, code: &str) {
            let error = json!({"code": code, "message": "no", "status": 404});
            self.say(json!({"type": "response", "id": id, "error": error}));
        }

        fn event(&mut self, payload: Value) {
            self.say(json!({"type": "event", "payload": payload}));
        }

        fn closed(mut self) -> bool {
            loop {
                match self.ws.read() {
                    Ok(Message::Close(_)) => return true,
                    Ok(_) => {}
                    Err(_) => return false,
                }
            }
        }
    }

    struct Client {
        server: Server,
        events: Channel<Event>,
    }

    impl Client {
        fn new(endpoint: String, pace: Pace) -> Client {
            Client::of(CREATOR, endpoint, pace)
        }

        fn of(creator: &str, endpoint: String, pace: Pace) -> Client {
            let creator = creator.to_owned();
            let route = Route { endpoint, creator };
            let (tx, events) = channel();
            let server = Server::paced(route, json!({"dark": true}), tx, pace).unwrap();
            Client { server, events }
        }

        fn add(&self, block: &str, session: &str) -> crossbeam_channel::Receiver<term::Piece> {
            let (stream, pieces) = crossbeam_channel::unbounded();
            self.server.send(Request::Add {
                block: block.to_owned(),
                session: session.to_owned(),
                size: SIZE,
                stream,
            });
            pieces
        }

        fn mark(&self, peer: &mut Peer, mark: &str) {
            self.server.send(Request::Reply(json!(mark)));
            assert_eq!(peer.take("client.reply"), json!(mark));
        }

        /// Another client takes the block, and this one has read that it did.
        fn loses(&self, peer: &mut Peer, block: &str) {
            peer.passes(block, OTHER, "take");
            peer.event(json!({"type": "client_perform_requested", "payload": "read"}));
            assert_eq!(self.told(), r#"asked "read""#);
        }

        fn told(&self) -> String {
            let started = Instant::now();
            loop {
                match self.events.try_recv() {
                    Ok(Event::Link { block, up }) => {
                        return format!("{block} {}", if up { "up" } else { "down" });
                    }
                    Ok(Event::Closed { block, why }) => return format!("{block} closed {why:?}"),
                    Ok(Event::Asked { request, .. }) => return format!("asked {request}"),
                    Ok(Event::Takes { .. }) => {}
                    Ok(_) => return "something else".to_owned(),
                    Err(_) if started.elapsed() < WAIT => {
                        std::thread::sleep(Duration::from_millis(2))
                    }
                    Err(_) => panic!("no event"),
                }
            }
        }
    }

    fn start() -> (Rex, Client) {
        let rex = Rex::new();
        let client = Client::new(rex.endpoint(), PACE);
        (rex, client)
    }

    fn shown(pieces: &crossbeam_channel::Receiver<term::Piece>) -> String {
        match pieces.recv_timeout(WAIT).unwrap() {
            term::Piece::Start(nonce) => format!("start {nonce}"),
            term::Piece::Chunk(chunk) => String::from_utf8(chunk).unwrap(),
            term::Piece::Then(then) => {
                then();
                "then".to_owned()
            }
        }
    }

    fn write(client: &Client, block: &str, text: &str) {
        client.server.send(Request::Write {
            block: block.to_owned(),
            text: text.to_owned(),
        });
    }

    fn written(peer: &mut Peer) -> (String, String) {
        let (id, payload) = peer.expect(WRITE);
        (id, payload["args"]["data"].as_str().unwrap().to_owned())
    }

    #[test]
    fn a_block_added_is_attached_claimed_sized_themed_and_streamed() {
        let (rex, client) = start();
        let pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        assert!(peer.hello.get("reconnect_token").is_none());
        let mut data = rex.opens(&mut peer, "session:1", "block:1", true);
        assert_eq!(shown(&pieces), "start 7");
        assert_eq!(client.told(), "block:1 up");
        data.send(Message::binary(b"hello".to_vec())).unwrap();
        assert_eq!(shown(&pieces), "hello");
    }

    #[test]
    fn text_is_typed_in_all_that_is_drawn_but_a_placeholder() {
        let takes = |creator: &str| {
            let (endpoint, creator) = (String::new(), creator.to_owned());
            Route { endpoint, creator }.takes_text()
        };
        assert!(takes("com.superlogical.terminal") && takes("com.superlogical.fs"));
        assert!(!takes("org.fjordxy.wayland"));
    }

    #[test]
    fn a_block_is_asked_by_the_methods_of_its_own_creator() {
        let rex = Rex::new();
        let client = Client::of("org.example", rex.endpoint(), PACE);
        let _pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        peer.take("session.attach");
        peer.take("session.own_block");
        assert_eq!(peer.take("org.example.resize")["args"]["columns"], 80);
        peer.take("org.example.set_theme");
        peer.take("session.describe_block");
        let (id, _) = peer.expect("data.connect");
        peer.answer(&id, json!({"ticket": TICKET}));
        rex.data()
            .1
            .send(Message::binary(welcome([1; 16], 7)))
            .unwrap();
        write(&client, "block:1", "a");
        assert_eq!(peer.take("org.example.write")["args"]["data"], "a");
    }

    #[test]
    fn a_block_whose_plugin_is_not_running_is_asked_again_on_each_tick_and_looked_for_nowhere() {
        let rex = Rex::new();
        let client = Client::of("org.example", rex.endpoint(), QUICK);
        let _pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        peer.take("session.attach");
        for _ in 0..3 {
            peer.take("session.own_block");
            let (id, _) = peer.expect("org.example.resize");
            peer.fail(&id, "block_unavailable");
        }
        assert!(rex.listener.accept().is_err());
        assert!(client.events.try_recv().is_err(), "it is not closed");
    }

    #[test]
    fn a_server_that_does_not_answer_is_tried_again() {
        let rex = Rex::new();
        let client = Client::new(rex.endpoint(), QUICK);
        let pieces = client.add("block:1", "session:1");
        drop(rex.stream());
        let mut peer = rex.control(first());
        let _data = rex.opens(&mut peer, "session:1", "block:1", true);
        assert_eq!(shown(&pieces), "start 7");
        assert_eq!(client.told(), "block:1 up");
    }

    #[test]
    fn what_is_done_in_a_block_goes_to_its_session() {
        let (rex, client) = start();
        let _pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        let _data = rex.opens(&mut peer, "session:1", "block:1", true);
        let block = || "block:1".to_owned();

        client.server.send(Request::Key {
            block: block(),
            key: json!({"key": "a"}),
        });
        assert_eq!(
            peer.take("client.key"),
            json!({"session_id": "session:1", "block_id": "block:1", "key": {"key": "a"}})
        );

        client.server.send(Request::Paste {
            block: block(),
            text: "ls".to_owned(),
        });
        let event = |kind: &str, payload: Value| {
            json!({
                "session_id": "session:1",
                "block_id": "block:1",
                "event": {"type": kind, "payload": payload},
            })
        };
        assert_eq!(
            peer.take("block.event"),
            event("paste", json!({"text": "ls"}))
        );

        for (focused, action) in [(true, "in"), (false, "out")] {
            client.server.send(Request::Focus {
                block: block(),
                focused,
            });
            if focused {
                peer.owned("session:1", "block:1", "take", ME);
                assert_eq!(peer.take(RESIZE)["args"]["columns"], 80);
            }
            assert_eq!(
                peer.take("block.event"),
                event("focus", json!({"action": action}))
            );
        }

        let size = Size { cols: 100, ..SIZE };
        client.server.send(Request::Resize {
            block: block(),
            size,
        });
        assert_eq!(peer.take(RESIZE)["args"]["columns"], 100);
    }

    fn typed(client: &Client) {
        client.server.send(Request::Key {
            block: "block:1".to_owned(),
            key: json!({}),
        });
    }

    fn pasted(client: &Client) {
        client.server.send(Request::Paste {
            block: "block:1".to_owned(),
            text: "ls".to_owned(),
        });
    }

    fn focus(client: &Client, focused: bool) {
        client.server.send(Request::Focus {
            block: "block:1".to_owned(),
            focused,
        });
    }

    #[test]
    fn a_block_another_client_took_is_taken_back_when_it_is_typed_or_pasted_in() {
        let (rex, client) = start();
        let _pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        let _data = rex.opens(&mut peer, "session:1", "block:1", true);
        assert_eq!(client.told(), "block:1 up");

        let uses: [(fn(&Client), _); 2] = [(typed, "client.key"), (pasted, "block.event")];
        for (used, sent) in uses {
            used(&client);
            peer.take(sent);
            client.loses(&mut peer, "block:1");
            client.mark(&mut peer, "it is not taken back unused");
            used(&client);
            peer.owned("session:1", "block:1", "take", ME);
            assert_eq!(peer.take(RESIZE)["args"]["columns"], 80);
            peer.take(sent);
        }
    }

    #[test]
    fn a_mouse_report_takes_no_block_from_another_client() {
        let (rex, client) = start();
        let _pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        let _data = rex.opens(&mut peer, "session:1", "block:1", true);
        assert_eq!(client.told(), "block:1 up");
        client.loses(&mut peer, "block:1");
        write(&client, "block:1", "\x1b[<35;1;1M");
        written(&mut peer);
    }

    #[test]
    fn a_block_is_taken_once_for_all_that_is_typed_before_the_answer() {
        let (rex, client) = start();
        let _pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        peer.take("session.attach");
        rex.asks(&mut peer, "session:1", "block:1", "request", OTHER);
        let _data = rex.streams(&mut peer, "session:1", "block:1");
        typed(&client);
        typed(&client);
        let (id, _) = peer.expect("session.own_block");
        peer.take(RESIZE);
        peer.take("client.key");
        peer.take("client.key");
        peer.answer(
            &id,
            json!({"blocks": [{"block_id": "block:1", "owner": ME}]}),
        );
        client.mark(&mut peer, "it is ours");
        typed(&client);
        peer.take("client.key");
    }

    #[test]
    fn writes_go_out_a_chunk_at_a_time_each_after_the_last_is_answered() {
        let (rex, client) = start();
        let _pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        let _data = rex.opens(&mut peer, "session:1", "block:1", true);

        let long = "a".repeat(TEXT_CHUNK - 1) + "éb";
        write(&client, "block:1", &long);
        let (id, text) = written(&mut peer);
        assert_eq!(text, "a".repeat(TEXT_CHUNK - 1));
        write(&client, "block:1", "c");
        client.mark(&mut peer, "nothing before the answer");
        peer.answer(&id, json!({}));
        let (id, text) = written(&mut peer);
        assert_eq!(text, "ébc");
        peer.answer(&id, json!({}));
        client.mark(&mut peer, "nothing left");
    }

    #[test]
    fn an_answer_that_comes_while_a_block_opens_is_not_lost() {
        let (rex, client) = start();
        let _one = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        let _data = rex.opens(&mut peer, "session:1", "block:1", true);

        write(&client, "block:1", "a");
        let (id, _) = written(&mut peer);
        let _two = client.add("block:2", "session:1");
        peer.answer(&id, json!({}));
        let _data = rex.opens(&mut peer, "session:1", "block:2", false);
        write(&client, "block:1", "b");
        assert_eq!(written(&mut peer).1, "b");
    }

    #[test]
    fn a_removed_block_is_disowned_and_its_stream_hung_up() {
        let (rex, client) = start();
        let pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        let mut data = rex.opens(&mut peer, "session:1", "block:1", true);
        assert_eq!(shown(&pieces), "start 7");

        client.server.send(Request::Remove {
            block: "block:1".to_owned(),
        });
        assert_eq!(
            peer.take("session.disown_block"),
            json!({"session_id": "session:1", "block_ids": ["block:1"]})
        );
        assert!(data.read().is_err());
        assert_eq!(shown(&pieces), "then");
        client.server.send(Request::Key {
            block: "block:1".to_owned(),
            key: json!({}),
        });
        client.mark(&mut peer, "it is not opened again");
    }

    #[test]
    fn a_moved_block_opens_again_on_its_new_session() {
        let (rex, client) = start();
        let pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        let mut old = rex.opens(&mut peer, "session:1", "block:1", true);
        assert_eq!(shown(&pieces), "start 7");
        assert_eq!(client.told(), "block:1 up");

        let moved = |session: &str| {
            client.server.send(Request::Move {
                block: "block:1".to_owned(),
                session: session.to_owned(),
            })
        };
        moved("session:1");
        client.mark(&mut peer, "it is there already");

        // The server gives it to whoever moved it.
        peer.passes("block:1", OTHER, "create");
        moved("session:2");
        assert_eq!(peer.take("session.attach")["session_id"], "session:2");
        rex.asks(&mut peer, "session:2", "block:1", "take", ME);
        let mut data = rex.streams(&mut peer, "session:2", "block:1");
        assert!(old.read().is_err());
        assert_eq!(client.told(), "block:1 up");
        let mut both = [shown(&pieces), shown(&pieces)];
        both.sort();
        assert_eq!(both, ["start 7", "then"]);
        client.mark(&mut peer, "the old stream's end opens nothing");
        data.send(Message::binary(b"moved".to_vec())).unwrap();
        assert_eq!(shown(&pieces), "moved");
    }

    #[test]
    fn a_block_no_session_holds_is_closed_as_gone() {
        let (rex, client) = start();
        let _pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        peer.take("session.attach");
        let (id, _) = peer.expect("session.own_block");
        peer.refuse(&id);

        let mut asker = rex.control(json!({}));
        assert!(asker.hello.get("reconnect_token").is_none());
        let (id, _) = asker.expect("session.attach_all");
        asker.answer(&id, json!({"sessions": []}));
        assert!(asker.closed());

        assert_eq!(client.told(), "block:1 closed Gone");
        client.server.send(Request::Key {
            block: "block:1".to_owned(),
            key: json!({}),
        });
        client.mark(&mut peer, "it is forgotten");
    }

    #[test]
    fn a_block_that_moved_on_is_followed_to_the_session_that_holds_it() {
        let (rex, client) = start();
        let pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        let (id, _) = peer.expect("session.attach");
        peer.refuse(&id);

        let mut asker = rex.control(json!({}));
        let (id, _) = asker.expect("session.attach_all");
        let session = |id: &str| json!({"session_id": id, "label": id});
        asker.answer(
            &id,
            json!({"sessions": [session("session:2"), session("session:3")]}),
        );
        let (id, asked) = asker.expect("session.list_blocks");
        assert_eq!(asked, json!({"session_id": "session:2"}));
        asker.refuse(&id);
        let (id, asked) = asker.expect("session.list_blocks");
        assert_eq!(asked, json!({"session_id": "session:3"}));
        asker.answer(&id, json!({"blocks": [{"block_id": "block:1"}]}));
        assert!(asker.closed());

        let _data = rex.opens(&mut peer, "session:3", "block:1", true);
        assert_eq!(shown(&pieces), "start 7");
        assert_eq!(client.told(), "block:1 up");
        client.server.send(Request::Key {
            block: "block:1".to_owned(),
            key: json!({}),
        });
        assert_eq!(peer.take("client.key")["session_id"], "session:3");
    }

    #[test]
    fn a_block_between_two_sessions_is_followed_to_the_one_it_comes_to() {
        let (rex, client) = start();
        let _pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        let (id, _) = peer.expect("session.attach");
        peer.refuse(&id);

        let mut asker = rex.control(json!({}));
        let (id, _) = asker.expect("session.attach_all");
        let session = |id: &str| json!({"session_id": id, "label": id});
        asker.answer(
            &id,
            json!({"sessions": [session("session:1"), session("session:2")]}),
        );
        for _ in 0..2 {
            let (id, _) = asker.expect("session.list_blocks");
            asker.answer(&id, json!({"blocks": []}));
        }
        for (session, block) in [("session:1", "block:2"), ("session:2", "block:1")] {
            asker.event(json!({"type": "session_event", "payload": {
                "session_id": session,
                "event": {"type": "block_created", "payload": {"block_id": block}},
            }}));
        }
        assert!(asker.closed());
        let _data = rex.opens(&mut peer, "session:2", "block:1", true);
        assert_eq!(client.told(), "block:1 up");
    }

    #[test]
    fn a_block_that_moves_on_and_on_is_not_gone() {
        let rex = Rex::new();
        let client = Client::new(rex.endpoint(), QUICK);
        let _pieces = client.add("block:1", "session:0");
        let mut peer = rex.control(first());
        for at in 1..=FOLLOWS {
            let (id, _) = peer.expect("session.attach");
            peer.refuse(&id);
            let mut asker = rex.control(json!({}));
            let (id, _) = asker.expect("session.attach_all");
            let session = json!({"session_id": format!("session:{at}"), "label": ""});
            asker.answer(&id, json!({"sessions": [session]}));
            let (id, _) = asker.expect("session.list_blocks");
            asker.answer(&id, json!({"blocks": [{"block_id": "block:1"}]}));
            assert!(asker.closed());
        }
        let (id, _) = peer.expect("session.attach");
        peer.refuse(&id);
        let _data = rex.opens(&mut peer, "session:3", "block:1", true);
        assert_eq!(client.told(), "block:1 up");
    }

    fn ended(client: &Client) {
        let block = "block:1".to_owned();
        client.server.send(Request::Exited { block, code: 3 });
    }

    #[test]
    fn a_terminal_closes_when_its_program_ends_and_its_server_lets_it_go() {
        let (rex, client) = start();
        let pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        let mut data = rex.opens(&mut peer, "session:1", "block:1", true);
        assert_eq!(shown(&pieces), "start 7");
        assert_eq!(client.told(), "block:1 up");

        ended(&client);
        let (id, _) = peer.expect("session.own_block");
        data.close(None).unwrap();
        assert_eq!(shown(&pieces), "then");
        client.mark(&mut peer, "it is not looked for");
        peer.refuse(&id);
        assert_eq!(client.told(), "block:1 closed Exited(3)");
    }

    #[test]
    fn a_terminal_its_server_keeps_stays_when_its_program_ended() {
        let (rex, client) = start();
        let pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        let mut data = rex.opens(&mut peer, "session:1", "block:1", true);
        assert_eq!(shown(&pieces), "start 7");
        assert_eq!(client.told(), "block:1 up");

        ended(&client);
        peer.owned("session:1", "block:1", "request", OTHER);
        client.mark(&mut peer, "it is there");
        data.close(None).unwrap();
        assert_eq!(shown(&pieces), "then");
        peer.expect("session.own_block");
    }

    #[test]
    fn a_stream_that_ended_is_asked_for_again() {
        let (rex, client) = start();
        let pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        let mut data = rex.opens(&mut peer, "session:1", "block:1", true);
        assert_eq!(shown(&pieces), "start 7");
        assert_eq!(client.told(), "block:1 up");

        data.send(Message::binary(b"bye".to_vec())).unwrap();
        data.close(None).unwrap();
        assert_eq!(shown(&pieces), "bye");
        assert_eq!(shown(&pieces), "then");
        peer.expect("session.own_block");
    }

    #[test]
    fn a_program_s_ask_is_passed_on() {
        let (rex, client) = start();
        let _pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        let _data = rex.opens(&mut peer, "session:1", "block:1", true);
        assert_eq!(client.told(), "block:1 up");
        peer.event(json!({"type": "session_created", "payload": {}}));
        peer.event(json!({"type": "client_perform_requested", "payload": {"action": "open"}}));
        assert_eq!(client.told(), r#"asked {"action":"open"}"#);
    }

    fn reconnected(
        rex: &Rex,
        client: &Client,
        pieces: &crossbeam_channel::Receiver<term::Piece>,
        again: Value,
    ) -> Peer {
        let mut peer = rex.control(first());
        let mut data = rex.opens(&mut peer, "session:1", "block:1", true);
        assert_eq!(shown(pieces), "start 7");
        assert_eq!(client.told(), "block:1 up");
        data.send(Message::binary(b"hello".to_vec())).unwrap();
        assert_eq!(shown(pieces), "hello");
        write(client, "block:1", "typed");
        written(&mut peer);
        write(client, "block:1", "and not sent");

        drop(peer);
        assert_eq!(client.told(), "block:1 down");
        assert!(data.read().is_err());
        assert_eq!(shown(pieces), "then");
        let peer = rex.control(again);
        assert_eq!(peer.hello["reconnect_token"], "token:1");
        peer
    }

    #[test]
    fn a_dropped_connection_comes_back_with_its_token_and_resumes_the_streams() {
        let rex = Rex::new();
        let client = Client::new(rex.endpoint(), QUICK);
        let pieces = client.add("block:1", "session:1");
        let again = json!({"id": ME, "reconnect_token": "token:2", "resumed": true});
        let mut peer = reconnected(&rex, &client, &pieces, again);

        rex.claims(&mut peer, "session:1", "block:1");
        let (resume, mut data) = rex.data();
        assert_eq!(resume, proto::data_resume(&[1; 16], 5));
        data.send(Message::binary(welcome([2; 16], 7))).unwrap();
        assert_eq!(client.told(), "block:1 up");
        data.send(Message::binary(b" again".to_vec())).unwrap();
        assert_eq!(shown(&pieces), " again");

        write(&client, "block:1", "new");
        assert_eq!(written(&mut peer).1, "new");
    }

    #[test]
    fn a_reconnect_takes_no_block_from_the_client_that_has_it_now() {
        let rex = Rex::new();
        let client = Client::new(rex.endpoint(), QUICK);
        let pieces = client.add("block:1", "session:1");
        let again = json!({"id": ME, "reconnect_token": "token:2", "resumed": true});
        let mut peer = reconnected(&rex, &client, &pieces, again);
        rex.asks(&mut peer, "session:1", "block:1", "request", OTHER);
        let (_, mut data) = rex.data();
        data.send(Message::binary(welcome([2; 16], 7))).unwrap();
        assert_eq!(client.told(), "block:1 up");
        typed(&client);
        peer.owned("session:1", "block:1", "take", ME);
    }

    /// The mode a block is asked for with on the next connection, after
    /// `meanwhile` on one whose server no longer answers.
    fn asked_after(meanwhile: impl FnOnce(&Client)) -> Value {
        let rex = Rex::new();
        let client = Client::new(rex.endpoint(), QUICK);
        let pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        let _data = rex.opens(&mut peer, "session:1", "block:1", true);
        assert_eq!(shown(&pieces), "start 7");
        assert_eq!(client.told(), "block:1 up");
        meanwhile(&client);
        peer.expect("session.own_block");
        drop(peer);
        assert_eq!(client.told(), "block:1 down");
        assert_eq!(shown(&pieces), "then");
        let again = json!({"id": ME, "reconnect_token": "token:2", "resumed": true});
        rex.control(again).take("session.own_block")["mode"].take()
    }

    #[test]
    fn a_block_focused_while_the_server_was_away_is_taken_once_it_is_back() {
        assert_eq!(asked_after(|client| focus(client, true)), "take");
        let left = |client: &Client| {
            focus(client, true);
            focus(client, false);
        };
        assert_eq!(asked_after(left), "request");
    }

    #[test]
    fn a_stream_the_server_no_longer_keeps_is_opened_anew() {
        let rex = Rex::new();
        let client = Client::new(rex.endpoint(), QUICK);
        let pieces = client.add("block:1", "session:1");
        let again = json!({"id": ME, "reconnect_token": "token:2", "resumed": true});
        let mut peer = reconnected(&rex, &client, &pieces, again);

        rex.claims(&mut peer, "session:1", "block:1");
        let (resume, mut data) = rex.data();
        assert_eq!(resume[0], 0x02);
        data.send(Message::binary(vec![0x82, 0x01])).unwrap();
        peer.take("session.describe_block");
        let (id, _) = peer.expect("data.connect");
        peer.answer(&id, json!({"ticket": TICKET}));
        let (hello, mut data) = rex.data();
        assert_eq!(hello[0], 0x01);
        data.send(Message::binary(welcome([3; 16], 8))).unwrap();
        assert_eq!(shown(&pieces), "start 8");
        assert_eq!(client.told(), "block:1 up");
    }

    #[test]
    fn a_client_the_server_forgot_attaches_its_sessions_again() {
        let rex = Rex::new();
        let client = Client::new(rex.endpoint(), QUICK);
        let pieces = client.add("block:1", "session:1");
        let again = json!({"id": ME, "reconnect_token": "token:2", "resumed": false});
        let mut peer = reconnected(&rex, &client, &pieces, again);
        assert_eq!(
            peer.take("session.attach"),
            json!({"session_id": "session:1"})
        );
        rex.claims(&mut peer, "session:1", "block:1");
    }

    #[test]
    fn a_server_that_stops_answering_is_away() {
        let rex = Rex::new();
        let pace = Pace {
            tick: Duration::from_millis(50),
            silence: Duration::from_millis(300),
        };
        let client = Client::new(rex.endpoint(), pace);
        let _pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        let _data = rex.opens(&mut peer, "session:1", "block:1", true);
        assert_eq!(client.told(), "block:1 up");
        assert_eq!(client.told(), "block:1 down");
    }

    #[test]
    fn leaving_closes_the_connection_and_hangs_up_the_streams() {
        let (rex, client) = start();
        let _pieces = client.add("block:1", "session:1");
        let mut peer = rex.control(first());
        let mut data = rex.opens(&mut peer, "session:1", "block:1", true);
        assert_eq!(client.told(), "block:1 up");
        client.server.leave();
        assert!(peer.closed());
        assert!(data.read().is_err());
    }
}
