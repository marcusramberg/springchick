//! One thread per Rex server. It owns the control connection, opens and
//! resumes the blocks' streams, and sends what is typed.

use std::collections::{HashMap, HashSet};
use std::os::unix::net::UnixStream;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use calloop::channel::{Channel, Event as ChannelEvent, Sender, channel};
use calloop::generic::Generic;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction, RegistrationToken};
use sc_rex::proto::Incoming;
use sc_rex::{Control, Data, Error, Hangup, Link};
use serde_json::{Value, json};

use crate::event::{Event, Why};
use crate::rex::{self, block_payload};
use crate::term;

const TICK: Duration = Duration::from_secs(2);
/// A server silent this long, pings unanswered, is away.
const SILENCE: Duration = Duration::from_secs(6);
/// How often a block that moves on while it is followed is followed again.
const FOLLOWS: usize = 3;
/// JSON escaping can grow text sixfold, and every server takes 64 KiB.
pub const TEXT_CHUNK: usize = 8 * 1024;

const RESIZE: &str = "com.superlogical.terminal.resize";
const SET_THEME: &str = "com.superlogical.terminal.set_theme";
const WRITE: &str = "com.superlogical.terminal.write";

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
    /// `set_theme`'s arguments, for every block.
    Theme(Value),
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
    pub fn spawn(endpoint: String, theme: Value, events: Sender<Event>) -> std::io::Result<Server> {
        let (requests, rx) = channel();
        let own = requests.clone();
        let thread = std::thread::Builder::new()
            .name("rex".into())
            .spawn(move || {
                if let Err(e) = run(endpoint.clone(), theme, events, own, rx) {
                    eprintln!("termxy: {endpoint}: {e}");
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
    Gone,
    Away,
}

impl From<Error> for Fail {
    fn from(e: Error) -> Self {
        match e {
            Error::Rpc(_) => Fail::Gone,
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
}

struct Live {
    control: Control<Link>,
    source: RegistrationToken,
}

struct State {
    endpoint: String,
    theme: Value,
    events: Sender<Event>,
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
    endpoint: String,
    theme: Value,
    events: Sender<Event>,
    own: Sender<Request>,
    rx: Channel<Request>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut event_loop: EventLoop<State> = EventLoop::try_new()?;
    let handle = event_loop.handle();
    let mut state = State {
        endpoint,
        theme,
        events,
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
        .insert_source(Timer::from_duration(TICK), |_, _, state: &mut State| {
            state.tick();
            TimeoutAction::ToDuration(TICK)
        })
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
                    },
                );
                if self.live.is_some() {
                    self.open(&block);
                } else if self.tried.is_none_or(|at| at.elapsed() > TICK) {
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
                    let payload = block_payload(&b.session, &block, size.args());
                    self.send(RESIZE, payload);
                }
            }
            Request::Key { block, key } => {
                if let Some(b) = self.blocks.get(&block) {
                    let payload = json!({"session_id": b.session, "block_id": block, "key": key});
                    self.send("client.key", payload);
                }
            }
            Request::Paste { block, text } => {
                self.event(&block, "paste", json!({"text": text}));
            }
            Request::Focus { block, focused } => {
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
            Request::Theme(theme) => {
                self.theme = theme;
                let payloads: Vec<_> = self
                    .blocks
                    .iter()
                    .map(|(id, b)| block_payload(&b.session, id, self.theme.clone()))
                    .collect();
                for payload in payloads {
                    self.send(SET_THEME, payload);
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
        let payload = block_payload(&b.session, block, json!({"data": text}));
        let id = self.send(WRITE, payload);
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
        let id = match msg {
            Incoming::Response { id, .. } => id,
            Incoming::Event { mut payload, .. } => {
                if payload["type"] == "client_perform_requested" {
                    let _ = self.events.send(Event::Asked {
                        server: self.endpoint.clone(),
                        request: payload["payload"].take(),
                    });
                }
                return;
            }
            _ => return,
        };
        let wrote = self
            .blocks
            .iter()
            .find(|(_, b)| b.writing.as_ref() == Some(&id))
            .map(|(block, _)| block.clone());
        if let Some(block) = wrote {
            if let Some(b) = self.blocks.get_mut(&block) {
                b.writing = None;
            }
            self.write_more(&block);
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
        if self.live.is_some() {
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
            b.writing = None;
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
        if live.control.heard().elapsed() > SILENCE || live.control.ping().is_err() {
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
        let Ok(control) = rex::control(&self.endpoint, self.token.as_deref()) else {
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
                if !matches!(result, Err(Fail::Gone)) {
                    break;
                }
                match self.holder(block) {
                    Ok(Some(session)) => {
                        if let Some(b) = self.blocks.get_mut(block) {
                            b.session = session;
                        }
                        result = self.try_open(block);
                    }
                    Ok(None) => break,
                    Err(_) => result = Err(Fail::Away),
                }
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

    fn holder(&self, block: &str) -> Result<Option<String>, Error> {
        let mut control = rex::control(&self.endpoint, None)?;
        let found = rex::holder(&mut control, block);
        control.close();
        found
    }

    fn try_open(&mut self, block: &str) -> Result<(), Fail> {
        self.settle()?;
        let (Some(live), Some(b)) = (&mut self.live, self.blocks.get_mut(block)) else {
            return Err(Fail::Away);
        };
        let control = &mut live.control;
        let claim = |control: &mut Control<Link>, b: &Block| -> Result<(), Error> {
            control.call(
                "session.own_block",
                json!({"session_id": b.session, "block_ids": [block]}),
            )?;
            control.call(RESIZE, block_payload(&b.session, block, b.size.args()))?;
            control.call(
                SET_THEME,
                block_payload(&b.session, block, self.theme.clone()),
            )?;
            Ok(())
        };
        if !self.attached.contains(&b.session) {
            control.call("session.attach", json!({"session_id": b.session}))?;
            self.attached.insert(b.session.clone());
        }
        claim(control, b)?;

        let mut resumed = None;
        if let Stream::Parked(mut data) = std::mem::replace(&mut b.stream, Stream::Closed) {
            let (link, hangup, wait) = data_link(&self.endpoint)?;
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
                let (link, hangup, wait) = data_link(&self.endpoint)?;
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
        while self.blocks.values().any(|b| b.writing.is_some()) {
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
