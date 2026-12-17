//! The tool, running: the buses, sysfs, the shell's socket and a shell's
//! messages in, the model out. Airplane mode turns the Wi-Fi, mobile and
//! Bluetooth radios off, and coming out of it turns the first two back on.

use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, Sender, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::blocking::{Connection, Proxy};
use dbus::Path;
use sc_controls_model::tool::now;
use sc_controls_model::SecretString;
use sc_light::Light;
use sc_status::bus::{
    self, Radios, NM, NM_802_11_MODE_AP, NM_DEVICE_TYPE_WIFI, NM_PATH, NM_WIRELESS,
};

use crate::tool::{Call, Event, Snapshot, Switch, Tool};
use crate::Model;

const TIMEOUT: Duration = Duration::from_secs(2);
/// Nothing here signals: with a drawer open, or a flip on its way, the
/// system is asked this often.
const OPEN: Duration = Duration::from_secs(1);
/// A shell is told its drawer's rows are fresh within this, or not told.
const FRESH: Duration = Duration::from_secs(2);

const FEEDBACK: &str = "org.sigxcpu.Feedback";
const FEEDBACK_PATH: &str = "/org/sigxcpu/Feedback";
const SENSORS: &str = "net.hadess.SensorProxy";
const SENSORS_PATH: &str = "/net/hadess/SensorProxy";
const COLOR_SCHEME: [&str; 2] = ["org.gnome.desktop.interface", "color-scheme"];

enum Input {
    Act {
        row: Option<String>,
        verb: String,
    },
    /// The sender is told once the model is up to date with it.
    Visible(bool, SyncSender<()>),
    /// A call that was carried out on a thread of its own, and how it went.
    Done(Call, bool),
    Stop,
}

/// A running tool. Dropping it stops it.
pub struct Handle {
    tool: Sender<Input>,
}

impl sc_controls_server::Tool for Handle {
    /// A key or click. `row` is `None` for a verb whose scope is the drawer.
    fn act(&self, row: Option<&str>, verb: &str) {
        let _ = self.tool.send(Input::Act {
            row: row.map(Into::into),
            verb: verb.into(),
        });
    }

    /// It asks nothing.
    fn answer(&self, _row: &str, _text: SecretString) {}

    fn cancel(&self, _row: &str) {}

    /// A drawer somewhere is on show, or none is any more. This comes back
    /// once the model is up to date, so a shell that has been answered has
    /// it to draw.
    fn visible(&self, open: bool) {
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

struct Buses {
    system: Option<Connection>,
    session: Option<Connection>,
}

impl Buses {
    fn sys<'a>(&'a self, service: &'a str, path: &'a str) -> Option<Proxy<'a, &'a Connection>> {
        Some(self.system.as_ref()?.with_proxy(service, path, TIMEOUT))
    }

    fn feedback(&self) -> Option<Proxy<'_, &Connection>> {
        let session = self.session.as_ref()?;
        Some(session.with_proxy(FEEDBACK, FEEDBACK_PATH, TIMEOUT))
    }
}

/// What takes a process or a frame of the shell's to ask: read when a
/// drawer opens and after a flip, never on the timer.
#[derive(Default)]
struct Slow {
    dark: Option<bool>,
    rotation_lock: Option<bool>,
}

impl Slow {
    fn read(&mut self, buses: &Buses) {
        self.dark = run("gsettings", &["get", COLOR_SCHEME[0], COLOR_SCHEME[1]])
            .map(|scheme| scheme.trim() == "'prefer-dark'");
        // A desk has nothing to turn with.
        let turns = buses
            .sys(SENSORS, SENSORS_PATH)
            .and_then(|sensors| sensors.get::<bool>(SENSORS, "HasAccelerometer").ok())
            .unwrap_or(false);
        let lock = || sc_ipc::query("rotation").map(|r| r.starts_with("disabled"));
        self.rotation_lock = turns.then(lock).flatten();
    }
}

fn run(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program)
        .args(args)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The first Wi-Fi device, and whether it is an access point.
fn hotspot(buses: &Buses) -> Option<(Path<'static>, bool)> {
    let system = buses.system.as_ref()?;
    let devices = bus::nm_devices(system).ok()?;
    let (path, _) = devices
        .into_iter()
        .find(|(_, kind)| *kind == NM_DEVICE_TYPE_WIFI)?;
    let mode: u32 = buses.sys(NM, &path)?.get(NM_WIRELESS, "Mode").ok()?;
    Some((path, mode == NM_802_11_MODE_AP))
}

fn read(buses: &Buses, slow: &Slow) -> Snapshot {
    let radios = buses.system.as_ref().map(Radios::read).unwrap_or_default();
    let silent = buses.feedback().and_then(|feedback| {
        let profile = feedback.get::<String>(FEEDBACK, "Profile").ok()?;
        Some(profile == "silent")
    });
    let mut said = Snapshot::default();
    for (switch, on) in [
        (Switch::Airplane, radios.airplane()),
        (Switch::Mobile, radios.cellular),
        (Switch::Hotspot, hotspot(buses).map(|(_, on)| on)),
        (Switch::Torch, Light::torch().map(|l| l.level() > 0)),
        (Switch::RotationLock, slow.rotation_lock),
        (Switch::Silent, silent),
        (Switch::Dark, slow.dark),
    ] {
        said.set(switch, on);
    }
    said
}

/// Calls `send` with the model now and whenever it changes, from a thread
/// of its own.
pub fn watch(send: impl Fn(Model) + Send + 'static) -> Handle {
    let (tool, inputs) = mpsc::channel();
    let done = tool.clone();
    thread::spawn(move || {
        let buses = Buses {
            system: Connection::new_system().ok(),
            session: Connection::new_session().ok(),
        };
        let mut slow = Slow::default();
        slow.read(&buses);
        let mut tool = Tool::default();
        tool.snapshot(read(&buses, &slow));
        let mut visible = false;
        let mut read_at = Instant::now();
        let mut waiting: Vec<SyncSender<()>> = Vec::new();
        loop {
            tool.tick(now());
            if let Some(model) = tool.news() {
                send(model);
            }
            for fresh in waiting.drain(..) {
                let _ = fresh.try_send(());
            }

            let reread = (visible || tool.waiting()).then(|| read_at + OPEN);
            let due = tool
                .deadline()
                .map(|at| Instant::now() + Duration::from_millis(at.saturating_sub(now())));
            let wake = [reread, due].into_iter().flatten().min();
            let input = match wake {
                Some(wake) => inputs.recv_timeout(wake.saturating_duration_since(Instant::now())),
                None => inputs.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let mut again = false;
            match input {
                Ok(Input::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {
                    again = reread.is_some_and(|at| Instant::now() >= at);
                }
                Ok(Input::Act { row, verb }) => {
                    let calls = tool.act(row.as_deref(), &verb, now());
                    // The drawer shows it done while it is being done.
                    if let Some(model) = tool.news() {
                        send(model);
                    }
                    for call in calls {
                        if let Some(false) = carry_out(call, &buses, &done) {
                            tool.event(Event::Failed(call), now());
                        }
                        if matches!(call, Call::Set(Switch::Dark | Switch::RotationLock, _)) {
                            slow.read(&buses);
                        }
                        again = true;
                    }
                }
                Ok(Input::Done(call, ok)) => {
                    if !ok {
                        tool.event(Event::Failed(call), now());
                    }
                    again = true;
                }
                Ok(Input::Visible(open, fresh)) => {
                    visible = open;
                    if open {
                        slow.read(&buses);
                        again = true;
                    }
                    waiting.push(fresh);
                }
            }
            if again {
                read_at = Instant::now();
                tool.snapshot(read(&buses, &slow));
            }
        }
    });
    Handle { tool }
}

/// Whether `call` went through; `None` for one that answers later, as an
/// [`Input::Done`].
fn carry_out(call: Call, buses: &Buses, done: &Sender<Input>) -> Option<bool> {
    let Call::Set(switch, on) = call;
    let went = match switch {
        // nmcli keeps one "Hotspot" connection, making it with a password
        // of its own the first time, and returns once the access point is
        // up: too long to keep a drawer waiting.
        Switch::Hotspot if on => {
            let done = done.clone();
            thread::spawn(move || {
                let up = run("nmcli", &["--wait", "15", "device", "wifi", "hotspot"]).is_some();
                let _ = done.send(Input::Done(call, up));
            });
            return None;
        }
        Switch::RotationLock => {
            let line = if on {
                "rotation disable"
            } else {
                "rotation enable"
            };
            let answered = sc_ipc::query(line).map(drop);
            answered.ok_or_else(|| "the shell didn't answer".to_string())
        }
        Switch::Dark => {
            let scheme = if on { "prefer-dark" } else { "default" };
            run(
                "gsettings",
                &["set", COLOR_SCHEME[0], COLOR_SCHEME[1], scheme],
            )
            .map(drop)
            .ok_or_else(|| "gsettings failed".to_string())
        }
        _ => on_the_bus(switch, on, buses).map_err(|e| e.to_string()),
    };
    if let Err(e) = &went {
        eprintln!("org.springchick.switches: {} {on}: {e}", switch.id());
    }
    Some(went.is_ok())
}

fn on_the_bus(switch: Switch, on: bool, buses: &Buses) -> Result<(), dbus::Error> {
    let no_bus = || dbus::Error::new_failed("no bus");
    let system = buses.system.as_ref().ok_or_else(no_bus)?;
    let nm = system.with_proxy(NM, NM_PATH, TIMEOUT);
    match switch {
        Switch::Airplane => {
            nm.set(NM, "WirelessEnabled", !on)?;
            nm.set(NM, "WwanEnabled", !on)?;
            // No BlueZ is no radio to turn off.
            let adapter = bus::bluetooth(system).ok().flatten();
            if let (true, Some((adapter, _))) = (on, adapter) {
                system.with_proxy("org.bluez", &adapter, TIMEOUT).set(
                    "org.bluez.Adapter1",
                    "Powered",
                    false,
                )?;
            }
            Ok(())
        }
        Switch::Mobile => nm.set(NM, "WwanEnabled", on),
        Switch::Hotspot => {
            let Some((device, true)) = hotspot(buses) else {
                return Ok(());
            };
            let active: Path = system
                .with_proxy(NM, &device, TIMEOUT)
                .get("org.freedesktop.NetworkManager.Device", "ActiveConnection")?;
            nm.method_call(NM, "DeactivateConnection", (active,))
        }
        Switch::Torch => {
            let torch = Light::torch().ok_or_else(|| dbus::Error::new_failed("no torch"))?;
            torch.set(system, "leds", if on { torch.max } else { 0 }, TIMEOUT)
        }
        Switch::Silent => {
            let profile = if on { "silent" } else { "full" };
            let feedback = buses.feedback().ok_or_else(no_bus)?;
            feedback.set(FEEDBACK, "Profile", profile)
        }
        Switch::RotationLock | Switch::Dark => Ok(()),
    }
}
