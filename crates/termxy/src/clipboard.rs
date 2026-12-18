//! Copying and pasting, through the clipboard and the primary selection.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::sync::Arc;

use smithay_client_toolkit::data_device_manager::data_device::DataDeviceHandler;
use smithay_client_toolkit::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use smithay_client_toolkit::data_device_manager::data_source::{
    CopyPasteSource, DataSourceHandler,
};
use smithay_client_toolkit::data_device_manager::{ReadPipe, WritePipe};
use smithay_client_toolkit::primary_selection::device::PrimarySelectionDeviceHandler;
use smithay_client_toolkit::primary_selection::selection::{
    PrimarySelectionSource, PrimarySelectionSourceHandler,
};
use wayland_client::protocol::wl_data_device::WlDataDevice;
use wayland_client::protocol::wl_data_device_manager::DndAction;
use wayland_client::protocol::wl_data_source::WlDataSource;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, QueueHandle};
use wayland_protocols::wp::primary_selection::zv1::client::{
    zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1,
    zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1,
};

use crate::app::App;
use crate::event::{Clipboard, Event};

/// Best first.
const TEXT: [&str; 5] = [
    "text/plain;charset=utf-8",
    "text/plain;charset=UTF-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
];
const PASTE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Default)]
pub struct Clips {
    standard: Option<(CopyPasteSource, Arc<str>)>,
    primary: Option<(PrimarySelectionSource, Arc<str>)>,
}

fn best(offered: &[String]) -> Option<String> {
    let found = TEXT.iter().find(|t| offered.iter().any(|o| o == *t))?;
    Some((*found).to_owned())
}

/// In a thread: whoever reads may be slow.
fn give(text: Arc<str>, pipe: WritePipe) {
    std::thread::spawn(move || {
        let _ = File::from(OwnedFd::from(pipe)).write_all(text.as_bytes());
    });
}

impl App {
    pub fn copy(&mut self, text: String, to: Clipboard) {
        let Some(seat) = &self.seat else { return };
        let text: Arc<str> = text.into();
        match to {
            Clipboard::Standard => {
                if let (Some(manager), Some(device)) = (&self.data_devices, &seat.data) {
                    let source = manager.create_copy_paste_source(&self.qh, TEXT);
                    source.set_selection(device, seat.serial);
                    self.clips.standard = Some((source, text));
                }
            }
            Clipboard::Primary => {
                if let (Some(manager), Some(device)) = (&self.primaries, &seat.primary) {
                    let source = manager.create_selection_source(&self.qh, TEXT);
                    source.set_selection(device, seat.serial);
                    self.clips.primary = Some((source, text));
                }
            }
        }
    }

    pub fn paste(&mut self, block: String, from: Clipboard) {
        let Some(seat) = &self.seat else { return };
        let pipe: Option<ReadPipe> = match from {
            Clipboard::Standard => seat.data.as_ref().and_then(|device| {
                let offer = device.data().selection_offer()?;
                offer.receive(offer.with_mime_types(best)?).ok()
            }),
            Clipboard::Primary => seat.primary.as_ref().and_then(|device| {
                let offer = device.data().selection_offer()?;
                offer.receive(offer.with_mime_types(best)?).ok()
            }),
        };
        let Some(pipe) = pipe else { return };
        let events = self.events.clone();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let file = File::from(OwnedFd::from(pipe));
            if file.take(PASTE_BYTES).read_to_end(&mut bytes).is_ok() && !bytes.is_empty() {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                let _ = events.send(Event::Pasted { block, text });
            }
        });
    }
}

impl DataSourceHandler for App {
    fn accept_mime(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        _: &WlDataSource,
        _: Option<String>,
    ) {
    }

    fn send_request(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        source: &WlDataSource,
        _: String,
        pipe: WritePipe,
    ) {
        if let Some((own, text)) = &self.clips.standard
            && own.inner() == source
        {
            give(text.clone(), pipe);
        }
    }

    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<App>, source: &WlDataSource) {
        self.clips
            .standard
            .take_if(|(own, _)| own.inner() == source);
    }

    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<App>, _: &WlDataSource) {}
    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<App>, _: &WlDataSource) {}
    fn action(&mut self, _: &Connection, _: &QueueHandle<App>, _: &WlDataSource, _: DndAction) {}
}

impl PrimarySelectionSourceHandler for App {
    fn send_request(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        source: &ZwpPrimarySelectionSourceV1,
        _: String,
        pipe: WritePipe,
    ) {
        if let Some((own, text)) = &self.clips.primary
            && own.inner() == source
        {
            give(text.clone(), pipe);
        }
    }

    fn cancelled(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        source: &ZwpPrimarySelectionSourceV1,
    ) {
        self.clips.primary.take_if(|(own, _)| own.inner() == source);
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
    }
    fn leave(&mut self, _: &Connection, _: &QueueHandle<App>, _: &WlDataDevice) {}
    fn motion(&mut self, _: &Connection, _: &QueueHandle<App>, _: &WlDataDevice, _: f64, _: f64) {}
    fn selection(&mut self, _: &Connection, _: &QueueHandle<App>, _: &WlDataDevice) {}
    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<App>, _: &WlDataDevice) {}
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

impl PrimarySelectionDeviceHandler for App {
    fn selection(&mut self, _: &Connection, _: &QueueHandle<App>, _: &ZwpPrimarySelectionDeviceV1) {
    }
}
