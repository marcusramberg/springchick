//! Keys, pointer, touch and input methods.

use std::time::{Duration, Instant};

use calloop::RegistrationToken;
use calloop::timer::{TimeoutAction, Timer};
use libghostty_vt::key::Mods as PointerMods;
use libghostty_vt::mouse;
use smithay_client_toolkit::data_device_manager::data_device::DataDevice;
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::primary_selection::device::PrimarySelectionDevice;
use smithay_client_toolkit::seat::keyboard::{
    KeyEvent, KeyboardHandler, Keymap, Keysym, Modifiers, RawModifiers,
};
use smithay_client_toolkit::seat::pointer::{
    AxisScroll, CursorIcon, PointerEvent, PointerEventKind, PointerHandler, ThemeSpec,
    ThemedPointer,
};
use smithay_client_toolkit::seat::touch::TouchHandler;
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use wayland_client::protocol::wl_keyboard::WlKeyboard;
use wayland_client::protocol::wl_pointer::WlPointer;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::protocol::wl_touch::WlTouch;
use wayland_client::{Connection, Proxy, QueueHandle};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::{
    self, ContentHint, ContentPurpose, ZwpTextInputV3,
};

use crate::app::{App, Own};
use crate::config::Action as Bound;
use crate::event::Clipboard;
use crate::keyboard::{self, Key, Keyboard};
use crate::keys::{self, Action, Mods};
use crate::server::Request;
use crate::term::{Command, Pointer, Scroll};

const LINES_PER_NOTCH: f64 = 3.0;
const LONG_PRESS: Duration = Duration::from_millis(500);
/// How far a finger may stray and still be held still, in logical pixels.
const STRAY: f64 = 10.0;
const TICK: Duration = Duration::from_millis(16);

pub struct Seat {
    seat: WlSeat,
    keyboard: Option<WlKeyboard>,
    keymap: Option<Keyboard>,
    mods: Mods,
    /// Keys whose press went to the program.
    down: Vec<u32>,
    pointer: Option<ThemedPointer>,
    /// The window under the pointer, and the place in it.
    over: Option<(String, (f64, f64))>,
    wheel: f64,
    touch: Option<WlTouch>,
    finger: Option<Finger>,
    gliding: Option<RegistrationToken>,
    pub data: Option<DataDevice>,
    pub primary: Option<PrimarySelectionDevice>,
    text_input: Option<ZwpTextInputV3>,
    preedit: Option<String>,
    commit: Option<String>,
    placed: Option<(i32, i32, i32, i32)>,
    /// Of the last press, which allows setting the clipboard.
    pub serial: u32,
}

impl Seat {
    /// For a request the compositor checks against the last press.
    pub fn with_serial(&self) -> (WlSeat, u32) {
        (self.seat.clone(), self.serial)
    }
}

struct Finger {
    id: i32,
    block: String,
    start: (f64, f64),
    at: (f64, f64),
    time: u32,
    /// Logical pixels per millisecond.
    speed: f64,
    doing: Doing,
    holding: Option<RegistrationToken>,
}

#[derive(Clone, Copy, PartialEq)]
enum Doing {
    Nothing,
    Scrolling,
    Selecting,
}

fn held(mods: Mods) -> PointerMods {
    let mut out = PointerMods::empty();
    for (on, bit) in [
        (mods.shift, PointerMods::SHIFT),
        (mods.ctrl, PointerMods::CTRL),
        (mods.alt, PointerMods::ALT),
        (mods.logo, PointerMods::SUPER),
    ] {
        out.set(bit, on);
    }
    out
}

/// Whole steps of what has piled up; the rest stays.
fn whole(pile: &mut f64) -> i32 {
    let steps = pile.trunc();
    *pile -= steps;
    steps as i32
}

fn now() -> Duration {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

impl App {
    fn on_key(&mut self, event: &KeyEvent, action: Action) {
        let hinting = self.hinting();
        let (Some(block), Some(seat)) = (self.focus.clone(), &mut self.seat) else {
            return;
        };
        let Some(keymap) = &seat.keymap else { return };
        let code = event.raw_code;
        if action == Action::Release {
            let Some(at) = seat.down.iter().position(|d| *d == code) else {
                return;
            };
            seat.down.swap_remove(at);
        }
        let text = event.utf8.as_deref();
        let key = Key {
            code,
            name: keys::name(code, event.keysym.raw(), keymap.unshifted(code)),
            text,
            action,
            mods: seat.mods,
            composing: action != Action::Release && text.is_none() && keymap.types(code),
        };
        if hinting && action != Action::Release {
            return self.on_hint_key(&block, key.name, text, key.mods);
        }
        if action != Action::Release
            && let Some(bound) = keymap.bound(&self.config, &key)
        {
            return self.on_bound(&block, bound);
        }
        // Its press was for us.
        if action == Action::Repeat && !seat.down.contains(&code) {
            return;
        }
        let encoded = keymap.encode(&key);
        if action == Action::Press {
            seat.down.push(code);
        }
        if action != Action::Release && !keys::is_modifier(key.name) {
            self.typed();
        }
        self.send(
            &block.clone(),
            Request::Key {
                block,
                key: encoded,
            },
        );
    }

    fn on_hint_key(&mut self, block: &str, name: &str, text: Option<&str>, mods: Mods) {
        let text = keys::text(text).filter(|_| !mods.ctrl && !mods.alt && !mods.logo);
        let leaves = mods.ctrl && matches!(name, "key_c" | "key_d" | "key_g");
        if name == "escape" || leaves {
            self.leave_hints(block);
        } else if name == "backspace" {
            if let Some(shown) = self.focused().and_then(|w| w.hints.as_mut()) {
                shown.typed.pop();
            }
            self.redraw(block);
        } else if let Some(text) = text {
            self.type_hint(block, text);
        }
    }

    fn typed(&mut self) {
        if let Some(win) = self.focused() {
            win.tell(Command::Typed);
        }
        self.restart_blink();
    }

    fn on_bound(&mut self, block: &str, bound: Bound) {
        let settings = self.hints.clone();
        let Some(win) = self.focused() else { return };
        let scroll = |scroll| win.tell(Command::Scroll(scroll));
        match bound {
            Bound::Copy => win.tell(Command::Copy(Clipboard::Standard)),
            Bound::Paste => self.paste(block.to_owned(), Clipboard::Standard),
            Bound::PasteSelection => self.paste(block.to_owned(), Clipboard::Primary),
            Bound::ScrollPageUp => scroll(Scroll::Pages(-1)),
            Bound::ScrollPageDown => scroll(Scroll::Pages(1)),
            Bound::ScrollToTop => scroll(Scroll::Top),
            Bound::ScrollToBottom => scroll(Scroll::Bottom),
            Bound::ScrollLines(n) => scroll(Scroll::Lines(n)),
            Bound::FontBigger(by) => {
                let size = win.font_size + by;
                self.set_font(block, size);
            }
            Bound::FontSmaller(by) => {
                let size = win.font_size - by;
                self.set_font(block, size);
            }
            Bound::FontReset => {
                let size = self.config.font_size;
                self.set_font(block, size);
            }
            Bound::Hints(hints) => win.tell(Command::Hints(settings, hints)),
            Bound::Unbind => {}
        }
    }

    /// Sets the pointer's shape to what the window under it wants.
    pub fn point(&self) {
        let Some(seat) = &self.seat else { return };
        let (Some(pointer), Some((block, _))) = (&seat.pointer, &seat.over) else {
            return;
        };
        let win = self.windows.iter().find(|w| w.block == *block);
        let icon = win.map_or(CursorIcon::Text, |w| icon(w.shape));
        let _ = pointer.set_cursor(&self.conn, icon);
    }

    pub fn pointer(&self, block: &str, at: (f64, f64)) -> Pointer {
        let win = self.windows.iter().find(|w| w.block == block);
        let scale = win.map_or(1.0, |w| w.scale);
        Pointer {
            x: at.0 * scale,
            y: at.1 * scale,
            mods: held(self.seat.as_ref().map(|s| s.mods).unwrap_or_default()),
            time: now(),
        }
    }

    pub fn tell(&self, block: &str, command: Command) {
        if let Some(win) = self.windows.iter().find(|w| w.block == block) {
            win.tell(command);
        }
    }

    /// A cell's height in logical pixels.
    fn line(&self, block: &str) -> f64 {
        let win = self.windows.iter().find(|w| w.block == block);
        win.map_or(16.0, |w| f64::from(w.cell_height()) / w.scale)
            .max(1.0)
    }

    fn scroll_by(&mut self, block: &str, at: (f64, f64), lines: f64) {
        let pointer = self.pointer(block, at);
        let Some(seat) = &mut self.seat else { return };
        seat.wheel += lines;
        let lines = whole(&mut seat.wheel);
        if lines != 0 {
            self.leave_hints(block);
            self.tell(block, Command::Wheel(lines, pointer));
        }
    }

    fn on_button(&mut self, code: u32, pressed: bool, serial: u32) {
        let Some(seat) = &mut self.seat else { return };
        if pressed {
            seat.serial = serial;
        }
        let Some((block, at)) = seat.over.clone() else {
            return;
        };
        let button = match code {
            0x110 => mouse::Button::Left,
            0x111 => mouse::Button::Right,
            0x112 => mouse::Button::Middle,
            0x113 => mouse::Button::Eight,
            0x114 => mouse::Button::Nine,
            _ => return,
        };
        if pressed {
            self.leave_hints(&block);
        }
        if button == mouse::Button::Left {
            self.grip(pressed.then_some(serial), &block, at);
        }
        let at = self.pointer(&block, at);
        self.tell(
            &block,
            Command::Button {
                button,
                pressed,
                at,
            },
        );
    }

    /// Where an input method's popup goes.
    pub fn place_input_method(&mut self) {
        let Some(at) = self
            .focus
            .as_deref()
            .and_then(|b| self.windows.iter().position(|w| w.block == b))
        else {
            return;
        };
        let Some(rect) = self.cursor_rect(at) else {
            return;
        };
        let Some(seat) = &mut self.seat else { return };
        if let Some(input) = &seat.text_input
            && seat.placed.is_some_and(|p| p != rect)
        {
            seat.placed = Some(rect);
            input.set_cursor_rectangle(rect.0, rect.1, rect.2, rect.3);
            input.commit();
        }
    }

    /// Asks for an input method, and on a phone for its keyboard. Nothing is
    /// typed in what stands for an app's window.
    fn want_text(&mut self) {
        if self.focused().is_some_and(|win| !win.route.takes_text()) {
            return;
        }
        if let Some(seat) = &mut self.seat
            && let Some(input) = &seat.text_input
        {
            input.enable();
            input.set_content_type(ContentHint::None, ContentPurpose::Terminal);
            input.commit();
            seat.placed = Some((-1, -1, 0, 0));
        }
        self.place_input_method();
    }

    fn stop_gliding(&mut self) -> bool {
        let Some(token) = self.seat.as_mut().and_then(|s| s.gliding.take()) else {
            return false;
        };
        self.handle.remove(token);
        true
    }

    fn drop_finger(&mut self) -> Option<Finger> {
        let mut finger = self.seat.as_mut()?.finger.take()?;
        if let Some(token) = finger.holding.take() {
            self.handle.remove(token);
        }
        Some(finger)
    }

    fn long_press(&mut self) {
        let Some(seat) = &mut self.seat else { return };
        let Some(finger) = &mut seat.finger else {
            return;
        };
        finger.holding = None;
        finger.doing = Doing::Selecting;
        let (block, at) = (finger.block.clone(), finger.start);
        let at = self.pointer(&block, at);
        self.tell(&block, Command::LongPress(at));
    }

    /// The scrollback runs on after a flick, slower and slower.
    fn glide(&mut self, block: String, at: (f64, f64), mut speed: f64) {
        let token = self
            .handle
            .insert_source(Timer::from_duration(TICK), move |_, _, app| {
                let moved = speed * TICK.as_millis() as f64;
                speed *= 0.95;
                let lines = moved / app.line(&block);
                app.scroll_by(&block, at, lines);
                if speed.abs() < 0.02 {
                    if let Some(seat) = &mut app.seat {
                        seat.gliding = None;
                    }
                    return TimeoutAction::Drop;
                }
                TimeoutAction::ToDuration(TICK)
            });
        if let Some(seat) = &mut self.seat {
            seat.gliding = token.ok();
        }
    }
}

fn icon(shape: mouse::Shape) -> CursorIcon {
    use mouse::Shape as S;
    match shape {
        S::ContextMenu => CursorIcon::ContextMenu,
        S::Help => CursorIcon::Help,
        S::Pointer => CursorIcon::Pointer,
        S::Progress => CursorIcon::Progress,
        S::Wait => CursorIcon::Wait,
        S::Cell => CursorIcon::Cell,
        S::Crosshair => CursorIcon::Crosshair,
        S::Text => CursorIcon::Text,
        S::VerticalText => CursorIcon::VerticalText,
        S::Alias => CursorIcon::Alias,
        S::Copy => CursorIcon::Copy,
        S::Move => CursorIcon::Move,
        S::NoDrop => CursorIcon::NoDrop,
        S::NotAllowed => CursorIcon::NotAllowed,
        S::Grab => CursorIcon::Grab,
        S::Grabbing => CursorIcon::Grabbing,
        S::AllScroll => CursorIcon::AllScroll,
        S::ColResize => CursorIcon::ColResize,
        S::RowResize => CursorIcon::RowResize,
        S::NResize => CursorIcon::NResize,
        S::EResize => CursorIcon::EResize,
        S::SResize => CursorIcon::SResize,
        S::WResize => CursorIcon::WResize,
        S::NeResize => CursorIcon::NeResize,
        S::NwResize => CursorIcon::NwResize,
        S::SeResize => CursorIcon::SeResize,
        S::SwResize => CursorIcon::SwResize,
        S::EwResize => CursorIcon::EwResize,
        S::NsResize => CursorIcon::NsResize,
        S::NeswResize => CursorIcon::NeswResize,
        S::NwseResize => CursorIcon::NwseResize,
        S::ZoomIn => CursorIcon::ZoomIn,
        S::ZoomOut => CursorIcon::ZoomOut,
        _ => CursorIcon::Default,
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<App>, _: WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<App>,
        wl_seat: WlSeat,
        capability: Capability,
    ) {
        // shortcut: one seat, which is all springchick has.
        let seat = self.seat.get_or_insert_with(|| Seat {
            keyboard: None,
            keymap: None,
            mods: Mods::default(),
            down: Vec::new(),
            pointer: None,
            over: None,
            wheel: 0.0,
            touch: None,
            finger: None,
            gliding: None,
            data: self
                .data_devices
                .as_ref()
                .map(|m| m.get_data_device(qh, &wl_seat)),
            primary: self
                .primaries
                .as_ref()
                .map(|m| m.get_selection_device(qh, &wl_seat)),
            text_input: self
                .text_inputs
                .as_ref()
                .map(|m| m.get_text_input(&wl_seat, qh, Own)),
            preedit: None,
            commit: None,
            placed: None,
            serial: 0,
            seat: wl_seat.clone(),
        });
        if seat.seat != wl_seat {
            return;
        }
        match capability {
            Capability::Keyboard if seat.keyboard.is_none() => {
                let keyboard = self.seats.get_keyboard_with_repeat(
                    qh,
                    &wl_seat,
                    None,
                    self.handle.clone(),
                    Box::new(|app: &mut App, _, event| app.on_key(&event, Action::Repeat)),
                );
                seat.keyboard = keyboard
                    .inspect_err(|e| eprintln!("termxy: keyboard: {e}"))
                    .ok();
            }
            Capability::Pointer if seat.pointer.is_none() => {
                let surface = self.compositor.create_surface(qh);
                let pointer = self.seats.get_pointer_with_theme::<_, ()>(
                    qh,
                    &wl_seat,
                    self.shm.wl_shm(),
                    surface,
                    ThemeSpec::System,
                );
                seat.pointer = pointer
                    .inspect_err(|e| eprintln!("termxy: pointer: {e}"))
                    .ok();
            }
            Capability::Touch if seat.touch.is_none() => {
                seat.touch = self.seats.get_touch(qh, &wl_seat).ok();
            }
            _ => {}
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        wl_seat: WlSeat,
        capability: Capability,
    ) {
        let Some(seat) = self.seat.as_mut().filter(|s| s.seat == wl_seat) else {
            return;
        };
        match capability {
            Capability::Keyboard => {
                if let Some(keyboard) = seat.keyboard.take() {
                    keyboard.release();
                }
                self.set_focus(None);
            }
            Capability::Pointer => (seat.pointer, seat.over) = (None, None),
            Capability::Touch => {
                if let Some(touch) = seat.touch.take() {
                    touch.release();
                }
                self.drop_finger();
            }
            _ => {}
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<App>, wl_seat: WlSeat) {
        if self.seat.as_ref().is_some_and(|s| s.seat == wl_seat) {
            self.drop_finger();
            self.stop_gliding();
            self.seat = None;
            self.set_focus(None);
        }
    }
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        _: &WlKeyboard,
        surface: &WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        let block = self.find(surface).map(|at| self.windows[at].block.clone());
        self.set_focus(block);
    }

    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        _: &WlKeyboard,
        _: &WlSurface,
        _: u32,
    ) {
        if let Some(seat) = &mut self.seat {
            seat.down.clear();
        }
        self.set_focus(None);
    }

    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        _: &WlKeyboard,
        serial: u32,
        event: KeyEvent,
    ) {
        if let Some(seat) = &mut self.seat {
            seat.serial = serial;
        }
        self.on_key(&event, Action::Press);
    }

    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        _: &WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        self.on_key(&event, Action::Repeat);
    }

    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        _: &WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        self.on_key(&event, Action::Release);
    }

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        _: &WlKeyboard,
        _: u32,
        mods: Modifiers,
        raw: RawModifiers,
        layout: u32,
    ) {
        let Some(seat) = &mut self.seat else { return };
        seat.mods = Mods {
            shift: mods.shift,
            ctrl: mods.ctrl,
            alt: mods.alt,
            logo: mods.logo,
            caps_lock: mods.caps_lock,
            num_lock: mods.num_lock,
        };
        if let Some(keymap) = &mut seat.keymap {
            keymap.update(raw.depressed, raw.latched, raw.locked, layout);
        }
    }

    fn update_keymap(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        _: &WlKeyboard,
        keymap: Keymap<'_>,
    ) {
        if let Some(seat) = &mut self.seat {
            seat.keymap = Keyboard::new(keymap.as_string());
        }
    }
}

/// Lines a wheel or a touchpad moved. A wheel counts in notches.
fn lines(axis: &AxisScroll, line: f64) -> f64 {
    if axis.value120 != 0 {
        f64::from(axis.value120) / 120.0 * LINES_PER_NOTCH
    } else if axis.discrete != 0 {
        f64::from(axis.discrete) * LINES_PER_NOTCH
    } else {
        axis.absolute / line
    }
}

impl PointerHandler for App {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        _: &WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            let Some(window) = self.find(&event.surface) else {
                continue;
            };
            let block = self.windows[window].block.clone();
            let Some(seat) = &mut self.seat else { return };
            match &event.kind {
                PointerEventKind::Enter { .. } => {
                    seat.over = Some((block, event.position));
                    seat.wheel = 0.0;
                    self.point();
                }
                PointerEventKind::Leave { .. } => seat.over = None,
                PointerEventKind::Motion { .. } => {
                    seat.over = Some((block.clone(), event.position));
                    let at = self.pointer(&block, event.position);
                    self.tell(&block, Command::Motion(at));
                    self.drag_to(event.position);
                }
                PointerEventKind::Press { button, serial, .. } => {
                    self.on_button(*button, true, *serial);
                }
                PointerEventKind::Release { button, serial, .. } => {
                    self.on_button(*button, false, *serial);
                }
                PointerEventKind::Axis { vertical, .. } => {
                    self.stop_gliding();
                    let lines = lines(vertical, self.line(&block));
                    self.scroll_by(&block, event.position, lines);
                }
            }
        }
    }
}

impl TouchHandler for App {
    fn down(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        _: &WlTouch,
        serial: u32,
        time: u32,
        surface: WlSurface,
        id: i32,
        position: (f64, f64),
    ) {
        let Some(window) = self.find(&surface) else {
            return;
        };
        let stopped = self.stop_gliding();
        let block = self.windows[window].block.clone();
        self.leave_hints(&block);
        let Some(seat) = &mut self.seat else { return };
        seat.serial = serial;
        if seat.finger.is_some() {
            return;
        }
        seat.wheel = 0.0;
        let holding = self
            .handle
            .insert_source(Timer::from_duration(LONG_PRESS), |_, _, app| {
                app.long_press();
                TimeoutAction::Drop
            });
        seat.finger = Some(Finger {
            id,
            block,
            start: position,
            at: position,
            time,
            speed: 0.0,
            // A touch that only stops the scrolling isn't a tap.
            doing: if stopped {
                Doing::Scrolling
            } else {
                Doing::Nothing
            },
            holding: holding.ok(),
        });
    }

    fn up(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        _: &WlTouch,
        _: u32,
        time: u32,
        id: i32,
    ) {
        let finger = self.seat.as_ref().and_then(|s| s.finger.as_ref());
        if finger.is_none_or(|f| f.id != id) {
            return;
        }
        let Some(finger) = self.drop_finger() else {
            return;
        };
        match finger.doing {
            Doing::Nothing => {
                let at = self.pointer(&finger.block, finger.start);
                for pressed in [true, false] {
                    let button = mouse::Button::Left;
                    let command = Command::Button {
                        button,
                        pressed,
                        at,
                    };
                    self.tell(&finger.block, command);
                }
                self.want_text();
            }
            Doing::Scrolling => {
                // Held still at the end, it was no flick.
                if time.wrapping_sub(finger.time) < 50 && finger.speed.abs() > 0.1 {
                    self.glide(finger.block, finger.at, finger.speed);
                }
            }
            Doing::Selecting => {
                self.tell(&finger.block, Command::Copy(Clipboard::Standard));
            }
        }
    }

    fn motion(
        &mut self,
        _: &Connection,
        _: &QueueHandle<App>,
        _: &WlTouch,
        time: u32,
        id: i32,
        position: (f64, f64),
    ) {
        let Some(finger) = self.seat.as_mut().and_then(|s| s.finger.as_mut()) else {
            return;
        };
        if finger.id != id {
            return;
        }
        let far = (position.0 - finger.start.0).hypot(position.1 - finger.start.1);
        if finger.doing == Doing::Nothing && far > STRAY {
            finger.doing = Doing::Scrolling;
            finger.at = position;
            finger.time = time;
        }
        let holding = match finger.doing {
            Doing::Scrolling => finger.holding.take(),
            _ => None,
        };
        let moved = finger.at.1 - position.1;
        let passed = f64::from(time.wrapping_sub(finger.time)).max(1.0);
        if finger.doing == Doing::Scrolling && moved != 0.0 {
            finger.speed = 0.6 * finger.speed + 0.4 * moved / passed;
        }
        (finger.at, finger.time) = (position, time);
        let (block, doing) = (finger.block.clone(), finger.doing);
        if let Some(token) = holding {
            self.handle.remove(token);
        }
        match doing {
            Doing::Nothing => {}
            Doing::Scrolling => {
                let lines = moved / self.line(&block);
                self.scroll_by(&block, position, lines);
            }
            Doing::Selecting => {
                let at = self.pointer(&block, position);
                self.tell(&block, Command::Motion(at));
            }
        }
    }

    fn shape(&mut self, _: &Connection, _: &QueueHandle<App>, _: &WlTouch, _: i32, _: f64, _: f64) {
    }

    fn orientation(&mut self, _: &Connection, _: &QueueHandle<App>, _: &WlTouch, _: i32, _: f64) {}

    fn cancel(&mut self, _: &Connection, _: &QueueHandle<App>, _: &WlTouch) {
        self.drop_finger();
    }
}

impl Dispatch2<ZwpTextInputV3, App> for Own {
    fn event(
        &self,
        app: &mut App,
        _: &ZwpTextInputV3,
        event: <ZwpTextInputV3 as Proxy>::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        use zwp_text_input_v3::Event as E;
        let Some(seat) = &mut app.seat else { return };
        match event {
            E::Enter { .. } => app.want_text(),
            E::Leave { .. } => {
                (seat.preedit, seat.commit, seat.placed) = (None, None, None);
                if let Some(input) = &seat.text_input {
                    input.disable();
                    input.commit();
                }
                for win in &mut app.windows {
                    win.preedit = None;
                }
            }
            E::PreeditString { text, .. } => seat.preedit = text,
            E::CommitString { text } => seat.commit = text,
            E::Done { .. } => {
                let (preedit, commit) = (seat.preedit.take(), seat.commit.take());
                let Some(block) = app.focus.clone() else {
                    return;
                };
                let mut commit = commit.filter(|t| !t.is_empty());
                if app.hinting()
                    && let Some(text) = commit.take()
                {
                    app.type_hint(&block, &text);
                }
                if let Some(text) = commit {
                    app.typed();
                    let key = keyboard::committed(&text);
                    app.send(
                        &block,
                        Request::Key {
                            block: block.clone(),
                            key,
                        },
                    );
                }
                let Some(win) = app.focused() else { return };
                if win.preedit != preedit {
                    win.preedit = preedit;
                    app.redraw(&block);
                }
            }
            _ => {}
        }
    }
}
