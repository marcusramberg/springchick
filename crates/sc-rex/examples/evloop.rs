//! Live check of the wiring a client would use: the control connection on a
//! calloop loop, the terminal stream on a thread feeding a calloop channel.
//!
//!     cargo run -p sc-rex --example evloop [SOCKET]

use std::error::Error;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use calloop::channel::{channel, Event};
use calloop::generic::Generic;
use calloop::{EventLoop, Interest, Mode, PostAction};
use sc_rex::proto::Incoming;
use sc_rex::term::{Item, Splitter};
use sc_rex::Control;
use serde_json::json;

struct State<'a> {
    control: &'a mut Control<UnixStream>,
    splitter: Splitter,
    output: Vec<u8>,
    write_id: String,
    answered: bool,
    seen: bool,
}

fn main() -> Result<(), Box<dyn Error>> {
    let socket = match std::env::args().nth(1) {
        Some(path) => path,
        None => format!("{}/rex/server.sock", std::env::var("XDG_RUNTIME_DIR")?),
    };
    let stream = UnixStream::connect(&socket)?;
    let mut control = Control::open(stream.try_clone()?, "sc-rex-evloop", None)?;

    let (session, _) = control.call(
        "session.create",
        json!({
            "label": "sc-rex-evloop",
            "initial_windows": [{"layout": {"block": {"flavor": "com.superlogical.terminal.shell"}}}],
        }),
    )?;
    let sid = session["session_id"].as_str().ok_or("no session_id")?;
    let bid = session["initial_windows"][0]["block_ids"][0]
        .as_str()
        .ok_or("no block_id")?;

    let outcome = exercise(&mut control, &stream, &socket, sid, bid);
    stream.set_nonblocking(false)?;
    control.call("session.destroy", json!({"session_id": sid}))?;
    outcome
}

fn exercise(
    control: &mut Control<UnixStream>,
    stream: &UnixStream,
    socket: &str,
    sid: &str,
    bid: &str,
) -> Result<(), Box<dyn Error>> {
    control.call("session.attach", json!({"session_id": sid}))?;
    let mut data = control.terminal(UnixStream::connect(socket)?, sid, bid)?;
    let splitter = Splitter::new(data.nonce());

    let mut event_loop: EventLoop<State> = EventLoop::try_new()?;
    let handle = event_loop.handle();

    // The stream only receives, so a thread can sit in recv().
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        while let Ok(Some(chunk)) = data.recv() {
            if tx.send(chunk).is_err() {
                break;
            }
        }
    });
    handle
        .insert_source(rx, |event, _, state: &mut State| {
            let Event::Msg(chunk) = event else { return };
            for item in state.splitter.push(&chunk) {
                match item {
                    Item::Snapshot(bytes) => println!("snapshot: {} bytes", bytes.len()),
                    Item::Message(msg) => println!("message: {msg}"),
                    Item::Output(bytes) => state.output.extend(bytes),
                }
            }
            state.seen = String::from_utf8_lossy(&state.output).contains("sc-evloop-ok");
        })
        .map_err(|e| e.error)?;

    // From here the control connection never blocks: the loop wakes on its
    // fd and poll() drains what arrived.
    stream.set_nonblocking(true)?;
    handle
        .insert_source(
            Generic::new(stream.try_clone()?, Interest::READ, Mode::Level),
            |_, _, state: &mut State| {
                while let Some(msg) = state.control.poll().map_err(std::io::Error::other)? {
                    match msg {
                        Incoming::Response { id, result, .. } if id == state.write_id => {
                            println!("answer {id}: {result:?}");
                            state.answered = true;
                        }
                        Incoming::Event { seq, payload } => {
                            println!("event {seq}: {}", payload["payload"]["event"]["type"])
                        }
                        _ => {}
                    }
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| e.error)?;

    // printf so the needle is the program's output, not the echo of typing.
    let line = "printf 'sc-%s-ok\\n' evloop\r";
    let write_id = control.send(
        "com.superlogical.terminal.write",
        json!({"session_id": sid, "block_id": bid, "args": {"data": line}}),
    )?;

    let mut state = State {
        control,
        splitter,
        output: Vec::new(),
        write_id,
        answered: false,
        seen: false,
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while !(state.answered && state.seen) {
        if Instant::now() > deadline {
            return Err(format!("answered: {}, seen: {}", state.answered, state.seen).into());
        }
        event_loop.dispatch(Duration::from_millis(100), &mut state)?;
    }
    println!("output: saw sc-evloop-ok in {} bytes", state.output.len());
    Ok(())
}
