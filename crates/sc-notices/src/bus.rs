//! The server apps send notifications to: `org.freedesktop.Notifications` on
//! the session bus. libnotify always uses it, and GLib's `GNotification`
//! falls back to it outside a sandbox.
//!
//! Notifications stay until the user opens or clears them (or the app closes
//! them), so expiry timeouts are ignored.

use std::cell::RefCell;
use std::ffi::CString;
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dbus::arg::{prop_cast, PropMap};
use dbus::blocking::stdintf::org_freedesktop_dbus::RequestNameReply;
use dbus::blocking::LocalConnection;
use dbus::channel::{BusType, Channel, MatchingReceiver, Sender};
use dbus::message::MatchRule;
use dbus::Message;

use crate::core::{Notices, Signal};
use crate::{Event, Item, Kind, NORMAL};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const INTROSPECTION: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
  <interface name="org.freedesktop.Notifications">
    <method name="GetCapabilities"><arg type="as" direction="out"/></method>
    <method name="Notify">
      <arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/>
      <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/>
      <arg type="a{sv}" direction="in"/><arg type="i" direction="in"/><arg type="u" direction="out"/>
    </method>
    <method name="CloseNotification"><arg type="u" direction="in"/></method>
    <method name="GetServerInformation">
      <arg type="s" direction="out"/><arg type="s" direction="out"/>
      <arg type="s" direction="out"/><arg type="s" direction="out"/>
    </method>
    <signal name="NotificationClosed"><arg type="u"/><arg type="u"/></signal>
    <signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
  </interface>
</node>"#;

pub struct Bus {
    conn: LocalConnection,
    fd: i32,
}

impl Bus {
    /// Readable when apps have sent something: `process` then.
    pub fn fd(&self) -> i32 {
        self.fd
    }

    /// Whether the bus is still there: a daemon without one is no use.
    pub fn process(&self) -> bool {
        loop {
            match self.conn.process(Duration::ZERO) {
                Ok(true) => {}
                Ok(false) => return self.conn.channel().is_connected(),
                Err(_) => return false,
            }
        }
    }

    pub fn emit(&self, signals: &[Signal]) {
        emit(&self.conn, signals);
    }
}

fn emit(bus: &LocalConnection, signals: &[Signal]) {
    for s in signals {
        let m = match s {
            Signal::Action { id, key } => Message::new_signal(PATH, NAME, "ActionInvoked")
                .map(|m| m.append2(*id, key.as_str())),
            Signal::Closed { id, reason } => Message::new_signal(PATH, NAME, "NotificationClosed")
                .map(|m| m.append2(*id, *reason)),
        };
        if let Ok(m) = m {
            let _ = bus.send(m);
        }
    }
    bus.channel().flush();
}

/// Takes the server's name, if it is free. What apps send changes `notices`;
/// what clients should hear goes on `outbox`.
pub fn serve(
    notices: Rc<RefCell<Notices>>,
    outbox: Rc<RefCell<Vec<Event>>>,
) -> Result<Bus, String> {
    let mut channel = Channel::get_private(BusType::Session).map_err(|e| e.to_string())?;
    channel.set_watch_enabled(true);
    let fd = channel.watch().fd;
    let conn = LocalConnection::from(channel);
    // Never from under another daemon, and never queued behind one.
    match conn.request_name(NAME, false, false, true) {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {}
        Ok(_) => return Err("another notification daemon is running".into()),
        Err(e) => return Err(e.to_string()),
    }
    conn.start_receive(
        MatchRule::new_method_call(),
        Box::new(move |msg, bus| {
            let member = msg.member().map(|m| m.to_string()).unwrap_or_default();
            let interface = msg.interface().map(|i| i.to_string()).unwrap_or_default();
            let reply = match (interface.as_str(), member.as_str()) {
                (NAME, "GetCapabilities") => msg.method_return().append1(vec![
                    "body",
                    "body-markup",
                    "actions",
                    "persistence",
                ]),
                (NAME, "GetServerInformation") => msg
                    .method_return()
                    .append3("sc-notices", "springchick", env!("CARGO_PKG_VERSION"))
                    .append1("1.2"),
                (NAME, "Notify") => match notification(&msg) {
                    Some((mut item, replaces)) => {
                        item.pid = msg.sender().and_then(|s| sender_pid(bus, &s));
                        item.parents = item.pid.map(parents).unwrap_or_default();
                        let (id, out) = notices.borrow_mut().notify(item, replaces);
                        emit(bus, &out.signals);
                        outbox.borrow_mut().extend(out.events);
                        msg.method_return().append1(id)
                    }
                    None => error(&msg, "org.freedesktop.DBus.Error.InvalidArgs"),
                },
                (NAME, "CloseNotification") => {
                    if let Some(id) = msg.get1::<u32>() {
                        let out = notices.borrow_mut().close(id);
                        emit(bus, &out.signals);
                        outbox.borrow_mut().extend(out.events);
                    }
                    msg.method_return()
                }
                ("org.freedesktop.DBus.Introspectable", "Introspect") => {
                    msg.method_return().append1(INTROSPECTION)
                }
                _ => error(&msg, "org.freedesktop.DBus.Error.UnknownMethod"),
            };
            let _ = bus.send(reply);
            true
        }),
    );
    Ok(Bus { conn, fd })
}

fn sender_pid(bus: &LocalConnection, sender: &str) -> Option<u32> {
    let proxy = bus.with_proxy(
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        Duration::from_millis(200),
    );
    let (pid,): (u32,) = proxy
        .method_call(
            "org.freedesktop.DBus",
            "GetConnectionUnixProcessID",
            (sender,),
        )
        .ok()?;
    Some(pid)
}

/// `pid`'s parents, nearest first, short of init.
fn parents(pid: u32) -> Vec<u32> {
    let mut chain = Vec::new();
    let mut at = pid;
    while chain.len() < 16 {
        let Some(up) = std::fs::read_to_string(format!("/proc/{at}/status"))
            .ok()
            .and_then(|s| ppid(&s))
        else {
            break;
        };
        if up <= 1 {
            break;
        }
        chain.push(up);
        at = up;
    }
    chain
}

fn ppid(status: &str) -> Option<u32> {
    status
        .lines()
        .find_map(|l| l.strip_prefix("PPid:"))
        .and_then(|v| v.trim().parse().ok())
}

fn error(msg: &Message, name: &str) -> Message {
    msg.error(&name.into(), &CString::default())
}

/// Other people's text, cut to what could ever be shown.
fn capped(s: &str, chars: usize) -> String {
    s.chars().take(chars).collect()
}

/// Reads a `Notify` call, and the id it replaces.
fn notification(msg: &Message) -> Option<(Item, u32)> {
    let mut args = msg.iter_init();
    let app_name: String = args.read().ok()?;
    let replaces: u32 = args.read().ok()?;
    let icon: String = args.read().ok()?;
    let summary: String = args.read().ok()?;
    let body: String = args.read().ok()?;
    let actions: Vec<String> = args.read().ok()?;
    let hints: PropMap = args.read().ok()?;
    let app = prop_cast::<String>(&hints, "desktop-entry")
        .map(|d| d.trim_end_matches(".desktop").to_string())
        .filter(|d| is_app_id(d));
    let app_name = capped(app_name.trim(), 64);
    let source = match (&app_name, &app) {
        (n, _) if !n.is_empty() => n.clone(),
        (_, Some(app)) => app.clone(),
        _ => "system".into(),
    };
    let item = Item {
        id: 0,
        kind: Kind::Notification,
        source,
        app,
        icon: if icon.len() > 4096 {
            String::new()
        } else {
            icon
        },
        title: capped(&summary, 256),
        // The markup the specification allows is not drawn.
        body: capped(&strip_markup(&capped(&body, 4096)), 1024),
        actions: actions
            .as_chunks::<2>()
            .0
            .iter()
            .take(16)
            .map(|[key, label]| (capped(key, 64), capped(label, 32)))
            .collect(),
        urgency: prop_cast::<u8>(&hints, "urgency")
            .copied()
            .unwrap_or(NORMAL)
            .min(2),
        transient: prop_cast::<bool>(&hints, "transient")
            .copied()
            .unwrap_or(false),
        pid: None,
        parents: Vec::new(),
        at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        read: false,
        live: false,
        earlier: false,
        path: None,
        thumb: false,
    };
    Some((item, replaces))
}

/// It ends up in a line of springchick's IPC, which takes any verb.
fn is_app_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 255
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Drops `<b>`-style tags and decodes the entities that come with them.
fn strip_markup(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut tag = false;
    for c in body.chars() {
        match c {
            '<' => tag = true,
            '>' if tag => tag = false,
            _ if !tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_is_dropped_and_entities_decoded() {
        assert_eq!(
            strip_markup("<b>Ada</b>: 1 &lt; 2 &amp;&amp; <i>so</i> on"),
            "Ada: 1 < 2 && so on"
        );
    }

    #[test]
    fn the_parent_comes_from_the_status_file() {
        assert_eq!(ppid("Name:\tfoot\nPid:\t42\nPPid:\t17\n"), Some(17));
        assert_eq!(ppid("Name:\tfoot\n"), None);
        assert!(!parents(std::process::id()).is_empty());
    }

    #[test]
    fn an_app_id_cannot_carry_a_second_ipc_line() {
        assert!(is_app_id("org.gnome.Console"));
        assert!(is_app_id("foot-server_2"));
        for bad in ["", "x\nquit", "foot new", "a/b"] {
            assert!(!is_app_id(bad), "{bad:?}");
        }
    }
}
