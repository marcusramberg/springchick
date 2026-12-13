//! The connection BlueZ talks back on: its signals, and its pairing agent.
//! The agent is BlueZ's default for as long as the tool runs, not only
//! while a drawer is open, so a device asking to pair is never missed.

use std::ffi::CString;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use dbus::arg::PropMap;
use dbus::blocking::Connection;
use dbus::channel::{default_reply, MatchingReceiver, Sender as _};
use dbus::message::MatchRule;
use dbus::strings::ErrorName;
use dbus::{Message, Path};
use sc_controls_model::ExposeSecret;

use crate::bluez::{self, ADAPTER, BATTERY, BLUEZ, DEVICE};
use crate::tool::{Ask, Reply};
use crate::watch::Input;

const AGENT: &str = "org.bluez.Agent1";
const AGENT_PATH: &str = "/org/springchick/controls/bluetooth/agent";
const AGENT_MANAGER: &str = "org.bluez.AgentManager1";
/// It shows codes and can be typed into, so BlueZ picks the safest way to
/// pair that the other device offers.
const CAPABILITY: &str = "KeyboardDisplay";

const TIMEOUT: Duration = Duration::from_secs(2);
/// With nothing asked there is nothing to answer, and only the bus wakes
/// this thread.
const IDLE: Duration = Duration::from_secs(3600);
/// With a question open, how often to look for its answer.
const ASKED: Duration = Duration::from_millis(100);

/// What a property change is worth to the tool, if anything.
fn news(interface: &str, changed: &PropMap) -> Option<Input> {
    let only = |keys: &[&str]| changed.keys().all(|key| keys.contains(&key.as_str()));
    match interface {
        // Signal strength comes with every advertisement in a scan, and a
        // battery's level moves on its own.
        DEVICE if only(&["RSSI", "TxPower", "ManufacturerData", "ServiceData"]) => {
            Some(Input::Fainter)
        }
        BATTERY => Some(Input::Fainter),
        ADAPTER | DEVICE => Some(Input::Changed),
        _ => None,
    }
}

fn error(msg: &Message, name: &str, text: &str) -> Message {
    let name = ErrorName::from(format!("org.bluez.Error.{name}"));
    msg.error(&name, &CString::new(text).unwrap_or_default())
}

/// The device a call is about, by its address.
fn device(msg: &Message) -> Option<String> {
    let path: Path = msg.read1().ok()?;
    bluez::address(&path)
}

/// Runs until the tool is gone. `tool` hears what happens; `replies` brings
/// the answers to what BlueZ asked.
pub(crate) fn run(tool: Sender<Input>, replies: Receiver<Reply>) {
    let Ok(bus) = Connection::new_system() else {
        return;
    };

    let mut changed = MatchRule::new_signal("org.freedesktop.DBus.Properties", "PropertiesChanged");
    changed.path = Some("/org/bluez".into());
    changed.path_is_namespace = true;
    let tx = tool.clone();
    let _ = bus.add_match(changed, move |_: (), _, msg| {
        let Ok((interface, props)) = msg.read2::<String, PropMap>() else {
            return true;
        };
        news(&interface, &props).is_none_or(|input| tx.send(input).is_ok())
    });

    // A device found or forgotten, a battery come or gone.
    for member in ["InterfacesAdded", "InterfacesRemoved"] {
        let mut rule = MatchRule::new_signal("org.freedesktop.DBus.ObjectManager", member);
        rule.sender = Some(BLUEZ.into());
        let tx = tool.clone();
        let _ = bus.add_match(rule, move |_: (), _, _| tx.send(Input::Changed).is_ok());
    }

    // bluetoothd coming, going or starting again.
    let owner = MatchRule::new_signal("org.freedesktop.DBus", "NameOwnerChanged");
    let (tx, restarted) = (tool.clone(), mpsc::channel());
    let _ = bus.add_match(
        owner,
        move |(name, _, new): (String, String, String), _, _| {
            if name == BLUEZ {
                let _ = restarted.0.send(!new.is_empty());
                return tx.send(Input::Changed).is_ok();
            }
            true
        },
    );

    let register = |bus: &Connection| {
        let manager = bus.with_proxy(BLUEZ, "/org/bluez", TIMEOUT);
        let path = Path::from(AGENT_PATH);
        let _: Result<(), _> =
            manager.method_call(AGENT_MANAGER, "RegisterAgent", (&path, CAPABILITY));
        let _: Result<(), _> = manager.method_call(AGENT_MANAGER, "RequestDefaultAgent", (&path,));
    };
    register(&bus);

    let (calls, called) = mpsc::channel();
    bus.start_receive(
        MatchRule::new_method_call(),
        Box::new(move |msg, _| calls.send(msg).is_ok()),
    );

    // The call waiting on the user.
    let mut asked: Option<Message> = None;
    loop {
        let wait = if asked.is_some() { ASKED } else { IDLE };
        if bus.process(wait).is_err() {
            return;
        }
        for up in restarted.1.try_iter() {
            asked = None;
            if up {
                register(&bus);
            }
        }
        for msg in called.try_iter() {
            let ours = msg.path().as_deref() == Some(AGENT_PATH);
            let interface = msg.interface().filter(|_| ours);
            let member = msg.member().map(|m| m.to_string()).unwrap_or_default();
            if interface.as_deref() != Some(AGENT) {
                if let Some(reply) = default_reply(&msg) {
                    let _ = bus.send(reply);
                }
                continue;
            }
            let address = device(&msg).unwrap_or_default();
            // What is asked, and whether BlueZ waits on the answer.
            let (ask, waits) = match member.as_str() {
                "RequestConfirmation" => match msg.read2::<Path, u32>() {
                    Ok((_, passkey)) => (
                        Ask::Confirm {
                            device: address,
                            passkey,
                        },
                        true,
                    ),
                    Err(_) => (Ask::Authorize { device: address }, true),
                },
                "RequestAuthorization" => (Ask::Authorize { device: address }, true),
                "RequestPasskey" => (Ask::Passkey { device: address }, true),
                "RequestPinCode" => (Ask::Pin { device: address }, true),
                "DisplayPasskey" => {
                    let (_, passkey, entered): (Path, u32, u16) = match msg.read3() {
                        Ok(read) => read,
                        Err(_) => {
                            let _ = bus.send(msg.method_return());
                            continue;
                        }
                    };
                    let display = Ask::Display {
                        device: address,
                        passkey,
                        entered,
                    };
                    (display, false)
                }
                "DisplayPinCode" => {
                    let pin = msg.read2::<Path, String>().map(|(_, pin)| pin);
                    let pin = pin.unwrap_or_default();
                    (
                        Ask::DisplayPin {
                            device: address,
                            pin,
                        },
                        false,
                    )
                }
                "AuthorizeService" => {
                    // Trusted devices never get here: one that isn't may
                    // not connect without pairing.
                    let _ = bus.send(error(&msg, "Rejected", "not trusted"));
                    if tool.send(Input::Untrusted(address)).is_err() {
                        return;
                    }
                    continue;
                }
                "Cancel" => {
                    asked = None;
                    let _ = bus.send(msg.method_return());
                    if tool.send(Input::Withdrawn).is_err() {
                        return;
                    }
                    continue;
                }
                // Another agent has taken over; it may hand back.
                "Release" => {
                    let _ = bus.send(msg.method_return());
                    continue;
                }
                _ => {
                    let _ = bus.send(error(&msg, "Rejected", "unknown method"));
                    continue;
                }
            };
            // One question at a time: the newer one stands.
            if let Some(old) = asked.take() {
                let _ = bus.send(error(&old, "Canceled", "asked again"));
            }
            if waits {
                asked = Some(msg);
            } else {
                let _ = bus.send(msg.method_return());
            }
            if tool.send(Input::Asked(ask)).is_err() {
                return;
            }
        }
        for reply in replies.try_iter() {
            let Some(msg) = asked.take() else {
                continue;
            };
            let member = msg.member().map(|m| m.to_string()).unwrap_or_default();
            let reply = match (reply, member.as_str()) {
                (Reply::Accept, "RequestConfirmation" | "RequestAuthorization") => {
                    msg.method_return()
                }
                (Reply::Passkey(passkey), "RequestPasskey") => msg.method_return().append1(passkey),
                (Reply::Pin(pin), "RequestPinCode") => {
                    msg.method_return().append1(pin.expose_secret())
                }
                (Reply::Reject, _) => error(&msg, "Rejected", "rejected"),
                // An answer to another question, or none.
                _ => error(&msg, "Canceled", "cancelled"),
            };
            let _ = bus.send(reply);
        }
    }
}
