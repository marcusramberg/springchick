//! Fingerprint unlock for the lock screen. The sensor is claimed only
//! between [`Cmd::Start`] and [`Cmd::Stop`]: while the lock screen shows on a
//! lit panel, with no PIN pad over the sensor.

use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use dbus::blocking::Connection;
use dbus::Path;

use crate::{DEVICE, FPRINT};

/// Wrong fingers before the sensor is left alone: from there it is the
/// password, however often the reading is started again.
const MAX_MISSES: u32 = 5;

/// Another program may be letting go of the sensor just now: the vault's agent
/// does when the screen locks.
const TURNS: u32 = 30;
const TURN: Duration = Duration::from_millis(100);

pub enum Cmd {
    /// Read fingers; the number comes back with what the read says.
    Start(u32),
    Stop,
}

/// Each with the number of the read it is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The sensor is reading.
    Ready(u32),
    Matched(u32),
    /// A finger it does not know.
    Missed(u32),
    /// Not read well: it reads on.
    Retry(u32),
    /// No sensor, no enrolled finger, or too many misses.
    Off(u32),
}

/// What a `VerifyStatus` means for a read in progress.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    Matched,
    /// Read again; `restart` when fprintd ended the read to say so.
    Retry {
        restart: bool,
    },
    GiveUp,
}

fn step(result: &str, done: bool, misses: u32) -> Step {
    match result {
        "verify-match" => Step::Matched,
        "verify-no-match" if misses + 1 >= MAX_MISSES => Step::GiveUp,
        "verify-no-match" => Step::Retry { restart: true },
        // Disconnected, or an error of the sensor's own.
        _ if done => Step::GiveUp,
        // Too short, off centre: fprintd reads on by itself.
        _ => Step::Retry { restart: false },
    }
}

fn waits_its_turn(error: Option<&str>, turns: u32) -> bool {
    error == Some("net.reactivated.Fprint.Error.AlreadyInUse") && turns < TURNS
}

/// The thread lets go of the sensor and ends once the sender is dropped.
pub fn watch(send: impl Fn(Event) + Send + 'static) -> (mpsc::Sender<Cmd>, JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let thread = thread::spawn(move || {
        let Ok(bus) = Connection::new_system() else {
            return;
        };
        let (status_tx, status) = mpsc::channel::<(String, bool)>();
        let mut device: Option<Path<'static>> = None;
        // The read in progress.
        let mut on: Option<u32> = None;
        let mut misses = 0;
        // Came while another program held the sensor.
        let mut next: Option<Cmd> = None;
        let call = |device: &Path<'static>, method: &str| {
            bus.with_proxy(FPRINT, device, Duration::from_secs(5))
                .method_call::<(), _, _, _>(DEVICE, method, ())
        };
        let begin = |device: &Path<'static>, claim: bool| -> Result<(), dbus::Error> {
            let proxy = bus.with_proxy(FPRINT, device, Duration::from_secs(5));
            if claim {
                // "": the caller's own fingers.
                proxy.method_call::<(), _, _, _>(DEVICE, "Claim", ("",))?;
                // What came before the claim was about another program's read,
                // whose finger approves nothing here.
                // The bus holds signals back while a call waits for its answer.
                while bus.process(Duration::ZERO)? {}
                while status.try_recv().is_ok() {}
            }
            proxy
                .method_call::<(), _, _, _>(DEVICE, "VerifyStart", ("any",))
                .inspect_err(|_| {
                    let _ = call(device, "Release");
                })
        };
        let end = |device: &Path<'static>| {
            let _ = call(device, "VerifyStop");
            let _ = call(device, "Release");
        };
        loop {
            // Idle, it sleeps on the channel; reading, it looks every 100 ms.
            let cmd = if next.is_some() {
                next.take()
            } else if on.is_some() {
                let _ = bus.process(Duration::from_millis(100));
                match rx.try_recv() {
                    Ok(cmd) => Some(cmd),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => Some(Cmd::Stop),
                }
            } else {
                match rx.recv() {
                    Ok(cmd) => Some(cmd),
                    Err(_) => return,
                }
            };
            if cmd.is_some() {
                if let (Some(_), Some(device)) = (on.take(), &device) {
                    end(device);
                }
            }
            if let Some(Cmd::Start(read)) = cmd {
                if device.is_none() && misses < MAX_MISSES {
                    let status = status_tx.clone();
                    device = crate::sensor(&bus, "VerifyStatus", move |result, done| {
                        status.send((result, done)).is_ok()
                    })
                    .ok();
                }
                let mut turns = 0;
                let began = misses < MAX_MISSES
                    && device.as_ref().is_some_and(|device| loop {
                        match begin(device, true) {
                            Ok(()) => break true,
                            Err(e) if waits_its_turn(e.name(), turns) => turns += 1,
                            Err(_) => break false,
                        }
                        next = match rx.recv_timeout(TURN) {
                            Err(RecvTimeoutError::Timeout) => continue,
                            Ok(cmd) => Some(cmd),
                            Err(RecvTimeoutError::Disconnected) => Some(Cmd::Stop),
                        };
                        break false;
                    });
                on = began.then_some(read);
                send(if began {
                    Event::Ready(read)
                } else {
                    Event::Off(read)
                });
            }
            while let Ok((result, done)) = status.try_recv() {
                let (Some(read), Some(device)) = (on, &device) else {
                    continue;
                };
                let step = step(&result, done, misses);
                if result == "verify-no-match" {
                    misses += 1;
                    send(Event::Missed(read));
                }
                match step {
                    Step::Matched => {
                        end(device);
                        on = None;
                        send(Event::Matched(read));
                    }
                    Step::Retry { restart: false } => send(Event::Retry(read)),
                    Step::Retry { restart: true } => {
                        if call(device, "VerifyStop").is_err() || begin(device, false).is_err() {
                            end(device);
                            on = None;
                            send(Event::Off(read));
                        }
                    }
                    Step::GiveUp => {
                        end(device);
                        on = None;
                        send(Event::Off(read));
                    }
                }
            }
        }
    });
    (tx, thread)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_match_unlocks_and_misses_run_out() {
        assert_eq!(step("verify-match", true, 0), Step::Matched);
        assert_eq!(
            step("verify-no-match", true, 0),
            Step::Retry { restart: true }
        );
        assert_eq!(step("verify-no-match", true, MAX_MISSES - 1), Step::GiveUp);
    }

    #[test]
    fn a_sensor_in_use_is_waited_for_and_a_missing_one_is_not() {
        let used = Some("net.reactivated.Fprint.Error.AlreadyInUse");
        assert!(waits_its_turn(used, 0));
        assert!(!waits_its_turn(used, TURNS));
        let none = Some("net.reactivated.Fprint.Error.NoEnrolledPrints");
        assert!(!waits_its_turn(none, 0) && !waits_its_turn(None, 0));
    }

    #[test]
    fn a_poor_read_goes_on_and_a_dead_sensor_gives_up() {
        assert_eq!(
            step("verify-retry-scan", false, 0),
            Step::Retry { restart: false }
        );
        assert_eq!(step("verify-disconnected", true, 0), Step::GiveUp);
        assert_eq!(step("verify-unknown-error", true, 0), Step::GiveUp);
    }
}
