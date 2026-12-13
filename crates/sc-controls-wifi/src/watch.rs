//! The tool, running: NetworkManager's news and a shell's messages in, the
//! model out.

use std::collections::VecDeque;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use sc_controls_model::SecretString;

use crate::agent::{self, Reply};
use crate::nm::{Nm, Refusal};
use crate::tool::{Call, Event, Tool};
use crate::Model;

/// Bursts of signals are gathered this long before a read.
const SETTLE: Duration = Duration::from_millis(50);
/// A change in strength alone is read at most this often.
const FAINTER: Duration = Duration::from_secs(2);
/// Read again regardless, in case a signal went missing.
const REREAD: Duration = Duration::from_secs(60);

/// What wakes the tool.
pub(crate) enum Input {
    /// Something NetworkManager says has changed.
    Changed,
    /// An access point's strength, and nothing else.
    Fainter,
    /// A saved profile was edited.
    Edited,
    /// A scan finished.
    Scanned,
    /// The device at this path failed.
    Failed {
        device: String,
        reason: u32,
    },
    /// The device at this path needs secrets.
    NeedAuth {
        device: String,
        reason: u32,
    },
    /// NetworkManager asks for this network's password.
    Secrets(Vec<u8>),
    /// And no longer does.
    Withdrawn,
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

    /// The open prompt, submitted.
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
/// its own: `None` while there is no Wi-Fi device, or no NetworkManager.
pub fn watch(send: impl Fn(Option<Model>) + Send + 'static) -> Handle {
    let (tool, inputs) = mpsc::channel();
    let (replies, asked) = mpsc::channel();
    let news = tool.clone();
    thread::spawn(move || agent::run(news, asked));
    thread::spawn(move || {
        let start = Instant::now();
        let now = || start.elapsed().as_millis() as u64;
        let mut nm = Nm::new().ok();
        let mut tool = Tool::default();
        let mut sent: Option<Option<Model>> = None;
        // When NetworkManager is next read, and when it last was.
        let mut due = Some(Instant::now());
        let mut read_at = Instant::now();
        let mut scanned = false;
        let soon = |due: Option<Instant>, at: Instant| Some(due.map_or(at, |due| due.min(at)));
        loop {
            let mut calls = VecDeque::new();
            if due.is_some_and(|at| Instant::now() >= at) {
                due = None;
                read_at = Instant::now();
                let snapshot = nm.as_mut().and_then(Nm::read);
                calls.extend(tool.snapshot(snapshot, now()));
                // Only now are the networks a scan found in the list.
                if std::mem::take(&mut scanned) {
                    calls.extend(tool.event(Event::Scanned, now()));
                }
            }
            if carry_out(calls, &mut nm, &mut tool, &replies, now()) {
                due = soon(due, Instant::now() + SETTLE);
            }
            tool.tick(now());
            let model = tool.model();
            if sent.as_ref() != Some(&model) {
                send(model.clone());
                sent = Some(model);
            }

            let reread = read_at + REREAD;
            let lapse = tool.deadline().map(|at| start + Duration::from_millis(at));
            let wake = [due, lapse]
                .into_iter()
                .flatten()
                .fold(reread, Instant::min);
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
                Ok(Input::Edited) => {
                    if let Some(nm) = &mut nm {
                        nm.forget_profiles();
                    }
                    due = soon(due, settled);
                    Vec::new()
                }
                Ok(Input::Scanned) => {
                    scanned = true;
                    due = soon(due, settled);
                    Vec::new()
                }
                Ok(Input::Failed { device, reason }) => {
                    due = soon(due, settled);
                    match nm.as_ref().and_then(Nm::device) == Some(device.as_str()) {
                        true => tool.event(Event::Failed { reason }, now()),
                        false => Vec::new(),
                    }
                }
                Ok(Input::NeedAuth { device, reason }) => {
                    match nm.as_ref().and_then(Nm::device) == Some(device.as_str()) {
                        true => tool.event(Event::NeedAuth { reason }, now()),
                        false => Vec::new(),
                    }
                }
                Ok(Input::Secrets(ssid)) => tool.event(Event::SecretsWanted { ssid }, now()),
                Ok(Input::Withdrawn) => tool.event(Event::SecretsWithdrawn, now()),
                Ok(Input::Act { row, verb }) => tool.act(row.as_deref(), &verb, now()),
                Ok(Input::Answer { row, text }) => tool.answer(&row, text, now()),
                Ok(Input::Cancel { row }) => tool.cancel(&row, now()),
                Ok(Input::Visible(open)) => tool.visible(open, now()),
            };
            if carry_out(calls.into(), &mut nm, &mut tool, &replies, now()) {
                due = soon(due, Instant::now() + SETTLE);
            }
        }
    });
    Handle { tool }
}

/// Makes `calls`, and those their refusals bring. True when NetworkManager
/// was asked for something, and so is worth reading again.
fn carry_out(
    mut calls: VecDeque<Call>,
    nm: &mut Option<Nm>,
    tool: &mut Tool,
    replies: &Sender<Reply>,
    now: u64,
) -> bool {
    let mut asked = false;
    while let Some(call) = calls.pop_front() {
        let refused = match call {
            // The agent's answer goes back the way the question came.
            Call::Secrets { psk, .. } => {
                let _ = replies.send(psk.map_or(Reply::UserCanceled, Reply::Psk));
                continue;
            }
            ref call => match nm {
                Some(nm) => nm.call(call).err(),
                None => Some(Refusal::Failed),
            },
        };
        asked = true;
        let event = match (refused, &call) {
            (None, _) => None,
            (Some(Refusal::Denied), _) => Some(Event::Denied),
            // A scan refused is a scan over: one was just run.
            (Some(Refusal::Failed), Call::Scan) => Some(Event::Scanned),
            (Some(Refusal::Failed), Call::Activate { .. } | Call::Join { .. }) => {
                Some(Event::Failed { reason: 0 })
            }
            (Some(Refusal::Failed), _) => None,
        };
        if let Some(event) = event {
            calls.extend(tool.event(event, now));
        }
    }
    asked
}
