//! Device orientation from iio-sensor-proxy over D-Bus, on a worker thread
//! drained once a tick. The accelerometer is only claimed while an app is
//! fullscreen: a claim keeps the sensor powered. Any failure means no rotation.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use dbus::arg::{RefArg, Variant};
use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::blocking::Connection;
use dbus::message::MatchRule;

use tracing::{debug, info, warn};

use crate::rotation::DeviceOrientation;

const SERVICE: &str = "net.hadess.SensorProxy";
const PATH: &str = "/net/hadess/SensorProxy";
const IFACE: &str = "net.hadess.SensorProxy";
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// Worker park time between command-queue checks.
const POLL: Duration = Duration::from_millis(200);

enum Cmd {
    Wanted(bool),
    /// Release first, if claimed.
    Stop,
}

pub struct Sensor {
    orientations: Receiver<DeviceOrientation>,
    commands: Sender<Cmd>,
    /// Last value sent, so fullscreen churn doesn't bounce the claim.
    wanted: bool,
}

impl Sensor {
    /// Idempotent.
    pub fn set_wanted(&mut self, wanted: bool) {
        if wanted == self.wanted {
            return;
        }
        self.wanted = wanted;
        // A dead worker just means no sensor.
        let _ = self.commands.send(Cmd::Wanted(wanted));
    }

    /// Newest orientation since the last drain; older readings are dropped.
    pub fn latest(&self) -> Option<DeviceOrientation> {
        let mut newest = None;
        loop {
            match self.orientations.try_recv() {
                Ok(o) => newest = Some(o),
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => return newest,
            }
        }
    }
}

impl Drop for Sensor {
    fn drop(&mut self) {
        let _ = self.commands.send(Cmd::Stop);
    }
}

/// Connects on the worker: a slow system bus (or on-demand activation of
/// iio-sensor-proxy) must not stall startup.
pub fn spawn() -> Option<Sensor> {
    let (tx_orientation, orientations) = std::sync::mpsc::channel();
    let (commands, rx_cmd) = std::sync::mpsc::channel();

    std::thread::Builder::new()
        .name("sc-sensor".into())
        .spawn(move || worker(&tx_orientation, &rx_cmd))
        .map_err(|e| warn!(%e, "could not start sensor thread"))
        .ok()?;

    Some(Sensor {
        orientations,
        commands,
        wanted: false,
    })
}

#[derive(Default)]
struct Claim {
    wanted: bool,
    held: bool,
    refused: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Claim,
    Release,
}

impl Claim {
    fn want(&mut self, wanted: bool) {
        self.wanted = wanted;
        self.refused = false;
    }

    /// iio-sensor-proxy keeps its claims in memory, and some devices restart
    /// it at boot and around every sleep.
    fn proxy_started(&mut self) {
        self.held = false;
        self.refused = false;
    }

    fn step(&self) -> Option<Step> {
        match (self.wanted, self.held) {
            (true, false) if !self.refused => Some(Step::Claim),
            (false, true) => Some(Step::Release),
            _ => None,
        }
    }
}

/// Unreadable reads as `Undefined`, which does not rotate.
fn read_orientation(conn: &Connection) -> DeviceOrientation {
    let proxy = conn.with_proxy(SERVICE, PATH, CALL_TIMEOUT);
    match proxy.get::<String>(IFACE, "AccelerometerOrientation") {
        Ok(s) => DeviceOrientation::from_sensor(&s),
        Err(e) => {
            debug!(%e, "could not read AccelerometerOrientation");
            DeviceOrientation::Undefined
        }
    }
}

/// The polkit action is `allow_active`: an SSH-started compositor gets
/// `AccessDenied`.
fn claim(conn: &Connection) -> bool {
    let proxy = conn.with_proxy(SERVICE, PATH, CALL_TIMEOUT);
    match proxy.method_call::<(), _, _, _>(IFACE, "ClaimAccelerometer", ()) {
        Ok(()) => true,
        Err(e) => {
            info!(%e, "accelerometer claim refused; rotation stays portrait");
            false
        }
    }
}

fn release(conn: &Connection) {
    let proxy = conn.with_proxy(SERVICE, PATH, CALL_TIMEOUT);
    if let Err(e) = proxy.method_call::<(), _, _, _>(IFACE, "ReleaseAccelerometer", ()) {
        debug!(%e, "releasing the accelerometer failed");
    }
}

fn worker(tx: &Sender<DeviceOrientation>, rx: &Receiver<Cmd>) {
    let conn = match Connection::new_system() {
        Ok(c) => c,
        Err(e) => {
            debug!(target: "springchick::debug", %e, "no system bus; device orientation unavailable");
            return;
        }
    };
    run(conn, tx, rx);
}

fn run(conn: Connection, tx: &Sender<DeviceOrientation>, rx: &Receiver<Cmd>) {
    let rule = MatchRule::new_signal("org.freedesktop.DBus.Properties", "PropertiesChanged")
        .with_path(PATH);
    let tx_signal = tx.clone();
    let matched = conn.add_match(
        rule,
        move |(_, changed, _): (String, PropMap, Vec<String>), _, _| {
            if let Some(v) = changed.get("AccelerometerOrientation") {
                if let Some(s) = v.0.as_str() {
                    let o = DeviceOrientation::from_sensor(s);
                    debug!(target: "springchick::debug", ?o, "sensor reported orientation");
                    let _ = tx_signal.send(o);
                }
            }
            true
        },
    );
    if let Err(e) = matched {
        warn!(%e, "could not subscribe to sensor changes; orientation will not update");
        return;
    }

    let started = Arc::new(AtomicBool::new(false));
    let seen = started.clone();
    let rule = MatchRule::new_signal("org.freedesktop.DBus", "NameOwnerChanged")
        .with_sender("org.freedesktop.DBus");
    let matched = conn.add_match(
        rule,
        move |(name, _, owner): (String, String, String), _, _| {
            if name == SERVICE && !owner.is_empty() {
                seen.store(true, Ordering::Relaxed);
            }
            true
        },
    );
    if let Err(e) = matched {
        warn!(%e, "could not watch for iio-sensor-proxy; orientation will not update");
        return;
    }

    let mut state = Claim::default();
    loop {
        if started.swap(false, Ordering::Relaxed) {
            state.proxy_started();
        }
        match rx.try_recv() {
            Ok(Cmd::Wanted(wanted)) => state.want(wanted),
            Ok(Cmd::Stop) | Err(TryRecvError::Disconnected) => break,
            Err(TryRecvError::Empty) => {}
        }
        match state.step() {
            Some(Step::Claim) => {
                state.held = claim(&conn);
                state.refused = !state.held;
                let _ = tx.send(if state.held {
                    // The signal only fires on changes; seed the current value.
                    read_orientation(&conn)
                } else {
                    // Unclaimed: report unrotated.
                    DeviceOrientation::Normal
                });
            }
            Some(Step::Release) => {
                release(&conn);
                state.held = false;
                // Unclaimed: report unrotated.
                let _ = tx.send(DeviceOrientation::Normal);
            }
            None => {}
        }
        if let Err(e) = conn.process(POLL) {
            warn!(%e, "sensor connection error; giving up on orientation");
            break;
        }
    }
    if state.held {
        release(&conn);
    }
    debug!("sensor thread stopped");
}

type PropMap = std::collections::HashMap<String, Variant<Box<dyn RefArg>>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_proxy_is_asked_for_the_claim_the_old_one_held() {
        let mut claim = Claim {
            wanted: true,
            held: true,
            refused: false,
        };
        assert_eq!(claim.step(), None);
        claim.proxy_started();
        assert_eq!(claim.step(), Some(Step::Claim));
    }

    #[test]
    fn a_refusal_stands_until_the_proxy_is_a_new_one() {
        let mut claim = Claim {
            wanted: true,
            held: false,
            refused: true,
        };
        assert_eq!(claim.step(), None);
        claim.proxy_started();
        assert_eq!(claim.step(), Some(Step::Claim));
    }

    #[test]
    fn a_refused_claim_is_asked_for_again_when_it_is_wanted_again() {
        let mut claim = Claim {
            wanted: true,
            held: false,
            refused: true,
        };
        claim.want(false);
        assert_eq!(claim.step(), None);
        claim.want(true);
        assert_eq!(claim.step(), Some(Step::Claim));
    }

    #[test]
    fn a_claim_nobody_wants_is_released() {
        let claim = Claim {
            wanted: false,
            held: true,
            refused: false,
        };
        assert_eq!(claim.step(), Some(Step::Release));
    }
}
