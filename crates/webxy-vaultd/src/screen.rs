use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;

use dbus::arg::{prop_cast, PropMap};
use dbus::blocking::stdintf::org_freedesktop_dbus::Properties as _;
use dbus::blocking::Connection;
use dbus::message::MatchRule;
use sc_status::bus::is_from;

const SERVICE: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
const HINT: &str = "LockedHint";
const CALL: Duration = Duration::from_secs(5);
const AGAIN: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heard {
    Locked(bool),
    /// `loginctl lock-session`: whoever locks the screen has yet to say it did.
    AskedToLock,
    Lost,
}

fn listen(send: &Sender<Heard>) -> Result<(), dbus::Error> {
    let bus = Connection::new_system()?;
    let proxy = |path| bus.with_proxy(SERVICE, path, CALL);
    let mine = || proxy("/org/freedesktop/login1/session/auto").get::<String>(SESSION, "Id");
    let id = mine()?;
    let (path,): (dbus::Path<'static>,) = proxy(PATH).method_call(MANAGER, "GetSession", (&id,))?;
    let rule = |interface: &'static str, member: &'static str| {
        MatchRule::new_signal(interface, member)
            .with_sender(SERVICE)
            .with_path(path.clone())
    };
    let tx = send.clone();
    bus.add_match(rule(SESSION, "Lock"), move |(): (), bus, said| {
        !is_from(bus, said, SERVICE) || tx.send(Heard::AskedToLock).is_ok()
    })?;
    let tx = send.clone();
    let changed = rule("org.freedesktop.DBus.Properties", "PropertiesChanged");
    bus.add_match(
        changed,
        move |(_, now, _): (String, PropMap, Vec<String>), bus, said| match prop_cast(&now, HINT) {
            Some(locked) if is_from(bus, said, SERVICE) => tx.send(Heard::Locked(*locked)).is_ok(),
            _ => true,
        },
    )?;
    // The user may log out and in again, and the screen is another session's.
    let (tx, logins) = mpsc::channel();
    for member in ["SessionNew", "SessionRemoved"] {
        let tx = tx.clone();
        let rule = MatchRule::new_signal(MANAGER, member).with_sender(SERVICE);
        bus.add_match(rule, move |(): (), _, _| tx.send(()).is_ok())?;
    }
    let locked: bool = bus
        .with_proxy(SERVICE, path.clone(), CALL)
        .get(SESSION, HINT)?;
    let _ = send.send(Heard::Locked(locked));
    loop {
        bus.process(Duration::from_secs(3600))?;
        if logins.try_iter().count() > 0 && mine()? != id {
            return Ok(());
        }
    }
}

pub fn watch(send: Sender<Heard>) {
    thread::spawn(move || loop {
        if let Err(why) = listen(&send) {
            eprintln!("webxy-vaultd: no word of the screen's lock: {why}");
        }
        if send.send(Heard::Lost).is_err() {
            return;
        }
        thread::sleep(AGAIN);
    });
}
