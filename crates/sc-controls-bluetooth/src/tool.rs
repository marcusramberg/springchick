//! The tool as a state machine: what a shell's message, BlueZ's news or its
//! agent's question changes, and the calls that follow. Nothing is done
//! here; the calls are handed back.

use std::collections::HashMap;

use sc_controls_model::{
    Confirm, ExposeSecret, Prompt, PromptKind, Row, Scope, SecretString, Section, Status, Switch,
    Tone, Verb,
};

use crate::device::{Absent, Blocked, Device, Snapshot};
use crate::{Icon, Model, State};

/// A failure stays on the icon and the status line this long, ms, unless a
/// verb comes first.
const FAILED_MS: u64 = 10_000;
/// A scan lasts this long, unless stopped.
const SCAN_MS: u64 = 30_000;
/// A pairing the other device began is given this long to finish once it
/// was answered, as BlueZ gives an agent; and a device the user agreed to
/// pair with may ask for its services this long after.
const PAIRING_MS: u64 = 60_000;

/// A connected device's battery is low under this, in percent, and warned
/// about once on its way down.
const LOW: u8 = 15;
/// And almost empty at this, warned about once more.
const EMPTY: u8 = 5;
/// Both warnings are given again only after the battery has been charged
/// past this.
const REARM: u8 = 20;

/// The longest passkey, in digits, and the longest legacy PIN.
const PASSKEY: usize = 6;
const PIN: usize = 16;

/// What the status line says when polkit or BlueZ's policy refuses.
pub const NOT_ALLOWED: &str = "not allowed to change Bluetooth";

/// What to ask of BlueZ, or of the desktop. Devices go by address; whoever
/// makes the call knows their paths.
#[derive(Debug)]
pub enum Call {
    /// `Adapter1.Powered`.
    Power(bool),
    /// `Adapter1.StartDiscovery`, or `StopDiscovery`.
    Discover(bool),
    /// `Device1.Connect`: one of the long calls, answered by
    /// [`Event::Done`].
    Connect(String),
    /// `Device1.Disconnect`.
    Disconnect(String),
    /// `Device1.Pair`, during which the agent may be asked things.
    Pair(String),
    /// `Device1.Trusted = true`, so it may connect again by itself.
    Trust(String),
    /// `Device1.CancelPairing`.
    CancelPairing(String),
    /// `Adapter1.RemoveDevice`.
    Forget(String),
    /// The answer to the agent's question about `device`. One about a
    /// device that isn't the one asked about is not given.
    Reply { device: String, reply: Reply },
    /// The answer to `AuthorizeService` from `device`.
    Authorize { device: String, allow: bool },
    /// A desktop notification, in place of the device's last one.
    Notify(Notice),
}

/// How the agent call that is waiting is answered.
#[derive(Debug)]
pub enum Reply {
    /// Yes: the codes match, or pairing may go ahead.
    Accept,
    /// `RequestPasskey`'s answer.
    Passkey(u32),
    /// `RequestPinCode`'s answer.
    Pin(SecretString),
    /// `org.bluez.Error.Rejected`: no.
    Reject,
    /// `org.bluez.Error.Canceled`: not answered.
    Cancel,
}

/// A warning for the desktop's notifications. The summary is plain text;
/// the body allows markup, so it is escaped already.
#[derive(Debug, PartialEq, Eq)]
pub struct Notice {
    /// The device it is about, so its next warning replaces this one.
    pub device: String,
    pub summary: String,
    pub body: String,
    /// Almost empty, rather than low.
    pub critical: bool,
}

/// The long calls, each answered by [`Event::Done`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Connect,
    Disconnect,
    Pair,
}

impl Op {
    /// What a row says while it is under way.
    fn doing(self) -> &'static str {
        match self {
            Op::Connect => "connecting",
            Op::Disconnect => "disconnecting",
            Op::Pair => "pairing",
        }
    }
}

/// A D-Bus error: its name and message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub name: String,
    pub message: String,
}

impl Failure {
    pub fn new(name: &str, message: &str) -> Self {
        Failure {
            name: name.into(),
            message: message.into(),
        }
    }

    fn is(&self, error: &str) -> bool {
        self.name.rsplit('.').next() == Some(error)
    }

    fn denied(&self) -> bool {
        ["AccessDenied", "NotAuthorized", "PermissionDenied"]
            .iter()
            .any(|denied| self.is(denied))
    }
}

/// What BlueZ asks its agent, about the device at an address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// `RequestConfirmation`: does the device show this passkey?
    Confirm { device: String, passkey: u32 },
    /// `DisplayPasskey`: type this on the device. It comes again as each
    /// digit is typed.
    Display {
        device: String,
        passkey: u32,
        entered: u16,
    },
    /// `DisplayPinCode`: type this PIN on the device.
    DisplayPin { device: String, pin: String },
    /// `RequestPasskey`: the passkey the device shows.
    Passkey { device: String },
    /// `RequestPinCode`: a legacy PIN, such as 0000.
    Pin { device: String },
    /// `RequestAuthorization`: may the device pair, with no code?
    Authorize { device: String },
}

impl Ask {
    pub fn device(&self) -> &str {
        match self {
            Ask::Confirm { device, .. }
            | Ask::Display { device, .. }
            | Ask::DisplayPin { device, .. }
            | Ask::Passkey { device }
            | Ask::Pin { device }
            | Ask::Authorize { device } => device,
        }
    }

    /// Whether BlueZ waits on an answer. The codes to type elsewhere are
    /// answered at once.
    fn waits(&self) -> bool {
        !matches!(self, Ask::Display { .. } | Ask::DisplayPin { .. })
    }
}

/// News that a snapshot doesn't carry.
#[derive(Debug)]
pub enum Event {
    /// The agent is asked something.
    Asked(Ask),
    /// `Agent1.Cancel`: BlueZ gave up on its question.
    Withdrawn,
    /// `AuthorizeService` from a device that isn't trusted yet, waiting on
    /// [`Call::Authorize`].
    Service(String),
    /// A long call came back.
    Done {
        op: Op,
        device: String,
        result: Result<(), Failure>,
    },
    /// Any other call was refused.
    Refused(Call, Failure),
}

/// The question on show, and whether it is about a pairing begun here.
#[derive(Debug)]
struct Asked {
    ask: Ask,
    prompt: Prompt,
    here: bool,
    /// When it was asked.
    at: u64,
}

/// How far a device's battery warnings have gone since it was last charged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Warned {
    Low,
    Empty,
}

#[derive(Default)]
pub struct Tool {
    snapshot: Option<Snapshot>,
    /// Why there is no snapshot.
    absent: Option<Absent>,
    status: Option<Status>,
    /// When the failure on show happened.
    failed: Option<u64>,
    confirm: Option<Confirm>,
    /// The long call under way, and its device.
    busy: Option<(String, Op)>,
    asked: Option<Asked>,
    /// A pairing the device began and the user accepted, and when: it is
    /// trusted once it has paired, if it does so in time.
    trusting: Option<(String, u64)>,
    /// The device the user last agreed to pair with, and when: it may ask
    /// for its services before it is trusted.
    approved: Option<(String, u64)>,
    /// When the scan under way ends.
    scan: Option<u64>,
    /// When each device was last seen connected.
    last: HashMap<String, u64>,
    warned: HashMap<String, Warned>,
    /// The time last heard, for the scan's countdown.
    now: u64,
}

fn verbs() -> Vec<Verb> {
    [
        ("move", "j/k", "move", Scope::Drawer),
        ("connect", "↵", "connect", Scope::Row),
        ("disconnect", "↵", "disconnect", Scope::Row),
        ("pair", "↵", "pair", Scope::Row),
        ("forget", "d", "forget", Scope::Row),
        ("scan", "s", "scan", Scope::Drawer),
        ("power", "t", "on/off", Scope::Drawer),
        ("close", "esc", "close", Scope::Drawer),
    ]
    .into_iter()
    .map(|(id, key, label, scope)| Verb {
        id: id.into(),
        key: key.into(),
        label: label.into(),
        scope,
        shell: None,
    })
    .collect()
}

fn status(text: impl Into<String>, tone: Option<Tone>) -> Option<Status> {
    Some(Status {
        text: text.into(),
        tone,
    })
}

/// Text made safe for a notification, whose body allows markup.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// A passkey as two groups of three: `482 913`.
fn grouped(passkey: u32) -> String {
    let digits = format!("{passkey:06}");
    format!("{} {}", &digits[..3], &digits[3..])
}

/// What became of a long call that BlueZ turned down.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// It had been done already.
    Done,
    /// It was already under way.
    Nothing,
    Say(String),
    Fail(String),
}

/// Why `op` on the device called `name` failed, in the status line's words.
fn why(op: Op, name: &str, failure: &Failure) -> Outcome {
    let says = |part: &str| failure.message.contains(part);
    match failure.name.rsplit('.').next().unwrap_or("") {
        "AlreadyExists" | "AlreadyConnected" => Outcome::Done,
        "InProgress" => Outcome::Nothing,
        "Failed" if says("page-timeout") || says("Host is down") => {
            Outcome::Fail(format!("{name} didn't answer. Is it on and in range?"))
        }
        "Failed" if says("profile-unavailable") || says("Protocol not available") => Outcome::Fail(
            format!("no audio support for {name}. Is PipeWire's Bluetooth module running?"),
        ),
        "AuthenticationFailed" => Outcome::Fail(format!(
            "pairing with {name} failed: the codes didn't match"
        )),
        "AuthenticationCanceled" | "AuthenticationRejected" => {
            Outcome::Say("pairing cancelled".into())
        }
        "AuthenticationTimeout" | "ConnectionAttemptFailed" => {
            Outcome::Fail(format!("{name} didn't answer in time"))
        }
        // Connect is given ten seconds, the most a device in range takes.
        "NoReply" => Outcome::Fail(format!("{name} didn't answer. Is it on and in range?")),
        "NotReady" => Outcome::Fail("Bluetooth is still starting".into()),
        _ if failure.denied() => Outcome::Fail(NOT_ALLOWED.into()),
        error => {
            let what = match op {
                Op::Connect => "connect to",
                Op::Disconnect => "disconnect",
                Op::Pair => "pair with",
            };
            let error = match error.is_empty() {
                true => String::new(),
                false => format!(" ({})", failure.name),
            };
            Outcome::Fail(format!("couldn't {what} {name}{error}"))
        }
    }
}

/// Connected devices, then those paired, then those nearby.
fn by_name(a: &Device, b: &Device) -> std::cmp::Ordering {
    let key = |d: &Device| d.name().to_lowercase();
    key(a).cmp(&key(b)).then_with(|| a.address.cmp(&b.address))
}

impl Tool {
    /// The drawer and the icon: absent, with the reason, with no adapter or
    /// no bluetoothd.
    pub fn model(&self) -> Model {
        let Some(snapshot) = &self.snapshot else {
            let why = self.absent.unwrap_or(Absent::Daemon);
            return Model::absent("Bluetooth", why.reason());
        };
        let on = snapshot.powered && snapshot.blocked.is_none();
        let connected = |d: &&Device| d.connected;
        let low = |d: &&Device| d.connected && d.paired && d.battery.is_some_and(|b| b < LOW);
        let state = match (on, snapshot.devices.iter().any(|d| d.connected)) {
            (false, _) => State::Off,
            (true, true) => State::Connected,
            (true, false) => State::Idle,
        };
        let mut icon = Icon::new(state);
        icon.status = if self.failed.is_some() {
            Some(Tone::Failed)
        } else if self.asked.is_some() {
            Some(Tone::Attention)
        } else if on && (self.busy.is_some() || self.trusting.is_some()) {
            Some(Tone::Progress)
        } else if on && snapshot.devices.iter().any(|d| low(&d)) {
            Some(Tone::Attention)
        } else {
            None
        };
        let model = |on: bool, verbs, status| Model {
            title: "Bluetooth".into(),
            absent: None,
            unlisted: false,
            icon,
            switch: Some(Switch {
                label: snapshot.adapter.clone(),
                on,
                blocked: snapshot.blocked.map(|b| b.word().into()),
            }),
            sections: Vec::new(),
            verbs,
            status,
            prompt: None,
            confirm: None,
        };

        if !on {
            let says = match snapshot.blocked {
                Some(blocked) => format!("Bluetooth is blocked by {}.", Blocked::the(blocked)),
                None => "Bluetooth is off.".into(),
            };
            let verbs = verbs()
                .into_iter()
                .filter(|v| v.id == "power" || v.id == "close")
                .collect();
            return model(
                false,
                verbs,
                self.status.clone().or_else(|| status(says, None)),
            );
        }

        let row = |device: &Device| {
            let doing = match &self.busy {
                Some((address, op)) if *address == device.address => Some(op.doing()),
                _ if self
                    .trusting
                    .as_ref()
                    .is_some_and(|(a, _)| *a == device.address)
                    && !device.paired =>
                {
                    Some("pairing")
                }
                _ => None,
            };
            let mut tone = None;
            let sub = match doing {
                Some(doing) => doing.to_string(),
                None if low(&device) => {
                    tone = Some(Tone::Attention);
                    format!("{} · low", device.kind())
                }
                None if device.paired || device.connected => device.kind().to_string(),
                // Anyone can name a device anything: its kind and the end
                // of its address say which one it is.
                None => format!("{} · {}", device.kind(), device.tail()),
            };
            let verbs: &[&str] = match (device.connected, device.paired) {
                (true, _) => &["disconnect", "forget"],
                (false, true) => &["connect", "forget"],
                (false, false) => &["pair"],
            };
            Row {
                id: device.address.clone(),
                name: device.name(),
                sub: Some(sub),
                mark: device.connected,
                trailing: device
                    .battery
                    .filter(|_| device.connected)
                    .map(|b| format!("{b}%")),
                tone,
                verbs: verbs.iter().map(|v| v.to_string()).collect(),
                ..Row::default()
            }
        };
        let mut here: Vec<&Device> = snapshot.devices.iter().filter(connected).collect();
        here.sort_by(|a, b| by_name(a, b));
        let mut paired: Vec<&Device> = (snapshot.devices.iter())
            .filter(|d| d.paired && !d.connected)
            .collect();
        let last = |d: &Device| self.last.get(&d.address).copied();
        paired.sort_by(|a, b| last(b).cmp(&last(a)).then_with(|| by_name(a, b)));
        let mut nearby: Vec<&Device> = (snapshot.devices.iter())
            .filter(|d| !d.paired && !d.connected && d.named)
            .collect();
        let rssi = |d: &Device| d.rssi.unwrap_or(i16::MIN);
        nearby.sort_by(|a, b| rssi(b).cmp(&rssi(a)).then_with(|| by_name(a, b)));

        let mut sections = Vec::new();
        for (title, devices, count) in [
            ("connected", here, false),
            ("paired", paired, false),
            ("nearby", nearby, true),
        ] {
            if devices.is_empty() {
                continue;
            }
            sections.push(Section {
                title: Some(title.into()),
                count: count.then(|| devices.len().to_string()),
                rows: devices.into_iter().map(row).collect(),
            });
        }

        let mut verbs = verbs();
        if self.scan.is_some() {
            if let Some(scan) = verbs.iter_mut().find(|v| v.id == "scan") {
                scan.label = "stop scan".into();
            }
        }
        let lowest = (snapshot.devices.iter())
            .filter(low)
            .min_by_key(|d| d.battery);
        let says = self
            .status
            .clone()
            .or_else(|| {
                let left = self.scan?.saturating_sub(self.now).div_ceil(1000);
                status(format!("scanning · {left} s"), Some(Tone::Progress))
            })
            .or_else(|| {
                let device = lowest?;
                let text = format!(
                    "{} battery low ({}%)",
                    device.name(),
                    device.battery.unwrap_or(0)
                );
                status(text, Some(Tone::Attention))
            });
        Model {
            sections,
            prompt: self.asked.as_ref().map(|a| a.prompt.clone()),
            confirm: self.confirm.clone(),
            ..model(true, verbs, says)
        }
    }

    /// What BlueZ says now, at `now` ms on any clock that only runs
    /// forward; why there is nothing, with no adapter or no bluetoothd.
    pub fn snapshot(&mut self, read: Result<Snapshot, Absent>, now: u64) -> Vec<Call> {
        self.now = now;
        let mut calls = Vec::new();
        let snapshot = match read {
            Ok(snapshot) => snapshot,
            Err(absent) => {
                // A scan on a connection that outlived bluetoothd is ended
                // all the same.
                if self.scan.is_some() {
                    calls.push(Call::Discover(false));
                }
                // What is kept is what lasts: a battery already warned
                // about isn't warned about again for bluetoothd restarting.
                let (last, warned) = (
                    std::mem::take(&mut self.last),
                    std::mem::take(&mut self.warned),
                );
                *self = Tool {
                    absent: Some(absent),
                    last,
                    warned,
                    now,
                    ..Tool::default()
                };
                return calls;
            }
        };
        let before = self.snapshot.replace(snapshot);
        self.absent = None;
        let Some(snapshot) = &self.snapshot else {
            return calls;
        };
        let was_on = before.as_ref().is_some_and(|s| s.powered);
        if !snapshot.powered || snapshot.blocked.is_some() {
            // Switched off, from here or anywhere: nothing stays open.
            if was_on {
                (self.status, self.failed, self.confirm) = (None, None, None);
                (self.busy, self.asked, self.trusting, self.scan) = (None, None, None, None);
                self.approved = None;
            }
            return calls;
        }

        let find = |address: &str| snapshot.devices.iter().find(|d| d.address == address);
        for device in snapshot.devices.iter().filter(|d| d.connected) {
            self.last.insert(device.address.clone(), now);
        }
        // A device the user let pair with it is trusted once it has.
        let accepted = self.trusting.as_ref().and_then(|(a, _)| find(a));
        if let Some(device) = accepted.filter(|d| d.paired) {
            if !device.trusted {
                calls.push(Call::Trust(device.address.clone()));
            }
            self.status = status(format!("paired with {}", device.name()), None);
            self.trusting = None;
        }
        // A code to type on a device that began pairing is done with once
        // it has paired; one begun here ends with its call.
        let shown = self
            .asked
            .as_ref()
            .filter(|a| !a.here && !a.ask.waits())
            .and_then(|a| find(a.ask.device()));
        if shown.is_some_and(|d| d.paired) {
            self.asked = None;
        }
        // What was about a device that has gone goes with it.
        if self.busy.as_ref().is_some_and(|(a, _)| find(a).is_none()) {
            self.busy = None;
        }
        if self
            .confirm
            .as_ref()
            .is_some_and(|c| find(&c.row).is_none())
        {
            (self.confirm, self.status) = (None, None);
        }
        self.lapse(now, true);
        calls.extend(self.warn());
        calls
    }

    /// The warnings due for batteries running down: once at `LOW`, once
    /// more at `EMPTY`, and again only after charging past `REARM`.
    fn warn(&mut self) -> Vec<Call> {
        let Some(snapshot) = &self.snapshot else {
            return Vec::new();
        };
        let mut calls = Vec::new();
        for device in &snapshot.devices {
            let Some(left) = device.battery.filter(|_| device.connected) else {
                continue;
            };
            let warned = self.warned.get(&device.address).copied();
            let due = match left {
                _ if left > REARM => {
                    self.warned.remove(&device.address);
                    continue;
                }
                // Only a device of one's own warns: one connected while it
                // pairs is not yet.
                _ if !device.paired => continue,
                ..=EMPTY if warned < Some(Warned::Empty) => Warned::Empty,
                ..LOW if warned.is_none() => Warned::Low,
                _ => continue,
            };
            self.warned.insert(device.address.clone(), due);
            // The summary is plain text, and the name is in it as such;
            // the body may be markup, and is escaped.
            let name = device.name();
            calls.push(Call::Notify(match due {
                Warned::Low => Notice {
                    device: device.address.clone(),
                    summary: format!("{name} battery low"),
                    body: escape(&format!("{left}% left")),
                    critical: false,
                },
                Warned::Empty => Notice {
                    device: device.address.clone(),
                    summary: format!("{name} almost empty"),
                    body: escape(&format!("{left}% left. It will disconnect soon.")),
                    critical: true,
                },
            }));
        }
        calls
    }

    /// A key or click, at `now` ms.
    pub fn act(&mut self, row: Option<&str>, verb: &str, now: u64) -> Vec<Call> {
        self.now = now;
        let Some(snapshot) = self.snapshot.clone() else {
            return Vec::new();
        };
        let mut calls = Vec::new();
        let repeat = self
            .confirm
            .take()
            .is_some_and(|c| c.verb == verb && Some(c.row.as_str()) == row);
        // What the status line said is answered by doing something else.
        self.failed = None;
        if self
            .status
            .as_ref()
            .is_some_and(|s| s.tone != Some(Tone::Progress))
        {
            self.status = None;
        }
        if verb == "power" {
            match snapshot.blocked {
                Some(blocked) => self.fail(
                    format!("Bluetooth is blocked by {}.", Blocked::the(blocked)),
                    now,
                ),
                None => {
                    calls.push(Call::Power(!snapshot.powered));
                    if !snapshot.powered {
                        self.status = status("Bluetooth is on", None);
                    }
                }
            }
            return calls;
        }
        if !snapshot.powered || snapshot.blocked.is_some() {
            return calls;
        }

        let device = row.and_then(|id| snapshot.devices.iter().find(|d| d.address == id));
        match (verb, device) {
            ("scan", _) => {
                if self.scan.take().is_some() {
                    calls.push(Call::Discover(false));
                    self.status = status("scan stopped", None);
                } else {
                    calls.push(Call::Discover(true));
                    self.scan = Some(now + SCAN_MS);
                }
            }
            ("connect", Some(device)) if device.paired && !device.connected => {
                let name = device.name();
                self.busy = Some((device.address.clone(), Op::Connect));
                self.status = status(format!("connecting to {name}"), Some(Tone::Progress));
                calls.push(Call::Connect(device.address.clone()));
            }
            ("disconnect", Some(device)) if device.connected => {
                self.busy = Some((device.address.clone(), Op::Disconnect));
                calls.push(Call::Disconnect(device.address.clone()));
            }
            ("pair", Some(device)) if !device.paired => {
                // Pairing has the radio to itself.
                if self.scan.take().is_some() {
                    calls.push(Call::Discover(false));
                }
                let name = device.name();
                self.busy = Some((device.address.clone(), Op::Pair));
                self.status = status(format!("pairing with {name}"), Some(Tone::Progress));
                calls.push(Call::Pair(device.address.clone()));
            }
            ("forget", Some(device)) if device.paired || device.connected => {
                let name = device.name();
                if repeat {
                    calls.push(Call::Forget(device.address.clone()));
                    self.status = status(format!("forgot {name}"), None);
                } else {
                    self.confirm = Some(Confirm {
                        row: device.address.clone(),
                        verb: verb.into(),
                        seconds: None,
                    });
                    self.status = status(
                        format!("press d again to forget {name}"),
                        Some(Tone::Attention),
                    );
                }
            }
            _ => {}
        }
        calls
    }

    /// The open prompt, answered. A passkey or PIN goes into a call and
    /// nowhere else: not the model, not the status line.
    pub fn answer(&mut self, row: &str, text: SecretString, now: u64) -> Vec<Call> {
        self.now = now;
        let Some(asked) = self.asked.as_mut().filter(|a| a.ask.device() == row) else {
            return Vec::new();
        };
        let reply = match &asked.ask {
            Ask::Confirm { .. } | Ask::Authorize { .. } => Reply::Accept,
            Ask::Passkey { .. } => {
                let typed = text.expose_secret();
                let digits = typed.len() <= PASSKEY && typed.bytes().all(|b| b.is_ascii_digit());
                match typed.parse::<u32>().ok().filter(|_| digits) {
                    Some(passkey) => Reply::Passkey(passkey),
                    None => {
                        asked.prompt.error = Some("The code is up to 6 digits.".into());
                        return Vec::new();
                    }
                }
            }
            Ask::Pin { .. } => {
                let typed = text.expose_secret();
                // BlueZ's limit is in bytes.
                if typed.is_empty() || typed.len() > PIN {
                    asked.prompt.error = Some("A PIN is 1 to 16 characters.".into());
                    return Vec::new();
                }
                Reply::Pin(text)
            }
            // BlueZ has had its answer to a code shown: Escape is the only
            // thing to press.
            Ask::Display { .. } | Ask::DisplayPin { .. } => return Vec::new(),
        };
        let Some(asked) = self.asked.take() else {
            return Vec::new();
        };
        let name = self.name(row);
        self.status = status(format!("pairing with {name}"), Some(Tone::Progress));
        self.approved = Some((row.to_string(), now));
        if !asked.here {
            self.trusting = Some((row.to_string(), now));
        }
        vec![Call::Reply {
            device: row.to_string(),
            reply,
        }]
    }

    /// Escape with a prompt or confirmation open, or the drawer closing on
    /// one. Turning down a comparison tells the other device too.
    pub fn cancel(&mut self, row: &str, now: u64) -> Vec<Call> {
        self.now = now;
        let Some(asked) = self.asked.take_if(|a| a.ask.device() == row) else {
            if self.confirm.take().is_some() {
                self.status = None;
            }
            return Vec::new();
        };
        let device = row.to_string();
        let call = match asked.ask {
            Ask::Confirm { .. } | Ask::Authorize { .. } => Call::Reply {
                device,
                reply: Reply::Reject,
            },
            Ask::Passkey { .. } | Ask::Pin { .. } => Call::Reply {
                device,
                reply: Reply::Cancel,
            },
            Ask::Display { .. } | Ask::DisplayPin { .. } => Call::CancelPairing(device),
        };
        self.approved.take_if(|(a, _)| a == row);
        self.status = status("pairing cancelled", None);
        vec![call]
    }

    /// A drawer somewhere is on show, or none is any more. A scan belongs
    /// to the drawer it was started from, and stops with it.
    pub fn visible(&mut self, open: bool, now: u64) -> Vec<Call> {
        self.now = now;
        if open || self.scan.take().is_none() {
            return Vec::new();
        }
        vec![Call::Discover(false)]
    }

    pub fn event(&mut self, event: Event, now: u64) -> Vec<Call> {
        self.now = now;
        let mut calls = Vec::new();
        match event {
            Event::Asked(ask) => {
                let device = ask.device().to_string();
                let name = self.name(&device);
                let here = self.busy.as_ref() == Some(&(device.clone(), Op::Pair));
                // The digits typed so far move on; nothing else changes.
                if let (Some(asked), Ask::Display { entered, .. }) = (&mut self.asked, &ask) {
                    if matches!(&asked.ask, Ask::Display { device: d, .. } if *d == device) {
                        asked.prompt.entered = Some(usize::from(*entered));
                        asked.ask = ask;
                        return calls;
                    }
                }
                let (kind, label, code, entered) = match &ask {
                    Ask::Confirm { passkey, .. } if here => (
                        PromptKind::Compare,
                        format!("Does {name} show this code?"),
                        Some(grouped(*passkey)),
                        None,
                    ),
                    Ask::Confirm { passkey, .. } => (
                        PromptKind::Compare,
                        format!("{name} wants to pair. Does it show this code?"),
                        Some(grouped(*passkey)),
                        None,
                    ),
                    Ask::Display {
                        passkey, entered, ..
                    } => (
                        PromptKind::Show,
                        format!("Type this on {name}, then press Enter."),
                        Some(grouped(*passkey)),
                        Some(usize::from(*entered)),
                    ),
                    Ask::DisplayPin { pin, .. } => (
                        PromptKind::Show,
                        format!("Type this on {name}, then press Enter."),
                        Some(crate::clean(pin)),
                        Some(0),
                    ),
                    Ask::Passkey { .. } => (
                        PromptKind::Number,
                        format!("Enter the code shown on {name}"),
                        None,
                        None,
                    ),
                    Ask::Pin { .. } => (
                        PromptKind::Text,
                        format!("PIN for {name} (often 0000)"),
                        None,
                        None,
                    ),
                    Ask::Authorize { .. } => (
                        PromptKind::Compare,
                        format!("Pair with {name}?"),
                        None,
                        None,
                    ),
                };
                // One question at a time: an older one that waits on an
                // answer, about another device, is turned down.
                if let Some(old) = self.asked.take() {
                    if old.ask.waits() && old.ask.device() != device {
                        calls.push(Call::Reply {
                            device: old.ask.device().to_string(),
                            reply: Reply::Cancel,
                        });
                    }
                }
                let prompt = Prompt {
                    row: device,
                    kind,
                    label,
                    secret: false,
                    code,
                    entered,
                    error: None,
                };
                self.status = match here {
                    true => None,
                    false => status(format!("{name} wants to pair"), Some(Tone::Attention)),
                };
                self.asked = Some(Asked {
                    ask,
                    prompt,
                    here,
                    at: now,
                });
            }
            Event::Withdrawn => {
                self.approved = None;
                if self.asked.take().is_some() || self.trusting.take().is_some() {
                    self.status = status("pairing cancelled", None);
                }
            }
            Event::Service(device) => {
                // A device the user has just agreed to pair with connects
                // its services before it is trusted: that is allowed. One
                // being paired from here may, once it has bonded.
                let bonded = (self.snapshot.iter())
                    .flat_map(|s| &s.devices)
                    .any(|d| d.address == device && d.paired);
                let pairing = self.busy.as_ref() == Some(&(device.clone(), Op::Pair));
                let allow = (pairing && bonded)
                    || self
                        .approved
                        .as_ref()
                        .is_some_and(|(a, at)| *a == device && now < at + PAIRING_MS);
                if !allow {
                    let name = self.name(&device);
                    self.status = status(
                        format!("{name} tried to connect but isn't trusted"),
                        Some(Tone::Attention),
                    );
                }
                calls.push(Call::Authorize { device, allow });
            }
            Event::Done { op, device, result } => {
                if self
                    .busy
                    .as_ref()
                    .is_some_and(|(d, o)| *d == device && *o == op)
                {
                    self.busy = None;
                }
                let name = self.name(&device);
                let outcome = match &result {
                    Ok(()) => Outcome::Done,
                    Err(failure) => why(op, &name, failure),
                };
                if op == Op::Pair && outcome != Outcome::Nothing {
                    self.asked.take_if(|a| a.here && a.ask.device() == device);
                }
                // A pairing that didn't come to a bond lets nothing in.
                if op == Op::Pair && matches!(outcome, Outcome::Say(_) | Outcome::Fail(_)) {
                    self.approved.take_if(|(a, _)| *a == device);
                }
                match (outcome, op) {
                    (Outcome::Done, Op::Pair) => {
                        // Begun here, so pressing Enter was the consent:
                        // it may connect again by itself from now on.
                        self.approved = Some((device.clone(), now));
                        self.busy = Some((device.clone(), Op::Connect));
                        self.status = status(format!("connecting to {name}"), Some(Tone::Progress));
                        calls.push(Call::Trust(device.clone()));
                        calls.push(Call::Connect(device));
                    }
                    (Outcome::Done, Op::Connect) => {
                        self.status = status(format!("connected to {name}"), None)
                    }
                    (Outcome::Done, Op::Disconnect) => {
                        self.status = status(format!("disconnected {name}"), None)
                    }
                    // The call already under way will say how it went; what
                    // this one said it was doing is no longer so.
                    (Outcome::Nothing, _) => {
                        if self
                            .status
                            .as_ref()
                            .is_some_and(|s| s.tone == Some(Tone::Progress))
                        {
                            self.status = None;
                        }
                    }
                    (Outcome::Say(text), _) => self.status = status(text, None),
                    (Outcome::Fail(text), _) => self.fail(text, now),
                }
            }
            Event::Refused(call, failure) => {
                let text = match call {
                    _ if failure.denied() => Some(NOT_ALLOWED.to_string()),
                    Call::Power(on) => {
                        let to = if on { "on" } else { "off" };
                        Some(format!("couldn't switch Bluetooth {to} ({})", failure.name))
                    }
                    Call::Discover(true) => {
                        self.scan = None;
                        Some(format!("couldn't scan ({})", failure.name))
                    }
                    Call::Forget(device) => Some(format!(
                        "couldn't forget {} ({})",
                        self.name(&device),
                        failure.name
                    )),
                    Call::Trust(device) => Some(format!(
                        "couldn't trust {} ({})",
                        self.name(&device),
                        failure.name
                    )),
                    // A scan that had stopped, a pairing that had ended, a
                    // notification nobody shows: nothing to say.
                    _ => None,
                };
                if let Some(text) = text {
                    self.fail(text, now);
                }
            }
        }
        calls
    }

    /// Lets a failure lapse, ends a scan that has run its time and counts
    /// down the one under way. The model is to be sent again after.
    pub fn tick(&mut self, now: u64) -> Vec<Call> {
        self.now = now;
        let mut calls = Vec::new();
        if self.failed.is_some_and(|at| now >= at + FAILED_MS) {
            (self.failed, self.status) = (None, None);
        }
        if self.scan.is_some_and(|end| now >= end) {
            self.scan = None;
            calls.push(Call::Discover(false));
        }
        self.lapse(now, false);
        calls
    }

    /// Gives up on a pairing the other device began that hasn't finished
    /// in time, or, with a snapshot just read, whose device has gone: BlueZ
    /// says nothing when the other side gives up after it was answered. A
    /// device that pairs later, some other way, is not trusted on the
    /// strength of this one. Any question unanswered for as long as BlueZ
    /// waits goes too: BlueZ has stopped waiting, or the agent's connection
    /// went with it.
    fn lapse(&mut self, now: u64, read: bool) {
        let gone = |address: &str| {
            let devices = self.snapshot.iter().flat_map(|s| &s.devices);
            read && !devices.into_iter().any(|d| d.address == address)
        };
        let late = |at: u64| now >= at + PAIRING_MS;
        let unfinished = (self.trusting.as_ref())
            .filter(|(device, at)| late(*at) || gone(device))
            .map(|(device, _)| device.clone());
        let shown = |a: &Asked| !a.here && !a.ask.waits();
        let unread =
            (self.asked.as_ref()).is_some_and(|a| late(a.at) || (shown(a) && gone(a.ask.device())));
        if let Some(device) = unfinished {
            self.trusting = None;
            self.approved.take_if(|(a, _)| *a == device);
            let name = self.name(&device);
            self.fail(format!("pairing with {name} didn't finish"), now);
        }
        if unread {
            (self.asked, self.status) = (None, None);
        }
        self.approved.take_if(|(_, at)| late(*at));
    }

    /// When [`Tool::tick`] next has something to do: a failure to let
    /// lapse, or the scan's next second.
    pub fn deadline(&self) -> Option<u64> {
        let lapse = self.failed.map(|at| at + FAILED_MS);
        let pairing = self.trusting.as_ref().map(|(_, at)| at + PAIRING_MS);
        let shown = self.asked.as_ref().map(|a| a.at + PAIRING_MS);
        let second = self.scan.map(|end| {
            let left = end.saturating_sub(self.now);
            self.now
                + match left % 1000 {
                    0 => left.min(1000),
                    part => part,
                }
        });
        [lapse, second, pairing, shown].into_iter().flatten().min()
    }

    /// The device at `address`, by name; by its address when unknown.
    fn name(&self, address: &str) -> String {
        let devices = self.snapshot.iter().flat_map(|s| &s.devices);
        let found = devices.into_iter().find(|d| d.address == address);
        found.map_or_else(|| address.to_string(), Device::name)
    }

    fn fail(&mut self, text: impl Into<String>, now: u64) {
        self.status = status(text, Some(Tone::Failed));
        self.failed = Some(now);
    }
}

impl Blocked {
    /// What holds the radio off, in a sentence.
    fn the(self) -> &'static str {
        match self {
            Blocked::Airplane => "airplane mode",
            Blocked::Hardware => "the hardware switch",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XM5: &str = "AC:80:0A:3F:12:9E";
    const K3: &str = "DC:2C:26:41:7B:05";
    const MX: &str = "E4:1F:7A:90:3C:D8";
    const PIXEL: &str = "5C:3A:45:8E:21:F4";
    const JBL: &str = "B8:F6:53:0D:77:A1";
    const K8: &str = "D4:3F:EB:62:19:3A";
    const BEACON: &str = "7E:11:C0:4B:9D:22";
    const IPHONE: &str = "3C:28:6D:A0:5E:17";

    fn device(address: &str, alias: &str, icon: &str) -> Device {
        Device {
            address: address.into(),
            alias: alias.into(),
            named: true,
            icon: Some(icon.into()),
            ..Device::default()
        }
    }

    fn paired(address: &str, alias: &str, icon: &str) -> Device {
        Device {
            paired: true,
            trusted: true,
            ..device(address, alias, icon)
        }
    }

    fn nearby(address: &str, alias: &str, icon: &str, rssi: i16) -> Device {
        Device {
            rssi: Some(rssi),
            ..device(address, alias, icon)
        }
    }

    /// The spec's machine, at the desk.
    fn desk() -> Snapshot {
        Snapshot {
            adapter: "hci0".into(),
            powered: true,
            blocked: None,
            discovering: false,
            devices: vec![
                Device {
                    connected: true,
                    battery: Some(80),
                    ..paired(XM5, "WH-1000XM5", "audio-headphones")
                },
                paired(K3, "Keychron K3", "input-keyboard"),
                paired(MX, "MX Master 3S", "input-mouse"),
            ],
        }
    }

    /// The desk after a scan, with what it found.
    fn scanned() -> Snapshot {
        let mut snapshot = desk();
        snapshot.devices.extend([
            nearby(JBL, "JBL Flip 6", "audio-card", -60),
            nearby(PIXEL, "Pixel 9", "phone", -48),
            nearby(K8, "Keychron K8", "input-keyboard", -55),
            // A beacon has no name of its own, and BlueZ's alias for it is
            // its address.
            Device {
                named: false,
                icon: None,
                ..nearby(BEACON, "7E-11-C0-4B-9D-22", "", -80)
            },
        ]);
        snapshot
    }

    fn with(mut snapshot: Snapshot, address: &str, change: impl FnOnce(&mut Device)) -> Snapshot {
        if let Some(device) = snapshot.devices.iter_mut().find(|d| d.address == address) {
            change(device);
        }
        snapshot
    }

    fn tool(snapshot: Snapshot) -> Tool {
        let mut tool = Tool::default();
        assert!(tool.snapshot(Ok(snapshot), 0).is_empty());
        tool
    }

    fn secret(text: &str) -> SecretString {
        SecretString::from(text.to_string())
    }

    /// The calls, as the spec's log has them.
    fn said(calls: &[Call]) -> Vec<String> {
        calls
            .iter()
            .map(|call| match call {
                Call::Power(on) => format!("Powered = {on}"),
                Call::Discover(true) => "StartDiscovery".into(),
                Call::Discover(false) => "StopDiscovery".into(),
                Call::Connect(d) => format!("Connect {d}"),
                Call::Disconnect(d) => format!("Disconnect {d}"),
                Call::Pair(d) => format!("Pair {d}"),
                Call::Trust(d) => format!("Trusted {d}"),
                Call::CancelPairing(d) => format!("CancelPairing {d}"),
                Call::Forget(d) => format!("RemoveDevice {d}"),
                Call::Reply { reply, .. } => match reply {
                    Reply::Accept => "accept".into(),
                    Reply::Passkey(p) => format!("passkey {p}"),
                    Reply::Pin(pin) => format!("pin {}", pin.expose_secret()),
                    Reply::Reject => "Rejected".into(),
                    Reply::Cancel => "Canceled".into(),
                },
                Call::Authorize { device, allow } => format!("Authorize {device} = {allow}"),
                Call::Notify(n) => format!("Notify {} · {}", n.summary, n.body),
            })
            .collect()
    }

    fn says(tool: &Tool) -> (String, Option<Tone>) {
        let status = tool.model().status;
        status.map_or((String::new(), None), |s| (s.text, s.tone))
    }

    fn row(tool: &Tool, id: &str) -> Row {
        tool.model().row(id).unwrap().clone()
    }

    fn ids(section: &Section) -> Vec<&str> {
        section.rows.iter().map(|r| r.id.as_str()).collect()
    }

    fn done(op: Op, device: &str) -> Event {
        Event::Done {
            op,
            device: device.into(),
            result: Ok(()),
        }
    }

    fn failed(op: Op, device: &str, name: &str, message: &str) -> Event {
        Event::Done {
            op,
            device: device.into(),
            result: Err(Failure::new(name, message)),
        }
    }

    #[test]
    fn at_the_desk_the_model_is_the_spec_s() {
        let model = tool(desk()).model();
        let expected = serde_json::json!({
            "title": "Bluetooth",
            "icon": {"state": "connected"},
            "switch": {"label": "hci0", "on": true},
            "sections": [
                {"title": "connected", "rows": [
                    {"id": XM5, "name": "WH-1000XM5", "sub": "headphones", "mark": true,
                     "trailing": "80%", "verbs": ["disconnect", "forget"]},
                ]},
                {"title": "paired", "rows": [
                    {"id": K3, "name": "Keychron K3", "sub": "keyboard",
                     "verbs": ["connect", "forget"]},
                    {"id": MX, "name": "MX Master 3S", "sub": "mouse",
                     "verbs": ["connect", "forget"]},
                ]},
            ],
            "verbs": [
                {"id": "move", "key": "j/k", "label": "move", "scope": "drawer"},
                {"id": "connect", "key": "↵", "label": "connect", "scope": "row"},
                {"id": "disconnect", "key": "↵", "label": "disconnect", "scope": "row"},
                {"id": "pair", "key": "↵", "label": "pair", "scope": "row"},
                {"id": "forget", "key": "d", "label": "forget", "scope": "row"},
                {"id": "scan", "key": "s", "label": "scan", "scope": "drawer"},
                {"id": "power", "key": "t", "label": "on/off", "scope": "drawer"},
                {"id": "close", "key": "esc", "label": "close", "scope": "drawer"},
            ],
        });
        assert_eq!(serde_json::to_value(&model).unwrap(), expected);
    }

    #[test]
    fn nearby_is_the_named_devices_strongest_first_with_their_address_s_end() {
        let model = tool(scanned()).model();
        let nearby = &model.sections[2];
        assert_eq!(nearby.title.as_deref(), Some("nearby"));
        // The beacon, with no name of its own, is left out of the count too.
        assert_eq!(nearby.count.as_deref(), Some("3"));
        assert_eq!(ids(nearby), [PIXEL, K8, JBL]);
        let pixel = &nearby.rows[0];
        assert_eq!(pixel.sub.as_deref(), Some("phone · 21:F4"));
        assert_eq!(pixel.verbs, ["pair"]);
        assert_eq!(nearby.rows[2].sub.as_deref(), Some("speaker · 77:A1"));
        assert!(!pixel.mark && pixel.trailing.is_none());
    }

    #[test]
    fn connected_devices_go_by_name_and_paired_ones_by_when_they_last_were() {
        let both = with(desk(), MX, |d| d.connected = true);
        let mut tool = tool(both.clone());
        let model = tool.model();
        assert_eq!(model.sections[0].title.as_deref(), Some("connected"));
        assert_eq!(ids(&model.sections[0]), [MX, XM5]);
        // Never seen connected: by name.
        assert_eq!(ids(&model.sections[1]), [K3]);
        let apart = with(desk(), XM5, |d| d.connected = false);
        tool.snapshot(Ok(apart.clone()), 1_000);
        // The mouse was connected later than the headphones.
        tool.snapshot(Ok(with(both, XM5, |d| d.connected = false)), 2_000);
        tool.snapshot(Ok(apart), 3_000);
        let paired = &tool.model().sections[0];
        assert_eq!(paired.title.as_deref(), Some("paired"));
        assert_eq!(ids(paired), [MX, XM5, K3]);
    }

    #[test]
    fn no_adapter_or_no_bluetoothd_is_an_absent_model_that_says_which() {
        let mut tool = tool(desk());
        tool.act(Some(K3), "forget", 0);
        assert!(tool.snapshot(Err(Absent::Adapter), 0).is_empty());
        let model = tool.model();
        assert_eq!(model.absent.as_deref(), Some("no Bluetooth adapter"));
        assert!(model.sections.is_empty() && model.switch.is_none());
        assert!(tool.act(None, "power", 0).is_empty());
        tool.snapshot(Err(Absent::Daemon), 0);
        assert_eq!(
            tool.model().absent.as_deref(),
            Some("bluetoothd isn't running")
        );
        assert_eq!(
            Tool::default().model().absent.as_deref(),
            Some("bluetoothd isn't running")
        );
        // bluetoothd back: the drawer is back, with nothing left open.
        tool.snapshot(Ok(desk()), 0);
        let model = tool.model();
        assert_eq!((model.absent, model.confirm), (None, None));
    }

    #[test]
    fn off_there_is_only_the_switch() {
        let tool = tool(Snapshot {
            powered: false,
            ..desk()
        });
        let model = tool.model();
        assert_eq!(model.icon, Icon::new(State::Off));
        assert!(model.sections.is_empty());
        let switch = model.switch.as_ref().unwrap();
        assert_eq!((switch.on, &switch.blocked), (false, &None));
        let keys: Vec<_> = model.verbs.iter().map(|v| v.key.as_str()).collect();
        assert_eq!(keys, ["t", "esc"]);
        assert_eq!(says(&tool), ("Bluetooth is off.".into(), None));
    }

    #[test]
    fn airplane_mode_blocks_the_switch_and_t_says_why() {
        for (blocked, word, the) in [
            (Blocked::Airplane, "airplane mode", "airplane mode"),
            (Blocked::Hardware, "hardware switch", "the hardware switch"),
        ] {
            let mut tool = tool(Snapshot {
                powered: false,
                blocked: Some(blocked),
                ..desk()
            });
            let switch = tool.model().switch.unwrap();
            assert_eq!((switch.on, switch.blocked.as_deref()), (false, Some(word)));
            let why = format!("Bluetooth is blocked by {the}.");
            assert_eq!(says(&tool), (why.clone(), None));
            assert!(tool.act(None, "power", 0).is_empty());
            assert_eq!(says(&tool), (why, Some(Tone::Failed)));
            assert_eq!(tool.model().icon.status, Some(Tone::Failed));
        }
    }

    #[test]
    fn t_flips_the_adapter_and_off_shuts_what_was_open() {
        let mut tool = tool(scanned());
        tool.act(None, "scan", 0);
        tool.act(Some(MX), "connect", 0);
        tool.act(Some(K3), "forget", 0);
        assert_eq!(said(&tool.act(None, "power", 0)), ["Powered = false"]);
        let off = Snapshot {
            powered: false,
            devices: Vec::new(),
            ..desk()
        };
        tool.snapshot(Ok(off), 0);
        assert_eq!(says(&tool).0, "Bluetooth is off.");
        // Keys for a list that isn't there do nothing.
        assert!(tool.act(None, "scan", 0).is_empty());
        assert_eq!(said(&tool.act(None, "power", 0)), ["Powered = true"]);
        tool.snapshot(Ok(desk()), 0);
        let model = tool.model();
        assert_eq!(says(&tool).0, "Bluetooth is on");
        assert_eq!(model.verb("scan").unwrap().label, "scan");
        assert_eq!((model.confirm, model.icon.status), (None, None));
    }

    #[test]
    fn a_paired_device_connects_and_says_so() {
        let mut tool = tool(desk());
        assert_eq!(
            said(&tool.act(Some(K3), "connect", 0)),
            [format!("Connect {K3}")]
        );
        assert_eq!(row(&tool, K3).sub.as_deref(), Some("connecting"));
        assert_eq!(
            says(&tool),
            ("connecting to Keychron K3".into(), Some(Tone::Progress))
        );
        assert_eq!(tool.model().icon.status, Some(Tone::Progress));
        assert!(tool.event(done(Op::Connect, K3), 0).is_empty());
        tool.snapshot(Ok(with(desk(), K3, |d| d.connected = true)), 0);
        assert_eq!(says(&tool), ("connected to Keychron K3".into(), None));
        let model = tool.model();
        assert_eq!(model.icon, Icon::new(State::Connected));
        assert_eq!(ids(&model.sections[0]), [K3, XM5]);
    }

    #[test]
    fn a_device_that_is_off_fails_red_and_the_red_lapses() {
        let mut tool = tool(desk());
        tool.act(Some(MX), "connect", 0);
        let calls = tool.event(
            failed(
                Op::Connect,
                MX,
                "org.bluez.Error.Failed",
                "br-connection-page-timeout",
            ),
            2_200,
        );
        assert!(calls.is_empty());
        assert_eq!(
            says(&tool),
            (
                "MX Master 3S didn't answer. Is it on and in range?".into(),
                Some(Tone::Failed)
            )
        );
        assert_eq!(row(&tool, MX).sub.as_deref(), Some("mouse"));
        assert_eq!(tool.model().icon.status, Some(Tone::Failed));
        assert_eq!(tool.deadline(), Some(12_200));
        assert!(tool.tick(12_199).is_empty());
        assert_eq!(tool.model().icon.status, Some(Tone::Failed));
        tool.tick(12_200);
        assert_eq!(says(&tool), (String::new(), None));
        assert_eq!(tool.model().icon.status, None);
        // The next verb clears it as well.
        tool.act(Some(MX), "connect", 20_000);
        tool.event(
            failed(Op::Connect, MX, "org.bluez.Error.Failed", "Host is down"),
            21_000,
        );
        tool.act(None, "scan", 22_000);
        assert_eq!(tool.model().icon.status, None);
    }

    #[test]
    fn bluez_s_errors_read_as_the_spec_s_table() {
        let fail = |op, name: &str, message: &str| why(op, "Pixel 9", &Failure::new(name, message));
        let red = |text: &str| Outcome::Fail(text.into());
        assert_eq!(
            fail(
                Op::Connect,
                "org.bluez.Error.Failed",
                "br-connection-page-timeout"
            ),
            red("Pixel 9 didn't answer. Is it on and in range?")
        );
        assert_eq!(
            fail(Op::Connect, "org.bluez.Error.Failed", "Host is down"),
            red("Pixel 9 didn't answer. Is it on and in range?")
        );
        assert_eq!(
            fail(
                Op::Connect,
                "org.bluez.Error.Failed",
                "br-connection-profile-unavailable"
            ),
            red("no audio support for Pixel 9. Is PipeWire's Bluetooth module running?")
        );
        assert_eq!(
            fail(
                Op::Connect,
                "org.bluez.Error.Failed",
                "Protocol not available"
            ),
            red("no audio support for Pixel 9. Is PipeWire's Bluetooth module running?")
        );
        assert_eq!(
            fail(Op::Pair, "org.bluez.Error.AuthenticationFailed", ""),
            red("pairing with Pixel 9 failed: the codes didn't match")
        );
        for cancelled in ["AuthenticationCanceled", "AuthenticationRejected"] {
            assert_eq!(
                fail(Op::Pair, &format!("org.bluez.Error.{cancelled}"), ""),
                Outcome::Say("pairing cancelled".into())
            );
        }
        for late in ["AuthenticationTimeout", "ConnectionAttemptFailed"] {
            assert_eq!(
                fail(Op::Pair, &format!("org.bluez.Error.{late}"), ""),
                red("Pixel 9 didn't answer in time")
            );
        }
        for fine in ["AlreadyExists", "AlreadyConnected"] {
            assert_eq!(
                fail(Op::Pair, &format!("org.bluez.Error.{fine}"), ""),
                Outcome::Done
            );
        }
        assert_eq!(
            fail(Op::Connect, "org.bluez.Error.InProgress", ""),
            Outcome::Nothing
        );
        assert_eq!(
            fail(Op::Connect, "org.bluez.Error.NotReady", ""),
            red("Bluetooth is still starting")
        );
        assert_eq!(
            fail(Op::Connect, "org.freedesktop.DBus.Error.NoReply", ""),
            red("Pixel 9 didn't answer. Is it on and in range?")
        );
        assert_eq!(
            fail(Op::Connect, "org.bluez.Error.NotAuthorized", ""),
            red(NOT_ALLOWED)
        );
        assert_eq!(
            fail(Op::Connect, "org.bluez.Error.Failed", "Input/output error"),
            red("couldn't connect to Pixel 9 (org.bluez.Error.Failed)")
        );
        assert_eq!(
            fail(Op::Pair, "org.bluez.Error.ConnectionRefused", ""),
            red("couldn't pair with Pixel 9 (org.bluez.Error.ConnectionRefused)")
        );
    }

    #[test]
    fn a_connected_device_disconnects() {
        let mut tool = tool(desk());
        assert_eq!(
            said(&tool.act(Some(XM5), "disconnect", 0)),
            [format!("Disconnect {XM5}")]
        );
        assert_eq!(row(&tool, XM5).sub.as_deref(), Some("disconnecting"));
        tool.event(done(Op::Disconnect, XM5), 0);
        tool.snapshot(Ok(with(desk(), XM5, |d| d.connected = false)), 0);
        assert_eq!(says(&tool), ("disconnected WH-1000XM5".into(), None));
        assert_eq!(tool.model().icon, Icon::new(State::Idle));
    }

    #[test]
    fn a_speaker_pairs_and_connects_with_one_enter_and_no_prompt() {
        let mut tool = tool(scanned());
        tool.act(None, "scan", 0);
        // Pairing stops the scan, so the radio is free.
        assert_eq!(
            said(&tool.act(Some(JBL), "pair", 1_000)),
            ["StopDiscovery".to_string(), format!("Pair {JBL}")]
        );
        assert_eq!(row(&tool, JBL).sub.as_deref(), Some("pairing"));
        assert_eq!(
            says(&tool),
            ("pairing with JBL Flip 6".into(), Some(Tone::Progress))
        );
        assert_eq!(tool.model().verb("scan").unwrap().label, "scan");
        // Begun here, pressing Enter was the consent: it is trusted.
        assert_eq!(
            said(&tool.event(done(Op::Pair, JBL), 2_000)),
            [format!("Trusted {JBL}"), format!("Connect {JBL}")]
        );
        assert_eq!(row(&tool, JBL).sub.as_deref(), Some("connecting"));
        tool.event(done(Op::Connect, JBL), 3_000);
        assert_eq!(says(&tool), ("connected to JBL Flip 6".into(), None));
        assert_eq!(tool.model().prompt, None);
    }

    #[test]
    fn a_phone_compares_codes_and_yes_pairs_it() {
        let mut tool = tool(scanned());
        tool.act(Some(PIXEL), "pair", 0);
        let ask = Ask::Confirm {
            device: PIXEL.into(),
            passkey: 482_913,
        };
        assert!(tool.event(Event::Asked(ask), 700).is_empty());
        let model = tool.model();
        let prompt = model.prompt.unwrap();
        assert_eq!(prompt.kind, PromptKind::Compare);
        assert_eq!(prompt.label, "Does Pixel 9 show this code?");
        assert_eq!(prompt.code.as_deref(), Some("482 913"));
        assert_eq!(prompt.row, PIXEL);
        assert_eq!(model.icon.status, Some(Tone::Attention));
        assert_eq!(model.status, None);
        assert_eq!(said(&tool.answer(PIXEL, secret(""), 900)), ["accept"]);
        assert_eq!(tool.model().prompt, None);
        assert_eq!(
            says(&tool),
            ("pairing with Pixel 9".into(), Some(Tone::Progress))
        );
        assert_eq!(
            said(&tool.event(done(Op::Pair, PIXEL), 1_800)),
            [format!("Trusted {PIXEL}"), format!("Connect {PIXEL}")]
        );
    }

    #[test]
    fn escape_on_a_comparison_turns_it_down_on_both_devices() {
        let mut tool = tool(scanned());
        tool.act(Some(PIXEL), "pair", 0);
        tool.event(
            Event::Asked(Ask::Confirm {
                device: PIXEL.into(),
                passkey: 7,
            }),
            0,
        );
        assert_eq!(
            tool.model().prompt.unwrap().code.as_deref(),
            Some("000 007")
        );
        // The rejection is what tells the phone.
        assert_eq!(said(&tool.cancel(PIXEL, 0)), ["Rejected"]);
        assert_eq!(says(&tool), ("pairing cancelled".into(), None));
        assert_eq!(tool.model().prompt, None);
        tool.event(
            failed(
                Op::Pair,
                PIXEL,
                "org.bluez.Error.AuthenticationRejected",
                "",
            ),
            0,
        );
        assert_eq!(says(&tool), ("pairing cancelled".into(), None));
        assert_eq!(row(&tool, PIXEL).sub.as_deref(), Some("phone · 21:F4"));
        assert_eq!(tool.model().icon.status, None);
    }

    #[test]
    fn a_keyboard_shows_its_code_with_the_digits_typed_so_far() {
        let mut tool = tool(scanned());
        tool.act(Some(K8), "pair", 0);
        let shown = |entered| {
            Event::Asked(Ask::Display {
                device: K8.into(),
                passkey: 291_604,
                entered,
            })
        };
        tool.event(shown(0), 0);
        let prompt = tool.model().prompt.unwrap();
        assert_eq!(prompt.kind, PromptKind::Show);
        assert_eq!(prompt.label, "Type this on Keychron K8, then press Enter.");
        assert_eq!(
            (prompt.code.as_deref(), prompt.entered),
            (Some("291 604"), Some(0))
        );
        tool.event(shown(3), 0);
        assert_eq!(tool.model().prompt.unwrap().entered, Some(3));
        // Enter has nothing to send: the keyboard is where it's typed.
        assert!(tool.answer(K8, secret(""), 0).is_empty());
        assert!(tool.model().prompt.is_some());
        tool.event(shown(6), 0);
        tool.event(done(Op::Pair, K8), 0);
        assert_eq!(tool.model().prompt, None);
        assert_eq!(row(&tool, K8).sub.as_deref(), Some("connecting"));
    }

    #[test]
    fn escape_on_a_code_to_type_cancels_the_pairing() {
        let mut tool = tool(scanned());
        tool.act(Some(K8), "pair", 0);
        tool.event(
            Event::Asked(Ask::DisplayPin {
                device: K8.into(),
                pin: "0571".into(),
            }),
            0,
        );
        assert_eq!(tool.model().prompt.unwrap().code.as_deref(), Some("0571"));
        assert_eq!(said(&tool.cancel(K8, 0)), [format!("CancelPairing {K8}")]);
        assert_eq!(tool.model().prompt, None);
    }

    #[test]
    fn a_passkey_takes_six_digits_and_is_never_in_the_model() {
        let mut tool = tool(scanned());
        tool.act(Some(K8), "pair", 0);
        tool.event(Event::Asked(Ask::Passkey { device: K8.into() }), 0);
        let prompt = tool.model().prompt.unwrap();
        assert_eq!(prompt.kind, PromptKind::Number);
        assert_eq!(prompt.label, "Enter the code shown on Keychron K8");
        for wrong in ["12a", "1234567", ""] {
            assert!(tool.answer(K8, secret(wrong), 0).is_empty(), "{wrong}");
            let prompt = tool.model().prompt.unwrap();
            assert_eq!(prompt.error.as_deref(), Some("The code is up to 6 digits."));
        }
        assert_eq!(
            said(&tool.answer(K8, secret("135792"), 0)),
            ["passkey 135792"]
        );
        let json = serde_json::to_string(&tool.model()).unwrap();
        assert!(!json.contains("135792"));
    }

    #[test]
    fn a_pin_goes_into_its_reply_and_nowhere_else() {
        let mut tool = tool(scanned());
        tool.act(Some(JBL), "pair", 0);
        tool.event(Event::Asked(Ask::Pin { device: JBL.into() }), 0);
        let prompt = tool.model().prompt.unwrap();
        assert_eq!(prompt.kind, PromptKind::Text);
        assert!(!prompt.secret);
        assert_eq!(prompt.label, "PIN for JBL Flip 6 (often 0000)");
        assert!(tool.answer(JBL, secret(""), 0).is_empty());
        assert!(tool.answer(JBL, secret(&"9".repeat(17)), 0).is_empty());
        assert_eq!(
            tool.model().prompt.unwrap().error.as_deref(),
            Some("A PIN is 1 to 16 characters.")
        );
        assert_eq!(said(&tool.answer(JBL, secret("4821"), 0)), ["pin 4821"]);
        let json = serde_json::to_string(&tool.model()).unwrap();
        assert!(!json.contains("4821"));
        // Turned down instead, the agent says it was not answered.
        tool.event(Event::Asked(Ask::Pin { device: JBL.into() }), 0);
        assert_eq!(said(&tool.cancel(JBL, 0)), ["Canceled"]);
    }

    #[test]
    fn a_phone_asking_with_the_drawer_closed_turns_the_rune_amber() {
        let ingrid = Device {
            rssi: Some(-50),
            ..device(IPHONE, "Ingrid's iPhone", "phone")
        };
        let mut snapshot = desk();
        snapshot.devices.push(ingrid);
        let mut tool = tool(snapshot.clone());
        tool.event(
            Event::Asked(Ask::Confirm {
                device: IPHONE.into(),
                passkey: 617_250,
            }),
            0,
        );
        let model = tool.model();
        assert_eq!(model.icon.status, Some(Tone::Attention));
        let prompt = model.prompt.unwrap();
        assert_eq!(
            prompt.label,
            "Ingrid's iPhone wants to pair. Does it show this code?"
        );
        assert_eq!(prompt.code.as_deref(), Some("617 250"));
        assert_eq!(
            says(&tool),
            (
                "Ingrid's iPhone wants to pair".into(),
                Some(Tone::Attention)
            )
        );
        // Accepted, it pairs, and only then is it trusted.
        assert_eq!(said(&tool.answer(IPHONE, secret(""), 0)), ["accept"]);
        assert_eq!(row(&tool, IPHONE).sub.as_deref(), Some("pairing"));
        assert_eq!(tool.model().icon.status, Some(Tone::Progress));
        let paired = with(snapshot, IPHONE, |d| d.paired = true);
        assert_eq!(
            said(&tool.snapshot(Ok(paired.clone()), 0)),
            [format!("Trusted {IPHONE}")]
        );
        assert_eq!(says(&tool), ("paired with Ingrid's iPhone".into(), None));
        assert!(tool.snapshot(Ok(paired), 0).is_empty());
    }

    #[test]
    fn a_pairing_with_no_code_from_the_other_side_is_asked_about() {
        let mut snapshot = scanned();
        snapshot.devices.retain(|d| d.address != JBL);
        let mut tool = tool(snapshot);
        tool.event(Event::Asked(Ask::Authorize { device: JBL.into() }), 0);
        let prompt = tool.model().prompt.unwrap();
        // Not listed yet: it goes by its address.
        assert_eq!(prompt.label, format!("Pair with {JBL}?"));
        assert_eq!((prompt.kind, prompt.code), (PromptKind::Compare, None));
        assert_eq!(said(&tool.cancel(JBL, 0)), ["Rejected"]);
    }

    #[test]
    fn bluez_giving_up_closes_the_prompt() {
        let mut tool = tool(scanned());
        tool.act(Some(PIXEL), "pair", 0);
        tool.event(
            Event::Asked(Ask::Passkey {
                device: PIXEL.into(),
            }),
            0,
        );
        assert!(tool.event(Event::Withdrawn, 0).is_empty());
        assert_eq!(tool.model().prompt, None);
        assert_eq!(says(&tool), ("pairing cancelled".into(), None));
        // An answer after that is to nothing.
        assert!(tool.answer(PIXEL, secret("123456"), 0).is_empty());
    }

    #[test]
    fn a_device_that_isn_t_trusted_is_turned_away_and_said_so() {
        let mut tool = tool(scanned());
        assert_eq!(
            said(&tool.event(Event::Service(JBL.into()), 0)),
            [format!("Authorize {JBL} = false")]
        );
        assert_eq!(
            says(&tool),
            (
                "JBL Flip 6 tried to connect but isn't trusted".into(),
                Some(Tone::Attention)
            )
        );
        assert_eq!(tool.model().prompt, None);
    }

    #[test]
    fn d_twice_forgets_and_anything_else_keeps() {
        let mut tool = tool(desk());
        assert!(tool.act(Some(K3), "forget", 0).is_empty());
        assert_eq!(
            tool.model().confirm,
            Some(Confirm {
                row: K3.into(),
                verb: "forget".into(),
                seconds: None,
            })
        );
        assert_eq!(
            says(&tool),
            (
                "press d again to forget Keychron K3".into(),
                Some(Tone::Attention)
            )
        );
        assert!(tool.cancel(K3, 0).is_empty());
        assert_eq!((tool.model().confirm, says(&tool).0), (None, String::new()));

        tool.act(Some(K3), "forget", 0);
        assert_eq!(
            said(&tool.act(Some(K3), "forget", 0)),
            [format!("RemoveDevice {K3}")]
        );
        assert_eq!(says(&tool), ("forgot Keychron K3".into(), None));
        let gone = Snapshot {
            devices: desk()
                .devices
                .into_iter()
                .filter(|d| d.address != K3)
                .collect(),
            ..desk()
        };
        tool.snapshot(Ok(gone), 0);
        assert!(tool.model().row(K3).is_none());
        // A nearby device isn't paired: there is nothing to forget.
        let mut tool = super::tests::tool(scanned());
        assert!(tool.act(Some(PIXEL), "forget", 0).is_empty());
        assert_eq!(tool.model().confirm, None);
    }

    #[test]
    fn a_scan_counts_down_and_stops_by_itself_or_with_the_drawer() {
        let mut tool = tool(desk());
        assert_eq!(said(&tool.act(None, "scan", 0)), ["StartDiscovery"]);
        assert_eq!(
            says(&tool),
            ("scanning · 30 s".into(), Some(Tone::Progress))
        );
        assert_eq!(tool.model().verb("scan").unwrap().label, "stop scan");
        assert_eq!(tool.deadline(), Some(1_000));
        tool.tick(1_500);
        assert_eq!(says(&tool).0, "scanning · 29 s");
        assert_eq!(tool.deadline(), Some(2_000));
        assert!(tool.tick(29_999).is_empty());
        assert_eq!(said(&tool.tick(30_000)), ["StopDiscovery"]);
        assert_eq!((says(&tool).0, tool.deadline()), (String::new(), None));

        // s again stops it.
        tool.act(None, "scan", 40_000);
        assert_eq!(said(&tool.act(None, "scan", 41_000)), ["StopDiscovery"]);
        assert_eq!(says(&tool), ("scan stopped".into(), None));

        // And so does closing the drawer, which opening doesn't start.
        assert!(tool.visible(true, 50_000).is_empty());
        tool.act(None, "scan", 50_000);
        assert_eq!(said(&tool.visible(false, 51_000)), ["StopDiscovery"]);
        assert!(tool.visible(false, 52_000).is_empty());
        assert_eq!(says(&tool).0, "");
    }

    #[test]
    fn a_scan_bluez_refuses_is_over() {
        let mut tool = tool(desk());
        tool.act(None, "scan", 0);
        tool.event(
            Event::Refused(
                Call::Discover(true),
                Failure::new("org.bluez.Error.NotReady", ""),
            ),
            0,
        );
        assert_eq!(
            says(&tool),
            (
                "couldn't scan (org.bluez.Error.NotReady)".into(),
                Some(Tone::Failed)
            )
        );
        assert_eq!(tool.model().verb("scan").unwrap().label, "scan");
        // Stopping a scan that had stopped is nothing to speak of.
        tool.event(
            Event::Refused(
                Call::Discover(false),
                Failure::new("org.bluez.Error.Failed", "No discovery started"),
            ),
            20_000,
        );
        tool.tick(20_000);
        assert_eq!(says(&tool).0, "");
        tool.event(
            Event::Refused(
                Call::Power(false),
                Failure::new("org.freedesktop.DBus.Error.AccessDenied", ""),
            ),
            0,
        );
        assert_eq!(says(&tool), (NOT_ALLOWED.into(), Some(Tone::Failed)));
    }

    #[test]
    fn a_low_battery_reads_low_in_amber_and_ambers_the_rune() {
        let mut tool = Tool::default();
        tool.snapshot(Ok(with(desk(), XM5, |d| d.battery = Some(12))), 0);
        let headphones = row(&tool, XM5);
        assert_eq!(headphones.sub.as_deref(), Some("headphones · low"));
        assert_eq!(headphones.tone, Some(Tone::Attention));
        assert_eq!(headphones.trailing.as_deref(), Some("12%"));
        let model = tool.model();
        assert_eq!(
            model.icon,
            Icon {
                state: State::Connected,
                status: Some(Tone::Attention)
            }
        );
        assert_eq!(
            says(&tool),
            ("WH-1000XM5 battery low (12%)".into(), Some(Tone::Attention))
        );
        // A battery is only shown while connected.
        let apart = super::tests::tool(with(desk(), MX, |d| d.battery = Some(40)));
        assert_eq!(row(&apart, MX).trailing, None);
    }

    #[test]
    fn a_battery_warns_at_15_and_5_percent_and_again_after_charging_past_20() {
        let mut tool = tool(desk());
        let at = |tool: &mut Tool, percent: u8| {
            let snapshot = with(desk(), XM5, |d| d.battery = Some(percent));
            said(&tool.snapshot(Ok(snapshot), 0))
        };
        assert!(at(&mut tool, 15).is_empty());
        assert_eq!(
            at(&mut tool, 14),
            ["Notify WH-1000XM5 battery low · 14% left"]
        );
        // Hovering round 15% says nothing more.
        for percent in [13, 15, 14, 16, 14] {
            assert!(at(&mut tool, percent).is_empty(), "{percent}");
        }
        assert_eq!(
            at(&mut tool, 5),
            ["Notify WH-1000XM5 almost empty · 5% left. It will disconnect soon."]
        );
        assert!(at(&mut tool, 4).is_empty());
        assert!(at(&mut tool, 20).is_empty());
        assert!(at(&mut tool, 14).is_empty());
        // Charged past 20%, both are armed again.
        assert!(at(&mut tool, 21).is_empty());
        assert_eq!(
            at(&mut tool, 14),
            ["Notify WH-1000XM5 battery low · 14% left"]
        );

        // A device that connects nearly empty gets the second warning only.
        let mut fresh = super::tests::tool(desk());
        assert_eq!(
            at(&mut fresh, 3),
            ["Notify WH-1000XM5 almost empty · 3% left. It will disconnect soon."]
        );
        let notice = fresh.snapshot(Ok(with(desk(), XM5, |d| d.battery = Some(80))), 0);
        assert!(notice.is_empty());
    }

    #[test]
    fn a_battery_warning_is_for_a_connected_device_of_one_s_own() {
        let mut tool = tool(desk());
        // It disconnected at 3%: nothing more is said.
        let gone = with(desk(), XM5, |d| {
            d.connected = false;
            d.battery = Some(3);
        });
        assert!(tool.snapshot(Ok(gone), 0).is_empty());
        let stranger = Device {
            connected: true,
            battery: Some(10),
            ..nearby(PIXEL, "Pixel 9", "phone", -40)
        };
        let mut snapshot = desk();
        snapshot.devices.push(stranger);
        assert!(tool.snapshot(Ok(snapshot), 0).is_empty());
    }

    #[test]
    fn a_name_in_a_warning_is_escaped() {
        let mut tool = tool(desk());
        let named = with(desk(), XM5, |d| {
            d.alias = "<b>Bob's</b> & \"co\"\u{7}".into();
            d.battery = Some(10);
        });
        let calls = tool.snapshot(Ok(named), 0);
        let [Call::Notify(notice)] = &calls[..] else {
            panic!("one warning: {calls:?}");
        };
        // The summary is plain text: the name as it is drawn, with no
        // control characters, and not escaped. The body is markup.
        assert_eq!(notice.summary, "<b>Bob's</b> & \"co\" battery low");
        assert_eq!(notice.body, "10% left");
        assert_eq!((notice.device.as_str(), notice.critical), (XM5, false));
        assert_eq!(
            escape("<b>Bob's</b> & \"co\""),
            "&lt;b&gt;Bob&#39;s&lt;/b&gt; &amp; &quot;co&quot;"
        );
    }

    fn incoming() -> (Tool, Snapshot) {
        let ingrid = Device {
            rssi: Some(-50),
            ..device(IPHONE, "Ingrid's iPhone", "phone")
        };
        let mut snapshot = desk();
        snapshot.devices.push(ingrid);
        let tool = tool(snapshot.clone());
        (tool, snapshot)
    }

    #[test]
    fn an_accepted_pairing_that_never_finishes_is_given_up_and_not_trusted_later() {
        let (mut tool, snapshot) = incoming();
        let ask = Ask::Confirm {
            device: IPHONE.into(),
            passkey: 617_250,
        };
        tool.event(Event::Asked(ask), 0);
        tool.answer(IPHONE, secret(""), 1_000);
        assert_eq!(tool.model().icon.status, Some(Tone::Progress));
        assert_eq!(tool.deadline(), Some(61_000));
        // The phone said no on its side: BlueZ tells the agent nothing.
        assert!(tool.tick(60_999).is_empty());
        assert_eq!(row(&tool, IPHONE).sub.as_deref(), Some("pairing"));
        tool.tick(61_000);
        assert_eq!(
            says(&tool),
            (
                "pairing with Ingrid's iPhone didn't finish".into(),
                Some(Tone::Failed)
            )
        );
        assert_eq!(row(&tool, IPHONE).sub.as_deref(), Some("phone · 5E:17"));
        // Paired later with bluetoothctl, it is not made trusted from here.
        let paired = with(snapshot, IPHONE, |d| d.paired = true);
        assert!(tool.snapshot(Ok(paired), 70_000).is_empty());
        tool.tick(80_000);
        assert_eq!(tool.model().icon.status, None);
    }

    #[test]
    fn an_accepted_pairing_whose_device_goes_is_given_up() {
        let (mut tool, _) = incoming();
        tool.event(
            Event::Asked(Ask::Authorize {
                device: IPHONE.into(),
            }),
            0,
        );
        tool.answer(IPHONE, secret(""), 0);
        tool.snapshot(Ok(desk()), 5_000);
        assert_eq!(says(&tool).1, Some(Tone::Failed));
        assert_eq!(tool.model().icon.status, Some(Tone::Failed));
        tool.tick(15_000);
        assert_eq!(tool.model().icon.status, None);
    }

    #[test]
    fn a_code_shown_for_a_pairing_the_device_began_lapses_too() {
        let (mut tool, _) = incoming();
        let shown = Ask::DisplayPin {
            device: IPHONE.into(),
            pin: "0571".into(),
        };
        tool.event(Event::Asked(shown), 0);
        assert!(tool.model().prompt.is_some());
        tool.tick(60_000);
        assert_eq!(tool.model().prompt, None);
        assert_eq!(tool.model().icon.status, None);
    }

    #[test]
    fn a_device_just_agreed_to_may_connect_its_services() {
        let (mut tool, snapshot) = incoming();
        let ask = Ask::Confirm {
            device: IPHONE.into(),
            passkey: 617_250,
        };
        tool.event(Event::Asked(ask), 0);
        // Not before the user says yes.
        assert_eq!(
            said(&tool.event(Event::Service(IPHONE.into()), 0)),
            [format!("Authorize {IPHONE} = false")]
        );
        tool.answer(IPHONE, secret(""), 1_000);
        // Bonded, the phone connects its profiles before it is trusted.
        let paired = with(snapshot, IPHONE, |d| d.paired = true);
        tool.snapshot(Ok(paired), 1_200);
        assert_eq!(
            said(&tool.event(Event::Service(IPHONE.into()), 1_300)),
            [format!("Authorize {IPHONE} = true")]
        );
        assert_eq!(says(&tool), ("paired with Ingrid's iPhone".into(), None));
        // Another device is not, and a minute on neither is this one.
        assert_eq!(
            said(&tool.event(Event::Service(K3.into()), 1_300)),
            [format!("Authorize {K3} = false")]
        );
        tool.tick(61_000);
        assert_eq!(
            said(&tool.event(Event::Service(IPHONE.into()), 61_000)),
            [format!("Authorize {IPHONE} = false")]
        );
    }

    #[test]
    fn a_pairing_begun_here_may_connect_its_services_before_it_is_trusted() {
        let mut tool = tool(scanned());
        tool.act(Some(JBL), "pair", 0);
        tool.event(done(Op::Pair, JBL), 2_000);
        assert_eq!(
            said(&tool.event(Event::Service(JBL.into()), 2_010)),
            [format!("Authorize {JBL} = true")]
        );
    }

    #[test]
    fn a_pairing_begun_here_lets_services_in_only_once_bonded() {
        let mut tool = tool(scanned());
        tool.act(Some(JBL), "pair", 0);
        // Enter alone is no bond.
        assert_eq!(
            said(&tool.event(Event::Service(JBL.into()), 10)),
            [format!("Authorize {JBL} = false")]
        );
        // Bonded, before Pair has come back.
        tool.snapshot(Ok(with(scanned(), JBL, |d| d.paired = true)), 20);
        assert_eq!(
            said(&tool.event(Event::Service(JBL.into()), 30)),
            [format!("Authorize {JBL} = true")]
        );
    }

    #[test]
    fn a_pairing_that_failed_or_was_withdrawn_lets_nothing_in() {
        let service = |tool: &mut Tool, device: &str, now| {
            said(&tool.event(Event::Service(device.into()), now))
        };
        // Accepted, then the codes didn't match.
        let (mut tool, _) = incoming();
        let ask = Ask::Confirm {
            device: IPHONE.into(),
            passkey: 1,
        };
        tool.event(Event::Asked(ask.clone()), 0);
        tool.answer(IPHONE, secret(""), 0);
        tool.event(
            failed(Op::Pair, IPHONE, "org.bluez.Error.AuthenticationFailed", ""),
            100,
        );
        assert_eq!(
            service(&mut tool, IPHONE, 200),
            [format!("Authorize {IPHONE} = false")]
        );

        // Accepted, then BlueZ gave up.
        let (mut tool, _) = incoming();
        tool.event(Event::Asked(ask.clone()), 0);
        tool.answer(IPHONE, secret(""), 0);
        tool.event(Event::Withdrawn, 100);
        assert_eq!(
            service(&mut tool, IPHONE, 200),
            [format!("Authorize {IPHONE} = false")]
        );

        // Accepted, and the device went before it bonded.
        let (mut tool, _) = incoming();
        tool.event(Event::Asked(ask), 0);
        tool.answer(IPHONE, secret(""), 0);
        tool.snapshot(Ok(desk()), 100);
        assert_eq!(
            service(&mut tool, IPHONE, 200),
            [format!("Authorize {IPHONE} = false")]
        );

        // Begun here, and it failed.
        let mut tool = super::tests::tool(scanned());
        tool.act(Some(JBL), "pair", 0);
        tool.event(
            failed(Op::Pair, JBL, "org.bluez.Error.AuthenticationTimeout", ""),
            100,
        );
        assert_eq!(
            service(&mut tool, JBL, 200),
            [format!("Authorize {JBL} = false")]
        );
    }

    #[test]
    fn a_question_left_unanswered_as_long_as_bluez_waits_goes() {
        for ask in [
            Ask::Confirm {
                device: IPHONE.into(),
                passkey: 1,
            },
            Ask::Passkey {
                device: IPHONE.into(),
            },
            Ask::Pin {
                device: IPHONE.into(),
            },
        ] {
            let (mut tool, _) = incoming();
            tool.event(Event::Asked(ask), 1_000);
            assert_eq!(tool.deadline(), Some(61_000));
            assert!(tool.tick(60_999).is_empty());
            assert!(tool.model().prompt.is_some());
            tool.tick(61_000);
            assert_eq!(tool.model().prompt, None);
            assert_eq!(tool.model().icon.status, None);
        }
    }

    #[test]
    fn a_reply_names_the_device_it_answers() {
        let mut tool = tool(scanned());
        tool.act(Some(PIXEL), "pair", 0);
        let ask = Ask::Confirm {
            device: PIXEL.into(),
            passkey: 1,
        };
        tool.event(Event::Asked(ask), 0);
        let calls = tool.answer(PIXEL, secret(""), 0);
        assert!(
            matches!(&calls[..], [Call::Reply { device, reply: Reply::Accept }] if device == PIXEL)
        );
        // A newer question about another device turns the older down, by
        // name, and an answer meant for the older answers nothing.
        tool.event(Event::Asked(Ask::Passkey { device: K8.into() }), 0);
        let calls = tool.event(Event::Asked(Ask::Pin { device: JBL.into() }), 0);
        assert!(
            matches!(&calls[..], [Call::Reply { device, reply: Reply::Cancel }] if device == K8)
        );
        assert!(tool.answer(K8, secret("123456"), 0).is_empty());
        assert!(tool.cancel(K8, 0).is_empty());
        let calls = tool.cancel(JBL, 0);
        assert!(
            matches!(&calls[..], [Call::Reply { device, reply: Reply::Cancel }] if device == JBL)
        );
        // A code shown is answered already: nothing waits to be turned down.
        tool.event(
            Event::Asked(Ask::Display {
                device: K8.into(),
                passkey: 2,
                entered: 0,
            }),
            0,
        );
        assert!(tool
            .event(Event::Asked(Ask::Pin { device: JBL.into() }), 0)
            .is_empty());
    }

    #[test]
    fn a_connect_already_under_way_leaves_no_blue_line_behind() {
        let mut tool = tool(desk());
        tool.act(Some(K3), "connect", 0);
        assert!(tool
            .event(
                failed(Op::Connect, K3, "org.bluez.Error.InProgress", ""),
                100
            )
            .is_empty());
        assert_eq!(says(&tool), (String::new(), None));
        assert_eq!(tool.model().icon.status, None);
        assert_eq!(row(&tool, K3).sub.as_deref(), Some("keyboard"));
    }

    #[test]
    fn bluetoothd_going_ends_the_scan_on_the_connection_that_outlived_it() {
        let mut tool = tool(desk());
        tool.act(None, "scan", 0);
        assert_eq!(
            said(&tool.snapshot(Err(Absent::Daemon), 1_000)),
            ["StopDiscovery"]
        );
        assert!(tool.snapshot(Err(Absent::Daemon), 2_000).is_empty());
    }

    #[test]
    fn a_pin_is_at_most_16_bytes() {
        let mut tool = tool(scanned());
        tool.act(Some(JBL), "pair", 0);
        tool.event(Event::Asked(Ask::Pin { device: JBL.into() }), 0);
        // Nine characters, eighteen bytes.
        assert!(tool.answer(JBL, secret(&"ø".repeat(9)), 0).is_empty());
        assert!(tool.model().prompt.unwrap().error.is_some());
        assert_eq!(said(&tool.answer(JBL, secret(&"9".repeat(16)), 0)).len(), 1);
    }

    #[test]
    fn names_are_drawn_without_their_control_characters() {
        let tool = tool(with(scanned(), PIXEL, |d| {
            d.alias = "Your\u{1b}[31m keyboard".into()
        }));
        let pixel = row(&tool, PIXEL);
        assert_eq!(pixel.name, "Your[31m keyboard");
        // Whatever it calls itself, its kind and address say what it is.
        assert_eq!(pixel.sub.as_deref(), Some("phone · 21:F4"));
    }

    #[test]
    fn a_verb_for_a_row_that_doesn_t_take_it_does_nothing() {
        let mut tool = tool(scanned());
        assert!(tool.act(Some(XM5), "connect", 0).is_empty());
        assert!(tool.act(Some(K3), "disconnect", 0).is_empty());
        assert!(tool.act(Some(XM5), "pair", 0).is_empty());
        assert!(tool.act(Some("00:00:00:00:00:00"), "connect", 0).is_empty());
        assert!(tool.act(None, "connect", 0).is_empty());
        assert_eq!(tool.model().icon.status, None);
    }
}
