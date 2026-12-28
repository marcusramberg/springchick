//! Notifications, and what a click on one does.

use std::collections::HashMap;
use std::time::Duration;

use calloop::channel::Sender;
use calloop::generic::{FdWrapper, Generic};
use calloop::{Interest, LoopHandle, Mode, PostAction};
use dbus::Message;
use dbus::arg::{PropMap, Variant};
use dbus::channel::{BusType, Channel};

use crate::app::App;
use crate::event::Event;

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

const OPEN: &str = "open";

/// What a notification is about: the block it is from, and a link that waits
/// for the person's word.
#[derive(Clone, Debug, PartialEq)]
pub struct About {
    pub block: Option<String>,
    pub link: Option<String>,
}

impl About {
    fn actions(&self) -> &'static [&'static str] {
        match self.link {
            Some(_) => &["default", "Show", OPEN, "Open"],
            None => &["default", "Show"],
        }
    }

    fn pressed(mut self, key: &str) -> About {
        self.link = self.link.filter(|_| key == OPEN);
        self
    }
}

pub struct Notices {
    bus: Channel,
    events: Sender<Event>,
    /// By the call's serial, until the answer gives an id.
    sent: HashMap<u32, About>,
    shown: HashMap<u32, About>,
    token: Option<(u32, String)>,
}

impl Notices {
    pub fn new(
        handle: &LoopHandle<'static, App>,
        events: Sender<Event>,
    ) -> Result<Notices, Box<dyn std::error::Error>> {
        let mut bus = Channel::get_private(BusType::Session)?;
        bus.set_watch_enabled(true);
        let rule = format!("type='signal',sender='{NAME}',interface='{NAME}'");
        let bus_name = "org.freedesktop.DBus";
        let add =
            Message::new_method_call(bus_name, "/org/freedesktop/DBus", bus_name, "AddMatch")?
                .append1(rule);
        bus.send_with_reply_and_block(add, Duration::from_secs(2))?;
        let fd = bus.watch().fd;
        // SAFETY: the connection, which owns the descriptor, lives in `App`
        // for as long as the loop runs.
        #[allow(unsafe_code)]
        let fd = unsafe { FdWrapper::new(fd) };
        handle.insert_source(
            Generic::new(fd, Interest::READ, Mode::Level),
            |_, _, app: &mut App| {
                let up = app.notices.as_mut().is_some_and(Notices::read);
                Ok(if up {
                    PostAction::Continue
                } else {
                    PostAction::Remove
                })
            },
        )?;
        Ok(Notices {
            bus,
            events,
            sent: HashMap::new(),
            shown: HashMap::new(),
            token: None,
        })
    }

    pub fn show(&mut self, title: &str, body: &str, about: About) {
        let title = if title.is_empty() { "Rex" } else { title };
        // Servers may read the body as markup.
        let body = body
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let mut hints = PropMap::new();
        hints.insert(
            "desktop-entry".to_owned(),
            Variant(Box::new("rex".to_owned())),
        );
        let Ok(notify) = Message::new_method_call(NAME, PATH, NAME, "Notify") else {
            return;
        };
        let notify = notify
            .append3("Rex", 0u32, "")
            .append3(title, body, about.actions())
            .append2(hints, -1i32);
        if let Ok(serial) = self.bus.send(notify) {
            self.sent.insert(serial, about);
        }
        self.bus.flush();
    }

    /// `false` once the bus is gone.
    fn read(&mut self) -> bool {
        let up = self.bus.read_write(Some(Duration::ZERO)).is_ok();
        while let Some(msg) = self.bus.pop_message() {
            self.on_message(&msg);
        }
        up
    }

    fn on_message(&mut self, msg: &Message) {
        if let Some(about) = msg
            .get_reply_serial()
            .and_then(|serial| self.sent.remove(&serial))
        {
            if let Some(id) = msg.get1::<u32>() {
                self.shown.insert(id, about);
            }
            return;
        }
        match msg.member().as_deref() {
            // Comes just before the action it is for.
            Some("ActivationToken") => {
                self.token = msg.read2::<u32, String>().ok();
            }
            Some("ActionInvoked") => {
                let Ok((id, key)) = msg.read2::<u32, String>() else {
                    return;
                };
                let token = self.token.take().filter(|(of, _)| *of == id);
                if let Some(about) = self.shown.get(&id).cloned() {
                    let _ = self.events.send(Event::Pressed {
                        about: about.pressed(&key),
                        token: token.map(|(_, token)| token),
                    });
                }
            }
            Some("NotificationClosed") => {
                if let Some(id) = msg.get1::<u32>() {
                    self.shown.remove(&id);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_opens_by_its_own_action_alone_and_from_the_block_that_asked() {
        let about = About {
            block: Some("block:a".to_owned()),
            link: Some("https://a.example".to_owned()),
        };
        assert_eq!(about.clone().pressed(OPEN), about);
        let shown = About {
            link: None,
            ..about.clone()
        };
        assert_eq!(about.pressed("default"), shown);
    }
}
