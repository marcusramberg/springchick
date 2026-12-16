//! springchick's lock screen, on a phone and on a desktop: an
//! ext-session-lock client in the look of fjord's. A keyboard types the
//! password, fingers the PIN on a pad, and a fingerprint sensor unlocks by
//! itself. One process is one lock: the compositor starts it to lock, and it
//! leaves when the session is unlocked. Standalone: any other locker can
//! replace it.

mod bus;
mod draw;
mod keys;
mod layout;
mod notes;
mod pam;
mod screen;

use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::time::Instant;

use sc_fingerprint::verify;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData},
    delegate_dispatch2, delegate_registry,
    dispatch2::Dispatch2,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers, RepeatInfo},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        touch::TouchHandler,
        Capability, SeatHandler, SeatState,
    },
    session_lock::{
        SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface,
        SessionLockSurfaceConfigure,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface, wl_touch},
    Connection, Proxy, QueueHandle,
};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};

use layout::Layout;
use screen::{Effect, Event, Finger, Screen};

/// A surface's fractional scale and the viewport that maps its buffer back.
struct Hidpi(WpViewport, WpFractionalScaleV1);

impl Drop for Hidpi {
    fn drop(&mut self) {
        self.0.destroy();
        self.1.destroy();
    }
}

/// The lock's surface, and the output it covers.
struct Surface {
    hidpi: Option<Hidpi>,
    lock: SessionLockSurface,
    output: wl_output::WlOutput,
}

enum Update {
    Battery(Option<(f32, bool)>),
    /// logind: lock, which a locked session takes as back to the first
    /// screen, or unlock.
    Lock(bool),
    /// PAM's answer, with the showing its password was typed in.
    Auth(u32, bool),
    Fprint(verify::Event),
}

/// Hands the main loop an update from another thread, and wakes it.
struct Updates(mpsc::Sender<Update>, UnixStream);

impl Updates {
    fn send(&self, update: Update) {
        let _ = self.0.send(update);
        let _ = (&self.1).write(&[0]);
    }
}

impl Clone for Updates {
    fn clone(&self) -> Updates {
        Updates(self.0.clone(), self.1.try_clone().expect("dup"))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sensor {
    Idle,
    /// Asked to read, and reading until it says otherwise.
    On,
    /// It gave up: no sensor, no enrolled finger, too many wrong ones.
    Off,
}

struct App {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor: CompositorState,
    shm: Shm,
    /// With both, surfaces are drawn at the output's own scale.
    fractional: Option<(WpFractionalScaleManagerV1, WpViewporter)>,
    qh: QueueHandle<App>,
    session: SessionLock,
    surface: Option<Surface>,
    pool: Option<SlotPool>,
    scale: f32,
    w: u32,
    h: u32,
    dirty: bool,
    frame_pending: bool,
    /// A frame got to the panel since the lock or the last reset: it is lit.
    lit: bool,
    /// The right password or finger came before the compositor's `locked`.
    unlocking: bool,
    /// What to exit with.
    done: Option<i32>,
    theme: sc_config::Theme,
    tiling: sc_config::Layout,
    /// `[xkb] layout`, to name the one in use.
    layouts: String,
    /// This machine's panel, and the same fitted to the surface.
    device: Option<sc_panel::Panel>,
    panel: Option<sc_panel::Panel>,
    phone: bool,
    fonts: draw::Fonts,
    screen: Screen,
    /// Bumped by every reset: PAM's answer to an earlier one is dropped.
    showing: u32,
    clock: String,
    who: String,
    battery: Option<(f32, bool)>,
    notes: notes::Notes,
    notices: Option<sc_notices::Client>,
    notices_retry: f64,
    notices_backoff: f64,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    mods: Modifiers,
    /// The keyboard layout in use, counted through `layouts`.
    group: u32,
    repeat: keys::Repeat,
    /// The finger on the pad.
    finger: Option<i32>,
    fprint: mpsc::Sender<verify::Cmd>,
    sensor: Sensor,
    /// The sensor's read in progress: what an earlier one says is dropped.
    read: u32,
    updates: Updates,
    haptics: Option<sc_haptics::Haptics>,
    epoch: Instant,
}

fn main() {
    let conn = Connection::connect_to_env().expect("no wayland compositor");
    let (globals, mut queue) = registry_queue_init(&conn).expect("registry");
    let qh = queue.handle();
    // Before anything else: the config and the fonts can wait, the lock not.
    let session = match SessionLockState::new(&globals, &qh).lock(&qh) {
        Ok(session) => session,
        Err(e) => {
            eprintln!("sc-lock: the compositor has no session lock: {e}");
            std::process::exit(1);
        }
    };
    let _ = conn.flush();

    let (updates_tx, updates) = mpsc::channel();
    let (mut wake_rx, wake_tx) = UnixStream::pair().expect("socketpair");
    wake_rx.set_nonblocking(true).expect("nonblocking");
    let to_main = Updates(updates_tx, wake_tx);
    let tx = to_main.clone();
    bus::watch_lock(move |lock| tx.send(Update::Lock(lock)));
    let tx = to_main.clone();
    bus::watch_battery(move |battery| tx.send(Update::Battery(battery)));
    let tx = to_main.clone();
    let (fprint, reader) = verify::watch(move |event| tx.send(Update::Fprint(event)));

    let config = sc_config::load();
    let mut app = App {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh).expect("wl_compositor"),
        shm: Shm::bind(&globals, &qh).expect("wl_shm"),
        fractional: globals
            .bind(&qh, 1..=1, ScaleData)
            .ok()
            .zip(globals.bind(&qh, 1..=1, ScaleData).ok()),
        qh: qh.clone(),
        session,
        surface: None,
        pool: None,
        scale: 1.0,
        w: 0,
        h: 0,
        dirty: false,
        frame_pending: false,
        lit: false,
        unlocking: false,
        done: None,
        theme: config.theme,
        tiling: config.layout,
        layouts: config.xkb.layout,
        device: sc_panel::detect(),
        panel: None,
        phone: false,
        fonts: draw::Fonts::new(),
        screen: Screen::default(),
        showing: 0,
        clock: clock().0,
        who: who(),
        battery: None,
        notes: notes::Notes::default(),
        notices: None,
        notices_retry: 0.0,
        notices_backoff: 1.0,
        keyboard: None,
        mods: Modifiers::default(),
        group: 0,
        repeat: keys::Repeat::default(),
        finger: None,
        fprint,
        sensor: Sensor::Idle,
        read: 0,
        updates: to_main,
        haptics: sc_haptics::Haptics::new("sc-lock").ok(),
        epoch: Instant::now(),
    };

    let code = loop {
        if let Err(e) = queue.dispatch_pending(&mut app) {
            eprintln!("sc-lock: wayland dispatch: {e}");
            break 1;
        }
        for update in updates.try_iter() {
            app.update(update);
        }
        app.take_notices();
        let (clock, next_minute) = clock();
        if clock != app.clock {
            app.clock = clock;
            app.redraw(true);
        }
        if let Some(event) = app.repeat.due(app.now()) {
            app.apply(event);
        }
        if let Some(code) = app.done {
            break code;
        }
        if let Err(e) = queue.flush() {
            eprintln!("sc-lock: wayland flush: {e}");
            break 1;
        }
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let now = app.now();
        let wait = [
            app.repeat.deadline(),
            (app.phone && app.notices.is_none()).then_some(app.notices_retry),
        ]
        .into_iter()
        .flatten()
        .map(|at| (at - now).max(0.0))
        .fold(next_minute as f64, f64::min);
        let timeout = rustix::event::Timespec {
            tv_sec: wait as i64,
            tv_nsec: (wait.fract() * 1e9) as i64,
        };
        let readable = {
            let fd = guard.connection_fd();
            // Without sc-notices, the wake end stands in twice.
            let notes = app.notices.as_ref().map_or(wake_rx.as_fd(), |n| n.as_fd());
            let mut fds = [
                rustix::event::PollFd::new(&fd, rustix::event::PollFlags::IN),
                rustix::event::PollFd::new(&wake_rx, rustix::event::PollFlags::IN),
                rustix::event::PollFd::new(&notes, rustix::event::PollFlags::IN),
            ];
            let _ = rustix::event::poll(&mut fds, Some(&timeout));
            !fds[0].revents().is_empty()
        };
        if readable {
            if let Err(e) = guard.read() {
                if !matches!(e, wayland_client::backend::WaylandError::Io(ref io) if io.kind() == std::io::ErrorKind::WouldBlock)
                {
                    eprintln!("sc-lock: wayland read: {e}");
                    break 1;
                }
            }
        } else {
            drop(guard);
        }
        let _ = wake_rx.read(&mut [0; 64]);
    };
    // The compositor must have the unlock before its client goes, or it
    // takes the locker for dead and stays locked.
    let _ = queue.roundtrip(&mut app);
    drop(app);
    // The sensor is let go of before the next lock asks for it.
    let _ = reader.join();
    std::process::exit(code);
}

/// `HH:MM` (local time) and the seconds until it changes.
fn clock() -> (String, i64) {
    // SAFETY: plain libc calls on a zeroed out-struct.
    let tm = unsafe {
        let mut tm = std::mem::zeroed::<libc::tm>();
        // localtime_r alone never notices the zone changing.
        extern "C" {
            fn tzset();
        }
        tzset();
        libc::localtime_r(&libc::time(std::ptr::null_mut()), &mut tm);
        tm
    };
    (
        format!("{:02}:{:02}", tm.tm_hour, tm.tm_min),
        60 - tm.tm_sec.min(59) as i64,
    )
}

/// `user on host`: whose session is locked, and where.
fn who() -> String {
    let user = pam::current_user().map(|user| user.to_string_lossy().into_owned());
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    match (user, host.trim()) {
        (Some(user), "") => user,
        (Some(user), host) => format!("{user} on {host}"),
        (None, host) => host.into(),
    }
}

fn buffer<'a>(
    pool: &'a mut Option<SlotPool>,
    shm: &Shm,
    w: i32,
    h: i32,
) -> Option<(smithay_client_toolkit::shm::slot::Buffer, &'a mut [u8])> {
    let pool =
        pool.get_or_insert_with(|| SlotPool::new((w * h * 4) as usize, shm).expect("shm pool"));
    pool.create_buffer(w, h, w * 4, wl_shm::Format::Argb8888)
        .ok()
}

impl App {
    fn now(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64()
    }

    fn update(&mut self, update: Update) {
        match update {
            Update::Battery(battery) => {
                self.battery = battery;
                self.redraw(true);
            }
            Update::Lock(true) => self.reset(),
            Update::Lock(false) => self.unlock(),
            // The screen went dark since: that password was another showing's.
            Update::Auth(showing, _) if showing != self.showing => {}
            Update::Auth(_, ok) => self.apply(Event::Auth(ok)),
            Update::Fprint(event) => self.fingerprint(event),
        }
    }

    /// Gives the screen what happened, and does what it says.
    fn apply(&mut self, event: Event) {
        match self.screen.apply(event) {
            Effect::None => return,
            Effect::Redraw => {}
            Effect::Check(password) => {
                let (updates, showing) = (self.updates.clone(), self.showing);
                std::thread::spawn(move || {
                    updates.send(Update::Auth(showing, pam::authenticate(&password)));
                });
            }
            Effect::Unlock => return self.unlock(),
            Effect::Refused => {
                if let Some(haptics) = &self.haptics {
                    haptics.trigger("bell-terminal");
                }
            }
        }
        self.sense();
        self.redraw(false);
    }

    /// Asked to lock while locked, as when the panel goes dark: back to the
    /// first screen, for whoever lights it next.
    fn reset(&mut self) {
        self.showing += 1;
        self.rest_sensor();
        self.sensor = Sensor::Idle;
        self.lit = false;
        self.finger = None;
        self.repeat.stop();
        self.screen.apply(Event::Reset);
        self.redraw(true);
    }

    /// Unlocks and leaves, once the compositor has said `locked`: left
    /// before that, it would stay locked alone.
    fn unlock(&mut self) {
        self.unlocking = true;
        if self.session.is_locked() {
            self.session.unlock();
            self.done = Some(0);
        }
    }

    /// Where the parts are, for the surface as it is.
    fn layout(&self) -> Layout {
        let panel = self.panel.as_ref();
        Layout::new(
            (self.w as f32, self.h as f32),
            self.phone,
            self.screen.pad(),
            panel.map_or(0.0, |p| p.corner_radius),
            panel.and_then(|p| p.fingerprint),
        )
    }

    /// Phone or desktop, and the panel under the surface.
    fn fit(&mut self) {
        let info = self.surface.as_ref();
        let info = info.and_then(|s| self.output_state.info(&s.output));
        // The compositor goes by the panel as mounted, which is the mode's
        // size: the logical size turns with the phone.
        let (pw, ph) = info
            .and_then(|i| i.modes.iter().find(|m| m.current).map(|m| m.dimensions))
            .unwrap_or((self.w as i32, self.h as i32));
        self.phone = !self.tiling.columns(pw as f32, ph as f32);
        let device = self.device.as_ref();
        self.panel = device.and_then(|p| p.fit(self.w as i32, self.h as i32));
    }

    /// Reads fingers while the panel is lit and no pad is over the sensor,
    /// where a digit would be a wrong finger.
    fn sense(&mut self) {
        let covered = self.screen.pad() && self.layout().pad_covers_sensor();
        match (self.lit && !covered, self.sensor) {
            (true, Sensor::Idle) => {
                self.read += 1;
                let _ = self.fprint.send(verify::Cmd::Start(self.read));
                self.sensor = Sensor::On;
            }
            (false, Sensor::On) => self.rest_sensor(),
            _ => {}
        }
    }

    fn rest_sensor(&mut self) {
        if self.sensor == Sensor::On {
            let _ = self.fprint.send(verify::Cmd::Stop);
            self.sensor = Sensor::Idle;
            self.screen.apply(Event::Finger(Finger::Off));
        }
    }

    fn fingerprint(&mut self, event: verify::Event) {
        let (read, finger) = match event {
            verify::Event::Ready(read) => (read, Finger::Reading),
            verify::Event::Matched(read) => (read, Finger::Matched),
            verify::Event::Missed(read) => (read, Finger::Missed),
            verify::Event::Retry(read) => (read, Finger::Unclear),
            verify::Event::Off(read) => (read, Finger::Off),
        };
        if read != self.read || self.sensor != Sensor::On {
            return;
        }
        if finger == Finger::Off {
            self.sensor = Sensor::Off;
        }
        self.apply(Event::Finger(finger));
    }

    /// Connects to sc-notices if it isn't, and takes what it sent. A phone's
    /// cover lists them; a desktop's lock shows none.
    fn take_notices(&mut self) {
        if !self.phone {
            return;
        }
        if self.notices.is_none() && self.now() >= self.notices_retry {
            match sc_notices::Client::connect() {
                Ok(client) => {
                    self.notices = Some(client);
                    self.notices_backoff = 1.0;
                }
                // Not running at all: don't wake the phone every second.
                Err(_) => {
                    self.notices_retry = self.now() + self.notices_backoff;
                    self.notices_backoff = (self.notices_backoff * 2.0).min(8.0);
                }
            }
        }
        let Some(client) = &mut self.notices else {
            return;
        };
        let Ok(events) = client.events() else {
            self.notices = None;
            self.notices_retry = self.now() + 1.0;
            self.notes.clear();
            return self.redraw(true);
        };
        let mut changed = false;
        for event in events {
            changed |= self.notes.apply(event);
        }
        if changed {
            self.redraw(true);
        }
    }

    fn hidpi(&self, surface: &wl_surface::WlSurface) -> Option<Hidpi> {
        let (manager, viewporter) = self.fractional.as_ref()?;
        Some(Hidpi(
            viewporter.get_viewport(surface, &self.qh, ScaleData),
            manager.get_fractional_scale(surface, &self.qh, ScaleData),
        ))
    }

    fn set_scale(&mut self, scale: f32) {
        if scale != self.scale {
            self.scale = scale;
            self.redraw(true);
        }
    }

    /// Covers `output` with the lock's surface.
    fn cover(&mut self, output: wl_output::WlOutput) {
        let surface = self.compositor.create_surface(&self.qh);
        let hidpi = self.hidpi(&surface);
        let lock = self.session.create_lock_surface(surface, &output, &self.qh);
        self.surface = Some(Surface {
            hidpi,
            lock,
            output,
        });
        (self.w, self.h) = (0, 0);
        self.frame_pending = false;
    }

    /// Draws once the frame in flight is shown, or `now`: a dark panel shows
    /// no frame, and must wake to the right one.
    fn redraw(&mut self, now: bool) {
        self.dirty = true;
        if now || !self.frame_pending {
            self.draw();
        }
    }

    fn draw(&mut self) {
        let Some(surface) = &self.surface else { return };
        if self.w == 0 {
            return;
        }
        let wl = surface.lock.wl_surface();
        match &surface.hidpi {
            Some(Hidpi(viewport, _)) => viewport.set_destination(self.w as i32, self.h as i32),
            None => wl.set_buffer_scale(self.scale as i32),
        }
        let px = |n: u32| (n as f32 * self.scale).round() as i32;
        let (w, h) = (px(self.w), px(self.h));
        let layout = self.layout();
        let name = keys::layout_name(&self.layouts, self.group);
        let sensor = self.panel.as_ref().and_then(|p| p.fingerprint);
        let view = self.screen.view(self.phone, sensor.is_some(), name);
        let scene = draw::Scene {
            view: &view,
            layout: &layout,
            theme: &self.theme,
            clock: &self.clock,
            who: &self.who,
            // A phone's seat has a keyboard too, the one on its screen.
            chip: (!self.phone && self.keyboard.is_some()).then_some(name),
            battery: self.battery,
            notes: self.notes.list(),
            now: sc_env::unix_secs(),
        };
        let Some((buffer, pixels)) = buffer(&mut self.pool, &self.shm, w, h) else {
            return;
        };
        draw::lock(pixels, (w, h), self.scale, &self.fonts, &scene);
        wl.damage_buffer(0, 0, w, h);
        self.dirty = false;
        self.frame_pending = true;
        wl.frame(&self.qh, FrameCallbackData(wl.clone()));
        let _ = buffer.attach_to(wl);
        wl.commit();
    }

    fn down(&mut self, id: i32, (x, y): (f64, f64), touch: bool) {
        let at = (x as f32, y as f32);
        let layout = self.layout();
        // A finger on the sensor is the sensor's.
        if self.finger.is_some() || (self.sensor == Sensor::On && layout.on_sensor(at)) {
            return;
        }
        if self.screen.pad() {
            self.finger = Some(id);
            self.apply(Event::Down(layout.key_at(at)));
        } else if touch || self.phone {
            // A mouse on a desktop has a keyboard beside it.
            self.apply(Event::Reveal);
        }
    }

    fn motion(&mut self, id: i32, (x, y): (f64, f64)) {
        if self.finger == Some(id) {
            let key = self.layout().key_at((x as f32, y as f32));
            self.apply(Event::Move(key));
        }
    }

    fn up(&mut self, id: i32) {
        if self.finger == Some(id) {
            self.finger = None;
            self.apply(Event::Up);
        }
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        factor: i32,
    ) {
        if self.fractional.is_none() {
            self.set_scale(factor as f32);
        }
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.frame_pending = false;
        self.lit = true;
        self.sense();
        if self.dirty {
            self.draw();
        }
    }
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        if self.surface.is_none() {
            self.cover(output);
        }
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.fit();
        self.redraw(true);
    }
    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        if self.surface.as_ref().is_some_and(|s| s.output == output) {
            self.surface = None;
            let next = self.output_state.outputs().find(|o| *o != output);
            if let Some(next) = next {
                self.cover(next);
            }
        }
    }
}

impl SessionLockHandler for App {
    fn locked(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        if self.unlocking {
            self.unlock();
        }
    }

    /// Refused: another locker has the session.
    fn finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        self.done = Some(1);
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: SessionLockSurface,
        configure: SessionLockSurfaceConfigure,
        _: u32,
    ) {
        (self.w, self.h) = configure.new_size;
        self.fit();
        self.redraw(true);
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        match capability {
            Capability::Keyboard if self.keyboard.is_none() => {
                self.keyboard = self.seat_state.get_keyboard(qh, &seat, None).ok();
                self.redraw(true);
            }
            Capability::Touch => {
                let _ = self.seat_state.get_touch(qh, &seat);
            }
            Capability::Pointer => {
                let _ = self.seat_state.get_pointer(qh, &seat);
            }
            _ => {}
        }
    }
    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard {
            if let Some(keyboard) = self.keyboard.take() {
                keyboard.release();
            }
            self.repeat.stop();
            self.redraw(true);
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
    }
    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
        self.repeat.stop();
    }
    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        key: KeyEvent,
    ) {
        let (ctrl, alt) = (self.mods.ctrl, self.mods.alt);
        if let Some(event) = keys::event(key.keysym, key.utf8.as_deref(), ctrl, alt) {
            self.repeat.press(key.raw_code, event, self.now());
            self.apply(event);
        }
    }
    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: KeyEvent,
    ) {
    }
    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        key: KeyEvent,
    ) {
        self.repeat.release(key.raw_code);
    }
    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        modifiers: Modifiers,
        _: RawModifiers,
        layout: u32,
    ) {
        self.mods = modifiers;
        if layout != self.group {
            self.group = layout;
            self.redraw(false);
        }
    }
    fn update_repeat_info(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        info: RepeatInfo,
    ) {
        self.repeat.pace(match info {
            RepeatInfo::Repeat { rate, delay } => Some((rate.get(), delay)),
            RepeatInfo::Disable => None,
        });
    }
}

impl TouchHandler for App {
    fn down(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: u32,
        _: u32,
        _: wl_surface::WlSurface,
        id: i32,
        position: (f64, f64),
    ) {
        self.down(id, position, true);
    }
    fn up(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: u32,
        _: u32,
        id: i32,
    ) {
        self.up(id);
    }
    fn motion(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: u32,
        id: i32,
        position: (f64, f64),
    ) {
        self.motion(id, position);
    }
    fn shape(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: i32,
        _: f64,
        _: f64,
    ) {
    }
    fn orientation(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_touch::WlTouch,
        _: i32,
        _: f64,
    ) {
    }
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        self.finger = None;
        self.apply(Event::Cancel);
    }
}

/// The mouse as one finger.
const POINTER_TOUCH: i32 = -1;

impl PointerHandler for App {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for e in events {
            match e.kind {
                PointerEventKind::Press { .. } => self.down(POINTER_TOUCH, e.position, false),
                PointerEventKind::Release { .. } => self.up(POINTER_TOUCH),
                PointerEventKind::Motion { .. } => self.motion(POINTER_TOUCH, e.position),
                _ => {}
            }
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

/// User data for fractional-scale and viewporter.
struct ScaleData;

impl Dispatch2<WpFractionalScaleV1, App> for ScaleData {
    fn event(
        &self,
        app: &mut App,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            app.set_scale(scale as f32 / 120.0);
        }
    }
}

macro_rules! no_events {
    ($($ty:ty: $data:ty),+ $(,)?) => {$(
        impl Dispatch2<$ty, App> for $data {
            fn event(
                &self,
                _: &mut App,
                _: &$ty,
                _: <$ty as Proxy>::Event,
                _: &Connection,
                _: &QueueHandle<App>,
            ) {
            }
        }
    )+};
}

no_events!(
    WpFractionalScaleManagerV1: ScaleData,
    WpViewporter: ScaleData,
    WpViewport: ScaleData,
);

delegate_registry!(App);
delegate_dispatch2!(App);
