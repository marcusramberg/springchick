//! The drawers by the rail: one more client of each tool's socket, drawing
//! the model it is sent and sending back what was picked
//! (`docs/controls.md`). The clock's drawer is the one with no tool
//! (`clock.rs`). Drawn by `skia_gl::draw_drawer_overlay`.

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use sc_config::style::wash;
use sc_config::RailIcon;
use sc_controls_client::{Client, Event, Model};
use sc_controls_model::{
    manifest, Manifest, Message, PromptKind, Scope, Session, ShellVerb, Status, Tone, Verb,
};
use sc_controls_shell::{metrics, Fit, Hit, Key, Layout, Outcome, Shell, ShellAction, DESK_DIM};
use sc_controls_skia::Fonts;
use sc_layout::Rect;
use sc_skia::{fill, rgba, skia};
use skia_safe::{Canvas, RRect};
use smithay::input::keyboard::{keysyms as ks, Keysym, ModifiersState};
use smithay::wayland::selection::data_device::set_data_device_selection;
use tracing::{info, warn};

use crate::clock::{self, ClockState, CLOCK};
use crate::columns::RailForm;
use crate::pip::DragInput;
use crate::state::State;
use crate::ui_state::UiState;

/// The lit patch behind the icon of an open drawer, logical px.
const LIT: (f32, f32) = (22.0, 19.0);
const LIT_RADIUS: f32 = 3.0;
/// A press this far above or below an icon is still on it: half the gap.
const REACH: f32 = 6.0;

/// The tools whose icons the rail has had all along.
pub(crate) const WIFI: &str = "org.springchick.wifi";
pub(crate) const TAILSCALE: &str = "org.springchick.tailscale";
/// The battery, which is on the rail only while UPower reports one.
pub(crate) const BATTERY: &str = "org.springchick.battery";
/// The robot, which is on the rail only while an agent is listed.
pub(crate) const AGENTS: &str = "org.springchick.agents";
/// The rune, which is on the rail while there is an adapter.
pub(crate) const BLUETOOTH: &str = "org.springchick.bluetooth";
/// The speaker, which the volume keys also go to.
pub(crate) const SOUND: &str = "org.springchick.sound";
/// The screen on its stand, there while there is something to change.
pub(crate) const DISPLAYS: &str = "org.springchick.displays";
/// What turns on and off with no drawer of its own: airplane mode, the torch.
pub(crate) const SWITCHES: &str = "org.springchick.switches";
/// The tools with an icon on the rail.
const ON_THE_RAIL: [&str; 8] = [
    WIFI, TAILSCALE, BATTERY, AGENTS, BLUETOOTH, SOUND, DISPLAYS, SWITCHES,
];
/// The Displays drawer's slider, which the brightness keys move.
const BRIGHTNESS: &str = "brightness";
/// How soon the tool must answer a brightness key for the OSD to show it.
const BRIGHTNESS_OSD: Duration = Duration::from_secs(1);

/// The rail's icon for a tool, for those that have one there.
fn rail_icon(id: &str) -> Option<RailIcon> {
    match id {
        WIFI => Some(RailIcon::Wifi),
        TAILSCALE => Some(RailIcon::Tailscale),
        BATTERY => Some(RailIcon::Battery),
        AGENTS => Some(RailIcon::Agents),
        BLUETOOTH => Some(RailIcon::Bluetooth),
        SOUND => Some(RailIcon::Sound),
        DISPLAYS => Some(RailIcon::Displays),
        SWITCHES => Some(RailIcon::Switches),
        _ => None,
    }
}

/// The tool behind a rail icon, for those that have one.
pub(crate) fn tool_of(icon: RailIcon) -> Option<&'static str> {
    ON_THE_RAIL
        .into_iter()
        .find(|id| rail_icon(id) == Some(icon))
}

/// The Sound tool's row for the default output, which the volume keys step.
const VOLUME: &str = "volume";

/// The rail's guess at a volume key's step, as the Sound tool does it.
fn stepped(sound: sc_status::Sound, verb: &str) -> sc_status::Sound {
    let level = (sound.volume * 100.0).round() / 100.0;
    let volume = match verb {
        "more" if level >= 1.0 => level,
        "more" => (level + 0.05).min(1.0),
        "less" => (level - 0.05).max(0.0),
        _ => level,
    };
    sc_status::Sound {
        volume: (volume * 100.0).round() / 100.0,
        muted: match verb {
            "mute" => !sound.muted,
            _ => false,
        },
        failed: false,
    }
}

/// What text on the clipboard is offered as.
const TEXT: [&str; 5] = [
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "STRING",
    "TEXT",
];

/// How long a drawer asked for while its tool connects waits for the model.
const WANTED: Duration = Duration::from_secs(3);
/// A gone socket is retried after this long, then doubling up to `RETRY_MAX`.
const RETRY: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);

/// Where things stand with a tool's socket.
enum Link {
    /// Not asked for yet.
    Idle,
    Up {
        client: Client,
        events: Receiver<Event>,
    },
    /// Gone, or never there: when to try again, and the wait after that.
    Down { retry: Instant, wait: Duration },
}

struct Tool {
    manifest: Manifest,
    link: Link,
    /// `None` with nothing to control, or no tool.
    model: Option<Model>,
    /// Its drawer while the socket is gone or the tool has nothing to show.
    absent: Option<Model>,
    /// Why the tool has nothing to show, in its own words.
    why: Option<String>,
    /// And nothing a launcher should list either.
    unlisted: bool,
    /// It has just said so: a drawer open on it closes.
    vanished: bool,
    /// It has a field that nobody has answered or cancelled. Its drawer closes
    /// by hand alone: the rest of a password would go to the window behind.
    typed_into: bool,
    /// The Rex sessions it was last told of, on this connection.
    told: Option<Vec<Session>>,
}

/// A drawer that says its tool is absent and why.
fn absent(name: &str, reason: &str) -> Model {
    notice(name, format!("{name} isn't there: {reason}"))
}

/// A drawer for a tool that isn't installed, which says so: an icon that
/// does nothing when pressed says nothing at all.
fn not_installed(name: &str) -> Model {
    let (title, id) = match name {
        WIFI => ("Wi-Fi", WIFI),
        TAILSCALE => ("Tailscale", TAILSCALE),
        BATTERY => ("Battery", BATTERY),
        AGENTS => ("Agents", AGENTS),
        BLUETOOTH => ("Bluetooth", BLUETOOTH),
        SOUND => ("Sound", SOUND),
        DISPLAYS => ("Displays", DISPLAYS),
        SWITCHES => ("Switches", SWITCHES),
        other => (other, other),
    };
    notice(
        title,
        format!("{title} isn't installed: no tool called {id} was found"),
    )
}

/// A drawer with nothing in it but what went wrong, and the way out.
fn notice(title: &str, text: String) -> Model {
    Model {
        title: title.into(),
        verbs: vec![Verb {
            id: "close".into(),
            key: "esc".into(),
            label: "close".into(),
            scope: Scope::Drawer,
            shell: None,
        }],
        status: Some(Status {
            text,
            tone: Some(Tone::Failed),
        }),
        ..Model::default()
    }
}

impl Tool {
    fn new(manifest: Manifest) -> Tool {
        Tool {
            manifest,
            link: Link::Idle,
            model: None,
            absent: None,
            why: None,
            unlisted: false,
            vanished: false,
            typed_into: false,
            told: None,
        }
    }

    /// Takes in what the tool says it shows, or why it has nothing to show.
    fn take(&mut self, model: Option<Model>) {
        let why = model.as_ref().and_then(|model| model.absent.clone());
        self.unlisted = model.as_ref().is_some_and(|model| model.unlisted);
        if let Some(model) = model.as_ref().filter(|_| why.is_none()) {
            let prompt = model.prompt.as_ref();
            self.typed_into = prompt.is_some_and(|prompt| prompt.kind.typed());
        }
        self.vanished = why.is_some() && !self.typed_into && (self.vanished || self.why.is_none());
        self.absent = why.as_ref().map(|why| {
            let title = model.as_ref().map_or(&self.manifest.name, |m| &m.title);
            notice(title, why.clone())
        });
        self.model = model.filter(|model| model.absent.is_none());
        self.why = why;
    }

    fn lost(&mut self, reason: &str, now: Instant) {
        let wait = match self.link {
            Link::Down { wait, .. } => (wait * 2).min(RETRY_MAX),
            // Said once, not at every try.
            _ => {
                warn!(tool = self.manifest.id, reason, "drawer's tool is gone");
                RETRY
            }
        };
        self.link = Link::Down {
            retry: now + wait,
            wait,
        };
        self.model = None;
        self.why = None;
        self.unlisted = false;
        self.absent = Some(absent(&self.manifest.name, reason));
    }

    /// Connects, which is also what starts a tool systemd has a socket for.
    fn connect(&mut self, now: Instant) {
        let (tx, events) = mpsc::channel();
        let connected = sc_controls_client::connect(&self.manifest.socket_path(), move |event| {
            let _ = tx.send(event);
        });
        match connected {
            Ok(client) => {
                info!(tool = self.manifest.id, "drawer's tool connected");
                self.link = Link::Up { client, events };
                self.absent = None;
                self.told = None;
            }
            Err(e) => {
                use std::io::ErrorKind::{ConnectionRefused, NotFound};
                let reason = match e.kind() {
                    NotFound | ConnectionRefused => "nothing is listening on its socket".into(),
                    _ => e.to_string(),
                };
                self.lost(&reason, now)
            }
        }
    }

    /// Takes the tool's news, retrying its socket if `wanted`. True on change.
    fn poll(&mut self, now: Instant, wanted: bool) -> bool {
        let mut changed = false;
        let mut gone = None;
        if let Link::Up { events, .. } = &self.link {
            // Only the last model matters: a tool that sends them faster
            // than frames come is not drawn any faster.
            let mut models = Vec::new();
            for event in events.try_iter() {
                changed = true;
                match event {
                    Event::Model(model) => models.push(model.map(|model| *model)),
                    Event::Gone(reason) => gone = Some(reason),
                }
            }
            models.into_iter().for_each(|model| self.take(model));
        }
        if let Some(reason) = gone {
            self.lost(&reason, now);
        }
        if matches!(self.link, Link::Down { retry, .. } if wanted && now >= retry) {
            self.connect(now);
            changed = true;
        }
        changed
    }

    /// What its drawer shows: its model, or that it is absent.
    fn shown(&self) -> Option<&Model> {
        self.model.as_ref().or(self.absent.as_ref())
    }

    fn send(&mut self, messages: Vec<Message>) {
        let ends = |m: &Message| matches!(m, Message::Answer { .. } | Message::Cancel { .. });
        self.typed_into &= !messages.iter().any(ends);
        if let Link::Up { client, .. } = &self.link {
            messages
                .into_iter()
                .for_each(|message| client.send(message));
        }
    }

    fn visible(&self, open: bool) {
        if let Link::Up { client, .. } = &self.link {
            client.visible(open);
        }
    }

    /// Tells the tool which Rex sessions are attached here, if that changed.
    fn tell(&mut self, sessions: &[Session]) {
        if let Link::Up { client, .. } = &self.link {
            if self.told.as_deref() != Some(sessions) {
                client.sessions(sessions.to_vec());
                self.told = Some(sessions.to_vec());
            }
        }
    }

    /// The robot as the tool has it: lit while an agent is listed.
    fn robot(&self) -> Option<sc_status::Agents> {
        use sc_status::Antenna;
        let icon = self.model.as_ref()?.icon.as_object()?;
        let antenna = match icon.get("status").and_then(|s| s.as_str()) {
            Some("failed") => Some(Antenna::Failed),
            Some("attention") => Some(Antenna::NeedsYou),
            Some("progress") => Some(Antenna::Working),
            _ => None,
        };
        Some(sc_status::Agents { lit: true, antenna })
    }

    /// The rune as the tool has it: none without an adapter or its socket.
    fn rune(&self) -> Option<sc_status::Bluetooth> {
        use sc_status::{Alert, Radio};
        let icon = self.model.as_ref()?.icon.as_object()?;
        let radio = match icon.get("state").and_then(|s| s.as_str()) {
            Some("connected") => Radio::Connected,
            Some("idle") => Radio::Idle,
            _ => Radio::Off,
        };
        let status = match icon.get("status").and_then(|s| s.as_str()) {
            Some("failed") => Some(Alert::Failed),
            Some("attention") => Some(Alert::Attention),
            Some("progress") => Some(Alert::Progress),
            _ => None,
        };
        Some(sc_status::Bluetooth { radio, status })
    }

    /// The speaker as the Sound tool has it: none while PipeWire isn't running.
    fn speaker(&self) -> Option<sc_status::Sound> {
        let icon = self.model.as_ref()?.icon.as_object()?;
        Some(sc_status::Sound {
            volume: icon.get("volume")?.as_f64()? as f32,
            muted: icon.get("muted").and_then(|m| m.as_bool()).unwrap_or(false),
            failed: icon.get("status").and_then(|s| s.as_str()) == Some("failed"),
        })
    }

    /// Sends the Sound tool a volume key; returns what the speaker comes to.
    fn volume_key(&self, verb: &str, from: Option<sc_status::Sound>) -> Option<sc_status::Sound> {
        let model = self.model.as_ref()?;
        model.verb(verb)?;
        model.row(VOLUME)?;
        let speaker = from.or(self.speaker())?;
        let Link::Up { client, .. } = &self.link else {
            return None;
        };
        client.send(Message::Act {
            row: Some(VOLUME.into()),
            verb: verb.into(),
        });
        Some(stepped(speaker, verb))
    }

    /// The screen on its stand as the tool has it: `Some(None)` when it
    /// has nothing to change, `None` before it has said anything.
    fn screens(&self) -> Option<Option<sc_status::Displays>> {
        use sc_status::Alert;
        if self.why.is_some() {
            return Some(None);
        }
        let icon = self.model.as_ref()?.icon.as_object()?;
        let alert = match icon.get("status").and_then(|s| s.as_str()) {
            Some("failed") => Some(Alert::Failed),
            Some("attention") => Some(Alert::Attention),
            _ => None,
        };
        let external = icon.get("external").and_then(|e| e.as_bool()) == Some(true);
        Some(Some(sc_status::Displays { external, alert }))
    }

    /// Whether the Switches tool has anything to switch.
    fn switches(&self) -> bool {
        let icon = self.model.as_ref().map(|model| &model.icon);
        icon.is_some_and(|icon| icon.is_object())
    }

    /// The brightness slider's level, while the drawer has one.
    fn brightness(&self) -> Option<f32> {
        self.model.as_ref()?.row(BRIGHTNESS)?.level
    }
}

#[derive(Default)]
pub(crate) struct DrawerState {
    /// The tools installed, from when the rail first shows.
    tools: Vec<Tool>,
    started: bool,
    /// The open drawer: whose it is by id, and its selection, keys and typing.
    open: Option<(String, Shell)>,
    /// The clock's drawer, open in place of any tool's.
    pub(crate) clock: ClockState,
    /// Asked for before its tool had said anything.
    wanted: Option<(String, Instant)>,
    /// Asked for by a name no installed tool has, and a drawer that says so.
    missing: Option<(String, Model)>,
    fonts: Option<Fonts>,
    ticked: Option<Instant>,
    moving: bool,
    /// What holds one of the open drawer's sliders, and so has every move.
    sliding: Option<DragInput>,
    /// A finger down on a phone's drawer, which picks when it lifts unless
    /// it has dragged the list by then.
    resting: Option<Resting>,
    /// The speaker as the Sound tool last said it.
    speaker: Option<sc_status::Sound>,
    /// When a volume key last put its guess on the rail, ahead of the tool.
    guessed: Option<Instant>,
    /// A brightness key pressed with no drawer open: the OSD shows the answer.
    brightness_osd: Option<(Instant, Option<f32>)>,
}

struct Resting {
    finger: DragInput,
    hit: Hit,
    /// Where it came down, and its height at the last move.
    from: (f32, f32),
    y: f32,
    dragged: bool,
}

/// How far a finger moves on a drawer, logical px, before it drags the list.
const DRAG_SLOP: f32 = 8.0;

/// A volume key's guess stands this long without word from the tool, then
/// the rail shows what the tool last said, even if that hasn't changed: a
/// mute pressed twice, or a change that failed, says nothing new.
const GUESS: Duration = Duration::from_millis(700);

/// Whether the rail takes `said`: it is news since `last`, or a guess is stale.
fn heed(
    said: Option<sc_status::Sound>,
    last: Option<sc_status::Sound>,
    guessed: Option<Instant>,
    now: Instant,
) -> bool {
    said != last || guessed.is_some_and(|at| now.saturating_duration_since(at) >= GUESS)
}

impl DrawerState {
    fn held_by(&self, grip: DragInput) -> bool {
        self.sliding == Some(grip)
    }

    /// `grip` lifted: true when it was holding a slider, which it no longer is.
    fn let_go(&mut self, grip: DragInput) -> bool {
        let held = self.held_by(grip);
        if held {
            self.sliding = None;
        }
        held
    }
}

impl DrawerState {
    /// No tools found yet, and the clock's drawer as `[clock]` has it.
    pub fn with_clock(config: &sc_config::Clock) -> Self {
        DrawerState {
            clock: ClockState::new(config),
            ..DrawerState::default()
        }
    }

    /// Reads the manifests again: a tool installed since is found, one
    /// removed is let go, and the rest keep their sockets.
    pub fn rescan(&mut self) {
        if !self.started {
            return;
        }
        let mut found = manifest::manifests();
        self.tools.retain(|tool| found.contains(&tool.manifest));
        found.retain(|m| !self.tools.iter().any(|tool| tool.manifest.id == m.id));
        self.tools.extend(found.into_iter().map(Tool::new));
    }

    /// The tools whose drawers the omnibar lists by name: all but those with a
    /// row of their own or nothing installed to control. One with nothing to
    /// show just now is listed with why.
    pub fn rows(&self) -> Vec<(String, String)> {
        let listed = |tool: &&Tool| tool.manifest.id != WIFI && !tool.unlisted;
        let row = |tool: &Tool| {
            let name = tool.manifest.name.to_lowercase();
            let name = match &tool.why {
                Some(why) => format!("{name} · {why}"),
                None => name,
            };
            (tool.manifest.id.clone(), name)
        };
        self.tools.iter().filter(listed).map(row).collect()
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some() || self.clock.open.is_some()
    }

    /// The rail icon of the tool whose drawer is open.
    pub fn open_icon(&self) -> Option<RailIcon> {
        self.open.as_ref().and_then(|(id, _)| rail_icon(id))
    }

    /// What the open drawer waits to have typed, such as a password.
    fn asked_kind(&self) -> Option<PromptKind> {
        let prompt = |(id, _): &(String, Shell)| self.shown(id)?.prompt.as_ref();
        self.open
            .as_ref()
            .and_then(prompt)
            .map(|prompt| prompt.kind)
    }

    /// Whether the open drawer waits for something typed: a password. On a
    /// phone digits are pressed in the drawer itself.
    pub fn asks_typing(&self, phone: bool) -> bool {
        self.asked_kind()
            .is_some_and(|kind| kind.typed() && !(phone && kind == PromptKind::Number))
    }

    /// Opening, or its switch's knob on the way over.
    pub fn is_moving(&self) -> bool {
        self.is_open() && self.moving
    }

    /// The tool called `name`: by id, short name or its name as read.
    fn find(&self, name: &str) -> Option<usize> {
        self.tools.iter().position(|tool| tool.manifest.is(name))
    }

    fn tool(&self, id: &str) -> Option<&Tool> {
        self.tools.iter().find(|tool| tool.manifest.id == id)
    }

    /// What the drawer `id` shows, if only that its tool is absent or unknown.
    fn shown(&self, id: &str) -> Option<&Model> {
        match self.tool(id) {
            Some(tool) => tool.shown(),
            None => self
                .missing
                .as_ref()
                .filter(|(name, _)| name == id)
                .map(|(_, model)| model),
        }
    }

    /// The open drawer's shell and what it shows.
    fn parts(&mut self) -> Option<(&mut Shell, &Model)> {
        let (id, shell) = self.open.as_mut()?;
        let model = match self.tools.iter().find(|tool| tool.manifest.id == *id) {
            Some(tool) => tool.shown()?,
            None => self
                .missing
                .as_ref()
                .filter(|(name, _)| name == id)
                .map(|(_, model)| model)?,
        };
        Some((shell, model))
    }

    /// Sends the open drawer's tool what was picked.
    fn send(&mut self, messages: Vec<Message>) {
        let open = self.open.as_ref().map(|(id, _)| id);
        let tool = |tool: &&mut Tool| Some(&tool.manifest.id) == open;
        if let Some(tool) = self.tools.iter_mut().find(tool) {
            tool.send(messages);
        }
    }

    /// Plex Mono for the drawer's text; Inter where the design has Plex
    /// Sans, which springchick does not carry.
    fn fonts(&mut self) -> Option<Fonts> {
        if self.fonts.is_none() {
            self.fonts = Some(Fonts {
                mono: sc_fonts::typeface(sc_fonts::PLEX_MONO, "monospace")?,
                sans: sc_fonts::typeface(sc_fonts::INTER, "sans-serif")?,
                sans_semibold: sc_fonts::typeface(sc_fonts::INTER_SEMIBOLD, "sans-serif")?,
            });
        }
        self.fonts.clone()
    }
}

/// What is on a drawer's sheet: a tool's model laid out, or the clock.
enum Sheet {
    Tool(Layout),
    Clock(sc_controls_shell::clock::Layout),
}

impl Sheet {
    /// What is at a point, from the drawer's top left.
    fn hit(&self, x: f32, y: f32) -> Hit {
        match self {
            Sheet::Tool(layout) => layout.hit(x, y),
            Sheet::Clock(layout) => layout.hit(x, y),
        }
    }
}

/// What the renderer needs for one frame.
pub(crate) struct DrawerView {
    sheet: Sheet,
    fonts: Fonts,
    /// The drawer's top left, physical px.
    at: (f32, f32),
    /// The opening's offset and opacity.
    entering: (f32, f32),
    /// What dims behind it: the desktop beside the rail, or a phone's
    /// screen between its bar and its foot.
    desk: Rect,
    /// The patch behind the icon that opened it.
    lit: Option<Rect>,
}

fn theme(theme: &sc_config::Theme) -> sc_controls_skia::Theme {
    sc_controls_skia::Theme {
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

/// The desktop dimmed beside a rail that stays lit, the icon's patch, and
/// the drawer.
pub(crate) fn draw(canvas: &Canvas, view: &DrawerView, colours: &sc_config::Theme, scale: f32) {
    let (_, shown) = view.entering;
    canvas.draw_rect(skia(view.desk), &fill(rgba(0, (1.0 - DESK_DIM) * shown)));
    if let Some(lit) = view.lit {
        let radius = LIT_RADIUS * scale;
        let paint = fill(rgba(colours.foreground, wash::HAIRLINE));
        canvas.draw_rrect(RRect::new_rect_xy(skia(lit), radius, radius), &paint);
    }
    canvas.save();
    canvas.translate(view.at);
    let theme = theme(colours);
    let (fonts, entering) = (&view.fonts, view.entering);
    match &view.sheet {
        Sheet::Tool(layout) => {
            sc_controls_skia::drawer(canvas, layout, fonts, &theme, scale, entering)
        }
        Sheet::Clock(layout) => {
            sc_controls_skia::clock(canvas, layout, fonts, &theme, scale, entering)
        }
    }
    canvas.restore();
}

/// A keysym as a drawer takes it: its own few keys, and characters.
fn key(sym: Keysym, mods: &ModifiersState) -> Option<Key> {
    match sym.raw() {
        ks::KEY_Escape => Some(Key::Escape),
        ks::KEY_Return | ks::KEY_KP_Enter => Some(Key::Enter),
        ks::KEY_Up => Some(Key::Up),
        ks::KEY_Down => Some(Key::Down),
        ks::KEY_BackSpace => Some(Key::Backspace),
        _ if mods.ctrl || mods.alt => None,
        _ => sym.key_char().filter(|c| !c.is_control()).map(Key::Char),
    }
}

impl State {
    /// Finds the tools when the rail first shows, so a phone never looks,
    /// and takes their news.
    pub(crate) fn poll_drawer(&mut self, rail_shown: bool) {
        let now = Instant::now();
        self.poll_clock(rail_shown);
        let drawer = &mut self.drawer;
        if !drawer.started {
            if !rail_shown {
                return;
            }
            drawer.started = true;
            drawer.rescan();
            // The tools with an icon on the rail are kept in touch with,
            // so a drawer is there the moment its icon is pressed.
            for tool in &mut drawer.tools {
                if rail_icon(&tool.manifest.id).is_some() {
                    tool.connect(now);
                }
            }
        }
        let open = drawer.open.as_ref().map(|(id, _)| id.clone());
        let wanted = drawer.wanted.as_ref().map(|(id, _)| id.clone());
        let mut changed = false;
        let mut vanished = false;
        for tool in &mut drawer.tools {
            let is = |id: &Option<String>| id.as_ref() == Some(&tool.manifest.id);
            let (opened, kept) = (
                is(&open),
                is(&open) || is(&wanted) || rail_icon(&tool.manifest.id).is_some(),
            );
            changed |= tool.poll(now, kept) && opened;
            // What it showed has gone from under an open drawer.
            vanished |= std::mem::take(&mut tool.vanished) && opened;
        }
        // The Agents tool hears which sessions are attached here, and the
        // robot shows what it lists.
        let sessions = self.rex_attached();
        let listed = self
            .rail_status
            .order
            .as_ref()
            .is_some_and(|o| o.contains(&RailIcon::Agents));
        let drawer = &mut self.drawer;
        let robot = match drawer.tools.iter_mut().find(|t| t.manifest.id == AGENTS) {
            Some(tool) => {
                tool.tell(&sessions);
                tool.robot()
            }
            None => None,
        };
        let ghost = sc_status::Agents {
            lit: false,
            antenna: None,
        };
        if self
            .rail_status
            .set_agents(robot.or(listed.then_some(ghost)))
        {
            self.needs_render = true;
        }
        // And the rune is the Bluetooth tool's.
        let tools = &self.drawer.tools;
        let rune = tools.iter().find(|t| t.manifest.id == BLUETOOTH);
        if self.rail_status.set_bluetooth(rune.and_then(Tool::rune)) {
            self.needs_render = true;
        }
        // The speaker shows what the Sound tool says, and so does a volume
        // meter a key has just put up.
        // Only news counts: a key's step shows until the tool says.
        let speaker = self.drawer.tool(SOUND).map(Tool::speaker);
        let (last, guessed) = (self.drawer.speaker, self.drawer.guessed);
        if let Some(speaker) = speaker.filter(|s| heed(*s, last, guessed, now)) {
            self.drawer.speaker = speaker;
            self.drawer.guessed = None;
            if self.rail_status.set_sound(speaker) {
                if let Some(s) = speaker {
                    let level = crate::osd::Level::Volume;
                    self.osd.refresh(level, s.volume, s.muted, now);
                }
                self.needs_render = true;
            }
        }
        // The screen on its stand is the Displays tool's to say, and the
        // brightness keys' level comes back from it.
        let displays = self.drawer.tool(DISPLAYS);
        let screens = displays.and_then(Tool::screens);
        let level = displays.and_then(Tool::brightness);
        if self.rail_status.tell_displays(screens) {
            self.needs_render = true;
        }
        let switches = self.drawer.tool(SWITCHES).is_some_and(Tool::switches);
        if self.rail_status.set_switches(switches) {
            self.needs_render = true;
        }
        if let Some((at, before)) = self.drawer.brightness_osd {
            if at.elapsed() > BRIGHTNESS_OSD {
                self.drawer.brightness_osd = None;
            } else if let Some(level) = level.filter(|l| Some(*l) != before) {
                self.drawer.brightness_osd = None;
                self.osd
                    .show(crate::osd::Level::Brightness, level, false, now);
                self.needs_render = true;
            }
        }
        // Nothing to control any more, the rail gone or the screen locked:
        // an open drawer closes. A tool whose socket went stays, to say so.
        let drawer = &mut self.drawer;
        let gone = open.as_ref().is_some_and(|id| drawer.shown(id).is_none()) || vanished;
        if open.is_some() && (gone || !rail_shown || self.session_lock.is_locked()) {
            // Nobody closed it: a switch of screens that made the rail go
            // (a narrow panel now main) is left to its tool's countdown.
            self.put_drawer_away();
        } else if changed {
            self.needs_render = true;
        }
        // A tool connected to by the press that asked for its drawer has
        // said what it shows by now, or never will.
        if let Some((id, at)) = self.drawer.wanted.take() {
            let ready = self
                .drawer
                .tool(&id)
                .is_some_and(|tool| tool.shown().is_some());
            if ready {
                self.toggle_drawer(&id);
            } else if at.elapsed() < WANTED {
                self.drawer.wanted = Some((id, at));
            }
        }
    }

    /// A volume key (`more`, `less` or `mute`), through the Sound tool. Hands
    /// back what the speaker comes to, for the meter, or `None` with no tool to
    /// take it. With the Sound drawer open its slider moves and no meter shows.
    pub(crate) fn sound_key(&mut self, verb: &str) -> Option<sc_status::Sound> {
        // Keys pressed faster than the tool answers step from the last guess.
        let from = self.drawer.guessed.and(self.rail_status.status.sound);
        let speaker = self.drawer.tool(SOUND)?.volume_key(verb, from)?;
        self.drawer.guessed = Some(Instant::now());
        let open = self.drawer.open.as_ref().is_some_and(|(id, _)| id == SOUND);
        if !open {
            let level = crate::osd::Level::Volume;
            self.osd
                .show(level, speaker.volume, speaker.muted, Instant::now());
        }
        if self.rail_status.set_sound(Some(speaker)) || open {
            self.needs_render = true;
        }
        Some(speaker)
    }

    /// The clock's news: a zone change, a new minute, and each second its
    /// drawer is open.
    fn poll_clock(&mut self, rail_shown: bool) {
        let zone = self.drawer.clock.poll(rail_shown);
        let open = self.drawer.clock.open.is_some();
        let (unix, _) = crate::rail_status::wall();
        let second = open && self.drawer.clock.stale(unix);
        let minute = rail_shown && self.rail_status.stale(unix);
        let mut changed = second || zone && open;
        if zone || second || minute {
            changed |= self.rail_status.retime();
        }
        if open && (!rail_shown || self.session_lock.is_locked()) {
            self.close_drawer();
        } else if changed {
            self.needs_render = true;
        }
    }

    /// Opens the clock's drawer under the rail's clock, in place of any
    /// other, or closes it when it is the one open.
    pub(crate) fn toggle_clock(&mut self) {
        self.drawer.wanted = None;
        let was = self.drawer.clock.open.is_some();
        self.close_drawer();
        if was || self.rail_column().is_none() || self.session_lock.is_locked() {
            return;
        }
        self.close_omnibar();
        self.drawer.clock.open();
        self.drawer.ticked = None;
        self.drawer.moving = true;
        self.needs_render = true;
    }

    /// Opens the drawer of the tool called `name` by the rail, in place of
    /// any other, or closes it when it is the one open. The clock's goes
    /// by `clock`.
    pub(crate) fn toggle_drawer(&mut self, name: &str) {
        if name == CLOCK {
            return self.toggle_clock();
        }
        self.drawer.wanted = None;
        let was = self.drawer.open.as_ref().map(|(id, _)| id.clone());
        self.close_drawer();
        if self.rail_rect().is_none() || self.session_lock.is_locked() {
            return;
        }
        // A tool installed since the last look is looked for once more.
        if self.drawer.find(name).is_none() {
            self.drawer.rescan();
        }
        let Some(at) = self.drawer.find(name) else {
            // Its drawer says so, where the press was.
            info!(name, "no tool by that name is installed");
            if was.as_deref() != Some(name) {
                self.drawer.missing = Some((name.to_string(), not_installed(name)));
                self.open_drawer(name.to_string());
            }
            return;
        };
        self.drawer.missing = None;
        let tool = &mut self.drawer.tools[at];
        let id = tool.manifest.id.clone();
        if was.as_ref() == Some(&id) {
            return;
        }
        if !matches!(tool.link, Link::Up { .. }) {
            tool.connect(Instant::now());
        }
        if tool.shown().is_none() {
            // Just connected: its model is on its way.
            self.drawer.wanted = Some((id, Instant::now()));
            return;
        }
        tool.visible(true);
        self.open_drawer(id);
    }

    fn open_drawer(&mut self, id: String) {
        self.close_omnibar();
        self.drawer.open = Some((id, Shell::default()));
        self.drawer.ticked = None;
        self.drawer.moving = true;
        self.needs_render = true;
    }

    /// A brightness key: the Displays tool steps the backlight, and the OSD
    /// shows the level it comes back with unless its drawer is open. False
    /// with no tool to ask, for the shell to set the backlight itself.
    pub(crate) fn brightness_key(&mut self, up: bool) -> bool {
        let Some(tool) = self.drawer.tool(DISPLAYS) else {
            return false;
        };
        let Link::Up { client, .. } = &tool.link else {
            return false;
        };
        let Some(before) = tool.brightness() else {
            return false;
        };
        client.send(Message::Act {
            row: Some(BRIGHTNESS.into()),
            verb: if up { "more" } else { "less" }.into(),
        });
        let open = self
            .drawer
            .open
            .as_ref()
            .is_some_and(|(id, _)| id == DISPLAYS);
        self.drawer.brightness_osd = (!open).then(|| (Instant::now(), Some(before)));
        true
    }

    /// Closes the drawer; what was open in it is cancelled, and nothing
    /// typed is kept.
    pub(crate) fn close_drawer(&mut self) {
        self.shut_drawer(true);
    }

    /// The drawer goes without anyone closing it: as `close_drawer`, but a
    /// change waiting to be kept is left to its tool's clock.
    fn put_drawer_away(&mut self) {
        self.shut_drawer(false);
    }

    fn shut_drawer(&mut self, by_hand: bool) {
        self.drawer.sliding = None;
        self.drawer.resting = None;
        if let Some((shell, model)) = self.drawer.parts() {
            // A slider let go by closing still ends where it was.
            let mut messages = shell.release().messages;
            messages.extend(match by_hand {
                true => shell.close(model),
                false => shell.put_away(model),
            });
            self.drawer.send(messages);
        }
        if let Some((id, _)) = self.drawer.open.take() {
            if let Some(tool) = self.drawer.tool(&id) {
                tool.visible(false);
            }
            self.drawer.missing = None;
            self.needs_render = true;
        }
        if self.drawer.clock.open.take().is_some() {
            self.needs_render = true;
        }
    }

    /// Every key while a drawer is open lands here instead of a client.
    pub(crate) fn drawer_key(&mut self, sym: Keysym, mods: &ModifiersState) {
        let Some(key) = key(sym, mods) else {
            return;
        };
        // Escape is the clock's only key.
        if let Some(clock) = &mut self.drawer.clock.open {
            if clock.key(key).close {
                self.close_drawer();
            }
            return;
        }
        let Some((shell, model)) = self.drawer.parts() else {
            return;
        };
        let outcome = shell.key(model, key);
        if self.drawer_did(outcome) {
            self.close_drawer();
        }
        self.needs_render = true;
    }

    /// Carries out what a key or press came to. True when the drawer closes.
    fn drawer_did(&mut self, outcome: Outcome) -> bool {
        self.drawer.send(outcome.messages);
        for ShellAction { verb, value } in outcome.shell {
            match verb {
                // Straight onto the clipboard, and not into the ledger of
                // what was copied: a login link is a secret until used.
                ShellVerb::Copy => {
                    let clip = TEXT.map(|mime| (mime.to_string(), value.clone().into_bytes()));
                    let types = TEXT.map(String::from).to_vec();
                    let (dh, seat) = (self.dh.clone(), self.seat.clone());
                    set_data_device_selection(
                        &dh,
                        &seat,
                        types,
                        std::sync::Arc::new(clip.to_vec()),
                    );
                }
                // The shell crate lets through only links to the web.
                ShellVerb::Open => self.xdg_open(&value),
                // A Rex block, by its id: its window, on its workspace.
                ShellVerb::Focus => self.focus_rex_block(&value),
            }
        }
        outcome.close
    }

    /// While open every press is the drawer's: anywhere outside it closes it
    /// without reaching beneath, but for a workspace's dot. `grip` is what may
    /// drag a slider from here: the left button or a finger.
    pub(crate) fn drawer_press(&mut self, x: f32, y: f32, grip: Option<DragInput>) -> bool {
        let Some(view) = self.drawer_view(Instant::now()) else {
            return false;
        };
        let scale = self.dpi as f32;
        let hit = view
            .sheet
            .hit((x - view.at.0) / scale, (y - view.at.1) / scale);
        // Nothing in the clock's drawer is pressed: a day is not a button.
        if let Some(clock) = &mut self.drawer.clock.open {
            if !clock.click(&hit).close {
                return true;
            }
            self.close_drawer();
            return self.rail_dot_at(x, y).is_none();
        }
        // On a slider's bar the press sets the level, and the moves after
        // it drag it.
        let level = match (&hit, &view.sheet, grip) {
            (Hit::Slider(id), Sheet::Tool(layout), Some(_)) => layout
                .level_at(id, (x - view.at.0) / scale)
                .map(|level| (id.clone(), level)),
            _ => None,
        };
        // A phone's keyboard types into the drawer's prompt, under it.
        let phone = self.rail_form() == RailForm::Bar;
        if hit == Hit::Outside && phone && self.on_layer(x, y) {
            return false;
        }
        // The open drawer's own pad puts it away; another pad, the handle
        // and a workspace's dot get the press once it is closed.
        let own = self.drawer.open_icon();
        let pad = self.toolbar_icon_at(x, y);
        let held = self.drawer.sliding.is_some();
        let Some((shell, model)) = self.drawer.parts() else {
            return false;
        };
        if let Some(((id, level), grip)) = level.zip(grip) {
            // A second finger on a slider already held does nothing.
            if held {
                return true;
            }
            let outcome = shell.slide(model, &id, level);
            if outcome.handled {
                self.drawer.sliding = Some(grip);
            }
            self.drawer.send(outcome.messages);
            self.needs_render = true;
            return true;
        }
        // The pad's keys act on the way down: the next finger comes before
        // the last one has gone.
        let pressed = matches!(hit, Hit::Key(_));
        // On a phone a finger on the sheet may be about to drag its list.
        if let (Some(finger @ DragInput::Touch(_)), true, true) =
            (grip, phone && !pressed, hit != Hit::Outside)
        {
            self.drawer.resting = Some(Resting {
                finger,
                hit,
                from: (x, y),
                y,
                dragged: false,
            });
            return true;
        }
        let outcome = shell.click(model, &hit);
        self.needs_render = true;
        if self.drawer_did(outcome) {
            self.close_drawer();
            let beneath = self.rail_dot_at(x, y).is_some() || self.on_toolbar(x, y);
            return !beneath || (pad.is_some() && pad == own);
        }
        true
    }

    /// The grip that took hold of a slider moved: the bar follows it, wherever
    /// it has gone. True while there is a slider to move, so the move goes
    /// nowhere else.
    pub(crate) fn drawer_slide(&mut self, x: f32, y: f32, grip: DragInput) -> bool {
        if self.drawer_drag(x, y, grip) {
            return true;
        }
        if !self.drawer.held_by(grip) {
            return false;
        }
        let Some(view) = self.drawer_view(Instant::now()) else {
            self.drawer.sliding = None;
            return false;
        };
        let scale = self.dpi as f32;
        let Some((shell, model)) = self.drawer.parts() else {
            return false;
        };
        let Some(id) = shell.sliding().map(|(id, _)| id.to_string()) else {
            return false;
        };
        let level = match &view.sheet {
            Sheet::Tool(layout) => layout.level_at(&id, (x - view.at.0) / scale),
            Sheet::Clock(_) => None,
        };
        if let Some(level) = level {
            let messages = shell.slide(model, &id, level).messages;
            self.drawer.send(messages);
        }
        self.needs_render = true;
        true
    }

    /// The finger resting on a phone's drawer moved: past the slop it drags
    /// the list, and no longer picks what it came down on.
    fn drawer_drag(&mut self, x: f32, y: f32, grip: DragInput) -> bool {
        let scale = self.dpi as f32;
        let Some(resting) = self.drawer.resting.as_mut().filter(|r| r.finger == grip) else {
            return false;
        };
        let far = (x - resting.from.0).hypot(y - resting.from.1) > DRAG_SLOP * scale;
        resting.dragged |= far;
        let dy = (resting.y - y) / scale;
        if resting.dragged {
            resting.y = y;
            if let Some((shell, _)) = self.drawer.parts() {
                shell.scroll_by(dy);
            }
            self.needs_render = true;
        }
        true
    }

    /// The finger resting on a phone's drawer lifted: it picks what it came
    /// down on, unless it dragged the list.
    fn drawer_lift(&mut self, grip: DragInput) -> bool {
        if self
            .drawer
            .resting
            .as_ref()
            .is_none_or(|r| r.finger != grip)
        {
            return false;
        }
        let Some(resting) = self.drawer.resting.take().filter(|r| !r.dragged) else {
            return true;
        };
        let Some((shell, model)) = self.drawer.parts() else {
            return true;
        };
        let outcome = shell.click(model, &resting.hit);
        self.needs_render = true;
        if self.drawer_did(outcome) {
            self.close_drawer();
        }
        true
    }

    /// The finger or button lifted from a slider: the tool hears where it
    /// was let go. True when `grip` was dragging one; any other lift is
    /// someone else's.
    pub(crate) fn drawer_release(&mut self, grip: DragInput) -> bool {
        if self.drawer_lift(grip) {
            return true;
        }
        if !self.drawer.let_go(grip) {
            return false;
        }
        if let Some((shell, _)) = self.drawer.parts() {
            let messages = shell.release().messages;
            self.drawer.send(messages);
        }
        self.needs_render = true;
        true
    }

    /// The touches were cancelled, and no lift will follow: a slider held
    /// by a finger is let go where it was, so the tool hears the last level
    /// and the next finger in that slot doesn't find it still held.
    pub(crate) fn drawer_touch_cancelled(&mut self) {
        self.drawer.resting = None;
        if let Some(finger @ DragInput::Touch(_)) = self.drawer.sliding {
            self.drawer_release(finger);
        }
    }

    /// The rail icon the tool `id`'s drawer opens from, physical px: on the
    /// rail's column, or on a phone's toolbar while that is up.
    fn drawer_icon(&self, id: &str) -> Option<Rect> {
        let icon = rail_icon(id)?;
        if self.rail_form() == RailForm::Bar {
            return self.toolbar_pad(icon);
        }
        let rail = self.rail_column()?;
        let scale = self.dpi as f32;
        let size = (rail.w / scale, rail.h / scale);
        let status = &self.rail_status.status;
        let order = self.rail_status.order.as_deref();
        let slots = sc_status::rail::slots(size, status, order);
        let slot = slots.into_iter().find(|s| s.icon == icon)?;
        Some(Rect {
            x: slot.x * scale,
            y: slot.y * scale,
            w: slot.w * scale,
            h: slot.h * scale,
        })
    }

    /// The tool whose drawer a press here opens, or closes: on its icon,
    /// across the rail's width. Without the tool the drawer says so.
    pub(crate) fn drawer_icon_at(&self, x: f32, y: f32) -> Option<&'static str> {
        let reach = REACH * self.dpi as f32;
        self.rail_column().filter(|r| r.contains(x, y))?;
        let under = |id: &&str| {
            let icon = self.drawer_icon(id);
            icon.is_some_and(|i| y >= i.y - reach && y < i.y + i.h + reach)
        };
        ON_THE_RAIL.into_iter().find(under)
    }

    /// Whether a press here is on the rail's clock, which opens its drawer
    /// or closes it: across the rail's width, down to half way to the dots.
    pub(crate) fn clock_at(&self, x: f32, y: f32) -> bool {
        let reach = clock::REACH * self.dpi as f32;
        self.rail_column()
            .is_some_and(|r| r.contains(x, y) && y < reach)
    }

    /// The clock's drawer this frame, hanging from the clock, tops level.
    fn clock_view(&mut self, now: Instant) -> Option<DrawerView> {
        let rail = self.rail_column()?;
        let fonts = self.drawer.fonts()?;
        let scale = self.dpi as f32;
        let (width, height) = self.output_size_f();
        let margin = metrics::MARGIN * scale;
        let lit = clock::lit(rail.w, scale);
        let ticked = self.drawer.ticked.replace(now);
        let dt = ticked.map_or(0.0, |at| now.saturating_duration_since(at).as_secs_f32());
        let wall = crate::rail_status::wall();
        let (layout, entering, moving) = self.drawer.clock.view(wall, dt, &fonts)?;
        self.drawer.moving = moving;
        Some(DrawerView {
            sheet: Sheet::Clock(layout),
            fonts,
            at: (rail.w + margin, lit.y.max(margin)),
            entering,
            desk: Rect {
                x: rail.w,
                y: 0.0,
                w: width - rail.w,
                h: height,
            },
            lit: Some(lit),
        })
    }

    /// The open drawer this frame: its foot level with its icon, or the
    /// rail's foot without one, growing up to a margin under the output's
    /// top.
    pub(crate) fn drawer_view(&mut self, now: Instant) -> Option<DrawerView> {
        if self.drawer.clock.open.is_some() {
            return self.clock_view(now);
        }
        if self.rail_form() == RailForm::Bar {
            return self.sheet_view(now);
        }
        let (id, _) = self.drawer.open.as_ref()?;
        let rail = self.rail_column()?;
        let icon = self.drawer_icon(id);
        let fonts = self.drawer.fonts()?;
        let scale = self.dpi as f32;
        let (width, height) = self.output_size_f();
        let margin = metrics::MARGIN * scale;
        let lit = icon.map(|i| {
            let (w, h) = (LIT.0 * scale, LIT.1 * scale);
            Rect {
                x: (i.x + i.w / 2.0 - w / 2.0).round(),
                y: (i.y + i.h / 2.0 - h / 2.0).round(),
                w,
                h,
            }
        });
        let foot = lit.map_or(height - margin, |l| (l.y + l.h).min(height - margin));

        let ticked = self.drawer.ticked.replace(now);
        let dt = ticked.map_or(0.0, |at| now.saturating_duration_since(at).as_secs_f32());
        let (shell, model) = self.drawer.parts()?;
        let moving = shell.tick(dt);
        // A slider's level held back while dragging, now its turn has come.
        let due = shell.due();
        let layout = shell.layout(model, &fonts, (foot - margin) / scale);
        let entering = shell.entering();
        self.drawer.send(due);
        self.drawer.moving = moving;
        let at = (rail.w + margin, (foot - layout.height * scale).round());
        Some(DrawerView {
            entering,
            sheet: Sheet::Tool(layout),
            fonts,
            at,
            desk: Rect {
                x: rail.w,
                y: 0.0,
                w: width - rail.w,
                h: height,
            },
            lit,
        })
    }

    /// The open drawer on a phone: a sheet across the screen, standing on
    /// the foot or on the keyboard, and no taller than what is under the
    /// rail's bar.
    fn sheet_view(&mut self, now: Instant) -> Option<DrawerView> {
        let (id, _) = self.drawer.open.as_ref()?;
        let bar = self.rail_rect()?;
        let lit = self.drawer_icon(id);
        let fonts = self.drawer.fonts()?;
        let scale = self.dpi as f32;
        let (width, height) = self.output_size_f();
        let margin = metrics::MARGIN * scale;
        // Over an app there is no foot, only the pill's band.
        let stood_on = matches!(self.ui, UiState::Home { .. } | UiState::Switcher { .. });
        let band = sc_layout::bar_rect(width, height).y;
        let foot = self.foot_rect().filter(|_| stood_on).map_or(band, |f| f.y);
        let usable = self.layers.usable(self.dpi);
        let floor = foot.min(usable.y + usable.h) - margin;
        let ceiling = bar.h + margin;

        let keys = self.hw_keyboard;
        let ticked = self.drawer.ticked.replace(now);
        let dt = ticked.map_or(0.0, |at| now.saturating_duration_since(at).as_secs_f32());
        let (shell, model) = self.drawer.parts()?;
        shell.fit = Fit::phone(width / scale, keys);
        let moving = shell.tick(dt);
        let due = shell.due();
        let layout = shell.layout(model, &fonts, (floor - ceiling) / scale);
        let entering = shell.entering();
        self.drawer.send(due);
        self.drawer.moving = moving;
        let at = (
            ((width - layout.width * scale) / 2.0).round(),
            (floor - layout.height * scale).round(),
        );
        Some(DrawerView {
            entering,
            sheet: Sheet::Tool(layout),
            fonts,
            at,
            desk: Rect {
                x: 0.0,
                y: bar.h,
                w: width,
                h: foot - bar.h,
            },
            lit,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drawer_takes_its_few_keys_and_characters() {
        let plain = ModifiersState::default();
        let sym = |raw| Keysym::new(raw);
        assert_eq!(key(sym(ks::KEY_Escape), &plain), Some(Key::Escape));
        assert_eq!(key(sym(ks::KEY_Return), &plain), Some(Key::Enter));
        assert_eq!(key(sym(ks::KEY_KP_Enter), &plain), Some(Key::Enter));
        assert_eq!(key(sym(ks::KEY_Up), &plain), Some(Key::Up));
        assert_eq!(key(sym(ks::KEY_Down), &plain), Some(Key::Down));
        assert_eq!(key(sym(ks::KEY_BackSpace), &plain), Some(Key::Backspace));
        assert_eq!(key(sym(ks::KEY_j), &plain), Some(Key::Char('j')));
        assert_eq!(key(sym(ks::KEY_aring), &plain), Some(Key::Char('å')));
        assert_eq!(key(sym(ks::KEY_Shift_L), &plain), None);
        assert_eq!(key(sym(ks::KEY_Tab), &plain), None);

        // A password is typed with Shift, but nothing is with Ctrl or Alt.
        let ctrl = ModifiersState {
            ctrl: true,
            ..plain
        };
        assert_eq!(key(sym(ks::KEY_j), &ctrl), None);
        assert_eq!(key(sym(ks::KEY_Escape), &ctrl), Some(Key::Escape));
    }

    #[test]
    fn the_drawer_wears_the_shell_s_colours() {
        let ours = sc_config::Theme::default();
        let theirs = theme(&ours);
        assert_eq!(theirs.surface, ours.surface);
        assert_eq!(theirs.fg, ours.foreground);
        assert_eq!(theirs.fg_faint, sc_controls_skia::Theme::DARK.fg_faint);
        assert_eq!(theirs.primary, ours.accent);
        // The design's own dark palette is springchick's default theme.
        assert_eq!(theirs.primary, sc_controls_skia::Theme::DARK.primary);
        assert_eq!(theirs.red, sc_controls_skia::Theme::DARK.red);
        assert_eq!(theirs.blue, sc_controls_skia::Theme::DARK.blue);
    }

    #[test]
    fn a_tool_that_has_gone_still_has_a_drawer_that_says_so() {
        let manifest = Manifest::parse(
            "id = \"org.example.mpd\"\nname = \"mpd\"\nsocket = \"sc-test-nobody-home.sock\"\n",
        )
        .unwrap();
        let mut tool = Tool::new(manifest);
        assert!(tool.shown().is_none());
        let now = Instant::now();
        tool.connect(now);
        let shown = tool.shown().expect("an absent tool is shown as absent");
        assert_eq!(shown.title, "mpd");
        let status = shown.status.as_ref().unwrap();
        assert_eq!(
            status.text,
            "mpd isn't there: nothing is listening on its socket"
        );
        assert_eq!(status.tone, Some(Tone::Failed));
        assert_eq!(shown.verbs.len(), 1);

        // It is tried again, but only while someone wants it, and less
        // and less often.
        assert!(!tool.poll(now + RETRY * 2, false));
        assert!(!tool.poll(now, true));
        assert!(tool.poll(now + RETRY, true));
        let Link::Down { wait, .. } = tool.link else {
            panic!("nobody is listening there");
        };
        assert_eq!(wait, RETRY * 2);
        for _ in 0..8 {
            tool.lost("still gone", now);
        }
        assert!(matches!(tool.link, Link::Down { wait, .. } if wait == RETRY_MAX));
    }

    #[test]
    fn a_tool_that_is_not_installed_has_a_drawer_that_says_so() {
        let mut drawer = DrawerState::default();
        assert!(drawer.shown(WIFI).is_none());
        drawer.missing = Some((WIFI.into(), not_installed(WIFI)));
        drawer.open = Some((WIFI.into(), Shell::default()));
        let (_, model) = drawer.parts().expect("the drawer has something to show");
        assert_eq!(model.title, "Wi-Fi");
        let status = model.status.as_ref().unwrap();
        assert_eq!(
            status.text,
            "Wi-Fi isn't installed: no tool called org.springchick.wifi was found"
        );
        assert_eq!(status.tone, Some(Tone::Failed));
        // Escape is all it takes, and nothing is sent anywhere.
        let (shell, model) = drawer.parts().unwrap();
        let outcome = shell.key(model, Key::Escape);
        assert!(outcome.close && outcome.messages.is_empty());

        // It stands in for the name it was asked for by, and no other.
        assert!(drawer.shown("mpd").is_none());
        let other = not_installed("mpd");
        assert_eq!(other.title, "mpd");
        assert!(other
            .status
            .unwrap()
            .text
            .starts_with("mpd isn't installed: "));
    }

    fn tool(id: &str, name: &str) -> Tool {
        let text = format!("id = \"{id}\"\nname = \"{name}\"\nsocket = \"sc-test-nobody.sock\"\n");
        Tool::new(Manifest::parse(&text).unwrap())
    }

    fn said(json: &str) -> Option<Model> {
        Some(serde_json::from_str(json).unwrap())
    }

    #[test]
    fn a_tool_with_nothing_to_show_says_why_and_is_listed_with_it() {
        let running = r#"{"title":"Tailscale","icon":{"state":"running"},
            "sections":[],"verbs":[]}"#;
        let stopped = r#"{"title":"Tailscale","absent":"tailscaled isn't running"}"#;
        let none = r#"{"title":"Tailscale","absent":"Tailscale isn't installed","unlisted":true}"#;
        let mut drawer = DrawerState {
            tools: vec![tool(TAILSCALE, "Tailscale"), tool(WIFI, "Wi-Fi")],
            ..DrawerState::default()
        };
        let rows = |drawer: &DrawerState| -> Vec<String> {
            drawer.rows().into_iter().map(|(_, name)| name).collect()
        };
        // Wi-Fi has a row of its own in the omnibar.
        assert_eq!(rows(&drawer), ["tailscale"]);

        drawer.tools[0].take(said(running));
        assert!(drawer.tools[0].shown().unwrap().status.is_none());
        assert!(!drawer.tools[0].vanished);
        assert_eq!(rows(&drawer), ["tailscale"]);

        // tailscaled stops: an open drawer closes, the omnibar says why,
        // and a drawer asked for after that says it too.
        drawer.tools[0].take(said(stopped));
        assert!(std::mem::take(&mut drawer.tools[0].vanished));
        assert_eq!(rows(&drawer), ["tailscale · tailscaled isn't running"]);
        let shown = drawer.tools[0].shown().unwrap();
        assert_eq!(shown.title, "Tailscale");
        assert_eq!(
            shown.status.as_ref().unwrap().text,
            "tailscaled isn't running"
        );
        assert_eq!(shown.verbs.len(), 1);
        // Said again, it is no news.
        drawer.tools[0].take(said(stopped));
        assert!(!drawer.tools[0].vanished);

        // Stopped and started within one frame, the drawer stays.
        drawer.tools[0].take(said(running));
        drawer.tools[0].take(said(stopped));
        drawer.tools[0].take(said(running));
        assert!(!drawer.tools[0].vanished);

        // With no Tailscale on the machine there is nothing to list.
        drawer.tools[0].take(said(none));
        assert!(rows(&drawer).is_empty());

        drawer.tools[0].take(said(running));
        assert_eq!(rows(&drawer), ["tailscale"]);
        assert!(drawer.tools[0].shown().unwrap().status.is_none());
    }

    #[test]
    fn a_drawer_stays_under_what_is_typed_into_it_though_its_tool_no_longer_asks() {
        let asks = |kind: &str| {
            said(&format!(
                r#"{{"title":"Vault","sections":[],"prompt":{{"row":"1","kind":"{kind}","label":"it"}}}}"#
            ))
        };
        let gone = || said(r#"{"title":"Vault","absent":"nothing is asking"}"#);
        for (kind, stays) in [
            ("text", true),
            ("number", true),
            ("finger", false),
            ("compare", false),
        ] {
            let mut vault = tool("org.example.vault", "Vault");
            vault.take(asks(kind));
            vault.take(gone());
            assert_eq!(!vault.vanished, stays, "{kind}");
            let shown = vault.shown().unwrap();
            assert_eq!(shown.status.as_ref().unwrap().text, "nothing is asking");
        }

        for (key, stays) in [
            (Key::Char('x'), true),
            (Key::Enter, false),
            (Key::Escape, false),
        ] {
            let mut drawer = DrawerState {
                tools: vec![tool("org.example.vault", "Vault")],
                open: Some(("org.example.vault".into(), Shell::default())),
                ..DrawerState::default()
            };
            drawer.tools[0].take(asks("text"));
            let (shell, model) = drawer.parts().unwrap();
            let messages = shell.key(model, key).messages;
            drawer.send(messages);
            drawer.tools[0].take(gone());
            assert_eq!(!drawer.tools[0].vanished, stays, "{key:?}");
        }
    }

    #[test]
    fn the_tools_with_an_icon_on_the_rail_open_from_it() {
        assert_eq!(rail_icon(WIFI), Some(RailIcon::Wifi));
        assert_eq!(rail_icon(TAILSCALE), Some(RailIcon::Tailscale));
        assert_eq!(rail_icon(BATTERY), Some(RailIcon::Battery));
        assert_eq!(rail_icon(AGENTS), Some(RailIcon::Agents));
        assert_eq!(rail_icon(BLUETOOTH), Some(RailIcon::Bluetooth));
        assert_eq!(rail_icon(DISPLAYS), Some(RailIcon::Displays));
        assert_eq!(not_installed(DISPLAYS).title, "Displays");
        assert_eq!(tool_of(RailIcon::Switches), Some(SWITCHES));
        assert_eq!(not_installed(SWITCHES).title, "Switches");
        assert_eq!(rail_icon("org.example.mpd"), None);
        assert_eq!(not_installed(BLUETOOTH).title, "Bluetooth");
        assert_eq!(not_installed(TAILSCALE).title, "Tailscale");
        assert_eq!(not_installed(BATTERY).title, "Battery");
        assert_eq!(not_installed(AGENTS).title, "Agents");
    }

    #[test]
    fn the_speaker_is_the_sound_tool_s_and_a_key_steps_it_as_the_tool_will() {
        use sc_status::Sound;
        let mut sound = tool(SOUND, "Sound");
        assert_eq!(rail_icon(SOUND), Some(RailIcon::Sound));
        assert_eq!(sound.speaker(), None);
        sound.take(said(
            r#"{"title":"Sound","icon":{"volume":0.58,"muted":false},"sections":[]}"#,
        ));
        let at = |volume, muted| {
            Some(Sound {
                volume,
                muted,
                failed: false,
            })
        };
        assert_eq!(sound.speaker(), at(0.58, false));
        sound.take(said(
            r#"{"title":"Sound","absent":"PipeWire isn't running"}"#,
        ));
        assert_eq!(sound.speaker(), None);
        // A key with no socket to send it on is not taken.
        assert_eq!(sound.volume_key("more", None), None);

        let speaker = |volume, muted| Sound {
            volume,
            muted,
            failed: false,
        };
        assert_eq!(stepped(speaker(0.58, false), "more"), speaker(0.63, false));
        assert_eq!(stepped(speaker(0.58, true), "less"), speaker(0.53, false));
        assert_eq!(stepped(speaker(0.98, false), "more"), speaker(1.0, false));
        assert_eq!(stepped(speaker(1.0, true), "more"), speaker(1.0, false));
        assert_eq!(stepped(speaker(1.2, false), "more"), speaker(1.2, false));
        assert_eq!(stepped(speaker(1.2, false), "less"), speaker(1.15, false));
        assert_eq!(stepped(speaker(0.02, false), "less"), speaker(0.0, false));
        assert_eq!(stepped(speaker(0.58, false), "mute"), speaker(0.58, true));
        assert_eq!(stepped(speaker(0.58, true), "mute"), speaker(0.58, false));

        // A change that came to nothing is red on the rail too.
        sound.take(said(
            r#"{"title":"Sound","icon":{"volume":0.58,"muted":false,"status":"failed"},"sections":[]}"#,
        ));
        assert!(sound.speaker().unwrap().failed);
        // And a key's guess clears it.
        let failed = Sound {
            failed: true,
            ..speaker(0.58, false)
        };
        assert!(!stepped(failed, "more").failed);
    }

    #[test]
    fn a_key_s_guess_gives_way_to_the_tool_s_news_or_in_time_to_its_silence() {
        use sc_status::Sound;
        let at = |volume, muted| {
            Some(Sound {
                volume,
                muted,
                failed: false,
            })
        };
        let now = Instant::now();
        // News is taken at once.
        assert!(heed(at(0.63, false), at(0.58, false), None, now));
        assert!(heed(None, at(0.58, false), None, now));
        // The same as before is no news, guess or not, until the guess is old.
        assert!(!heed(at(0.58, false), at(0.58, false), None, now));
        assert!(!heed(at(0.58, false), at(0.58, false), Some(now), now));
        let guessed = Some(now);
        let later = now + GUESS;
        // A mute pressed twice, or a change that failed: the tool said
        // nothing new, and the rail goes back to what it last said.
        assert!(heed(at(0.58, false), at(0.58, false), guessed, later));
    }

    #[test]
    fn only_what_took_hold_of_a_slider_moves_it_or_lets_it_go() {
        use smithay::backend::input::TouchSlot;
        let finger = |id| DragInput::Touch(TouchSlot::from(Some(id)));
        let mut drawer = DrawerState::default();
        assert!(!drawer.held_by(DragInput::Pointer));
        assert!(!drawer.let_go(DragInput::Pointer));
        drawer.sliding = Some(finger(0));
        // Another finger, or the pointer, neither moves it nor ends it.
        assert!(!drawer.held_by(finger(1)) && !drawer.held_by(DragInput::Pointer));
        assert!(!drawer.let_go(finger(1)));
        assert!(drawer.held_by(finger(0)));
        // Its own finger lifting does, once.
        assert!(drawer.let_go(finger(0)));
        assert!(!drawer.let_go(finger(0)));
        assert_eq!(drawer.sliding, None);
    }

    #[test]
    fn the_screen_on_its_stand_is_what_the_displays_tool_says() {
        use sc_status::{Alert, Displays};
        let mut displays = tool(DISPLAYS, "Displays");
        assert_eq!(displays.screens(), None);
        assert_eq!(displays.brightness(), None);
        displays.take(said(
            r#"{"title":"Displays","icon":{"external":true,"status":"attention"},
               "sections":[{"rows":[{"id":"brightness","name":"brightness","level":0.6,
               "verbs":["less","more"]}]}]}"#,
        ));
        let waiting = Displays {
            external: true,
            alert: Some(Alert::Attention),
        };
        assert_eq!(displays.screens(), Some(Some(waiting)));
        assert_eq!(displays.brightness(), Some(0.6));
        displays.take(said(r#"{"title":"Displays","icon":{},"sections":[]}"#));
        assert_eq!(displays.screens(), Some(Some(Displays::BUILT_IN)));
        // One screen and no backlight: no icon at all.
        displays.take(said(
            r#"{"title":"Displays","absent":"one screen","unlisted":true}"#,
        ));
        assert_eq!(displays.screens(), Some(None));
        assert_eq!(displays.brightness(), None);
    }

    #[test]
    fn the_robot_is_lit_while_agents_are_listed_and_its_antenna_says_the_worst() {
        use sc_status::{Agents, Antenna};
        let mut agents = tool(AGENTS, "Agents");
        assert_eq!(agents.robot(), None);
        agents.take(said(
            r#"{"title":"Agents","icon":null,"status":{"text":"No agents in attached sessions."}}"#,
        ));
        assert_eq!(agents.robot(), None);
        agents.take(said(
            r#"{"title":"Agents","icon":{"status":"attention"},"sections":[]}"#,
        ));
        let lit = |antenna| Some(Agents { lit: true, antenna });
        assert_eq!(agents.robot(), lit(Some(Antenna::NeedsYou)));
        agents.take(said(r#"{"title":"Agents","icon":{},"sections":[]}"#));
        assert_eq!(agents.robot(), lit(None));
        agents.take(said(r#"{"title":"Agents","absent":"Rex isn't running"}"#));
        assert_eq!(agents.robot(), None);
    }

    #[test]
    fn the_rune_is_the_bluetooth_tool_s_and_goes_with_bluetoothd() {
        use sc_status::{Alert, Bluetooth, Radio};
        let mut bluetooth = tool(BLUETOOTH, "Bluetooth");
        assert_eq!(bluetooth.rune(), None);
        let rune = |radio, status| Some(Bluetooth { radio, status });
        bluetooth.take(said(
            r#"{"title":"Bluetooth","icon":{"state":"connected"},"sections":[]}"#,
        ));
        assert_eq!(bluetooth.rune(), rune(Radio::Connected, None));
        bluetooth.take(said(
            r#"{"title":"Bluetooth","icon":{"state":"idle","status":"attention"}}"#,
        ));
        assert_eq!(bluetooth.rune(), rune(Radio::Idle, Some(Alert::Attention)));
        bluetooth.take(said(
            r#"{"title":"Bluetooth","icon":{"state":"off","status":"failed"}}"#,
        ));
        assert_eq!(bluetooth.rune(), rune(Radio::Off, Some(Alert::Failed)));
        bluetooth.take(said(
            r#"{"title":"Bluetooth","icon":{"state":"idle","status":"progress"}}"#,
        ));
        assert_eq!(bluetooth.rune(), rune(Radio::Idle, Some(Alert::Progress)));
        // bluetoothd stops: the icon goes, and comes back with it.
        bluetooth.take(said(
            r#"{"title":"Bluetooth","absent":"bluetoothd isn't running"}"#,
        ));
        assert_eq!(bluetooth.rune(), None);
        bluetooth.take(said(r#"{"title":"Bluetooth","icon":{"state":"idle"}}"#));
        assert_eq!(bluetooth.rune(), rune(Radio::Idle, None));
        bluetooth.lost("gone", Instant::now());
        assert_eq!(bluetooth.rune(), None);
    }
}
