//! UPower for the battery, NetworkManager and ModemManager for the radios,
//! BlueZ for airplane mode: all on the system bus. A service that isn't
//! there is left out. Tailscale has no bus signals here, so `watch` polls
//! it. The rune and the volume come from their tools (`docs/controls.md`).

use std::collections::HashMap;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use dbus::arg::{prop_cast, PropMap};
use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::blocking::{Connection, Proxy};
use dbus::message::MatchRule;
use dbus::{Message, Path};

use crate::{Cellular, Status, Wifi};

const TIMEOUT: Duration = Duration::from_secs(2);
/// Read anyway this often, for services that started or stopped meanwhile.
const REREAD: Duration = Duration::from_secs(60);
/// Changes come in bursts; this collects one before reading.
const SETTLE: Duration = Duration::from_millis(50);
/// How often Tailscale is read.
const POLL: Duration = Duration::from_secs(2);

pub const NM: &str = "org.freedesktop.NetworkManager";
pub const NM_PATH: &str = "/org/freedesktop/NetworkManager";
pub const NM_DEVICE_TYPE_WIFI: u32 = 2;
pub const NM_DEVICE_TYPE_MODEM: u32 = 8;
pub const NM_WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
pub const NM_802_11_MODE_AP: u32 = 3;
pub const MM: &str = "org.freedesktop.ModemManager1";
pub const MM_PATH: &str = "/org/freedesktop/ModemManager1";
pub const UPOWER_PATH: &str = "/org/freedesktop/UPower";
pub const BLUEZ_PATH: &str = "/org/bluez";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";

type Objects = HashMap<Path<'static>, HashMap<String, PropMap>>;

fn proxy<'a>(bus: &'a Connection, service: &'a str, path: &'a str) -> Proxy<'a, &'a Connection> {
    bus.with_proxy(service, path, TIMEOUT)
}

/// Whether the service called `name` sent this. A rule with that name as its
/// sender keeps out what others send to everyone, and lets in what they send
/// to this connection alone.
pub fn is_from(bus: &Connection, said: &Message, name: &str) -> bool {
    const BUS: &str = "org.freedesktop.DBus";
    let owner: Result<(String,), _> =
        proxy(bus, BUS, "/org/freedesktop/DBus").method_call(BUS, "GetNameOwner", (name,));
    let by = said.sender();
    owner.is_ok_and(|(owner,)| by.is_some_and(|by| *by == *owner))
}

/// What the rail shows from the system bus `bus`.
pub fn read(bus: &Connection) -> Status {
    let radios = Radios::read(bus);
    Status {
        battery: battery(bus).ok().flatten(),
        wifi: radios.wifi.and_then(|on| wifi_state(bus, on).ok()),
        cellular: cellular(bus).ok().flatten(),
        ..Status::default()
    }
}

/// Whether each radio is on. `None` for one the machine doesn't have.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Radios {
    pub wifi: Option<bool>,
    pub cellular: Option<bool>,
    pub bluetooth: Option<bool>,
}

impl Radios {
    pub fn read(bus: &Connection) -> Self {
        let (wifi, cellular) = radios(bus).unwrap_or_default();
        Self {
            wifi,
            cellular,
            bluetooth: bluetooth(bus).ok().flatten().map(|(_, on)| on),
        }
    }

    /// Airplane mode has no service of its own: it is on while every radio
    /// there is is off. `None` without a Wi-Fi or mobile radio.
    pub fn airplane(&self) -> Option<bool> {
        let any_radio = self.wifi.is_some() || self.cellular.is_some();
        let on = [self.wifi, self.cellular, self.bluetooth].contains(&Some(true));
        any_radio.then_some(!on)
    }
}

/// Calls `send` with the status now and whenever it changes, from a thread
/// of its own. Without a system bus only Tailscale changes.
pub fn watch(send: impl Fn(Status) + Send + 'static) {
    let (changed, rx) = mpsc::channel();
    thread::spawn(move || {
        let bus = Connection::new_system().ok();
        // Kept, so the polls still wait without a bus to forward signals.
        let _poll = changed.clone();
        if let Ok(signals) = Connection::new_system() {
            let paths = [UPOWER_PATH, NM_PATH, MM_PATH, BLUEZ_PATH];
            thread::spawn(move || forward(signals, &paths, changed));
        }
        let read_bus = || bus.as_ref().map(read).unwrap_or_default();
        let mut system = read_bus();
        let mut read_at = Instant::now();
        let mut last = None;
        loop {
            let status = Status {
                tailscale: crate::tailscale::read(),
                ..system.clone()
            };
            if last.as_ref() != Some(&status) {
                send(status.clone());
                last = Some(status);
            }
            // A phone's rail is up all day: nothing wakes it every other
            // second for a tailscaled that is not there.
            let wait = if crate::tailscale::there() {
                POLL
            } else {
                REREAD
            };
            let news = match rx.recv_timeout(wait) {
                Ok(()) => {
                    thread::sleep(SETTLE);
                    rx.try_iter().for_each(drop);
                    true
                }
                Err(_) => read_at.elapsed() >= REREAD,
            };
            if news {
                system = read_bus();
                read_at = Instant::now();
            }
        }
    });
}

/// Signals `changed` for every property change under `paths`.
fn forward(bus: Connection, paths: &[&'static str], changed: mpsc::Sender<()>) {
    for &path in paths {
        let mut rule =
            MatchRule::new_signal("org.freedesktop.DBus.Properties", "PropertiesChanged");
        rule.path = Some(path.into());
        rule.path_is_namespace = true;
        let changed = changed.clone();
        let _ = bus.add_match(rule, move |_: (), _, _| changed.send(()).is_ok());
    }
    while bus.process(Duration::from_secs(3600)).is_ok() {}
}

/// Percent, and whether it is plugged in. `None` without a battery.
pub fn battery(bus: &Connection) -> Result<Option<(f32, bool)>, dbus::Error> {
    const DEVICE: &str = "org.freedesktop.UPower.Device";
    let device = proxy(
        bus,
        "org.freedesktop.UPower",
        "/org/freedesktop/UPower/devices/DisplayDevice",
    );
    if !device.get::<bool>(DEVICE, "IsPresent")? {
        return Ok(None);
    }
    let percent = device.get::<f64>(DEVICE, "Percentage")? as f32;
    // Charging, fully charged, or plugged in but not charging.
    let plugged_in = matches!(device.get::<u32>(DEVICE, "State")?, 1 | 4 | 5);
    Ok(Some((percent, plugged_in)))
}

/// NetworkManager's devices and their kinds.
pub fn nm_devices(bus: &Connection) -> Result<Vec<(Path<'static>, u32)>, dbus::Error> {
    let (paths,): (Vec<Path<'static>>,) =
        proxy(bus, NM, NM_PATH).method_call(NM, "GetDevices", ())?;
    paths
        .into_iter()
        .map(|path| {
            let kind =
                proxy(bus, NM, &path).get("org.freedesktop.NetworkManager.Device", "DeviceType")?;
            Ok((path, kind))
        })
        .collect()
}

/// Whether the Wi-Fi and mobile radios are on, for the kinds of device there are.
fn radios(bus: &Connection) -> Result<(Option<bool>, Option<bool>), dbus::Error> {
    let devices = nm_devices(bus)?;
    let radio = |kind: u32, property: &str| -> Result<Option<bool>, dbus::Error> {
        if devices.iter().any(|(_, k)| *k == kind) {
            Ok(Some(proxy(bus, NM, NM_PATH).get(NM, property)?))
        } else {
            Ok(None)
        }
    };
    Ok((
        radio(NM_DEVICE_TYPE_WIFI, "WirelessEnabled")?,
        radio(NM_DEVICE_TYPE_MODEM, "WwanEnabled")?,
    ))
}

/// The connected access point's strength.
pub fn wifi(bus: &Connection) -> Result<Option<u8>, dbus::Error> {
    for (path, kind) in nm_devices(bus)? {
        if kind != NM_DEVICE_TYPE_WIFI {
            continue;
        }
        let device = proxy(bus, NM, &path);
        // A hotspot's own access point is not a signal.
        if device.get::<u32>(NM_WIRELESS, "Mode")? == NM_802_11_MODE_AP {
            continue;
        }
        let ap: Path = device.get(NM_WIRELESS, "ActiveAccessPoint")?;
        if &*ap != "/" {
            return proxy(bus, NM, &ap)
                .get("org.freedesktop.NetworkManager.AccessPoint", "Strength")
                .map(Some);
        }
    }
    Ok(None)
}

/// The Wi-Fi radio's state, `on` as NetworkManager has it.
pub fn wifi_state(bus: &Connection, on: bool) -> Result<Wifi, dbus::Error> {
    /// NM_DEVICE_STATE_PREPARE up to _SECONDARIES, and _ACTIVATED.
    const CONNECTING: std::ops::RangeInclusive<u32> = 40..=90;
    const ACTIVATED: u32 = 100;
    /// NM_CONNECTIVITY_NONE up to _LIMITED; 0 is unknown, as with the check off.
    const OFFLINE: std::ops::RangeInclusive<u32> = 1..=3;
    if !on {
        return Ok(Wifi::Off);
    }
    let mut state = Wifi::Searching;
    for (path, kind) in nm_devices(bus)? {
        if kind != NM_DEVICE_TYPE_WIFI {
            continue;
        }
        let device = proxy(bus, NM, &path);
        if device.get::<u32>(NM_WIRELESS, "Mode")? == NM_802_11_MODE_AP {
            continue;
        }
        match device.get::<u32>("org.freedesktop.NetworkManager.Device", "State")? {
            ACTIVATED => {
                let online = !OFFLINE.contains(&proxy(bus, NM, NM_PATH).get(NM, "Connectivity")?);
                let strength = wifi(bus)?.unwrap_or(0);
                return Ok(Wifi::Connected { strength, online });
            }
            s if CONNECTING.contains(&s) => state = Wifi::Connecting,
            _ => {}
        }
    }
    Ok(state)
}

/// The modem to show of several: a registered one by its signal, then one
/// searching, then one with no service. A second, failed modem (the unused
/// SIM slot) reads as off, and the map's order changes from read to read.
fn modem_rank(cellular: &Cellular) -> (u8, u8) {
    match *cellular {
        Cellular::Off => (0, 0),
        Cellular::NoService => (1, 0),
        Cellular::Searching => (2, 0),
        Cellular::Registered { quality } => (3, quality),
    }
}

/// A modem by ModemManager's `State` and its signal quality.
fn modem_state(state: i32, quality: u8) -> Cellular {
    /// MM_MODEM_STATE_ENABLED: on, and registered nowhere.
    const ENABLED: i32 = 6;
    const SEARCHING: i32 = 7;
    match state {
        ..ENABLED => Cellular::Off,
        ENABLED => Cellular::NoService,
        SEARCHING => Cellular::Searching,
        _ => Cellular::Registered { quality },
    }
}

pub fn cellular(bus: &Connection) -> Result<Option<Cellular>, dbus::Error> {
    const MODEM: &str = "org.freedesktop.ModemManager1.Modem";
    /// MM_MODEM_LOCK_NONE; higher values ask for a PIN or PUK.
    const LOCK_NONE: u32 = 1;
    let (objects,): (Objects,) =
        proxy(bus, MM, MM_PATH).method_call(OBJECT_MANAGER, "GetManagedObjects", ())?;
    let read = |path: &Path| -> Result<Option<Cellular>, dbus::Error> {
        let modem = proxy(bus, MM, path);
        let sim: Path = modem.get(MODEM, "Sim")?;
        if &*sim == "/" || modem.get::<u32>(MODEM, "UnlockRequired")? > LOCK_NONE {
            return Ok(None);
        }
        let (quality, _recent): (u32, bool) = modem.get(MODEM, "SignalQuality")?;
        let state: i32 = modem.get(MODEM, "State")?;
        Ok(Some(modem_state(state, quality.min(100) as u8)))
    };
    Ok(objects
        .keys()
        .filter_map(|path| read(path).ok().flatten())
        .max_by_key(modem_rank))
}

/// BlueZ's first adapter, and whether it's powered.
pub fn bluetooth(bus: &Connection) -> Result<Option<(Path<'static>, bool)>, dbus::Error> {
    let (objects,): (Objects,) =
        proxy(bus, "org.bluez", "/").method_call(OBJECT_MANAGER, "GetManagedObjects", ())?;
    Ok(objects.into_iter().find_map(|(path, interfaces)| {
        let powered = prop_cast::<bool>(interfaces.get("org.bluez.Adapter1")?, "Powered")?;
        Some((path, *powered))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_modem_is_off_until_enabled_and_registered_from_there_on() {
        let states = [-1, 3, 5, 6, 7, 8, 11].map(|s| modem_state(s, 40));
        let registered = Cellular::Registered { quality: 40 };
        assert_eq!(states[..3], [Cellular::Off; 3]);
        assert_eq!(states[3..5], [Cellular::NoService, Cellular::Searching]);
        assert_eq!(states[5..], [registered; 2]);
    }

    #[test]
    fn the_strongest_registered_modem_is_the_one_shown() {
        let weak = Cellular::Registered { quality: 10 };
        let strong = Cellular::Registered { quality: 70 };
        let best = |modems: &[Cellular]| modems.iter().copied().max_by_key(modem_rank);
        assert_eq!(best(&[Cellular::Off, weak, strong]), Some(strong));
        assert_eq!(best(&[Cellular::Searching, weak]), Some(weak));
        assert_eq!(
            best(&[Cellular::Off, Cellular::NoService, Cellular::Searching]),
            Some(Cellular::Searching)
        );
    }

    #[test]
    fn airplane_is_every_radio_off_and_needs_one_to_turn_off() {
        let airplane = |wifi, cellular, bluetooth| {
            let radios = Radios {
                wifi,
                cellular,
                bluetooth,
            };
            radios.airplane()
        };
        assert_eq!(airplane(None, None, Some(false)), None);
        assert_eq!(airplane(Some(false), None, None), Some(true));
        assert_eq!(airplane(Some(false), Some(false), Some(true)), Some(false));
        assert_eq!(airplane(Some(true), None, Some(false)), Some(false));
    }
}
