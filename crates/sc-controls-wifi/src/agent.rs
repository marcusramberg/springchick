//! The connection NetworkManager talks back on: its signals, and its secret
//! agent, which is how a password that stopped working gets asked for.

use std::collections::HashMap;
use std::ffi::CString;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use dbus::arg::{prop_cast, PropMap, RefArg, Variant};
use dbus::blocking::Connection;
use dbus::channel::{default_reply, MatchingReceiver, Sender as _};
use dbus::message::MatchRule;
use dbus::strings::ErrorName;
use dbus::{Message, Path};
use sc_controls_model::{ExposeSecret, SecretString};

use crate::nm::{
    ACCESS_POINT, ACTIVE, CONNECTION, DEVICE, NM, NM_PATH, SETTINGS, WIFI, WIFI_SECURITY, WIRELESS,
};
use crate::watch::Input;

const AGENT: &str = "org.freedesktop.NetworkManager.SecretAgent";
const AGENT_PATH: &str = "/org/freedesktop/NetworkManager/SecretAgent";
const AGENT_MANAGER: &str = "org.freedesktop.NetworkManager.AgentManager";
const AGENT_MANAGER_PATH: &str = "/org/freedesktop/NetworkManager/AgentManager";
const ID: &str = "org.springchick.controls.wifi";

/// `NM_SECRET_AGENT_GET_SECRETS_FLAG_ALLOW_INTERACTION`.
const ALLOW_INTERACTION: u32 = 0x1;
/// `NM_DEVICE_STATE_NEED_AUTH` and `_FAILED`.
const NEED_AUTH: u32 = 60;
const FAILED: u32 = 120;

const TIMEOUT: Duration = Duration::from_secs(2);
/// With nothing asked there is nothing to answer, and only the bus wakes
/// this thread.
const IDLE: Duration = Duration::from_secs(3600);
/// With a question open, how often to look for its answer.
const ASKED: Duration = Duration::from_millis(100);

/// The answer to `GetSecrets`.
pub(crate) enum Reply {
    Psk(SecretString),
    UserCanceled,
}

/// What a property change is worth to the tool, if anything.
fn news(interface: &str, changed: &PropMap) -> Option<Input> {
    let only = |keys: &[&str]| changed.keys().all(|key| keys.contains(&key.as_str()));
    match interface {
        // Strength alone moves all the time.
        ACCESS_POINT if only(&["Strength", "LastSeen"]) => Some(Input::Fainter),
        WIRELESS if changed.contains_key("LastScan") => Some(Input::Scanned),
        NM | DEVICE | WIRELESS | ACCESS_POINT | SETTINGS | ACTIVE => Some(Input::Changed),
        _ => None,
    }
}

fn error(msg: &Message, name: &str, text: &str) -> Message {
    let name = ErrorName::from(format!("{AGENT}.{name}"));
    msg.error(&name, &CString::new(text).unwrap_or_default())
}

/// Runs until the tool is gone. `tool` hears what happens; `replies` brings
/// the answers to what NetworkManager asked.
pub(crate) fn run(tool: Sender<Input>, replies: Receiver<Reply>) {
    let Ok(bus) = Connection::new_system() else {
        return;
    };

    let mut changed = MatchRule::new_signal("org.freedesktop.DBus.Properties", "PropertiesChanged");
    changed.path = Some(NM_PATH.into());
    changed.path_is_namespace = true;
    let tx = tool.clone();
    let _ = bus.add_match(changed, move |_: (), _, msg| {
        let Ok((interface, props)) = msg.read2::<String, PropMap>() else {
            return true;
        };
        news(&interface, &props).is_none_or(|input| tx.send(input).is_ok())
    });

    // Why a device failed is in the signal and nowhere else.
    let mut state = MatchRule::new_signal(DEVICE, "StateChanged");
    state.path = Some(NM_PATH.into());
    state.path_is_namespace = true;
    let tx = tool.clone();
    let _ = bus.add_match(state, move |(new, _, reason): (u32, u32, u32), _, msg| {
        let device = msg.path().map(|path| path.to_string()).unwrap_or_default();
        let input = match new {
            NEED_AUTH => Input::NeedAuth { device, reason },
            FAILED => Input::Failed { device, reason },
            _ => return true,
        };
        tx.send(input).is_ok()
    });

    // A profile edited in place keeps its path.
    let mut updated = MatchRule::new_signal(CONNECTION, "Updated");
    updated.path = Some(NM_PATH.into());
    updated.path_is_namespace = true;
    let tx = tool.clone();
    let _ = bus.add_match(updated, move |_: (), _, _| tx.send(Input::Edited).is_ok());

    // NetworkManager coming, going or starting again.
    let owner = MatchRule::new_signal("org.freedesktop.DBus", "NameOwnerChanged");
    let (tx, restarted) = (tool.clone(), mpsc::channel());
    let _ = bus.add_match(
        owner,
        move |(name, _, new): (String, String, String), _, _| {
            if name == NM {
                let _ = restarted.0.send(!new.is_empty());
                return tx.send(Input::Changed).is_ok();
            }
            true
        },
    );

    let register = |bus: &Connection| {
        let manager = bus.with_proxy(NM, AGENT_MANAGER_PATH, TIMEOUT);
        let _: Result<(), _> = manager.method_call(AGENT_MANAGER, "Register", (ID,));
    };
    register(&bus);

    let (calls, called) = mpsc::channel();
    bus.start_receive(
        MatchRule::new_method_call(),
        Box::new(move |msg, _| calls.send(msg).is_ok()),
    );

    // The `GetSecrets` waiting on the user.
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
            let reply = match (interface.as_deref(), msg.member().as_deref()) {
                (Some(AGENT), Some("GetSecrets")) => match wanted(&msg) {
                    Some(ssid) => {
                        // One question at a time: the newer one stands.
                        if let Some(old) = asked.replace(msg) {
                            let _ = bus.send(error(&old, "AgentCanceled", "asked again"));
                        }
                        if tool.send(Input::Secrets(ssid)).is_err() {
                            return;
                        }
                        continue;
                    }
                    None => Some(error(&msg, "NoSecrets", "no secrets to give")),
                },
                (Some(AGENT), Some("CancelGetSecrets")) => {
                    if let Some(old) = asked.take() {
                        let _ = bus.send(error(&old, "AgentCanceled", "withdrawn"));
                        if tool.send(Input::Withdrawn).is_err() {
                            return;
                        }
                    }
                    Some(msg.method_return())
                }
                // Nothing is kept here to save or delete.
                (Some(AGENT), Some("SaveSecrets" | "DeleteSecrets")) => Some(msg.method_return()),
                _ => default_reply(&msg),
            };
            if let Some(reply) = reply {
                let _ = bus.send(reply);
            }
        }
        for reply in replies.try_iter() {
            let Some(msg) = asked.take() else {
                continue;
            };
            let reply = match reply {
                Reply::Psk(psk) => {
                    let mut secured = PropMap::new();
                    let psk: Box<dyn RefArg> = Box::new(psk.expose_secret().to_string());
                    secured.insert("psk".into(), Variant(psk));
                    let secrets = HashMap::from([(WIFI_SECURITY, secured)]);
                    msg.method_return().append1(secrets)
                }
                Reply::UserCanceled => error(&msg, "UserCanceled", "cancelled"),
            };
            let _ = bus.send(reply);
        }
    }
}

/// The SSID a `GetSecrets` is about, when it is a Wi-Fi password the user
/// may be asked for.
fn wanted(msg: &Message) -> Option<Vec<u8>> {
    type Args = (
        HashMap<String, PropMap>,
        Path<'static>,
        String,
        Vec<String>,
        u32,
    );
    let (connection, _, setting, _, flags): Args = msg.read5().ok()?;
    if setting != WIFI_SECURITY || flags & ALLOW_INTERACTION == 0 {
        return None;
    }
    prop_cast::<Vec<u8>>(connection.get(WIFI)?, "ssid").cloned()
}
