//! NetworkManager on the system bus: read into a [`Snapshot`], and asked to
//! do what a [`Call`] says.

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::time::Duration;

use dbus::arg::{prop_cast, PropMap, RefArg, Variant};
use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::blocking::{Connection, Proxy};
use dbus::Path;
use sc_controls_model::ExposeSecret;

use crate::net::{AccessPoint, Security, Snapshot};
use crate::tool::Call;

pub(crate) const NM: &str = "org.freedesktop.NetworkManager";
pub(crate) const NM_PATH: &str = "/org/freedesktop/NetworkManager";
pub(crate) const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
pub(crate) const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
pub(crate) const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
pub(crate) const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
pub(crate) const CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";
pub(crate) const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";

/// The settings a profile is made of.
pub(crate) const WIFI: &str = "802-11-wireless";
pub(crate) const WIFI_SECURITY: &str = "802-11-wireless-security";

const DEVICE_TYPE_WIFI: u32 = 2;
const MODE_AP: u32 = 3;

const TIMEOUT: Duration = Duration::from_secs(2);
/// A call that changes something: polkit answers at once, the rest may not.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// Where sign-in goes when NetworkManager names no check of its own.
const CHECK: &str = "http://nmcheck.gnome.org/";

/// Why a call came to nothing.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// polkit said no.
    Denied,
    Failed,
}

impl From<dbus::Error> for Refusal {
    fn from(error: dbus::Error) -> Self {
        let denied = ["PermissionDenied", "AccessDenied", "NotAuthorized"];
        match error.name() {
            Some(name) if denied.iter().any(|d| name.ends_with(d)) => Refusal::Denied,
            _ => Refusal::Failed,
        }
    }
}

type Settings = HashMap<String, PropMap>;

fn variant<T: RefArg + 'static>(value: T) -> Variant<Box<dyn RefArg>> {
    Variant(Box::new(value))
}

fn root() -> Path<'static> {
    Path::from("/")
}

pub(crate) struct Nm {
    bus: Connection,
    /// The wireless device the last read found.
    device: Option<Path<'static>>,
    /// Each SSID's strongest access point.
    aps: HashMap<Vec<u8>, Path<'static>>,
    /// The saved Wi-Fi profiles in range or not, and their SSIDs.
    profiles: Vec<(Path<'static>, Vec<u8>)>,
    /// What each profile is: its SSID if it is a Wi-Fi network's. Kept from
    /// read to read, until [`Nm::forget_profiles`].
    known: HashMap<Path<'static>, Option<Vec<u8>>>,
}

impl Nm {
    pub fn new() -> Result<Self, dbus::Error> {
        Ok(Nm {
            bus: Connection::new_system()?,
            device: None,
            aps: HashMap::new(),
            profiles: Vec::new(),
            known: HashMap::new(),
        })
    }

    pub fn device(&self) -> Option<&str> {
        self.device.as_deref()
    }

    /// A profile was edited: its SSID is to be read again.
    pub fn forget_profiles(&mut self) {
        self.known.clear();
    }

    fn proxy<'a>(&'a self, path: &'a str) -> Proxy<'a, &'a Connection> {
        self.bus.with_proxy(NM, path, TIMEOUT)
    }

    /// What NetworkManager says now. `None` with no wireless device, or no
    /// NetworkManager.
    pub fn read(&mut self) -> Option<Snapshot> {
        let snapshot = self.try_read().ok().flatten();
        if snapshot.is_none() {
            self.device = None;
        }
        snapshot
    }

    fn try_read(&mut self) -> Result<Option<Snapshot>, dbus::Error> {
        let profiles = self.read_profiles()?;
        let nm = self.proxy(NM_PATH);
        let (devices,): (Vec<Path<'static>>,) = nm.method_call(NM, "GetDevices", ())?;
        // The first wireless device that isn't a hotspot, or else the hotspot.
        let (mut station, mut hotspot) = (None, None);
        for path in devices {
            let device = self.proxy(&path);
            if device.get::<u32>(DEVICE, "DeviceType")? != DEVICE_TYPE_WIFI {
                continue;
            }
            if device.get::<u32>(WIRELESS, "Mode")? != MODE_AP {
                station = Some(path);
                break;
            }
            hotspot.get_or_insert(path);
        }
        let is_hotspot = station.is_none();
        let Some(path) = station.or(hotspot) else {
            return Ok(None);
        };

        let device = self.proxy(&path);
        let mut snapshot = Snapshot {
            device: device.get(DEVICE, "Interface")?,
            enabled: nm.get(NM, "WirelessEnabled")?,
            hardware_enabled: nm.get(NM, "WirelessHardwareEnabled")?,
            hotspot: is_hotspot,
            state: device.get(DEVICE, "State")?,
            connectivity: nm.get(NM, "Connectivity")?,
            active: None,
            access_points: Vec::new(),
            saved: profiles.iter().map(|(_, ssid)| ssid.clone()).collect(),
        };

        let mut aps: HashMap<Vec<u8>, (u8, Path<'static>)> = HashMap::new();
        if !is_hotspot {
            let active: Path = device.get(WIRELESS, "ActiveAccessPoint")?;
            let paths: Vec<Path<'static>> = device.get(WIRELESS, "AccessPoints")?;
            for ap in paths {
                // One that has gone since the list was made is just gone.
                let Ok(props) = self.proxy(&ap).get_all(ACCESS_POINT) else {
                    continue;
                };
                let number = |key| prop_cast::<u32>(&props, key).copied().unwrap_or(0);
                let point = AccessPoint {
                    ssid: prop_cast::<Vec<u8>>(&props, "Ssid")
                        .cloned()
                        .unwrap_or_default(),
                    strength: prop_cast::<u8>(&props, "Strength").copied().unwrap_or(0),
                    flags: number("Flags"),
                    wpa_flags: number("WpaFlags"),
                    rsn_flags: number("RsnFlags"),
                };
                if ap == active {
                    snapshot.active = Some(point.ssid.clone());
                }
                match aps.get(&point.ssid) {
                    Some((strength, _)) if *strength >= point.strength => {}
                    _ => {
                        aps.insert(point.ssid.clone(), (point.strength, ap));
                    }
                }
                snapshot.access_points.push(point);
            }
            // Early in a join there is a profile coming up and no access
            // point yet.
            if snapshot.active.is_none() {
                let coming: Path = device.get(DEVICE, "ActiveConnection")?;
                if coming != root() {
                    let profile: Result<Path, _> = self.proxy(&coming).get(ACTIVE, "Connection");
                    snapshot.active = profile.ok().and_then(|profile| {
                        let found = profiles.iter().find(|(path, _)| *path == profile);
                        found.map(|(_, ssid)| ssid.clone())
                    });
                }
            }
        }

        self.device = Some(path);
        self.aps = aps.into_iter().map(|(ssid, (_, ap))| (ssid, ap)).collect();
        self.profiles = profiles;
        Ok(Some(snapshot))
    }

    /// The saved profiles that are Wi-Fi networks to join.
    fn read_profiles(&mut self) -> Result<Vec<(Path<'static>, Vec<u8>)>, dbus::Error> {
        let (paths,): (Vec<Path<'static>>,) =
            self.proxy(SETTINGS_PATH)
                .method_call(SETTINGS, "ListConnections", ())?;
        self.known.retain(|path, _| paths.contains(path));
        for path in &paths {
            if self.known.contains_key(path) {
                continue;
            }
            let settings: Result<(Settings,), _> =
                self.proxy(path).method_call(CONNECTION, "GetSettings", ());
            let ssid = settings.ok().and_then(|(settings,)| {
                let wifi = settings.get(WIFI)?;
                // A hotspot's profile is not a network in range.
                match prop_cast::<String>(wifi, "mode").map(String::as_str) {
                    Some("ap") => None,
                    _ => prop_cast::<Vec<u8>>(wifi, "ssid").cloned(),
                }
            });
            self.known.insert(path.clone(), ssid);
        }
        Ok(paths
            .into_iter()
            .filter_map(|path| {
                let ssid = self.known.get(&path)?.clone()?;
                Some((path, ssid))
            })
            .collect())
    }

    /// Asks NetworkManager for what `call` says. An answer to its own
    /// question is not asked here: that is the agent's to give.
    pub fn call(&mut self, call: &Call) -> Result<(), Refusal> {
        let nm = self.bus.with_proxy(NM, NM_PATH, CALL_TIMEOUT);
        let device = self.device.clone().ok_or(Refusal::Failed)?;
        let on_device = self.bus.with_proxy(NM, &device, CALL_TIMEOUT);
        match call {
            Call::Radio(on) => nm.set(NM, "WirelessEnabled", *on)?,
            Call::Scan => {
                on_device.method_call::<(), _, _, _>(WIRELESS, "RequestScan", (PropMap::new(),))?
            }
            Call::Activate { ssid } => {
                let found = self.profiles.iter().find(|(_, saved)| saved == ssid);
                let (profile, _) = found.ok_or(Refusal::Failed)?;
                let _: (Path,) =
                    nm.method_call(NM, "ActivateConnection", (profile, &device, root()))?;
            }
            Call::Join {
                ssid,
                security,
                psk,
            } => {
                let ap = self.aps.get(ssid).cloned().unwrap_or_else(root);
                let mut settings: HashMap<&str, PropMap> = HashMap::new();
                // No `permissions` and no `psk-flags`: a system profile, which
                // connects again before anyone logs in.
                let mut connection = PropMap::new();
                connection.insert("id".into(), variant(crate::name(ssid)));
                connection.insert("type".into(), variant(WIFI.to_string()));
                settings.insert("connection", connection);
                let mut wifi = PropMap::new();
                wifi.insert("ssid".into(), variant(ssid.clone()));
                settings.insert(WIFI, wifi);
                if let Some(psk) = psk {
                    let key_mgmt = match security {
                        Security::Wpa3 => "sae",
                        _ => "wpa-psk",
                    };
                    let mut secured = PropMap::new();
                    secured.insert("key-mgmt".into(), variant(key_mgmt.to_string()));
                    secured.insert("psk".into(), variant(psk.expose_secret().to_string()));
                    settings.insert(WIFI_SECURITY, secured);
                }
                let mut options = PropMap::new();
                options.insert("persist".into(), variant("disk".to_string()));
                let _: (Path, Path, PropMap) = nm.method_call(
                    NM,
                    "AddAndActivateConnection2",
                    (settings, &device, ap, options),
                )?;
            }
            Call::Disconnect => on_device.method_call::<(), _, _, _>(DEVICE, "Disconnect", ())?,
            Call::Forget { ssid } => {
                // Every profile for it, or it would still be known.
                for (profile, _) in self.profiles.iter().filter(|(_, saved)| saved == ssid) {
                    self.bus
                        .with_proxy(NM, profile, CALL_TIMEOUT)
                        .method_call::<(), _, _, _>(CONNECTION, "Delete", ())?;
                }
            }
            Call::OpenPortal => {
                // The check's own address, never one the network gives. The
                // portal redirects it.
                let uri: String = nm.get(NM, "ConnectivityCheckUri").unwrap_or_default();
                let uri = match uri.starts_with("http://") {
                    true => uri,
                    false => CHECK.to_string(),
                };
                let child = Command::new("xdg-open")
                    .arg(uri)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
                let mut child = child.map_err(|_| Refusal::Failed)?;
                std::thread::spawn(move || child.wait());
            }
            Call::Secrets { .. } => {}
        }
        Ok(())
    }
}
