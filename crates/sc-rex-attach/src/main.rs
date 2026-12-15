//! Shows one Rex terminal block in the terminal this runs in, as
//! `foot -e sc-rex-attach SESSION BLOCK` does for a springchick window.
//!
//! The host terminal emulates a second time what the server's emulator
//! already has, so what the host can't draw (Kitty graphics, say) is lost.
//!
//! A server that stops answering doesn't end this: the terminal keeps its
//! last screen, and the connection is tried again until it is back. Keys
//! typed meanwhile are dropped, never sent late. A block whose window
//! moves to another session is followed there.

#![forbid(unsafe_code)]

mod open;

use std::error::Error;
use std::io::Write;
use std::process::ExitCode;
use std::thread::JoinHandle;
use std::time::Duration;

use calloop::channel::{channel, Event, Sender};
use calloop::generic::Generic;
use calloop::signals::{Signal, Signals};
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, Interest, LoopHandle, Mode, PostAction, RegistrationToken};
use rustix::termios::{tcgetattr, tcgetwinsize, tcsetattr, OptionalActions, Termios};
use sc_rex::input::Input;
use sc_rex::proto::Incoming;
use sc_rex::term::{Item, Splitter};
use sc_rex::{Control, Data, Hangup, Link};
use serde_json::{json, Value};

const USAGE: &str = "usage: sc-rex-attach [--server ENDPOINT] SESSION_ID BLOCK_ID";
/// What the server's client list calls this program.
const NAME: &str = "sc-rex-attach";

/// Text per write call. JSON escaping can grow it sixfold, and every server
/// takes a 64 KiB message.
const WRITE_CHUNK: usize = 8 * 1024;
/// The most the server returns per reply.
const BLOB_CHUNK: usize = 960 * 1024;

/// How often the server is pinged, and tried again while it is away.
const TICK: Duration = Duration::from_secs(2);
/// A server silent this long, pings unanswered, is away.
const SILENCE: Duration = Duration::from_secs(6);
/// For each read and write while connecting.
const HANDSHAKE: Duration = Duration::from_secs(3);
/// How often a block that moves on while it is followed is followed again.
const FOLLOWS: usize = 3;

/// Why the server could not be joined.
enum Fail {
    /// It answered, and the session or the block is not there.
    Gone(String),
    /// It did not answer; it may yet.
    Away(String),
}

impl From<sc_rex::Error> for Fail {
    fn from(e: sc_rex::Error) -> Self {
        match e {
            sc_rex::Error::Rpc(e) => Fail::Gone(format!("{}: {}", e.code, e.message)),
            e => Fail::Away(e.to_string()),
        }
    }
}

impl From<std::io::Error> for Fail {
    fn from(e: std::io::Error) -> Self {
        Fail::Away(e.to_string())
    }
}

/// What the thread that reads the block's stream sends, with the number of
/// the stream or of the reader it is from.
enum Piece {
    Chunk(u64, Vec<u8>),
    /// The stream is over for good: the block closed.
    End(u64),
    /// The connection failed; the stream waits on the server for a resume.
    Broke(u64),
}

/// The connections, while the server answers.
struct Live {
    control: Control<Link>,
    source: RegistrationToken,
    /// Ends the data connection under the reader.
    hangup: Hangup,
    /// Gives the stream back when its connection fails, for a resume.
    reader: JoinHandle<Option<Data<Link>>>,
}

struct State {
    server: String,
    session: String,
    block: String,
    handle: LoopHandle<'static, State>,
    pieces: Sender<Piece>,
    /// `None` while the server is away.
    live: Option<Live>,
    /// Continues this client on a new connection, for a minute after a drop.
    token: Option<String>,
    /// The stream of a connection that failed.
    parked: Option<Data<Link>>,
    /// Counts the streams opened, and the readers started.
    stream: u64,
    reader: u64,
    splitter: Splitter,
    input: Input,
    /// Typed, not yet sent.
    typed: String,
    /// The id of the write call the server hasn't answered.
    writing: Option<String>,
    exit: Option<Result<u8, String>>,
}

impl State {
    fn send(&mut self, method: &str, args: Value) -> Result<Option<String>, sc_rex::Error> {
        let payload = block_payload(&self.session, &self.block, args);
        match &mut self.live {
            Some(live) => live.control.send(method, payload).map(Some),
            None => Ok(None),
        }
    }

    /// The server runs block methods side by side, so typing only stays in
    /// order with one write in flight.
    fn type_more(&mut self) -> Result<(), sc_rex::Error> {
        if self.writing.is_none() && !self.typed.is_empty() {
            let n = self.typed.floor_char_boundary(WRITE_CHUNK);
            let text: String = self.typed.drain(..n).collect();
            self.writing = self.send(WRITE, json!({"data": text}))?;
        }
        Ok(())
    }

    fn on_stdin(&mut self) {
        let mut buf = [0; 16 * 1024];
        let n = match rustix::io::read(std::io::stdin(), &mut buf) {
            Ok(0) => {
                self.exit.get_or_insert(Ok(0));
                return;
            }
            Ok(n) => n,
            Err(e) => {
                self.exit.get_or_insert(Err(e.to_string()));
                return;
            }
        };
        let text = self.input.push(&buf[..n]);
        // Typed at a screen that is no longer the block's: sent late it
        // would land somewhere else.
        if self.live.is_none() {
            return;
        }
        self.typed.push_str(&text);
        let result = self.type_more();
        self.check(result);
    }

    fn on_control(&mut self) -> Result<(), sc_rex::Error> {
        loop {
            let Some(live) = &mut self.live else {
                return Ok(());
            };
            let Some(msg) = live.control.poll()? else {
                return Ok(());
            };
            if matches!(&msg, Incoming::Response { id, .. } if Some(id) == self.writing.as_ref()) {
                self.writing = None;
                self.type_more()?;
            }
            if let Incoming::Event { payload, .. } = &msg {
                if payload["type"] == "client_perform_requested" {
                    let reply = open::answer(&payload["payload"], is_local(&self.server));
                    if let Some(live) = &mut self.live {
                        live.control.send("client.reply", reply)?;
                    }
                }
            }
        }
    }

    fn on_data(&mut self, chunk: &[u8]) -> std::io::Result<()> {
        let mut out = std::io::stdout().lock();
        for item in self.splitter.push(chunk) {
            match item {
                // The host was seeded from `format` instead.
                Item::Snapshot(_) => {}
                Item::Output(bytes) => out.write_all(&bytes)?,
                Item::Message(msg) if msg["type"] == "child_exited" => {
                    self.exit.get_or_insert(Ok(exit_status(&msg["exit_code"])));
                }
                // resize and theme: the host terminal has its own.
                Item::Message(_) => {}
            }
        }
        out.flush()
    }

    fn on_piece(&mut self, piece: Piece) {
        match piece {
            Piece::Chunk(stream, chunk) if stream == self.stream => {
                if let Err(e) = self.on_data(&chunk) {
                    self.exit.get_or_insert(Err(e.to_string()));
                }
            }
            // The block closed, or its window went to another session.
            Piece::End(reader) if reader == self.reader && self.exit.is_none() => {
                self.down();
                self.parked = None;
                if let Err(Fail::Gone(_)) = self.rejoin() {
                    self.exit = Some(Ok(0));
                }
            }
            Piece::Broke(reader) if reader == self.reader => self.down(),
            // From a stream or a reader since replaced.
            _ => {}
        }
    }

    fn resize(&mut self) -> Result<(), sc_rex::Error> {
        match size() {
            Ok(size) => self.send(RESIZE, size).map(drop),
            Err(e) => {
                self.exit.get_or_insert(Err(e.to_string()));
                Ok(())
            }
        }
    }

    /// A connection that failed is a server away, not the end.
    fn check(&mut self, result: Result<(), sc_rex::Error>) {
        if result.is_err() {
            self.down();
        }
    }

    /// Lets the connections go and keeps the stream for a resume. Nothing
    /// typed and unsent survives.
    fn down(&mut self) {
        let Some(live) = self.live.take() else {
            return;
        };
        self.handle.remove(live.source);
        live.hangup.hang_up();
        self.parked = live.reader.join().ok().flatten();
        self.typed.clear();
        self.writing = None;
        self.input = Input::default();
        // The control connection is only dropped: closed properly, the
        // server would end this client and its claim on the block at once.
    }

    /// Joins the server: continues the client and its stream when the server
    /// still has them, else attaches anew and draws the block's screen again.
    fn up(&mut self) -> Result<(), Fail> {
        let link = sc_rex::connect(&self.server)?;
        link.set_timeout(Some(HANDSHAKE))?;
        let socket = link.fd()?;
        let mut control = Control::open(link, NAME, self.token.as_deref())?;
        let client = &control.welcome["client"];
        let resumed = client["resumed"] == true;
        self.token = client["reconnect_token"].as_str().map(str::to_owned);

        let (session, block) = (self.session.clone(), self.block.clone());
        let mut resumable = self.parked.take().filter(|_| resumed);
        let mut hangup = None;
        if let Some(parked) = &mut resumable {
            let link = sc_rex::connect(&self.server)?;
            hangup = Some(link.hangup()?);
            match parked.resume(link) {
                Ok(()) => {}
                // The server no longer has the stream.
                Err(sc_rex::Error::Rejected(_)) => resumable = None,
                Err(e) => {
                    self.parked = resumable;
                    return Err(e.into());
                }
            }
        }
        if !resumed {
            control.call("session.attach", json!({"session_id": session}))?;
            // The block takes its size from its owner.
            control.call(
                "session.own_block",
                json!({"session_id": session, "block_ids": [block]}),
            )?;
        }
        control.call(RESIZE, block_payload(&session, &block, size()?))?;
        let (data, hangup) = match (resumable, hangup) {
            (Some(data), Some(hangup)) => (data, hangup),
            _ => {
                let seed = seed(&mut control, &session, &block)?;
                let mut out = std::io::stdout().lock();
                // Full reset, so the seed lands on a blank default terminal.
                out.write_all(b"\x1bc")?;
                out.write_all(seed.as_bytes())?;
                out.write_all(osc_title(&title(&mut control, &session, &block)).as_bytes())?;
                out.flush()?;
                let link = sc_rex::connect(&self.server)?;
                let hangup = link.hangup()?;
                let data = control.terminal(link, &session, &block)?;
                self.splitter = Splitter::new(data.nonce());
                self.stream += 1;
                (data, hangup)
            }
        };

        control.get_ref().set_timeout(None)?;
        control.get_ref().set_nonblocking(true)?;
        let source = self
            .handle
            .insert_source(
                Generic::new(socket, Interest::READ, Mode::Level),
                |_, _, state: &mut State| {
                    let result = state.on_control();
                    state.check(result);
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|e| Fail::Away(e.error.to_string()))?;
        self.reader += 1;
        let reader = read(data, self.stream, self.reader, self.pieces.clone());
        self.live = Some(Live {
            control,
            source,
            hangup,
            reader,
        });
        Ok(())
    }

    /// [`Self::up`] in the session that holds the block now: Rex moves
    /// windows between sessions. Gone once none does.
    fn rejoin(&mut self) -> Result<(), Fail> {
        let mut why = "the block is closed".to_owned();
        for _ in 0..FOLLOWS {
            let Some(session) = holder(&self.server, &self.block)? else {
                return Err(Fail::Gone(why));
            };
            if session != self.session {
                self.session = session;
                // A client resumed would not attach to the new session.
                self.token = None;
                self.parked = None;
            }
            match self.up() {
                Err(Fail::Gone(gone)) => why = gone,
                done => return done,
            }
        }
        Err(Fail::Gone(why))
    }

    /// Every [`TICK`]: is the server still there, or is it back.
    fn tick(&mut self) {
        let Some(live) = &mut self.live else {
            if let Err(Fail::Gone(why)) = self.rejoin() {
                self.exit.get_or_insert(Err(why));
            }
            return;
        };
        if live.control.heard().elapsed() > SILENCE || live.control.ping().is_err() {
            self.down();
        }
    }
}

/// The stream only receives, so a thread can sit in recv().
fn read(
    mut data: Data<Link>,
    stream: u64,
    reader: u64,
    pieces: Sender<Piece>,
) -> JoinHandle<Option<Data<Link>>> {
    std::thread::spawn(move || loop {
        match data.recv() {
            Ok(Some(chunk)) => {
                if pieces.send(Piece::Chunk(stream, chunk)).is_err() {
                    return None;
                }
            }
            Ok(None) => {
                let _ = pieces.send(Piece::End(reader));
                return None;
            }
            Err(_) => {
                let _ = pieces.send(Piece::Broke(reader));
                return Some(data);
            }
        }
    })
}

/// Whether `server` is a socket on this machine and not one on a tailnet.
fn is_local(server: &str) -> bool {
    !["https://", "wss://"].iter().any(|s| server.starts_with(s))
}

const WRITE: &str = "com.superlogical.terminal.write";
const RESIZE: &str = "com.superlogical.terminal.resize";
const TITLE: &str = "com.superlogical.terminal.title";

fn block_payload(session: &str, block: &str, args: Value) -> Value {
    json!({"session_id": session, "block_id": block, "args": args})
}

/// The child's exit code as ours. One that doesn't fit, as a death by signal
/// may be told, is still a failure.
fn exit_status(code: &Value) -> u8 {
    match code.as_i64() {
        Some(code) => u8::try_from(code).unwrap_or(1),
        None => 0,
    }
}

fn size() -> std::io::Result<Value> {
    let size = tcgetwinsize(std::io::stdin())?;
    Ok(json!({"columns": size.ws_col, "rows": size.ws_row}))
}

/// The session on the server at `endpoint` whose view has `block`; `None`
/// when none has it. A server that does not answer is away.
fn holder(endpoint: &str, block: &str) -> Result<Option<String>, Fail> {
    let away = |e: sc_rex::Error| Fail::Away(e.to_string());
    let link = sc_rex::connect(endpoint)?;
    link.set_timeout(Some(HANDSHAKE))?;
    let mut control = Control::open(link, NAME, None).map_err(away)?;
    let (all, _) = control
        .call("session.attach_all", json!({"event_scope": "session"}))
        .map_err(away)?;
    let ids = all["sessions"].as_array().into_iter().flatten();
    let mut found = None;
    for id in ids.filter_map(|s| s["session_id"].as_str()) {
        match control.call("session.view", json!({"session_id": id})) {
            Ok((view, _)) if sc_rex::view::terminals(&view).iter().any(|b| b.id == block) => {
                found = Some(id.to_owned());
                break;
            }
            Ok(_) | Err(sc_rex::Error::Rpc(_)) => {}
            Err(e) => return Err(away(e)),
        }
    }
    control.close();
    Ok(found)
}

/// The block's screen and scrollback as escape sequences the host can draw.
// shortcut: output between this and the data stream opening is lost; a
// full-screen program repaints on the resize, a busy scrolling one may not.
fn seed(control: &mut Control<Link>, session: &str, block: &str) -> Result<String, sc_rex::Error> {
    let args = json!({
        "format": "vt",
        "max_bytes": BLOB_CHUNK,
        // Not the palette or the working directory: the host keeps its own.
        "extra_charsets": true,
        "extra_cursor": true,
        "extra_hyperlink": true,
        "extra_keyboard": true,
        "extra_kitty_keyboard": true,
        "extra_modes": true,
        "extra_protection": true,
        "extra_scrolling_region": true,
        "extra_style": true,
        "extra_tabstops": true,
    });
    let (first, _) = control.call(
        "com.superlogical.terminal.format",
        block_payload(session, block, args),
    )?;
    let mut content = first["content"].as_str().unwrap_or_default().to_owned();
    if let Some(id) = first["id"].as_u64() {
        loop {
            let args = json!({"id": id, "offset": content.len(), "max_bytes": BLOB_CHUNK});
            let (more, _) = control.call(
                "com.superlogical.terminal.blob_read",
                block_payload(session, block, args),
            )?;
            let data = more["data"].as_str().unwrap_or_default();
            content.push_str(data);
            if data.is_empty() || more["eof"] == true {
                break;
            }
        }
    }
    Ok(content)
}

/// What a program in the block last titled it, else the block's label. Not
/// in the seed, and without it the host shows its own command line.
fn title(control: &mut Control<Link>, session: &str, block: &str) -> String {
    let set = control
        .call(TITLE, block_payload(session, block, json!({})))
        .ok()
        .and_then(|(v, _)| v["title"].as_str().map(str::to_owned))
        .filter(|t| !t.is_empty());
    set.or_else(|| {
        let about = json!({"session_id": session, "block_id": block});
        let (v, _) = control.call("session.describe_block", about).ok()?;
        v["block"]["label"].as_str().map(str::to_owned)
    })
    .unwrap_or_default()
}

fn osc_title(title: &str) -> String {
    let clean: String = title.chars().filter(|c| !c.is_control()).collect();
    if clean.is_empty() {
        return clean;
    }
    format!("\x1b]2;{clean}\x1b\\")
}

/// Raw mode on stdin until dropped.
struct Raw(Termios);

impl Raw {
    fn enter() -> std::io::Result<Raw> {
        let saved = tcgetattr(std::io::stdin())?;
        let mut raw = saved.clone();
        raw.make_raw();
        tcsetattr(std::io::stdin(), OptionalActions::Now, &raw)?;
        Ok(Raw(saved))
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        let _ = tcsetattr(std::io::stdin(), OptionalActions::Now, &self.0);
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code.into(),
        Err(e) => {
            eprintln!("sc-rex-attach: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<u8, Box<dyn Error>> {
    let mut server = None;
    let mut ids = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--server" => server = Some(args.next().ok_or(USAGE)?),
            _ => ids.push(arg),
        }
    }
    let [session, block] = <[String; 2]>::try_from(ids).map_err(|_| USAGE)?;
    // A Unix socket's path, or `https://host` for a server on a tailnet.
    let server = match server {
        Some(server) => server,
        None => sc_rex::local_socket()
            .ok_or("no XDG_RUNTIME_DIR to find the server in")?
            .to_string_lossy()
            .into_owned(),
    };

    // Blocks these for this thread; before the data thread starts, so it
    // inherits the mask. The terminal closing is SIGHUP: leave the server
    // then as on any other way out, the session running.
    let signals = Signals::new(&[Signal::SIGWINCH, Signal::SIGHUP, Signal::SIGTERM])?;

    let mut event_loop: EventLoop<State> = EventLoop::try_new()?;
    let handle = event_loop.handle();
    let (pieces, rx) = channel();
    let mut state = State {
        server,
        session,
        block,
        handle: handle.clone(),
        pieces,
        live: None,
        token: None,
        parked: None,
        stream: 0,
        reader: 0,
        splitter: Splitter::new(0),
        input: Input::default(),
        typed: String::new(),
        writing: None,
        exit: None,
    };

    let _raw = Raw::enter()?;
    // The first time, a server that doesn't answer is an error to report.
    if let Err(Fail::Gone(why) | Fail::Away(why)) = state.up() {
        return Err(why.into());
    }

    handle
        .insert_source(rx, |event, _, state: &mut State| match event {
            Event::Msg(piece) => state.on_piece(piece),
            Event::Closed => {}
        })
        .map_err(|e| e.error)?;
    handle
        .insert_source(
            Generic::new(std::io::stdin(), Interest::READ, Mode::Level),
            |_, _, state: &mut State| {
                state.on_stdin();
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| e.error)?;
    handle
        .insert_source(signals, |event, _, state: &mut State| {
            if event.signal() == Signal::SIGWINCH {
                let result = state.resize();
                state.check(result);
            } else {
                state.exit.get_or_insert(Ok(0));
            }
        })
        .map_err(|e| e.error)?;
    handle
        .insert_source(Timer::from_duration(TICK), |_, _, state: &mut State| {
            state.tick();
            TimeoutAction::ToDuration(TICK)
        })
        .map_err(|e| e.error)?;

    let exit = loop {
        if let Some(exit) = state.exit.take() {
            break exit;
        }
        event_loop.dispatch(None, &mut state)?;
    };
    // Dropped instead, the server would keep this client, and its claim on
    // the block's size, for a minute.
    if let Some(live) = state.live.take() {
        live.hangup.hang_up();
        live.control.close();
    }
    Ok(exit?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_cannot_end_its_own_sequence() {
        assert_eq!(osc_title("vim a\x1b\\b\x07"), "\x1b]2;vim a\\b\x1b\\");
        assert_eq!(osc_title(""), "");
    }

    #[test]
    fn an_exit_code_that_does_not_fit_is_still_a_failure() {
        assert_eq!(exit_status(&json!(0)), 0);
        assert_eq!(exit_status(&json!(3)), 3);
        assert_eq!(exit_status(&json!(256)), 1);
        assert_eq!(exit_status(&json!(-1)), 1);
        assert_eq!(exit_status(&Value::Null), 0);
    }
}
