//! What the lock screen follows on the system bus: logind asking to lock or
//! unlock, and the battery.

use std::thread;
use std::time::Duration;

use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::blocking::Connection;
use dbus::message::MatchRule;
use sc_status::bus::is_from;

/// Calls `send` when logind asks this session to lock (`true`, as `loginctl
/// lock-session` and the compositor's `lock_on_blank` do) or unlock.
pub fn watch_lock(send: impl Fn(bool) + Send + 'static) {
    const LOGIN: &str = "org.freedesktop.login1";
    thread::spawn(move || {
        let Ok(bus) = Connection::new_system() else {
            return;
        };
        let proxy = |path| bus.with_proxy(LOGIN, path, Duration::from_secs(5));
        // The signals come from the session's own path, not `auto`.
        let path = proxy("/org/freedesktop/login1/session/auto")
            .get::<String>("org.freedesktop.login1.Session", "Id")
            .and_then(|id| {
                proxy("/org/freedesktop/login1").method_call::<(dbus::Path,), _, _, _>(
                    "org.freedesktop.login1.Manager",
                    "GetSession",
                    (id,),
                )
            });
        let path = match path {
            Ok((path,)) => path,
            Err(e) => return eprintln!("sc-lock: no logind session ({e}); nothing asks to unlock"),
        };
        let rule = MatchRule::new()
            .with_type(dbus::MessageType::Signal)
            .with_sender(LOGIN)
            .with_interface("org.freedesktop.login1.Session")
            .with_path(path);
        let _ = bus.add_match(rule, move |_: (), bus, said| {
            match said.member().as_deref() {
                _ if !is_from(bus, said, LOGIN) => {}
                Some("Lock") => send(true),
                Some("Unlock") => send(false),
                _ => {}
            }
            true
        });
        while bus.process(Duration::from_secs(3600)).is_ok() {}
    });
}

/// Calls `send` with the battery (percent, and whether it is plugged in) now
/// and whenever it changes. Never without UPower.
pub fn watch_battery(send: impl Fn(Option<(f32, bool)>) + Send + 'static) {
    thread::spawn(move || {
        let Ok(bus) = Connection::new_system() else {
            return;
        };
        let mut rule =
            MatchRule::new_signal("org.freedesktop.DBus.Properties", "PropertiesChanged");
        rule.path = Some("/org/freedesktop/UPower/devices/DisplayDevice".into());
        // A signal only says to look again, so anyone's will do.
        let _ = bus.add_match(rule, |_: (), _, _| true);
        let mut last = None;
        loop {
            let Ok(battery) = sc_status::bus::battery(&bus) else {
                return;
            };
            if last != Some(battery) {
                send(battery);
                last = Some(battery);
            }
            if bus.process(Duration::from_secs(3600)).is_err() {
                return;
            }
        }
    });
}
