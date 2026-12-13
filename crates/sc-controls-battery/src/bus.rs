//! The system bus: UPower, power-profiles-daemon and logind read into a
//! [`Snapshot`], and asked to do what a [`Call`] says.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dbus::arg::{prop_cast, OwnedFd, PropMap};
use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::blocking::{Connection, Proxy};
use dbus::Path;
use sc_controls_model::Point;

use crate::net::{
    history, Battery, Critical, Health, Hold, Inhibitor, Profiles, Reading, Snapshot, CHARGING,
};
use crate::tool::Call;

pub(crate) const UPOWER: &str = "org.freedesktop.UPower";
pub(crate) const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const DEVICE: &str = "org.freedesktop.UPower.Device";
const DISPLAY: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const DEVICE_TYPE_BATTERY: u32 = 2;
/// Where UPower is told at what charge to act.
const UPOWER_CONF: &str = "/etc/UPower/UPower.conf";
/// And what it does when it isn't told.
const PERCENTAGE_ACTION: f64 = 2.0;

/// power-profiles-daemon's name, path and interface: since 0.20, and the
/// one before, which a newer one still answers to.
pub(crate) const PROFILES: [(&str, &str); 2] = [
    (
        "org.freedesktop.UPower.PowerProfiles",
        "/org/freedesktop/UPower/PowerProfiles",
    ),
    ("net.hadess.PowerProfiles", "/net/hadess/PowerProfiles"),
];

pub(crate) const LOGIND: &str = "org.freedesktop.login1";
pub(crate) const LOGIND_PATH: &str = "/org/freedesktop/login1";
pub(crate) const MANAGER: &str = "org.freedesktop.login1.Manager";
/// Who keeps the computer awake, and why, as `systemd-inhibit --list` has it.
const WHO: &str = "Battery";
const WHY: &str = "kept awake from the Battery drawer";

/// A day of the charge, and more readings than UPower has in one, so that
/// it hands over each as it wrote it down.
const DAY: u32 = 86_400;
const EVERY_READING: u32 = 10_000;

const TIMEOUT: Duration = Duration::from_secs(2);
/// A call that changes something: polkit answers at once, the rest may not.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// Why a call came to nothing.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// polkit said no.
    Denied,
    Failed,
}

impl From<dbus::Error> for Refusal {
    fn from(error: dbus::Error) -> Self {
        let denied = [
            "PermissionDenied",
            "AccessDenied",
            "NotAuthorized",
            "InteractiveAuthorizationRequired",
        ];
        match error.name() {
            Some(name) if denied.iter().any(|d| name.ends_with(d)) => Refusal::Denied,
            _ => Refusal::Failed,
        }
    }
}

/// Seconds since 1970.
pub(crate) fn unix() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs())
}

/// The charge UPower acts at, from its configuration's text.
fn percentage_action(conf: &str) -> f64 {
    let lines = conf.lines().filter_map(|line| line.split_once('='));
    let set = lines.filter(|(key, _)| key.trim() == "PercentageAction");
    // Set twice, the last one stands.
    let mut values = set.filter_map(|(_, value)| value.trim().parse().ok());
    values.next_back().unwrap_or(PERCENTAGE_ACTION)
}

/// How much a read is to do about the history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Past {
    /// Nothing: the chart as it was last made.
    Kept,
    /// Make the chart again up to now, from what UPower last gave.
    Drawn,
    /// Ask UPower again first.
    Asked,
}

pub(crate) struct Bus {
    bus: Connection,
    /// Which of [`PROFILES`] answered last.
    profiles: usize,
    /// logind's inhibitor, for as long as the computer is kept awake.
    held: Option<OwnedFd>,
    /// UPower's history as last read, and the chart last made of it.
    readings: Vec<Reading>,
    series: Vec<Point>,
    critical: f64,
}

impl Bus {
    pub fn new() -> Result<Self, dbus::Error> {
        let conf = std::fs::read_to_string(UPOWER_CONF).unwrap_or_default();
        Ok(Bus {
            bus: Connection::new_system()?,
            profiles: 0,
            held: None,
            readings: Vec::new(),
            series: Vec::new(),
            critical: percentage_action(&conf),
        })
    }

    fn proxy<'a>(&'a self, name: &'a str, path: &'a str) -> Proxy<'a, &'a Connection> {
        self.bus.with_proxy(name, path, TIMEOUT)
    }

    /// What the bus says now, or nothing with no UPower to ask. `asleep`
    /// is when the computer was seen to sleep.
    pub fn read(&mut self, past: Past, asleep: &[(u64, u64)]) -> Option<Snapshot> {
        let battery = self.battery(past == Past::Asked).ok()?;
        let offset = chrono::Local::now().offset().local_minus_utc();
        // A desktop is asked nothing more.
        let Some(battery) = battery else {
            return Some(Snapshot {
                offset,
                ..Snapshot::default()
            });
        };
        if past != Past::Kept {
            let current = (battery.percent, battery.state == CHARGING);
            self.series = history(&self.readings, asleep, unix(), Some(current));
        }
        Some(Snapshot {
            history: self.series.clone(),
            battery: Some(battery),
            profiles: self.profiles(),
            inhibitors: self.inhibitors(),
            offset,
        })
    }

    /// The battery as UPower shows it, or none on a computer without one.
    fn battery(&mut self, fresh: bool) -> Result<Option<Battery>, dbus::Error> {
        let upower = self.proxy(UPOWER, UPOWER_PATH);
        let on_battery: bool = upower.get(UPOWER, "OnBattery")?;
        let display = self.proxy(UPOWER, DISPLAY).get_all(DEVICE)?;
        let is = |props: &PropMap, key| prop_cast::<bool>(props, key).copied().unwrap_or(false);
        let kind = |props: &PropMap| prop_cast::<u32>(props, "Type").copied();
        if !is(&display, "IsPresent") || kind(&display) != Some(DEVICE_TYPE_BATTERY) {
            return Ok(None);
        }
        let number = |props: &PropMap, key| prop_cast::<f64>(props, key).copied().unwrap_or(0.0);
        let seconds = |key| prop_cast::<i64>(&display, key).copied().unwrap_or(0).max(0) as u64;

        // Its health and its history are the battery's own, not the
        // display device's: the first that powers the computer.
        let (devices,): (Vec<Path<'static>>,) =
            upower.method_call(UPOWER, "EnumerateDevices", ())?;
        let own = devices.into_iter().find_map(|path| {
            let props = self.proxy(UPOWER, &path).get_all(DEVICE).ok()?;
            let ours = kind(&props) == Some(DEVICE_TYPE_BATTERY) && is(&props, "PowerSupply");
            ours.then_some((path, props))
        });
        let health = own.as_ref().map(|(_, props)| {
            let (full, design) = (
                number(props, "EnergyFull"),
                number(props, "EnergyFullDesign"),
            );
            let capacity = match number(props, "Capacity") {
                known if known > 0.0 => known,
                _ if design > 0.0 => 100.0 * full / design,
                _ => 0.0,
            };
            Health {
                capacity: capacity.min(100.0),
                full,
                design,
            }
        });
        let readings = own.as_ref().filter(|_| fresh).and_then(|(path, _)| {
            type History = (Vec<(u32, f64, u32)>,);
            let asked = ("charge", DAY, EVERY_READING);
            let battery = self.proxy(UPOWER, path);
            let (readings,): History = battery.method_call(DEVICE, "GetHistory", asked).ok()?;
            let reading = |(at, percent, state)| Reading {
                at: u64::from(at),
                percent,
                state,
            };
            Some(readings.into_iter().map(reading).collect())
        });

        let action: Result<(String,), _> = upower.method_call(UPOWER, "GetCriticalAction", ());
        let battery = Battery {
            percent: number(&display, "Percentage"),
            state: prop_cast::<u32>(&display, "State").copied().unwrap_or(0),
            on_battery,
            to_empty: seconds("TimeToEmpty"),
            to_full: seconds("TimeToFull"),
            health,
            critical: action.ok().map(|(action,)| Critical {
                percent: self.critical,
                action,
            }),
        };
        if let Some(readings) = readings {
            self.readings = readings;
        }
        Ok(Some(battery))
    }

    /// The profiles, from whichever name power-profiles-daemon goes by.
    fn profiles(&mut self) -> Option<Profiles> {
        let tried = [self.profiles, 1 - self.profiles];
        tried.into_iter().find_map(|which| {
            let (name, path) = PROFILES[which];
            let daemon = self.proxy(name, path);
            let active: String = daemon.get(name, "ActiveProfile").ok()?;
            let offered: Vec<PropMap> = daemon.get(name, "Profiles").ok()?;
            let holds: Vec<PropMap> = daemon.get(name, "ActiveProfileHolds").unwrap_or_default();
            let text = |props: &PropMap, key| prop_cast::<String>(props, key).cloned();
            let hold = |props: &PropMap| {
                Some(Hold {
                    profile: text(props, "Profile")?,
                    app: text(props, "ApplicationId").unwrap_or_default(),
                    reason: text(props, "Reason").unwrap_or_default(),
                })
            };
            let profiles = Profiles {
                active,
                offered: offered.iter().filter_map(|p| text(p, "Profile")).collect(),
                degraded: daemon.get(name, "PerformanceDegraded").unwrap_or_default(),
                holds: holds.iter().filter_map(hold).collect(),
            };
            self.profiles = which;
            Some(profiles)
        })
    }

    /// What others hold against sleeping or idling: a `block`, since a
    /// `delay` only asks for a moment's notice.
    fn inhibitors(&self) -> Vec<Inhibitor> {
        type Held = (Vec<(String, String, String, String, u32, u32)>,);
        let listed: Result<Held, _> =
            self.proxy(LOGIND, LOGIND_PATH)
                .method_call(MANAGER, "ListInhibitors", ());
        let Ok((listed,)) = listed else {
            return Vec::new();
        };
        let ours = std::process::id();
        let others = listed
            .into_iter()
            .filter(|(_, who, _, mode, _, pid)| mode == "block" && !(*pid == ours && who == WHO));
        others
            .map(|(what, who, why, ..)| Inhibitor { what, who, why })
            .collect()
    }

    /// Asks the bus for what `call` says.
    pub fn call(&mut self, call: &Call) -> Result<(), Refusal> {
        match call {
            Call::Profile(profile) => {
                let (name, path) = PROFILES[self.profiles];
                let daemon = self.bus.with_proxy(name, path, CALL_TIMEOUT);
                daemon.set(name, "ActiveProfile", profile.clone())?;
            }
            // Sleep only: the screen dims, locks and turns off as it would.
            Call::Inhibit if self.held.is_none() => {
                let logind = self.bus.with_proxy(LOGIND, LOGIND_PATH, CALL_TIMEOUT);
                let asked = ("sleep", WHO, WHY, "block");
                let (held,): (OwnedFd,) = logind.method_call(MANAGER, "Inhibit", asked)?;
                self.held = Some(held);
            }
            Call::Inhibit => {}
            // Closing it is what ends it.
            Call::Release => self.held = None,
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_charge_upower_acts_at_is_read_from_its_configuration() {
        let conf = "[UPower]\n# PercentageAction=7\nPercentageLow=20\nPercentageAction = 5\n";
        assert_eq!(percentage_action(conf), 5.0);
        assert_eq!(percentage_action("[UPower]\nPercentageLow=20\n"), 2.0);
        assert_eq!(percentage_action("PercentageAction=soon\n"), 2.0);
        assert_eq!(percentage_action(""), 2.0);
    }

    #[test]
    fn only_polkit_s_no_is_a_denial() {
        let error = |name: &str| dbus::Error::new_custom(name, "no");
        assert_eq!(
            Refusal::from(error("org.freedesktop.DBus.Error.AccessDenied")),
            Refusal::Denied
        );
        assert_eq!(
            Refusal::from(error(
                "org.freedesktop.DBus.Error.InteractiveAuthorizationRequired"
            )),
            Refusal::Denied
        );
        assert_eq!(
            Refusal::from(error("org.freedesktop.DBus.Error.ServiceUnknown")),
            Refusal::Failed
        );
    }

    /// Whether logind lists an inhibitor of this process's.
    fn holding(bus: &Bus) -> bool {
        type Held = (Vec<(String, String, String, String, u32, u32)>,);
        let logind = bus.proxy(LOGIND, LOGIND_PATH);
        let (listed,): Held = logind.method_call(MANAGER, "ListInhibitors", ()).unwrap();
        let ours = std::process::id();
        listed.iter().any(|(what, who, why, mode, _, pid)| {
            *pid == ours && [what, who, why, mode] == ["sleep", WHO, WHY, "block"]
        })
    }

    // The two below are against the system bus of the machine they run on:
    // `cargo test -p sc-controls-battery -- --ignored --nocapture`. The first
    // only reads; the second holds a sleep inhibitor for a moment.

    #[test]
    #[ignore]
    fn live_the_bus_is_read() {
        let mut bus = Bus::new().expect("a system bus");
        println!("{:#?}", bus.read(Past::Asked, &[]));
        // Whatever kind of computer it is.
        println!("{:#?}", bus.profiles());
        println!("{:#?}", bus.inhibitors());
    }

    #[test]
    #[ignore]
    fn live_logind_s_inhibitor_is_held_until_it_is_let_go() {
        let mut bus = Bus::new().expect("a system bus");
        assert!(!holding(&bus));
        assert_eq!(bus.call(&Call::Inhibit), Ok(()));
        assert!(holding(&bus));
        // Asked again, it is the same one, and the tool's own is not
        // among the others'.
        assert_eq!(bus.call(&Call::Inhibit), Ok(()));
        assert!(bus.inhibitors().iter().all(|i| i.who != WHO));
        assert_eq!(bus.call(&Call::Release), Ok(()));
        assert!(!holding(&bus));
    }
}
