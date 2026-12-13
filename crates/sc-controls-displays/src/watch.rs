//! The tool, running: the compositor's screens, the backlight and a
//! shell's messages in, the model out.

use std::sync::mpsc::{self, RecvTimeoutError, Sender, SyncSender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::blocking::Connection;
use sc_light::Light;

use crate::tool::{Call, Event, Tool};
use crate::wlr::{self, News, Outputs};
use crate::Model;

/// logind answers in well under this.
const LOGIND: Duration = Duration::from_millis(500);
/// The backlight is on no signal, and something else may set it: with a
/// drawer open it is read this often, and otherwise this often.
const OPEN: Duration = Duration::from_secs(1);
const CLOSED: Duration = Duration::from_secs(10);
/// A level just set is not read back before logind has had this long.
const SETTLE: Duration = Duration::from_millis(300);
/// A shell is told its drawer's rows are fresh within this, or not told.
const FRESH: Duration = Duration::from_secs(2);

/// What wakes the tool.
enum Input {
    News(News),
    Act {
        row: Option<String>,
        verb: String,
    },
    Set {
        row: String,
        level: f32,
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

    /// A slider dragged to `level`, from 0 to 1.
    pub fn set(&self, row: &str, level: f32) {
        let _ = self.tool.send(Input::Set {
            row: row.into(),
            level,
        });
    }

    /// The switch waiting to be kept, undone.
    pub fn cancel(&self, row: &str) {
        let _ = self.tool.send(Input::Cancel { row: row.into() });
    }

    /// A drawer somewhere is on show, or none is any more. This comes back
    /// once the model is up to date, so a shell that has been answered has
    /// it to draw.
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

/// Milliseconds since 1970: the countdown runs by it.
fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as u64)
}

/// Whether logind says the lid is shut. No logind, no lid.
fn lid_closed(bus: Option<&Connection>) -> bool {
    bus.and_then(|bus| {
        bus.with_proxy("org.freedesktop.login1", "/org/freedesktop/login1", LOGIND)
            .get::<bool>("org.freedesktop.login1.Manager", "LidClosed")
            .ok()
    })
    .unwrap_or(false)
}

/// Calls `send` with the model now and whenever it changes, from a thread
/// of its own.
pub fn watch(send: impl Fn(Model) + Send + 'static) -> Handle {
    let (tool, inputs) = mpsc::channel();
    let (news, heard) = mpsc::channel();
    let outputs = Outputs::default();
    {
        let outputs = outputs.clone();
        thread::spawn(move || wlr::run(outputs, news));
    }
    let to_tool = tool.clone();
    thread::spawn(move || {
        for news in heard {
            if to_tool.send(Input::News(news)).is_err() {
                return;
            }
        }
    });
    // How a configuration went comes back the same way as the screens.
    let (applied, answers) = mpsc::channel();
    let to_tool = tool.clone();
    thread::spawn(move || {
        for answer in answers {
            if to_tool.send(Input::News(answer)).is_err() {
                return;
            }
        }
    });

    thread::spawn(move || {
        let light = Light::backlight();
        let bus = Connection::new_system().ok();
        let mut tool = Tool::default();
        tool.backlight(light.as_ref().and_then(Light::value));
        let mut visible = false;
        let mut read_at = Instant::now();
        let mut set_at: Option<Instant> = None;
        let mut waiting: Vec<SyncSender<()>> = Vec::new();
        loop {
            let calls = tool.tick(now());
            carry_out(
                calls,
                &outputs,
                &applied,
                light.as_ref(),
                bus.as_ref(),
                &mut set_at,
            );
            if let Some(model) = tool.news(now()) {
                send(model);
            }
            for fresh in waiting.drain(..) {
                let _ = fresh.try_send(());
            }

            let reread = read_at + if visible { OPEN } else { CLOSED };
            let due = tool
                .deadline(now())
                .map(|at| Instant::now() + Duration::from_millis(at.saturating_sub(now())));
            let wake = due.map_or(reread, |due| due.min(reread));
            let input = inputs.recv_timeout(wake.saturating_duration_since(Instant::now()));
            let calls = match input {
                Ok(Input::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {
                    let settled = set_at.is_none_or(|at| at.elapsed() >= SETTLE);
                    if Instant::now() >= reread && settled {
                        read_at = Instant::now();
                        tool.backlight(light.as_ref().and_then(Light::value));
                    }
                    Vec::new()
                }
                Ok(Input::News(News::Screens(screens))) => {
                    tool.screens(screens, lid_closed(bus.as_ref()), now());
                    Vec::new()
                }
                Ok(Input::News(News::Applied(ok))) => {
                    tool.event(Event::Applied(ok), now());
                    Vec::new()
                }
                Ok(Input::Act { row, verb }) => tool.act(row.as_deref(), &verb, now()),
                Ok(Input::Set { row, level }) => tool.set(&row, level),
                Ok(Input::Cancel { row }) => tool.cancel(&row, now()),
                Ok(Input::Visible(open, fresh)) => {
                    visible = open;
                    if open {
                        read_at = Instant::now();
                        tool.backlight(light.as_ref().and_then(Light::value));
                    }
                    waiting.push(fresh);
                    Vec::new()
                }
            };
            carry_out(
                calls,
                &outputs,
                &applied,
                light.as_ref(),
                bus.as_ref(),
                &mut set_at,
            );
        }
    });
    Handle { tool }
}

/// Makes `calls`. A configuration's answer comes back as news; a level
/// logind refuses is read back at the next look.
fn carry_out(
    calls: Vec<Call>,
    outputs: &Outputs,
    applied: &Sender<News>,
    light: Option<&Light>,
    bus: Option<&Connection>,
    set_at: &mut Option<Instant>,
) {
    for call in calls {
        match call {
            Call::Apply { on, scale } => outputs.apply(&on, scale.as_ref(), applied),
            Call::Brightness(value) => {
                let (Some(light), Some(bus)) = (light, bus) else {
                    continue;
                };
                // `level_for` keeps to the panel's least, so 0 is never black.
                let level = light.level_for(value);
                if let Err(e) = light.set(bus, "backlight", level, LOGIND) {
                    eprintln!("org.springchick.displays: logind SetBrightness: {e}");
                }
                *set_at = Some(Instant::now());
            }
        }
    }
}
