//! The tool, running: tailscaled's news and a shell's messages in, the
//! model out.

use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError, Sender, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

use crate::local::{Local, Notice, Refusal};
use crate::tool::{Call, Daemon, Event, Tool};
use crate::Model;

/// Where tailscaled listens.
pub const TAILSCALED: &str = "/run/tailscale/tailscaled.sock";

/// Bursts of news are gathered this long before a read.
const SETTLE: Duration = Duration::from_millis(50);
/// And tailscaled is read on its say-so no more often than this.
const APART: Duration = Duration::from_secs(1);
/// How a peer is reached is on no bus: with a drawer open to show it,
/// tailscaled is read this often regardless.
const OPEN: Duration = Duration::from_secs(5);
/// And otherwise this often, in case some news went missing.
const CLOSED: Duration = Duration::from_secs(60);
/// A tailscaled that isn't there is looked for this often.
const RETRY: Duration = Duration::from_secs(2);
/// A shell is told its drawer's rows are fresh within this, or not told.
const FRESH: Duration = Duration::from_secs(2);

/// What wakes the tool.
enum Input {
    /// The bus is there to listen to, or no longer is.
    Up,
    Down,
    /// Something tailscaled says has changed.
    Changed,
    LoginUrl(String),
    Error(String),
    /// Nothing: whoever sends it wants to know the tool still runs.
    Still,
    Act {
        row: Option<String>,
        verb: String,
    },
    Cancel {
        row: String,
    },
    /// A drawer somewhere is on show, or none is any more. The sender is
    /// told once the model is up to date with that.
    Visible(bool, SyncSender<()>),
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

    /// The open confirmation, dismissed.
    pub fn cancel(&self, row: &str) {
        let _ = self.tool.send(Input::Cancel { row: row.into() });
    }

    /// A drawer somewhere is on show, or none is any more. While none is
    /// the rows are not kept up, so this comes back only once they are: a
    /// shell that has been answered has the model to draw.
    pub fn visible(&self, open: bool) {
        let (fresh, wait) = mpsc::sync_channel(1);
        if self.tool.send(Input::Visible(open, fresh)).is_ok() {
            let _ = wait.recv_timeout(FRESH);
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.tool.send(Input::Stop);
    }
}

/// Calls `send` with the model now and whenever it changes, from a thread
/// of its own.
pub fn watch(send: impl Fn(Model) + Send + 'static) -> Handle {
    watch_at(Path::new(TAILSCALED), send)
}

/// [`watch`], with tailscaled's socket somewhere else.
pub fn watch_at(socket: &Path, send: impl Fn(Model) + Send + 'static) -> Handle {
    let (tool, inputs) = mpsc::channel();
    let news = tool.clone();
    let bus = Local::new(socket.into());
    thread::spawn(move || {
        let mut up = true;
        loop {
            let heard = bus.listen(|notice| {
                up = true;
                let input = match notice {
                    Notice::Up => Input::Up,
                    Notice::Changed => Input::Changed,
                    Notice::LoginUrl(url) => Input::LoginUrl(url),
                    Notice::Error(text) => Input::Error(text),
                };
                news.send(input).is_ok()
            });
            let _ = heard;
            // Said once: after that it is only looked for.
            let gone = if std::mem::take(&mut up) {
                Input::Down
            } else {
                Input::Still
            };
            if news.send(gone).is_err() {
                return;
            }
            thread::sleep(RETRY);
        }
    });

    let local = Local::new(socket.into());
    thread::spawn(move || {
        let start = Instant::now();
        let now = || start.elapsed().as_millis() as u64;
        let mut tool = Tool::default();
        let mut visible = false;
        // When tailscaled is next read, and when it last was.
        let mut due = Some(Instant::now());
        let mut read_at = Instant::now();
        let mut waiting: Vec<SyncSender<()>> = Vec::new();
        let soon = |due: Option<Instant>, at: Instant| Some(due.map_or(at, |due| due.min(at)));
        loop {
            if due.is_some_and(|at| Instant::now() >= at) {
                due = None;
                read_at = Instant::now();
                match local.read(visible) {
                    Ok((snapshot, link)) => {
                        tool.snapshot(Daemon::Up(snapshot), now());
                        // The bus says it first; this is in case it didn't.
                        if let Some(url) = link {
                            tool.event(Event::LoginUrl(url), now());
                        }
                    }
                    Err(_) if local.installed() => tool.snapshot(Daemon::Down, now()),
                    Err(_) => tool.snapshot(Daemon::Missing, now()),
                }
            }
            tool.tick(now());
            if let Some(model) = tool.news() {
                send(model);
            }
            if due.is_none() {
                for fresh in waiting.drain(..) {
                    let _ = fresh.try_send(());
                }
            }

            let reread = read_at + if visible { OPEN } else { CLOSED };
            let lapse = tool.deadline().map(|at| start + Duration::from_millis(at));
            let wake = [due, lapse]
                .into_iter()
                .flatten()
                .fold(reread, Instant::min);
            match inputs.recv_timeout(wake.saturating_duration_since(Instant::now())) {
                Ok(Input::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {
                    if Instant::now() >= reread {
                        due = Some(Instant::now());
                    }
                }
                Ok(Input::Still) => {}
                Ok(Input::Up | Input::Down) => due = Some(Instant::now()),
                Ok(Input::Changed) => {
                    due = soon(due, (Instant::now() + SETTLE).max(read_at + APART));
                }
                Ok(Input::LoginUrl(url)) => tool.event(Event::LoginUrl(url), now()),
                Ok(Input::Error(text)) => tool.event(Event::Failed(text), now()),
                Ok(Input::Act { row, verb }) => {
                    let calls = tool.act(row.as_deref(), &verb, now());
                    if carry_out(calls, &local, &mut tool, now()) {
                        due = soon(due, Instant::now() + SETTLE);
                    }
                }
                Ok(Input::Cancel { row }) => tool.cancel(&row),
                Ok(Input::Visible(open, fresh)) => {
                    visible = open;
                    tool.visible(open);
                    // The rows weren't being kept up while nobody looked.
                    if open {
                        due = Some(Instant::now());
                    }
                    waiting.push(fresh);
                }
            }
        }
    });
    Handle { tool }
}

/// Makes `calls` in order, up to the first that is refused. True when
/// tailscaled was asked for something, and so is worth reading again.
fn carry_out(calls: Vec<Call>, local: &Local, tool: &mut Tool, now: u64) -> bool {
    let asked = !calls.is_empty();
    for call in calls {
        match local.call(&call) {
            Ok(()) => continue,
            Err(Refusal::Denied) => tool.event(Event::Denied, now),
            Err(Refusal::Failed(why)) => tool.event(Event::Failed(why), now),
            // The next read says so.
            Err(Refusal::Down) => {}
        }
        break;
    }
    asked
}
