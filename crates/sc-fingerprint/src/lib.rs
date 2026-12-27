//! The fingerprint sensor, for the lock screen and for enrolling a finger:
//! fprintd's client (`net.reactivated.Fprint`, tee-fprintd too) and the
//! sensor's mark in Skia.
#![forbid(unsafe_code)]

pub mod enrol;
#[cfg(feature = "mark")]
pub mod mark;
pub mod ridges;
pub mod verify;

use std::time::Duration;

use dbus::blocking::Connection;
use dbus::message::MatchRule;
use dbus::Path;

const FPRINT: &str = "net.reactivated.Fprint";
const DEVICE: &str = "net.reactivated.Fprint.Device";

/// The sensor, with its `member` signals (a result, and whether it is the
/// last) handed to `status` until that says no.
fn sensor(
    bus: &Connection,
    member: &'static str,
    status: impl Fn(String, bool) -> bool + Send + 'static,
) -> Result<Path<'static>, dbus::Error> {
    let (device,): (Path,) = bus
        .with_proxy(
            FPRINT,
            "/net/reactivated/Fprint/Manager",
            Duration::from_secs(5),
        )
        .method_call("net.reactivated.Fprint.Manager", "GetDefaultDevice", ())?;
    let rule = MatchRule::new_signal(DEVICE, member)
        // Anyone on the bus may send a signal: only fprintd's count.
        .with_sender(FPRINT)
        .with_path(device.clone());
    bus.add_match(rule, move |(result, done): (String, bool), _, _| {
        status(result, done)
    })?;
    Ok(device)
}
