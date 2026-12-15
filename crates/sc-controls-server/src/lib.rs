//! A tool's side of its socket. A tool is one process per user: it
//! publishes its model, every client that has subscribed gets it, and what
//! any of them picks comes back as a call on the [`Tool`].

#![forbid(unsafe_code)]

#[cfg(feature = "dbus")]
pub mod bus;

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use sc_controls_model::protocol::{self, Call, Code, Error, Reply, LINE};
use sc_controls_model::{manifest, Message, SecretString, Session};
use serde::Serialize;
use serde_json::Value;
use zeroize::Zeroize;

/// A client that doesn't read is given this long before it is dropped.
const STUCK: Duration = Duration::from_secs(2);

/// What a tool does with what its clients pick. Each is the news that
/// something was asked; how it went shows in the next model.
pub trait Tool: Send + Sync + 'static {
    /// A key or click. `row` is `None` for a verb whose scope is the drawer.
    fn act(&self, row: Option<&str>, verb: &str);
    /// The open prompt, submitted.
    fn answer(&self, row: &str, text: SecretString);
    /// The open prompt or confirmation, dismissed.
    fn cancel(&self, row: &str);
    /// A slider dragged to `level`. Shells send these as often as every
    /// 50 ms while a finger moves, so a tool takes the latest and drops any
    /// it hasn't got to.
    fn set(&self, _row: &str, _level: f32) {}
    /// Some client is showing the drawer, or none is any more.
    fn visible(&self, _open: bool) {}
    /// The Rex sessions a shell has attached, the last a shell said; `None`
    /// once that shell has gone.
    fn sessions(&self, _sessions: Option<Vec<Session>>) {}
}

struct Client {
    key: u64,
    /// Whole lines only, under the lock.
    out: Arc<Mutex<UnixStream>>,
    subscribed: bool,
    visible: bool,
}

#[derive(Default)]
struct State {
    /// The model's line, once the tool has published one.
    model: Option<String>,
    /// The ids in it, for telling a client what it got wrong.
    rows: HashSet<String>,
    verbs: HashSet<String>,
    clients: Vec<Client>,
    next: u64,
    /// The client whose sessions the tool was last told.
    told: Option<u64>,
}

#[derive(Default)]
struct Shared(Mutex<State>);

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// False when the client has gone, or will not read.
fn write(out: &Mutex<UnixStream>, line: &str) -> bool {
    let mut out = out.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let sent = out
        .write_all(line.as_bytes())
        .and_then(|_| out.write_all(b"\n"));
    if sent.is_err() {
        // Its reader sees the end and tidies up.
        let _ = out.shutdown(std::net::Shutdown::Both);
    }
    sent.is_ok()
}

/// Every `key` in the objects reached by following `lists` down the model.
fn ids(model: &Value, lists: &[&str], key: &str) -> HashSet<String> {
    let mut found = vec![model];
    for list in lists {
        found = found
            .into_iter()
            .filter_map(|value| value.get(list)?.as_array())
            .flatten()
            .collect();
    }
    let id = |value: &Value| value.get(key)?.as_str().map(String::from);
    found.into_iter().filter_map(id).collect()
}

/// The tool's way to say what its model is now.
#[derive(Clone)]
pub struct Publisher(Arc<Shared>);

impl Publisher {
    /// Sends every subscribed client the whole model: `None` with nothing
    /// to control.
    pub fn publish<M: Serialize>(&self, model: Option<&M>) {
        let model = serde_json::to_value(model).unwrap_or(Value::Null);
        let mut state = self.0.state();
        state.rows = ids(&model, &["sections", "rows"], "id");
        state.verbs = ids(&model, &["verbs"], "id");
        let line = Reply::Model(model).line();
        for client in state.clients.iter().filter(|c| c.subscribed) {
            write(&client.out, &line);
        }
        state.model = Some(line);
    }
}

pub struct Server {
    listener: UnixListener,
    id: String,
    shared: Arc<Shared>,
}

impl Server {
    /// The socket for the tool `id`: the one systemd started it for, or
    /// else `socket` in the runtime directory, bound here for you alone.
    pub fn listen(id: &str, socket: &str) -> std::io::Result<Server> {
        let handed = listenfd::ListenFd::from_env().take_unix_listener(0)?;
        match handed {
            Some(listener) => Ok(Server::on(id, listener)),
            None => Server::bind(id, &manifest::socket_dir().join(socket)),
        }
    }

    /// Binds `path`, in a directory and with a socket only you can use. A
    /// socket nobody answers on is a leftover, and goes.
    pub fn bind(id: &str, path: &Path) -> std::io::Result<Server> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        if path.exists() {
            if UnixStream::connect(path).is_ok() {
                return Err(std::io::Error::from(std::io::ErrorKind::AddrInUse));
            }
            std::fs::remove_file(path)?;
        }
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(Server::on(id, listener))
    }

    fn on(id: &str, listener: UnixListener) -> Server {
        Server {
            listener,
            id: id.into(),
            shared: Arc::default(),
        }
    }

    pub fn publisher(&self) -> Publisher {
        Publisher(Arc::clone(&self.shared))
    }

    /// Answers clients for as long as the tool runs.
    pub fn serve(self, tool: impl Tool) -> std::io::Result<()> {
        let tool = Arc::new(tool);
        for stream in self.listener.incoming() {
            let stream = stream?;
            let (shared, tool, id) = (Arc::clone(&self.shared), Arc::clone(&tool), self.id.clone());
            thread::spawn(move || connection(stream, &id, &shared, &*tool));
        }
        Ok(())
    }
}

/// The whole service: `start` is handed the way to publish and hands back
/// the tool, which is served on [`Server::listen`]'s socket until it ends.
pub fn run<T: Tool>(id: &str, socket: &str, start: impl FnOnce(Publisher) -> T) -> ExitCode {
    let served = Server::listen(id, socket).and_then(|server| {
        let tool = start(server.publisher());
        server.serve(tool)
    });
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{id}: {e}");
            ExitCode::FAILURE
        }
    }
}

/// One client, until it goes.
fn connection(stream: UnixStream, id: &str, shared: &Shared, tool: &dyn Tool) {
    let _ = stream.set_write_timeout(Some(STUCK));
    let Ok(out) = stream.try_clone() else {
        return;
    };
    let out = Arc::new(Mutex::new(out));
    let key = {
        let mut state = shared.state();
        state.next += 1;
        let key = state.next;
        state.clients.push(Client {
            key,
            out: Arc::clone(&out),
            subscribed: false,
            visible: false,
        });
        key
    };

    let mut input = BufReader::new(stream);
    let mut line = Vec::new();
    loop {
        line.zeroize();
        line.clear();
        let read = (&mut input).take(LINE).read_until(b'\n', &mut line);
        if !read.is_ok_and(|read| read > 0) {
            break;
        }
        // Too long to be a call: no reading on from the middle of one.
        if !line.ends_with(b"\n") && line.len() as u64 == LINE {
            break;
        }
        let text = String::from_utf8_lossy(&line);
        let (reply, model) = match Call::parse(text.trim()) {
            Ok((call_id, call)) => match answer(call, key, id, shared, tool) {
                Ok((value, model)) => (Reply::Ok { id: call_id, value }, model),
                Err(error) => {
                    let id = Some(call_id);
                    (Reply::Error { id, error }, None)
                }
            },
            Err((id, error)) => (Reply::Error { id, error }, None),
        };
        if let std::borrow::Cow::Owned(mut copy) = text {
            copy.zeroize();
        }
        // A new subscriber is told where things stand, after its reply.
        let sent = write(&out, &reply.line()) && model.is_none_or(|model| write(&out, &model));
        if !sent {
            break;
        }
    }
    line.zeroize();

    let (was_last, told) = {
        let mut state = shared.state();
        let shown = state.clients.iter().any(|c| c.key == key && c.visible);
        state.clients.retain(|c| c.key != key);
        let told = state.told == Some(key);
        if told {
            state.told = None;
        }
        (shown && !state.clients.iter().any(|c| c.visible), told)
    };
    if was_last {
        tool.visible(false);
    }
    if told {
        tool.sessions(None);
    }
}

/// A call's result, and for a new subscriber the model's line to follow it.
fn answer(
    call: Call,
    key: u64,
    id: &str,
    shared: &Shared,
    tool: &dyn Tool,
) -> Result<(Value, Option<String>), Error> {
    let done = Ok((Value::Null, None));
    match call {
        Call::Describe => Ok((protocol::describe(id), None)),
        Call::Subscribe => {
            let mut state = shared.state();
            if let Some(client) = state.clients.iter_mut().find(|c| c.key == key) {
                client.subscribed = true;
            }
            Ok((Value::Null, state.model.clone()))
        }
        Call::Visible { open } => {
            let (before, after) = {
                let mut state = shared.state();
                let before = state.clients.iter().any(|c| c.visible);
                if let Some(client) = state.clients.iter_mut().find(|c| c.key == key) {
                    client.visible = open;
                }
                (before, state.clients.iter().any(|c| c.visible))
            };
            if before != after {
                tool.visible(after);
            }
            done
        }
        Call::Sessions(sessions) => {
            shared.state().told = Some(key);
            tool.sessions(Some(sessions));
            done
        }
        Call::Message(Message::Act { row, verb }) => {
            {
                let state = shared.state();
                if let Some(row) = row.as_ref().filter(|row| !state.rows.contains(*row)) {
                    return Err(Error::new(Code::UnknownRow, format!("no row {row:?}")));
                }
                if !state.verbs.contains(&verb) {
                    return Err(Error::bad_request(format!("no verb {verb:?}")));
                }
            }
            tool.act(row.as_deref(), &verb);
            done
        }
        Call::Message(Message::Answer { row, text }) => {
            tool.answer(&row, text);
            done
        }
        Call::Message(Message::Cancel { row }) => {
            tool.cancel(&row);
            done
        }
        Call::Message(Message::Set { row, level }) => {
            if !shared.state().rows.contains(&row) {
                return Err(Error::new(Code::UnknownRow, format!("no row {row:?}")));
            }
            tool.set(&row, level);
            done
        }
    }
}
