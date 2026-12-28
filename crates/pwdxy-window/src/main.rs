//! The vault's logins in a window. The agent starts it, and lets it show a
//! password without asking for a finger.

#![forbid(unsafe_code)]

mod app;
mod draw;
mod layout;

use std::fs::File;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitCode};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pwdxy::agent::{self, Agent};
use sc_controls_skia::{Fonts, Theme};
use sc_window::{Attributes, Gfx};
use webxy_vault::pwdxy::{Opens, Told, CLEARS, NO_CODE};
use webxy_vault::secret::Secret;
use winit::application::ApplicationHandler;
use winit::event::{
    ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, Touch, TouchPhase, WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key as Pressed, ModifiersState, NamedKey};
use winit::window::{CursorIcon, ImePurpose, WindowId};

use app::{App, Do, Event, On, Point, Target};
use layout::{Picture, Scroll, Sheet};
use pwdxy::form::{Edit, Key};

const USAGE: &str = "\
usage: pwdxy-window [--touch]

The password vault's logins, in a window. webxy-vaultd starts the window, with
--connected and a connection to itself as standard input.

  --touch    as on a phone, when the window is narrow: large rows, and words
             to press in place of keys (default: with a touchscreen)";
const TOKEN: &str = "XDG_ACTIVATION_TOKEN";
const CONNECTED: &str = "--connected";
const WINDOW: (u32, u32) = (480, 640);
/// A finger moves this far before it scrolls, in logical px.
const SLOP: f32 = 8.0;
/// A second press within this selects all of a text.
const TWICE: Duration = Duration::from_millis(400);
/// What a wheel's notch scrolls.
const NOTCH: f32 = 43.0;

struct Finger {
    id: u64,
    at: (f32, f32),
    target: Option<Target>,
    scrolls: bool,
}

struct Window {
    app: App,
    /// Until the window is there.
    connection: Option<Result<UnixStream, String>>,
    agent: Option<Agent>,
    proxy: EventLoopProxy<Option<Told>>,
    gfx: Option<Gfx>,
    fonts: Fonts,
    theme: Theme,
    picture: Picture,
    scroll: Scroll,
    touch: bool,
    modifiers: ModifiersState,
    cursor: (f32, f32),
    finger: Option<Finger>,
    /// The text the mouse was pressed on, and when; and whether it is held.
    pressed: Option<(On, Instant)>,
    drags: bool,
    /// Whether an input method is asked for, and for a password.
    types: Option<bool>,
    copied: Option<sc_clipboard::Held>,
    browsers: Vec<Child>,
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.unwrap_or_default().as_secs()
}

fn theme(theme: &sc_config::Theme) -> Theme {
    Theme {
        bg: theme.background,
        surface: theme.surface,
        border_strong: theme.dim,
        fg: theme.foreground,
        fg_muted: theme.muted,
        fg_faint: theme.dim,
        primary: theme.accent,
        positive: theme.positive,
        amber: theme.warning,
        blue: theme.charging,
        red: theme.danger,
    }
}

/// The agent's connection. It is no longer standard input afterwards, or
/// every program this one starts would have it.
fn connection() -> io::Result<UnixStream> {
    let given = io::stdin().as_fd().try_clone_to_owned()?;
    rustix::stdio::dup2_stdin(File::open("/dev/null")?)?;
    Ok(given.into())
}

/// The window this was started from: springchick says, or the launch did.
fn token() -> Option<String> {
    let given = || std::env::var(TOKEN).ok();
    sc_ipc::query("token").or_else(given)
}

fn with_home(vault: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    match vault.strip_prefix(&home) {
        Some(rest) if !home.is_empty() && rest.starts_with('/') => format!("~{rest}"),
        _ => vault.into(),
    }
}

fn key(event: &KeyEvent, modifiers: ModifiersState) -> Vec<Key> {
    let named = match &event.logical_key {
        Pressed::Named(named) => named,
        Pressed::Character(text) if modifiers.control_key() => {
            return text
                .chars()
                .map(|c| Key::Ctrl(c.to_ascii_lowercase()))
                .collect();
        }
        _ => {
            let text = event.text.as_deref().unwrap_or_default();
            return text.chars().map(Key::Char).collect();
        }
    };
    let moves = match named {
        NamedKey::ArrowLeft => Some(Edit::Left),
        NamedKey::ArrowRight => Some(Edit::Right),
        NamedKey::Home => Some(Edit::Home),
        NamedKey::End => Some(Edit::End),
        _ => None,
    };
    if let Some(edit) = moves.filter(|_| modifiers.shift_key()) {
        return vec![Key::Select(edit)];
    }
    vec![match named {
        NamedKey::Enter => Key::Enter,
        NamedKey::Escape => Key::Escape,
        NamedKey::Tab if modifiers.shift_key() => Key::BackTab,
        NamedKey::Tab => Key::Tab,
        NamedKey::ArrowUp => Key::Up,
        NamedKey::ArrowDown => Key::Down,
        NamedKey::ArrowLeft => Key::Left,
        NamedKey::ArrowRight => Key::Right,
        NamedKey::Home => Key::Home,
        NamedKey::End => Key::End,
        NamedKey::Backspace => Key::Backspace,
        NamedKey::Delete => Key::Delete,
        NamedKey::Space => Key::Char(' '),
        _ => return Vec::new(),
    }]
}

impl Window {
    fn on(&mut self, el: &ActiveEventLoop, event: Event) {
        // The text under the mouse stays under it.
        self.scroll.follow |= !matches!(event, Event::Point(..));
        let mut todo = self.app.on(event, now());
        while !todo.is_empty() {
            for one in std::mem::take(&mut todo) {
                match one {
                    Do::Say(said) => {
                        if let Some(agent) = &self.agent {
                            agent.say(&said);
                        }
                    }
                    Do::CopyLine(line) => {
                        let copied = sc_clipboard::copy(Secret::new(&line), None);
                        let done = copied.map(|held| self.copied = Some(held));
                        todo.extend(self.app.on(Event::LineCopied(done), now()));
                    }
                    Do::Copy(text, secret) => {
                        let copied = sc_clipboard::copy(text, secret.then_some(CLEARS));
                        let done = copied.map(|held| self.copied = Some(held));
                        todo.extend(self.app.on(Event::Copied(done, secret), now()));
                    }
                    Do::Paste => {
                        let text = sc_clipboard::paste();
                        todo.extend(self.app.on(Event::Pasted(text), now()));
                    }
                    Do::Browse(page) => self.browse(&page),
                    Do::Restart => {
                        self.agent = None;
                        let why = Command::new("/proc/self/exe")
                            .args(std::env::args_os().skip(1).filter(|arg| arg != CONNECTED))
                            .exec();
                        eprintln!("pwdxy-window: it could not start again: {why}");
                        el.exit();
                    }
                    Do::Close => el.exit(),
                }
            }
        }
        self.redraw();
    }

    fn browse(&mut self, page: &str) {
        self.browsers
            .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
        let started = std::env::current_exe().and_then(|exe| {
            let mut webxy = Command::new(exe.with_file_name("webxy"));
            for (own, _) in NO_CODE.into_iter().chain([(TOKEN, "")]) {
                webxy.env_remove(own);
            }
            webxy.arg(page).spawn()
        });
        match started {
            Ok(child) => self.browsers.push(child),
            Err(why) => eprintln!("pwdxy-window: webxy did not start: {why}"),
        }
    }

    fn redraw(&self) {
        if let Some(gfx) = &self.gfx {
            gfx.window.request_redraw();
        }
    }

    fn scale(&self) -> f32 {
        let gfx = self.gfx.as_ref();
        gfx.map_or(1.0, |gfx| gfx.window.scale_factor() as f32)
    }

    fn draw(&mut self, el: &ActiveEventLoop) {
        let mut todo = self.app.on(Event::Seen, now());
        for one in todo.drain(..) {
            if let (Do::Say(said), Some(agent)) = (one, &self.agent) {
                agent.say(&said);
            }
        }
        let scale = self.scale();
        let Some(gfx) = &mut self.gfx else {
            return;
        };
        let (w, h) = gfx.size();
        let sheet = Sheet {
            measure: &self.fonts,
            size: (w / scale, h / scale),
            touch: self.touch,
            now: now(),
        };
        self.picture = layout::layout(&self.app, &sheet, &mut self.scroll);
        let (picture, fonts, theme) = (&self.picture, &self.fonts, &self.theme);
        gfx.frame(|canvas| draw::draw(canvas, picture, fonts, theme, scale));

        let types = self.app.types();
        if types != self.types {
            gfx.window.set_ime_allowed(types.is_some());
            gfx.window.set_ime_purpose(match types {
                Some(true) => ImePurpose::Password,
                _ => ImePurpose::Normal,
            });
            self.types = types;
        }
        el.set_control_flow(match self.app.ticks() {
            true => ControlFlow::WaitUntil(Instant::now() + Duration::from_secs(1)),
            false => ControlFlow::Wait,
        });
    }

    fn press(&mut self, el: &ActiveEventLoop, (x, y): (f32, f32)) {
        if let Some(words) = self.picture.words(x, y) {
            let (on, at) = (words.on, words.nearest(&self.fonts, x, y));
            let before = self.pressed.replace((on, Instant::now()));
            let how = match before {
                _ if self.modifiers.shift_key() => Point::Extend,
                Some((last, when)) if last == on && when.elapsed() < TWICE => Point::Twice,
                _ => Point::Press,
            };
            self.drags = how != Point::Twice;
            return self.on(el, Event::Point(on, at, how));
        }
        self.pressed = None;
        let target = self.picture.hit(x, y).cloned();
        self.on(el, target.map_or(Event::PressNothing, Event::Press));
    }

    fn moved(&mut self, el: &ActiveEventLoop) {
        let (x, y) = self.cursor;
        if let (Some((on, _)), true) = (self.pressed, self.drags) {
            if let Some(words) = self.picture.words_on(on) {
                let at = words.nearest(&self.fonts, x, y);
                self.on(el, Event::Point(on, at, Point::Extend));
            }
        }
        if let Some(gfx) = &self.gfx {
            gfx.window.set_cursor(match self.picture.words(x, y) {
                Some(_) => CursorIcon::Text,
                None => CursorIcon::Default,
            });
        }
    }

    fn touched(&mut self, el: &ActiveEventLoop, touch: Touch) {
        let scale = self.scale();
        let at = (
            touch.location.x as f32 / scale,
            touch.location.y as f32 / scale,
        );
        match (touch.phase, &mut self.finger) {
            (TouchPhase::Started, None) => {
                self.finger = Some(Finger {
                    id: touch.id,
                    at,
                    target: self.picture.hit(at.0, at.1).cloned(),
                    scrolls: false,
                });
            }
            (TouchPhase::Moved, Some(finger)) if finger.id == touch.id => {
                finger.scrolls |= (at.1 - finger.at.1).abs() > SLOP;
                if finger.scrolls {
                    self.scroll.at -= at.1 - finger.at.1;
                    finger.at = at;
                    self.redraw();
                }
            }
            (TouchPhase::Ended | TouchPhase::Cancelled, Some(finger)) if finger.id == touch.id => {
                let target = finger.target.take().filter(|_| !finger.scrolls);
                self.finger = None;
                let lifted = self.picture.hit(at.0, at.1);
                let pressed = touch.phase == TouchPhase::Ended && lifted == target.as_ref();
                if let Some(target) = target.filter(|_| pressed) {
                    self.on(el, Event::Press(target));
                }
            }
            _ => {}
        }
    }
}

impl ApplicationHandler<Option<Told>> for Window {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gfx.is_some() {
            return;
        }
        let wanted = Attributes {
            title: "Passwords",
            app_id: "pwdxy-window",
            size: Some(WINDOW),
        };
        match Gfx::new(el, wanted) {
            Ok(gfx) => self.gfx = Some(gfx),
            Err(why) => {
                eprintln!("pwdxy-window: {why}");
                el.exit();
            }
        }
        let proxy = self.proxy.clone();
        let each = move |told| {
            let _ = proxy.send_event(told);
        };
        let connection = self.connection.take();
        match connection.map(|to| to.and_then(|to| agent::over(to, each))) {
            Some(Ok(agent)) => {
                self.app.vault = with_home(&agent.vault);
                self.agent = Some(agent);
            }
            Some(Err(why)) => self.on(el, Event::Gone(why)),
            None => {}
        }
    }

    fn new_events(&mut self, _: &ActiveEventLoop, cause: winit::event::StartCause) {
        if let winit::event::StartCause::ResumeTimeReached { .. } = cause {
            self.redraw();
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, told: Option<Told>) {
        match told {
            Some(told) => self.on(el, Event::Told(told)),
            None => self.on(el, Event::Gone(agent::GONE.into())),
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => {
                if let Some(gfx) = &mut self.gfx {
                    gfx.resize(size.width, size.height);
                }
                self.scroll.follow = true;
                self.redraw();
            }
            WindowEvent::ScaleFactorChanged { .. } => self.redraw(),
            WindowEvent::RedrawRequested => self.draw(el),
            WindowEvent::Focused(focused) => {
                if focused {
                    self.on(el, Event::Lock(sc_config::load().vault_lock));
                }
                self.on(el, Event::Focus(focused));
            }
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                for key in key(&event, self.modifiers) {
                    self.on(el, Event::Key(key));
                }
            }
            WindowEvent::Ime(Ime::Commit(text)) => {
                for c in text.chars() {
                    self.on(el, Event::Key(Key::Char(c)));
                }
            }
            WindowEvent::Touch(touch) => self.touched(el, touch),
            WindowEvent::CursorMoved { position, .. } => {
                let scale = self.scale();
                self.cursor = (position.x as f32 / scale, position.y as f32 / scale);
                self.moved(el);
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } => self.drags = false,
            WindowEvent::MouseWheel { delta, .. } => {
                self.scroll.at -= match delta {
                    MouseScrollDelta::LineDelta(_, y) => y * NOTCH,
                    MouseScrollDelta::PixelDelta(by) => by.y as f32 / self.scale(),
                };
                self.redraw();
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => self.press(el, self.cursor),
            _ => {}
        }
    }
}

fn main() -> ExitCode {
    let (mut touch, mut connected) = (false, false);
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--touch" => touch = true,
            CONNECTED => connected = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            _ => {
                eprintln!("pwdxy-window: {arg} is not an option\n\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let connection = match connected {
        true => agent::shut_memory().and_then(|()| connection().map_err(|e| e.to_string())),
        false => {
            let token = token();
            match agent::open_window(&Opens { token, touch }) {
                Ok(()) => return ExitCode::SUCCESS,
                Err(why) => Err(why),
            }
        }
    };
    let el = match EventLoop::<Option<Told>>::with_user_event().build() {
        Ok(el) => el,
        Err(why) => {
            eprintln!("pwdxy-window: {why}");
            return ExitCode::FAILURE;
        }
    };
    let config = sc_config::load();
    let mut window = Window {
        app: App::new(String::new(), config.vault_lock),
        connection: Some(connection),
        agent: None,
        proxy: el.create_proxy(),
        gfx: None,
        fonts: Fonts::system(),
        theme: theme(&config.theme),
        picture: Picture::default(),
        scroll: Scroll {
            at: 0.0,
            follow: true,
        },
        touch: touch || sc_env::has_touchscreen(),
        modifiers: ModifiersState::default(),
        cursor: (0.0, 0.0),
        finger: None,
        pressed: None,
        drags: false,
        types: None,
        copied: None,
        browsers: Vec::new(),
    };
    match el.run_app(&mut window) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("pwdxy-window: {why}");
            ExitCode::FAILURE
        }
    }
}
