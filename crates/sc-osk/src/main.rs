//! springchick's on-screen keyboard. It types through uinput, so every client
//! sees a real keyboard. input-method-v2 says when to show and what the field
//! wants, and commits what the keymap can't type (emoji, accents, €), which
//! needs a text-input-v3 client.

mod accents;
mod draw;
mod emoji;
mod grid;
mod labels;
mod osk;
mod shell;
mod suggest;
mod uinput;

use std::collections::HashMap;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_dispatch2, delegate_registry,
    dispatch2::Dispatch2,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        touch::TouchHandler,
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use std::sync::Arc;
use wayland_client::{
    backend::ObjectId,
    globals::{registry_queue_init, GlobalList},
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface, wl_touch},
    Connection, Proxy, QueueHandle, WEnum,
};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
    zwp_input_method_v2::{self, ZwpInputMethodV2},
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

use grid::{Bar, Labels, Page, Placed};
use labels::Keymap;
use osk::{Osk, Out};

/// Apps that get Esc/Ctrl/Alt/Super and terminal paste (Ctrl+Shift+V).
const TERMINALS: &[&str] = &[
    "rex",
    "foot",
    "footclient",
    "org.codeberg.dnkl.foot",
    "kitty",
    "Alacritty",
    "org.wezfurlong.wezterm",
    "org.gnome.Console",
    "org.gnome.Ptyxis",
    "org.kde.konsole",
    "com.system76.CosmicTerm",
    "xterm",
];
/// text-input-v3 purposes that open on the numbers page: digits, number, phone.
const NUMERIC_PURPOSES: [u32; 3] = [2, 3, 4];

/// `zwp_text_input_v3` content purposes that hold words: normal, alpha, name.
/// A whitelist, so a purpose we have not thought about gets no completion.
const PROSE_PURPOSES: [u32; 3] = [0, 1, 7];

/// Whether what is typed is words: to complete, and to keep on disk. With no
/// field that says so it can be anything, a password too.
fn is_prose(bar: Bar, field: Option<u32>) -> bool {
    bar != Bar::Terminal && field.is_some_and(|purpose| PROSE_PURPOSES.contains(&purpose))
}

/// Seconds. eframe drops text input for one frame when a redraw is 250 ms overdue.
const HIDE_HOLD: f64 = 0.15;

/// When the keyboard hides: the earlier of `held` and `due`.
fn hide_at(held: Option<f64>, wanted: bool, shown: bool, due: f64) -> Option<f64> {
    (shown && !wanted).then(|| held.map_or(due, |held| held.min(due)))
}

/// Every input to [`grid::layout`] but the keymap, which invalidates by hand.
type GridKey = (Page, Bar, bool, u32, u32, u32, usize);

struct Toplevel {
    app_id: String,
    activated: bool,
}

struct App {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: Option<SlotPool>,
    layer: Option<LayerSurface>,
    /// Logical px; 0 until configured.
    width: u32,
    height: u32,
    /// Blank band below the keys, under the compositor's pill.
    inset: u32,
    scale: i32,
    osk: Osk,
    grid: Vec<Placed>,
    grid_key: Option<GridKey>,
    fonts: draw::Fonts,
    colors: sc_config::OskColors,
    keymap: Option<Keymap>,
    layouts: Vec<String>,
    active_layout: u32,
    uinput: Option<uinput::Uinput>,
    haptics: Option<sc_haptics::Haptics>,
    im: Option<ZwpInputMethodV2>,
    pending_active: bool,
    hide_at: Option<f64>,
    /// The shell asks for the keyboard, for a field of its own.
    shell_wants: bool,
    pending_purpose: u32,
    /// `done` events so far; `commit` must echo it.
    im_serial: u32,
    toplevels: HashMap<ObjectId, Toplevel>,
    epoch: Instant,
    picker: emoji::Picker,
    recent_path: std::path::PathBuf,
    predict: sc_predict::Predict,
    tracker: suggest::Tracker,
    /// The strip over the bar: empty when there is nothing to offer.
    strip: Vec<(String, sc_layout::Rect)>,
    learned_path: std::path::PathBuf,
    last_tick: f64,
}

fn main() {
    let conn = Connection::connect_to_env().expect("no wayland compositor");
    let (globals, mut queue) = registry_queue_init(&conn).expect("registry");
    let qh = queue.handle();

    let recent_path = sc_env::state_home(std::env::var_os)
        .unwrap_or_default()
        .join("springchick/osk-recent");
    // It could hold parts of passwords, and nothing tells them from words.
    let _ = std::fs::remove_file(recent_path.with_file_name("osk-learned"));
    let learned_path = recent_path.with_file_name("osk-words");
    let config = sc_config::load();
    let mut predict = sc_predict::Predict::default();
    predict.load_learned(&learned_path);
    for name in &config.predict.dictionaries {
        match find_list(name) {
            Some(path) => match std::fs::read_to_string(&path) {
                Ok(text) => predict.add_list(&text),
                Err(e) => eprintln!("sc-osk: {}: {e}", path.display()),
            },
            None => eprintln!("sc-osk: no springchick/predict/{name}.txt in the XDG data dirs"),
        }
    }
    let uinput = uinput::Uinput::new(sc_config::OSK_DEVICE_NAME)
        .map_err(|e| eprintln!("sc-osk: no /dev/uinput ({e}); keys won't type"))
        .ok();
    let mut app = App {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh).expect("wl_compositor"),
        layer_shell: LayerShell::bind(&globals, &qh).expect("layer shell"),
        shm: Shm::bind(&globals, &qh).expect("wl_shm"),
        pool: None,
        layer: None,
        width: 0,
        height: 0,
        inset: 0,
        scale: 1,
        osk: Osk::default(),
        grid: Vec::new(),
        grid_key: None,
        fonts: draw::fonts(),
        colors: config.osk,
        keymap: Keymap::from_names("", ""),
        layouts: Vec::new(),
        active_layout: 0,
        uinput,
        haptics: config
            .osk_haptics
            .then(|| {
                sc_haptics::Haptics::new("sc-osk")
                    .map_err(|e| eprintln!("sc-osk: no session bus ({e}); no haptics"))
                    .ok()
            })
            .flatten(),
        im: None,
        pending_active: false,
        hide_at: None,
        shell_wants: false,
        pending_purpose: 0,
        im_serial: 0,
        toplevels: HashMap::new(),
        epoch: Instant::now(),
        picker: emoji::Picker::new(emoji::load_recent(&recent_path)),
        predict,
        tracker: suggest::Tracker::default(),
        strip: Vec::new(),
        learned_path,
        recent_path,
        last_tick: 0.0,
    };
    let _ = globals.bind::<ZwlrForeignToplevelManagerV1, _, _>(&qh, 1..=3, ToplevelsData);
    if let Err(e) = queue.roundtrip(&mut app) {
        eprintln!("sc-osk: wayland roundtrip: {e}");
        return;
    }
    bind_input_method(&globals, &qh, &mut app);
    app.refresh_layouts();
    if std::env::args().any(|a| a == "--show") {
        app.show(&qh);
    }
    let mut shell = shell::follow();
    // SIGRTMIN toggles, as wvkbd's did: `pkill -SIGRTMIN sc-osk`. poll() is
    // never restarted, so the handler's flag is seen on the next pass.
    unsafe {
        libc::signal(
            libc::SIGRTMIN(),
            on_toggle as *const () as libc::sighandler_t,
        )
    };

    // Not blocking_dispatch: a long press needs to wake without an event.
    loop {
        // The compositor going away ends us cleanly: a panic would trip
        // Restart=on-failure while there is nothing to connect to.
        if let Err(e) = queue.dispatch_pending(&mut app) {
            eprintln!("sc-osk: wayland dispatch: {e}");
            return;
        }
        if let Err(e) = queue.flush() {
            eprintln!("sc-osk: wayland flush: {e}");
            return;
        }
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let frame = app.picker.animating().then(|| app.now() + 1.0 / 60.0);
        let timeout = app
            .osk
            .deadline()
            .into_iter()
            .chain(frame)
            .chain(app.hide_at)
            .reduce(f64::min)
            .map(|d| {
                let s = (d - app.now()).max(0.0);
                rustix::event::Timespec {
                    tv_sec: s as i64,
                    tv_nsec: (s.fract() * 1e9) as i64,
                }
            });
        // The compositor has spoken, as opposed to the shell's wish or a timeout.
        let wayland = {
            use rustix::event::{PollFd, PollFlags};
            let fd = guard.connection_fd();
            let mut fds = vec![PollFd::new(&fd, PollFlags::IN)];
            if let Some(shell) = &shell {
                fds.push(PollFd::new(&shell.woke, PollFlags::IN));
            }
            rustix::event::poll(&mut fds, timeout.as_ref()).is_ok() && !fds[0].revents().is_empty()
        };
        if wayland {
            if let Err(e) = guard.read() {
                if !matches!(e, wayland_client::backend::WaylandError::Io(ref io) if io.kind() == std::io::ErrorKind::WouldBlock)
                {
                    eprintln!("sc-osk: wayland read: {e}");
                    return;
                }
            }
        } else {
            drop(guard);
        }
        let wish = shell.as_mut().and_then(shell::Shell::wish);
        shell = shell.filter(|shell| !shell.ended());
        if let Some(wants) = wish {
            app.shell_wants = wants;
            if wants && app.layer.is_none() {
                app.osk.page = Page::Letters;
            }
            app.follow(&qh, 0.0);
        }
        if app.hide_at.is_some_and(|at| app.now() >= at) {
            app.hide();
        }
        if TOGGLE.swap(false, Ordering::Relaxed) {
            if app.layer.is_some() {
                app.hide();
            } else {
                app.show(&qh);
            }
        }
        app.tick();
    }
}

static TOGGLE: AtomicBool = AtomicBool::new(false);

extern "C" fn on_toggle(_: libc::c_int) {
    TOGGLE.store(true, Ordering::Relaxed);
}

fn bind_input_method(globals: &GlobalList, qh: &QueueHandle<App>, app: &mut App) {
    let Some(seat) = app.seat_state.seats().next() else {
        return;
    };
    match globals.bind::<ZwpInputMethodManagerV2, _, _>(qh, 1..=1, ImData) {
        Ok(manager) => app.im = Some(manager.get_input_method(&seat, qh, ImData)),
        Err(e) => eprintln!("sc-osk: no input-method-v2 ({e}); start with --show"),
    }
}

/// springchick's IPC. Elsewhere the keyboard keeps to layout 0.
fn ipc(line: &str) -> Option<String> {
    sc_ipc::query(line)
}

/// The word list `name`, in the XDG data dirs.
fn find_list(name: &str) -> Option<std::path::PathBuf> {
    sc_env::data_dirs(std::env::var_os)
        .into_iter()
        .map(|dir| dir.join(format!("springchick/predict/{name}.txt")))
        .find(|path| path.is_file())
}

impl App {
    fn now(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64()
    }

    fn refresh_layouts(&mut self) {
        let names = self
            .keymap
            .as_ref()
            .map(Keymap::layout_names)
            .unwrap_or_default();
        self.active_layout = ipc("layout")
            .and_then(|r| r.split(' ').next()?.parse().ok())
            .filter(|&a: &u32| (a as usize) < names.len())
            .unwrap_or(0);
        self.layouts = names;
    }

    fn show(&mut self, qh: &QueueHandle<Self>) {
        if self.layer.is_some() {
            return;
        }
        // A grp: hotkey switches the seat behind our back; we never get the
        // `modifiers` event, having no keyboard focus.
        self.refresh_layouts();
        let (h, inset) = self.size_for_output();
        self.inset = inset;
        let surface = self.compositor.create_surface(qh);
        let layer =
            self.layer_shell
                .create_layer_surface(qh, surface, Layer::Overlay, Some("osk"), None);
        layer.set_anchor(Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_size(0, h + self.inset);
        layer.set_exclusive_zone((h + self.inset) as i32);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();
        self.layer = Some(layer);
        self.width = 0;
        self.height = h;
    }

    /// Up for a focused text field or for the shell's own, down `hold` seconds after neither.
    fn follow(&mut self, qh: &QueueHandle<Self>, hold: f64) {
        let wanted = self.pending_active || self.shell_wants;
        if wanted && self.layer.is_none() {
            self.show(qh);
        }
        self.hide_at = hide_at(
            self.hide_at,
            wanted,
            self.layer.is_some(),
            self.now() + hold,
        );
    }

    fn output_size(&self) -> (i32, i32) {
        self.output_state
            .outputs()
            .next()
            .and_then(|o| self.output_state.info(&o)?.logical_size)
            .unwrap_or((400, 800))
    }

    /// Portrait width, centred, in landscape too: the keys keep their height.
    fn keys_w(&self) -> u32 {
        let (out_w, out_h) = self.output_size();
        self.width.min(out_w.min(out_h) as u32)
    }

    fn keys_x(&self) -> f32 {
        ((self.width - self.keys_w()) / 2) as f32
    }

    /// Key-row height and the blank band under it, from the output as it is.
    fn size_for_output(&self) -> (u32, u32) {
        let (out_w, out_h) = self.output_size();
        let squash = if out_w > out_h { 0.8 } else { 1.0 };
        let h = (out_w.min(out_h) as f32 * 0.66 * squash).clamp(200.0, 320.0) as u32;
        let inset = sc_layout::bar_rect(out_w as f32, out_h as f32).h as u32;
        (h, inset)
    }

    fn hide(&mut self) {
        let outs = self.osk.release_all();
        self.apply(&outs);
        // A new text field is a new word, and the old one's text is gone.
        self.tracker.clear();
        self.strip.clear();
        self.hide_at = None;
        self.layer = None;
        self.width = 0;
    }

    fn grid_key(&self) -> GridKey {
        (
            self.osk.page,
            self.osk.bar,
            self.osk.shift.on(),
            self.width,
            self.height,
            self.active_layout,
            self.layouts.len(),
        )
    }

    fn relayout(&mut self) {
        let Some(keymap) = &self.keymap else {
            return;
        };
        if self.grid_key == Some(self.grid_key()) {
            return;
        }
        self.grid_key = Some(self.grid_key());
        let layout = self.active_layout;
        let key = |code: u16, level: u8| keymap.label(code, level, layout);
        let reverse = keymap.reverse(layout);
        let find = |c: char| reverse.get(&c).copied();
        let name = self.layouts.get(layout as usize).map_or("", String::as_str);
        let labels = Labels {
            key: &key,
            find: &find,
            layout_name: name,
            layouts: self.layouts.len(),
        };
        self.picker
            .set_area(grid::emoji_area(self.keys_w() as f32, self.height as f32));
        self.grid = grid::layout(
            self.osk.page,
            self.osk.bar,
            self.osk.shift.on(),
            self.keys_w() as f32,
            self.height as f32,
            &labels,
        );
        self.refresh_strip();
    }

    fn draw(&mut self) {
        let Some(layer) = &self.layer else { return };
        if self.width == 0 {
            return;
        }
        let (w, h) = (
            self.width as i32 * self.scale,
            (self.height + self.inset) as i32 * self.scale,
        );
        let keys_x = self.keys_x();
        let pool = self.pool.get_or_insert_with(|| {
            SlotPool::new((w * h * 4) as usize, &self.shm).expect("shm pool")
        });
        let Ok((buffer, canvas)) = pool.create_buffer(w, h, w * 4, wl_shm::Format::Argb8888) else {
            return;
        };
        draw::draw(
            canvas,
            w,
            h,
            self.scale as f32,
            keys_x,
            &self.grid,
            &self.osk,
            (self.osk.page == Page::Emoji).then_some(&self.picker),
            &self.strip,
            &mut self.fonts,
            &self.colors,
        );
        let surface = layer.wl_surface();
        surface.set_buffer_scale(self.scale);
        surface.damage_buffer(0, 0, w, h);
        let _ = buffer.attach_to(surface);
        layer.commit();
    }

    fn tick(&mut self) {
        let now = self.now();
        let dt = (now - self.last_tick).min(0.05) as f32;
        self.last_tick = now;
        if self.picker.animating() {
            self.picker.tick(dt);
            self.draw();
        }
        let Some(keymap) = &self.keymap else { return };
        let layout = self.active_layout;
        let variants = |key, shifted| match key {
            grid::Key::Char { code, level } => keymap
                .label(code, (level & labels::ALTGR) | shifted as u8, layout)
                .map(|l| accents::variants(&l))
                .unwrap_or_default(),
            grid::Key::Text(c) => accents::variants(&c.to_string()),
            _ => Vec::new(),
        };
        let had_popup = self.osk.popup.is_some();
        if self.osk.tick(self.now(), self.keys_w() as f32, variants) {
            if !had_popup && self.osk.popup.is_some() {
                self.buzz();
            }
            self.draw();
        }
    }

    fn apply(&mut self, outs: &[Out]) {
        for out in outs {
            match out {
                &Out::Press(code) | &Out::Release(code) => {
                    if let Some(u) = &mut self.uinput {
                        if let Err(e) = u.key(code, matches!(out, Out::Press(_))) {
                            eprintln!("sc-osk: uinput write: {e}");
                        }
                    }
                }
                Out::Text(text) => {
                    if let Some(im) = &self.im {
                        im.commit_string(text.clone());
                        im.commit(self.im_serial);
                    }
                }
                Out::NextLayout => {
                    let n = self.layouts.len() as u32;
                    if n > 1 {
                        let next = (self.active_layout + 1) % n;
                        if ipc(&format!("layout {next}")).is_some() {
                            self.active_layout = next;
                        }
                    }
                }
            }
        }
        self.track(outs);
    }

    fn track(&mut self, outs: &[Out]) {
        let Some(keymap) = &self.keymap else { return };
        let layout = self.active_layout;
        let label = |code: u16, level: u8| keymap.label(code, level, layout);
        let prev = self.tracker.prev().map(str::to_string);
        let done = self.tracker.feed(outs, &label);
        if !self.prose() {
            self.tracker.clear();
        } else if let Some(done) = done {
            self.predict.learn(prev.as_deref(), &done);
            self.predict.save(&self.learned_path);
        }
        self.refresh_strip();
    }

    fn refresh_strip(&mut self) {
        self.strip.clear();
        if !self.completing() {
            return;
        }
        let words = self
            .predict
            .complete(self.tracker.prev(), self.tracker.word(), suggest::SLOTS);
        if words.is_empty() {
            return;
        }
        let area = grid::bar_area(self.keys_w() as f32, self.height as f32);
        self.strip = suggest::strip(words, area);
    }

    fn completing(&self) -> bool {
        self.osk.page == Page::Letters && self.prose()
    }

    fn prose(&self) -> bool {
        let field = self.pending_active.then_some(self.pending_purpose);
        is_prose(self.osk.bar, field)
    }

    fn touch_down(&mut self, id: i32, (x, y): (f64, f64)) {
        let at = (x as f32 - self.keys_x(), y as f32);
        if self.osk.page == Page::Emoji && self.picker.area().contains(at.0, at.1) {
            self.picker.down(id, at, self.now());
            return;
        }
        // The strip covers the bar keys, so it answers first.
        if let Some(i) = suggest::hit(&self.strip, at.0, at.1) {
            self.buzz();
            self.take_suggestion(i);
            return;
        }
        let Some(key) = grid::hit(&self.grid, at.0, at.1) else {
            return;
        };
        self.buzz();
        let outs = self.osk.down(id, key, at, self.now());
        self.apply(&outs);
        match key {
            grid::Key::Page(Page::Emoji) => self.picker.reset(),
            grid::Key::Category(i) => self.picker.jump(i as usize),
            _ => {}
        }
        self.relayout();
        self.draw();
    }

    fn buzz(&self) {
        if let Some(h) = &self.haptics {
            h.tap();
        }
    }

    fn touch_motion(&mut self, id: i32, (x, y): (f64, f64)) {
        let x = x - self.keys_x() as f64;
        if self.picker.owns(id) {
            self.picker.motion(id, (x as f32, y as f32), self.now());
            self.draw();
            return;
        }
        let selected = self.osk.popup.as_ref().map(|p| p.selected);
        let outs = self.osk.motion(id, (x as f32, y as f32));
        if !outs.is_empty() {
            self.apply(&outs);
            // A shift latch used up by the swipe changes the labels.
            self.relayout();
            self.draw();
        } else if self.osk.popup.as_ref().map(|p| p.selected) != selected {
            self.buzz();
            self.draw();
        }
    }

    fn take_suggestion(&mut self, i: usize) {
        let Some(keymap) = &self.keymap else { return };
        let Some((word, _)) = self.strip.get(i).cloned() else {
            return;
        };
        let reverse = keymap.reverse(self.active_layout);
        let outs = suggest::accept(self.tracker.word(), &word, &|c| reverse.get(&c).copied());
        let prev = self.tracker.prev().map(str::to_string);
        self.tracker.accepted(&word);
        self.apply(&outs);
        self.predict.learn(prev.as_deref(), &word);
        self.predict.save(&self.learned_path);
        self.refresh_strip();
        self.draw();
    }

    fn touch_up(&mut self, id: i32) {
        if self.picker.owns(id) {
            if let Some(e) = self.picker.up(id, self.now()) {
                self.apply(&[Out::Text(e)]);
                emoji::save_recent(&self.recent_path, &self.picker.recent);
            }
            self.last_tick = self.now();
            self.draw();
            return;
        }
        let outs = self.osk.up(id);
        self.apply(&outs);
        self.relayout();
        self.draw();
    }

    fn update_bar(&mut self) {
        let bar = if self
            .toplevels
            .values()
            .any(|t| t.activated && TERMINALS.contains(&t.app_id.as_str()))
        {
            Bar::Terminal
        } else {
            Bar::Default
        };
        if bar != self.osk.bar {
            self.osk.bar = bar;
            self.relayout();
            self.draw();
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
        if factor != self.scale {
            self.scale = factor;
            self.draw();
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
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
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
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    // A turn swaps the logical size: re-request the layer size so the band
    // and exclusive zone follow.
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        let Some(layer) = &self.layer else { return };
        let (h, inset) = self.size_for_output();
        if (h, inset) == (self.height, self.inset) {
            return;
        }
        self.inset = inset;
        layer.set_size(0, h + inset);
        layer.set_exclusive_zone((h + inset) as i32);
        layer.commit();
    }
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.hide();
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        self.width = configure.new_size.0;
        if configure.new_size.1 > self.inset {
            self.height = configure.new_size.1 - self.inset;
        }
        self.relayout();
        self.draw();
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
            // For the keymap only: a layer without interactivity never gets focus.
            Capability::Keyboard => {
                seat.get_keyboard(qh, KeymapData);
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
        _: Capability,
    ) {
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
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
        self.touch_down(id, position);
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
        self.touch_up(id);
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
        self.touch_motion(id, position);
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
        let outs = self.osk.release_all();
        self.apply(&outs);
        self.draw();
    }
}

/// The mouse as one finger, for nested testing.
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
                PointerEventKind::Press { .. } => self.touch_down(POINTER_TOUCH, e.position),
                PointerEventKind::Release { .. } => self.touch_up(POINTER_TOUCH),
                PointerEventKind::Motion { .. } => self.touch_motion(POINTER_TOUCH, e.position),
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

/// User data for the protocols sctk doesn't wrap.
struct KeymapData;
struct ImData;
struct ToplevelsData;

impl Dispatch2<wl_keyboard::WlKeyboard, App> for KeymapData {
    fn event(
        &self,
        app: &mut App,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        let wl_keyboard::Event::Keymap { fd, size, .. } = event else {
            return;
        };
        let mut text = String::with_capacity(size as usize);
        if std::fs::File::from(fd).read_to_string(&mut text).is_err() {
            return;
        }
        let text = text.trim_end_matches('\0').to_string();
        if let Some(k) = Keymap::from_string(text) {
            app.keymap = Some(k);
            app.refresh_layouts();
            app.grid_key = None;
            app.relayout();
            app.draw();
        }
    }
}

impl Dispatch2<ZwpInputMethodManagerV2, App> for ImData {
    fn event(
        &self,
        _: &mut App,
        _: &ZwpInputMethodManagerV2,
        _: <ZwpInputMethodManagerV2 as Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}

impl Dispatch2<ZwpInputMethodV2, App> for ImData {
    fn event(
        &self,
        app: &mut App,
        _: &ZwpInputMethodV2,
        event: zwp_input_method_v2::Event,
        _: &Connection,
        qh: &QueueHandle<App>,
    ) {
        use zwp_input_method_v2::Event;
        match event {
            Event::Activate => {
                app.pending_active = true;
                app.pending_purpose = 0;
            }
            Event::Deactivate => app.pending_active = false,
            Event::ContentType { purpose, .. } => {
                app.pending_purpose = match purpose {
                    WEnum::Value(p) => p.into(),
                    WEnum::Unknown(p) => p,
                };
            }
            Event::Done => {
                app.im_serial += 1;
                if app.pending_active && app.layer.is_none() {
                    app.osk.page = if NUMERIC_PURPOSES.contains(&app.pending_purpose) {
                        Page::Numbers
                    } else {
                        Page::Letters
                    };
                }
                app.follow(qh, HIDE_HOLD);
            }
            Event::Unavailable => {
                eprintln!("sc-osk: another input method holds the seat; start with --show");
                app.im = None;
            }
            _ => {}
        }
    }
}

impl Dispatch2<ZwlrForeignToplevelManagerV1, App> for ToplevelsData {
    fn event(
        &self,
        _: &mut App,
        _: &ZwlrForeignToplevelManagerV1,
        _: zwlr_foreign_toplevel_manager_v1::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }

    fn event_created_child(
        opcode: u16,
        qh: &QueueHandle<App>,
    ) -> Arc<dyn wayland_client::backend::ObjectData> {
        assert_eq!(
            opcode,
            zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE
        );
        qh.make_data::<ZwlrForeignToplevelHandleV1, _>(ToplevelsData)
    }
}

impl Dispatch2<ZwlrForeignToplevelHandleV1, App> for ToplevelsData {
    fn event(
        &self,
        app: &mut App,
        handle: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        use zwlr_foreign_toplevel_handle_v1::Event;
        let entry = app.toplevels.entry(handle.id()).or_insert(Toplevel {
            app_id: String::new(),
            activated: false,
        });
        match event {
            Event::AppId { app_id } => entry.app_id = app_id,
            Event::State { state } => {
                entry.activated = state
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|s| u32::from_ne_bytes(*s) == 2);
            }
            Event::Done => app.update_bar(),
            Event::Closed => {
                app.toplevels.remove(&handle.id());
                handle.destroy();
                app.update_bar();
            }
            _ => {}
        }
    }
}

delegate_registry!(App);
delegate_dispatch2!(App);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_field_that_says_so_has_words() {
        const PASSWORD: u32 = 8;
        const PIN: u32 = 9;
        assert!(is_prose(Bar::Default, Some(0)));
        assert!(!is_prose(Bar::Default, Some(PASSWORD)));
        assert!(!is_prose(Bar::Default, Some(PIN)));
        assert!(!is_prose(Bar::Terminal, Some(0)));
        assert!(!is_prose(Bar::Default, None));
    }

    #[test]
    fn a_field_back_within_the_hold_keeps_the_keyboard_up() {
        let going = hide_at(None, false, true, 1.0 + HIDE_HOLD);
        assert_eq!(going, Some(1.0 + HIDE_HOLD));
        assert_eq!(hide_at(going, true, true, 1.02 + HIDE_HOLD), None);
    }

    #[test]
    fn a_second_deactivate_does_not_put_the_hide_off() {
        let going = hide_at(None, false, true, 1.0 + HIDE_HOLD);
        assert_eq!(hide_at(going, false, true, 1.1 + HIDE_HOLD), going);
    }

    #[test]
    fn the_shell_closing_its_field_hides_at_once() {
        let going = hide_at(None, false, true, 1.0 + HIDE_HOLD);
        assert_eq!(hide_at(going, false, true, 1.05), Some(1.05));
    }

    #[test]
    fn a_hidden_keyboard_has_nothing_to_hide() {
        assert_eq!(hide_at(None, false, false, 1.0), None);
    }
}
