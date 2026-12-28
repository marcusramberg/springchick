//! The main thread: windows, drawing and the link to springchick.

use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, Instant};

use calloop::channel::{Event as ChannelEvent, Sender, channel};
use calloop::generic::Generic;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction, RegistrationToken};
use calloop_wayland_source::WaylandSource;
use serde_json::{Value, json};
use smithay_client_toolkit::activation::{ActivationHandler, ActivationState, RequestData};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, FrameCallbackData};
use smithay_client_toolkit::data_device_manager::DataDeviceManagerState;
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::primary_selection::PrimarySelectionManagerState;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::SeatState;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::xdg::XdgShell;
use smithay_client_toolkit::shell::xdg::window::{
    Window, WindowConfigure, WindowDecorations, WindowHandler,
};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_dispatch2, delegate_registry, registry_handlers};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_surface::WlSurface};
use wayland_client::{Connection, Proxy, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_manager_v3::ZwpTextInputManagerV3;
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use wayland_protocols::xdg::toplevel_tag::v1::client::xdg_toplevel_tag_manager_v1::XdgToplevelTagManagerV1;

use crate::clipboard::Clips;
use crate::config::{self, Config};
use crate::drag::Drags;
use crate::draw::{self, Look, Placing, Screen};
use crate::event::{Clipboard, Event, Why};
use crate::fonts::Fonts;
use crate::gl::{Gl, Target};
use crate::hints::{self, Shown, Then};
use crate::input::Seat;
use crate::links;
use crate::notices::{About, Notices};
use crate::server::{Request, Route, Server, Size};
use crate::shell::{self, Shell, Wanted};
use crate::term::{self, Command, Options, View};
use sc_rex::open::{self, Verdict};
use sc_rex::term_sock::{self, REOPEN};
use sc_rex::transfer::{Place, Takes};

const APP_ID: &str = "rex";
const DEFAULT_SIZE: (u32, u32) = (800, 600);
/// A window that keeps changing size asks for a new grid once it stops.
const SETTLE: Duration = Duration::from_millis(50);
const BLINK: Duration = Duration::from_millis(600);
const SCROLLBAR: Duration = Duration::from_millis(900);
const CLEAN: Duration = Duration::from_secs(30);
const POINTS: f64 = 96.0 / 72.0;

pub struct Win {
    pub block: String,
    session: String,
    pub route: Route,
    pub window: Window,
    viewport: WpViewport,
    fraction: Option<WpFractionalScaleV1>,
    target: Option<Target>,
    /// Logical pixels.
    size: (u32, u32),
    pub scale: f64,
    configured: bool,
    visible: bool,
    pub screen: Screen,
    pub term: Option<term::Handle>,
    asked: Size,
    settling: Option<RegistrationToken>,
    dirty: bool,
    /// A frame callback is due.
    waiting: bool,
    /// The block may send a frame.
    wanted: bool,
    away: bool,
    pub font_size: f32,
    pub preedit: Option<String>,
    pub hints: Option<Shown>,
    pub shape: libghostty_vt::mouse::Shape,
    scrolled: Option<Instant>,
    pub takes: Takes,
}

impl Win {
    pub fn place(&self) -> Place {
        Place {
            endpoint: self.route.endpoint.clone(),
            session: self.session.clone(),
            block: self.block.clone(),
            creator: self.route.creator.clone(),
        }
    }

    /// Its paths are paths of this desktop.
    pub fn is_here(&self) -> bool {
        self.takes.at_server && is_local(&self.route.endpoint)
    }

    pub fn tell(&self, command: Command) {
        if let Some(term) = &self.term {
            let _ = term.commands.send(command);
        }
    }

    pub fn cell_height(&self) -> u32 {
        self.asked.cell_height.max(1)
    }

    fn device(&self) -> (i32, i32) {
        let of = |v: u32| (f64::from(v) * self.scale).round().max(1.0) as i32;
        (of(self.size.0), of(self.size.1))
    }
}

fn is_local(endpoint: &str) -> bool {
    sc_rex::local_socket().is_some_and(|s| s == std::path::Path::new(endpoint))
}

/// What to run, and the `rex open` request to answer once it has started.
pub struct Launch {
    block: Option<String>,
    command: Vec<String>,
    asked: Option<(Route, Value)>,
}

/// The block a `client_perform_requested` is for, when the asker named one.
fn asking(request: &Value) -> Option<&str> {
    request["block_id"]
        .as_str()
        .filter(|block| !block.is_empty())
}

pub struct App {
    pub conn: Connection,
    pub qh: QueueHandle<App>,
    pub handle: LoopHandle<'static, App>,
    signal: LoopSignal,
    registry: RegistryState,
    outputs: OutputState,
    pub seats: SeatState,
    pub compositor: CompositorState,
    xdg: XdgShell,
    pub shm: Shm,
    viewporter: WpViewporter,
    fractions: Option<WpFractionalScaleManagerV1>,
    tags: Option<XdgToplevelTagManagerV1>,
    activation: Option<ActivationState>,
    pub text_inputs: Option<ZwpTextInputManagerV3>,
    pub data_devices: Option<DataDeviceManagerState>,
    pub primaries: Option<PrimarySelectionManagerState>,
    gl: Gl,
    pub config: Config,
    pub hints: Arc<hints::Settings>,
    fonts: HashMap<u32, Fonts>,
    pub windows: Vec<Win>,
    servers: HashMap<Route, Server>,
    pub events: Sender<Event>,
    pub notices: Option<Notices>,
    pub seat: Option<Seat>,
    pub clips: Clips,
    pub drags: Drags,
    /// The block that has the keyboard.
    pub focus: Option<String>,
    pub blink_off: bool,
    blinking: Option<RegistrationToken>,
    shell: Option<(Shell, RegistrationToken)>,
    /// Blocks reported closed that springchick's list still names.
    closed: HashSet<String>,
    by_hand: bool,
}

/// User data of the protocol objects the toolkit doesn't know.
pub struct Own;

fn theme(config: &Config) -> Value {
    let hex = |c: config::Color| format!("{:02x}{:02x}{:02x}", c.r, c.g, c.b);
    let palette: Vec<String> = config
        .palette
        .iter()
        .enumerate()
        .filter_map(|(n, c)| Some(format!("{n}={}", hex((*c)?))))
        .collect();
    json!({
        "foreground": hex(config.foreground),
        "background": hex(config.background),
        "cursor": config.cursor_color.map(hex).unwrap_or_default(),
        "palette": palette,
    })
}

/// Shows `blocks` until they are closed, or with none, what springchick says.
pub fn run(blocks: Vec<Wanted>) -> Result<(), Box<dyn Error>> {
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init::<App>(&conn)?;
    let qh = queue.handle();
    let mut event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
    let handle = event_loop.handle();
    WaylandSource::new(conn.clone(), queue)
        .insert(handle.clone())
        .map_err(|e| e.error)?;
    let (events, rx) = channel();
    handle
        .insert_source(rx, |event, _, app: &mut App| {
            if let ChannelEvent::Msg(event) = event {
                app.on_event(event);
            }
        })
        .map_err(|e| e.error)?;
    handle
        .insert_source(Timer::from_duration(CLEAN), |_, _, app: &mut App| {
            app.gl.clean(CLEAN);
            TimeoutAction::ToDuration(CLEAN)
        })
        .map_err(|e| e.error)?;
    let by_hand = !blocks.is_empty();
    if !by_hand {
        let listener = shell::listen()?;
        handle
            .insert_source(
                Generic::new(listener, Interest::READ, Mode::Level),
                |_, listener, app: &mut App| {
                    if let Ok((stream, _)) = listener.accept() {
                        app.on_shell(stream);
                    }
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|e| e.error)?;
    }

    let (mut config, _) = config::load();
    let hints = Arc::new(hints::load(&mut config.keybinds));
    let mut app = App {
        gl: Gl::new(&conn)?,
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        compositor: CompositorState::bind(&globals, &qh)?,
        xdg: XdgShell::bind(&globals, &qh)?,
        shm: Shm::bind(&globals, &qh)?,
        viewporter: globals.bind(&qh, 1..=1, Own)?,
        fractions: globals.bind(&qh, 1..=1, Own).ok(),
        tags: globals.bind(&qh, 1..=1, Own).ok(),
        activation: ActivationState::bind(&globals, &qh).ok(),
        text_inputs: globals.bind(&qh, 1..=1, Own).ok(),
        data_devices: DataDeviceManagerState::bind(&globals, &qh).ok(),
        primaries: PrimarySelectionManagerState::bind(&globals, &qh).ok(),
        conn,
        qh,
        signal: event_loop.get_signal(),
        config,
        hints,
        fonts: HashMap::new(),
        windows: Vec::new(),
        servers: HashMap::new(),
        notices: Notices::new(&handle, events.clone())
            .inspect_err(|e| eprintln!("termxy: notifications: {e}"))
            .ok(),
        events,
        seat: None,
        clips: Clips::default(),
        drags: Drags::default(),
        focus: None,
        blink_off: false,
        blinking: None,
        shell: None,
        closed: HashSet::new(),
        by_hand,
        handle,
    };
    if by_hand {
        app.show(blocks);
    }
    let result = event_loop.run(None, &mut app, |_| {});
    for (_, server) in app.servers.drain() {
        server.leave();
    }
    Ok(result?)
}

impl App {
    fn on_shell(&mut self, stream: std::os::unix::net::UnixStream) {
        let source = stream.try_clone().map_err(calloop::Error::from);
        let source = source.and_then(|fd| {
            self.handle
                .insert_source(
                    Generic::new(fd, Interest::READ, Mode::Level),
                    |_, _, app: &mut App| {
                        let Some((shell, _)) = &mut app.shell else {
                            return Ok(PostAction::Remove);
                        };
                        shell.flush();
                        match shell.read() {
                            Ok(Some(list)) => app.show(list),
                            Ok(None) => {}
                            Err(_) => {
                                app.shell = None;
                                return Ok(PostAction::Remove);
                            }
                        }
                        Ok(PostAction::Continue)
                    },
                )
                .map_err(|e| e.error)
        });
        match (source, Shell::new(stream)) {
            (Ok(token), Ok(shell)) => {
                if let Some((_, old)) = self.shell.replace((shell, token)) {
                    self.handle.remove(old);
                }
            }
            (Err(e), _) => eprintln!("termxy: {e}"),
            (_, Err(e)) => eprintln!("termxy: {e}"),
        }
    }

    fn show(&mut self, list: Vec<Wanted>) {
        self.closed.retain(|c| list.iter().any(|w| w.block == *c));
        let gone: Vec<String> = self
            .windows
            .iter()
            .filter(|w| !list.iter().any(|l| l.block == w.block))
            .map(|w| w.block.clone())
            .collect();
        for block in gone {
            self.close(&block, true);
        }
        for wanted in list {
            if self.closed.contains(&wanted.block) {
                continue;
            }
            let Some(at) = self.windows.iter().position(|w| w.block == wanted.block) else {
                self.open(wanted);
                continue;
            };
            let win = &mut self.windows[at];
            win.visible = wanted.visible;
            if win.session != wanted.session {
                win.session = wanted.session.clone();
                if let Some(server) = self.servers.get(&win.route) {
                    server.send(Request::Move {
                        block: wanted.block,
                        session: wanted.session,
                    });
                }
            }
            self.refresh(at);
        }
    }

    fn open(&mut self, wanted: Wanted) {
        let surface = self.compositor.create_surface(&self.qh);
        let viewport = self.viewporter.get_viewport(&surface, &self.qh, Own);
        let fraction = self
            .fractions
            .as_ref()
            .map(|f| f.get_fractional_scale(&surface, &self.qh, Own));
        let window = self
            .xdg
            .create_window(surface, WindowDecorations::RequestServer, &self.qh);
        window.set_app_id(APP_ID);
        window.set_title("Rex");
        if let Some(tags) = &self.tags {
            tags.set_toplevel_tag(window.xdg_toplevel(), format!("rex:{}", wanted.block));
        }
        window.commit();
        self.windows.push(Win {
            block: wanted.block,
            session: wanted.session,
            route: wanted.route,
            window,
            viewport,
            fraction,
            target: None,
            size: DEFAULT_SIZE,
            scale: 1.0,
            configured: false,
            visible: wanted.visible,
            screen: Screen::blank(&self.config),
            term: None,
            asked: Size::default(),
            settling: None,
            dirty: true,
            waiting: false,
            wanted: false,
            away: false,
            font_size: self.config.font_size,
            preedit: None,
            hints: None,
            shape: libghostty_vt::mouse::Shape::Text,
            scrolled: None,
            takes: Takes::default(),
        });
    }

    fn close(&mut self, block: &str, tell_server: bool) {
        let Some(at) = self.windows.iter().position(|w| w.block == block) else {
            return;
        };
        let win = self.windows.swap_remove(at);
        if self.focus.as_deref() == Some(block) {
            self.set_focus(None);
        }
        if let Some(token) = win.settling {
            self.handle.remove(token);
        }
        if tell_server && let Some(server) = self.servers.get(&win.route) {
            server.send(Request::Remove {
                block: block.to_owned(),
            });
        }
        if !self.windows.iter().any(|w| w.route == win.route) {
            self.servers.remove(&win.route);
        }
        if let Some(target) = win.target {
            self.gl.destroy(target);
        }
        if let Some(fraction) = win.fraction {
            fraction.destroy();
        }
        win.viewport.destroy();
        if self.by_hand && self.windows.is_empty() {
            self.signal.stop();
        }
    }

    pub fn find(&self, surface: &WlSurface) -> Option<usize> {
        self.windows
            .iter()
            .position(|w| w.window.wl_surface() == surface)
    }

    pub fn focused(&mut self) -> Option<&mut Win> {
        let block = self.focus.as_deref()?;
        self.windows.iter_mut().find(|w| w.block == block)
    }

    pub fn send(&self, block: &str, request: Request) {
        let win = self.windows.iter().find(|w| w.block == block);
        if let Some(server) = win.and_then(|w| self.servers.get(&w.route)) {
            server.send(request);
        }
    }

    pub fn set_focus(&mut self, block: Option<String>) {
        if self.focus == block {
            return;
        }
        let old = std::mem::replace(&mut self.focus, block);
        for (block, focused) in [(old, false), (self.focus.clone(), true)] {
            let Some(block) = block else { continue };
            self.send(
                &block,
                Request::Focus {
                    block: block.clone(),
                    focused,
                },
            );
            if let Some(at) = self.windows.iter().position(|w| w.block == block) {
                self.windows[at].dirty = true;
                self.refresh(at);
            }
        }
        self.restart_blink();
    }

    /// Shows the cursor, and lets it blink on from there.
    pub fn restart_blink(&mut self) {
        if let Some(token) = self.blinking.take() {
            self.handle.remove(token);
        }
        let was_off = std::mem::take(&mut self.blink_off);
        let Some(block) = self.focus.clone() else {
            return;
        };
        if was_off {
            self.redraw(&block);
        }
        if !self.focused().is_some_and(|w| w.screen.blinks()) {
            return;
        }
        self.blinking = self
            .handle
            .insert_source(Timer::from_duration(BLINK), move |_, _, app| {
                app.blink_off = !app.blink_off;
                app.redraw(&block);
                TimeoutAction::ToDuration(BLINK)
            })
            .ok();
    }

    pub fn redraw(&mut self, block: &str) {
        if let Some(at) = self.windows.iter().position(|w| w.block == block) {
            self.windows[at].dirty = true;
            self.refresh(at);
        }
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::Frame { block, frame } => {
                let Some(at) = self.windows.iter().position(|w| w.block == block) else {
                    return;
                };
                let win = &mut self.windows[at];
                let (blinked, scroll) = (win.screen.blinks(), win.screen.scroll);
                win.screen.apply(*frame);
                win.wanted = false;
                win.dirty = true;
                let now = win.screen.scroll;
                let moved = now.offset + now.len != now.total;
                if moved && now.offset != scroll.offset {
                    win.scrolled = Some(Instant::now());
                    let _ = self.handle.insert_source(
                        Timer::from_duration(SCROLLBAR),
                        move |_, _, app| {
                            app.redraw(&block);
                            TimeoutAction::Drop
                        },
                    );
                }
                let focused = self.focus.as_ref() == Some(&self.windows[at].block);
                if focused && blinked != self.windows[at].screen.blinks() {
                    self.restart_blink();
                }
                self.refresh(at);
                if focused {
                    self.place_input_method();
                }
            }
            Event::Image { block, pixels } => {
                if let Some(win) = self.windows.iter_mut().find(|w| w.block == block) {
                    win.screen.add_image(&pixels);
                }
            }
            Event::Title { block, title } => {
                if let Some(win) = self.windows.iter().find(|w| w.block == block) {
                    win.window.set_title(title);
                }
            }
            Event::Copy { text, to } => self.copy(text, to),
            Event::Pasted { block, text } => {
                if let Some(win) = self.windows.iter().find(|w| w.block == block) {
                    win.tell(Command::Paste(text));
                }
            }
            Event::Notify { block, title, body } => {
                if self.focus.as_ref() != Some(&block)
                    && let Some(notices) = &mut self.notices
                {
                    let about = About {
                        block: Some(block),
                        link: None,
                    };
                    notices.show(&title, &body, about);
                }
            }
            Event::Takes { block, takes } => {
                if let Some(win) = self.windows.iter_mut().find(|w| w.block == block) {
                    win.takes = takes;
                }
            }
            Event::Lifted { serial, items } => self.lifted(serial, items),
            Event::Undropped { block, why } => {
                eprintln!("termxy: {block}: drop: {why}");
                if let Some(notices) = &mut self.notices {
                    let about = About {
                        block: Some(block),
                        link: None,
                    };
                    notices.show("The drop failed", &why, about);
                }
            }
            Event::Pressed { about, token } => self.on_pressed(about, token),
            Event::Shape { block, shape } => {
                if let Some(win) = self.windows.iter_mut().find(|w| w.block == block) {
                    win.shape = shape;
                }
                self.point();
            }
            Event::Open { block, uri } if uri == REOPEN => {
                if let Some((shell, _)) = &mut self.shell {
                    shell.say(&term_sock::Event::Reopen { block });
                }
            }
            Event::Open { block, uri } => {
                self.launch(&block, 0, &uri);
            }
            Event::Hints { block, shown } => {
                if let Some(win) = self.windows.iter_mut().find(|w| w.block == block) {
                    win.hints = Some(shown);
                }
                self.redraw(&block);
            }
            Event::Link { block, up } => {
                if let Some(win) = self.windows.iter_mut().find(|w| w.block == block) {
                    win.away = !up;
                }
                self.redraw(&block);
            }
            Event::Closed { block, why } => self.on_closed(&block, &why),
            Event::Asked { route, request } => self.on_asked(&route, &request),
        }
    }

    fn launch(&mut self, block: &str, pattern: usize, text: &str) {
        let win = self.windows.iter().find(|w| w.block == block);
        // Another machine's name isn't known, only its address.
        let ours = win.filter(|w| is_local(&w.route.endpoint));
        let name = ours.and_then(|_| std::fs::read_to_string("/proc/sys/kernel/hostname").ok());
        if pattern == 0 && links::is_path(text) {
            let path = links::path(text, name.as_deref().map(str::trim));
            if let (Some(path), Some((shell, _))) = (path, &mut self.shell) {
                let block = block.to_owned();
                shell.say(&term_sock::Event::Open { block, path });
            }
            return;
        }
        let launch = Launch {
            block: Some(block.to_owned()),
            command: self.hints.command(pattern, text),
            asked: None,
        };
        self.launch_from(launch, None);
    }

    /// Runs `launch` once the compositor has made a token for its block's
    /// window, so that what it opens comes beside that window; at once, with
    /// `token` if there is one, without the window or the protocol.
    fn launch_from(&self, launch: Launch, token: Option<&str>) {
        let mut windows = self.windows.iter();
        let win = windows.find(|w| Some(&w.block) == launch.block.as_ref());
        if let (Some(win), Some(activation)) = (win, &self.activation) {
            // A serial says the person pressed for it, not a program.
            let pressed = self.seat.as_ref().filter(|_| launch.asked.is_none());
            let request = RequestData {
                app_id: None,
                seat_and_serial: pressed.map(Seat::with_serial),
                surface: Some(win.window.wl_surface().clone()),
                udata: launch,
            };
            activation.request_token(&self.qh, request);
            return;
        }
        self.run(&launch, token);
    }

    fn run(&self, launch: &Launch, token: Option<&str>) {
        let done = open::launch(&launch.command, launch.block.as_deref(), token);
        match &launch.asked {
            Some((route, request)) => {
                if let Some(server) = self.servers.get(route) {
                    server.send(Request::Reply(open::reply(request, done)));
                }
            }
            None => {
                if let Err(e) = done {
                    eprintln!("termxy: {e:?}");
                }
            }
        }
    }

    pub fn hinting(&self) -> bool {
        let win = self
            .windows
            .iter()
            .find(|w| Some(&w.block) == self.focus.as_ref());
        win.is_some_and(|w| w.hints.is_some())
    }

    /// Takes the labels away and lets the screen go on.
    pub fn leave_hints(&mut self, block: &str) {
        if let Some(win) = self.windows.iter_mut().find(|w| w.block == block)
            && win.hints.take().is_some()
        {
            win.tell(Command::HintsDone);
            self.redraw(block);
        }
    }

    pub fn type_hint(&mut self, block: &str, text: &str) {
        for c in text.chars() {
            let win = self.windows.iter_mut().find(|w| w.block == block);
            let Some(shown) = win.and_then(|w| w.hints.as_mut()) else {
                return;
            };
            let hints = shown.hints;
            let Some(picked) = shown.press(c) else {
                continue;
            };
            if hints.then != Then::LaunchMany {
                self.leave_hints(block);
            }
            if hints.then == Then::Copy {
                self.copy(picked, Clipboard::Standard);
            } else if hints.pattern == 0 && picked.starts_with("www.") {
                self.launch(block, 0, &format!("https://{picked}"));
            } else {
                self.launch(block, hints.pattern, &picked);
            }
        }
        self.redraw(block);
    }

    fn on_closed(&mut self, block: &str, why: &Why) {
        if !self.windows.iter().any(|w| w.block == block) {
            return;
        }
        if let Why::Snapshot(message) = why {
            eprintln!("termxy: {block}: can't read the saved screen: {message}");
        }
        // Untold, it is opened again by the next list, and told then.
        if let Some((shell, _)) = &mut self.shell {
            shell.tell(block, why);
            self.closed.insert(block.to_owned());
        }
        self.close(block, !matches!(why, Why::Gone));
    }

    /// The window comes forward first, as a link opens beside the one that is.
    fn on_pressed(&self, About { block, link }: About, token: Option<String>) {
        let mut windows = self.windows.iter();
        let win = windows.find(|w| Some(&w.block) == block.as_ref());
        if let (Some(win), Some(activation), Some(token)) = (win, &self.activation, &token) {
            activation.activate::<App>(win.window.wl_surface(), token.clone());
        }
        if let Some(url) = link {
            let launch = Launch {
                block,
                command: self.hints.command(0, &url),
                asked: None,
            };
            self.launch_from(launch, token.as_deref());
        }
    }

    fn on_asked(&mut self, route: &Route, request: &Value) {
        let endpoint = route.endpoint.as_str();
        let local = is_local(endpoint) || endpoint.starts_with('/');
        let name = endpoint.split("://").last().unwrap_or(endpoint);
        let uid = rustix::process::getuid().as_raw();
        let done = match open::judge(request, (!local).then_some(name), uid) {
            Ok(Verdict::Open(url)) => {
                let block = asking(request).or(self.focus.as_deref());
                let launch = Launch {
                    block: block.map(str::to_owned),
                    command: vec!["xdg-open".to_owned(), url],
                    asked: Some((route.clone(), request.clone())),
                };
                return self.launch_from(launch, None);
            }
            Ok(Verdict::Ask { url, from }) => {
                let title = format!("{from} wants to open a link");
                if let Some(notices) = &mut self.notices {
                    let about = About {
                        block: asking(request).map(str::to_owned),
                        link: Some(url.clone()),
                    };
                    notices.show(&title, &url, about);
                }
                Ok(())
            }
            Err(refusal) => Err(refusal),
        };
        if let Some(server) = self.servers.get(route) {
            server.send(Request::Reply(open::reply(request, done)));
        }
    }

    fn font_key(&self, at: usize) -> u32 {
        let win = &self.windows[at];
        (f64::from(win.font_size) * POINTS * win.scale * 64.0).round() as u32
    }

    fn load_fonts(&mut self, key: u32) -> &mut Fonts {
        self.fonts
            .entry(key)
            .or_insert_with(|| Fonts::new(&self.config.font_families, key as f32 / 64.0))
    }

    /// The grid that fits a window, and where it goes.
    fn layout(&mut self, at: usize) -> (Size, Placing) {
        let key = self.font_key(at);
        let metrics = self.load_fonts(key).metrics;
        let (win, config) = (&self.windows[at], &self.config);
        let (width, height) = win.device();
        let pad = |v: f32| (f64::from(v) * POINTS * win.scale).round() as u32;
        let fit = |total: i32, (start, end): (f32, f32), cell: u32| {
            let (start, end) = (pad(start), pad(end));
            let count = ((total as u32).saturating_sub(start + end) / cell).clamp(1, 2000);
            let rest = (total as u32).saturating_sub(count * cell);
            let start = if config.padding_balance {
                rest / 2
            } else {
                start.min(rest)
            };
            (count as u16, start)
        };
        let (cols, left) = fit(width, config.padding_x, metrics.width);
        let (rows, top) = fit(height, config.padding_y, metrics.height);
        let size = Size {
            cols,
            rows,
            cell_width: metrics.width,
            cell_height: metrics.height,
        };
        let placing = Placing {
            width,
            height,
            left,
            top,
        };
        (size, placing)
    }

    /// The cell at a place in a window, or the nearest.
    pub fn cell(&mut self, at: usize, (x, y): (f64, f64)) -> (u16, u16) {
        let (size, placing) = self.layout(at);
        let scale = self.windows[at].scale;
        let of = |v: f64, start: u32, cell: u32, count: u16| {
            let cells = (v * scale - f64::from(start)) / f64::from(cell);
            cells.clamp(0.0, f64::from(count - 1)) as u16
        };
        (
            of(x, placing.left, size.cell_width, size.cols),
            of(y, placing.top, size.cell_height, size.rows),
        )
    }

    /// Tells the block and its server of the window's size, once it is settled.
    fn resized(&mut self, at: usize) {
        self.windows[at].dirty = true;
        if self.windows[at].term.is_none() {
            return self.start(at);
        }
        let block = self.windows[at].block.clone();
        self.leave_hints(&block);
        if let Some(token) = self.windows[at].settling.take() {
            self.handle.remove(token);
        }
        self.windows[at].settling = self
            .handle
            .insert_source(Timer::from_duration(SETTLE), move |_, _, app| {
                if let Some(at) = app.windows.iter().position(|w| w.block == block) {
                    app.windows[at].settling = None;
                    app.settle(at);
                }
                TimeoutAction::Drop
            })
            .ok();
        self.refresh(at);
    }

    fn settle(&mut self, at: usize) {
        let (size, placing) = self.layout(at);
        let win = &mut self.windows[at];
        win.tell(Command::View(view(size, placing)));
        if win.asked != size {
            win.asked = size;
            let block = win.block.clone();
            self.send(&block.clone(), Request::Resize { block, size });
        }
    }

    fn start(&mut self, at: usize) {
        let (size, placing) = self.layout(at);
        let win = &self.windows[at];
        let (block, session, route) = (win.block.clone(), win.session.clone(), win.route.clone());
        if !self.servers.contains_key(&route) {
            let server = Server::spawn(route.clone(), theme(&self.config), self.events.clone());
            match server {
                Ok(server) => drop(self.servers.insert(route.clone(), server)),
                Err(e) => return eprintln!("termxy: {e}"),
            }
        }
        let server = &self.servers[&route];
        let options = Options {
            copy_on_select: self.config.copy_on_select,
            scrollback: self.config.scrollback_limit,
        };
        let term = term::spawn(
            block.clone(),
            options,
            self.events.clone(),
            server.requests(),
        );
        let term = match term {
            Ok(term) => term,
            Err(e) => return eprintln!("termxy: {e}"),
        };
        let _ = term.commands.send(Command::View(view(size, placing)));
        server.send(Request::Add {
            block: block.clone(),
            session,
            size,
            stream: term.pieces.clone(),
        });
        let win = &mut self.windows[at];
        (win.asked, win.term) = (size, Some(term));
        // It may have had the keyboard before it had a server.
        if self.focus.as_ref() == Some(&block) {
            self.send(
                &block.clone(),
                Request::Focus {
                    block,
                    focused: true,
                },
            );
        }
        self.refresh(at);
    }

    pub fn set_font(&mut self, block: &str, size: f32) {
        if let Some(at) = self.windows.iter().position(|w| w.block == block) {
            self.windows[at].font_size = size.clamp(4.0, 96.0);
            self.resized(at);
        }
    }

    /// Draws what changed and lets the block send more, as fast as the
    /// compositor shows it.
    fn refresh(&mut self, at: usize) {
        let win = &self.windows[at];
        if !win.configured || !win.visible || win.waiting {
            return;
        }
        if win.dirty {
            self.draw(at);
        }
        let win = &mut self.windows[at];
        if !win.wanted && win.term.is_some() {
            win.wanted = true;
            win.tell(Command::Want);
        }
    }

    fn draw(&mut self, at: usize) {
        let (_, placing) = self.layout(at);
        let key = self.font_key(at);
        let win = &mut self.windows[at];
        let surface = win.window.wl_surface().clone();
        let size = (placing.width, placing.height);
        if win.target.is_none() {
            match self.gl.target(&surface, size) {
                Ok(target) => win.target = Some(target),
                Err(e) => return eprintln!("termxy: {e}"),
            }
        }
        let Some(target) = &mut win.target else {
            return;
        };
        let Some(fonts) = self.fonts.get_mut(&key) else {
            return;
        };
        surface.frame(&self.qh, FrameCallbackData(surface.clone()));
        win.viewport
            .set_destination(win.size.0 as i32, win.size.1 as i32);
        let focused = self.focus.as_ref() == Some(&win.block);
        let look = Look {
            focused,
            cursor_hidden: focused && self.blink_off && win.screen.blinks(),
            away: win.away,
            scrollbar: match win.scrolled {
                Some(at) if at.elapsed() < SCROLLBAR => 1.0,
                _ => 0.0,
            },
            links: self.hints.underline,
            hints: win.hints.as_ref(),
        };
        let (screen, config, preedit) = (&win.screen, &self.config, win.preedit.as_deref());
        let drawn = self.gl.draw(target, size, |canvas| {
            draw::draw(canvas, screen, fonts, config, placing, look, preedit);
        });
        match drawn {
            Ok(()) => (win.dirty, win.waiting) = (false, true),
            Err(e) => eprintln!("termxy: {e}"),
        }
    }

    /// The cursor's place in a window, in logical pixels.
    pub fn cursor_rect(&mut self, at: usize) -> Option<(i32, i32, i32, i32)> {
        let (x, y) = self.windows[at].screen.cursor_cell()?;
        let (size, placing) = self.layout(at);
        let scale = self.windows[at].scale;
        let of = |v: u32| (f64::from(v) / scale).round() as i32;
        Some((
            of(placing.left + u32::from(x) * size.cell_width),
            of(placing.top + u32::from(y) * size.cell_height),
            of(size.cell_width).max(1),
            of(size.cell_height).max(1),
        ))
    }

    fn set_scale(&mut self, at: usize, scale: f64) {
        if (self.windows[at].scale - scale).abs() < f64::EPSILON {
            return;
        }
        self.windows[at].scale = scale;
        let used: Vec<u32> = (0..self.windows.len()).map(|n| self.font_key(n)).collect();
        self.fonts.retain(|key, _| used.contains(key));
        if self.windows[at].configured {
            self.resized(at);
        }
    }
}

fn view(size: Size, placing: Placing) -> View {
    View {
        width: placing.width as u32,
        height: placing.height as u32,
        cell: (size.cell_width, size.cell_height),
        left: placing.left,
        top: placing.top,
    }
}

impl WindowHandler for App {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<App>, window: &Window) {
        if let Some(at) = self.find(window.wl_surface()) {
            let block = self.windows[at].block.clone();
            self.on_closed(&block, &Why::Asked);
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        window: &Window,
        configure: WindowConfigure,
        _: u32,
    ) {
        let Some(at) = self.find(window.wl_surface()) else {
            return;
        };
        let win = &mut self.windows[at];
        let old = win.size;
        let (width, height) = configure.new_size;
        win.size = (
            width.map_or(old.0, u32::from),
            height.map_or(old.1, u32::from),
        );
        let first = !std::mem::replace(&mut win.configured, true);
        if first || win.size != old {
            // Acknowledged sizes have to be drawn, callback or not.
            win.waiting = false;
            self.resized(at);
        } else {
            window.commit();
        }
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        surface: &WlSurface,
        factor: i32,
    ) {
        if self.fractions.is_none()
            && let Some(at) = self.find(surface)
        {
            self.set_scale(at, factor.max(1).into());
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        _: &WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<App>, surface: &WlSurface, _: u32) {
        if let Some(at) = self.find(surface) {
            self.windows[at].waiting = false;
            self.refresh(at);
        }
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        _: &WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        _: &WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<App>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<App>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<App>, _: wl_output::WlOutput) {}
}

impl ActivationHandler for App {
    type RequestUdata = Launch;
    fn new_token(&mut self, token: String, data: &RequestData<Launch>) {
        self.run(&data.udata, Some(&token));
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

impl Dispatch2<WpFractionalScaleV1, App> for Own {
    fn event(
        &self,
        app: &mut App,
        object: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && let Some(at) = app
                .windows
                .iter()
                .position(|w| w.fraction.as_ref() == Some(object))
        {
            app.set_scale(at, f64::from(scale.max(1)) / 120.0);
        }
    }
}

macro_rules! silent {
    ($($object:ty),*) => {$(
        impl Dispatch2<$object, App> for Own {
            fn event(
                &self,
                _: &mut App,
                _: &$object,
                _: <$object as Proxy>::Event,
                _: &Connection,
                _: &QueueHandle<App>,
            ) {
            }
        }
    )*};
}

silent!(
    WpViewporter,
    WpViewport,
    WpFractionalScaleManagerV1,
    XdgToplevelTagManagerV1,
    ZwpTextInputManagerV3
);

delegate_registry!(App);
delegate_dispatch2!(App);
