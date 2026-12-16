//! Enrolling a finger, and the fingers enrolled. One thread talks to
//! fprintd; it answers every [`Cmd::Enrol`] with exactly one of
//! [`Event::Done`], [`Event::Failed`] and [`Event::Stopped`], after whatever
//! the sensor said on the way.

use std::sync::mpsc::{self, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use dbus::arg::{prop_cast, AppendAll, PropMap};
use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::blocking::{Connection, Proxy};
use dbus::message::MatchRule;
use dbus::Path;

use crate::{DEVICE, FPRINT};

/// fprintd may ask polkit, and polkit the user for a password.
const ASK: Duration = Duration::from_secs(330);
/// tee-fprintd answers a stop once its sensor has let go.
const STOP: Duration = Duration::from_secs(30);
const QUICK: Duration = Duration::from_secs(5);

/// fprintd's names of the fingers, the likeliest to be enrolled first.
pub const FINGERS: [&str; 10] = [
    "right-index-finger",
    "left-index-finger",
    "right-thumb",
    "left-thumb",
    "right-middle-finger",
    "left-middle-finger",
    "right-ring-finger",
    "left-ring-finger",
    "right-little-finger",
    "left-little-finger",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cmd {
    /// Answered with [`Event::Fingers`].
    List,
    /// One of [`FINGERS`]. While fprintd asks for permission the thread
    /// hears nothing else.
    Enrol(&'static str),
    /// Ends the enrolment in progress, if there is one.
    Stop,
    /// Forgets a finger; answered as [`Cmd::List`], after an
    /// [`Event::Kept`] if it is still there.
    Delete(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The fingers enrolled, by fprintd's names.
    Fingers(Result<Vec<String>, Failure>),
    Kept(Failure),
    /// The enrolment runs. It takes this many good reads; 0 unknown.
    Started(u32),
    /// The sensor waits for a finger.
    Ready,
    /// A read counted.
    Stage,
    Retry(Retry),
    Done,
    Failed(Failure),
    Stopped,
}

/// Why a read did not count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retry {
    Unclear,
    OffCentre,
    /// It showed the sensor nothing new.
    Same,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// No fprintd on the bus, and none to start.
    NoService,
    /// fprintd is there and does not answer.
    Silent,
    /// fprintd has no sensor.
    NoSensor,
    /// polkit said no, or its prompt was put away.
    Denied,
    /// Someone else has the sensor: the lock screen, another enrolment.
    Busy,
    /// The sensor holds no more fingers.
    Full,
    /// The finger is enrolled already.
    Duplicate,
    Other,
}

/// What an `EnrollStatus` means.
fn status(result: &str, done: bool) -> Event {
    match result {
        "enroll-completed" => Event::Done,
        "enroll-stage-passed" => Event::Stage,
        "enroll-finger-not-centered" => Event::Retry(Retry::OffCentre),
        "enroll-remove-and-retry" => Event::Retry(Retry::Same),
        "enroll-data-full" => Event::Failed(Failure::Full),
        "enroll-duplicate" => Event::Failed(Failure::Duplicate),
        // Failed, disconnected, or an error of the sensor's own.
        _ if done => Event::Failed(Failure::Other),
        // Too short, not read: fprintd reads on by itself.
        _ => Event::Retry(Retry::Unclear),
    }
}

/// What a D-Bus error's name means.
fn failure(name: Option<&str>) -> Failure {
    let name = name.unwrap_or_default();
    match name.rsplit('.').next().unwrap_or_default() {
        "PermissionDenied" => Failure::Denied,
        "AlreadyInUse" => Failure::Busy,
        "NoSuchDevice" => Failure::NoSensor,
        "ServiceUnknown" | "NameHasNoOwner" => Failure::NoService,
        "NoReply" | "Timeout" | "TimedOut" => Failure::Silent,
        _ => Failure::Other,
    }
}

enum Signal {
    Status(String, bool),
    /// The `finger-needed` property changed.
    Needed(bool),
}

#[derive(Clone, Copy)]
struct Sensor<'a> {
    bus: &'a Connection,
    device: &'a Path<'static>,
}

impl<'a> Sensor<'a> {
    fn proxy(&self, timeout: Duration) -> Proxy<'a, &'a Connection> {
        self.bus.with_proxy(FPRINT, self.device, timeout)
    }

    fn call(&self, method: &str, args: impl AppendAll, timeout: Duration) -> Result<(), Failure> {
        self.proxy(timeout)
            .method_call::<(), _, _, _>(DEVICE, method, args)
            .map_err(|e| failure(e.name()))
    }

    fn fingers(&self) -> Result<Vec<String>, Failure> {
        // "": the caller's own fingers.
        let listed: Result<(Vec<String>,), dbus::Error> =
            self.proxy(QUICK)
                .method_call(DEVICE, "ListEnrolledFingers", ("",));
        match listed {
            Ok((fingers,)) => Ok(fingers),
            Err(e) if e.name().is_some_and(|n| n.ends_with(".NoEnrolledPrints")) => Ok(Vec::new()),
            Err(e) => Err(failure(e.name())),
        }
    }

    /// The good reads it takes.
    fn begin(&self, finger: &str) -> Result<u32, Failure> {
        self.call("Claim", ("",), ASK)?;
        self.call("EnrollStart", (finger,), ASK)
            .inspect_err(|_| self.release())?;
        let stages: Result<i32, _> = self.proxy(QUICK).get(DEVICE, "num-enroll-stages");
        Ok(stages.unwrap_or(0).max(0) as u32)
    }

    fn needed(&self) -> bool {
        self.proxy(QUICK)
            .get(DEVICE, "finger-needed")
            .unwrap_or(false)
    }

    fn end(&self) {
        let _ = self.call("EnrollStop", (), STOP);
        self.release();
    }

    fn release(&self) {
        let _ = self.call("Release", (), STOP);
    }

    fn delete(&self, finger: &str) -> Result<(), Failure> {
        self.call("Claim", ("",), ASK)?;
        let deleted = self.call("DeleteEnrolledFinger", (finger,), ASK);
        self.release();
        deleted
    }
}

/// The sensor, with what it says while it enrols sent on to `signals`.
fn find(bus: &Connection, signals: mpsc::Sender<Signal>) -> Result<Path<'static>, Failure> {
    let told = |e: dbus::Error| {
        eprintln!("fprintd: {e}");
        failure(e.name())
    };
    let status = signals.clone();
    let device = crate::sensor(bus, "EnrollStatus", move |result, done| {
        status.send(Signal::Status(result, done)).is_ok()
    })
    .map_err(told)?;
    let rule = MatchRule::new_signal("org.freedesktop.DBus.Properties", "PropertiesChanged")
        .with_sender(FPRINT)
        .with_path(device.clone());
    bus.add_match(
        rule,
        move |(_, changed, _): (String, PropMap, Vec<String>), _, _| match prop_cast::<bool>(
            &changed,
            "finger-needed",
        ) {
            Some(needed) => signals.send(Signal::Needed(*needed)).is_ok(),
            None => true,
        },
    )
    .map_err(told)?;
    Ok(device)
}

/// The thread lets go of the sensor and ends once the sender is dropped.
pub fn watch(send: impl Fn(Event) + Send + 'static) -> (mpsc::Sender<Cmd>, JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let thread = thread::spawn(move || {
        let bus = Connection::new_system().ok();
        let (signal_tx, signals) = mpsc::channel();
        let mut device: Result<Path<'static>, Failure> = Err(Failure::NoService);
        let mut enrolling = false;
        loop {
            // Idle, it sleeps on the channel; enrolling, it looks every 100 ms.
            let cmd = if enrolling {
                if let Some(bus) = &bus {
                    let _ = bus.process(Duration::from_millis(100));
                }
                match rx.try_recv() {
                    Ok(cmd) => Some(cmd),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => Some(Cmd::Stop),
                }
            } else {
                rx.recv().ok()
            };
            let last = cmd.is_none() && !enrolling;
            // fprintd may have come up since the last look.
            if device.is_err() && matches!(cmd, Some(Cmd::List | Cmd::Enrol(_) | Cmd::Delete(_))) {
                device = match &bus {
                    Some(bus) => find(bus, signal_tx.clone()),
                    None => Err(Failure::NoService),
                };
            }
            let missing = device.as_ref().err().copied().unwrap_or(Failure::NoService);
            let sensor = bus
                .as_ref()
                .zip(device.as_ref().ok())
                .map(|(bus, device)| Sensor { bus, device });
            match (cmd, sensor) {
                (None, _) => {}
                (Some(Cmd::Stop), Some(sensor)) if enrolling => {
                    sensor.end();
                    enrolling = false;
                    send(Event::Stopped);
                }
                (Some(Cmd::Stop), _) => {}
                (Some(Cmd::Enrol(_)), _) if enrolling => {}
                (Some(Cmd::Enrol(finger)), Some(sensor)) => {
                    // What an earlier enrolment said is not this one's.
                    while sensor.bus.process(Duration::ZERO).unwrap_or(false) {}
                    while signals.try_recv().is_ok() {}
                    match sensor.begin(finger) {
                        Ok(stages) => {
                            enrolling = true;
                            send(Event::Started(stages));
                            if sensor.needed() {
                                send(Event::Ready);
                            }
                        }
                        Err(failure) => send(Event::Failed(failure)),
                    }
                }
                (Some(Cmd::Enrol(_)), None) => send(Event::Failed(missing)),
                (Some(Cmd::List), Some(sensor)) => send(Event::Fingers(sensor.fingers())),
                (Some(Cmd::Delete(finger)), Some(sensor)) => {
                    if let Err(failure) = sensor.delete(&finger) {
                        send(Event::Kept(failure));
                    }
                    send(Event::Fingers(sensor.fingers()));
                }
                (Some(Cmd::List | Cmd::Delete(_)), None) => send(Event::Fingers(Err(missing))),
            }
            if last {
                return;
            }
            while let Ok(signal) = signals.try_recv() {
                let (true, Some(sensor)) = (enrolling, sensor) else {
                    continue;
                };
                let event = match signal {
                    Signal::Needed(true) => Event::Ready,
                    Signal::Needed(false) => continue,
                    Signal::Status(result, done) => status(&result, done),
                };
                if matches!(event, Event::Done | Event::Failed(_)) {
                    enrolling = false;
                    // fprintd holds an enrolment that is over until it is stopped.
                    sensor.end();
                }
                send(event);
            }
        }
    });
    (tx, thread)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_is_a_read_a_retry_or_the_end() {
        assert_eq!(status("enroll-stage-passed", false), Event::Stage);
        assert_eq!(status("enroll-completed", true), Event::Done);
        for unclear in ["enroll-retry-scan", "enroll-swipe-too-short"] {
            assert_eq!(status(unclear, false), Event::Retry(Retry::Unclear));
        }
        assert_eq!(
            status("enroll-finger-not-centered", false),
            Event::Retry(Retry::OffCentre)
        );
        assert_eq!(
            status("enroll-remove-and-retry", false),
            Event::Retry(Retry::Same)
        );
        assert_eq!(
            status("enroll-data-full", true),
            Event::Failed(Failure::Full)
        );
        assert_eq!(
            status("enroll-duplicate", true),
            Event::Failed(Failure::Duplicate)
        );
        for over in [
            "enroll-failed",
            "enroll-disconnected",
            "enroll-unknown-error",
        ] {
            assert_eq!(status(over, true), Event::Failed(Failure::Other));
        }
    }

    #[test]
    fn an_unknown_status_ends_only_when_fprintd_says_so() {
        assert_eq!(status("enroll-new", false), Event::Retry(Retry::Unclear));
        assert_eq!(status("enroll-new", true), Event::Failed(Failure::Other));
    }

    #[test]
    fn an_error_is_told_by_the_end_of_its_name() {
        let fprint = |name: &str| failure(Some(&format!("net.reactivated.Fprint.Error.{name}")));
        assert_eq!(fprint("PermissionDenied"), Failure::Denied);
        assert_eq!(fprint("AlreadyInUse"), Failure::Busy);
        assert_eq!(fprint("NoSuchDevice"), Failure::NoSensor);
        assert_eq!(fprint("Internal"), Failure::Other);
        let bus = |name: &str| failure(Some(&format!("org.freedesktop.DBus.Error.{name}")));
        assert_eq!(bus("ServiceUnknown"), Failure::NoService);
        assert_eq!(bus("NameHasNoOwner"), Failure::NoService);
        assert_eq!(bus("NoReply"), Failure::Silent);
        assert_eq!(failure(None), Failure::Other);
    }
}
