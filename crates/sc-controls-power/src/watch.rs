//! The tool, running: the system bus's news and a shell's messages in, the
//! model out.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender, SyncSender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dbus::arg::PropMap;
use dbus::blocking::Connection;
use dbus::message::MatchRule;

use crate::bus::{
    self, Bus, Past, Refusal, LOGIND, LOGIND_PATH, MANAGER, PROFILES, UPOWER, UPOWER_PATH,
};
use crate::tool::{Call, Event, Tool};
use crate::Model;

/// Bursts of signals are gathered this long before a read.
const SETTLE: Duration = Duration::from_millis(50);
/// And the bus is read on their say-so no more often than this.
const APART: Duration = Duration::from_secs(1);
/// Who else keeps the computer awake is on no signal: with a drawer open
/// to show it, the bus is read this often regardless.
const OPEN: Duration = Duration::from_secs(5);
/// And otherwise this often, in case a signal went missing.
const CLOSED: Duration = Duration::from_secs(60);
/// UPower's history is read again this often with a drawer open, and this
/// often with none.
const HISTORY_OPEN: Duration = Duration::from_secs(60);
const HISTORY_CLOSED: Duration = Duration::from_secs(300);
/// A system bus that isn't there is looked for this often.
const RETRY: Duration = Duration::from_secs(5);
/// A shell is told its drawer's rows are fresh within this, or not told.
const FRESH: Duration = Duration::from_secs(2);
/// How long the listener waits on a quiet bus before it looks at whether
/// the tool is still there to tell.
const IDLE: Duration = Duration::from_secs(60);
/// How long a sleep is remembered: as long as the history it is cut from.
const DAY: u64 = 86_400;

/// What wakes the tool.
enum Input {
    /// Something on the bus has changed.
    Changed,
    /// The computer is about to sleep, or has just woken.
    Sleep(bool),
    Act {
        row: Option<String>,
        verb: String,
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

    /// A drawer somewhere is on show, or none is any more. While none is
    /// the charge is sent only every so often, so this comes back once the
    /// model is up to date: a shell that has been answered has it to draw.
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

/// Milliseconds since 1970: staying awake ends by the clock on the wall.
fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as u64)
}

/// Whether a property change is worth a read. A battery says how many
/// watts it is giving every few seconds, which is nothing a drawer shows.
fn news(interface: &str, changed: &PropMap) -> bool {
    const SHOWN: [&str; 10] = [
        "Percentage",
        "State",
        "TimeToEmpty",
        "TimeToFull",
        "IsPresent",
        "Type",
        "PowerSupply",
        "Capacity",
        "EnergyFull",
        "EnergyFullDesign",
    ];
    match interface {
        "org.freedesktop.UPower.Device" => changed.keys().any(|key| SHOWN.contains(&key.as_str())),
        _ => true,
    }
}

/// Listens to one connection to the system bus until it or the tool goes.
fn hear(bus: &Connection, tool: &Sender<Input>) {
    let gone = Arc::new(AtomicBool::new(false));
    // Whether the tool was there to tell, for a match to stay on by.
    let tell = |input: Input, tool: &Sender<Input>, gone: &AtomicBool| {
        let told = tool.send(input).is_ok();
        gone.fetch_or(!told, Ordering::Relaxed);
        told
    };

    // UPower, its devices and power-profiles-daemon's newer home are all
    // under one path; its older home is another.
    for (path, under) in [(UPOWER_PATH, true), (PROFILES[1].1, false)] {
        let mut changed =
            MatchRule::new_signal("org.freedesktop.DBus.Properties", "PropertiesChanged");
        changed.path = Some(path.into());
        changed.path_is_namespace = under;
        let (tx, gone) = (tool.clone(), gone.clone());
        let _ = bus.add_match(changed, move |_: (), _, msg| {
            let Ok((interface, props)) = msg.read2::<String, PropMap>() else {
                return true;
            };
            !news(&interface, &props) || tell(Input::Changed, &tx, &gone)
        });
    }

    // A battery put in or taken out.
    for signal in ["DeviceAdded", "DeviceRemoved"] {
        let mut device = MatchRule::new_signal(UPOWER, signal);
        device.path = Some(UPOWER_PATH.into());
        let (tx, gone) = (tool.clone(), gone.clone());
        let _ = bus.add_match(device, move |_: (), _, _| tell(Input::Changed, &tx, &gone));
    }

    // Any of the three coming, going or starting again.
    let owner = MatchRule::new_signal("org.freedesktop.DBus", "NameOwnerChanged");
    let (tx, flag) = (tool.clone(), gone.clone());
    let _ = bus.add_match(
        owner,
        move |(name, _, _): (String, String, String), _, _| {
            let ours = [UPOWER, PROFILES[0].0, PROFILES[1].0, LOGIND].contains(&name.as_str());
            !ours || tell(Input::Changed, &tx, &flag)
        },
    );

    // Going to sleep and waking: the time between has no history, and
    // staying awake may have run out in it.
    let mut sleep = MatchRule::new_signal(MANAGER, "PrepareForSleep");
    sleep.path = Some(LOGIND_PATH.into());
    let (tx, flag) = (tool.clone(), gone.clone());
    let _ = bus.add_match(sleep, move |(going,): (bool,), _, _| {
        tell(Input::Sleep(going), &tx, &flag)
    });

    while !gone.load(Ordering::Relaxed) && bus.process(IDLE).is_ok() {}
}

/// Calls `send` with the model now and whenever it changes, from a thread
/// of its own.
pub fn watch(send: impl Fn(Model) + Send + 'static) -> Handle {
    let (tool, inputs) = mpsc::channel();
    let heard = tool.clone();
    thread::spawn(move || loop {
        if let Ok(bus) = Connection::new_system() {
            hear(&bus, &heard);
        }
        // The bus has gone, or never was: whatever it said last is stale.
        if heard.send(Input::Changed).is_err() {
            return;
        }
        thread::sleep(RETRY);
    });

    thread::spawn(move || {
        let mut bus = Bus::new().ok();
        let mut tool = Tool::default();
        let mut visible = false;
        // When the bus is next read, and when it and the history last were.
        let mut due = Some(Instant::now());
        let mut read_at = Instant::now();
        let mut history_at: Option<Instant> = None;
        // The sleeps seen from here, and when the one going on began.
        let mut asleep: Vec<(u64, u64)> = Vec::new();
        let mut dozed: Option<u64> = None;
        let mut waiting: Vec<SyncSender<()>> = Vec::new();
        let soon = |due: Option<Instant>, at: Instant| Some(due.map_or(at, |due| due.min(at)));
        loop {
            if due.is_some_and(|at| Instant::now() >= at) {
                due = None;
                read_at = Instant::now();
                if bus.is_none() {
                    bus = Bus::new().ok();
                }
                // The chart ends at now while a drawer shows it, and
                // otherwise is as old as what UPower was last asked for.
                let keep = if visible {
                    HISTORY_OPEN
                } else {
                    HISTORY_CLOSED
                };
                let past = match history_at.is_none_or(|at| at.elapsed() >= keep) {
                    true => Past::Asked,
                    false if visible => Past::Drawn,
                    false => Past::Kept,
                };
                let said = bus.as_mut().and_then(|bus| bus.read(past, &asleep));
                let up = said.is_some();
                if past == Past::Asked && up {
                    history_at = Some(Instant::now());
                }
                let calls = tool.snapshot(said, now());
                carry_out(calls, &mut bus, &mut tool);
                // A connection that answers nothing is made again.
                if !up {
                    bus = None;
                }
            }
            let calls = tool.tick(now());
            carry_out(calls, &mut bus, &mut tool);
            if let Some(model) = tool.news(now()) {
                send(model);
            }
            if due.is_none() {
                for fresh in waiting.drain(..) {
                    let _ = fresh.try_send(());
                }
            }

            let reread = read_at + if visible { OPEN } else { CLOSED };
            let lapse = tool
                .deadline()
                .map(|at| Instant::now() + Duration::from_millis(at.saturating_sub(now())));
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
                Ok(Input::Changed) => {
                    due = soon(due, (Instant::now() + SETTLE).max(read_at + APART));
                }
                Ok(Input::Sleep(true)) => dozed = Some(bus::unix()),
                Ok(Input::Sleep(false)) => {
                    let woke = bus::unix();
                    asleep.extend(dozed.take().map(|from| (from, woke)));
                    asleep.retain(|(_, to)| to + DAY > woke);
                    due = Some(Instant::now());
                }
                Ok(Input::Act { row, verb }) => {
                    let calls = tool.act(row.as_deref(), &verb, now());
                    if carry_out(calls, &mut bus, &mut tool) {
                        due = soon(due, Instant::now() + SETTLE);
                    }
                }
                Ok(Input::Visible(open, fresh)) => {
                    visible = open;
                    tool.visible(open);
                    // Who else keeps it awake wasn't being kept up.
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

/// Makes `calls`, and tells the tool of any that came to nothing. True
/// when a profile was asked for, and so the bus is worth reading again.
fn carry_out(calls: Vec<Call>, bus: &mut Option<Bus>, tool: &mut Tool) -> bool {
    let asked = calls.iter().any(|call| matches!(call, Call::Profile(_)));
    for call in calls {
        let done = match bus {
            Some(bus) => bus.call(&call),
            None => Err(Refusal::Failed),
        };
        match done {
            Ok(()) => {}
            Err(Refusal::Denied) => tool.event(Event::Denied(call), now()),
            Err(Refusal::Failed) => tool.event(Event::Failed(call), now()),
        }
    }
    asked
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbus::arg::{RefArg, Variant};

    #[test]
    fn a_battery_s_chatter_is_not_news_and_its_charge_is() {
        let changed = |keys: &[&str]| -> PropMap {
            let value = || Variant(Box::new(1_u32) as Box<dyn RefArg>);
            keys.iter().map(|key| (key.to_string(), value())).collect()
        };
        let device = "org.freedesktop.UPower.Device";
        assert!(!news(
            device,
            &changed(&["UpdateTime", "EnergyRate", "Energy"])
        ));
        assert!(!news(device, &changed(&["Voltage"])));
        assert!(news(device, &changed(&["UpdateTime", "Percentage"])));
        assert!(news(device, &changed(&["State"])));
        assert!(news(device, &changed(&["TimeToEmpty"])));
        // Plugging in, and anything a profile's daemon says.
        assert!(news("org.freedesktop.UPower", &changed(&["OnBattery"])));
        assert!(news(PROFILES[0].0, &changed(&["ActiveProfile"])));
        assert!(news(PROFILES[1].0, &changed(&["PerformanceDegraded"])));
    }
}
