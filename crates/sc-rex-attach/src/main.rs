//! Shows one Rex terminal block in the terminal this runs in, as
//! `foot -e sc-rex-attach SESSION BLOCK` does for a springchick window.
//!
//! The host terminal emulates a second time what the server's emulator
//! already has, so what the host can't draw (Kitty graphics, say) is lost.

#![forbid(unsafe_code)]

use std::error::Error;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::process::ExitCode;

use calloop::channel::{channel, Event};
use calloop::generic::Generic;
use calloop::signals::{Signal, Signals};
use calloop::{EventLoop, Interest, Mode, PostAction};
use rustix::termios::{tcgetattr, tcgetwinsize, tcsetattr, OptionalActions, Termios};
use sc_rex::input::Input;
use sc_rex::proto::Incoming;
use sc_rex::term::{Item, Splitter};
use sc_rex::Control;
use serde_json::{json, Value};

const USAGE: &str = "usage: sc-rex-attach [--server SOCKET] SESSION_ID BLOCK_ID";

/// Text per write call. JSON escaping can grow it sixfold, and every server
/// takes a 64 KiB message.
const WRITE_CHUNK: usize = 8 * 1024;
/// The most the server returns per reply.
const BLOB_CHUNK: usize = 960 * 1024;

struct State {
    control: Control<UnixStream>,
    session: String,
    block: String,
    splitter: Splitter,
    input: Input,
    /// Typed, not yet sent.
    typed: String,
    /// The id of the write call the server hasn't answered.
    writing: Option<String>,
    exit: Option<Result<u8, String>>,
}

impl State {
    fn send(&mut self, method: &str, args: Value) -> Result<String, sc_rex::Error> {
        let payload = block_payload(&self.session, &self.block, args);
        self.control.send(method, payload)
    }

    /// The server runs block methods side by side, so typing only stays in
    /// order with one write in flight.
    fn type_more(&mut self) -> Result<(), sc_rex::Error> {
        if self.writing.is_none() && !self.typed.is_empty() {
            let n = self.typed.floor_char_boundary(WRITE_CHUNK);
            let text: String = self.typed.drain(..n).collect();
            self.writing = Some(self.send(WRITE, json!({"data": text}))?);
        }
        Ok(())
    }

    fn on_stdin(&mut self) -> Result<(), Box<dyn Error>> {
        let mut buf = [0; 16 * 1024];
        let n = rustix::io::read(std::io::stdin(), &mut buf)?;
        if n == 0 {
            self.exit.get_or_insert(Ok(0));
        }
        self.typed.push_str(&self.input.push(&buf[..n]));
        Ok(self.type_more()?)
    }

    fn on_control(&mut self) -> Result<(), Box<dyn Error>> {
        while let Some(msg) = self.control.poll()? {
            if matches!(&msg, Incoming::Response { id, .. } if Some(id) == self.writing.as_ref()) {
                self.writing = None;
                self.type_more()?;
            }
        }
        Ok(())
    }

    fn on_data(&mut self, chunk: &[u8]) -> Result<(), Box<dyn Error>> {
        let mut out = std::io::stdout().lock();
        for item in self.splitter.push(chunk) {
            match item {
                // The host was seeded from `format` instead.
                Item::Snapshot(_) => {}
                Item::Output(bytes) => out.write_all(&bytes)?,
                Item::Message(msg) if msg["type"] == "child_exited" => {
                    let code = msg["exit_code"].as_u64().unwrap_or(0);
                    self.exit.get_or_insert(Ok(code as u8));
                }
                // resize and theme: the host terminal has its own.
                Item::Message(_) => {}
            }
        }
        Ok(out.flush()?)
    }

    fn resize(&mut self) -> Result<(), Box<dyn Error>> {
        self.send(RESIZE, size()?)?;
        Ok(())
    }

    fn check(&mut self, result: Result<(), Box<dyn Error>>) {
        if let Err(e) = result {
            self.exit.get_or_insert(Err(e.to_string()));
        }
    }
}

const WRITE: &str = "com.superlogical.terminal.write";
const RESIZE: &str = "com.superlogical.terminal.resize";

fn block_payload(session: &str, block: &str, args: Value) -> Value {
    json!({"session_id": session, "block_id": block, "args": args})
}

fn size() -> std::io::Result<Value> {
    let size = tcgetwinsize(std::io::stdin())?;
    Ok(json!({"columns": size.ws_col, "rows": size.ws_row}))
}

/// The block's screen and scrollback as escape sequences the host can draw.
// shortcut: output between this and the data stream opening is lost; a
// full-screen program repaints on the resize, a busy scrolling one may not.
fn seed(
    control: &mut Control<UnixStream>,
    session: &str,
    block: &str,
) -> Result<String, sc_rex::Error> {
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
    let server = match server.or_else(|| std::env::var("REX_SERVER").ok()) {
        Some(server) => server,
        None => format!("{}/rex/server.sock", std::env::var("XDG_RUNTIME_DIR")?),
    };
    let socket = server.strip_prefix("unix://").unwrap_or(&server);

    // Blocks SIGWINCH for this thread; before the data thread starts, so it
    // inherits the mask.
    let signals = Signals::new(&[Signal::SIGWINCH])?;

    let stream = UnixStream::connect(socket)?;
    let mut control = Control::open(stream.try_clone()?, "sc-rex-attach", None)?;
    control.call("session.attach", json!({"session_id": session}))?;
    // The block takes its size from its owner.
    control.call(
        "session.own_block",
        json!({"session_id": session, "block_ids": [block]}),
    )?;
    control.call(RESIZE, block_payload(&session, &block, size()?))?;

    let _raw = Raw::enter()?;
    {
        let mut out = std::io::stdout().lock();
        // Full reset, so the seed lands on a blank default terminal.
        out.write_all(b"\x1bc")?;
        out.write_all(seed(&mut control, &session, &block)?.as_bytes())?;
        out.flush()?;
    }
    let mut data = control.terminal(UnixStream::connect(socket)?, &session, &block)?;

    let mut state = State {
        control,
        splitter: Splitter::new(data.nonce()),
        session,
        block,
        input: Input::default(),
        typed: String::new(),
        writing: None,
        exit: None,
    };
    let mut event_loop: EventLoop<State> = EventLoop::try_new()?;
    let handle = event_loop.handle();

    // The stream only receives, so a thread can sit in recv().
    // shortcut: a dropped connection ends the program; resume the stream and
    // reconnect the control connection once a transport that can drop exists.
    let (tx, rx) = channel();
    std::thread::spawn(move || loop {
        let chunk = data.recv().map_err(|e| e.to_string()).transpose();
        let last = !matches!(chunk, Some(Ok(_)));
        if tx.send(chunk).is_err() || last {
            break;
        }
    });
    handle
        .insert_source(rx, |event, _, state: &mut State| match event {
            Event::Msg(Some(Ok(chunk))) => {
                let result = state.on_data(&chunk);
                state.check(result);
            }
            Event::Msg(Some(Err(e))) => state.check(Err(e.into())),
            // The stream ended: the block closed.
            Event::Msg(None) | Event::Closed => {
                state.exit.get_or_insert(Ok(0));
            }
        })
        .map_err(|e| e.error)?;

    stream.set_nonblocking(true)?;
    handle
        .insert_source(
            Generic::new(stream, Interest::READ, Mode::Level),
            |_, _, state: &mut State| {
                let result = state.on_control();
                state.check(result);
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| e.error)?;
    handle
        .insert_source(
            Generic::new(std::io::stdin(), Interest::READ, Mode::Level),
            |_, _, state: &mut State| {
                let result = state.on_stdin();
                state.check(result);
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| e.error)?;
    handle
        .insert_source(signals, |_, _, state: &mut State| {
            let result = state.resize();
            state.check(result);
        })
        .map_err(|e| e.error)?;

    loop {
        if let Some(exit) = state.exit.take() {
            return Ok(exit?);
        }
        event_loop.dispatch(None, &mut state)?;
    }
}
