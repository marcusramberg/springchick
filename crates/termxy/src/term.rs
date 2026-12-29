//! One thread per block. It owns the block's terminal, which can't move
//! between threads, parses its output and hands over what is to be drawn.

use std::sync::Arc;
use std::time::{Duration, Instant};

use calloop::channel::Sender;
use crossbeam_channel::{Receiver, Sender as ChannelSender, bounded, unbounded};
use libghostty_vt::color::{Palette, PaletteIndex, Rgb};
use libghostty_vt::effect::{
    ClipboardLocation, ClipboardWrite, ClipboardWriteError, DesktopNotification, OnClipboardWrite,
    OnDesktopNotification, OnRenderHold, OnTitleChanged, Replied,
};
use libghostty_vt::fmt::Formatter;
use libghostty_vt::key::Mods;
use libghostty_vt::mode::Mode;
use libghostty_vt::mouse;
use libghostty_vt::point::{Coordinate, Point};
use libghostty_vt::screen::{CellWide, Screen};
use libghostty_vt::selection::Selection;
use libghostty_vt::selection::gesture::{
    Autoscroll, AutoscrollTickEvent, DragEvent, Geometry, Gesture, PressEvent, ReleaseEvent,
};
use libghostty_vt::terminal::{CompressionMode, CompressionResult, ScrollViewport};
use libghostty_vt::{Error, Terminal};
use sc_rex::term::{Item, Splitter};
use sc_rex::term_sock::REOPEN;
use serde_json::Value;

use crate::capture::Capture;
use crate::config::CopyOnSelect;
use crate::event::{Clipboard, Event, Why};
use crate::frame::{Frame, Pixels};
use crate::hints::{Hints, Paragraph, Place, Settings, Shown};
use crate::rex::Missing;
use crate::server::{Request, Size, TEXT_CHUNK};
use crate::{links, snapshot};

/// The most a program can keep its last frame on screen for.
const HOLD: Duration = Duration::from_secs(1);
const AUTOSCROLL: Duration = Duration::from_millis(40);
/// Quiet for this long, the scrollback is compressed.
const IDLE: Duration = Duration::from_secs(1);
/// The longest parsing goes on before a waiting frame is handed over.
const SLICE: Duration = Duration::from_millis(5);
const CLIPBOARD_BYTES: usize = 8 * 1024 * 1024;
const DOUBLE_CLICK: Duration = Duration::from_millis(500);

/// The block's stream, in order.
pub enum Piece {
    /// A new stream opens, with this nonce, and starts with a snapshot.
    Start(u64),
    Chunk(Vec<u8>),
    /// Nothing draws the block: this is what its window shows.
    Missing {
        size: Size,
        theme: Value,
        missing: Missing,
    },
    /// Runs once everything before it has been parsed.
    Then(Box<dyn FnOnce() + Send>),
}

/// In device pixels, as the window is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub width: u32,
    pub height: u32,
    pub cell: (u32, u32),
    pub left: u32,
    pub top: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Pointer {
    pub x: f64,
    pub y: f64,
    pub mods: Mods,
    pub time: Duration,
}

pub enum Command {
    /// The last frame was drawn: send the next once something changes.
    Want,
    View(View),
    Button {
        button: mouse::Button,
        pressed: bool,
        at: Pointer,
    },
    Motion(Pointer),
    /// Lines down, or up when negative, with the pointer's place.
    Wheel(i32, Pointer),
    /// Moves the view only, whatever the program asked for.
    Scroll(Scroll),
    /// A selection starts where a finger was held.
    LongPress(Pointer),
    /// A key was pressed that goes to the program.
    Typed,
    Copy(Clipboard),
    Paste(String),
    /// Look for what can be picked on the screen, and hold it still.
    Hints(Arc<Settings>, Hints),
    HintsDone,
}

#[derive(Clone, Copy, Debug)]
pub enum Scroll {
    Top,
    Bottom,
    Lines(i32),
    Pages(i32),
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub copy_on_select: CopyOnSelect,
    pub scrollback: Option<usize>,
}

pub struct Handle {
    pub pieces: ChannelSender<Piece>,
    pub commands: ChannelSender<Command>,
}

pub fn spawn(
    block: String,
    options: Options,
    events: Sender<Event>,
    requests: Sender<Request>,
) -> std::io::Result<Handle> {
    // Each holds up to 64 KiB.
    let (pieces, pieces_rx) = bounded(16);
    let (commands, commands_rx) = unbounded();
    std::thread::Builder::new()
        .name("block".into())
        .spawn(move || {
            let mut block = Block {
                id: block,
                options,
                events,
                requests,
                splitter: Splitter::new(0),
                saved: Some(Vec::new()),
                terminal: None,
                view: View::default(),
                want: false,
                dirty: false,
                shape: mouse::Shape::Text,
                pointer: None,
                buttons: 0,
                selecting: false,
                link: None,
                opened: None,
                hints: None,
                still: false,
                compressing: false,
                failed: false,
                tools: match Tools::new() {
                    Ok(tools) => tools,
                    Err(e) => return eprintln!("termxy: {e}"),
                },
            };
            block.run(&pieces_rx, &commands_rx);
        })?;
    Ok(Handle { pieces, commands })
}

struct Tools {
    encoder: mouse::Encoder<'static>,
    event: mouse::Event<'static>,
    gesture: Gesture<'static>,
    press: PressEvent<'static>,
    drag: DragEvent<'static>,
    release: ReleaseEvent<'static>,
    tick: AutoscrollTickEvent<'static>,
}

impl Tools {
    fn new() -> Result<Tools, Error> {
        Ok(Tools {
            encoder: mouse::Encoder::new()?,
            event: mouse::Event::new()?,
            gesture: Gesture::new()?,
            press: PressEvent::new()?,
            drag: DragEvent::new()?,
            release: ReleaseEvent::new()?,
            tick: AutoscrollTickEvent::new()?,
        })
    }
}

/// A link under the pressed button. It opens on release, unless dragged from.
struct HeldLink {
    uri: String,
    at: Pointer,
    /// The program wants the mouse, but hasn't been told of this press.
    withheld: bool,
}

struct Block {
    id: String,
    options: Options,
    events: Sender<Event>,
    requests: Sender<Request>,
    splitter: Splitter,
    /// The snapshot so far, until it is whole.
    saved: Option<Vec<u8>>,
    /// The last screen stays while a new snapshot comes in.
    terminal: Option<Terminal<'static>>,
    view: View,
    want: bool,
    dirty: bool,
    shape: mouse::Shape,
    pointer: Option<Pointer>,
    /// Mouse buttons held that the program was told of.
    buttons: u32,
    selecting: bool,
    link: Option<HeldLink>,
    /// When a click last opened a link.
    opened: Option<Duration>,
    hints: Option<(Arc<Settings>, Hints)>,
    /// Hints are on show, so the screen under them stays.
    still: bool,
    compressing: bool,
    failed: bool,
    tools: Tools,
}

/// What the terminal calls back into while it parses.
struct Host {
    block: String,
    events: Sender<Event>,
    /// Out only while the main loop updates it.
    capture: Option<Capture>,
    held: Option<Instant>,
}

impl Host {
    fn tell_title(&self, terminal: &Terminal) {
        let title = terminal.title().unwrap_or_default();
        let title = String::from_utf8_lossy(title);
        let _ = self.events.send(Event::Title {
            block: self.block.clone(),
            title: title.chars().filter(|c| !c.is_control()).collect(),
        });
    }
}

impl OnRenderHold for Host {
    fn on_render_hold(&mut self, terminal: &Terminal<'_>, held: bool) {
        self.held = held.then(Instant::now);
        if held && let Some(capture) = &mut self.capture {
            let _ = capture.update(terminal);
        }
    }
}

impl OnTitleChanged for Host {
    fn on_title_changed(&mut self, terminal: &Terminal<'_>) {
        self.tell_title(terminal);
    }
}

impl OnClipboardWrite for Host {
    fn on_clipboard_write<'t>(
        &mut self,
        _: &'t Terminal<'_>,
        write: ClipboardWrite<'t>,
    ) -> Replied {
        let text = write
            .contents()
            .find(|c| c.mime.starts_with(b"text/plain"))
            .and_then(|c| std::str::from_utf8(c.data).ok())
            .map(str::to_owned);
        let to = match write.location() {
            ClipboardLocation::Standard => Clipboard::Standard,
            _ => Clipboard::Primary,
        };
        let result = match text {
            Some(text) => {
                let _ = self.events.send(Event::Copy { text, to });
                Ok(())
            }
            None => Err(ClipboardWriteError::Unsupported),
        };
        write.reply(result).finish()
    }
}

impl OnDesktopNotification for Host {
    fn on_desktop_notification<'t>(
        &mut self,
        _: &'t Terminal<'_>,
        notification: DesktopNotification<'t>,
    ) {
        let clean = |s: &[u8]| -> String {
            let s = String::from_utf8_lossy(s);
            s.chars().filter(|c| !c.is_control()).take(1000).collect()
        };
        let _ = self.events.send(Event::Notify {
            block: self.block.clone(),
            title: clean(notification.title()),
            body: clean(notification.body()),
        });
    }
}

impl Block {
    fn run(&mut self, pieces: &Receiver<Piece>, commands: &Receiver<Command>) {
        loop {
            let wait = self.wait();
            let wait = match wait {
                Some(wait) => crossbeam_channel::after(wait),
                None => crossbeam_channel::never(),
            };
            crossbeam_channel::select! {
                recv(commands) -> command => match command {
                    Ok(command) => self.on_command(command),
                    Err(_) => return,
                },
                recv(pieces) -> piece => match piece {
                    Ok(piece) => {
                        self.on_piece(piece);
                        let started = Instant::now();
                        while started.elapsed() < SLICE && commands.is_empty() {
                            let Ok(piece) = pieces.try_recv() else { break };
                            self.on_piece(piece);
                        }
                    }
                    // The window is closing: its commands end too.
                    Err(_) => return,
                },
                recv(wait) -> _ => self.on_idle(),
            }
            for command in commands.try_iter() {
                self.on_command(command);
            }
            self.hand_over();
        }
    }

    fn wait(&mut self) -> Option<Duration> {
        let held = self.host().and_then(|h| h.held);
        if let Some(since) = held {
            return Some(HOLD.saturating_sub(since.elapsed()));
        }
        if self.selecting && self.autoscroll() != Autoscroll::None {
            return Some(AUTOSCROLL);
        }
        self.compressing.then_some(IDLE)
    }

    fn host(&mut self) -> Option<&mut Host> {
        self.terminal.as_mut()?.effect_handler_mut().ok()
    }

    fn autoscroll(&self) -> Autoscroll {
        self.terminal
            .as_ref()
            .and_then(|t| self.tools.gesture.autoscroll(t).ok())
            .unwrap_or(Autoscroll::None)
    }

    fn on_idle(&mut self) {
        let overdue = self
            .host()
            .is_some_and(|h| h.held.is_some_and(|since| since.elapsed() >= HOLD));
        if overdue {
            if let Some(host) = self.host() {
                host.held = None;
            }
            if let Some(t) = &mut self.terminal {
                let _ = t.set_mode(Mode::SYNC_OUTPUT, false);
            }
            self.dirty = true;
        } else if self.selecting && self.autoscroll() != Autoscroll::None {
            self.autoscroll_tick();
        } else if self.compressing
            && let Some(t) = &mut self.terminal
        {
            self.compressing = !matches!(
                t.compress(CompressionMode::Full),
                Ok(CompressionResult::Complete | CompressionResult::Unsupported) | Err(_)
            );
        }
    }

    fn on_piece(&mut self, piece: Piece) {
        match piece {
            Piece::Start(nonce) => {
                self.splitter = Splitter::new(nonce);
                self.saved = Some(Vec::new());
                self.failed = false;
            }
            Piece::Chunk(_) if self.failed => {}
            Piece::Chunk(chunk) => {
                for item in self.splitter.push(&chunk) {
                    if let Err(why) = self.on_item(item) {
                        self.failed = true;
                        self.saved = None;
                        self.closed(Why::Snapshot(why.to_string()));
                        return;
                    }
                }
            }
            Piece::Missing {
                size,
                theme,
                missing,
            } => {
                if let Err(e) = self.say(size, &theme, &missing) {
                    eprintln!("termxy: {e}");
                }
            }
            Piece::Then(then) => then(),
        }
    }

    fn closed(&self, why: Why) {
        let _ = self.events.send(Event::Closed {
            block: self.id.clone(),
            why,
        });
    }

    fn on_item(&mut self, item: Item) -> Result<(), snapshot::Error> {
        match item {
            Item::Snapshot(bytes) => {
                if let Some(saved) = &mut self.saved {
                    if saved.len() + bytes.len() > snapshot::MAX_BYTES {
                        return Err(snapshot::Error::TooLarge);
                    }
                    saved.extend_from_slice(&bytes);
                }
            }
            Item::Output(bytes) => {
                if let Some(t) = &mut self.terminal {
                    t.vt_write(&bytes);
                    self.dirty = true;
                    self.compressing = true;
                }
            }
            Item::Message(msg) => {
                if let Some(saved) = self.saved.take() {
                    self.restore(&saved)?;
                }
                self.on_message(&msg)?;
            }
        }
        Ok(())
    }

    fn say(
        &mut self,
        size: Size,
        colors: &Value,
        missing: &Missing,
    ) -> Result<(), snapshot::Error> {
        let mut terminal = Terminal::new(size.cols, size.rows)?;
        theme(&mut terminal, colors)?;
        terminal.vt_write(missing.text(size.cols).as_bytes());
        self.hold(terminal)
    }

    fn restore(&mut self, saved: &[u8]) -> Result<(), snapshot::Error> {
        self.hold(snapshot::decode(saved)?)
    }

    fn hold(&mut self, mut terminal: Terminal<'static>) -> Result<(), snapshot::Error> {
        terminal.set_scrollback_max_bytes(self.options.scrollback)?;
        terminal.set_clipboard_write_max_bytes(Some(CLIPBOARD_BYTES))?;
        let host = Host {
            block: self.id.clone(),
            events: self.events.clone(),
            capture: Some(Capture::new()?),
            held: None,
        };
        host.tell_title(&terminal);
        // Nothing else is registered: what the terminal would answer a
        // program, the server has answered already.
        terminal
            .register_effects(host)?
            .with_on_render_hold()?
            .with_on_title_changed()?
            .with_on_clipboard_write()?
            .with_on_desktop_notification()?;
        self.tools.gesture = Gesture::new()?;
        self.tools.encoder.reset();
        self.selecting = false;
        self.link = None;
        self.buttons = 0;
        self.terminal = Some(terminal);
        self.dirty = true;
        Ok(())
    }

    fn on_message(&mut self, msg: &Value) -> Result<(), snapshot::Error> {
        let Some(terminal) = &mut self.terminal else {
            return Ok(());
        };
        match msg["type"].as_str() {
            Some("resize") => {
                let of = |key: &str| msg[key].as_u64().unwrap_or(0);
                let (cols, rows) = (of("cols").min(65535), of("rows").min(65535));
                if cols > 0 && rows > 0 {
                    terminal.resize(
                        cols as u16,
                        rows as u16,
                        of("cell_width_px").min(65535) as u32,
                        of("cell_height_px").min(65535) as u32,
                    )?;
                }
            }
            Some("theme") => theme(terminal, msg)?,
            Some("child_exited") => {
                let block = self.id.clone();
                let code = msg["exit_code"].as_i64().unwrap_or(0);
                let _ = self.requests.send(Request::Exited { block, code });
            }
            _ => {}
        }
        self.dirty = true;
        Ok(())
    }

    fn hand_over(&mut self) {
        if !self.want || self.still {
            return;
        }
        let dirty = self.dirty;
        let Some(terminal) = &mut self.terminal else {
            return;
        };
        let held = terminal
            .effect_handler::<Host>()
            .is_ok_and(|h| h.held.is_some());
        if dirty && !held {
            self.dirty = false;
            let capture = terminal
                .effect_handler_mut::<Host>()
                .ok()
                .and_then(|h| h.capture.take());
            if let Some(mut capture) = capture {
                if let Err(e) = capture.update(terminal) {
                    eprintln!("termxy: {e}");
                }
                if let Ok(host) = terminal.effect_handler_mut::<Host>() {
                    host.capture = Some(capture);
                }
            }
        }
        if let Ok(shape) = terminal.mouse_shape()
            && shape != self.shape
        {
            self.shape = shape;
            let _ = self.events.send(Event::Shape {
                block: self.id.clone(),
                shape,
            });
        }
        if let Some((frame, pixels)) = self.host().and_then(|h| h.capture.as_mut()?.take()) {
            self.send_frame(frame, pixels);
        }
        // The window now shows just what the terminal holds.
        if !held && let Some((settings, hints)) = self.hints.take() {
            let shown = Shown::find(&settings, hints, &self.paragraphs());
            if !shown.marks.is_empty() {
                self.still = true;
                let _ = self.events.send(Event::Hints {
                    block: self.id.clone(),
                    shown,
                });
            }
        }
    }

    fn send_frame(&mut self, frame: Frame, pixels: Vec<Arc<Pixels>>) {
        self.want = false;
        for pixels in pixels {
            let _ = self.events.send(Event::Image {
                block: self.id.clone(),
                pixels,
            });
        }
        let _ = self.events.send(Event::Frame {
            block: self.id.clone(),
            frame: Box::new(frame),
        });
    }

    fn on_command(&mut self, command: Command) {
        match command {
            Command::Want => self.want = true,
            Command::View(view) => self.view = view,
            Command::Button {
                button,
                pressed,
                at,
            } => self.on_button(button, pressed, at),
            Command::Motion(at) => self.on_motion(at),
            Command::Wheel(lines, at) => self.on_wheel(lines, at),
            Command::Scroll(scroll) => self.scroll(scroll),
            Command::LongPress(at) => {
                self.pointer = Some(at);
                if let Err(e) = self.select_word(at) {
                    eprintln!("termxy: {e}");
                }
            }
            Command::Typed => {
                if let Some(t) = &self.terminal
                    && matches!(t.selection(), Ok(Some(_)))
                {
                    let _ = t.set_selection(None);
                    self.dirty = true;
                }
                if matches!(
                    self.terminal.as_ref().map(Terminal::viewport_active),
                    Some(Ok(false))
                ) {
                    self.scroll(Scroll::Bottom);
                }
            }
            Command::Copy(to) => self.copy(to),
            Command::Paste(text) => self.paste(text),
            Command::Hints(settings, hints) => self.hints = Some((settings, hints)),
            Command::HintsDone => (self.hints, self.still) = (None, false),
        }
    }

    fn scroll(&mut self, scroll: Scroll) {
        let Some(t) = &mut self.terminal else { return };
        let page = i32::from(t.rows().unwrap_or(1));
        let to = match scroll {
            Scroll::Top => ScrollViewport::Top,
            Scroll::Bottom => ScrollViewport::Bottom,
            Scroll::Lines(n) => ScrollViewport::Delta(n as isize),
            Scroll::Pages(n) => ScrollViewport::Delta((n.saturating_mul(page)) as isize),
        };
        if t.scroll_viewport(to).is_ok() {
            self.dirty = true;
        }
    }

    fn copy(&mut self, to: Clipboard) {
        let text = self.terminal.as_ref().and_then(selected);
        if let Some(text) = text {
            let _ = self.events.send(Event::Copy { text, to });
        }
    }

    /// The server wraps a paste in the program's markers. It can't be sent one
    /// larger than a message, and parts would each get markers of their own,
    /// so a large one is encoded here.
    fn paste(&mut self, text: String) {
        let block = self.id.clone();
        if text.len() <= TEXT_CHUNK {
            let _ = self.requests.send(Request::Paste { block, text });
            return;
        }
        let bracketed = self
            .terminal
            .as_ref()
            .is_some_and(|t| t.mode(Mode::BRACKETED_PASTE).unwrap_or(false));
        let mut bytes = text.into_bytes();
        let mut out = vec![0; bytes.len() + 64];
        if let Ok(n) = libghostty_vt::paste::encode(&mut bytes, bracketed, &mut out) {
            out.truncate(n);
            let text = String::from_utf8_lossy(&out).into_owned();
            let _ = self.requests.send(Request::Write { block, text });
        }
    }

    fn cell_at(&self, at: Pointer) -> Coordinate {
        let of = |v: f64, start: u32, size: u32, count: u16| {
            let cell = (v - f64::from(start)) / f64::from(size.max(1));
            cell.clamp(0.0, f64::from(count.max(1) - 1)) as u32
        };
        let (cols, rows) = match &self.terminal {
            Some(t) => (t.cols().unwrap_or(1), t.rows().unwrap_or(1)),
            None => (1, 1),
        };
        Coordinate {
            x: of(at.x, self.view.left, self.view.cell.0, cols) as u16,
            y: of(at.y, self.view.top, self.view.cell.1, rows),
        }
    }

    fn geometry(&self) -> Geometry {
        Geometry {
            columns: self
                .terminal
                .as_ref()
                .and_then(|t| t.cols().ok())
                .unwrap_or(1)
                .into(),
            cell_width: self.view.cell.0.max(1),
            padding_left: self.view.left,
            screen_height: self.view.height.max(1),
        }
    }

    /// The program gets the mouse if it asked, unless Shift takes it back.
    fn reports(&self, mods: Mods) -> bool {
        !mods.contains(Mods::SHIFT)
            && self
                .terminal
                .as_ref()
                .is_some_and(|t| t.is_mouse_tracking().unwrap_or(false))
    }

    fn report(&mut self, action: mouse::Action, button: Option<mouse::Button>, at: Pointer) {
        let Some(terminal) = &self.terminal else {
            return;
        };
        let (view, tools) = (self.view, &mut self.tools);
        let right = u32::from(terminal.cols().unwrap_or(0)) * view.cell.0 + view.left;
        let bottom = u32::from(terminal.rows().unwrap_or(0)) * view.cell.1 + view.top;
        let size = mouse::EncoderSize {
            screen_width: view.width,
            screen_height: view.height,
            cell_width: view.cell.0.max(1),
            cell_height: view.cell.1.max(1),
            padding_top: view.top,
            padding_left: view.left,
            padding_right: view.width.saturating_sub(right),
            padding_bottom: view.height.saturating_sub(bottom),
        };
        tools.encoder.set_options_from_terminal(terminal);
        if tools.encoder.set_size(size).is_err() {
            return;
        }
        tools
            .encoder
            .set_any_button_pressed(self.buttons > 0)
            .set_track_last_cell(true);
        tools
            .event
            .set_action(action)
            .set_button(button)
            .set_mods(at.mods)
            .set_position(mouse::Position {
                x: at.x as f32,
                y: at.y as f32,
            });
        let mut out = Vec::new();
        if tools.encoder.encode_to_vec(&tools.event, &mut out).is_ok()
            && !out.is_empty()
            // shortcut: X10 reports past column 95 aren't UTF-8, and Rex takes
            // text only. Programs that wide ask for SGR.
            && let Ok(text) = String::from_utf8(out)
        {
            let _ = self.requests.send(Request::Write {
                block: self.id.clone(),
                text,
            });
        }
    }

    fn on_button(&mut self, button: mouse::Button, pressed: bool, at: Pointer) {
        self.pointer = Some(at);
        let bit = 1 << (button as u32 % 32);
        if button == mouse::Button::Left {
            if pressed {
                self.link = self.hold_link(at);
                if self.link.as_ref().is_some_and(|l| l.withheld) {
                    return;
                }
            } else {
                self.drag_from_link(at);
                if let Some(link) = self.link.take() {
                    self.opened = Some(at.time);
                    let _ = self.events.send(Event::Open {
                        block: self.id.clone(),
                        uri: link.uri,
                    });
                    if link.withheld {
                        return;
                    }
                }
            }
        }
        if pressed && self.reports(at.mods) {
            self.buttons |= bit;
            return self.report(mouse::Action::Press, Some(button), at);
        }
        // What the program saw pressed it has to see released.
        if !pressed && self.buttons & bit != 0 {
            self.buttons &= !bit;
            return self.report(mouse::Action::Release, Some(button), at);
        }
        if button != mouse::Button::Left {
            return;
        }
        let result = if pressed {
            self.press(at)
        } else {
            self.release(at)
        };
        if let Err(e) = result {
            eprintln!("termxy: {e}");
        }
    }

    fn hold_link(&self, at: Pointer) -> Option<HeldLink> {
        let selects = at.mods.contains(Mods::SHIFT) && !at.mods.contains(Mods::CTRL);
        let again = self
            .opened
            .is_some_and(|t| at.time.saturating_sub(t) < DOUBLE_CLICK);
        if selects || again {
            return None;
        }
        Some(HeldLink {
            uri: self.link_at(at)?,
            at,
            withheld: self.reports(at.mods),
        })
    }

    /// Moved to another cell, it was no click: the program gets its press.
    fn drag_from_link(&mut self, at: Pointer) {
        let to = self.cell_at(at);
        let from = self.link.as_ref().map(|l| self.cell_at(l.at));
        if from.is_none_or(|from| (from.x, from.y) == (to.x, to.y)) {
            return;
        }
        if let Some(link) = self.link.take().filter(|l| l.withheld) {
            let left = mouse::Button::Left;
            self.buttons |= 1 << (left as u32 % 32);
            self.report(mouse::Action::Press, Some(left), link.at);
        }
    }

    fn press(&mut self, at: Pointer) -> Result<(), Error> {
        let cell = self.cell_at(at);
        let Some(terminal) = &self.terminal else {
            return Ok(());
        };
        let tools = &mut self.tools;
        tools
            .press
            .set_position(at.x, at.y)?
            .set_time(at.time)?
            .set_repeat_interval(DOUBLE_CLICK)?
            .set_repeat_distance(self.view.cell.0.into())?;
        let start = terminal.grid_ref(Point::Viewport(cell))?;
        let selection = tools.press.apply(&mut tools.gesture, terminal, start)?;
        terminal.set_selection(selection)?;
        self.selecting = true;
        self.dirty = true;
        Ok(())
    }

    fn select_word(&mut self, at: Pointer) -> Result<(), Error> {
        let cell = self.cell_at(at);
        if let Some(terminal) = &self.terminal {
            let start = terminal.grid_ref(Point::Viewport(cell))?;
            terminal.set_selection(terminal.select_word(start).finish()?)?;
            self.dirty = true;
        }
        Ok(())
    }

    fn release(&mut self, at: Pointer) -> Result<(), Error> {
        if !std::mem::take(&mut self.selecting) {
            return Ok(());
        }
        let cell = self.cell_at(at);
        let Some(terminal) = &self.terminal else {
            return Ok(());
        };
        let end = terminal.grid_ref(Point::Viewport(cell)).ok();
        self.tools
            .release
            .apply(&mut self.tools.gesture, terminal, end)?;
        match self.options.copy_on_select {
            CopyOnSelect::Off => {}
            CopyOnSelect::Selection => self.copy(Clipboard::Primary),
            CopyOnSelect::Clipboard => {
                self.copy(Clipboard::Primary);
                self.copy(Clipboard::Standard);
            }
        }
        Ok(())
    }

    fn on_motion(&mut self, at: Pointer) {
        self.pointer = Some(at);
        self.drag_from_link(at);
        if self.link.as_ref().is_some_and(|l| l.withheld) {
            return;
        }
        if self.selecting {
            if let Err(e) = self.drag(at) {
                eprintln!("termxy: {e}");
            }
        } else if self.buttons > 0 || self.reports(at.mods) {
            let held = (self.buttons > 0)
                .then(|| self.buttons.trailing_zeros())
                .and_then(|n| {
                    use mouse::Button::{Left, Middle, Right};
                    [Left, Middle, Right].into_iter().find(|b| *b as u32 == n)
                });
            self.report(mouse::Action::Motion, held, at);
        }
    }

    fn drag(&mut self, at: Pointer) -> Result<(), Error> {
        let (cell, geometry) = (self.cell_at(at), self.geometry());
        let Some(terminal) = &self.terminal else {
            return Ok(());
        };
        let tools = &mut self.tools;
        let to = terminal.grid_ref(Point::Viewport(cell))?;
        tools
            .drag
            .set_position(at.x, at.y)?
            .set_rectangle(at.mods.contains(Mods::ALT | Mods::CTRL))?;
        let selection = tools
            .drag
            .apply(&mut tools.gesture, terminal, to, geometry)?;
        terminal.set_selection(selection)?;
        self.dirty = true;
        Ok(())
    }

    fn autoscroll_tick(&mut self) {
        let Some(at) = self.pointer else { return };
        let lines = match self.autoscroll() {
            Autoscroll::Up => -1,
            Autoscroll::Down => 1,
            _ => return,
        };
        let (cell, geometry) = (self.cell_at(at), self.geometry());
        let Some(terminal) = &mut self.terminal else {
            return;
        };
        let _ = terminal.scroll_viewport(ScrollViewport::Delta(lines));
        let tools = &mut self.tools;
        let selection = tools
            .tick
            .set_position(at.x, at.y)
            .and_then(|tick| tick.apply(&mut tools.gesture, terminal, cell, geometry));
        if let Ok(selection) = selection {
            let _ = terminal.set_selection(selection);
        }
        self.dirty = true;
    }

    fn on_wheel(&mut self, lines: i32, at: Pointer) {
        if lines == 0 {
            return;
        }
        if self.reports(at.mods) {
            let button = if lines < 0 {
                mouse::Button::Four
            } else {
                mouse::Button::Five
            };
            for _ in 0..lines.unsigned_abs().min(100) {
                self.report(mouse::Action::Press, Some(button), at);
            }
            return;
        }
        let Some(t) = &self.terminal else { return };
        let on = |mode| t.mode(mode).unwrap_or(false);
        let alternate = matches!(t.active_screen(), Ok(Screen::Alternate));
        if alternate && !on(Mode::ALT_SCROLL) {
            return;
        }
        if alternate {
            let key = match (lines < 0, on(Mode::DECCKM)) {
                (true, true) => "\x1bOA",
                (true, false) => "\x1b[A",
                (false, true) => "\x1bOB",
                (false, false) => "\x1b[B",
            };
            let _ = self.requests.send(Request::Write {
                block: self.id.clone(),
                text: key.repeat(lines.unsigned_abs().min(100) as usize),
            });
        } else {
            self.scroll(Scroll::Lines(lines));
        }
    }

    fn link_at(&self, at: Pointer) -> Option<String> {
        let cell = self.cell_at(at);
        let row = cell.y as u16;
        let paragraphs = self.paragraphs();
        let here = paragraphs.iter().find_map(|p| {
            let covers = |p: &Place| p.y == row && (p.x..p.x + p.width).contains(&cell.x);
            Some((p, p.places.iter().find(|p| covers(p))?))
        });
        let (paragraph, place) = here?;
        let index = paragraph.text[..place.start].chars().count();
        let text = &paragraph.text;
        let read = || links::at(text, index).or_else(|| links::path_at(text, index));
        let link = place.link.as_deref().or_else(read)?;
        let (held, takes) = (at.mods.contains(Mods::CTRL), self.reports(at.mods));
        links::clicked(link, held, takes).then(|| link.to_owned())
    }

    /// The lines on the screen, put back together where they were wrapped.
    fn paragraphs(&self) -> Vec<Paragraph> {
        let mut out: Vec<Paragraph> = Vec::new();
        let Some(terminal) = &self.terminal else {
            return out;
        };
        let (cols, rows) = (terminal.cols().unwrap_or(0), terminal.rows().unwrap_or(0));
        let mut uri = vec![0; 8 * 1024];
        for y in 0..rows {
            for x in 0..cols {
                let at = Coordinate { x, y: y.into() };
                let here = terminal.grid_ref(Point::Viewport(at)).ok();
                let cell = here.as_ref().and_then(|h| h.cell().ok());
                if x == 0 {
                    let continues = here
                        .as_ref()
                        .and_then(|h| h.row().ok()?.is_wrap_continuation().ok())
                        .unwrap_or(false);
                    if !continues || out.is_empty() {
                        out.push(Paragraph::default());
                    }
                }
                let wide = cell.and_then(|c| c.wide().ok());
                if matches!(wide, Some(CellWide::SpacerTail | CellWide::SpacerHead)) {
                    continue;
                }
                let link = here
                    .as_ref()
                    .filter(|_| cell.is_some_and(|c| c.has_hyperlink().unwrap_or(false)))
                    .and_then(|h| h.hyperlink_uri(&mut uri).ok())
                    .and_then(|n| std::str::from_utf8(&uri[..n]).ok())
                    .filter(|uri| links::opens(uri) || *uri == REOPEN)
                    .map(str::to_owned);
                let Some(paragraph) = out.last_mut() else {
                    continue;
                };
                paragraph.places.push(Place {
                    start: paragraph.text.len(),
                    x,
                    y,
                    width: if wide == Some(CellWide::Wide) { 2 } else { 1 },
                    link,
                });
                let mut text = ['\0'; 16];
                match here.as_ref().and_then(|h| h.graphemes(&mut text).ok()) {
                    Some(n @ 1..) if text[0] != '\0' => paragraph.text.extend(&text[..n]),
                    _ => paragraph.text.push(' '),
                }
            }
        }
        out
    }
}

fn selected(terminal: &Terminal<'static>) -> Option<String> {
    let selection: Selection = terminal.selection().ok()??;
    let mut formatter = Formatter::new(terminal).ok()?;
    formatter
        .set_trim(true)
        .ok()?
        .set_unwrap(true)
        .ok()?
        .set_selection(Some(selection))
        .ok()?;
    let text = formatter.format_alloc(None).ok()?;
    let text = String::from_utf8_lossy(&text).into_owned();
    (!text.is_empty()).then_some(text)
}

fn theme(terminal: &mut Terminal, msg: &Value) -> Result<(), Error> {
    let color = |key: &str| msg[key].as_str().and_then(hex);
    terminal.set_default_fg_color(color("foreground"))?;
    terminal.set_default_bg_color(color("background"))?;
    terminal.set_default_cursor_color(color("cursor"))?;
    terminal.set_default_color_palette(None)?;
    let mut palette: Palette = terminal.default_color_palette()?;
    for entry in msg["palette"].as_array().into_iter().flatten() {
        let entry = entry.as_str().and_then(|e| e.split_once('='));
        if let Some((index, rgb)) = entry
            && let (Ok(index), Some(rgb)) = (index.parse(), hex(rgb))
        {
            palette.set(PaletteIndex(index), rgb);
        }
    }
    terminal.set_default_color_palette(Some(palette))?;
    Ok(())
}

fn hex(text: &str) -> Option<Rgb> {
    let text = text.strip_prefix('#').unwrap_or(text);
    let n = u32::from_str_radix(text, 16).ok()?;
    let [_, r, g, b] = n.to_be_bytes();
    (text.len() == 6).then_some(Rgb { r, g, b })
}
