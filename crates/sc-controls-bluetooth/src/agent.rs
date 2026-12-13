//! The connection BlueZ talks back on: its signals, and its pairing agent.
//! The agent is BlueZ's default for as long as the tool runs, not only
//! while a drawer is open, so a device asking to pair is never missed.

use std::ffi::CString;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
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
/// A system bus that went, or never came, is tried again after this, and
/// then after twice as long each time, up to the longest.
const RETRY: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(60);
/// A connection that stayed up this long starts the waiting over.
const STAYED: Duration = Duration::from_secs(5);

/// What the tool answers.
pub(crate) enum Answer {
    /// The answer to the question about `device`.
    Reply { device: String, reply: Reply },
    /// Whether `device` may have the service it asked for.
    Service { device: String, allow: bool },
}

/// How a call BlueZ made is answered on the bus.
#[derive(Debug, PartialEq, Eq)]
enum Response {
    /// A plain return.
    Done,
    Passkey(u32),
    /// The PIN, which the caller takes from the reply itself.
    Pin,
    /// `org.bluez.Error.Rejected`.
    Rejected,
    /// `org.bluez.Error.Canceled`.
    Canceled,
}

/// How `reply` answers the agent method `member`. An answer of the wrong
/// kind, such as a yes to a passkey's question, is no answer.
fn response(member: &str, reply: &Reply) -> Response {
    match (reply, member) {
        (Reply::Accept, "RequestConfirmation" | "RequestAuthorization") => Response::Done,
        (Reply::Passkey(passkey), "RequestPasskey") => Response::Passkey(*passkey),
        (Reply::Pin(_), "RequestPinCode") => Response::Pin,
        (Reply::Reject, _) => Response::Rejected,
        _ => Response::Canceled,
    }
}

/// The call waiting about `device`, taken from those waiting. An answer
/// about a device nothing waits on answers nothing.
fn take<T>(waiting: &mut Vec<(String, T)>, device: &str) -> Option<T> {
    let at = waiting.iter().position(|(d, _)| d == device)?;
    Some(waiting.remove(at).1)
}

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

/// Runs until the tool is gone, connecting again when the system bus goes.
/// `tool` hears what happens; `answers` brings the answers to what BlueZ
/// asked.
pub(crate) fn run(tool: Sender<Input>, answers: Receiver<Answer>) {
    let mut wait = RETRY;
    loop {
        match Connection::new_system() {
            Ok(bus) => {
                let up = std::time::Instant::now();
                match serve(&bus, &tool, &answers) {
                    Served::ToolGone => return,
                    // What was waiting on the user went with the
                    // connection: the tool's prompt for it goes too.
                    Served::BusGone { held: true } => {
                        if tool.send(Input::Withdrawn).is_err() {
                            return;
                        }
                    }
                    Served::BusGone { held: false } => {}
                }
                if up.elapsed() >= STAYED {
                    wait = RETRY;
                }
                eprintln!("bluetooth agent: lost the system bus; connecting again");
            }
            Err(e) => eprintln!("bluetooth agent: no system bus: {e}"),
        }
        thread::sleep(wait);
        wait = (wait * 2).min(RETRY_MAX);
        // Whatever was answered meanwhile has no call left to answer.
        answers.try_iter().for_each(drop);
        if tool.send(Input::Changed).is_err() {
            return;
        }
    }
}

#[derive(PartialEq, Eq)]
enum Served {
    ToolGone,
    /// And whether a call was waiting on the user when it went.
    BusGone {
        held: bool,
    },
}

/// Registers with BlueZ, and says so when it can't. No answer it gives is
/// secret.
fn register(bus: &Connection) {
    let manager = bus.with_proxy(BLUEZ, "/org/bluez", TIMEOUT);
    let path = Path::from(AGENT_PATH);
    let registered: Result<(), _> =
        manager.method_call(AGENT_MANAGER, "RegisterAgent", (&path, CAPABILITY));
    let registered = registered.and_then(|()| {
        manager.method_call::<(), _, _, _>(AGENT_MANAGER, "RequestDefaultAgent", (&path,))
    });
    if let Err(e) = registered {
        // bluetoothd not running yet is said when it starts, by its name
        // coming onto the bus.
        let name = e.name().unwrap_or("");
        if !name.ends_with("ServiceUnknown") && !name.ends_with("NameHasNoOwner") {
            eprintln!("bluetooth agent: couldn't register as BlueZ's default agent: {name}");
        }
    }
}

/// Serves one connection to the system bus until it or the tool goes.
fn serve(bus: &Connection, tool: &Sender<Input>, answers: &Receiver<Answer>) -> Served {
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

    register(bus);

    let (calls, called) = mpsc::channel();
    bus.start_receive(
        MatchRule::new_method_call(),
        Box::new(move |msg, _| calls.send(msg).is_ok()),
    );

    // The calls waiting on the user, and those waiting on whether a device
    // may have a service, by device.
    let mut asked: Vec<(String, Message)> = Vec::new();
    let mut services: Vec<(String, Message)> = Vec::new();
    loop {
        let wait = match asked.is_empty() && services.is_empty() {
            true => IDLE,
            false => ASKED,
        };
        if bus.process(wait).is_err() {
            return Served::BusGone {
                held: !asked.is_empty(),
            };
        }
        for up in restarted.1.try_iter() {
            // bluetoothd's calls went with it.
            if !asked.is_empty() && tool.send(Input::Withdrawn).is_err() {
                return Served::ToolGone;
            }
            (asked, services) = (Vec::new(), Vec::new());
            if up {
                register(bus);
            }
        }
        // Answers first: each names the device it is about, so one meant
        // for a call that has since been replaced answers nothing.
        for answer in answers.try_iter() {
            let reply = match answer {
                Answer::Reply { device, reply } => {
                    let Some(msg) = take(&mut asked, &device) else {
                        continue;
                    };
                    let member = msg.member().map(|m| m.to_string()).unwrap_or_default();
                    match (response(&member, &reply), &reply) {
                        (Response::Done, _) => msg.method_return(),
                        (Response::Passkey(passkey), _) => msg.method_return().append1(passkey),
                        (Response::Pin, Reply::Pin(pin)) => {
                            msg.method_return().append1(pin.expose_secret())
                        }
                        (Response::Rejected, _) => error(&msg, "Rejected", "rejected"),
                        (Response::Pin | Response::Canceled, _) => {
                            error(&msg, "Canceled", "cancelled")
                        }
                    }
                }
                Answer::Service { device, allow } => {
                    let Some(msg) = take(&mut services, &device) else {
                        continue;
                    };
                    match allow {
                        true => msg.method_return(),
                        false => error(&msg, "Rejected", "not trusted"),
                    }
                }
            };
            let _ = bus.send(reply);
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
                            device: address.clone(),
                            passkey,
                        },
                        true,
                    ),
                    Err(_) => {
                        let _ = bus.send(error(&msg, "Rejected", "no passkey"));
                        continue;
                    }
                },
                "RequestAuthorization" => (
                    Ask::Authorize {
                        device: address.clone(),
                    },
                    true,
                ),
                "RequestPasskey" => (
                    Ask::Passkey {
                        device: address.clone(),
                    },
                    true,
                ),
                "RequestPinCode" => (
                    Ask::Pin {
                        device: address.clone(),
                    },
                    true,
                ),
                "DisplayPasskey" => {
                    let _ = bus.send(msg.method_return());
                    let Ok((_, passkey, entered)) = msg.read3::<Path, u32, u16>() else {
                        continue;
                    };
                    let display = Ask::Display {
                        device: address.clone(),
                        passkey,
                        entered,
                    };
                    (display, false)
                }
                "DisplayPinCode" => {
                    let _ = bus.send(msg.method_return());
                    let pin = msg.read2::<Path, String>().map(|(_, pin)| pin);
                    let pin = pin.unwrap_or_default();
                    let display = Ask::DisplayPin {
                        device: address.clone(),
                        pin,
                    };
                    (display, false)
                }
                "AuthorizeService" => {
                    // Trusted devices never get here. Whether this one may
                    // is the tool's to say: it knows who was just paired.
                    if let Some(old) = take(&mut services, &address) {
                        let _ = bus.send(error(&old, "Canceled", "asked again"));
                    }
                    services.push((address.clone(), msg));
                    if tool.send(Input::Service(address)).is_err() {
                        return Served::ToolGone;
                    }
                    continue;
                }
                "Cancel" => {
                    // BlueZ gives up on whatever it asked; there is nothing
                    // to reply to any more.
                    asked.clear();
                    let _ = bus.send(msg.method_return());
                    if tool.send(Input::Withdrawn).is_err() {
                        return Served::ToolGone;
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
            // The same device asking again replaces its question; the tool
            // turns down one about another device itself, by name.
            if waits {
                if let Some(old) = take(&mut asked, &address) {
                    let _ = bus.send(error(&old, "Canceled", "asked again"));
                }
                asked.push((address, msg));
            }
            if tool.send(Input::Asked(ask)).is_err() {
                return Served::ToolGone;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_controls_model::SecretString;

    #[test]
    fn a_reply_answers_only_the_question_it_fits() {
        let pin = || Reply::Pin(SecretString::from("0000".to_string()));
        assert_eq!(
            response("RequestConfirmation", &Reply::Accept),
            Response::Done
        );
        assert_eq!(
            response("RequestAuthorization", &Reply::Accept),
            Response::Done
        );
        assert_eq!(
            response("RequestPasskey", &Reply::Passkey(135_792)),
            Response::Passkey(135_792)
        );
        assert_eq!(response("RequestPinCode", &pin()), Response::Pin);
        for member in ["RequestConfirmation", "RequestPasskey", "RequestPinCode"] {
            assert_eq!(response(member, &Reply::Reject), Response::Rejected);
            assert_eq!(response(member, &Reply::Cancel), Response::Canceled);
        }
        // A yes is not a passkey, nor a passkey a yes.
        assert_eq!(
            response("RequestPasskey", &Reply::Accept),
            Response::Canceled
        );
        assert_eq!(
            response("RequestConfirmation", &Reply::Passkey(1)),
            Response::Canceled
        );
        assert_eq!(response("RequestConfirmation", &pin()), Response::Canceled);
        assert_eq!(
            response("RequestPinCode", &Reply::Accept),
            Response::Canceled
        );
    }

    #[test]
    fn an_answer_goes_to_the_call_about_its_device_or_nowhere() {
        let mut waiting = vec![("A".to_string(), 1), ("B".to_string(), 2)];
        // Meant for a call that was replaced: nothing is answered.
        assert_eq!(take(&mut waiting, "C"), None);
        assert_eq!(take(&mut waiting, "B"), Some(2));
        assert_eq!(take(&mut waiting, "B"), None);
        assert_eq!(waiting, [("A".to_string(), 1)]);
    }
}
