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
use sc_rex::open;

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

#[derive(Clone, Debug)]
pub enum Click {
    Raise(String),
    Open(String),
}

pub struct Notices {
    bus: Channel,
    events: Sender<Event>,
    /// By the call's serial, until the answer gives an id.
    sent: HashMap<u32, Click>,
    shown: HashMap<u32, Click>,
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

    pub fn show(&mut self, title: &str, body: &str, click: Click) {
        let actions = match click {
            Click::Raise(_) => ["default", "Show"],
            Click::Open(_) => ["open", "Open"],
        };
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
            .append3(title, body, &actions[..])
            .append2(hints, -1i32);
        if let Ok(serial) = self.bus.send(notify) {
            self.sent.insert(serial, click);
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
        if let Some(click) = msg
            .get_reply_serial()
            .and_then(|serial| self.sent.remove(&serial))
        {
            if let Some(id) = msg.get1::<u32>() {
                self.shown.insert(id, click);
            }
            return;
        }
        match msg.member().as_deref() {
            // Comes just before the action it is for.
            Some("ActivationToken") => {
                self.token = msg.read2::<u32, String>().ok();
            }
            Some("ActionInvoked") => {
                let Ok((id, _)) = msg.read2::<u32, String>() else {
                    return;
                };
                let token = self.token.take().filter(|(of, _)| *of == id);
                match self.shown.get(&id).cloned() {
                    Some(Click::Raise(block)) => {
                        let token = token.map(|(_, t)| t);
                        let _ = self.events.send(Event::Raise { block, token });
                    }
                    Some(Click::Open(url)) => {
                        let token = token.as_ref().map(|(_, token)| token.as_str());
                        if let Err(e) = open::open(&url, token) {
                            eprintln!("termxy: {e:?}");
                        }
                    }
                    None => {}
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
