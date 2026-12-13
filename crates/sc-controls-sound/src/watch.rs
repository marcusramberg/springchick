//! The tool, running: PipeWire's news and a shell's messages in, the model
//! out. PipeWire is read through `pw-dump --monitor`, whose objects come as
//! PipeWire's registry changes, so nothing is polled. Changes go through
//! `wpctl`, which is WirePlumber's mixer-api and default-nodes-api, the
//! same paths pavucontrol's volumes and `wpctl set-default` take.

use std::collections::VecDeque;
use std::io::BufReader;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::dump::{batches, Dump};
use crate::net::snapshot;
use crate::tool::{queue, Call, Event, Tool};
use crate::Model;

/// A PipeWire that has stopped, or never started, is looked for this often.
const RETRY: Duration = Duration::from_secs(2);
/// pw-dump's arrays come in bursts as a device appears: gathered this long
/// before the drawer is made again.
const SETTLE: Duration = Duration::from_millis(15);
/// And all it says at the start, this long.
const FIRST: Duration = Duration::from_millis(150);
/// A `wpctl` that hasn't finished by then never will.
const WPCTL: Duration = Duration::from_secs(2);

/// Why there is no pw-dump to read.
enum Gone {
    /// PipeWire isn't running, or has stopped.
    Stopped,
    /// pw-dump isn't installed.
    Missing,
}

/// What wakes the tool.
enum Input {
    /// One of pw-dump's arrays; `fresh` for the first from a new pw-dump,
    /// which has all there is.
    Batch {
        fresh: bool,
        batch: Value,
    },
    Gone(Gone),
    Act {
        row: Option<String>,
        verb: String,
    },
    Set {
        row: String,
        level: f32,
    },
    Failed(Call),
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

    /// A slider dragged to `level`. The latest wins: a level not yet set
    /// when the next comes is dropped.
    pub fn set(&self, row: &str, level: f32) {
        let _ = self.tool.send(Input::Set {
            row: row.into(),
            level,
        });
    }

    /// A drawer somewhere is on show, or none is any more. PipeWire says
    /// everything as it happens, so the model is always current and this
    /// changes nothing.
    pub fn visible(&self, _open: bool) {}
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.tool.send(Input::Stop);
    }
}

fn now() -> u64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as u64)
}

/// Reads pw-dump for as long as the tool is there to tell, starting it
/// again whenever PipeWire comes back.
fn listen(tool: &Sender<Input>) {
    loop {
        let spawned = Command::new("pw-dump")
            .args(["--monitor", "--no-colors"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let gone = match spawned {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Gone::Missing,
            Err(_) => Gone::Stopped,
            Ok(mut child) => {
                let told = child.stdout.take().is_none_or(|out| read(out, tool));
                // It ends when PipeWire does; if the tool went first, so
                // does it.
                let _ = child.kill();
                let _ = child.wait();
                if !told {
                    return;
                }
                Gone::Stopped
            }
        };
        if tool.send(Input::Gone(gone)).is_err() {
            return;
        }
        thread::sleep(RETRY);
    }
}

/// Passes on pw-dump's arrays until it ends. False when the tool has gone.
fn read(out: std::process::ChildStdout, tool: &Sender<Input>) -> bool {
    let mut fresh = true;
    batches(BufReader::new(out), |batch| {
        let told = tool.send(Input::Batch { fresh, batch }).is_ok();
        fresh = false;
        told
    })
}

/// Makes the calls to `wpctl` one after another, on a thread of its own.
/// A volume for a node that is still waiting for its last is replaced by
/// it, so a slider dragged quickly sets only the levels there is time for,
/// and the last.
#[derive(Clone)]
struct Runner {
    pending: Arc<(Mutex<VecDeque<Call>>, Condvar)>,
}

impl Runner {
    fn start(tool: Sender<Input>) -> Runner {
        let runner = Runner {
            pending: Arc::default(),
        };
        let pending = Arc::clone(&runner.pending);
        thread::spawn(move || loop {
            let call = {
                let (calls, ready) = &*pending;
                let mut calls = calls.lock().unwrap_or_else(|p| p.into_inner());
                loop {
                    match calls.pop_front() {
                        Some(call) => break call,
                        None => calls = ready.wait(calls).unwrap_or_else(|p| p.into_inner()),
                    }
                }
            };
            if !wpctl(&call) && tool.send(Input::Failed(call)).is_err() {
                return;
            }
        });
        runner
    }

    fn push(&self, calls: Vec<Call>) {
        if calls.is_empty() {
            return;
        }
        let (pending, ready) = &*self.pending;
        let mut pending = pending.lock().unwrap_or_else(|p| p.into_inner());
        for call in calls {
            queue(&mut pending, call);
        }
        ready.notify_one();
    }
}

/// `wpctl`'s arguments for a call.
fn args(call: &Call) -> Vec<String> {
    match call {
        Call::Volume { node, level } => {
            vec!["set-volume".into(), node.to_string(), format!("{level:.2}")]
        }
        Call::Mute { node, on } => {
            let on = if *on { "1" } else { "0" };
            vec!["set-mute".into(), node.to_string(), on.into()]
        }
        Call::Default { node } => vec!["set-default".into(), node.to_string()],
    }
}

/// Makes one call. True when wpctl did it within [`WPCTL`]; one that hangs
/// is killed, and has failed.
fn wpctl(call: &Call) -> bool {
    let spawned = Command::new("wpctl")
        .args(args(call))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = spawned else {
        return false;
    };
    let by = Instant::now() + WPCTL;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < by => thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// Calls `send` with the model now and whenever it changes, from a thread
/// of its own.
pub fn watch(send: impl Fn(Model) + Send + 'static) -> Handle {
    let (tool, inputs) = mpsc::channel();
    let heard = tool.clone();
    thread::spawn(move || listen(&heard));
    let runner = Runner::start(tool.clone());

    thread::spawn(move || {
        let mut dump = Dump::default();
        let mut tool = Tool::default();
        // When pw-dump's latest arrays are to be made into a drawer.
        let mut due: Option<Instant> = None;
        loop {
            if due.is_some_and(|at| Instant::now() >= at) {
                due = None;
                tool.snapshot(Some(snapshot(&dump)), now());
            }
            tool.tick(now());
            if let Some(model) = tool.news(now()) {
                send(model);
            }
            let lapse = tool
                .deadline()
                .map(|at| Instant::now() + Duration::from_millis(at.saturating_sub(now())));
            let wake = [due, lapse].into_iter().flatten().min();
            let input = match wake {
                Some(at) => inputs.recv_timeout(at.saturating_duration_since(Instant::now())),
                None => inputs.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match input {
                Ok(Input::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
                Ok(Input::Batch { fresh, batch }) => {
                    if fresh {
                        dump = Dump::default();
                    }
                    dump.apply(batch);
                    let settle = if fresh { FIRST } else { SETTLE };
                    due = due.or(Some(Instant::now() + settle));
                }
                Ok(Input::Gone(Gone::Stopped)) => {
                    dump = Dump::default();
                    due = None;
                    tool.snapshot(None, now());
                }
                Ok(Input::Gone(Gone::Missing)) => tool.missing(),
                Ok(Input::Act { row, verb }) => runner.push(tool.act(row.as_deref(), &verb, now())),
                Ok(Input::Set { row, level }) => runner.push(tool.set(&row, level, now())),
                Ok(Input::Failed(call)) => tool.event(Event::Failed(call), now()),
            }
        }
    });
    Handle { tool }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_are_wpctl_s_commands_by_node_id() {
        let volume = Call::Volume {
            node: 50,
            level: 0.63,
        };
        assert_eq!(args(&volume), ["set-volume", "50", "0.63"]);
        let full = Call::Volume {
            node: 50,
            level: 1.0,
        };
        assert_eq!(args(&full), ["set-volume", "50", "1.00"]);
        let mute = Call::Mute { node: 53, on: true };
        assert_eq!(args(&mute), ["set-mute", "53", "1"]);
        let unmute = Call::Mute {
            node: 53,
            on: false,
        };
        assert_eq!(args(&unmute), ["set-mute", "53", "0"]);
        assert_eq!(args(&Call::Default { node: 51 }), ["set-default", "51"]);
    }
}
