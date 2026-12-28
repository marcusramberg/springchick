//! Holds what was copied, so that whoever asked for a copy never has it.

#![forbid(unsafe_code)]

use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{event_created_child, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self as device, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::ExtDataControlOfferV1,
    ext_data_control_source_v1::{self as source, ExtDataControlSourceV1},
};
use webxy_vault::secret::Secret;

const TEXT: [&str; 4] = [
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "STRING",
];
/// What KeePassXC marks its own with. springchick keeps no copy of it.
const HINT: &str = "x-kde-passwordManagerHint";

#[derive(Default)]
struct Clip {
    text: Option<Secret>,
    seat: Option<wl_seat::WlSeat>,
    manager: Option<ExtDataControlManagerV1>,
    gone: bool,
}

/// Copied, until this is dropped or something else is copied.
pub struct Held(#[allow(dead_code)] UnixStream);

/// `clears` is for a secret: how long it stays.
pub fn copy(text: Secret, clears: Option<Duration>) -> Result<Held, String> {
    let fail = |why: String| {
        eprintln!("the clipboard: {why}");
        "The clipboard could not be reached. springchick must be running on this machine."
            .to_owned()
    };
    let connection = Connection::connect_to_env().map_err(|e| fail(e.to_string()))?;
    let mut queue = connection.new_event_queue();
    let handle = queue.handle();
    connection.display().get_registry(&handle, ());
    let mut clip = Clip {
        text: Some(text),
        ..Clip::default()
    };
    queue
        .roundtrip(&mut clip)
        .map_err(|e| fail(e.to_string()))?;
    let (Some(manager), Some(seat)) = (&clip.manager, &clip.seat) else {
        return Err(fail("no ext_data_control_v1".into()));
    };
    let source = manager.create_data_source(&handle, ());
    TEXT.iter()
        .chain(clears.is_some().then_some(&HINT))
        .for_each(|kind| source.offer((*kind).to_owned()));
    let device = manager.get_data_device(seat, &handle, ());
    device.set_selection(Some(&source));
    queue
        .roundtrip(&mut clip)
        .map_err(|e| fail(e.to_string()))?;

    let (held, dropped) = UnixStream::pair().map_err(|e| fail(e.to_string()))?;
    let until = clears.map(|clears| Instant::now() + clears);
    std::thread::spawn(move || {
        while !clip.gone && wait(&connection, &mut queue, &mut clip, &dropped, until) {}
        // Taken off the clipboard by the compositor, if it is still what is there.
        source.destroy();
        let _ = connection.flush();
    });
    Ok(Held(held))
}

/// False once it is to go.
fn wait(
    connection: &Connection,
    queue: &mut EventQueue<Clip>,
    clip: &mut Clip,
    dropped: &UnixStream,
    until: Option<Instant>,
) -> bool {
    if queue.dispatch_pending(clip).is_err() || connection.flush().is_err() || clip.gone {
        return false;
    }
    let Some(read) = connection.prepare_read() else {
        return true;
    };
    let left = until.map(|until| until.saturating_duration_since(Instant::now()));
    if left.is_some_and(|left| left.is_zero()) {
        return false;
    }
    // A millisecond over, so that it is not woken just short of the time.
    let left = left.and_then(|left| (left + Duration::from_millis(1)).try_into().ok());
    let mut waits = [
        PollFd::from_borrowed_fd(read.connection_fd(), PollFlags::IN),
        PollFd::from_borrowed_fd(dropped.as_fd(), PollFlags::IN),
    ];
    match poll(&mut waits, left.as_ref()) {
        Err(rustix::io::Errno::INTR) => return true,
        Err(_) => return false,
        Ok(_) => {}
    }
    if !waits[1].revents().is_empty() {
        return false;
    }
    waits[0].revents().is_empty() || read.read().is_ok()
}

impl Dispatch<wl_registry::WlRegistry, ()> for Clip {
    fn event(
        clip: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name, interface, ..
        } = event
        else {
            return;
        };
        if interface == wl_seat::WlSeat::interface().name && clip.seat.is_none() {
            clip.seat = Some(registry.bind(name, 1, handle, ()));
        } else if interface == ExtDataControlManagerV1::interface().name {
            clip.manager = Some(registry.bind(name, 1, handle, ()));
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, ()> for Clip {
    fn event(
        clip: &mut Self,
        _: &ExtDataControlSourceV1,
        event: source::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            source::Event::Send { mime_type, fd } => {
                let text = match mime_type.as_str() {
                    HINT => "secret",
                    _ => clip.text.as_ref().map_or("", Secret::expose),
                };
                let _ = std::fs::File::from(fd).write_all(text.as_bytes());
            }
            source::Event::Cancelled => clip.gone = true,
            _ => {}
        }
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for Clip {
    fn event(
        _: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: device::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Every selection is offered to this too, its own among them.
        if let device::Event::Selection { id: Some(offer) }
        | device::Event::PrimarySelection { id: Some(offer) } = event
        {
            offer.destroy();
        }
    }

    event_created_child!(Clip, ExtDataControlDeviceV1, [
        device::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

macro_rules! says_nothing {
    ($($object:ty),*) => {$(
        impl Dispatch<$object, ()> for Clip {
            fn event(
                _: &mut Self,
                _: &$object,
                _: <$object as Proxy>::Event,
                (): &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }
    )*};
}

says_nothing!(
    wl_seat::WlSeat,
    ExtDataControlManagerV1,
    ExtDataControlOfferV1
);
