//! BlueZ on the system bus: read into a [`Snapshot`], and asked to do what
//! a [`Call`] says.

use std::collections::HashMap;
use std::time::Duration;

use dbus::arg::{prop_cast, PropMap};
use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::blocking::{Connection, Proxy};
use dbus::Path;

use crate::device::{Absent, Blocked, Device, Snapshot};
use crate::tool::{Call, Failure, Op};

pub(crate) const BLUEZ: &str = "org.bluez";
pub(crate) const ADAPTER: &str = "org.bluez.Adapter1";
pub(crate) const DEVICE: &str = "org.bluez.Device1";
pub(crate) const BATTERY: &str = "org.bluez.Battery1";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";

const TIMEOUT: Duration = Duration::from_secs(2);
/// A device in range answers a connect in well under this, and one that
/// doesn't is said to be off or away.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Pairing waits on the user comparing or typing a code.
const PAIR_TIMEOUT: Duration = Duration::from_secs(90);
/// Where the kernel says what holds a radio off.
const RFKILL: &str = "/sys/class/rfkill";

type Objects = HashMap<Path<'static>, HashMap<String, PropMap>>;

impl From<dbus::Error> for Failure {
    fn from(error: dbus::Error) -> Self {
        Failure::new(error.name().unwrap_or(""), error.message().unwrap_or(""))
    }
}

pub(crate) struct Bluez {
    bus: Connection,
    /// The default adapter the last read found.
    adapter: Option<Path<'static>>,
    /// The connection has gone: a new one is needed.
    dead: bool,
}

impl Bluez {
    pub fn new() -> Result<Self, dbus::Error> {
        Ok(Bluez {
            bus: Connection::new_system()?,
            adapter: None,
            dead: false,
        })
    }

    fn proxy<'a>(&'a self, path: &'a str, timeout: Duration) -> Proxy<'a, &'a Connection> {
        self.bus.with_proxy(BLUEZ, path, timeout)
    }

    /// Whether the connection has gone, so that nothing more can be read
    /// on it.
    pub fn dead(&self) -> bool {
        self.dead
    }

    /// The device at `address` on the default adapter, by its path.
    pub fn path(&self, address: &str) -> Option<Path<'static>> {
        let adapter = self.adapter.as_ref()?;
        Path::new(format!("{adapter}/dev_{}", address.replace(':', "_"))).ok()
    }

    /// What BlueZ says now, or why there is nothing; `None` when it
    /// couldn't be read for now, such as a reply too slow during a scan,
    /// with bluetoothd still there.
    pub fn read(&mut self) -> Option<Result<Snapshot, Absent>> {
        let read: Result<(Objects,), _> =
            self.proxy("/", TIMEOUT)
                .method_call(OBJECT_MANAGER, "GetManagedObjects", ());
        let objects = match read {
            Ok((objects,)) => objects,
            Err(e) if gone(e.name().unwrap_or("")) => {
                self.adapter = None;
                self.dead = disconnected(e.name().unwrap_or(""));
                return Some(Err(Absent::Daemon));
            }
            Err(_) => return None,
        };
        Some(self.adapter(objects))
    }

    fn adapter(&mut self, objects: Objects) -> Result<Snapshot, Absent> {
        // The default adapter is the first: hci0, as a rule.
        let mut adapters: Vec<&Path> = (objects.iter())
            .filter(|(_, interfaces)| interfaces.contains_key(ADAPTER))
            .map(|(path, _)| path)
            .collect();
        adapters.sort();
        let Some(&path) = adapters.first() else {
            self.adapter = None;
            return Err(Absent::Adapter);
        };
        let adapter = &objects[path][ADAPTER];
        let flag = |props: &PropMap, key| prop_cast::<bool>(props, key).copied().unwrap_or(false);
        let powered = flag(adapter, "Powered");
        // BlueZ says a radio rfkill holds off is `off-blocked`, since 5.66;
        // which block it is, only the kernel says.
        let held = prop_cast::<String>(adapter, "PowerState").map(String::as_str);
        let blocked = match (powered, held) {
            (true, _) => None,
            (false, Some("off-blocked")) => Some(rfkill().unwrap_or(Blocked::Airplane)),
            (false, _) => rfkill(),
        };
        let devices = objects
            .values()
            .filter_map(|interfaces| {
                let props = interfaces.get(DEVICE)?;
                if prop_cast::<Path>(props, "Adapter") != Some(path) {
                    return None;
                }
                let text = |key| prop_cast::<String>(props, key).cloned();
                let address = text("Address")?;
                let battery = interfaces.get(BATTERY);
                Some(Device {
                    alias: text("Alias").unwrap_or_else(|| address.clone()),
                    named: props.contains_key("Name"),
                    icon: text("Icon"),
                    paired: flag(props, "Paired"),
                    trusted: flag(props, "Trusted"),
                    connected: flag(props, "Connected"),
                    rssi: prop_cast::<i16>(props, "RSSI").copied(),
                    battery: battery.and_then(|b| prop_cast::<u8>(b, "Percentage").copied()),
                    address,
                })
            })
            .collect();
        let snapshot = Snapshot {
            adapter: path.rsplit('/').next().unwrap_or("hci0").to_string(),
            powered,
            blocked,
            discovering: flag(adapter, "Discovering"),
            devices,
        };
        self.adapter = Some(path.clone());
        Ok(snapshot)
    }

    /// Asks BlueZ for what `call` says. The long calls, and what isn't
    /// BlueZ's, aren't made here.
    pub fn call(&mut self, call: &Call) -> Result<(), Failure> {
        let not_ready = || Failure::new("org.bluez.Error.NotReady", "no adapter");
        let adapter = self.adapter.clone().ok_or_else(not_ready)?;
        let on_adapter = self.proxy(&adapter, CONNECT_TIMEOUT);
        let device = |address: &str| self.path(address).ok_or_else(not_ready);
        match call {
            Call::Power(on) => on_adapter.set(ADAPTER, "Powered", *on)?,
            // The scan is this connection's: BlueZ ends it if it goes.
            Call::Discover(true) => on_adapter.method_call(ADAPTER, "StartDiscovery", ())?,
            Call::Discover(false) => on_adapter.method_call(ADAPTER, "StopDiscovery", ())?,
            Call::Trust(address) => {
                let path = device(address)?;
                self.proxy(&path, TIMEOUT).set(DEVICE, "Trusted", true)?
            }
            Call::CancelPairing(address) => {
                let path = device(address)?;
                self.proxy(&path, TIMEOUT)
                    .method_call(DEVICE, "CancelPairing", ())?
            }
            Call::Forget(address) => {
                let path = device(address)?;
                on_adapter.method_call(ADAPTER, "RemoveDevice", (path,))?
            }
            Call::Connect(_)
            | Call::Disconnect(_)
            | Call::Pair(_)
            | Call::Reply { .. }
            | Call::Authorize { .. }
            | Call::Notify(_) => {}
        }
        Ok(())
    }
}

/// One of the long calls on the device at `path`, made on a connection of
/// its own so the tool goes on hearing BlueZ, and its agent being asked
/// things, while it waits.
pub(crate) fn long(op: Op, path: &Path<'static>) -> Result<(), Failure> {
    let bus = Connection::new_system()?;
    let (method, timeout) = match op {
        Op::Connect => ("Connect", CONNECT_TIMEOUT),
        Op::Disconnect => ("Disconnect", CONNECT_TIMEOUT),
        Op::Pair => ("Pair", PAIR_TIMEOUT),
    };
    bus.with_proxy(BLUEZ, path, timeout)
        .method_call::<(), _, _, _>(DEVICE, method, ())?;
    Ok(())
}

/// What holds the Bluetooth radio off, as the kernel's rfkill says: a
/// switch on the machine before a soft block, which is airplane mode.
fn rfkill() -> Option<Blocked> {
    let read = |dir: &std::path::Path, name| {
        std::fs::read_to_string(dir.join(name)).map(|s| s.trim().to_string())
    };
    let mut blocked = None;
    for entry in std::fs::read_dir(RFKILL).ok()?.flatten() {
        let dir = entry.path();
        if read(&dir, "type").ok().as_deref() != Some("bluetooth") {
            continue;
        }
        if read(&dir, "hard").ok().as_deref() == Some("1") {
            return Some(Blocked::Hardware);
        }
        if read(&dir, "soft").ok().as_deref() == Some("1") {
            blocked = Some(Blocked::Airplane);
        }
    }
    blocked
}

/// Whether a failed call means bluetoothd isn't on the bus, or the bus
/// itself has gone, rather than that it was slow to answer.
pub(crate) fn gone(error: &str) -> bool {
    ["ServiceUnknown", "NameHasNoOwner", "Disconnected"]
        .iter()
        .any(|gone| error.rsplit('.').next() == Some(gone))
}

/// Whether a failed call means this connection to the bus has gone.
pub(crate) fn disconnected(error: &str) -> bool {
    error.rsplit('.').next() == Some("Disconnected")
}

/// The address a device's path ends with: `…/dev_AC_80_0A_3F_12_9E`.
pub(crate) fn address(path: &str) -> Option<String> {
    let end = path.rsplit('/').next()?.strip_prefix("dev_")?;
    Some(end.replace('_', ":"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_s_path_ends_with_its_address() {
        assert_eq!(
            address("/org/bluez/hci0/dev_AC_80_0A_3F_12_9E").as_deref(),
            Some("AC:80:0A:3F:12:9E")
        );
        assert_eq!(address("/org/bluez/hci0"), None);
    }

    #[test]
    fn only_bluetoothd_leaving_the_bus_is_bluetoothd_gone() {
        assert!(gone("org.freedesktop.DBus.Error.ServiceUnknown"));
        assert!(gone("org.freedesktop.DBus.Error.NameHasNoOwner"));
        assert!(gone("org.freedesktop.DBus.Error.Disconnected"));
        // A reply too slow under a scan's load is not.
        assert!(!gone("org.freedesktop.DBus.Error.NoReply"));
        assert!(!gone("org.freedesktop.DBus.Error.Timeout"));
        assert!(!gone("org.bluez.Error.Failed"));
        // Only the bus going calls for a new connection.
        assert!(disconnected("org.freedesktop.DBus.Error.Disconnected"));
        assert!(!disconnected("org.freedesktop.DBus.Error.ServiceUnknown"));
        assert!(!disconnected("org.freedesktop.DBus.Error.NoReply"));
    }

    #[test]
    fn a_d_bus_error_is_a_failure_by_its_name() {
        let error = dbus::Error::new_custom("org.bluez.Error.Failed", "br-connection-page-timeout");
        let failure = Failure::from(error);
        assert_eq!(failure.name, "org.bluez.Error.Failed");
        assert_eq!(failure.message, "br-connection-page-timeout");
    }
}
