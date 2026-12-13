//! The tool itself, with no socket in it: what tailscaled last said and
//! what the user has asked for since, made into a [`Model`]. Time is passed
//! in, in milliseconds from any fixed start.

use std::collections::BTreeMap;

use sc_controls_model::{
    Choice, Confirm, Row, Scope, Section, ShellVerb, Status, Switch, Tone, Verb,
};

use crate::net::{Backend, Path, Peer, Snapshot};
use crate::{Alert, Icon, Model, State};

/// What every refusal for want of permission says, and how to be given it.
pub const NOT_ALLOWED: &str = "not allowed. Run \"sudo tailscale set --operator=$USER\" once.";

const TITLE: &str = "Tailscale";
/// A line about what just happened stays this long.
const LAPSE: u64 = 10_000;
/// A login link nobody used is no good after this.
const LINK: u64 = 10 * 60 * 1000;
/// Names come from other people's machines: this much of one is shown.
const NAME: usize = 63;
/// And this much of a login link, on its row.
const LINK_SHOWN: usize = 28;

/// Whether there is a tailscaled to ask.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Daemon {
    /// Tailscale isn't on this machine at all.
    Missing,
    /// It is, and its socket doesn't answer.
    #[default]
    Down,
    Up(Snapshot),
}

/// What to ask of tailscaled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    /// `WantRunning`.
    Want(bool),
    /// The exit node by its stable id, or none with `""`.
    ExitNode(String),
    /// `ExitNodeAllowLANAccess`.
    Lan(bool),
    /// Start an interactive login: the link comes as [`Event::LoginUrl`].
    Login,
    Logout,
    /// Change to the login profile with this id.
    Switch(String),
}

/// What tailscaled said back, apart from its state.
pub enum Event {
    /// A call was refused: this user is not tailscaled's operator.
    Denied,
    /// A call was refused for another reason, in tailscaled's words.
    Failed(String),
    /// Where to log in. A secret until it has been used.
    LoginUrl(String),
}

/// The login link, from asking for it to its being used.
#[derive(Default, PartialEq, Eq)]
enum Link {
    #[default]
    None,
    Asked,
    Url(String),
}

struct Note {
    status: Status,
    /// When it goes by itself.
    until: Option<u64>,
}

#[derive(Default)]
pub struct Tool {
    daemon: Daemon,
    visible: bool,
    link: Link,
    link_until: Option<u64>,
    note: Option<Note>,
    confirm: Option<Confirm>,
    /// The city chosen in each of Mullvad's countries, by country code.
    /// None chosen is the best there.
    city: BTreeMap<String, String>,
    /// The login profile asked for, until tailscaled is on it.
    switching: Option<String>,
    /// The model the shells have.
    sent: Option<Model>,
}

fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(NAME)
        .collect()
}

fn ago(secs: u64) -> String {
    match secs {
        ..3600 => format!("{} min ago", (secs / 60).max(1)),
        3600..86_400 => format!("{} h ago", secs / 3600),
        _ => format!("{} d ago", secs / 86_400),
    }
}

fn path(peer: &Peer) -> String {
    match &peer.path {
        Path::Idle => "idle".into(),
        Path::Direct => "direct".into(),
        Path::Relay(code) => format!("relay {}", clean(code)),
    }
}

fn ids(verbs: &[&str]) -> Vec<String> {
    verbs.iter().map(|v| v.to_string()).collect()
}

/// The verbs `sections` have a use for, in the order the footer shows them.
fn verbs(sections: &[Section]) -> Vec<Verb> {
    use Scope::{Drawer, Row};
    use ShellVerb::{Copy, Open};
    let rows = || sections.iter().flat_map(|s| &s.rows);
    let any = rows().any(|r| !r.verbs.is_empty());
    [
        ("move", "j/k", "move", Drawer, None),
        ("use", "↵", "use", Row, None),
        ("toggle", "↵", "switch", Row, None),
        ("shorter", "h", "", Row, None),
        ("longer", "l", "", Row, None),
        ("copy-address", "↵", "copy address", Row, Some(Copy)),
        ("copy-ip", "y", "copy IP", Row, Some(Copy)),
        ("login", "↵", "log in", Row, None),
        ("open", "↵", "open", Row, Some(Open)),
        ("copy-link", "y", "copy link", Row, Some(Copy)),
        ("switch", "↵", "switch", Row, None),
        ("logout", "d", "log out", Row, None),
        ("radio", "t", "on/off", Drawer, None),
        ("close", "esc", "close", Drawer, None),
    ]
    .into_iter()
    .filter(|(id, _, _, scope, _)| match scope {
        Drawer => *id != "move" || any,
        Row => rows().any(|r| r.verbs.iter().any(|v| v == id)),
    })
    .map(|(id, key, label, scope, shell)| Verb {
        id: id.into(),
        key: key.into(),
        label: label.into(),
        scope,
        shell,
    })
    .collect()
}

/// One of Mullvad's countries: its cities by name, and the exit nodes in
/// each.
struct Country<'a> {
    code: &'a str,
    name: &'a str,
    cities: BTreeMap<&'a str, Vec<&'a Peer>>,
}

impl<'a> Country<'a> {
    /// The best exit node there, or in one city of it: one that is online
    /// before one that isn't, then by Mullvad's own ranking.
    fn best(&self, city: Option<&str>) -> Option<&'a Peer> {
        fn rank(peer: &Peer) -> (bool, i64, std::cmp::Reverse<&str>) {
            let priority = peer.place.as_ref().map_or(0, |place| place.priority);
            (peer.online, priority, std::cmp::Reverse(&peer.name))
        }
        self.cities
            .iter()
            .filter(|(name, _)| city.is_none_or(|city| city == **name))
            .flat_map(|(_, peers)| peers.iter().copied())
            .max_by(|a, b| rank(a).cmp(&rank(b)))
    }
}

fn countries(snapshot: &Snapshot) -> Vec<Country<'_>> {
    let mut found: BTreeMap<&str, Country> = BTreeMap::new();
    for peer in snapshot.peers.iter().filter(|p| p.exit) {
        let Some(place) = &peer.place else {
            continue;
        };
        let country = found.entry(&place.code).or_insert(Country {
            code: &place.code,
            name: &place.country,
            cities: BTreeMap::new(),
        });
        country.cities.entry(&place.city).or_default().push(peer);
    }
    let mut found: Vec<Country> = found.into_values().collect();
    found.sort_by_key(|c| c.name);
    found
}

impl Tool {
    /// Takes in what tailscaled says now.
    pub fn snapshot(&mut self, daemon: Daemon, now: u64) {
        match &daemon {
            Daemon::Up(snapshot) => {
                let name = clean(&snapshot.name);
                match snapshot.state {
                    Backend::Running if self.link != Link::None => {
                        self.unlink();
                        self.say(format!("{name} is on your tailnet"), None, now);
                    }
                    Backend::Stopped => self.unlink(),
                    _ => {}
                }
                let on = |id: &String| snapshot.account.as_ref() == Some(id);
                if snapshot.state == Backend::Running && self.switching.as_ref().is_some_and(on) {
                    let account = snapshot.accounts.iter().find(|a| on(&a.id));
                    let named = account.map_or_else(String::new, |a| clean(&a.name));
                    self.switching = None;
                    self.say(format!("switched to {named}"), None, now);
                }
            }
            Daemon::Missing | Daemon::Down => {
                self.unlink();
                self.switching = None;
                self.note = None;
            }
        }
        self.daemon = daemon;
        // A question about a row that has gone is no longer a question.
        if let Some(confirm) = &self.confirm {
            if self.model().row(&confirm.row).is_none() {
                self.confirm = None;
                self.note = None;
            }
        }
    }

    /// A key or click. `row` is `None` for a verb whose scope is the drawer.
    pub fn act(&mut self, row: Option<&str>, verb: &str, now: u64) -> Vec<Call> {
        let asked = |c: &Confirm| Some(c.row.as_str()) == row && c.verb == verb;
        let again = self.confirm.as_ref().is_some_and(asked);
        self.note = None;
        self.confirm = None;
        let Daemon::Up(snapshot) = &self.daemon else {
            return Vec::new();
        };
        let snapshot = snapshot.clone();
        let logged_out = snapshot.state == Backend::NeedsLogin;
        match (verb, row) {
            ("radio", None) if !snapshot.want && logged_out => {
                self.ask(now);
                vec![Call::Want(true), Call::Login]
            }
            ("radio", None) => vec![Call::Want(!snapshot.want)],
            ("login", Some("login")) if logged_out && self.link == Link::None => {
                self.ask(now);
                vec![Call::Login]
            }
            ("use", Some("exit:none")) => vec![Call::ExitNode(String::new())],
            ("toggle" | "shorter" | "longer", Some("lan")) => {
                let allow = match verb {
                    "toggle" => !snapshot.lan,
                    _ => verb == "longer",
                };
                match allow == snapshot.lan {
                    true => Vec::new(),
                    false => vec![Call::Lan(allow)],
                }
            }
            ("use" | "shorter" | "longer", Some(row)) if row.starts_with("mv:") => {
                self.mullvad(&snapshot, &row[3..], verb, now)
            }
            ("use", Some(row)) if row.starts_with("exit:") => match snapshot.peer(&row[5..]) {
                Some(peer) if peer.online && peer.exit => vec![Call::ExitNode(peer.id.clone())],
                // It was there to pick when the drawer was drawn.
                Some(peer) => {
                    let text = format!("{} just went offline", clean(&peer.name));
                    self.say(text, Some(Tone::Failed), now);
                    Vec::new()
                }
                None => Vec::new(),
            },
            ("switch", Some(row)) if row.starts_with("acct:") => {
                let id = &row[5..];
                let other = snapshot.account.as_deref() != Some(id);
                match snapshot.accounts.iter().any(|a| a.id == id) && other {
                    true => {
                        self.switching = Some(id.into());
                        vec![Call::Switch(id.into())]
                    }
                    false => Vec::new(),
                }
            }
            ("logout", Some(row)) if row.starts_with("acct:") => {
                let id = &row[5..];
                if snapshot.account.as_deref() != Some(id) {
                    return Vec::new();
                }
                if again {
                    return vec![Call::Logout];
                }
                let account = snapshot.accounts.iter().find(|a| a.id == id);
                let named = account.map_or_else(String::new, |a| clean(&a.name));
                self.confirm = Some(Confirm {
                    row: row.into(),
                    verb: verb.into(),
                    seconds: None,
                });
                self.note = Some(Note {
                    status: Status {
                        text: format!("press d again to log out of {named}"),
                        tone: Some(Tone::Attention),
                    },
                    until: None,
                });
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// The open confirmation, dismissed.
    pub fn cancel(&mut self, row: &str) {
        if self.confirm.as_ref().is_some_and(|c| c.row == row) {
            self.confirm = None;
            self.note = None;
        }
    }

    /// A drawer somewhere is on show, or none is any more.
    pub fn visible(&mut self, open: bool) {
        self.visible = open;
    }

    pub fn event(&mut self, event: Event, now: u64) {
        match event {
            Event::Denied => self.refused(NOT_ALLOWED.into(), now),
            Event::Failed(why) => {
                let why: String = why.chars().filter(|c| !c.is_control()).take(120).collect();
                let text = match why.trim() {
                    "" => "tailscaled wouldn't do that".to_string(),
                    why => format!("tailscaled: {why}"),
                };
                self.refused(text, now)
            }
            // Only a link that was asked for from here, and only to the web.
            Event::LoginUrl(url) if self.link != Link::None && url.starts_with("https://") => {
                self.link = Link::Url(url)
            }
            Event::LoginUrl(_) => {}
        }
    }

    /// Lets time pass: a line that has been read goes, and so does a login
    /// link nobody used.
    pub fn tick(&mut self, now: u64) {
        let over = |at: Option<u64>| at.is_some_and(|at| now >= at);
        if self.note.as_ref().is_some_and(|n| over(n.until)) {
            self.note = None;
        }
        if over(self.link_until) {
            self.unlink();
            self.say("the login link expired".into(), Some(Tone::Failed), now);
        }
    }

    /// When [`Tool::tick`] next has something to do.
    pub fn deadline(&self) -> Option<u64> {
        let note = self.note.as_ref().and_then(|n| n.until);
        [note, self.link_until].into_iter().flatten().min()
    }

    /// The model, when the shells should be sent it: always when the icon,
    /// the switch or the status line has changed, and for the rows alone
    /// only while a drawer is open to show them.
    pub fn news(&mut self) -> Option<Model> {
        let model = self.model();
        let top = |m: &Model| (m.absent.clone(), m.icon, m.switch.clone(), m.status.clone());
        let tell = match &self.sent {
            None => true,
            Some(sent) if *sent == model => false,
            Some(sent) => self.visible || top(sent) != top(&model),
        };
        tell.then(|| {
            self.sent = Some(model.clone());
            model
        })
    }

    pub fn model(&self) -> Model {
        let snapshot = match &self.daemon {
            Daemon::Missing => {
                return Model {
                    unlisted: true,
                    ..Model::absent(TITLE, "Tailscale isn't installed")
                }
            }
            Daemon::Down => return Model::absent(TITLE, "tailscaled isn't running"),
            Daemon::Up(snapshot) => snapshot,
        };
        let state = match snapshot.state {
            Backend::Stopped => State::Off,
            Backend::Starting => State::Starting,
            Backend::NeedsLogin | Backend::NeedsMachineAuth => State::NeedsLogin,
            Backend::Running => State::Running,
        };
        let running = state == State::Running;
        let exit = exit(snapshot);
        // Traffic is sent to an exit node whether or not it is there.
        let stuck = exit.is_some_and(|peer| !peer.is_some_and(|p| p.online));
        let failed = |n: &Note| n.status.tone == Some(Tone::Failed);
        let alert = if self.note.as_ref().is_some_and(failed) {
            Some(Alert::Failed)
        } else if running && (stuck || !snapshot.health.is_empty()) {
            Some(Alert::Attention)
        } else {
            None
        };
        let icon = Icon {
            state,
            exit_node: running && exit.is_some(),
            status: alert,
        };

        let name = clean(&snapshot.name);
        let say = |text: String, tone| Some(Status { text, tone });
        let (sections, status) = match snapshot.state {
            Backend::Stopped => (Vec::new(), say("Tailscale is off.".into(), None)),
            Backend::Starting => (Vec::new(), say("connecting".into(), Some(Tone::Progress))),
            Backend::NeedsMachineAuth => {
                let text = format!("Waiting for an admin to approve {name}.");
                (Vec::new(), say(text, Some(Tone::Attention)))
            }
            Backend::NeedsLogin => {
                let (row, status) = self.login(&name);
                let section = Section {
                    rows: vec![row],
                    ..Section::default()
                };
                (vec![section], Some(status))
            }
            Backend::Running => (self.sections(snapshot), flowing(snapshot)),
        };
        let status = self.note.as_ref().map(|n| n.status.clone()).or(status);
        Model {
            title: TITLE.into(),
            absent: None,
            unlisted: false,
            icon: Some(icon),
            switch: Some(Switch {
                label: name,
                on: snapshot.want,
                blocked: None,
            }),
            verbs: verbs(&sections),
            sections,
            status,
            prompt: None,
            confirm: self.confirm.clone(),
        }
    }

    /// The one row of a machine that isn't logged in, and the line under it.
    fn login(&self, name: &str) -> (Row, Status) {
        let row = |name: &str, sub: &str, verbs: &[&str]| Row {
            id: "login".into(),
            name: name.into(),
            sub: Some(sub.into()),
            verbs: ids(verbs),
            ..Row::default()
        };
        let status = |text: &str, tone| Status {
            text: text.into(),
            tone: Some(tone),
        };
        match &self.link {
            Link::None => (
                row(
                    "log in",
                    &format!("adds {name} to your tailnet"),
                    &["login"],
                ),
                status(&format!("{name} isn't logged in"), Tone::Attention),
            ),
            Link::Asked => (
                row("log in", "getting a link", &[]),
                status("asking tailscaled for a login link", Tone::Progress),
            ),
            Link::Url(url) => {
                let bare = url.strip_prefix("https://").unwrap_or(url);
                let shown: String = bare.chars().take(LINK_SHOWN).collect();
                let values = ["open", "copy-link"].map(|verb| (verb.to_string(), url.clone()));
                let row = Row {
                    values: values.into(),
                    qr: Some(url.clone()),
                    ..row(
                        &format!("{shown}…"),
                        "log in here or on another device",
                        &["open", "copy-link"],
                    )
                };
                (row, status("waiting for you to log in", Tone::Attention))
            }
        }
    }

    fn sections(&self, snapshot: &Snapshot) -> Vec<Section> {
        let exit = exit(snapshot);
        let using = |peer: &Peer| snapshot.exit.as_deref() == Some(peer.id.as_str());
        let mut sections = Vec::new();

        // ---- exit node: none, then this tailnet's own
        let mut rows = vec![Row {
            id: "exit:none".into(),
            name: "none".into(),
            sub: Some("traffic goes out directly".into()),
            mark: exit.is_none(),
            verbs: ids(&["use"]),
            ..Row::default()
        }];
        let suggested = |p: &Peer| snapshot.suggested.as_deref() == Some(p.id.as_str());
        let mut offered: Vec<&Peer> = snapshot.peers.iter().filter(|p| p.exit).collect();
        offered.retain(|p| p.place.is_none());
        offered.sort_by_key(|p| (!p.online, !suggested(p), p.name.as_str()));
        rows.extend(offered.into_iter().map(|peer| {
            let sub = match (peer.online, suggested(peer)) {
                (false, _) => "offline".to_string(),
                (true, true) => format!("suggested · {} · {}", clean(&peer.os), path(peer)),
                (true, false) => format!("{} · {}", clean(&peer.os), path(peer)),
            };
            Row {
                id: format!("exit:{}", peer.id),
                name: clean(&peer.name),
                sub: Some(sub),
                mark: using(peer),
                tone: (using(peer) && !peer.online).then_some(Tone::Attention),
                // One that is offline is there to be read.
                verbs: ids(if peer.online { &["use"] } else { &[] }),
                ..Row::default()
            }
        }));
        sections.push(Section {
            title: Some("exit node".into()),
            count: None,
            rows,
        });

        // ---- mullvad: a row a country, with its cities to step through
        let countries = countries(snapshot);
        if !countries.is_empty() {
            let rows = countries.iter().map(|country| {
                let cities: Vec<&str> = country.cities.keys().copied().collect();
                let chosen = self.city.get(country.code);
                let index = chosen.and_then(|city| cities.iter().position(|c| c == city));
                let here = exit.flatten().filter(|p| {
                    let code = p.place.as_ref().map(|place| place.code.as_str());
                    code == Some(country.code)
                });
                let sub = match (here, cities.len()) {
                    (Some(peer), _) => {
                        let city = peer.place.as_ref().map_or("", |place| &place.city);
                        format!("in use · {} · {}", clean(city), clean(&peer.name))
                    }
                    (None, 1) => "1 city".to_string(),
                    (None, n) => format!("{n} cities"),
                };
                let mut options = vec!["best".to_string()];
                options.extend(cities.iter().map(|city| clean(city)));
                Row {
                    id: format!("mv:{}", country.code),
                    name: clean(country.name),
                    sub: Some(sub),
                    mark: here.is_some(),
                    choice: Some(Choice {
                        options,
                        index: index.map_or(0, |i| i + 1),
                        current: None,
                    }),
                    verbs: ids(&["use", "shorter", "longer"]),
                    ..Row::default()
                }
            });
            sections.push(Section {
                title: Some("mullvad".into()),
                count: Some(match countries.len() {
                    1 => "1 country".to_string(),
                    n => format!("{n} countries"),
                }),
                rows: rows.collect(),
            });
        }

        // ---- the local network, which an exit node takes away
        if exit.is_some() {
            let sub = match snapshot.lan {
                true => "printers and the router stay reachable",
                false => "blocked while using an exit node",
            };
            sections.push(Section {
                rows: vec![Row {
                    id: "lan".into(),
                    name: "local network".into(),
                    sub: Some(sub.into()),
                    choice: Some(Choice {
                        options: vec!["blocked".into(), "allowed".into()],
                        index: snapshot.lan as usize,
                        current: None,
                    }),
                    verbs: ids(&["toggle", "shorter", "longer"]),
                    ..Row::default()
                }],
                ..Section::default()
            });
        }

        // ---- devices: everything on the tailnet but Mullvad's
        let mut devices: Vec<&Peer> = snapshot.peers.iter().collect();
        devices.retain(|p| p.place.is_none());
        devices.sort_by_key(|p| (!p.online, p.name.as_str()));
        let online = devices.iter().filter(|p| p.online).count();
        let count = format!("{online}/{}", devices.len());
        let rows = devices.into_iter().map(|peer| {
            let mut sub = match (peer.online, peer.seen) {
                (true, _) => format!("{} · {}", clean(&peer.os), path(peer)),
                (false, Some(seen)) => {
                    format!("offline · seen {}", ago(snapshot.at.saturating_sub(seen)))
                }
                (false, None) => "offline".to_string(),
            };
            match peer.owner.as_deref() {
                Some("") => sub.push_str(" · shared"),
                Some(owner) => sub.push_str(&format!(" · shared by {}", clean(owner))),
                None => {}
            }
            let address = Some(&peer.address).filter(|a| !a.is_empty());
            let values: BTreeMap<String, String> = [
                address.map(|a| ("copy-address".to_string(), clean(a))),
                peer.ip
                    .as_ref()
                    .map(|ip| ("copy-ip".to_string(), clean(ip))),
            ]
            .into_iter()
            .flatten()
            .collect();
            Row {
                id: peer.id.clone(),
                name: clean(&peer.name),
                sub: Some(sub),
                trailing: peer.ip.as_deref().map(clean),
                verbs: values.keys().cloned().collect(),
                values,
                ..Row::default()
            }
        });
        if !snapshot.peers.is_empty() {
            sections.push(Section {
                title: Some("devices".into()),
                count: Some(count),
                rows: rows.collect(),
            });
        }

        // ---- account: only when there is another to change to
        if snapshot.accounts.len() > 1 {
            let rows = snapshot.accounts.iter().map(|account| {
                let current = snapshot.account.as_ref() == Some(&account.id);
                Row {
                    id: format!("acct:{}", account.id),
                    name: clean(&account.name),
                    sub: Some(clean(&account.tailnet)).filter(|t| !t.is_empty()),
                    mark: current,
                    verbs: ids(&[if current { "logout" } else { "switch" }]),
                    ..Row::default()
                }
            });
            sections.push(Section {
                title: Some("account".into()),
                count: None,
                rows: rows.collect(),
            });
        }
        sections
    }

    /// A verb on one of Mullvad's countries: a step through its cities, or
    /// its best exit node put to use.
    fn mullvad(&mut self, snapshot: &Snapshot, code: &str, verb: &str, now: u64) -> Vec<Call> {
        let countries = countries(snapshot);
        let Some(country) = countries.iter().find(|c| c.code == code) else {
            return Vec::new();
        };
        let cities: Vec<&str> = country.cities.keys().copied().collect();
        let chosen = self.city.get(code).filter(|c| cities.contains(&c.as_str()));
        if verb == "use" {
            let best = country.best(chosen.map(String::as_str));
            return match best.filter(|p| p.online) {
                Some(peer) => vec![Call::ExitNode(peer.id.clone())],
                None => {
                    let text = format!("nothing in {} is online", clean(country.name));
                    self.say(text, Some(Tone::Failed), now);
                    Vec::new()
                }
            };
        }
        // Best, then each city, and round again.
        let index = chosen.and_then(|city| cities.iter().position(|c| c == city));
        let index = index.map_or(0, |i| i + 1);
        let step = if verb == "longer" { 1 } else { cities.len() };
        match (index + step) % (cities.len() + 1) {
            0 => self.city.remove(code),
            i => self.city.insert(code.into(), cities[i - 1].into()),
        };
        Vec::new()
    }

    /// A login link is on its way.
    fn ask(&mut self, now: u64) {
        self.link = Link::Asked;
        self.link_until = Some(now + LINK);
    }

    fn unlink(&mut self) {
        self.link = Link::None;
        self.link_until = None;
    }

    fn say(&mut self, text: String, tone: Option<Tone>, now: u64) {
        self.note = Some(Note {
            status: Status { text, tone },
            until: Some(now + LAPSE),
        });
    }

    /// What was asked for didn't happen.
    fn refused(&mut self, text: String, now: u64) {
        if self.link == Link::Asked {
            self.unlink();
        }
        self.switching = None;
        self.say(text, Some(Tone::Failed), now);
    }
}

/// The exit node in use: `Some(None)` for one that isn't on the tailnet
/// any more.
fn exit(snapshot: &Snapshot) -> Option<Option<&Peer>> {
    let id = snapshot.exit.as_deref().filter(|id| !id.is_empty())?;
    Some(snapshot.peer(id))
}

/// Where traffic goes, or what tailscaled warns of.
fn flowing(snapshot: &Snapshot) -> Option<Status> {
    let stuck = |name: &str| Status {
        text: format!("{name}, so nothing gets out. Choose another exit node or none."),
        tone: Some(Tone::Attention),
    };
    let through = |text: String| Status { text, tone: None };
    match exit(snapshot) {
        Some(None) => Some(stuck("the exit node has left the tailnet")),
        Some(Some(peer)) if !peer.online => {
            Some(stuck(&format!("{} is offline", clean(&peer.name))))
        }
        Some(Some(peer)) => Some(through(match &peer.place {
            Some(place) => format!("traffic goes out through Mullvad, {}", clean(&place.city)),
            None => format!("traffic goes out through {}", clean(&peer.name)),
        })),
        None => snapshot.health.first().map(|warning| Status {
            text: warning
                .chars()
                .filter(|c| !c.is_control())
                .take(200)
                .collect(),
            tone: Some(Tone::Attention),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::{Account, Place};

    const AT: u64 = 1_800_000_000;

    fn peer(id: &str, name: &str, os: &str, ip: &str, path: Option<Path>) -> Peer {
        Peer {
            id: id.into(),
            name: name.into(),
            address: format!("{name}.tail3f2a.ts.net"),
            os: os.into(),
            online: path.is_some(),
            path: path.unwrap_or_default(),
            ip: Some(ip.into()),
            ..Peer::default()
        }
    }

    fn relay(code: &str) -> Option<Path> {
        Some(Path::Relay(code.into()))
    }

    /// The spec's tailnet.
    fn home() -> Snapshot {
        let exit = |peer: Peer| Peer { exit: true, ..peer };
        Snapshot {
            state: Backend::Running,
            want: true,
            name: "arne-fw13".into(),
            at: AT,
            peers: vec![
                exit(peer(
                    "nFx1",
                    "fox",
                    "linux",
                    "100.101.7.12",
                    Some(Path::Direct),
                )),
                exit(peer("nMw2", "meow", "linux", "100.88.41.3", relay("fra"))),
                peer(
                    "nPx3",
                    "pixel-9",
                    "android",
                    "100.73.12.90",
                    Some(Path::Idle),
                ),
                Peer {
                    seen: Some(AT - 3 * 3600),
                    ..exit(peer("nNs4", "nas", "linux", "100.64.20.5", None))
                },
                Peer {
                    owner: Some("ingrid".into()),
                    ..peer(
                        "nIg5",
                        "ingrid-mbp",
                        "macOS",
                        "100.97.3.44",
                        Some(Path::Idle),
                    )
                },
                Peer {
                    seen: Some(AT - 3 * 86_400),
                    ..peer("nWx6", "work-x1", "windows", "100.70.8.19", None)
                },
            ],
            suggested: Some("nMw2".into()),
            accounts: vec![
                Account {
                    id: "a1".into(),
                    name: "personal".into(),
                    tailnet: "tail3f2a.ts.net".into(),
                },
                Account {
                    id: "b2".into(),
                    name: "work".into(),
                    tailnet: "acme-corp.ts.net".into(),
                },
            ],
            account: Some("a1".into()),
            ..Snapshot::default()
        }
    }

    fn mullvad(base: Snapshot) -> Snapshot {
        let node = |name: &str, country: &str, code: &str, city: &str, priority| Peer {
            id: format!("mv-{name}"),
            name: name.into(),
            address: format!("{name}.mullvad.ts.net"),
            os: "linux".into(),
            online: true,
            exit: true,
            place: Some(Place {
                country: country.into(),
                code: code.into(),
                city: city.into(),
                priority,
            }),
            ..Peer::default()
        };
        let mut peers = base.peers.clone();
        peers.extend([
            node("se-sto-wg-012", "Sweden", "SE", "Stockholm", 85),
            node("no-osl-wg-003", "Norway", "NO", "Oslo", 90),
            node("no-osl-wg-001", "Norway", "NO", "Oslo", 40),
            node("no-svg-wg-001", "Norway", "NO", "Stavanger", 70),
            node("nl-ams-wg-104", "Netherlands", "NL", "Amsterdam", 75),
        ]);
        Snapshot { peers, ..base }
    }

    fn tool(snapshot: Snapshot) -> Tool {
        let mut tool = Tool::default();
        tool.snapshot(Daemon::Up(snapshot), 0);
        tool
    }

    fn section<'a>(model: &'a Model, title: &str) -> &'a Section {
        let named = |s: &&Section| s.title.as_deref() == Some(title);
        model.sections.iter().find(named).expect(title)
    }

    fn lines(section: &Section) -> Vec<String> {
        let line = |r: &Row| {
            let mark = if r.mark { "● " } else { "" };
            let end = r
                .trailing
                .as_ref()
                .map_or(String::new(), |t| format!(" [{t}]"));
            let verbs = r.verbs.join(",");
            let sub = r.sub.as_deref().unwrap_or("");
            format!("{mark}{} | {sub}{end} | {verbs}", r.name)
        };
        section.rows.iter().map(line).collect()
    }

    fn status(model: &Model) -> (&str, Option<Tone>) {
        let status = model.status.as_ref().expect("a status line");
        (status.text.as_str(), status.tone)
    }

    fn keys(model: &Model) -> Vec<&str> {
        model.verbs.iter().map(|v| v.id.as_str()).collect()
    }

    #[test]
    fn a_tailnet_is_its_exit_nodes_its_devices_and_its_accounts() {
        let model = tool(home()).model();
        assert_eq!(model.title, "Tailscale");
        let switch = model.switch.as_ref().unwrap();
        assert_eq!((switch.label.as_str(), switch.on), ("arne-fw13", true));
        assert_eq!(
            lines(section(&model, "exit node")),
            [
                "● none | traffic goes out directly | use",
                "meow | suggested · linux · relay fra | use",
                "fox | linux · direct | use",
                "nas | offline | ",
            ]
        );
        let devices = section(&model, "devices");
        assert_eq!(devices.count.as_deref(), Some("4/6"));
        assert_eq!(
            lines(devices),
            [
                "fox | linux · direct [100.101.7.12] | copy-address,copy-ip",
                "ingrid-mbp | macOS · idle · shared by ingrid [100.97.3.44] | copy-address,copy-ip",
                "meow | linux · relay fra [100.88.41.3] | copy-address,copy-ip",
                "pixel-9 | android · idle [100.73.12.90] | copy-address,copy-ip",
                "nas | offline · seen 3 h ago [100.64.20.5] | copy-address,copy-ip",
                "work-x1 | offline · seen 3 d ago [100.70.8.19] | copy-address,copy-ip",
            ]
        );
        let fox = model.row("nFx1").unwrap();
        assert_eq!(fox.values["copy-address"], "fox.tail3f2a.ts.net");
        assert_eq!(fox.values["copy-ip"], "100.101.7.12");
        assert_eq!(
            lines(section(&model, "account")),
            [
                "● personal | tail3f2a.ts.net | logout",
                "work | acme-corp.ts.net | switch"
            ]
        );
        // No Mullvad, no exit node: neither of their sections.
        assert_eq!(model.sections.len(), 3);
        assert_eq!(model.status, None);
        assert_eq!(
            model.icon,
            Some(Icon {
                state: State::Running,
                exit_node: false,
                status: None
            })
        );
        assert_eq!(
            keys(&model),
            [
                "move",
                "use",
                "copy-address",
                "copy-ip",
                "switch",
                "logout",
                "radio",
                "close"
            ]
        );
        // What the shell does itself is marked as its own.
        assert_eq!(model.verb("copy-ip").unwrap().shell, Some(ShellVerb::Copy));
        assert_eq!(model.verb("use").unwrap().shell, None);
    }

    #[test]
    fn one_account_is_not_a_choice() {
        let mut alone = home();
        alone.accounts.truncate(1);
        let model = tool(alone).model();
        assert!(model
            .sections
            .iter()
            .all(|s| s.title.as_deref() != Some("account")));
        assert!(!keys(&model).contains(&"logout"));
    }

    #[test]
    fn with_no_tailscaled_there_is_nothing_to_show_and_why() {
        let mut tool = Tool::default();
        tool.snapshot(Daemon::Down, 0);
        assert_eq!(
            serde_json::to_string(&tool.model()).unwrap(),
            r#"{"title":"Tailscale","absent":"tailscaled isn't running","icon":null,"sections":[],"verbs":[]}"#
        );
        tool.snapshot(Daemon::Missing, 0);
        let model = tool.model();
        assert_eq!(model.absent.as_deref(), Some("Tailscale isn't installed"));
        assert!(model.unlisted);
        // And nothing is asked of a tailscaled that isn't there.
        assert_eq!(tool.act(None, "radio", 0), []);
    }

    #[test]
    fn off_starting_and_waiting_for_approval_offer_only_the_switch() {
        let state = |state, want| Snapshot {
            state,
            want,
            ..home()
        };
        let off = tool(state(Backend::Stopped, false)).model();
        assert_eq!(status(&off), ("Tailscale is off.", None));
        assert!(!off.switch.as_ref().unwrap().on);
        assert_eq!(off.icon.unwrap().state, State::Off);
        assert_eq!(keys(&off), ["radio", "close"]);
        assert!(off.sections.is_empty());

        let starting = tool(state(Backend::Starting, true)).model();
        assert_eq!(status(&starting), ("connecting", Some(Tone::Progress)));
        assert_eq!(starting.icon.unwrap().state, State::Starting);
        assert_eq!(keys(&starting), ["radio", "close"]);

        let waiting = tool(state(Backend::NeedsMachineAuth, true)).model();
        assert_eq!(
            status(&waiting),
            (
                "Waiting for an admin to approve arne-fw13.",
                Some(Tone::Attention)
            )
        );
        assert_eq!(waiting.icon.unwrap().state, State::NeedsLogin);
        assert_eq!(keys(&waiting), ["radio", "close"]);
        assert!(waiting.sections.is_empty());
    }

    #[test]
    fn the_switch_is_want_running() {
        let mut on = tool(home());
        assert_eq!(on.act(None, "radio", 0), [Call::Want(false)]);
        let mut off = tool(Snapshot {
            state: Backend::Stopped,
            want: false,
            ..home()
        });
        assert_eq!(off.act(None, "radio", 0), [Call::Want(true)]);
    }

    #[test]
    fn an_exit_node_is_used_by_its_stable_id_and_none_by_an_empty_one() {
        let mut tool = tool(home());
        assert_eq!(
            tool.act(Some("exit:nFx1"), "use", 0),
            [Call::ExitNode("nFx1".into())]
        );
        assert_eq!(
            tool.act(Some("exit:none"), "use", 0),
            [Call::ExitNode(String::new())]
        );
        // Not one that only happens to be a device.
        assert_eq!(tool.act(Some("exit:nPx3"), "use", 0), []);
        assert_eq!(tool.act(Some("exit:gone"), "use", 0), []);
    }

    #[test]
    fn an_exit_node_that_went_offline_since_is_not_chosen() {
        let mut tool = tool(home());
        // A shell acts on the model it has, which had nas online.
        assert_eq!(tool.act(Some("exit:nNs4"), "use", 0), []);
        let model = tool.model();
        assert_eq!(
            status(&model),
            ("nas just went offline", Some(Tone::Failed))
        );
        assert_eq!(model.icon.unwrap().status, Some(Alert::Failed));
        // It goes by itself, or with the next verb.
        assert_eq!(tool.deadline(), Some(LAPSE));
        tool.tick(LAPSE);
        assert_eq!(tool.model().status, None);
        assert_eq!(tool.model().icon.unwrap().status, None);
    }

    #[test]
    fn traffic_through_an_exit_node_shows_on_the_icon_the_row_and_the_status() {
        let model = tool(Snapshot {
            exit: Some("nFx1".into()),
            ..home()
        })
        .model();
        let icon = model.icon.unwrap();
        assert!(icon.exit_node && icon.status.is_none());
        assert_eq!(status(&model), ("traffic goes out through fox", None));
        let rows = lines(section(&model, "exit node"));
        assert_eq!(rows[0], "none | traffic goes out directly | use");
        assert_eq!(rows[2], "● fox | linux · direct | use");
        assert_eq!(
            serde_json::to_value(icon).unwrap(),
            serde_json::json!({"state": "running", "exitNode": true})
        );
    }

    #[test]
    fn the_local_network_is_offered_only_behind_an_exit_node() {
        assert!(tool(home()).model().row("lan").is_none());
        let through = |lan| Snapshot {
            exit: Some("nFx1".into()),
            lan,
            ..home()
        };
        let mut blocked = tool(through(false));
        let row = blocked.model().row("lan").cloned().unwrap();
        assert_eq!(row.sub.as_deref(), Some("blocked while using an exit node"));
        assert_eq!(row.choice.as_ref().unwrap().shown(), "blocked");
        assert_eq!(row.verbs, ["toggle", "shorter", "longer"]);
        assert_eq!(blocked.act(Some("lan"), "toggle", 0), [Call::Lan(true)]);
        assert_eq!(blocked.act(Some("lan"), "longer", 0), [Call::Lan(true)]);
        // Already there.
        assert_eq!(blocked.act(Some("lan"), "shorter", 0), []);

        let mut allowed = tool(through(true));
        let row = allowed.model().row("lan").cloned().unwrap();
        assert_eq!(
            row.sub.as_deref(),
            Some("printers and the router stay reachable")
        );
        assert_eq!(row.choice.as_ref().unwrap().shown(), "allowed");
        assert_eq!(allowed.act(Some("lan"), "toggle", 0), [Call::Lan(false)]);
        assert_eq!(allowed.act(Some("lan"), "shorter", 0), [Call::Lan(false)]);
    }

    #[test]
    fn an_exit_node_that_is_offline_asks_for_attention() {
        let model = tool(Snapshot {
            exit: Some("nNs4".into()),
            ..home()
        })
        .model();
        let icon = model.icon.unwrap();
        assert_eq!(
            (icon.exit_node, icon.status),
            (true, Some(Alert::Attention))
        );
        assert_eq!(
            status(&model),
            (
                "nas is offline, so nothing gets out. Choose another exit node or none.",
                Some(Tone::Attention)
            )
        );
        // It keeps its mark, in amber, with nothing to do to it.
        let nas = model.row("exit:nNs4").unwrap();
        assert!(nas.mark && nas.verbs.is_empty());
        assert_eq!(nas.tone, Some(Tone::Attention));

        // And so does one that has left altogether.
        let model = tool(Snapshot {
            exit: Some("nGone".into()),
            ..home()
        })
        .model();
        assert_eq!(model.icon.unwrap().status, Some(Alert::Attention));
        assert!(status(&model)
            .0
            .starts_with("the exit node has left the tailnet"));
        assert!(!model.row("exit:none").unwrap().mark);
    }

    #[test]
    fn a_warning_of_tailscaled_s_is_the_status_and_turns_the_icon_amber() {
        let warning = "can't reach the coordination server (controlplane.tailscale.com)";
        let model = tool(Snapshot {
            health: vec![warning.into(), "another".into()],
            ..home()
        })
        .model();
        assert_eq!(status(&model), (warning, Some(Tone::Attention)));
        assert_eq!(model.icon.unwrap().status, Some(Alert::Attention));
    }

    #[test]
    fn mullvad_is_a_row_a_country_with_its_cities_to_step_through() {
        let mut tool = tool(mullvad(home()));
        let model = tool.model();
        let section = section(&model, "mullvad");
        assert_eq!(section.count.as_deref(), Some("3 countries"));
        assert_eq!(
            lines(section),
            [
                "Netherlands | 1 city | use,shorter,longer",
                "Norway | 2 cities | use,shorter,longer",
                "Sweden | 1 city | use,shorter,longer",
            ]
        );
        let norway = model.row("mv:NO").unwrap().choice.clone().unwrap();
        assert_eq!(norway.options, ["best", "Oslo", "Stavanger"]);
        assert_eq!(norway.index, 0);
        // Its exit nodes are in neither of the other lists.
        assert_eq!(section_len(&model, "exit node"), 4);
        assert_eq!(section_len(&model, "devices"), 6);
        assert!(keys(&model).contains(&"shorter") && keys(&model).contains(&"longer"));
        assert_eq!(model.verb("shorter").unwrap().label, "");

        // Best is Mullvad's own ranking over the whole country.
        assert_eq!(
            tool.act(Some("mv:NO"), "use", 0),
            [Call::ExitNode("mv-no-osl-wg-003".into())]
        );
        let shown = |tool: &Tool| {
            let model = tool.model();
            model
                .row("mv:NO")
                .unwrap()
                .choice
                .as_ref()
                .unwrap()
                .shown()
                .to_string()
        };
        assert_eq!(tool.act(Some("mv:NO"), "longer", 0), []);
        assert_eq!(shown(&tool), "Oslo");
        tool.act(Some("mv:NO"), "longer", 0);
        assert_eq!(shown(&tool), "Stavanger");
        assert_eq!(
            tool.act(Some("mv:NO"), "use", 0),
            [Call::ExitNode("mv-no-svg-wg-001".into())]
        );
        // And round: on from the last is best, back from best the last.
        tool.act(Some("mv:NO"), "longer", 0);
        assert_eq!(shown(&tool), "best");
        tool.act(Some("mv:NO"), "shorter", 0);
        assert_eq!(shown(&tool), "Stavanger");
        // Another country's choice is its own.
        assert_eq!(
            tool.model()
                .row("mv:SE")
                .unwrap()
                .choice
                .as_ref()
                .unwrap()
                .index,
            0
        );
    }

    fn section_len(model: &Model, title: &str) -> usize {
        section(model, title).rows.len()
    }

    #[test]
    fn a_mullvad_exit_node_in_use_names_its_city_and_itself() {
        let model = tool(Snapshot {
            exit: Some("mv-no-osl-wg-003".into()),
            ..mullvad(home())
        })
        .model();
        assert_eq!(
            lines(section(&model, "mullvad"))[1],
            "● Norway | in use · Oslo · no-osl-wg-003 | use,shorter,longer"
        );
        assert_eq!(
            status(&model),
            ("traffic goes out through Mullvad, Oslo", None)
        );
        assert!(model.icon.unwrap().exit_node);
        assert!(!model.row("exit:none").unwrap().mark);
        assert!(model.row("lan").is_some());
    }

    #[test]
    fn a_mullvad_exit_node_that_is_offline_is_passed_over() {
        let mut snapshot = mullvad(home());
        for peer in &mut snapshot.peers {
            if peer.name == "no-osl-wg-003" {
                peer.online = false;
            }
        }
        let mut tool = tool(snapshot.clone());
        assert_eq!(
            tool.act(Some("mv:NO"), "use", 0),
            [Call::ExitNode("mv-no-svg-wg-001".into())]
        );
        for peer in &mut snapshot.peers {
            peer.online &= peer.place.is_none();
        }
        tool.snapshot(Daemon::Up(snapshot), 0);
        assert_eq!(tool.act(Some("mv:NO"), "use", 0), []);
        assert_eq!(
            status(&tool.model()),
            ("nothing in Norway is online", Some(Tone::Failed))
        );
    }

    fn logged_out() -> Snapshot {
        Snapshot {
            state: Backend::NeedsLogin,
            want: false,
            peers: Vec::new(),
            accounts: Vec::new(),
            account: None,
            ..home()
        }
    }

    const URL: &str = "https://login.tailscale.com/a/7f3c19a2b4e8";

    #[test]
    fn logging_in_is_a_link_to_open_copy_or_scan() {
        let mut tool = tool(logged_out());
        let model = tool.model();
        assert_eq!(
            lines(&model.sections[0]),
            ["log in | adds arne-fw13 to your tailnet | login"]
        );
        assert_eq!(
            status(&model),
            ("arne-fw13 isn't logged in", Some(Tone::Attention))
        );
        assert_eq!(model.icon.unwrap().state, State::NeedsLogin);
        assert_eq!(keys(&model), ["move", "login", "radio", "close"]);

        assert_eq!(tool.act(Some("login"), "login", 0), [Call::Login]);
        let model = tool.model();
        assert_eq!(lines(&model.sections[0]), ["log in | getting a link | "]);
        assert_eq!(
            status(&model),
            ("asking tailscaled for a login link", Some(Tone::Progress))
        );
        // Asked once.
        assert_eq!(tool.act(Some("login"), "login", 0), []);

        tool.event(Event::LoginUrl(URL.into()), 900);
        let model = tool.model();
        let row = model.row("login").unwrap();
        assert_eq!(row.name, "login.tailscale.com/a/7f3c19…");
        assert_eq!(row.sub.as_deref(), Some("log in here or on another device"));
        assert_eq!(row.qr.as_deref(), Some(URL));
        assert_eq!(
            (
                row.values["open"].as_str(),
                row.values["copy-link"].as_str()
            ),
            (URL, URL)
        );
        assert_eq!(row.verbs, ["open", "copy-link"]);
        assert_eq!(
            status(&model),
            ("waiting for you to log in", Some(Tone::Attention))
        );
        assert_eq!(model.verb("open").unwrap().shell, Some(ShellVerb::Open));

        // Logged in from the browser: the link is forgotten.
        tool.snapshot(Daemon::Up(home()), 5000);
        let model = tool.model();
        assert_eq!(status(&model), ("arne-fw13 is on your tailnet", None));
        assert!(!serde_json::to_string(&model)
            .unwrap()
            .contains("login.tailscale.com"));
        tool.tick(5000 + LAPSE);
        assert_eq!(tool.model().status, None);
        assert_eq!(tool.deadline(), None);
    }

    #[test]
    fn a_link_nobody_asked_for_here_is_not_shown() {
        let mut tool = tool(logged_out());
        tool.event(Event::LoginUrl(URL.into()), 0);
        assert_eq!(tool.model().row("login").unwrap().name, "log in");
        // Nor one that isn't to the web.
        tool.act(Some("login"), "login", 0);
        tool.event(Event::LoginUrl("file:///etc/passwd".into()), 0);
        assert!(tool.model().row("login").unwrap().qr.is_none());
    }

    #[test]
    fn a_login_link_nobody_used_expires() {
        let mut tool = tool(logged_out());
        tool.act(Some("login"), "login", 1000);
        tool.event(Event::LoginUrl(URL.into()), 1900);
        assert_eq!(tool.deadline(), Some(1000 + LINK));
        tool.tick(1000 + LINK - 1);
        assert!(tool.model().row("login").unwrap().qr.is_some());
        tool.tick(1000 + LINK);
        let model = tool.model();
        assert_eq!(
            lines(&model.sections[0]),
            ["log in | adds arne-fw13 to your tailnet | login"]
        );
        assert_eq!(
            status(&model),
            ("the login link expired", Some(Tone::Failed))
        );
    }

    #[test]
    fn switching_on_while_logged_out_starts_the_login() {
        let mut tool = tool(logged_out());
        assert_eq!(tool.act(None, "radio", 0), [Call::Want(true), Call::Login]);
        assert_eq!(
            tool.model().row("login").unwrap().sub.as_deref(),
            Some("getting a link")
        );
    }

    #[test]
    fn a_refusal_for_want_of_rights_says_how_to_be_given_them() {
        let mut tool = tool(home());
        tool.act(Some("exit:nFx1"), "use", 0);
        tool.event(Event::Denied, 10);
        let model = tool.model();
        assert_eq!(status(&model), (NOT_ALLOWED, Some(Tone::Failed)));
        assert!(NOT_ALLOWED.starts_with("not allowed"));
        assert_eq!(model.icon.unwrap().status, Some(Alert::Failed));
        // The next verb clears it.
        tool.act(Some("mv:NO"), "longer", 20);
        assert_eq!(tool.model().status, None);

        // A login that was refused is not waited for.
        let mut tool = self::tool(logged_out());
        tool.act(Some("login"), "login", 0);
        tool.event(Event::Denied, 10);
        assert_eq!(tool.model().row("login").unwrap().verbs, ["login"]);
        assert_eq!(status(&tool.model()), (NOT_ALLOWED, Some(Tone::Failed)));

        // Any other refusal is given in tailscaled's words.
        tool.event(Event::Failed("no such profile\n".into()), 20);
        assert_eq!(
            status(&tool.model()),
            ("tailscaled: no such profile", Some(Tone::Failed))
        );
        tool.event(Event::Failed(String::new()), 20);
        assert_eq!(status(&tool.model()).0, "tailscaled wouldn't do that");
    }

    #[test]
    fn logging_out_is_asked_twice_and_can_be_called_off() {
        let mut tool = tool(home());
        assert_eq!(tool.act(Some("acct:a1"), "logout", 0), []);
        let model = tool.model();
        assert_eq!(
            model.confirm,
            Some(Confirm {
                row: "acct:a1".into(),
                verb: "logout".into(),
                seconds: None,
            })
        );
        assert_eq!(
            status(&model),
            (
                "press d again to log out of personal",
                Some(Tone::Attention)
            )
        );
        // It waits as long as it takes.
        assert_eq!(tool.deadline(), None);
        tool.cancel("acct:a1");
        assert_eq!((tool.model().confirm, tool.model().status), (None, None));

        assert_eq!(tool.act(Some("acct:a1"), "logout", 0), []);
        assert_eq!(tool.act(Some("acct:a1"), "logout", 0), [Call::Logout]);
        assert_eq!(tool.model().confirm, None);
        // Any other verb in between starts it over.
        tool.act(Some("acct:a1"), "logout", 0);
        tool.act(Some("exit:none"), "use", 0);
        assert_eq!(tool.act(Some("acct:a1"), "logout", 0), []);
        // Only the account in use is logged out of.
        assert_eq!(tool.act(Some("acct:b2"), "logout", 0), []);
        assert_eq!(tool.act(Some("acct:b2"), "logout", 0), []);
    }

    #[test]
    fn another_account_is_switched_to_and_said_so_once_there() {
        let mut tool = tool(home());
        assert_eq!(
            tool.act(Some("acct:b2"), "switch", 0),
            [Call::Switch("b2".into())]
        );
        assert_eq!(tool.act(Some("acct:a1"), "switch", 0), []);
        assert_eq!(tool.act(Some("acct:nobody"), "switch", 0), []);
        tool.act(Some("acct:b2"), "switch", 0);
        tool.snapshot(
            Daemon::Up(Snapshot {
                state: Backend::Starting,
                account: Some("b2".into()),
                ..home()
            }),
            100,
        );
        assert_eq!(status(&tool.model()).0, "connecting");
        tool.snapshot(
            Daemon::Up(Snapshot {
                account: Some("b2".into()),
                ..home()
            }),
            1300,
        );
        assert_eq!(status(&tool.model()), ("switched to work", None));
        assert!(tool.model().row("acct:b2").unwrap().mark);
    }

    #[test]
    fn rows_alone_are_news_only_while_a_drawer_shows_them() {
        let mut tool = tool(home());
        assert!(tool.news().is_some());
        assert!(tool.news().is_none());

        // A device went offline: nobody is looking.
        let mut fewer = home();
        fewer.peers[2].online = false;
        tool.snapshot(Daemon::Up(fewer.clone()), 0);
        assert!(tool.news().is_none());
        // Until somebody is.
        tool.visible(true);
        let model = tool.news().unwrap();
        assert_eq!(section(&model, "devices").count.as_deref(), Some("3/6"));
        fewer.peers[0].online = false;
        tool.snapshot(Daemon::Up(fewer.clone()), 0);
        assert!(tool.news().is_some());
        tool.visible(false);

        // The icon, the switch and the status line always are.
        fewer.exit = Some("nMw2".into());
        tool.snapshot(Daemon::Up(fewer.clone()), 0);
        let model = tool.news().unwrap();
        assert!(model.icon.unwrap().exit_node);
        fewer.health = vec!["no DNS".into()];
        fewer.exit = None;
        tool.snapshot(Daemon::Up(fewer.clone()), 0);
        assert!(tool.news().is_some());
        fewer.want = false;
        fewer.state = Backend::Stopped;
        tool.snapshot(Daemon::Up(fewer), 0);
        assert!(tool.news().is_some());
        tool.snapshot(Daemon::Down, 0);
        assert!(tool.news().unwrap().absent.is_some());
        assert!(tool.news().is_none());
    }

    #[test]
    fn what_other_machines_call_themselves_is_cut_and_cleaned() {
        let mut snapshot = home();
        snapshot.peers[0].name = format!("fox\u{1b}[31m\n{}", "x".repeat(100));
        snapshot.peers[0].os = "li\tnux".into();
        snapshot.peers[4].owner = Some("ing\u{7}rid".into());
        let model = tool(snapshot).model();
        let fox = model.row("nFx1").unwrap();
        assert_eq!(fox.name.chars().count(), 63);
        assert!(fox.name.starts_with("fox[31mxxx"));
        assert_eq!(fox.sub.as_deref(), Some("linux · direct"));
        assert!(model
            .row("nIg5")
            .unwrap()
            .sub
            .as_ref()
            .unwrap()
            .ends_with("shared by ingrid"));
        assert!(model.rows().all(|r| !r.name.chars().any(char::is_control)));
    }

    #[test]
    fn an_empty_tailnet_still_has_its_exit_row() {
        let model = tool(Snapshot {
            peers: Vec::new(),
            accounts: Vec::new(),
            ..home()
        })
        .model();
        assert_eq!(model.sections.len(), 1);
        assert_eq!(
            lines(&model.sections[0]),
            ["● none | traffic goes out directly | use"]
        );
    }
}
