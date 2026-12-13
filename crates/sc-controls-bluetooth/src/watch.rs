//! The tool, running: BlueZ's news, its agent's questions and a shell's
//! messages in, the model out.

use std::collections::VecDeque;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use sc_controls_model::SecretString;

use crate::agent::{self, Answer};
use crate::bluez::{self, Bluez};
use crate::notify::Notifier;
use crate::tool::{Ask, Call, Event, Failure, Op, Tool};
use crate::Model;

/// Bursts of signals are gathered this long before a read.
const SETTLE: Duration = Duration::from_millis(50);
/// A change in signal strength or a battery's level alone is read at most
/// this often.
const FAINTER: Duration = Duration::from_secs(2);
/// Read again regardless, in case a signal went missing.
const REREAD: Duration = Duration::from_secs(60);

/// What wakes the tool.
pub(crate) enum Input {
    /// Something BlueZ says has changed.
    Changed,
    /// A device's signal strength or battery, and nothing else.
    Fainter,
    /// The agent is asked something.
    Asked(Ask),
    /// And no longer is.
    Withdrawn,
    /// A device that isn't trusted asks for a service.
    Service(String),
    /// A long call came back.
    Done {
        op: Op,
        device: String,
        result: Result<(), Failure>,
    },
    Act {
        row: Option<String>,
        verb: String,
    },
    Answer {
        row: String,
        text: SecretString,
    },
    Cancel {
        row: String,
    },
    /// A drawer somewhere is on show, or none is any more.
    Visible(bool),
    Stop,
}

/// A running tool. Dropping it stops it.
pub struct Handle {
    tool: Sender<Input>,
}

impl Handle {
    /// A key or click. `row` is `None` for a verb whose scope is the drawer.
    pub fn act(&self, row: Option<&str>, verb: &str) {
        let _ = self.tool.send(Input::Act {
            row: row.map(Into::into),
            verb: verb.into(),
        });
    }

    /// The open prompt, answered. A comparison's answer is empty.
    pub fn answer(&self, row: &str, text: SecretString) {
        let _ = self.tool.send(Input::Answer {
            row: row.into(),
            text,
        });
    }

    /// The open prompt or confirmation, dismissed.
    pub fn cancel(&self, row: &str) {
        let _ = self.tool.send(Input::Cancel { row: row.into() });
    }

    /// A drawer somewhere is on show, or none is any more.
    pub fn visible(&self, open: bool) {
        let _ = self.tool.send(Input::Visible(open));
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.tool.send(Input::Stop);
    }
}

/// Calls `send` with the model now and whenever it changes, from a thread of
/// its own. With no adapter or no bluetoothd the model is absent, and says
/// why.
pub fn watch(send: impl Fn(Model) + Send + 'static) -> Handle {
    let (tool, inputs) = mpsc::channel();
    let (replies, asked) = mpsc::channel();
    let news = tool.clone();
    thread::spawn(move || agent::run(news, asked));
    let done = tool.clone();
    thread::spawn(move || {
        let start = Instant::now();
        let now = || start.elapsed().as_millis() as u64;
        let mut out = Out {
            bluez: Bluez::new().ok(),
            notifier: Notifier::default(),
            replies,
            done,
        };
        let mut tool = Tool::default();
        let mut sent: Option<Model> = None;
        // When BlueZ is next read, and when it last was.
        let mut due = Some(Instant::now());
        let mut read_at = Instant::now();
        let soon = |due: Option<Instant>, at: Instant| Some(due.map_or(at, |due| due.min(at)));
        loop {
            let mut calls = VecDeque::new();
            if due.is_some_and(|at| Instant::now() >= at) {
                due = None;
                read_at = Instant::now();
                if out.bluez.is_none() {
                    out.bluez = Bluez::new().ok();
                }
                let read = match &mut out.bluez {
                    Some(bluez) => bluez.read(),
                    None => Some(Err(crate::Absent::Daemon)),
                };
                // A connection that has gone is let go: the next read
                // makes a new one.
                if out.bluez.as_ref().is_some_and(Bluez::dead) {
                    out.bluez = None;
                }
                // Read again soon after a slow answer; the last stands.
                match read {
                    Some(read) => calls.extend(tool.snapshot(read, now())),
                    None => due = Some(Instant::now() + FAINTER),
                }
            }
            calls.extend(tool.tick(now()));
            if out.carry(calls, &mut tool, now()) {
                due = soon(due, Instant::now() + SETTLE);
            }
            let model = tool.model();
            if sent.as_ref() != Some(&model) {
                send(model.clone());
                sent = Some(model);
            }

            let reread = read_at + REREAD;
            let next = tool.deadline().map(|at| start + Duration::from_millis(at));
            let wake = [due, next].into_iter().flatten().fold(reread, Instant::min);
            let wait = wake.saturating_duration_since(Instant::now());
            let settled = Instant::now() + SETTLE;
            let calls = match inputs.recv_timeout(wait) {
                Ok(Input::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {
                    if Instant::now() >= reread {
                        due = Some(Instant::now());
                    }
                    Vec::new()
                }
                Ok(Input::Changed) => {
                    due = soon(due, settled);
                    Vec::new()
                }
                Ok(Input::Fainter) => {
                    due = soon(due, settled.max(read_at + FAINTER));
                    Vec::new()
                }
                Ok(Input::Asked(ask)) => {
                    // The device asking may be new: read it in to name it.
                    due = soon(due, settled);
                    tool.event(Event::Asked(ask), now())
                }
                Ok(Input::Withdrawn) => tool.event(Event::Withdrawn, now()),
                Ok(Input::Service(device)) => tool.event(Event::Service(device), now()),
                Ok(Input::Done { op, device, result }) => {
                    due = soon(due, settled);
                    tool.event(Event::Done { op, device, result }, now())
                }
                Ok(Input::Act { row, verb }) => tool.act(row.as_deref(), &verb, now()),
                Ok(Input::Answer { row, text }) => tool.answer(&row, text, now()),
                Ok(Input::Cancel { row }) => tool.cancel(&row, now()),
                Ok(Input::Visible(open)) => tool.visible(open, now()),
            };
            if out.carry(calls.into(), &mut tool, now()) {
                due = soon(due, Instant::now() + SETTLE);
            }
        }
    });
    Handle { tool }
}

/// Where the tool's calls go.
struct Out {
    bluez: Option<Bluez>,
    notifier: Notifier,
    /// The answers to the agent's questions, back the way they came.
    replies: Sender<Answer>,
    /// The long calls' results, back to the tool.
    done: Sender<Input>,
}

impl Out {
    /// Makes `calls`, and those their refusals bring. True when BlueZ was
    /// asked for something, and so is worth reading again.
    fn carry(&mut self, mut calls: VecDeque<Call>, tool: &mut Tool, now: u64) -> bool {
        let mut asked = false;
        while let Some(call) = calls.pop_front() {
            let op = match &call {
                Call::Reply { .. } => {
                    if let Call::Reply { device, reply } = call {
                        let _ = self.replies.send(Answer::Reply { device, reply });
                    }
                    continue;
                }
                Call::Authorize { device, allow } => {
                    let (device, allow) = (device.clone(), *allow);
                    let _ = self.replies.send(Answer::Service { device, allow });
                    continue;
                }
                Call::Notify(notice) => {
                    self.notifier.notify(notice);
                    continue;
                }
                Call::Connect(device) => Some((Op::Connect, device)),
                Call::Disconnect(device) => Some((Op::Disconnect, device)),
                Call::Pair(device) => Some((Op::Pair, device)),
                _ => None,
            };
            asked = true;
            if let Some((op, device)) = op {
                self.start(op, device.clone());
                continue;
            }
            let refused = match &mut self.bluez {
                Some(bluez) => bluez.call(&call).err(),
                None => Some(Failure::new("org.bluez.Error.NotReady", "no bus")),
            };
            if let Some(failure) = refused {
                calls.extend(tool.event(Event::Refused(call, failure), now));
            }
        }
        asked
    }

    /// One of the long calls, on a thread of its own: its result comes back
    /// as news.
    fn start(&self, op: Op, device: String) {
        let path = self.bluez.as_ref().and_then(|b| b.path(&device));
        let done = self.done.clone();
        thread::spawn(move || {
            let result = match path {
                Some(path) => bluez::long(op, &path),
                None => Err(Failure::new("org.bluez.Error.NotReady", "no adapter")),
            };
            let _ = done.send(Input::Done { op, device, result });
        });
    }
}
