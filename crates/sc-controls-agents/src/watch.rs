//! The tool, running: a thread that follows each Rex server wanted, what
//! the shell says, and the model out.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use sc_controls_model::{SecretString, Session};
use sc_rex::proto::Incoming;
use sc_rex::{Control, Error, Hangup, Link};
use serde_json::{json, Value};

use crate::tool::{Block, Record, Snapshot, Tool};
use crate::{Model, APPS};

/// What a server's client list calls this program.
const NAME: &str = "sc-controls-agents";
const TERMINAL: &str = "com.superlogical.terminal";
/// A read waits this long before a ping; a few such silences and it is gone.
const WAIT: Duration = Duration::from_secs(10);
const SILENCES: u32 = 3;
/// A server that isn't there is looked for this often.
const RETRY: Duration = Duration::from_secs(2);

enum Input {
    Up(String, Snapshot),
    Down(String),
    Status {
        server: String,
        session: String,
        block: String,
        id: String,
        record: Record,
    },
    Removed {
        server: String,
        block: String,
        ids: Vec<String>,
    },
    Title {
        server: String,
        session: String,
        block: String,
        title: String,
    },
    Closed {
        server: String,
        block: String,
    },
    Ended {
        server: String,
        session: String,
    },
    Sessions(Option<Vec<Session>>),
    Stop,
}

/// A running tool. Dropping it stops it.
pub struct Handle {
    tool: Sender<Input>,
}

impl sc_controls_server::Tool for Handle {
    /// Its one verb is the shell's: going to an agent's terminal.
    fn act(&self, _row: Option<&str>, _verb: &str) {}

    fn answer(&self, _row: &str, _text: SecretString) {}

    fn cancel(&self, _row: &str) {}

    /// The sessions a shell has attached, or `None` once it has gone.
    fn sessions(&self, sessions: Option<Vec<Session>>) {
        let _ = self.tool.send(Input::Sessions(sessions));
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.tool.send(Input::Stop);
    }
}

/// A thread following one server.
struct Follow {
    stop: Arc<AtomicBool>,
    hangup: Arc<Mutex<Option<Hangup>>>,
}

impl Drop for Follow {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let hangup = self.hangup.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(hangup) = hangup.as_ref() {
            hangup.hang_up();
        }
    }
}

/// Calls `send` with the model now and whenever it changes, from a thread
/// of its own.
pub fn watch(send: impl Fn(Model) + Send + 'static) -> Handle {
    let (tool, inputs) = mpsc::channel();
    let news = tool.clone();
    thread::spawn(move || {
        let local = sc_rex::local_socket().unwrap_or_else(|| "/tmp/rex/server.sock".into());
        let mut tool = Tool::new(&local.to_string_lossy());
        let mut following: BTreeMap<String, Follow> = BTreeMap::new();
        loop {
            let wanted = tool.servers();
            following.retain(|server, _| wanted.contains(server));
            tool.keep(&wanted);
            for server in wanted {
                following
                    .entry(server.clone())
                    .or_insert_with(|| follow(server, news.clone()));
            }
            if let Some(model) = tool.news() {
                send(model);
            }
            match inputs.recv() {
                Ok(Input::Stop) | Err(_) => return,
                Ok(Input::Up(server, known)) => tool.up(&server, known),
                Ok(Input::Down(server)) => tool.down(&server),
                Ok(Input::Status {
                    server,
                    session,
                    block,
                    id,
                    record,
                }) => tool.status(&server, &session, &block, &id, record),
                Ok(Input::Removed { server, block, ids }) => tool.removed(&server, &block, &ids),
                Ok(Input::Title {
                    server,
                    session,
                    block,
                    title,
                }) => tool.title(&server, &session, &block, &title),
                Ok(Input::Closed { server, block }) => tool.closed(&server, &block),
                Ok(Input::Ended { server, session }) => tool.ended(&server, &session),
                Ok(Input::Sessions(sessions)) => tool.sessions(sessions),
            }
        }
    });
    Handle { tool }
}

fn follow(server: String, news: Sender<Input>) -> Follow {
    let stop = Arc::new(AtomicBool::new(false));
    let hangup = Arc::new(Mutex::new(None));
    let (stopped, slot) = (Arc::clone(&stop), Arc::clone(&hangup));
    thread::spawn(move || {
        while !stopped.load(Ordering::Relaxed) {
            let _ = listen(&server, &news, &stopped, &slot);
            if stopped.load(Ordering::Relaxed) || news.send(Input::Down(server.clone())).is_err() {
                return;
            }
            thread::sleep(RETRY);
        }
    });
    Follow { stop, hangup }
}

fn record(v: &Value) -> Record {
    let text = |key: &str| v[key].as_str().map(String::from);
    let at = v["updated_at"].as_str().and_then(|at| {
        let at = chrono::DateTime::parse_from_rfc3339(at).ok()?;
        u64::try_from(at.timestamp()).ok()
    });
    Record {
        state: text("state").unwrap_or_else(|| "idle".into()),
        kind: text("kind"),
        msg: text("msg"),
        title: text("title"),
        app: text("app").or_else(|| text("effective_app")),
        progress: v["progress"].as_u64(),
        at: at.unwrap_or(0),
    }
}

fn is_agent(records: &BTreeMap<String, Record>) -> bool {
    let root = records.get("").and_then(|r| r.app.as_deref());
    root.is_some_and(|app| APPS.contains(&app))
}

/// One connection to `server`, for as long as it lasts.
fn listen(
    server: &str,
    news: &Sender<Input>,
    stop: &AtomicBool,
    slot: &Mutex<Option<Hangup>>,
) -> Result<(), Error> {
    let link = sc_rex::connect(server).map_err(Error::Io)?;
    link.set_timeout(Some(WAIT)).map_err(Error::Io)?;
    let hangup = link.hangup().map_err(Error::Io)?;
    let mut rex = Control::open(link, NAME, None)?;
    // A call is answered, however long the wait: only `next` is timed.
    rex.get_ref().set_timeout(None).map_err(Error::Io)?;
    *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(hangup);
    if stop.load(Ordering::Relaxed) {
        return Ok(());
    }
    rex.call("session.attach_all", json!({"event_scope": "all"}))?;
    let (known, mut read_at) = read(&mut rex)?;
    let mut titled: HashSet<String> = known.blocks.keys().cloned().collect();
    let say = |input| {
        news.send(input)
            .map_err(|_| Error::Protocol("stopped".into()))
    };
    say(Input::Up(server.into(), known))?;

    let mut silences = 0;
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let (seq, event) = match next(&mut rex)? {
            Some(event) => event,
            None if silences < SILENCES => {
                silences += 1;
                rex.ping()?;
                continue;
            }
            None => return Err(Error::Io(io::ErrorKind::TimedOut.into())),
        };
        silences = 0;
        let kind = event["type"].as_str().unwrap_or_default();
        let fields = &event["payload"];
        match kind {
            "session_destroyed" => say(Input::Ended {
                server: server.into(),
                session: fields["session_id"].as_str().unwrap_or_default().into(),
            })?,
            // Who is attached where: read again.
            "session_created" | "client_joined" | "client_left" | "client_changed" => {
                let (known, at) = read(&mut rex)?;
                titled = known.blocks.keys().cloned().collect();
                read_at = at;
                say(Input::Up(server.into(), known))?;
            }
            "session_event" => {
                let session = fields["session_id"].as_str().unwrap_or_default();
                let inner = &fields["event"];
                let what = &inner["payload"];
                let block = what["block_id"].as_str().unwrap_or_default();
                match inner["type"].as_str().unwrap_or_default() {
                    "block_closed" => {
                        titled.remove(block);
                        say(Input::Closed {
                            server: server.into(),
                            block: block.into(),
                        })?;
                    }
                    "session_destroyed" => say(Input::Ended {
                        server: server.into(),
                        session: session.into(),
                    })?,
                    "block_event" if what["creator_name"] == TERMINAL => {
                        // Already in what was read.
                        if read_at.get(block).is_some_and(|at| seq <= *at) {
                            continue;
                        }
                        let fields = &what["payload"];
                        match what["name"].as_str().unwrap_or_default() {
                            "program_status_changed" => {
                                let record = record(&fields["record"]);
                                let id = fields["id"].as_str().unwrap_or_default();
                                let agent = id.is_empty()
                                    && record.app.as_deref().is_some_and(|a| APPS.contains(&a));
                                if agent && titled.insert(block.into()) {
                                    if let Some(title) = title(&mut rex, session, block) {
                                        say(Input::Title {
                                            server: server.into(),
                                            session: session.into(),
                                            block: block.into(),
                                            title,
                                        })?;
                                    }
                                }
                                say(Input::Status {
                                    server: server.into(),
                                    session: session.into(),
                                    block: block.into(),
                                    id: id.into(),
                                    record,
                                })?;
                            }
                            "program_status_removed" => say(Input::Removed {
                                server: server.into(),
                                block: block.into(),
                                ids: fields["ids"]
                                    .as_array()
                                    .into_iter()
                                    .flatten()
                                    .filter_map(|id| id.as_str().map(String::from))
                                    .collect(),
                            })?,
                            "title_changed" => say(Input::Title {
                                server: server.into(),
                                session: session.into(),
                                block: block.into(),
                                title: fields["title"].as_str().unwrap_or_default().into(),
                            })?,
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// The next event and its `seq`, or `None` when [`WAIT`] passed with nothing.
fn next(rex: &mut Control<Link>) -> Result<Option<(u64, Value)>, Error> {
    rex.get_ref().set_timeout(Some(WAIT)).map_err(Error::Io)?;
    let event = loop {
        match rex.poll() {
            Ok(Some(Incoming::Event { seq, payload })) => break Ok(Some((seq, payload))),
            Ok(Some(_)) => {}
            Ok(None) => break Ok(None),
            Err(e) => break Err(e),
        }
    };
    rex.get_ref().set_timeout(None).map_err(Error::Io)?;
    event
}

/// A block's own method: `com.superlogical.terminal.title` and such.
fn on_block(
    rex: &mut Control<Link>,
    session: &str,
    block: &str,
    method: &str,
) -> Result<(Value, u64), Error> {
    let payload = json!({"session_id": session, "block_id": block, "args": {}});
    rex.call(method, payload)
}

fn title(rex: &mut Control<Link>, session: &str, block: &str) -> Option<String> {
    let method = "com.superlogical.terminal.title";
    let (said, _) = on_block(rex, session, block, method).ok()?;
    said["title"].as_str().map(String::from)
}

/// Every session and terminal on the server, and for each terminal the
/// `seq` its records were read at: events up to it are already in them.
fn read(rex: &mut Control<Link>) -> Result<(Snapshot, HashMap<String, u64>), Error> {
    let mut known = Snapshot::default();
    let mut read_at = HashMap::new();
    let (list, _) = rex.call("session.list", json!({}))?;
    for session in list["sessions"].as_array().into_iter().flatten() {
        let Some(id) = session["session_id"].as_str() else {
            continue;
        };
        let label = session["label"].as_str().unwrap_or_default();
        let ask = json!({"session_id": id});
        let attached = match rex.call("session.list_clients", ask.clone()) {
            Ok((clients, _)) => clients["clients"].as_array().is_some_and(|c| !c.is_empty()),
            Err(Error::Rpc(_)) => continue,
            Err(e) => return Err(e),
        };
        known.sessions.insert(id.into(), (label.into(), attached));
        let blocks = match rex.call("session.list_blocks", ask) {
            Ok((blocks, _)) => blocks,
            Err(Error::Rpc(_)) => continue,
            Err(e) => return Err(e),
        };
        let terminals = blocks["blocks"].as_array().into_iter().flatten();
        for block in terminals.filter(|b| b["creator_name"] == TERMINAL) {
            let Some(block) = block["block_id"].as_str() else {
                continue;
            };
            let method = "com.superlogical.terminal.program_status";
            let (status, seq) = match on_block(rex, id, block, method) {
                Ok(said) => said,
                Err(Error::Rpc(_)) => continue,
                Err(e) => return Err(e),
            };
            let records: BTreeMap<String, Record> = status["records"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|r| (r["id"].as_str().unwrap_or_default().into(), record(r)))
                .collect();
            read_at.insert(block.to_string(), seq);
            if !is_agent(&records) {
                continue;
            }
            let title = title(rex, id, block);
            known.blocks.insert(
                block.into(),
                Block {
                    session: id.into(),
                    title,
                    records,
                },
            );
        }
    }
    Ok((known, read_at))
}
