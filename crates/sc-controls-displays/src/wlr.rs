//! The compositor's screens, over wlr-output-management: each head as a
//! [`Screen`] whenever the compositor says they changed, and a setup sent
//! back as a configuration.
//!
//! Only springchick is spoken to. A tool started from a nested springchick
//! would otherwise find the desktop it runs in, and could switch its
//! screens off; so the display is `$WAYLAND_DISPLAY` only when that is a
//! springchick socket, and otherwise the first springchick socket in the
//! runtime directory.

use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use sc_heads::Mode;
use wayland_client::backend::ObjectId;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::{event_created_child, Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols_wlr::output_management::v1::client::{
    zwlr_output_configuration_head_v1::ZwlrOutputConfigurationHeadV1,
    zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
    zwlr_output_head_v1::{self, ZwlrOutputHeadV1},
    zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
    zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
};

use crate::Screen;

/// A compositor that isn't there, or went, is looked for again this often.
const RETRY: Duration = Duration::from_secs(5);

/// What the compositor says.
pub enum News {
    /// The screens; `None` with no compositor that offers them.
    Screens(Option<Vec<Screen>>),
    /// The last configuration was applied, or wasn't.
    Applied(bool),
}

/// The sockets to try, best first: `display` when it is springchick's, and
/// then springchick's in the runtime directory, by number.
pub fn sockets(display: Option<&str>, runtime: &[String]) -> Vec<String> {
    let ours = |name: &str| {
        name.strip_prefix("springchick-")
            .and_then(|n| n.parse::<u32>().ok())
    };
    let mut found: Vec<(u32, String)> = runtime
        .iter()
        .filter_map(|name| ours(name).map(|n| (n, name.clone())))
        .collect();
    found.sort();
    let mut names: Vec<String> = display
        .filter(|d| ours(d.rsplit('/').next().unwrap_or(d)).is_some())
        .map(String::from)
        .into_iter()
        .collect();
    for (_, name) in found {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

#[derive(Default)]
struct Head {
    name: String,
    description: String,
    make: String,
    model: String,
    enabled: bool,
    current: Option<ObjectId>,
    modes: Vec<(ObjectId, Mode)>,
    scale: f64,
}

struct Inner {
    manager: Option<ZwlrOutputManagerV1>,
    heads: Vec<(ZwlrOutputHeadV1, Head)>,
    serial: u32,
    news: Sender<News>,
}

/// What both the queue's thread and the tool's share.
#[derive(Clone)]
struct Shared(Arc<Mutex<Inner>>);

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// The way to send the compositor a setup.
#[derive(Clone, Default)]
pub struct Outputs(Arc<Mutex<Option<Link>>>);

/// The connection a setup goes out on, while there is one.
type Link = (Connection, QueueHandle<Shared>, Shared);

impl Outputs {
    /// Each screen on or off, and maybe one's scale. How it went comes as
    /// [`News::Applied`].
    pub fn apply(&self, on: &[(String, bool)], scale: Option<&(String, f64)>, news: &Sender<News>) {
        let link = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let Some((conn, qh, shared)) = link.as_ref() else {
            let _ = news.send(News::Applied(false));
            return;
        };
        let inner = shared.lock();
        let Some(manager) = &inner.manager else {
            let _ = news.send(News::Applied(false));
            return;
        };
        let config = manager.create_configuration(inner.serial, qh, ());
        for (head, state) in &inner.heads {
            let wanted = on
                .iter()
                .find(|(name, _)| *name == state.name)
                .map_or(state.enabled, |(_, on)| *on);
            if wanted {
                let set = config.enable_head(head, qh, ());
                if let Some((_, scale)) = scale.filter(|(name, _)| *name == state.name) {
                    set.set_scale(*scale);
                }
            } else {
                config.disable_head(head);
            }
        }
        config.apply();
        let _ = conn.flush();
    }
}

fn screens(inner: &Inner) -> Vec<Screen> {
    inner
        .heads
        .iter()
        .map(|(_, h)| Screen {
            name: h.name.clone(),
            description: h.description.clone(),
            make: h.make.clone(),
            model: h.model.clone(),
            enabled: h.enabled,
            mode: h
                .current
                .as_ref()
                .and_then(|id| h.modes.iter().find(|(m, _)| m == id))
                .or(h.modes.first())
                .map(|(_, mode)| *mode),
            scale: h.scale,
        })
        .collect()
}

/// Talks to springchick for as long as the tool runs, and tells `news`
/// what it says. A compositor that goes is looked for again.
pub fn run(outputs: Outputs, news: Sender<News>) {
    loop {
        let said = serve(&outputs, &news);
        *outputs.0.lock().unwrap_or_else(|p| p.into_inner()) = None;
        if news.send(News::Screens(None)).is_err() {
            return;
        }
        if said.is_err() {
            std::thread::sleep(RETRY);
        }
    }
}

fn connect() -> Option<Connection> {
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    let names: Vec<String> = std::fs::read_dir(&runtime)
        .ok()?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    let display = std::env::var("WAYLAND_DISPLAY").ok();
    sockets(display.as_deref(), &names)
        .into_iter()
        .find_map(|name| {
            let stream = UnixStream::connect(runtime.join(name)).ok()?;
            Connection::from_socket(stream).ok()
        })
}

/// One connection, until it goes. `Err` when there was none to make, or
/// it offered no output manager.
fn serve(outputs: &Outputs, news: &Sender<News>) -> Result<(), ()> {
    let conn = connect().ok_or(())?;
    let shared = Shared(Arc::new(Mutex::new(Inner {
        manager: None,
        heads: Vec::new(),
        serial: 0,
        news: news.clone(),
    })));
    let (globals, mut queue) = registry_queue_init::<Shared>(&conn).map_err(|_| ())?;
    let qh = queue.handle();
    let manager = globals
        .bind::<ZwlrOutputManagerV1, _, _>(&qh, 1..=4, ())
        .map_err(|_| ())?;
    shared.lock().manager = Some(manager);
    *outputs.0.lock().unwrap_or_else(|p| p.into_inner()) = Some((conn.clone(), qh, shared.clone()));
    let mut state = shared;
    loop {
        if queue.blocking_dispatch(&mut state).is_err() {
            return Ok(());
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Shared {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for Shared {
    fn event(
        state: &mut Self,
        _: &ZwlrOutputManagerV1,
        event: zwlr_output_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut inner = state.lock();
        match event {
            zwlr_output_manager_v1::Event::Head { head } => {
                inner.heads.push((head, Head::default()));
            }
            zwlr_output_manager_v1::Event::Done { serial } => {
                inner.serial = serial;
                let screens = screens(&inner);
                let _ = inner.news.send(News::Screens(Some(screens)));
            }
            zwlr_output_manager_v1::Event::Finished => inner.manager = None,
            _ => {}
        }
    }

    event_created_child!(Shared, ZwlrOutputManagerV1, [
        zwlr_output_manager_v1::EVT_HEAD_OPCODE => (ZwlrOutputHeadV1, ()),
    ]);
}

impl Dispatch<ZwlrOutputHeadV1, ()> for Shared {
    fn event(
        state: &mut Self,
        proxy: &ZwlrOutputHeadV1,
        event: zwlr_output_head_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_output_head_v1::Event;
        let mut inner = state.lock();
        if let Event::Finished = event {
            inner.heads.retain(|(h, _)| h != proxy);
            proxy.release_if_able();
            return;
        }
        let Some((_, head)) = inner.heads.iter_mut().find(|(h, _)| h == proxy) else {
            return;
        };
        match event {
            Event::Name { name } => head.name = name,
            Event::Description { description } => head.description = description,
            Event::Make { make } => head.make = make,
            Event::Model { model } => head.model = model,
            Event::Enabled { enabled } => head.enabled = enabled != 0,
            Event::CurrentMode { mode } => head.current = Some(mode.id()),
            Event::Mode { mode } => head.modes.push((mode.id(), Mode::default())),
            Event::Scale { scale } => head.scale = scale,
            _ => {}
        }
    }

    event_created_child!(Shared, ZwlrOutputHeadV1, [
        zwlr_output_head_v1::EVT_MODE_OPCODE => (ZwlrOutputModeV1, ()),
    ]);
}

trait Release {
    fn release_if_able(&self);
}

impl Release for ZwlrOutputHeadV1 {
    fn release_if_able(&self) {
        if self.version() >= 3 {
            self.release();
        }
    }
}

impl Dispatch<ZwlrOutputModeV1, ()> for Shared {
    fn event(
        state: &mut Self,
        proxy: &ZwlrOutputModeV1,
        event: zwlr_output_mode_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_output_mode_v1::Event;
        let mut inner = state.lock();
        let id = proxy.id();
        let found = inner
            .heads
            .iter_mut()
            .flat_map(|(_, h)| h.modes.iter_mut())
            .find(|(m, _)| *m == id);
        let Some((_, mode)) = found else {
            return;
        };
        match event {
            Event::Size { width, height } => (mode.w, mode.h) = (width, height),
            Event::Refresh { refresh } => mode.refresh = refresh,
            Event::Finished if proxy.version() >= 3 => proxy.release(),
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, ()> for Shared {
    fn event(
        state: &mut Self,
        proxy: &ZwlrOutputConfigurationV1,
        event: zwlr_output_configuration_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_output_configuration_v1::Event;
        let ok = match event {
            Event::Succeeded => true,
            Event::Failed | Event::Cancelled => false,
            _ => return,
        };
        proxy.destroy();
        let _ = state.lock().news.send(News::Applied(ok));
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, ()> for Shared {
    fn event(
        _: &mut Self,
        _: &ZwlrOutputConfigurationHeadV1,
        _: <ZwlrOutputConfigurationHeadV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn only_springchick_is_spoken_to() {
        let runtime = names(&[
            "wayland-1",
            "springchick-1",
            "springchick-1.lock",
            "springchick-0",
            "springchick-ipc.sock",
            "niri.wayland-1.123.sock",
        ]);
        // The desktop it was started from is not tried at all.
        assert_eq!(
            sockets(Some("wayland-1"), &runtime),
            ["springchick-0", "springchick-1"]
        );
        // springchick's own comes first.
        assert_eq!(
            sockets(Some("springchick-1"), &runtime),
            ["springchick-1", "springchick-0"]
        );
        assert!(sockets(None, &names(&["wayland-1"])).is_empty());
    }
}
