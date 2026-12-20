//! A client of a tool's socket: a shell's drawer, the terminal's, a command
//! line or a script. It is sent the tool's model and says what was picked;
//! it knows nothing of what the tool is for.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use sc_controls_model::protocol::{self, Call, Error, Reply, LINE};
use sc_controls_model::{Message, Session};
use serde_json::Value;

/// A drawer whose icon is whatever JSON its tool gave it: only a shell
/// that knows the tool could say more.
pub type Model = sc_controls_model::Model<Value>;

/// A tool answers a call in well under this.
const ANSWER: Duration = Duration::from_secs(5);

/// News from the tool.
#[derive(Debug, PartialEq)]
pub enum Event {
    /// The whole model; `None` with nothing to control.
    Model(Option<Box<Model>>),
    /// The socket has gone, and why. Nothing follows.
    Gone(String),
}

/// Why a call has no answer.
#[derive(Debug, PartialEq, Eq)]
pub enum CallError {
    /// The tool said no.
    Tool(Error),
    /// The tool went, or never answered.
    Gone,
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Tool(error) => error.fmt(f),
            CallError::Gone => f.write_str("the tool has gone"),
        }
    }
}

type Waiting = Arc<Mutex<HashMap<u64, Sender<Result<Value, Error>>>>>;

pub struct Client {
    out: Mutex<UnixStream>,
    next: AtomicU64,
    waiting: Waiting,
}

/// Connects to the tool listening at `path` and subscribes: `on` is called
/// with its model now and whenever it changes, from a thread of its own,
/// and once more when the socket goes.
pub fn connect(path: &Path, on: impl Fn(Event) + Send + 'static) -> std::io::Result<Client> {
    let stream = UnixStream::connect(path)?;
    let input = stream.try_clone()?;
    let waiting = Waiting::default();
    let answers = Arc::clone(&waiting);
    thread::spawn(move || {
        let reason = read(input, &answers, &on);
        // Whoever is still waiting has their answer: none.
        answers.lock().unwrap_or_else(|p| p.into_inner()).clear();
        on(Event::Gone(reason));
    });
    let client = Client {
        out: Mutex::new(stream),
        next: AtomicU64::new(1),
        waiting,
    };
    client.write(&Call::Subscribe)?;
    Ok(client)
}

/// Reads the tool's lines until there are no more, and says why.
fn read(input: UnixStream, waiting: &Waiting, on: &dyn Fn(Event)) -> String {
    let mut input = BufReader::new(input);
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut input).take(LINE).read_until(b'\n', &mut line) {
            Ok(0) => return "the tool closed its socket".into(),
            Ok(_) => {}
            Err(e) => return e.to_string(),
        }
        if !line.ends_with(b"\n") && line.len() as u64 == LINE {
            return "the tool sent a line too long to be a model".into();
        }
        let Some(reply) = std::str::from_utf8(&line).ok().and_then(Reply::parse) else {
            continue;
        };
        let answer = |id: u64, result| {
            let waiter = waiting
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&id);
            if let Some(waiter) = waiter {
                let _ = waiter.send(result);
            }
        };
        match reply {
            Reply::Ok { id, value } => answer(id, Ok(value)),
            Reply::Error {
                id: Some(id),
                error,
            } => answer(id, Err(error)),
            Reply::Error { id: None, .. } => {}
            Reply::Results { .. } => {}
            // What isn't a model is not news.
            Reply::Model(model) => {
                if let Ok(model) = serde_json::from_value::<Option<Box<Model>>>(model) {
                    on(Event::Model(model));
                }
            }
        }
    }
}

impl Client {
    fn write(&self, call: &Call) -> std::io::Result<u64> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let line = protocol::request(id, call);
        let mut out = self.out.lock().unwrap_or_else(|p| p.into_inner());
        out.write_all(line.as_bytes())?;
        out.write_all(b"\n")?;
        Ok(id)
    }

    /// Asks, and waits for the answer.
    pub fn call(&self, call: &Call) -> Result<Value, CallError> {
        let (answer, answered) = mpsc::channel();
        let id = {
            // Held across the write, so the answer can't come before
            // anyone is waiting for it.
            let mut waiting = self.waiting.lock().unwrap_or_else(|p| p.into_inner());
            let id = self.write(call).map_err(|_| CallError::Gone)?;
            waiting.insert(id, answer);
            id
        };
        match answered.recv_timeout(ANSWER) {
            Ok(result) => result.map_err(CallError::Tool),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                self.waiting
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&id);
                Err(CallError::Gone)
            }
        }
    }

    /// Says what was picked, and waits to hear that it was taken.
    pub fn tell(&self, message: Message) -> Result<(), CallError> {
        self.call(&Call::Message(message)).map(|_| ())
    }

    /// Says what was picked without waiting: how it went shows in the next
    /// model. A shell must not hold a frame for a tool.
    pub fn send(&self, message: Message) {
        let _ = self.write(&Call::Message(message));
    }

    /// This client is showing the drawer, or no longer is.
    pub fn visible(&self, open: bool) {
        let _ = self.write(&Call::Visible { open });
    }

    /// The Rex sessions this shell has attached, for a tool that looks
    /// inside them. The tool forgets them when this client goes, and goes
    /// by them until then unless another client has said since.
    pub fn sessions(&self, sessions: Vec<Session>) {
        let _ = self.write(&Call::Sessions(sessions));
    }

    /// [`Client::visible`], waited for. A tool that doesn't keep its rows
    /// up while nobody looks answers once they are, so the model in hand
    /// when this comes back is one to show.
    pub fn show(&self, open: bool) -> Result<(), CallError> {
        self.call(&Call::Visible { open }).map(|_| ())
    }

    /// The tool's id, the protocol's version and its methods.
    pub fn describe(&self) -> Result<Value, CallError> {
        self.call(&Call::Describe)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let out = self.out.lock().unwrap_or_else(|p| p.into_inner());
        let _ = out.shutdown(std::net::Shutdown::Both);
    }
}
