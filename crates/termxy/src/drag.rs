//! Files dragged out of a block, and dropped on one.

use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::sync::Arc;

use libghostty_vt::mouse;
use sc_rex::transfer::{self, Item, Place, Takes};
use smithay_client_toolkit::data_device_manager::data_device::DataDeviceHandler;
use smithay_client_toolkit::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use smithay_client_toolkit::data_device_manager::data_source::DragSource;
use smithay_client_toolkit::shell::WaylandSurface;
use wayland_client::protocol::wl_data_device::WlDataDevice;
use wayland_client::protocol::wl_data_device_manager::DndAction;
use wayland_client::protocol::wl_data_source::WlDataSource;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, QueueHandle};

use crate::app::App;
use crate::event::Event;
use crate::rex::NAME;
use crate::term::Command;

/// Files that an app can open.
const URIS: &str = "text/uri-list";
/// What only our own windows take: a block's files, wherever they are.
const OWN: &str = "application/x-termxy-items";
const URIS_BYTES: u64 = 1024 * 1024;
/// How far a pressed pointer goes before it drags, in logical pixels.
const SLIP: f64 = 8.0;

/// A press on a block that lets things be dragged out of it.
struct Grip {
    block: String,
    serial: u32,
    start: (f64, f64),
    slipped: bool,
    /// Not answered yet, `None`.
    items: Option<Result<Vec<Item>, String>>,
}

/// A drag out of a window of ours.
struct Load {
    source: DragSource,
    from: Place,
    takes: Takes,
    items: Vec<Item>,
    uris: Option<Arc<str>>,
}

#[derive(Default)]
pub struct Drags {
    grip: Option<Grip>,
    load: Option<Load>,
}

impl Drags {
    pub fn uris(&self, source: &WlDataSource, kind: &str) -> Option<Arc<str>> {
        let load = self.load.as_ref().filter(|l| l.source.inner() == source)?;
        load.uris.clone().filter(|_| kind == URIS)
    }

    pub fn over(&mut self, source: &WlDataSource) {
        self.load.take_if(|l| l.source.inner() == source);
    }
}

impl App {
    /// The left button went down, with a serial, or up.
    pub fn grip(&mut self, press: Option<u32>, block: &str, start: (f64, f64)) {
        self.drags.grip = None;
        let at = self.windows.iter().position(|w| w.block == block);
        let (Some(serial), Some(at)) = (press, at) else {
            return;
        };
        if !self.windows[at].takes.drag {
            return;
        }
        let (cell, from) = (self.cell(at, start), self.windows[at].place());
        self.drags.grip = Some(Grip {
            block: block.to_owned(),
            serial,
            start,
            slipped: false,
            items: None,
        });
        let events = self.events.clone();
        std::thread::spawn(move || {
            let items = transfer::lift(NAME, &from, cell);
            let _ = events.send(Event::Lifted { serial, items });
        });
    }

    pub fn lifted(&mut self, serial: u32, items: Result<Vec<Item>, String>) {
        if let Some(grip) = self.drags.grip.as_mut().filter(|g| g.serial == serial) {
            grip.items = Some(items);
            self.drag();
        }
    }

    pub fn drag_to(&mut self, (x, y): (f64, f64)) {
        if let Some(grip) = &mut self.drags.grip {
            grip.slipped |= (x - grip.start.0).hypot(y - grip.start.1) > SLIP;
            self.drag();
        }
    }

    /// Starts the drag once the pointer has moved and there is something to
    /// carry.
    fn drag(&mut self) {
        let ready = |g: &mut Grip| g.slipped && g.items.is_some();
        let Some(grip) = self.drags.grip.take_if(ready) else {
            return;
        };
        let items = match grip.items {
            Some(Ok(items)) if !items.is_empty() => items,
            Some(Err(why)) => {
                let block = grip.block;
                let _ = self.events.send(Event::Undropped { block, why });
                return;
            }
            _ => return,
        };
        let win = self.windows.iter().find(|w| w.block == grip.block);
        let device = self.seat.as_ref().and_then(|s| s.data.as_ref());
        let (Some(win), Some(device), Some(manager)) = (win, device, &self.data_devices) else {
            return;
        };
        let uris: Option<String> = items
            .iter()
            .map(|item| Some(item.uri().filter(|_| win.is_here())? + "\r\n"))
            .collect();
        let kinds = [OWN].into_iter().chain(uris.is_some().then_some(URIS));
        let source = manager.create_drag_and_drop_source(&self.qh, kinds, DndAction::Copy);
        source.start_drag(device, win.window.wl_surface(), None, grip.serial);
        self.drags.load = Some(Load {
            source,
            from: win.place(),
            takes: win.takes.clone(),
            items,
            uris: uris.map(Into::into),
        });
        // The drag has the pointer from here on, and its release.
        let at = self.pointer(&grip.block, grip.start);
        let button = mouse::Button::Left;
        let release = Command::Button {
            button,
            pressed: false,
            at,
        };
        self.tell(&grip.block, release);
    }

    fn offer(&self) -> Option<(DragOffer, usize)> {
        let offer = self.seat.as_ref()?.data.as_ref()?.data().drag_offer()?;
        let at = self.find(&offer.surface)?;
        Some((offer, at))
    }

    /// What of a drag the window under it takes.
    fn taken(&self, offer: &DragOffer, at: usize) -> Option<&'static str> {
        let takes = &self.windows[at].takes;
        let has = |kind: &str| offer.with_mime_types(|kinds| kinds.iter().any(|k| k == kind));
        match &self.drags.load {
            Some(load) if has(OWN) => takes.accepts(&load.items).then_some(OWN),
            _ => (has(URIS) && takes.accepts_files()).then_some(URIS),
        }
    }

    fn drop_on(&mut self, offer: DragOffer, at: usize) {
        let kind = self.taken(&offer, at);
        let cell = self.cell(at, (offer.x, offer.y));
        let win = &self.windows[at];
        let (to, here) = (win.place(), win.is_here());
        let (events, conn) = (self.events.clone(), self.conn.clone());
        let block = to.block.clone();
        let work: Box<dyn FnOnce() -> Result<(), String> + Send> = match (kind, &self.drags.load) {
            (Some(OWN), Some(load)) => {
                let same = win.takes.same_machine(&load.takes);
                let (items, from) = (load.items.clone(), load.from.clone());
                offer.finish();
                offer.destroy();
                Box::new(move || transfer::deliver(NAME, &items, Some(&from), &to, cell, same))
            }
            (Some(_), _) => {
                let pipe = offer.receive(URIS.to_owned());
                Box::new(move || {
                    let mut list = String::new();
                    let read = pipe.and_then(|pipe| {
                        let file = File::from(OwnedFd::from(pipe));
                        file.take(URIS_BYTES).read_to_string(&mut list)
                    });
                    offer.finish();
                    offer.destroy();
                    let _ = conn.flush();
                    read.map_err(|e| format!("The app that was dragged from failed: {e}"))?;
                    let host = rustix::system::uname();
                    let host = host.nodename().to_string_lossy();
                    let files = transfer::files(&list, &host)?;
                    let items = files.iter().map(|path| Item::from_desktop(path));
                    let items = items.collect::<Result<Vec<_>, _>>()?;
                    transfer::deliver(NAME, &items, None, &to, cell, here)
                })
            }
            (None, _) => return offer.destroy(),
        };
        std::thread::spawn(move || {
            if let Err(why) = work() {
                let _ = events.send(Event::Undropped { block, why });
            }
        });
    }
}

impl DataDeviceHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        _: &WlDataDevice,
        _: f64,
        _: f64,
        _: &WlSurface,
    ) {
        if let Some((offer, at)) = self.offer() {
            let kind = self.taken(&offer, at);
            offer.accept_mime_type(offer.serial, kind.map(str::to_owned));
            let action = kind.map_or(DndAction::empty(), |_| DndAction::Copy);
            offer.set_actions(action, action);
        }
    }

    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<App>, _: &WlDataDevice) {
        if let Some((offer, at)) = self.offer() {
            self.drop_on(offer, at);
        }
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<App>, _: &WlDataDevice) {}
    fn motion(&mut self, _: &Connection, _: &QueueHandle<App>, _: &WlDataDevice, _: f64, _: f64) {}
    fn selection(&mut self, _: &Connection, _: &QueueHandle<App>, _: &WlDataDevice) {}
}

impl DataOfferHandler for App {
    fn source_actions(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
    }
    fn selected_action(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
    }
}
