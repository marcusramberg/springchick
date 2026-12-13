//! Desktop notifications, over `org.freedesktop.Notifications` on the
//! session bus, which any shell's notification daemon shows. A device's new
//! warning takes the place of its last, so it never has two on screen.

use std::collections::HashMap;
use std::time::Duration;

use dbus::arg::{RefArg, Variant};
use dbus::blocking::Connection;

use crate::tool::Notice;

const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const TIMEOUT: Duration = Duration::from_secs(2);

/// The urgencies of the specification.
const NORMAL: u8 = 1;
const CRITICAL: u8 = 2;

#[derive(Default)]
pub(crate) struct Notifier {
    bus: Option<Connection>,
    /// Each device's last notification, by the id the daemon gave it.
    shown: HashMap<String, u32>,
}

impl Notifier {
    /// Shows `notice`. With no session bus or no daemon it is dropped:
    /// the drawer still says the battery is low.
    pub fn notify(&mut self, notice: &Notice) {
        if self.bus.is_none() {
            self.bus = Connection::new_session().ok();
        }
        let Some(bus) = &self.bus else {
            return;
        };
        let (icon, urgency) = match notice.critical {
            true => ("battery-caution", CRITICAL),
            false => ("battery-low", NORMAL),
        };
        let mut hints: HashMap<&str, Variant<Box<dyn RefArg>>> = HashMap::new();
        hints.insert("urgency", Variant(Box::new(urgency)));
        let replaces = self.shown.get(&notice.device).copied().unwrap_or(0);
        let actions: Vec<&str> = Vec::new();
        let shown: Result<(u32,), _> = bus.with_proxy(NOTIFICATIONS, PATH, TIMEOUT).method_call(
            NOTIFICATIONS,
            "Notify",
            (
                "Bluetooth",
                replaces,
                icon,
                notice.summary.as_str(),
                notice.body.as_str(),
                actions,
                hints,
                -1_i32,
            ),
        );
        match shown {
            Ok((id,)) => {
                self.shown.insert(notice.device.clone(), id);
            }
            // The session bus may have gone with the session: ask anew.
            Err(_) => self.bus = None,
        }
    }
}
