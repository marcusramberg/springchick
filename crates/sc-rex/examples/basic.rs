//! Live check against a running Rex server: make a session, stream its
//! terminal, type into it, drop and resume the stream, clean up.
//!
//!     cargo run -p sc-rex --example basic [SOCKET]

use std::error::Error;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use sc_rex::proto::{self, terminal};
use sc_rex::term::{Item, Splitter};
use sc_rex::{Control, Data};
use serde_json::json;

fn main() -> Result<(), Box<dyn Error>> {
    let socket = match std::env::args().nth(1) {
        Some(path) => path,
        None => format!("{}/rex/server.sock", std::env::var("XDG_RUNTIME_DIR")?),
    };
    let mut control = Control::open(UnixStream::connect(&socket)?, "sc-rex-spike", None)?;
    println!("api revision {}", control.welcome["api_revision"]);

    let (session, _) = control.call(
        "session.create",
        json!({
            "label": "sc-rex-example",
            "initial_windows": [{"layout": {"block": {"flavor": "com.superlogical.terminal.shell"}}}],
        }),
    )?;
    let sid = session["session_id"].as_str().ok_or("no session_id")?;
    let bid = session["initial_windows"][0]["block_ids"][0]
        .as_str()
        .ok_or("no block_id")?;

    let outcome = exercise(&mut control, &socket, sid, bid);
    control.call("session.destroy", json!({"session_id": sid}))?;
    outcome
}

fn exercise(
    control: &mut Control<UnixStream>,
    socket: &str,
    sid: &str,
    bid: &str,
) -> Result<(), Box<dyn Error>> {
    control.call("session.attach", json!({"session_id": sid}))?;
    let mut data = control.terminal(connect(socket)?, sid, bid)?;
    let mut splitter = Splitter::new(data.nonce());

    // printf so the needle is the program's output, not the echo of typing.
    let say = |control: &mut Control<UnixStream>, word: &str| {
        let line = format!("printf 'sc-%s-ok\\n' {word}\r");
        control.call(
            terminal::WRITE,
            proto::block(sid, bid, json!({"data": line})),
        )
    };

    say(control, "first")?;
    wait_for(&mut data, &mut splitter, "sc-first-ok")?;

    data.resume(connect(socket)?)?;
    println!("resumed");
    say(control, "second")?;
    wait_for(&mut data, &mut splitter, "sc-second-ok")?;
    Ok(())
}

fn connect(socket: &str) -> std::io::Result<UnixStream> {
    let stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    Ok(stream)
}

fn wait_for(
    data: &mut Data<UnixStream>,
    splitter: &mut Splitter,
    needle: &str,
) -> Result<(), Box<dyn Error>> {
    let mut output = Vec::new();
    while let Some(chunk) = data.recv()? {
        for item in splitter.push(&chunk) {
            match item {
                Item::Snapshot(bytes) => println!("snapshot: {} bytes", bytes.len()),
                Item::Message(msg) => println!("message: {msg}"),
                Item::Output(bytes) => output.extend(bytes),
            }
        }
        if String::from_utf8_lossy(&output).contains(needle) {
            println!("output: saw {needle} in {} bytes", output.len());
            return Ok(());
        }
    }
    Err("stream ended early".into())
}
