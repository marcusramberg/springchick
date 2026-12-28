//! The control socket's line protocol; `sc-cli` (`springchick <verb>`) is the
//! client. A reader thread parses commands and the render loop injects them
//! through `input_common`.
//!
//! Gesture verbs answer `ok locked` and do nothing under a session lock.
//! `key`, `tap` and `tswipe` still work: that's how a scripted password
//! reaches the lock client.

#[derive(Clone, Debug, PartialEq)]
pub enum DebugCmd {
    Down(f32, f32),
    Move(f32, f32),
    Up,
    Swipe {
        from: (f32, f32),
        to: (f32, f32),
        dur_ms: u32,
        /// It rests this long where it came down before it moves: a long press.
        hold_ms: u32,
        /// `tswipe`: a finger through `touch::down`/`motion`/`up`, so a client
        /// under it scrolls; `swipe` only feeds the shell's gesture funnel.
        touch: bool,
        /// `tswipe`'s fingers, side by side around the path.
        fingers: u32,
    },
    Settle {
        timeout_ms: u32,
    },
    Key {
        name: String,
        hold_ms: u32,
    },
    /// `keydown`/`keyup`: returns at once, leaving the key as it is, so chords
    /// can be scripted. Takes no in-flight slot.
    KeyHold {
        name: String,
        down: bool,
    },
    /// A real tap through `touch::down`/`up`: routed to the client surface
    /// under it, falling back to the gesture funnel. Spelled `tap` too.
    Touch(f32, f32),
    /// Lifts an app into an arrange drag on Home, as a finger held on its
    /// row in a phone's omnibar does. `at` (output pixels) drives it by hand;
    /// without it the drag is the live touch's.
    Drag {
        app_id: String,
        at: Option<(f32, f32)>,
    },
    /// Fakes an accelerometer report.
    Orientation(crate::rotation::DeviceOrientation),
    /// Whole-UI rotation (`rotate_ui`): `Some` sets it, `None` just queries.
    /// Answers `ok enabled|disabled ROTATION`.
    Rotation(Option<bool>),
    /// Supersampling for mirrors: `Some(Some(s))` forces `s`, `Some(None)`
    /// follows the mirrors again, `None` queries. Answers `ok SCALE WxH`.
    RenderScale(Option<Option<f64>>),
    /// Re-read `config.toml` (live settings only) and rescan the catalog.
    Reload,
    /// Fire a feedbackd event (default `button-pressed`), as the shell's own
    /// haptics do. Answers `err` without a session bus.
    Haptic(String),
    /// As SIGTERM. The shell's logout goes through this.
    Quit,
    /// Why the frame loop is running, sampled now: `ok idle` or the first
    /// term of [`State::animating_reason`], with `settle`'s detail.
    Busy,
    /// The UI level and every workspace's windows.
    Workspaces,
    /// The columns tiled on a wide output.
    Columns,
    /// The picture-in-picture panels; see [`State::pip_dump`].
    Pip,
    /// A query; see [`State::layers_dump`].
    Layers,
    /// Locks xkb layout `N`, if given. Answers `ok ACTIVE NAME|NAME|…`, for the
    /// on-screen keyboard's labels.
    Layout(Option<u32>),
    /// Whether the shell wants the on-screen keyboard: `ok up` or `ok down`.
    /// Told what the keyboard has (`Some`), it answers once that is no
    /// longer wanted: sc-osk waits on it.
    Keyboard(Option<bool>),
    /// `record start PATH [SCALE]` or, as `None`, `record stop`. See
    /// [`crate::record`]. Answers `ok WxH DEVICE`, then `ok frames=N dropped=M`.
    Record(Option<(String, f64)>),
    Home,
    /// Open an app as an icon tap would (raise, else launch); `new_window`
    /// forces a new instance.
    Launch {
        app_id: String,
        new_window: bool,
    },
    /// A built-in action by config name. `command` isn't reachable. Spelled
    /// `run` too, the omnibar's word for it.
    Action(sc_config::Action),
    /// A window to the front, as its omnibar row does. Ids are `windows`'s.
    Focus(usize),
    /// A workspace by its number from 1, else by its name.
    Go(String),
    /// Names the current workspace; empty takes its name away.
    Rename(String),
    /// Shows the omnibar in a mode, whatever it showed; `None` closes it.
    Omnibar(Option<sc_omnibar::Mode>),
    /// What the omnibar lists: see [`windows_dump`].
    Windows,
    /// The omnibar as drawn: see [`sheet_dump`].
    Sheet,
    /// An activation token whose origin is the window the asking process
    /// runs in.
    Token,
    /// The Rex servers the omnibar offers: see [`hosts_dump`].
    Hosts,
    /// Asks a Rex server on every search, as the omnibar's add does.
    HostAdd(String),
    /// Stops asking a Rex server added here.
    HostForget(String),
    Web(Option<(String, Option<u16>)>),
    Page(String),
    /// Opens a file or directory of this machine as a block.
    File(String),
    /// A phone's foot as drawn ([`State::foot_dump`]).
    Foot,
    /// The next frame as a PNG at this path. Answers `ok WxH PATH` once it
    /// is written. Without a path `screenshot` is `action screenshot`.
    Screenshot(String),
}

/// `w`/`h` bound the inclusive coordinate check. Errors are short tags
/// (`parse ...`, `range`).
pub fn parse_line(line: &str, w: f32, h: f32) -> Result<DebugCmd, String> {
    let mut tok = line.split_whitespace();
    let verb = tok.next().ok_or("parse: empty")?;

    fn num<'a>(t: &mut impl Iterator<Item = &'a str>) -> Result<f32, String> {
        t.next()
            .ok_or_else(|| "parse: missing arg".to_string())?
            .parse::<f32>()
            .map_err(|_| "parse: not a number".to_string())
    }
    fn opt_u32<'a>(t: &mut impl Iterator<Item = &'a str>, default: u32) -> Result<u32, String> {
        match t.next() {
            None => Ok(default),
            Some(s) => s
                .parse::<u32>()
                .map_err(|_| "parse: not an integer".to_string()),
        }
    }
    let in_bounds = |x: f32, y: f32| x >= 0.0 && x <= w && y >= 0.0 && y <= h;

    fn done<'a>(mut t: impl Iterator<Item = &'a str>) -> Result<(), String> {
        match t.next() {
            None => Ok(()),
            Some(_) => Err("parse: trailing tokens".to_string()),
        }
    }

    fn rest<'a>(t: impl Iterator<Item = &'a str>) -> String {
        t.collect::<Vec<_>>().join(" ")
    }

    /// The verbs that take no argument.
    fn bare(verb: &str) -> Option<DebugCmd> {
        Some(match verb {
            "up" => DebugCmd::Up,
            "reload" => DebugCmd::Reload,
            "layers" => DebugCmd::Layers,
            "busy" => DebugCmd::Busy,
            "workspaces" => DebugCmd::Workspaces,
            "columns" => DebugCmd::Columns,
            "pip" => DebugCmd::Pip,
            "home" => DebugCmd::Home,
            "quit" => DebugCmd::Quit,
            "windows" => DebugCmd::Windows,
            "sheet" => DebugCmd::Sheet,
            "token" => DebugCmd::Token,
            "hosts" => DebugCmd::Hosts,
            "foot" => DebugCmd::Foot,
            _ => return None,
        })
    }
    if let Some(cmd) = bare(verb) {
        done(tok)?;
        return Ok(cmd);
    }

    let cmd = match verb {
        "down" | "move" | "tap" | "touch" => {
            let x = num(&mut tok)?;
            let y = num(&mut tok)?;
            done(tok)?;
            if !in_bounds(x, y) {
                return Err("range".to_string());
            }
            match verb {
                "down" => DebugCmd::Down(x, y),
                "move" => DebugCmd::Move(x, y),
                _ => DebugCmd::Touch(x, y),
            }
        }
        "orientation" => {
            let name = tok.next().ok_or("parse: missing orientation")?;
            done(tok)?;
            // Same spelling as iio-sensor-proxy.
            let o = crate::rotation::DeviceOrientation::from_sensor(name);
            if o == crate::rotation::DeviceOrientation::Undefined && name != "undefined" {
                return Err(format!("parse: unknown orientation {name}"));
            }
            DebugCmd::Orientation(o)
        }
        "rotation" => {
            let on = match tok.next() {
                None => None,
                Some("enable") | Some("on") => Some(true),
                Some("disable") | Some("off") => Some(false),
                Some(other) => return Err(format!("parse: unknown rotation arg {other}")),
            };
            done(tok)?;
            DebugCmd::Rotation(on)
        }
        "render-scale" => {
            let want = match tok.next() {
                None => None,
                Some("auto") => Some(None),
                Some(v) => {
                    let s: f64 = v
                        .parse()
                        .map_err(|_| format!("parse: bad render scale {v}"))?;
                    if !(1.0..=crate::render_scale::MAX).contains(&s) {
                        return Err(format!(
                            "parse: render scale must be 1..={}",
                            crate::render_scale::MAX
                        ));
                    }
                    Some(Some(s))
                }
            };
            done(tok)?;
            DebugCmd::RenderScale(want)
        }
        "haptic" => {
            let event = tok.next().unwrap_or("button-pressed").to_string();
            done(tok)?;
            DebugCmd::Haptic(event)
        }
        "layout" => {
            let n = match tok.next() {
                None => None,
                Some(t) => Some(t.parse::<u32>().map_err(|_| "parse: not an integer")?),
            };
            done(tok)?;
            DebugCmd::Layout(n)
        }
        "keyboard" => {
            let seen = match tok.next() {
                None => None,
                Some("up") => Some(true),
                Some("down") => Some(false),
                Some(other) => return Err(format!("parse: unknown keyboard state {other}")),
            };
            done(tok)?;
            DebugCmd::Keyboard(seen)
        }
        "record" => {
            let cmd = match tok.next() {
                Some("stop") => None,
                Some("start") => {
                    let path = tok.next().ok_or("parse: missing path")?;
                    let scale = match tok.next() {
                        None => 1.0,
                        Some(t) => t.parse::<f64>().map_err(|_| "parse: not a number")?,
                    };
                    Some((path.to_string(), scale))
                }
                _ => return Err("parse: record start|stop".to_string()),
            };
            done(tok)?;
            DebugCmd::Record(cmd)
        }
        "swipe" | "tswipe" => {
            let x1 = num(&mut tok)?;
            let y1 = num(&mut tok)?;
            let x2 = num(&mut tok)?;
            let y2 = num(&mut tok)?;
            let dur_ms = opt_u32(&mut tok, 200)?;
            let hold_ms = opt_u32(&mut tok, 0)?;
            let touch = verb == "tswipe";
            let fingers = if touch { opt_u32(&mut tok, 1)? } else { 1 };
            done(tok)?;
            if !in_bounds(x1, y1) || !in_bounds(x2, y2) || !(1..=MAX_FINGERS).contains(&fingers) {
                return Err("range".to_string());
            }
            DebugCmd::Swipe {
                from: (x1, y1),
                to: (x2, y2),
                dur_ms,
                hold_ms,
                touch,
                fingers,
            }
        }
        "key" => {
            let name = tok.next().ok_or("parse: missing key name")?.to_string();
            let hold_ms = opt_u32(&mut tok, 0)?;
            done(tok)?;
            DebugCmd::Key { name, hold_ms }
        }
        "keydown" | "keyup" => {
            let name = tok.next().ok_or("parse: missing key name")?.to_string();
            done(tok)?;
            DebugCmd::KeyHold {
                name,
                down: verb == "keydown",
            }
        }
        "settle" => {
            let timeout_ms = opt_u32(&mut tok, 2000)?;
            done(tok)?;
            DebugCmd::Settle { timeout_ms }
        }
        "launch" | "open" => {
            let app_id = tok.next().ok_or("parse: missing app id")?.to_string();
            let new_window = match tok.next() {
                None => false,
                Some("new") => true,
                Some(other) => return Err(format!("parse: unknown launch flag {other}")),
            };
            done(tok)?;
            DebugCmd::Launch { app_id, new_window }
        }
        "drag" => {
            let app_id = tok.next().ok_or("parse: missing app id")?.to_string();
            let at = match tok.next() {
                None => None,
                Some(sx) => {
                    let x: f32 = sx.parse().map_err(|_| "parse: not a number".to_string())?;
                    let y = num(&mut tok)?;
                    if !in_bounds(x, y) {
                        return Err("range".to_string());
                    }
                    Some((x, y))
                }
            };
            done(tok)?;
            DebugCmd::Drag { app_id, at }
        }
        "action" | "run" => {
            let name = tok.next().ok_or("parse: missing action name")?;
            done(tok)?;
            let action = sc_config::Action::from_name(name)
                .ok_or_else(|| format!("parse: unknown action {name}"))?;
            DebugCmd::Action(action)
        }
        "focus" => {
            let id = tok
                .next()
                .ok_or("parse: missing window id")?
                .parse::<usize>()
                .map_err(|_| "parse: not an integer")?;
            done(tok)?;
            DebugCmd::Focus(id)
        }
        "go" => {
            let workspace = rest(tok);
            if workspace.is_empty() {
                return Err("parse: missing workspace".to_string());
            }
            DebugCmd::Go(workspace)
        }
        "rename" => DebugCmd::Rename(rest(tok)),
        "host-add" | "host-forget" => {
            let address = rest(tok);
            if address.is_empty() {
                return Err("parse: missing address".to_string());
            }
            match verb {
                "host-add" => DebugCmd::HostAdd(address),
                _ => DebugCmd::HostForget(address),
            }
        }
        "web" => match tok.next() {
            None => DebugCmd::Web(None),
            Some(block) => {
                let port = match tok.next() {
                    None => None,
                    Some(port) => Some(
                        port.parse::<u16>()
                            .ok()
                            .filter(|port| *port != 0)
                            .ok_or("parse: not a port")?,
                    ),
                };
                done(tok)?;
                DebugCmd::Web(Some((block.to_string(), port)))
            }
        },
        "page" => {
            let url = tok.next().ok_or("parse: missing address")?.to_string();
            done(tok)?;
            DebugCmd::Page(url)
        }
        "file" => match line.trim_start().strip_prefix(verb).map(str::trim) {
            Some(path) if path.starts_with(['/', '~']) => DebugCmd::File(path.to_string()),
            _ => return Err("parse: not an absolute path".to_string()),
        },
        "omnibar" => {
            use sc_omnibar::Mode;
            let mode = match tok.next() {
                None | Some("launch") => Some(Mode::Launch),
                Some("overview") => Some(Mode::Overview),
                Some("rename") => Some(Mode::Rename),
                Some("notices") => Some(Mode::Notices),
                Some("hosts") => Some(Mode::Hosts),
                Some("close") => None,
                Some(other) => return Err(format!("parse: unknown omnibar mode {other}")),
            };
            done(tok)?;
            DebugCmd::Omnibar(mode)
        }
        "screenshot" => {
            let path = tok.next().map(str::to_string);
            done(tok)?;
            match path {
                Some(path) => DebugCmd::Screenshot(path),
                None => DebugCmd::Action(sc_config::Action::Screenshot),
            }
        }
        other => return Err(format!("parse: unknown verb {other}")),
    };
    Ok(cmd)
}

use smithay::backend::input::{InputTime, TouchSlot};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::sync::mpsc::{Receiver, Sender, SyncSender};
use std::time::Instant;

use crate::input_common;
use crate::ui_state::UiState;
use crate::State;

/// Newline-terminated.
type Reply = String;

struct Job {
    cmd: DebugCmd,
    /// The process that asked.
    from: Option<u32>,
    reply: SyncSender<Reply>,
}

pub type RecordRequest = (Option<(String, f64)>, SyncSender<Reply>);

pub struct ActiveGesture {
    start: Instant,
    dur_ms: u32,
    hold_ms: u32,
    from: (f32, f32),
    to: (f32, f32),
    started: bool,
    touch: bool,
    fingers: u32,
    reply: SyncSender<Reply>,
}

const MAX_FINGERS: u32 = 5;
/// Output px between two of a `tswipe`'s fingers.
const FINGER_GAP: f32 = 60.0;

impl ActiveGesture {
    /// Each finger's slot and where it is when the path is at `at`.
    fn touches(&self, at: (f32, f32)) -> impl Iterator<Item = (TouchSlot, f32, f32)> {
        let n = self.fingers;
        (0..n).map(move |i| {
            let dx = (i as f32 - (n - 1) as f32 / 2.0) * FINGER_GAP;
            (TouchSlot::from(Some(i)), at.0 + dx, at.1)
        })
    }
}

pub struct ActiveKey {
    keycode: smithay::backend::input::Keycode,
    release_at: Instant,
    reply: SyncSender<Reply>,
}

/// Held until `release_at` so clients see a real tap dwell.
pub struct ActiveTouch {
    slot: smithay::backend::input::TouchSlot,
    release_at: Instant,
    reply: SyncSender<Reply>,
}

pub struct DebugChannel {
    rx: Receiver<Job>,
    immediate: Receiver<Job>,
}

pub fn spawn(path: &str, w: f32, h: f32) -> std::io::Result<DebugChannel> {
    // Remove a stale socket from a crashed run.
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    let (tx, rx) = std::sync::mpsc::channel::<Job>();
    let (immediate_tx, immediate) = std::sync::mpsc::channel::<Job>();

    std::thread::Builder::new()
        .name("debug-input".into())
        .spawn(move || reader_loop(listener, tx, immediate_tx, w, h))?;

    Ok(DebugChannel { rx, immediate })
}

/// Bind failure is logged and non-fatal.
pub fn spawn_listener(output_size: (i32, i32)) -> Option<DebugChannel> {
    let path = sc_cli::wire::socket_path();
    match spawn(
        &path.to_string_lossy(),
        output_size.0 as f32,
        output_size.1 as f32,
    ) {
        Ok(chan) => {
            tracing::info!(path = %path.display(), "ipc socket listening");
            Some(chan)
        }
        Err(e) => {
            tracing::warn!(%e, "failed to bind ipc socket");
            None
        }
    }
}

fn reader_loop(listener: UnixListener, tx: Sender<Job>, immediate: Sender<Job>, w: f32, h: f32) {
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let tx = tx.clone();
        let immediate = immediate.clone();
        std::thread::spawn(move || serve_connection(stream, tx, immediate, w, h));
    }
}

fn serve_connection(
    stream: std::os::unix::net::UnixStream,
    tx: Sender<Job>,
    immediate: Sender<Job>,
    w: f32,
    h: f32,
) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let from = peer_pid(&stream);
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else { break };
        let reply = match parse_line(&line, w, h) {
            Err(e) => format!("err {e}\n"),
            Ok(cmd) => {
                let (reply, rrx) = std::sync::mpsc::sync_channel::<Reply>(1);
                let sender = if immediate_command(&cmd) {
                    &immediate
                } else {
                    &tx
                };
                if sender.send(Job { cmd, from, reply }).is_err() {
                    break;
                }
                rrx.recv().unwrap_or_else(|_| "err loop-gone\n".into())
            }
        };
        if writer.write_all(reply.as_bytes()).is_err() {
            break;
        }
    }
}

fn peer_pid(stream: &std::os::unix::net::UnixStream) -> Option<u32> {
    let cred = rustix::net::sockopt::socket_peercred(stream).ok()?;
    u32::try_from(cred.pid.as_raw_nonzero().get()).ok()
}

// Shell requests that do not occupy an in-flight input/settle slot can run
// while another connection waits for one. Per-connection ordering is retained.
fn immediate_command(cmd: &DebugCmd) -> bool {
    matches!(
        cmd,
        DebugCmd::Busy
            | DebugCmd::Layout(_)
            | DebugCmd::Keyboard(_)
            | DebugCmd::Launch { .. }
            | DebugCmd::Page(_)
            | DebugCmd::File(_)
            | DebugCmd::Token
    )
}

/// Call once per tick, before rendering. An in-flight swipe/key/settle holds
/// the slot; otherwise one command is popped.
pub fn drain(state: &mut State, chan: &DebugChannel) {
    tell_keyboard(state);
    if let Ok(job) = chan.immediate.try_recv() {
        dispatch(state, job);
    }
    if state.active_gesture.is_some() {
        advance_gesture(state);
        return;
    }
    if state.active_key.is_some() {
        advance_key(state);
        return;
    }
    if state.active_touch.is_some() {
        advance_touch(state);
        return;
    }
    if state.pending_settle.is_some() {
        check_settle(state);
        return;
    }
    if state.file_shot.is_some() {
        check_shot(state);
        return;
    }
    if let Ok(job) = chan.rx.try_recv() {
        dispatch(state, job);
    }
}

fn dispatch(state: &mut State, Job { cmd, from, reply }: Job) {
    // Injected input resets idle like real input; queries and control verbs
    // don't.
    if !matches!(
        cmd,
        DebugCmd::Settle { .. }
            | DebugCmd::Reload
            | DebugCmd::Haptic(_)
            | DebugCmd::Busy
            | DebugCmd::Workspaces
            | DebugCmd::Columns
            | DebugCmd::Pip
            | DebugCmd::Layers
            | DebugCmd::Home
            | DebugCmd::Windows
            | DebugCmd::Sheet
            | DebugCmd::Foot
            | DebugCmd::Keyboard(_)
            | DebugCmd::Token
            | DebugCmd::Hosts
            | DebugCmd::HostAdd(_)
            | DebugCmd::HostForget(_)
            | DebugCmd::Web(_)
            | DebugCmd::Page(_)
            | DebugCmd::File(_)
            | DebugCmd::Screenshot(_)
            | DebugCmd::Rotation(_)
            | DebugCmd::Quit
    ) {
        let now = Instant::now();
        state.idle.activity(now);
        state.idle_notify.activity(now);
    }
    // Gesture verbs bypass `touch::down`, so the lock is checked here. `touch`
    // takes the real path, and `key` must work so a password can be typed.
    if state.session_lock.is_locked()
        && matches!(
            cmd,
            DebugCmd::Down(..)
                | DebugCmd::Move(..)
                | DebugCmd::Up
                | DebugCmd::Swipe { touch: false, .. }
                | DebugCmd::Launch { .. }
                | DebugCmd::Drag { .. }
                | DebugCmd::Focus(_)
                | DebugCmd::Go(_)
                | DebugCmd::Rename(_)
                | DebugCmd::HostAdd(_)
                | DebugCmd::HostForget(_)
                | DebugCmd::Web(Some(_))
                | DebugCmd::Omnibar(_)
        )
    {
        let _ = reply.send("ok locked\n".into());
        return;
    }
    // Synthetic contacts hide the cursor like a real touch-down.
    if matches!(cmd, DebugCmd::Down(..) | DebugCmd::Swipe { .. }) && state.cursor_visible {
        state.cursor_visible = false;
        state.needs_render = true;
    }
    match cmd {
        DebugCmd::Down(x, y) => {
            input_common::on_motion(state, x, y); // seed last_pointer_pos first
            input_common::on_press(state);
            let _ = reply.send("ok\n".into());
        }
        DebugCmd::Move(x, y) => {
            input_common::on_motion(state, x, y);
            let _ = reply.send("ok\n".into());
        }
        DebugCmd::Up => {
            input_common::on_release(state);
            let _ = reply.send("ok\n".into());
        }
        DebugCmd::Swipe {
            from,
            to,
            dur_ms,
            hold_ms,
            touch,
            fingers,
        } => {
            state.active_gesture = Some(ActiveGesture {
                start: Instant::now(),
                dur_ms,
                hold_ms,
                from,
                to,
                started: false,
                touch,
                fingers,
                reply,
            });
        }
        DebugCmd::Key { name, hold_ms } => {
            let Some(keysym) = crate::keybinds::resolve_keysym(&name) else {
                let _ = reply.send("err unknown-keysym\n".into());
                return;
            };
            let Some(keycode) = crate::keybinds::keycode_for_keysym(state, keysym) else {
                let _ = reply.send("err unmapped-keysym\n".into());
                return;
            };
            crate::keybinds::on_key_event(
                state,
                keycode,
                smithay::backend::input::KeyState::Pressed,
                InputTime::now(),
            );
            state.active_key = Some(ActiveKey {
                keycode,
                release_at: Instant::now() + std::time::Duration::from_millis(hold_ms as u64),
                reply,
            });
        }
        DebugCmd::KeyHold { name, down } => {
            let Some(keysym) = crate::keybinds::resolve_keysym(&name) else {
                let _ = reply.send("err unknown-keysym\n".into());
                return;
            };
            let Some(keycode) = crate::keybinds::keycode_for_keysym(state, keysym) else {
                let _ = reply.send("err unmapped-keysym\n".into());
                return;
            };
            let key_state = if down {
                smithay::backend::input::KeyState::Pressed
            } else {
                smithay::backend::input::KeyState::Released
            };
            crate::keybinds::on_key_event(state, keycode, key_state, InputTime::now());
            let _ = reply.send("ok\n".into());
        }
        DebugCmd::Drag { app_id, at } => {
            if state.app_catalog.contains_key(&app_id) {
                state.lift_from_search(app_id, at, None);
                let _ = reply.send("ok\n".into());
            } else {
                let _ = reply.send("err unknown-app\n".into());
            }
        }
        DebugCmd::Orientation(o) => {
            state.set_device_orientation(o);
            let _ = reply.send("ok\n".into());
        }
        DebugCmd::Touch(x, y) => {
            let slot = smithay::backend::input::TouchSlot::from(Some(0));
            let time = InputTime::now();
            crate::touch::down(state, x, y, slot, time);
            // No libinput frame event behind synthetic input.
            crate::touch::frame(state);
            state.active_touch = Some(ActiveTouch {
                slot,
                release_at: Instant::now() + std::time::Duration::from_millis(120),
                reply,
            });
        }
        DebugCmd::Rotation(on) => {
            if let Some(on) = on {
                state.set_rotate_ui(on);
            }
            let flag = if state.rotate_ui {
                "enabled"
            } else {
                "disabled"
            };
            let _ = reply.send(format!("ok {flag} {:?}\n", state.view_rotation()));
        }
        DebugCmd::RenderScale(want) => {
            if let Some(want) = want {
                state.forced_render_scale = want;
                state.needs_render = true;
            }
            // The backend applies a change on its next tick; this is what's live now.
            let (w, h) = state.panel_size;
            let _ = reply.send(format!("ok {} {w}x{h}\n", state.render_scale));
        }
        DebugCmd::Reload => {
            let config = state.reload_config();
            state.reload_catalog();
            // One reply line; the client breaks it at each " | ".
            let _ = reply.send(match config {
                Ok(skipped) => {
                    skipped
                        .iter()
                        .fold("ok".to_string(), |r, s| format!("{r} | skipped {s}"))
                        .replace('\n', " ")
                        + "\n"
                }
                Err(e) => format!("err config: {e}\n"),
            });
        }
        DebugCmd::Haptic(event) => {
            let _ = reply.send(match &state.haptics {
                Some(h) => {
                    h.trigger(&event);
                    "ok\n".into()
                }
                None => "err no session bus\n".into(),
            });
        }
        DebugCmd::Layers => {
            let _ = reply.send(format!("ok {}\n", state.layers_dump()));
        }
        DebugCmd::Busy => {
            let reason = state.animating_reason(Instant::now()).unwrap_or("idle");
            let _ = reply.send(format!("ok {reason} [{}]\n", busy(state)));
        }
        DebugCmd::Workspaces => {
            let ui = match &state.ui {
                UiState::Home { .. } => "home",
                UiState::App { .. } => "app",
                UiState::Switcher { zoom, .. } if zoom.target > 0.5 => "overview",
                UiState::Switcher { .. } => "switcher",
                _ => "moving",
            };
            state.pull_switcher_view();
            let _ = reply.send(format!("ok {ui} {}\n", state.workspaces.describe()));
        }
        DebugCmd::Columns => {
            let front = crate::ui_state::desired_focus(&state.ui);
            // Columns a space apart; the windows stacked in one, a slash.
            let mut cols = String::new();
            for (t, r) in &state.columns {
                let (place, _) = state.workspaces.stack(*t);
                let sep = match (cols.is_empty(), place) {
                    (true, _) => "",
                    (false, 0) => " ",
                    (false, _) => "/",
                };
                let star = if Some(*t) == front { "*" } else { "" };
                let (x, y) = (r.x, r.y);
                cols += &format!("{sep}{star}{t}@{x:.0},{y:.0}+{:.0}x{:.0}", r.w, r.h);
            }
            let _ = reply.send(format!("ok {cols}\n"));
        }
        DebugCmd::Pip => {
            let _ = reply.send(format!("ok {}\n", state.pip_dump()));
        }
        DebugCmd::Home => {
            let _ = reply.send(format!("ok {}\n", state.home_dump()));
        }
        DebugCmd::Record(cmd) => match &mut state.record_requests {
            Some(queue) => queue.push((cmd, reply)),
            None => {
                let _ = reply.send("err record needs the drm backend\n".into());
            }
        },
        DebugCmd::Layout(n) => {
            let keyboard = state.keyboard.clone();
            let answer = keyboard.with_xkb_state(state, |mut ctx| {
                let names: Vec<String> = {
                    let xkb = ctx.xkb().lock().unwrap();
                    xkb.layouts()
                        .map(|l| xkb.layout_name(l).to_string())
                        .collect()
                };
                match n {
                    Some(n) if n as usize >= names.len() => return Err("err range\n".to_string()),
                    Some(n) => ctx.set_layout(smithay::input::keyboard::Layout(n)),
                    None => {}
                }
                let active = ctx.xkb().lock().unwrap().active_layout().0;
                Ok(format!("ok {active} {}\n", names.join("|")))
            });
            let _ = reply.send(answer.unwrap_or_else(|e| e));
        }
        DebugCmd::Keyboard(seen) => {
            let wanted = state.wants_keyboard();
            if seen == Some(wanted) {
                state.keyboard_waiters.push((wanted, reply));
            } else {
                let _ = reply.send(keyboard_reply(wanted));
            }
        }
        DebugCmd::Quit => {
            // Answer first: nothing drains the channel once the loop exits.
            let _ = reply.send("ok\n".into());
            tracing::info!("quit requested over ipc");
            state.running = false;
        }
        DebugCmd::Action(action) => {
            let drawer = matches!(action, sc_config::Action::Drawer(_));
            if drawer && state.rail_rect().is_none() {
                let _ = reply.send("err no room for a drawer: a window is fullscreen\n".into());
                return;
            }
            let shot = action == sc_config::Action::Screenshot;
            // `run_action` applies the lock policy itself.
            crate::keybinds::run_action(state, action);
            // Scripted shots skip the sparkle; it would be in the next capture.
            if shot {
                if let Some(p) = &mut state.screenshot_pending {
                    p.flash = false;
                }
            }
            let _ = reply.send("ok\n".into());
        }
        DebugCmd::Launch { app_id, new_window } => {
            if !state.app_catalog.contains_key(&app_id) {
                let _ = reply.send(format!("err unknown app {app_id}\n"));
                return;
            }
            // No icon to zoom from; use the centre.
            let (w, h) = state.output_size_f();
            let origin = crate::ui_state::ZoomOrigin::icon((w / 2.0, h / 2.0));
            let opening = state.opening_for(from);
            if new_window || !state.is_open(&app_id) {
                state.spawn_instance(&app_id, origin, opening);
            } else if state.comes_forward(&opening) {
                state.launch_or_raise(&app_id, origin);
            }
            state.needs_render = true;
            let _ = reply.send("ok\n".into());
        }
        DebugCmd::Focus(id) => {
            if !matches!(state.toplevels.get(id), Some(Some(_))) {
                let _ = reply.send(format!("err unknown window {id}\n"));
                return;
            }
            state.raise_toplevel_centered(id, true);
            state.needs_render = true;
            let _ = reply.send("ok\n".into());
        }
        DebugCmd::Go(workspace) => {
            let Some(row) = resolve_workspace(&state.workspaces.names(), &workspace) else {
                let _ = reply.send(format!("err unknown workspace {workspace}\n"));
                return;
            };
            state.workspace_go(row);
            let _ = reply.send("ok\n".into());
        }
        DebugCmd::Rename(name) => {
            let (_, current) = state.workspaces.layout();
            state.rename_workspace(current, &name);
            state.needs_render = true;
            let _ = reply.send("ok\n".into());
        }
        DebugCmd::Omnibar(None) => {
            state.close_omnibar();
            let _ = reply.send("ok\n".into());
        }
        DebugCmd::Omnibar(Some(mode)) => {
            state.omnibar.claim();
            // The toggles close a sheet already in the mode asked for.
            if !(state.omnibar.open && state.omnibar.model.mode() == mode) {
                match mode {
                    sc_omnibar::Mode::Notices => state.open_notices(),
                    mode => state.toggle_omnibar_in(mode),
                }
            }
            let _ = reply.send("ok\n".into());
        }
        DebugCmd::Windows => {
            let _ = reply.send(format!("ok {}\n", windows_dump(&state.omnibar_facts())));
        }
        DebugCmd::Sheet => {
            let _ = reply.send(format!("ok {}\n", sheet_dump(state.sheet_rows())));
        }
        DebugCmd::Token => {
            let token = state.token_for(state.opening_for(from));
            let _ = reply.send(format!("ok {token}\n"));
        }
        DebugCmd::Hosts => {
            let _ = reply.send(format!("ok {}\n", hosts_dump(&state.rex_hosts())));
        }
        DebugCmd::HostAdd(address) => {
            let _ = match state.rex_add_host(&address) {
                Ok(()) => reply.send("ok\n".into()),
                Err(why) => reply.send(format!("err {why}\n")),
            };
        }
        DebugCmd::HostForget(address) => {
            let _ = match state.rex_forget_host(&address) {
                Ok(()) => reply.send("ok\n".into()),
                Err(why) => reply.send(format!("err {why}\n")),
            };
        }
        DebugCmd::Web(None) => {
            let _ = reply.send(format!("ok {}\n", state.web_dump()));
        }
        DebugCmd::Web(Some((block, port))) => {
            let opening = state.opening_for(from);
            let _ = match state.open_web(&block, port, opening) {
                Ok(()) => reply.send("ok\n".into()),
                Err(why) => reply.send(format!("err {why}\n")),
            };
        }
        DebugCmd::Page(url) => {
            let opening = state.opening_of_page(from);
            if let Err(why) = state.rex_page(&url, Some(reply.clone()), opening) {
                let _ = reply.send(format!("err {why}\n"));
            }
        }
        DebugCmd::File(path) => {
            let opening = state.opening_for(from);
            if let Err(why) = state.rex_file(&path, None, Some(reply.clone()), opening) {
                let _ = reply.send(format!("err {why}\n"));
            }
        }
        DebugCmd::Foot => {
            let _ = reply.send(format!("ok {}\n", state.foot_dump()));
        }
        DebugCmd::Screenshot(path) => {
            // A capture the user has coming is theirs: it serves this too.
            state
                .screenshot_pending
                .get_or_insert(crate::screenshot::Pending::file());
            state.file_shot = Some(crate::screenshot::FileShot {
                path,
                reply,
                deadline: Instant::now() + std::time::Duration::from_secs(2),
            });
            state.needs_render = true;
        }
        DebugCmd::Settle { timeout_ms } => {
            if idle(state) {
                let _ = reply.send("ok\n".into());
            } else {
                let deadline = Instant::now() + std::time::Duration::from_millis(timeout_ms as u64);
                state.pending_settle = Some((reply, deadline));
            }
        }
    }
}

fn keyboard_reply(wanted: bool) -> Reply {
    format!("ok {}\n", if wanted { "up" } else { "down" })
}

/// Answers the keyboards waiting for the shell to want another state.
fn tell_keyboard(state: &mut State) {
    if state.keyboard_waiters.is_empty() {
        return;
    }
    let wanted = state.wants_keyboard();
    state.keyboard_waiters.retain(|(seen, reply)| {
        if *seen != wanted {
            let _ = reply.send(keyboard_reply(wanted));
        }
        *seen == wanted
    });
}

fn advance_gesture(state: &mut State) {
    let mut g = state.active_gesture.take().expect("advance with gesture");
    // Locked mid-swipe: abandon it. A finger's goes on, to the lock surface.
    if !g.touch && state.session_lock.is_locked() {
        let _ = g.reply.send("ok locked\n".into());
        return;
    }
    // The press tick emits no motion and restarts the clock. A motion here,
    // right after the press stamped `last_motion`, reads as tens of screens per
    // second, and on a slow output the phantom speed survives to the release as
    // a flick.
    if !g.started {
        if g.touch {
            for (slot, x, y) in g.touches(g.from) {
                crate::touch::down(state, x, y, slot, InputTime::now());
            }
            crate::touch::frame(state);
        } else {
            input_common::on_motion(state, g.from.0, g.from.1);
            input_common::on_press(state);
        }
        g.started = true;
        g.start = Instant::now();
        state.active_gesture = Some(g);
        return;
    }

    let elapsed = g.start.elapsed().as_millis() as f32 - g.hold_ms as f32;
    // A finger at rest sends nothing.
    if elapsed < 0.0 {
        state.active_gesture = Some(g);
        return;
    }
    let t = swipe_t(elapsed, g.dur_ms);
    let (px, py) = sc_anim::lerp_point(g.from, g.to, t);
    if g.touch {
        for (slot, x, y) in g.touches((px, py)) {
            crate::touch::motion(state, x, y, slot, InputTime::now());
        }
        crate::touch::frame(state);
    } else {
        input_common::on_motion(state, px, py);
    }

    if t >= 1.0 {
        if g.touch {
            for (slot, ..) in g.touches(g.to) {
                crate::touch::up(state, slot, InputTime::now());
            }
            crate::touch::frame(state);
        } else {
            input_common::on_release(state);
        }
        let _ = g.reply.send("ok\n".into());
    } else {
        state.active_gesture = Some(g);
    }
}

fn advance_touch(state: &mut State) {
    let t = state.active_touch.take().expect("advance with touch");
    if Instant::now() < t.release_at {
        state.active_touch = Some(t);
        return;
    }
    let time = InputTime::now();
    crate::touch::up(state, t.slot, time);
    crate::touch::frame(state);
    let _ = t.reply.send("ok\n".into());
}

fn advance_key(state: &mut State) {
    let key = state.active_key.take().expect("advance with key");
    if Instant::now() < key.release_at {
        state.active_key = Some(key);
        return;
    }
    crate::keybinds::on_key_event(
        state,
        key.keycode,
        smithay::backend::input::KeyState::Released,
        InputTime::now(),
    );
    let _ = key.reply.send("ok\n".into());
}

fn check_settle(state: &mut State) {
    let (reply, deadline) = state.pending_settle.take().expect("settle pending");
    if idle(state) {
        let _ = reply.send("ok\n".into());
    } else if Instant::now() >= deadline {
        let _ = reply.send(format!("err timeout: {}\n", busy(state)));
    } else {
        state.pending_settle = Some((reply, deadline));
    }
}

/// A capture that never came: nothing drew, or the readback failed.
fn check_shot(state: &mut State) {
    if state
        .file_shot
        .as_ref()
        .is_some_and(|shot| Instant::now() >= shot.deadline)
    {
        if state.screenshot_pending.is_some_and(|pending| pending.file) {
            state.screenshot_pending = None;
        }
        if let Some(shot) = state.file_shot.take() {
            let _ = shot.reply.send("err no frame captured\n".into());
        }
    }
}

/// `go`'s argument: a workspace's name, else its number from 1. The name
/// first, or one called `2024` couldn't be gone to.
pub fn resolve_workspace(names: &[String], word: &str) -> Option<usize> {
    let word = word.trim();
    let named = names
        .iter()
        .position(|name| !name.is_empty() && name.eq_ignore_ascii_case(word));
    named.or_else(|| {
        let n = word.parse::<usize>().ok()?;
        (1..=names.len()).contains(&n).then(|| n - 1)
    })
}

/// One record per window, in the omnibar's order: `ID WORKSPACE APP TITLE`,
/// the workspace by its number, `*` on the focused window.
pub fn windows_dump(facts: &sc_omnibar::Facts) -> String {
    let windows: Vec<String> = facts
        .windows
        .iter()
        .map(|w| {
            let star = if facts.focused == Some(w.id) { "*" } else { "" };
            // Neither may split the record, nor the app id its columns.
            let title = w.title.replace(['\n', '\r'], " ").replace('|', "/");
            let app = w.app_id.replace(char::is_whitespace, "_").replace('|', "/");
            format!("{star}{} {} {app} {title}", w.id, w.workspace + 1)
        })
        .collect();
    windows.join(" | ")
}

/// A row on the sheet, or the sheet itself, for [`sheet_dump`].
pub struct SheetRow {
    pub rect: sc_layout::Rect,
    pub on: bool,
    /// The row's kind; the sheet's mode.
    pub kind: &'static str,
    /// The row's name; the field's text.
    pub name: String,
}

/// The sheet first, as `MODE X,Y+WxH FIELD`, then a record per row on it,
/// `X,Y+WxH KIND NAME`: physical px, `*` on the selected row. `closed`
/// when there is no sheet.
pub fn sheet_dump(rows: Option<Vec<SheetRow>>) -> String {
    let Some(rows) = rows else {
        return "closed".to_string();
    };
    let records: Vec<String> = rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let r = row.rect;
            let rect = format!("{:.0},{:.0}+{:.0}x{:.0}", r.x, r.y, r.w, r.h);
            let name = row.name.replace(['\n', '\r'], " ").replace('|', "/");
            let star = if row.on { "*" } else { "" };
            if i == 0 {
                format!("{} {rect} {name}", row.kind).trim_end().to_string()
            } else {
                format!("{star}{rect} {} {name}", row.kind)
            }
        })
        .collect();
    records.join(" | ")
}

/// One record per server, `LABEL KEY SOURCE STATE`, split by ` | `.
pub fn hosts_dump(hosts: &[sc_omnibar::Host]) -> String {
    use sc_omnibar::{HostSource, Reach};
    let hosts: Vec<String> = hosts
        .iter()
        .map(|h| {
            let source = match &h.source {
                HostSource::Here => "here",
                HostSource::Tailnet => "tailnet",
                HostSource::Listed(None) => "listed",
                HostSource::Listed(Some(declared)) => declared,
            };
            let state = match &h.reach {
                Reach::Answering => "answering".to_string(),
                Reach::Asking => "asking".to_string(),
                Reach::Silent => "silent".to_string(),
                Reach::NoServer => "no-server".to_string(),
                Reach::Refused(why) => format!("refused {}", why.replace(['\n', '|'], " ")),
            };
            format!("{} {} {source} {state}", h.label, h.key)
        })
        .collect();
    hosts.join(" | ")
}

/// What keeps [`idle`] false, for a `settle` that timed out: a frame loop
/// pinned on with nothing moving is otherwise found by guessing.
fn busy(state: &State) -> String {
    let mut why = Vec::new();
    if state.ui.needs_animation() {
        why.push("ui".to_string());
    }
    // `needs_animation` can't see the grid springs on `State`.
    for (app, (x, y)) in &state.grid_anim {
        if !x.is_settled() || !y.is_settled() {
            why.push(format!(
                "grid {app} {:.1},{:.1}->{:.1},{:.1}",
                x.value, y.value, x.target, y.target
            ));
        }
    }
    let flags = [
        // Mid-dip screenshots are black.
        (state.orientation_settle.is_pending(), "orientation"),
        (state.rotation_fade.is_active(), "rotation-fade"),
        (!state.column_scroll.is_settled(), "columns"),
        (state.active_gesture.is_some(), "gesture"),
        (state.active_key.is_some(), "key"),
        (state.active_touch.is_some(), "touch"),
        (state.pointer_down, "pointer-down"),
    ];
    why.extend(flags.iter().filter(|f| f.0).map(|f| f.1.to_string()));
    why.join("; ")
}

/// Safe to screenshot.
fn idle(state: &State) -> bool {
    busy(state).is_empty()
}

/// Clamped to `[0,1]`; zero duration is `1.0`.
pub fn swipe_t(elapsed_ms: f32, dur_ms: u32) -> f32 {
    if dur_ms == 0 {
        return 1.0;
    }
    (elapsed_ms / dur_ms as f32).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 1224.0;
    const H: f32 = 2700.0;

    fn p(line: &str) -> Result<DebugCmd, String> {
        parse_line(line, W, H)
    }

    #[test]
    fn idle_connection_does_not_block_another_client() {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::{UnixListener, UnixStream};
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ipc.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let (immediate, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || reader_loop(listener, tx, immediate, W, H));
        let _idle = UnixStream::connect(&path).unwrap();
        let mut client = UnixStream::connect(&path).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        writeln!(client, "busy").unwrap();
        let Job { cmd, reply, .. } = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(cmd, DebugCmd::Busy);
        reply.send("ok idle\n".into()).unwrap();
        let mut line = String::new();
        BufReader::new(client).read_line(&mut line).unwrap();
        assert_eq!(line, "ok idle\n");
    }

    #[test]
    fn shell_queries_are_accepted_while_another_command_waits() {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::{UnixListener, UnixStream};
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ipc.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let (immediate, fast_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || reader_loop(listener, tx, immediate, W, H));
        let mut slow = UnixStream::connect(&path).unwrap();
        writeln!(slow, "settle 10000").unwrap();
        let _pending = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let mut fast = UnixStream::connect(&path).unwrap();
        fast.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        writeln!(fast, "layout").unwrap();
        let Job { cmd, reply, .. } = fast_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(cmd, DebugCmd::Layout(None));
        reply.send("ok 0 us\n".into()).unwrap();
        let mut line = String::new();
        BufReader::new(fast).read_line(&mut line).unwrap();
        assert_eq!(line, "ok 0 us\n");
    }

    #[test]
    fn everything_the_command_line_can_send_parses() {
        use sc_cli::commands::{COMMANDS, OMNIBAR_MODES, ORIENTATIONS};
        let lines = COMMANDS
            .iter()
            .flat_map(|c| c.examples.iter().map(|l| l.to_string()))
            .chain(sc_config::ACTIONS.iter().map(|a| format!("run {}", a.name)))
            .chain(ORIENTATIONS.iter().map(|o| format!("orientation {o}")))
            .chain(OMNIBAR_MODES.iter().map(|m| format!("omnibar {m}")));
        for line in lines {
            assert!(p(&line).is_ok(), "{line}");
        }
        for c in COMMANDS {
            assert!(c
                .examples
                .iter()
                .all(|l| l.split(' ').next() == Some(c.name)));
        }
    }

    #[test]
    fn the_omnibars_verbs_parse() {
        assert_eq!(p("open org.gnome.Maps new"), p("launch org.gnome.Maps new"));
        assert_eq!(p("run home"), p("action home"));
        assert_eq!(p("focus 3"), Ok(DebugCmd::Focus(3)));
        assert!(p("focus maps").is_err());
        assert_eq!(
            p("go  mail and  chat"),
            Ok(DebugCmd::Go("mail and chat".into()))
        );
        assert!(p("go").is_err());
        assert_eq!(p("rename"), Ok(DebugCmd::Rename(String::new())));
        assert_eq!(p("hosts"), Ok(DebugCmd::Hosts));
        assert_eq!(
            p("host-add fox.x.ts.net:7297"),
            Ok(DebugCmd::HostAdd("fox.x.ts.net:7297".into()))
        );
        assert_eq!(p("host-forget fox"), Ok(DebugCmd::HostForget("fox".into())));
        assert!(p("host-add").is_err());
        assert_eq!(p("rename mail"), Ok(DebugCmd::Rename("mail".into())));
        assert_eq!(
            p("omnibar"),
            Ok(DebugCmd::Omnibar(Some(sc_omnibar::Mode::Launch)))
        );
        assert_eq!(p("omnibar close"), Ok(DebugCmd::Omnibar(None)));
        assert_eq!(p("keyboard"), Ok(DebugCmd::Keyboard(None)));
        assert_eq!(p("keyboard up"), Ok(DebugCmd::Keyboard(Some(true))));
        assert_eq!(p("keyboard down"), Ok(DebugCmd::Keyboard(Some(false))));
        assert!(p("keyboard sideways").is_err());
        assert!(p("omnibar sideways").is_err());
        assert_eq!(
            p("screenshot"),
            Ok(DebugCmd::Action(sc_config::Action::Screenshot))
        );
        assert_eq!(
            p("screenshot /tmp/a.png"),
            Ok(DebugCmd::Screenshot("/tmp/a.png".into()))
        );
    }

    #[test]
    fn a_workspace_goes_by_name_then_number() {
        let names = ["2".to_string(), "Mail".to_string(), "".to_string()];
        assert_eq!(resolve_workspace(&names, "1"), Some(0));
        assert_eq!(resolve_workspace(&names, "2"), Some(0));
        assert_eq!(resolve_workspace(&names, "3"), Some(2));
        assert_eq!(resolve_workspace(&names, "0"), None);
        assert_eq!(resolve_workspace(&names, "4"), None);
        assert_eq!(resolve_workspace(&names, "mail"), Some(1));
        assert_eq!(resolve_workspace(&names, "chat"), None);
        assert_eq!(resolve_workspace(&names, ""), None);
    }

    #[test]
    fn windows_are_listed_as_the_omnibar_has_them() {
        let window = |id, workspace, title: &str| sc_omnibar::Window {
            id,
            title: title.to_string(),
            app_id: "foot".to_string(),
            workspace,
            column: 0,
            width: 1.0,
        };
        let facts = sc_omnibar::Facts {
            windows: vec![window(0, 0, "a | b |"), window(4, 1, "zsh")],
            focused: Some(4),
            ..Default::default()
        };
        assert_eq!(windows_dump(&facts), "0 1 foot a / b / | *4 2 foot zsh");
        assert_eq!(windows_dump(&sc_omnibar::Facts::default()), "");
    }

    #[test]
    fn the_sheet_is_listed_with_where_each_row_is() {
        let row = |y, on, kind, name: &str| SheetRow {
            rect: sc_layout::Rect {
                x: 0.0,
                y,
                w: 720.0,
                h: 88.0,
            },
            on,
            kind,
            name: name.to_string(),
        };
        let rows = vec![
            row(0.0, false, "launch", "re"),
            row(106.0, true, "app", "red"),
            row(194.0, false, "window", "a | b"),
        ];
        assert_eq!(
            sheet_dump(Some(rows)),
            "launch 0,0+720x88 re | *0,106+720x88 app red | 0,194+720x88 window a / b"
        );
        assert_eq!(
            sheet_dump(Some(vec![row(0.0, false, "launch", "")])),
            "launch 0,0+720x88"
        );
        assert_eq!(sheet_dump(None), "closed");
    }

    #[test]
    fn swipe_t_progresses_and_clamps() {
        assert_eq!(swipe_t(0.0, 200), 0.0);
        assert_eq!(swipe_t(100.0, 200), 0.5);
        assert_eq!(swipe_t(200.0, 200), 1.0);
        assert_eq!(swipe_t(999.0, 200), 1.0);
        assert_eq!(swipe_t(50.0, 0), 1.0);
    }

    #[test]
    fn parses_down() {
        assert_eq!(p("down 10 20"), Ok(DebugCmd::Down(10.0, 20.0)));
    }

    #[test]
    fn parses_drag_with_and_without_position() {
        assert_eq!(
            p("drag foo"),
            Ok(DebugCmd::Drag {
                app_id: "foo".into(),
                at: None
            })
        );
        assert_eq!(
            p("drag foo 10 20"),
            Ok(DebugCmd::Drag {
                app_id: "foo".into(),
                at: Some((10.0, 20.0))
            })
        );
        assert_eq!(p("drag"), Err("parse: missing app id".into()));
        assert_eq!(p("drag foo 10"), Err("parse: missing arg".into()));
        assert_eq!(p("drag foo 1 2 3"), Err("parse: trailing tokens".into()));
        assert_eq!(p("drag foo 10 99999"), Err("range".into()));
    }

    #[test]
    fn parses_move_up_tap() {
        assert_eq!(p("move 5 6"), Ok(DebugCmd::Move(5.0, 6.0)));
        assert_eq!(p("up"), Ok(DebugCmd::Up));
        // `tap` is `touch`: a client-routed contact, not a funnel-only press.
        assert_eq!(p("tap 100 200"), Ok(DebugCmd::Touch(100.0, 200.0)));
    }

    #[test]
    fn parses_swipe_with_and_without_duration() {
        assert_eq!(
            p("swipe 1 2 3 4 500"),
            Ok(DebugCmd::Swipe {
                from: (1.0, 2.0),
                to: (3.0, 4.0),
                dur_ms: 500,
                hold_ms: 0,
                touch: false,
                fingers: 1
            })
        );
        assert_eq!(
            p("swipe 1 2 3 4"),
            Ok(DebugCmd::Swipe {
                from: (1.0, 2.0),
                to: (3.0, 4.0),
                dur_ms: 200,
                hold_ms: 0,
                touch: false,
                fingers: 1
            })
        );
    }

    #[test]
    fn parses_tswipe_as_touch_swipe() {
        assert_eq!(
            p("tswipe 1 2 3 4 300"),
            Ok(DebugCmd::Swipe {
                from: (1.0, 2.0),
                to: (3.0, 4.0),
                dur_ms: 300,
                hold_ms: 0,
                touch: true,
                fingers: 1
            })
        );
        assert_eq!(
            p("tswipe 1 2 3 4 300 600"),
            Ok(DebugCmd::Swipe {
                from: (1.0, 2.0),
                to: (3.0, 4.0),
                dur_ms: 300,
                hold_ms: 600,
                touch: true,
                fingers: 1
            })
        );
    }

    #[test]
    fn only_tswipe_takes_a_number_of_fingers() {
        assert_eq!(
            p("tswipe 1 2 3 4 300 0 3"),
            Ok(DebugCmd::Swipe {
                from: (1.0, 2.0),
                to: (3.0, 4.0),
                dur_ms: 300,
                hold_ms: 0,
                touch: true,
                fingers: 3
            })
        );
        assert_eq!(p("tswipe 1 2 3 4 300 0 0"), Err("range".to_string()));
        assert_eq!(p("tswipe 1 2 3 4 300 0 6"), Err("range".to_string()));
        assert!(p("swipe 1 2 3 4 300 0 3").is_err());
    }

    #[test]
    fn parses_touch() {
        assert_eq!(p("touch 10 20"), Ok(DebugCmd::Touch(10.0, 20.0)));
        assert!(p("touch 10").is_err());
        assert!(p("touch -1 20").is_err());
        assert!(p("touch 10 20 30").is_err());
    }

    #[test]
    fn parses_held_key_verbs() {
        assert_eq!(
            p("keydown Super_L").unwrap(),
            DebugCmd::KeyHold {
                name: "Super_L".into(),
                down: true
            }
        );
        assert_eq!(
            p("keyup Super_L").unwrap(),
            DebugCmd::KeyHold {
                name: "Super_L".into(),
                down: false
            }
        );
        assert!(p("keydown").is_err());
        assert!(p("keyup Super_L extra").is_err());
    }

    #[test]
    fn parses_web_with_a_block_a_port_or_neither() {
        assert_eq!(
            p("page example.com"),
            Ok(DebugCmd::Page("example.com".into()))
        );
        assert!(p("page").is_err());
        assert!(p("page example.com again").is_err());
        assert_eq!(p("file /a  b"), Ok(DebugCmd::File("/a  b".into())));
        assert!(p("file a").is_err());
        assert_eq!(p("web"), Ok(DebugCmd::Web(None)));
        assert_eq!(
            p("web block:01a2"),
            Ok(DebugCmd::Web(Some(("block:01a2".into(), None))))
        );
        assert_eq!(
            p("web block:01a2 8000"),
            Ok(DebugCmd::Web(Some(("block:01a2".into(), Some(8000)))))
        );
        assert!(p("web block:01a2 0").is_err());
        assert!(p("web block:01a2 http").is_err());
        assert!(p("web block:01a2 8000 extra").is_err());
    }

    #[test]
    fn parses_key_with_and_without_hold() {
        assert_eq!(
            p("key XF86PowerOff"),
            Ok(DebugCmd::Key {
                name: "XF86PowerOff".into(),
                hold_ms: 0
            })
        );
        assert_eq!(
            p("key XF86PowerOff 600"),
            Ok(DebugCmd::Key {
                name: "XF86PowerOff".into(),
                hold_ms: 600
            })
        );
        assert!(p("key").is_err());
        assert!(p("key A 600 extra").is_err());
    }

    #[test]
    fn parses_settle_with_and_without_timeout() {
        assert_eq!(p("settle 1000"), Ok(DebugCmd::Settle { timeout_ms: 1000 }));
        assert_eq!(p("settle"), Ok(DebugCmd::Settle { timeout_ms: 2000 }));
    }

    #[test]
    fn parses_launch() {
        assert_eq!(
            p("launch org.gnome.Maps"),
            Ok(DebugCmd::Launch {
                app_id: "org.gnome.Maps".into(),
                new_window: false,
            })
        );
        assert_eq!(
            p("launch foot new"),
            Ok(DebugCmd::Launch {
                app_id: "foot".into(),
                new_window: true,
            })
        );
        assert!(p("launch").is_err());
        assert!(p("launch foot copy").is_err());
    }

    #[test]
    fn parses_action() {
        assert_eq!(
            p("action screenshot"),
            Ok(DebugCmd::Action(sc_config::Action::Screenshot))
        );
        assert!(p("action").is_err());
        assert!(p("action nope").is_err());
        assert!(p("action command").is_err());
    }

    #[test]
    fn parses_layers() {
        assert_eq!(p("layers"), Ok(DebugCmd::Layers));
        assert_eq!(p("layout"), Ok(DebugCmd::Layout(None)));
        assert_eq!(p("layout 1"), Ok(DebugCmd::Layout(Some(1))));
        assert_eq!(
            p("record start /tmp/a.h264"),
            Ok(DebugCmd::Record(Some(("/tmp/a.h264".into(), 1.0))))
        );
        assert_eq!(
            p("record start /tmp/a.h264 0.5"),
            Ok(DebugCmd::Record(Some(("/tmp/a.h264".into(), 0.5))))
        );
        assert_eq!(p("record stop"), Ok(DebugCmd::Record(None)));
        assert!(p("record").is_err());
        assert!(p("record start").is_err());
        assert!(p("record start a half").is_err());
        assert!(p("record stop now").is_err());
        assert!(p("layout x").is_err());
        assert_eq!(p("home"), Ok(DebugCmd::Home));
        assert!(p("home now").is_err());
        assert!(p("layers all").is_err());
    }

    #[test]
    fn parses_quit() {
        assert_eq!(p("quit"), Ok(DebugCmd::Quit));
        assert!(p("quit now").is_err());
    }

    #[test]
    fn parses_reload() {
        assert_eq!(p("reload"), Ok(DebugCmd::Reload));
        assert_eq!(p("haptic"), Ok(DebugCmd::Haptic("button-pressed".into())));
        assert_eq!(
            p("haptic window-close"),
            Ok(DebugCmd::Haptic("window-close".into()))
        );
        assert_eq!(p("rotation"), Ok(DebugCmd::Rotation(None)));
        assert_eq!(p("rotation enable"), Ok(DebugCmd::Rotation(Some(true))));
        assert_eq!(p("rotation off"), Ok(DebugCmd::Rotation(Some(false))));
        assert!(p("rotation sideways").is_err());
        assert_eq!(p("render-scale"), Ok(DebugCmd::RenderScale(None)));
        assert_eq!(
            p("render-scale auto"),
            Ok(DebugCmd::RenderScale(Some(None)))
        );
        assert_eq!(
            p("render-scale 1.2"),
            Ok(DebugCmd::RenderScale(Some(Some(1.2))))
        );
        assert!(p("render-scale 0.5").is_err());
        assert!(p("render-scale big").is_err());
        assert!(p("reload now").is_err());
    }

    #[test]
    fn coord_bounds_are_inclusive() {
        assert_eq!(p("down 0 0"), Ok(DebugCmd::Down(0.0, 0.0)));
        assert_eq!(p("down 1224 2700"), Ok(DebugCmd::Down(1224.0, 2700.0)));
    }

    #[test]
    fn out_of_range_coords_rejected() {
        assert_eq!(p("down -1 0"), Err("range".into()));
        assert_eq!(p("down 1225 0"), Err("range".into()));
        assert_eq!(p("down 0 2701"), Err("range".into()));
        assert!(p("swipe 0 0 9999 0").is_err());
    }

    #[test]
    fn bad_input_rejected() {
        assert!(p("").unwrap_err().starts_with("parse"));
        assert!(p("wobble 1 2").unwrap_err().starts_with("parse"));
        assert!(p("down 1").unwrap_err().starts_with("parse"));
        assert!(p("down x y").unwrap_err().starts_with("parse"));
        assert!(p("up extra").unwrap_err().starts_with("parse"));
    }
}
