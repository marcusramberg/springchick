//! UPower for the battery, NetworkManager and ModemManager for the radios,
//! BlueZ for Bluetooth and airplane mode: all on the system bus. A service
//! that isn't there is left out. The volume and Tailscale have no bus
//! signals here, so `watch` polls them.

use std::collections::HashMap;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use dbus::arg::{prop_cast, PropMap};
use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::blocking::{Connection, Proxy};
use dbus::message::MatchRule;
use dbus::Path;

use crate::{Bluetooth, Status, Wifi};

const TIMEOUT: Duration = Duration::from_secs(2);
/// Read anyway this often, for services that started or stopped meanwhile.
const REREAD: Duration = Duration::from_secs(60);
/// Changes come in bursts; this collects one before reading.
const SETTLE: Duration = Duration::from_millis(50);
/// How often the volume and Tailscale are read.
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

/// What the rail shows from the system bus `bus`.
pub fn read(bus: &Connection) -> Status {
    let (wifi_on, cellular_on) = radios(bus).unwrap_or_default();
    let bluetooth = bluetooth_state(bus).ok().flatten();
    let bluetooth_on = bluetooth.map(|b| b != Bluetooth::Off);
    Status {
        battery: battery(bus).ok().flatten(),
        wifi: wifi_on.and_then(|on| wifi_state(bus, on).ok()),
        cellular: cellular(bus).ok().flatten(),
        airplane: airplane(wifi_on, cellular_on, bluetooth_on) == Some(true),
        offline: offline(bus).unwrap_or(false),
        bluetooth,
        ..Status::default()
    }
}

/// Airplane mode has no service of its own: it is on while every radio
/// there is is off. `None` without a Wi-Fi or mobile radio.
pub fn airplane(
    wifi: Option<bool>,
    cellular: Option<bool>,
    bluetooth: Option<bool>,
) -> Option<bool> {
    let any_radio = wifi.is_some() || cellular.is_some();
    any_radio.then(|| wifi != Some(true) && cellular != Some(true) && bluetooth != Some(true))
}

/// Calls `send` with the status now and whenever it changes, from a thread
/// of its own. Without a system bus only the volume and Tailscale change.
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
                sound: crate::sound::read(),
                tailscale: crate::tailscale::read(),
                ..system.clone()
            };
            if last.as_ref() != Some(&status) {
                send(status.clone());
                last = Some(status);
            }
            let news = match rx.recv_timeout(POLL) {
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
pub fn radios(bus: &Connection) -> Result<(Option<bool>, Option<bool>), dbus::Error> {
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
                let online = !offline(bus)?;
                let strength = wifi(bus)?.unwrap_or(0);
                return Ok(Wifi::Connected { strength, online });
            }
            s if CONNECTING.contains(&s) => state = Wifi::Connecting,
            _ => {}
        }
    }
    Ok(state)
}

/// NM_CONNECTIVITY_NONE up to _LIMITED; 0 is unknown, as with the check off.
const OFFLINE: std::ops::RangeInclusive<u32> = 1..=3;

/// Whether NetworkManager's connectivity check fails.
pub fn offline(bus: &Connection) -> Result<bool, dbus::Error> {
    Ok(OFFLINE.contains(&proxy(bus, NM, NM_PATH).get(NM, "Connectivity")?))
}

/// Off, on, or on with a device connected. `None` without an adapter.
pub fn bluetooth_state(bus: &Connection) -> Result<Option<Bluetooth>, dbus::Error> {
    let (objects,): (Objects,) =
        proxy(bus, "org.bluez", "/").method_call(OBJECT_MANAGER, "GetManagedObjects", ())?;
    let property = |interface: &'static str, name: &'static str| {
        objects.values().filter_map(move |interfaces| {
            prop_cast::<bool>(interfaces.get(interface)?, name).copied()
        })
    };
    let Some(powered) = property("org.bluez.Adapter1", "Powered").next() else {
        return Ok(None);
    };
    Ok(Some(if !powered {
        Bluetooth::Off
    } else if property("org.bluez.Device1", "Connected").any(|c| c) {
        Bluetooth::Connected
    } else {
        Bluetooth::Idle
    }))
}

pub fn cellular(bus: &Connection) -> Result<Option<u8>, dbus::Error> {
    const MODEM: &str = "org.freedesktop.ModemManager1.Modem";
    /// MM_MODEM_LOCK_NONE; higher values ask for a PIN or PUK.
    const LOCK_NONE: u32 = 1;
    let (objects,): (Objects,) =
        proxy(bus, MM, MM_PATH).method_call(OBJECT_MANAGER, "GetManagedObjects", ())?;
    // The strongest: a second, failed modem (the unused SIM slot) reports 0,
    // and the map's order changes from read to read.
    let quality = |path: &Path| -> Result<Option<u8>, dbus::Error> {
        let modem = proxy(bus, MM, path);
        let sim: Path = modem.get(MODEM, "Sim")?;
        if &*sim == "/" || modem.get::<u32>(MODEM, "UnlockRequired")? > LOCK_NONE {
            return Ok(None);
        }
        let (quality, _recent): (u32, bool) = modem.get(MODEM, "SignalQuality")?;
        Ok(Some(quality.min(100) as u8))
    };
    Ok(objects
        .keys()
        .filter_map(|path| quality(path).ok().flatten())
        .max())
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
    fn airplane_is_every_radio_off_and_needs_one_to_turn_off() {
        assert_eq!(airplane(None, None, Some(false)), None);
        assert_eq!(airplane(Some(false), None, None), Some(true));
        assert_eq!(airplane(Some(false), Some(false), Some(true)), Some(false));
        assert_eq!(airplane(Some(true), None, Some(false)), Some(false));
    }
}
