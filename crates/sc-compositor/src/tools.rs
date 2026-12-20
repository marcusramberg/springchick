//! The tools installed, each with this shell's link to its socket and the
//! model it last sent: what the drawers by the rail show (`drawer.rs`), and
//! whom the omnibar asks for rows (`providers.rs`).

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use sc_controls_client::{Client, Event, Model};
use sc_controls_model::{Manifest, Message, Scope, Session, Status, Tone, Verb};
use tracing::{info, warn};

/// The Displays drawer's slider, which the brightness keys move.
pub(crate) const BRIGHTNESS: &str = "brightness";

/// The Sound tool's row for the default output, which the volume keys step.
pub(crate) const VOLUME: &str = "volume";

/// The rail's guess at a volume key's step, as the Sound tool does it.
pub(crate) fn stepped(sound: sc_status::Sound, verb: &str) -> sc_status::Sound {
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

/// A gone socket is retried after this long, then doubling up to `RETRY_MAX`.
pub(crate) const RETRY: Duration = Duration::from_secs(1);
pub(crate) const RETRY_MAX: Duration = Duration::from_secs(30);

/// Where things stand with a tool's socket.
pub(crate) enum Link {
    /// Not asked for yet.
    Idle,
    Up {
        client: Client,
        events: Receiver<Event>,
    },
    /// Gone, or never there: when to try again, and the wait after that.
    Down { retry: Instant, wait: Duration },
}

pub(crate) struct Tool {
    pub(crate) manifest: Manifest,
    pub(crate) link: Link,
    /// `None` with nothing to control, or no tool.
    pub(crate) model: Option<Model>,
    /// Its drawer while the socket is gone or the tool has nothing to show.
    pub(crate) absent: Option<Model>,
    /// Why the tool has nothing to show, in its own words.
    pub(crate) why: Option<String>,
    /// And nothing a launcher should list either.
    pub(crate) unlisted: bool,
    /// It has just said so: a drawer open on it closes.
    pub(crate) vanished: bool,
    /// The Rex sessions it was last told of, on this connection.
    pub(crate) told: Option<Vec<Session>>,
    /// Where what it says as a provider goes: to the event loop, which
    /// wakes for it.
    pub(crate) tell: Option<Teller>,
}

/// What a tool said as a provider, with its id.
pub(crate) type Told = (String, Event);
pub(crate) type Teller = calloop::channel::Sender<Told>;

/// A drawer that says its tool is absent and why.
pub(crate) fn absent(name: &str, reason: &str) -> Model {
    notice(name, format!("{name} isn't there: {reason}"))
}

/// A drawer with nothing in it but what went wrong, and the way out.
pub(crate) fn notice(title: &str, text: String) -> Model {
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
    pub(crate) fn new(manifest: Manifest) -> Tool {
        Tool {
            manifest,
            link: Link::Idle,
            model: None,
            absent: None,
            why: None,
            unlisted: false,
            vanished: false,
            told: None,
            tell: None,
        }
    }

    /// Takes in what the tool says it shows, or why it has nothing to show.
    pub(crate) fn take(&mut self, model: Option<Model>) {
        let why = model.as_ref().and_then(|model| model.absent.clone());
        self.unlisted = model.as_ref().is_some_and(|model| model.unlisted);
        self.vanished |= why.is_some() && self.why.is_none();
        self.absent = why.as_ref().map(|why| {
            let title = model.as_ref().map_or(&self.manifest.name, |m| &m.title);
            notice(title, why.clone())
        });
        self.model = model.filter(|model| model.absent.is_none());
        self.why = why;
    }

    pub(crate) fn lost(&mut self, reason: &str, now: Instant) {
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
    pub(crate) fn connect(&mut self, now: Instant) {
        let (tx, events) = mpsc::channel();
        let (tell, id) = (self.tell.clone(), self.manifest.id.clone());
        let connected = sc_controls_client::connect(&self.manifest.socket_path(), move |event| {
            let provided = matches!(
                event,
                Event::Results { .. } | Event::Refused { .. } | Event::Picked(_)
            );
            match &tell {
                Some(tell) if provided => drop(tell.send((id.clone(), event))),
                _ => drop(tx.send(event)),
            }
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
    pub(crate) fn poll(&mut self, now: Instant, wanted: bool) -> bool {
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
                    Event::Results { .. } | Event::Refused { .. } | Event::Picked(_) => {}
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

    /// Connects if it never has, or if it is time to try a gone socket
    /// again. True with the link up.
    pub(crate) fn reach(&mut self, now: Instant) -> bool {
        match self.link {
            Link::Idle => self.connect(now),
            Link::Down { retry, .. } if now >= retry => self.connect(now),
            _ => {}
        }
        self.is_up()
    }

    pub(crate) fn is_up(&self) -> bool {
        matches!(self.link, Link::Up { .. })
    }

    /// Its link's client, while it is up.
    pub(crate) fn client(&self) -> Option<&Client> {
        match &self.link {
            Link::Up { client, .. } => Some(client),
            _ => None,
        }
    }

    /// What its drawer shows: its model, or that it is absent.
    pub(crate) fn shown(&self) -> Option<&Model> {
        self.model.as_ref().or(self.absent.as_ref())
    }

    pub(crate) fn send(&self, messages: Vec<Message>) {
        if let Link::Up { client, .. } = &self.link {
            messages
                .into_iter()
                .for_each(|message| client.send(message));
        }
    }

    pub(crate) fn visible(&self, open: bool) {
        if let Link::Up { client, .. } = &self.link {
            client.visible(open);
        }
    }

    /// Tells the tool which Rex sessions are attached here, if that changed.
    pub(crate) fn tell(&mut self, sessions: &[Session]) {
        if let Link::Up { client, .. } = &self.link {
            if self.told.as_deref() != Some(sessions) {
                client.sessions(sessions.to_vec());
                self.told = Some(sessions.to_vec());
            }
        }
    }

    /// The robot as the tool has it: lit while an agent is listed.
    pub(crate) fn robot(&self) -> Option<sc_status::Agents> {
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
    pub(crate) fn rune(&self) -> Option<sc_status::Bluetooth> {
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
    pub(crate) fn speaker(&self) -> Option<sc_status::Sound> {
        let icon = self.model.as_ref()?.icon.as_object()?;
        Some(sc_status::Sound {
            volume: icon.get("volume")?.as_f64()? as f32,
            muted: icon.get("muted").and_then(|m| m.as_bool()).unwrap_or(false),
            failed: icon.get("status").and_then(|s| s.as_str()) == Some("failed"),
        })
    }

    /// Sends the Sound tool a volume key; returns what the speaker comes to.
    pub(crate) fn volume_key(
        &self,
        verb: &str,
        from: Option<sc_status::Sound>,
    ) -> Option<sc_status::Sound> {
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
    pub(crate) fn screens(&self) -> Option<Option<sc_status::Displays>> {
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
    pub(crate) fn switches(&self) -> bool {
        let icon = self.model.as_ref().map(|model| &model.icon);
        icon.is_some_and(|icon| icon.is_object())
    }

    /// The brightness slider's level, while the drawer has one.
    pub(crate) fn brightness(&self) -> Option<f32> {
        self.model.as_ref()?.row(BRIGHTNESS)?.level
    }
}
