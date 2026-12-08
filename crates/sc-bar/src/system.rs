//! What the bar and the sheet show, read and changed the way Phosh does:
//! UPower for the battery, NetworkManager and ModemManager for the radios,
//! BlueZ, logind and sysfs for the backlight and the torch, feedbackd for
//! silent mode, power-profiles-daemon, MPRIS, `wpctl` for the volume,
//! `gsettings` for dark mode, `nmcli` to start the hotspot, and springchick's IPC for rotation and the
//! app shortcuts. A setting
//! whose service isn't there is left out.
//!
//! Airplane mode has no service of its own: it turns the Wi-Fi, mobile and
//! Bluetooth radios off, and is on while all of them are.

use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use dbus::arg::{prop_cast, PropMap, RefArg};
use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::blocking::{Connection, Proxy};
use dbus::message::MatchRule;
use dbus::Path;

use sc_light::Light;
use sc_status::bus::{
    self, BLUEZ_PATH, MM_PATH, NM, NM_802_11_MODE_AP, NM_DEVICE_TYPE_WIFI, NM_PATH, NM_WIRELESS,
    UPOWER_PATH,
};

use crate::panel::{Change, Controls, Media, MediaAction, Slider, Toggle};

/// Read anyway this often, for services that started or stopped meanwhile.
const REREAD: Duration = Duration::from_secs(60);
/// Changes come in bursts; this collects one before reading.
const SETTLE: Duration = Duration::from_millis(50);
const STARTUP: Duration = Duration::from_secs(2);
const TIMEOUT: Duration = Duration::from_secs(2);

const POWER_PROFILES: &str = "net.hadess.PowerProfiles";
const POWER_PROFILES_PATH: &str = "/net/hadess/PowerProfiles";
const FEEDBACK: &str = "org.sigxcpu.Feedback";
const FEEDBACK_PATH: &str = "/org/sigxcpu/Feedback";
const MPRIS: &str = "org.mpris.MediaPlayer2.";
const MPRIS_PATH: &str = "/org/mpris/MediaPlayer2";
const MPRIS_PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const COLOR_SCHEME: [&str; 2] = ["org.gnome.desktop.interface", "color-scheme"];
const SINK: &str = "@DEFAULT_AUDIO_SINK@";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct System {
    /// Percent, and whether it is plugged in. `None` without a battery.
    pub battery: Option<(f32, bool)>,
    /// Signal strength 0..100 while connected.
    pub wifi: Option<u8>,
    /// Signal quality 0..100 of a modem with an unlocked SIM.
    pub cellular: Option<u8>,
    /// App ids with a tile on the sheet, as the shell keeps them.
    pub shortcuts: Vec<String>,
    pub controls: Controls,
}

impl System {
    /// What the rail shows.
    pub fn status(&self) -> sc_status::Status {
        sc_status::Status {
            battery: self.battery,
            wifi: match (self.wifi, Toggle::Wifi.get(&self.controls)) {
                (Some(strength), _) => Some(sc_status::Wifi::Connected {
                    strength,
                    online: true,
                }),
                (None, Some(true)) => Some(sc_status::Wifi::Searching),
                (None, Some(false)) => Some(sc_status::Wifi::Off),
                (None, None) => None,
            },
            cellular: self.cellular,
            airplane: Toggle::Airplane.get(&self.controls) == Some(true),
            ..sc_status::Status::default()
        }
    }
}

pub enum Msg {
    /// Something on a bus changed.
    Changed,
    /// The sheet is coming down.
    Opened,
    Do(Change),
}

/// Calls `send` with the system's state now and whenever it changes.
pub fn watch(send: impl Fn(System) + Send + 'static) -> mpsc::Sender<Msg> {
    let (tx, rx) = mpsc::channel();
    let changed = tx.clone();
    thread::spawn(move || {
        let buses = match (Connection::new_system(), Connection::new_session()) {
            (Ok(system), Ok(session)) => Buses { system, session },
            (Err(e), _) | (_, Err(e)) => {
                return eprintln!("sc-bar: no D-Bus ({e}); the bar shows only the time")
            }
        };
        let system = [
            UPOWER_PATH,
            NM_PATH,
            MM_PATH,
            BLUEZ_PATH,
            POWER_PROFILES_PATH,
        ];
        for (bus, paths) in [
            (Connection::new_system(), &system[..]),
            (Connection::new_session(), &[FEEDBACK_PATH, MPRIS_PATH][..]),
        ] {
            if let Ok(bus) = bus {
                let changed = changed.clone();
                let paths = paths.to_vec();
                thread::spawn(move || forward(bus, &paths, changed));
            }
        }
        run(&buses, rx, send)
    });
    tx
}

/// Calls `send` when logind asks this session to lock (`true`, as `loginctl
/// lock-session` and the compositor's `lock_on_blank` do) or unlock.
pub fn watch_lock(send: impl Fn(bool) + Send + 'static) {
    const LOGIN: &str = "org.freedesktop.login1";
    thread::spawn(move || {
        let Ok(bus) = Connection::new_system() else {
            return;
        };
        let proxy = |path| bus.with_proxy(LOGIN, path, Duration::from_secs(5));
        // The signals come from the session's own path, not `auto`.
        let path = proxy("/org/freedesktop/login1/session/auto")
            .get::<String>("org.freedesktop.login1.Session", "Id")
            .and_then(|id| {
                proxy("/org/freedesktop/login1").method_call::<(dbus::Path,), _, _, _>(
                    "org.freedesktop.login1.Manager",
                    "GetSession",
                    (id,),
                )
            });
        let path = match path {
            Ok((path,)) => path,
            Err(e) => return eprintln!("sc-bar: no logind session ({e}); nothing asks to lock"),
        };
        let rule = MatchRule::new()
            .with_type(dbus::MessageType::Signal)
            // Anyone on the bus may send a signal: only logind's count.
            .with_sender(LOGIN)
            .with_interface("org.freedesktop.login1.Session")
            .with_path(path);
        let _ = bus.add_match(rule, move |_: (), _, msg| {
            match msg.member().as_deref() {
                Some("Lock") => send(true),
                Some("Unlock") => send(false),
                _ => {}
            }
            true
        });
        while bus.process(Duration::from_secs(3600)).is_ok() {}
        eprintln!("sc-bar: lost the system bus; nothing asks to lock");
    });
}

/// Signals `changed` for every property change under `paths`, and for names
/// coming and going (media players).
fn forward(bus: Connection, paths: &[&'static str], changed: mpsc::Sender<Msg>) {
    let mut rules = vec![MatchRule::new_signal(
        "org.freedesktop.DBus",
        "NameOwnerChanged",
    )];
    for &path in paths {
        let mut rule =
            MatchRule::new_signal("org.freedesktop.DBus.Properties", "PropertiesChanged");
        rule.path = Some(path.into());
        rule.path_is_namespace = true;
        rules.push(rule);
    }
    for rule in rules {
        let changed = changed.clone();
        let _ = bus.add_match(rule, move |_: (), _, msg| {
            // Every client of the bus comes and goes; only players matter.
            let other_name = msg.member().is_some_and(|m| &*m == "NameOwnerChanged")
                && !msg
                    .get1::<&str>()
                    .is_some_and(|n| n.starts_with("org.mpris."));
            other_name || changed.send(Msg::Changed).is_ok()
        });
    }
    while bus.process(Duration::from_secs(3600)).is_ok() {}
}

struct Buses {
    system: Connection,
    session: Connection,
}

impl Buses {
    fn sys<'a>(&'a self, service: &'a str, path: &'a str) -> Proxy<'a, &'a Connection> {
        self.system.with_proxy(service, path, TIMEOUT)
    }
    fn user<'a>(&'a self, service: &'a str, path: &'a str) -> Proxy<'a, &'a Connection> {
        self.session.with_proxy(service, path, TIMEOUT)
    }
}

fn run(buses: &Buses, rx: mpsc::Receiver<Msg>, send: impl Fn(System)) {
    let mut last = None;
    // Sends what there is, when it is news.
    let publish = |tools: &Tools, last: &mut Option<System>| {
        let system = read(buses, tools);
        if last.as_ref() != Some(&system) {
            send(system.clone());
            *last = Some(system);
        }
    };
    // Read when the sheet comes down and after a change of ours, never on a
    // timer: it forks, and the sheet may stay open.
    let mut tools = Tools::default();
    tools.read_shell();
    // The bar is waiting too.
    publish(&tools, &mut last);
    tools.read_forked();
    let mut reread = true;
    // Once more soon: the compositor may not have been answering yet.
    let mut wait = STARTUP;
    loop {
        if reread {
            publish(&tools, &mut last);
        }
        let first = match rx.recv_timeout(wait) {
            Ok(msg) => msg,
            Err(RecvTimeoutError::Timeout) => {
                wait = REREAD;
                tools.read_shell();
                reread = true;
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        thread::sleep(SETTLE);
        let batch: Vec<Msg> = std::iter::once(first).chain(rx.try_iter()).collect();
        // A slider's values that a newer one replaced are skipped.
        let latest = |s: Slider| {
            batch
                .iter()
                .rposition(|m| matches!(m, Msg::Do(Change::Slider(x, _)) if *x == s))
        };
        reread = false;
        let mut refresh = false;
        for (i, msg) in batch.iter().enumerate() {
            let change = match *msg {
                Msg::Changed => {
                    reread = true;
                    continue;
                }
                Msg::Opened => {
                    refresh = true;
                    continue;
                }
                Msg::Do(Change::Slider(s, _)) if latest(s) != Some(i) => continue,
                Msg::Do(change) => change,
            };
            if let Err(e) = change_one(buses, change) {
                eprintln!("sc-bar: {change:?} failed: {e}");
            }
            match change {
                // The sheet shows the slider where the finger left it; reading
                // it back for every step of a drag is what made dragging slow.
                Change::Slider(Slider::Volume, value) => tools.volume = Some(value),
                Change::Slider(Slider::Brightness, _) => {}
                _ => {
                    refresh = true;
                    // Answer even when nothing came of it: the sheet already shows it done.
                    last = None;
                }
            }
        }
        if refresh {
            // The sheet is waiting: what is quick goes out before what forks.
            tools.read_shell();
            publish(&tools, &mut last);
            tools.read_forked();
            reread = true;
        }
    }
}

#[derive(Default)]
struct Tools {
    volume: Option<f32>,
    dark_mode: Option<bool>,
    rotation_lock: Option<bool>,
    shortcuts: Vec<String>,
}

impl Tools {
    /// What springchick's IPC answers: quick, so it goes first.
    fn read_shell(&mut self) {
        self.rotation_lock = crate::ipc("rotation")
            .map(|r| r.starts_with("disabled"))
            .or(self.rotation_lock);
        // A slow answer is not "none".
        if let Some(ids) = crate::ipc("shortcuts") {
            self.shortcuts = ids.split_whitespace().map(str::to_string).collect();
        }
    }

    /// What takes a process each to ask; seconds, where the service is down.
    fn read_forked(&mut self) {
        self.volume = volume();
        self.dark_mode = tool("gsettings", &["get", COLOR_SCHEME[0], COLOR_SCHEME[1]])
            .map(|scheme| scheme.trim() == "'prefer-dark'");
    }
}

fn read(buses: &Buses, tools: &Tools) -> System {
    let sys = &buses.system;
    let (wifi_on, cellular_on) = bus::radios(sys).unwrap_or_default();
    let bluetooth = bus::bluetooth(sys)
        .ok()
        .flatten()
        .map(|(_, powered)| powered);
    let airplane = bus::airplane(wifi_on, cellular_on, bluetooth);
    let mut controls = Controls {
        brightness: Light::backlight().and_then(|l| l.value()),
        volume: tools.volume,
        media: media(buses).ok().flatten(),
        shortcuts: tools.shortcuts.len(),
        ..Controls::default()
    };
    for (toggle, on) in [
        (Toggle::Airplane, airplane),
        (Toggle::Wifi, wifi_on),
        (Toggle::Cellular, cellular_on),
        (Toggle::Bluetooth, bluetooth),
        (Toggle::RotationLock, tools.rotation_lock),
        (
            Toggle::Silent,
            buses
                .user(FEEDBACK, FEEDBACK_PATH)
                .get::<String>(FEEDBACK, "Profile")
                .ok()
                .map(|p| p == "silent"),
        ),
        (Toggle::DarkMode, tools.dark_mode),
        (
            Toggle::LowPower,
            buses
                .sys(POWER_PROFILES, POWER_PROFILES_PATH)
                .get::<String>(POWER_PROFILES, "ActiveProfile")
                .ok()
                .map(|p| p == "power-saver"),
        ),
        (Toggle::Torch, Light::torch().map(|l| l.level() > 0)),
        (
            Toggle::Hotspot,
            hotspot(buses).ok().flatten().map(|(_, on)| on),
        ),
    ] {
        controls.toggles[toggle as usize] = on;
    }
    System {
        battery: bus::battery(sys).ok().flatten(),
        wifi: bus::wifi(sys).ok().flatten(),
        cellular: bus::cellular(sys).ok().flatten(),
        shortcuts: tools.shortcuts.clone(),
        controls,
    }
}

/// The first Wi-Fi device, and whether it is an access point.
fn hotspot(buses: &Buses) -> Result<Option<(Path<'static>, bool)>, dbus::Error> {
    let Some((path, _)) = bus::nm_devices(&buses.system)?
        .into_iter()
        .find(|(_, kind)| *kind == NM_DEVICE_TYPE_WIFI)
    else {
        return Ok(None);
    };
    let mode: u32 = buses.sys(NM, &path).get(NM_WIRELESS, "Mode")?;
    Ok(Some((path, mode == NM_802_11_MODE_AP)))
}

fn player(buses: &Buses) -> Result<Option<String>, dbus::Error> {
    let (names,): (Vec<String>,) = buses
        .user("org.freedesktop.DBus", "/org/freedesktop/DBus")
        .method_call("org.freedesktop.DBus", "ListNames", ())?;
    Ok(names.into_iter().find(|name| name.starts_with(MPRIS)))
}

/// The first MPRIS player on the bus, and what it's playing.
fn media(buses: &Buses) -> Result<Option<Media>, dbus::Error> {
    let Some(name) = player(buses)? else {
        return Ok(None);
    };
    let player = buses.user(&name, MPRIS_PATH);
    let status: String = player.get(MPRIS_PLAYER, "PlaybackStatus")?;
    let metadata: PropMap = player.get(MPRIS_PLAYER, "Metadata")?;
    let artist = metadata
        .get("xesam:artist")
        .and_then(|v| v.0.as_iter())
        .map(|artists| {
            let names: Vec<&str> = artists.filter_map(|a| a.as_str()).collect();
            names.join(", ")
        })
        .unwrap_or_default();
    Ok(Some(Media {
        title: prop_cast::<String>(&metadata, "xesam:title")
            .cloned()
            .unwrap_or_default(),
        artist,
        playing: status == "Playing",
    }))
}

fn tool(program: &str, args: &[&str]) -> Option<String> {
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

/// The default sink's volume, from `wpctl get-volume`'s `Volume: 0.40`.
fn volume() -> Option<f32> {
    let text = tool("wpctl", &["get-volume", SINK])?;
    let value = text
        .trim()
        .strip_prefix("Volume:")?
        .split_whitespace()
        .next()?;
    value.parse::<f32>().ok().map(|v| v.clamp(0.0, 1.0))
}

fn change_one(buses: &Buses, change: Change) -> Result<(), dbus::Error> {
    let nm = buses.sys(NM, NM_PATH);
    let set_bluetooth = |on: bool| -> Result<(), dbus::Error> {
        match bus::bluetooth(&buses.system)? {
            Some((path, _)) => {
                buses
                    .sys("org.bluez", &path)
                    .set("org.bluez.Adapter1", "Powered", on)
            }
            None => Ok(()),
        }
    };
    let run = |program: &str, args: &[&str]| {
        if tool(program, args).is_none() {
            eprintln!("sc-bar: {program} {args:?} failed");
        }
    };
    match change {
        Change::Toggle(Toggle::Wifi, on) => nm.set(NM, "WirelessEnabled", on)?,
        Change::Toggle(Toggle::Cellular, on) => nm.set(NM, "WwanEnabled", on)?,
        Change::Toggle(Toggle::Bluetooth, on) => set_bluetooth(on)?,
        Change::Toggle(Toggle::Airplane, on) => {
            nm.set(NM, "WirelessEnabled", !on)?;
            nm.set(NM, "WwanEnabled", !on)?;
            if on {
                set_bluetooth(false)?;
            }
        }
        Change::Toggle(Toggle::RotationLock, on) => {
            crate::ipc(if on {
                "rotation disable"
            } else {
                "rotation enable"
            });
        }
        Change::Toggle(Toggle::Silent, on) => {
            let profile = if on { "silent" } else { "full" };
            buses
                .user(FEEDBACK, FEEDBACK_PATH)
                .set(FEEDBACK, "Profile", profile)?;
        }
        Change::Toggle(Toggle::DarkMode, on) => {
            let scheme = if on { "prefer-dark" } else { "default" };
            run(
                "gsettings",
                &["set", COLOR_SCHEME[0], COLOR_SCHEME[1], scheme],
            );
        }
        Change::Toggle(Toggle::LowPower, on) => {
            let profile = if on { "power-saver" } else { "balanced" };
            buses.sys(POWER_PROFILES, POWER_PROFILES_PATH).set(
                POWER_PROFILES,
                "ActiveProfile",
                profile,
            )?;
        }
        Change::Toggle(Toggle::Torch, on) => {
            if let Some(torch) = Light::torch() {
                torch.set(
                    &buses.system,
                    "leds",
                    if on { torch.max } else { 0 },
                    TIMEOUT,
                )?;
            }
        }
        // nmcli keeps one "Hotspot" connection, making it with a password of
        // its own the first time. It returns once the access point is up.
        Change::Toggle(Toggle::Hotspot, true) => {
            run("nmcli", &["--wait", "15", "device", "wifi", "hotspot"])
        }
        Change::Toggle(Toggle::Hotspot, false) => {
            if let Some((device, true)) = hotspot(buses)? {
                let active: Path = buses
                    .sys(NM, &device)
                    .get("org.freedesktop.NetworkManager.Device", "ActiveConnection")?;
                nm.method_call::<(), _, _, _>(NM, "DeactivateConnection", (active,))?;
            }
        }
        Change::Slider(Slider::Brightness, value) => {
            if let Some(backlight) = Light::backlight() {
                backlight.set(
                    &buses.system,
                    "backlight",
                    backlight.level_for(value),
                    TIMEOUT,
                )?;
            }
        }
        Change::Slider(Slider::Volume, value) => {
            run("wpctl", &["set-volume", SINK, &format!("{value:.3}")]);
        }
        Change::Media(action) => {
            let Some(name) = player(buses)? else {
                return Ok(());
            };
            let method = match action {
                MediaAction::Previous => "Previous",
                MediaAction::PlayPause => "PlayPause",
                MediaAction::Next => "Next",
            };
            buses
                .user(&name, MPRIS_PATH)
                .method_call::<(), _, _, _>(MPRIS_PLAYER, method, ())?;
        }
        // `main`'s.
        Change::Launch(_) | Change::Power(_) => {}
    }
    Ok(())
}
