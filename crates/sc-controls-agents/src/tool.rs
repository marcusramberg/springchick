//! The tool itself, with no socket in it: what each Rex server last said
//! of its terminals, and which sessions the shell has attached, made into a
//! [`Model`].

use std::collections::BTreeMap;

use sc_controls_model::protocol::{LinkState, Session};
use sc_controls_model::{Marker, Row, Scope, Section, Shape, ShellVerb, Status, Tone, Verb};

use crate::{Icon, Model, APPS};

const TITLE: &str = "Agents";
/// Names and messages come from programs: this much of one is shown.
const TEXT: usize = 120;
const NONE: &str = "No agents in attached sessions.";

/// The local server's socket: `REX_SERVER` when a Rex terminal set it, else
/// where a server puts it by default.
pub fn local_server() -> String {
    match std::env::var("REX_SERVER") {
        Ok(server) => plain(&server).into(),
        Err(_) => {
            let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
            format!("{runtime}/rex/server.sock")
        }
    }
}

/// A server's endpoint spelled one way, to key what is known of it.
fn plain(endpoint: &str) -> &str {
    endpoint.strip_prefix("unix://").unwrap_or(endpoint)
}

/// One program status record, as a program reported it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    /// `idle`, `working`, `done`, `blocked` or `error`.
    pub state: String,
    pub kind: Option<String>,
    pub msg: Option<String>,
    pub title: Option<String>,
    pub app: Option<String>,
    pub progress: Option<u64>,
    /// When it arrived, in seconds since 1970.
    pub at: u64,
}

/// A terminal, and what has been reported in it, by record id: the root
/// record's is empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Block {
    pub session: String,
    /// The terminal's own title.
    pub title: Option<String>,
    pub records: BTreeMap<String, Record>,
}

impl Block {
    /// The agent in it: a root record whose app is one.
    fn agent(&self) -> Option<&Record> {
        let root = self.records.get("")?;
        APPS.contains(&root.app.as_deref()?).then_some(root)
    }

    /// The last report from anything in it, subagents too.
    fn activity(&self) -> u64 {
        self.records.values().map(|r| r.at).max().unwrap_or(0)
    }
}

/// Everything a server has, as it was read whole.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// By id: the session's label, and whether any client is attached.
    pub sessions: BTreeMap<String, (String, bool)>,
    /// Terminal blocks by id.
    pub blocks: BTreeMap<String, Block>,
}

#[derive(Default)]
struct Server {
    up: bool,
    known: Snapshot,
}

/// Where an agent's session is, and how the way there is.
#[derive(Clone)]
struct Place<'a> {
    host: Option<&'a str>,
    place: Option<String>,
    link: LinkState,
}

/// An agent to list: its terminal's id, the terminal, its root record and
/// where it is.
type Listed<'a> = (&'a str, &'a Block, &'a Record, Place<'a>);

/// The agents in `session` on `server`.
fn agents<'a>(server: &'a Server, session: &str, place: &Place<'a>, found: &mut Vec<Listed<'a>>) {
    let blocks = server.known.blocks.iter();
    for (id, block) in blocks.filter(|(_, b)| b.session == session) {
        if let Some(agent) = block.agent() {
            found.push((id.as_str(), block, agent, place.clone()));
        }
    }
}

pub struct Tool {
    local: String,
    servers: BTreeMap<String, Server>,
    /// What a shell said it has attached; without one, the local server's
    /// sessions that any client is attached to.
    told: Option<Vec<Session>>,
    sent: Option<Model>,
}

fn clean(text: &str) -> String {
    let text: String = text
        .chars()
        .filter(|c| !c.is_control())
        .take(TEXT)
        .collect();
    text.trim().to_string()
}

fn some(text: &Option<String>) -> Option<String> {
    text.as_deref().map(clean).filter(|t| !t.is_empty())
}

/// What a state says, in the icons' colours: an idle agent has none.
fn tone(state: &str) -> Option<Tone> {
    match state {
        "working" => Some(Tone::Progress),
        "blocked" => Some(Tone::Attention),
        "error" => Some(Tone::Failed),
        "done" => Some(Tone::Done),
        _ => None,
    }
}

fn needs_you(record: &Record) -> bool {
    matches!(record.state.as_str(), "blocked" | "error")
}

/// The line under an agent's name.
fn sub(record: &Record) -> String {
    let msg = some(&record.msg);
    let state = match record.state.as_str() {
        s @ ("working" | "blocked" | "done" | "error") => s,
        _ => "idle",
    };
    match (state, record.kind.as_deref(), record.progress) {
        ("blocked", Some(kind @ ("permission" | "question" | "auth")), _) => {
            format!("{kind} · {}", msg.as_deref().unwrap_or("blocked"))
        }
        ("working", _, Some(progress)) => {
            format!(
                "{}% · {}",
                progress.min(100),
                msg.as_deref().unwrap_or(state)
            )
        }
        _ => msg.unwrap_or_else(|| state.into()),
    }
}

fn verbs(any: bool) -> Vec<Verb> {
    let verb = |id: &str, key: &str, label: &str, scope, shell| Verb {
        id: id.into(),
        key: key.into(),
        label: label.into(),
        scope,
        shell,
    };
    let mut verbs = Vec::new();
    if any {
        verbs.push(verb("move", "j/k", "move", Scope::Drawer, None));
        let focus = Some(ShellVerb::Focus);
        verbs.push(verb("focus", "↵", "go to terminal", Scope::Row, focus));
    }
    verbs.push(verb("close", "esc", "close", Scope::Drawer, None));
    verbs
}

impl Tool {
    /// `local` is this machine's server.
    pub fn new(local: &str) -> Tool {
        Tool {
            local: plain(local).into(),
            servers: BTreeMap::new(),
            told: None,
            sent: None,
        }
    }

    /// The sessions a shell has attached, or `None` once it has gone.
    pub fn sessions(&mut self, told: Option<Vec<Session>>) {
        self.told = told;
    }

    /// The servers to keep in touch with: those of the sessions the shell
    /// has attached, or without a shell this machine's.
    pub fn servers(&self) -> Vec<String> {
        let mut servers: Vec<String> = match &self.told {
            Some(told) => told.iter().map(|s| plain(&s.server).to_string()).collect(),
            None => vec![self.local.clone()],
        };
        servers.sort();
        servers.dedup();
        servers
    }

    /// A server read whole.
    pub fn up(&mut self, server: &str, known: Snapshot) {
        let server = self.servers.entry(plain(server).into()).or_default();
        *server = Server { up: true, known };
    }

    /// A server that can't be reached. What it last said stays: a lost link
    /// never moves a row.
    pub fn down(&mut self, server: &str) {
        self.servers.entry(plain(server).into()).or_default().up = false;
    }

    /// Forgets servers no longer wanted.
    pub fn keep(&mut self, servers: &[String]) {
        self.servers.retain(|s, _| servers.contains(s));
    }

    fn block(&mut self, server: &str, session: &str, block: &str) -> &mut Block {
        let server = self.servers.entry(plain(server).into()).or_default();
        let block = server.known.blocks.entry(block.into()).or_default();
        block.session = session.into();
        block
    }

    /// Whether anything is known of the terminal `block`.
    pub fn knows(&self, server: &str, block: &str) -> bool {
        let server = self.servers.get(plain(server));
        server.is_some_and(|s| s.known.blocks.contains_key(block))
    }

    /// A record reported or changed: `id` is empty for the root record.
    pub fn status(&mut self, server: &str, session: &str, block: &str, id: &str, record: Record) {
        self.block(server, session, block)
            .records
            .insert(id.into(), record);
    }

    pub fn removed(&mut self, server: &str, block: &str, ids: &[String]) {
        let server = self.servers.get_mut(plain(server));
        if let Some(block) = server.and_then(|s| s.known.blocks.get_mut(block)) {
            block.records.retain(|id, _| !ids.contains(id));
        }
    }

    pub fn title(&mut self, server: &str, session: &str, block: &str, title: &str) {
        self.block(server, session, block).title = Some(title.into());
    }

    pub fn closed(&mut self, server: &str, block: &str) {
        if let Some(server) = self.servers.get_mut(plain(server)) {
            server.known.blocks.remove(block);
        }
    }

    pub fn ended(&mut self, server: &str, session: &str) {
        if let Some(server) = self.servers.get_mut(plain(server)) {
            server.known.sessions.remove(session);
            server.known.blocks.retain(|_, b| b.session != session);
        }
    }

    /// The agents to list, where each is.
    fn listed(&self) -> Vec<Listed<'_>> {
        let mut found = Vec::new();
        match &self.told {
            Some(told) => {
                for session in told {
                    let Some(server) = self.servers.get(plain(&session.server)) else {
                        continue;
                    };
                    let place = Place {
                        host: session.host.as_deref(),
                        place: session.place.clone(),
                        link: session.link,
                    };
                    agents(server, &session.id, &place, &mut found);
                }
            }
            None => {
                let Some(server) = self.servers.get(&self.local) else {
                    return found;
                };
                let attached = server.known.sessions.iter().filter(|(_, (_, a))| *a);
                for (id, (label, _)) in attached {
                    let place = Place {
                        host: None,
                        place: Some(clean(label)).filter(|l| !l.is_empty()),
                        link: LinkState::Up,
                    };
                    agents(server, id, &place, &mut found);
                }
            }
        }
        found
    }

    pub fn model(&self) -> Model {
        let local_up = self.servers.get(&self.local).is_some_and(|s| s.up);
        if self.told.is_none() && !local_up {
            return Model::absent(TITLE, "Rex isn't running");
        }
        let mut listed = self.listed();
        listed.sort_by(|a, b| b.1.activity().cmp(&a.1.activity()).then(a.0.cmp(b.0)));
        let row = |(id, block, agent, place): &Listed| {
            let hollow = place.link != LinkState::Up;
            let marker_tone = match place.link {
                LinkState::Up => tone(&agent.state),
                LinkState::Reconnecting => Some(Tone::Attention),
                LinkState::Offline => Some(Tone::Failed),
            };
            let shape = if place.host.is_some() {
                Shape::Square
            } else {
                Shape::Round
            };
            let name = some(&agent.title)
                .or_else(|| some(&block.title))
                .unwrap_or_else(|| "terminal".into());
            let trailing = match (place.host, &place.place) {
                (Some(host), Some(place)) => Some(format!("{} · {place}", clean(host))),
                (Some(host), None) => Some(clean(host)),
                (None, place) => place.clone(),
            };
            Row {
                id: id.to_string(),
                name,
                sub: Some(sub(agent)),
                tone: tone(&agent.state).filter(|_| agent.state != "done"),
                marker: Some(Marker {
                    shape,
                    tone: marker_tone,
                    hollow,
                }),
                icon: agent.app.clone(),
                since: Some(block.activity()),
                trailing,
                values: [("focus".to_string(), id.to_string())].into(),
                verbs: vec!["focus".into()],
                ..Row::default()
            }
        };
        let (needs, rest): (Vec<_>, Vec<_>) = listed.iter().partition(|a| needs_you(a.2));
        let both = !needs.is_empty() && !rest.is_empty();
        let section = |title: &str, agents: &[&Listed]| Section {
            title: both.then(|| title.to_string()),
            count: None,
            rows: agents.iter().map(|a| row(a)).collect(),
        };
        let sections: Vec<Section> = [section("Needs you", &needs), section("Others", &rest)]
            .into_iter()
            .filter(|s| !s.rows.is_empty())
            .collect();
        let states = || listed.iter().map(|a| a.2.state.as_str());
        let icon = (!listed.is_empty()).then(|| Icon {
            status: if states().any(|s| s == "error") {
                Some(Tone::Failed)
            } else if states().any(|s| s == "blocked") {
                Some(Tone::Attention)
            } else if states().any(|s| s == "working") {
                Some(Tone::Progress)
            } else {
                None
            },
        });
        Model {
            title: TITLE.into(),
            icon,
            status: listed.is_empty().then(|| Status {
                text: NONE.into(),
                tone: None,
            }),
            verbs: verbs(!listed.is_empty()),
            sections,
            ..Model::default()
        }
    }

    /// The model, when it isn't the one last sent. Nothing until this
    /// machine's server has been tried, without a shell to say otherwise.
    pub fn news(&mut self) -> Option<Model> {
        if self.told.is_none() && !self.servers.contains_key(&self.local) {
            return None;
        }
        let model = self.model();
        (self.sent.as_ref() != Some(&model)).then(|| {
            self.sent = Some(model.clone());
            model
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HERE: &str = "/run/user/1000/rex/server.sock";
    const FOX: &str = "https://fox.tail3f2a.ts.net";

    fn record(app: &str, state: &str, at: u64) -> Record {
        Record {
            state: state.into(),
            app: Some(app.into()),
            at,
            ..Record::default()
        }
    }

    fn told(id: &str, server: &str, host: Option<&str>, place: &str) -> Session {
        Session {
            id: id.into(),
            server: server.into(),
            host: host.map(Into::into),
            place: Some(place.into()),
            link: LinkState::Up,
        }
    }

    /// This machine with session s1, attached, and fox with s3.
    fn tool() -> Tool {
        let mut tool = Tool::new(&format!("unix://{HERE}"));
        let mut here = Snapshot::default();
        here.sessions.insert("s1".into(), ("main".into(), true));
        here.sessions.insert("s2".into(), ("old".into(), false));
        tool.up(HERE, here);
        tool.up(FOX, Snapshot::default());
        tool.sessions(Some(vec![
            told("s1", HERE, None, "ws 2"),
            told("s3", FOX, Some("fox"), "ws 4"),
        ]));
        tool
    }

    fn ids(model: &Model) -> Vec<Vec<String>> {
        let ids = |s: &Section| s.rows.iter().map(|r| r.id.clone()).collect();
        model.sections.iter().map(ids).collect()
    }

    #[test]
    fn an_agent_is_a_terminal_whose_root_record_is_an_agent_s() {
        let mut tool = tool();
        tool.status(HERE, "s1", "b7", "", record("claude-code", "working", 100));
        tool.status(HERE, "s1", "b8", "", record("cargo", "blocked", 200));
        tool.title(HERE, "s1", "b9", "fish");
        // A child record alone is no agent.
        tool.status(
            HERE,
            "s1",
            "b10",
            "build",
            record("claude-code", "working", 50),
        );
        let model = tool.model();
        assert_eq!(ids(&model), [["b7"]]);
        let row = &model.sections[0].rows[0];
        assert_eq!(row.icon.as_deref(), Some("claude-code"));
        assert_eq!(
            (row.since, row.trailing.as_deref()),
            (Some(100), Some("ws 2"))
        );
        assert_eq!(row.values["focus"], "b7");
        assert_eq!(
            model.icon,
            Some(Icon {
                status: Some(Tone::Progress)
            })
        );
    }

    #[test]
    fn those_that_need_you_come_first_then_the_rest_by_last_report() {
        let mut tool = tool();
        tool.status(HERE, "s1", "a", "", record("claude-code", "idle", 100));
        tool.status(HERE, "s1", "b", "", record("claude-code", "blocked", 50));
        tool.status(FOX, "s3", "c", "", record("codex", "working", 300));
        tool.status(HERE, "s1", "d", "", record("claude-code", "error", 10));
        tool.status(HERE, "s1", "e", "", record("claude-code", "done", 200));
        let model = tool.model();
        assert_eq!(ids(&model), [vec!["b", "d"], vec!["c", "e", "a"]]);
        let titles: Vec<_> = model.sections.iter().map(|s| s.title.as_deref()).collect();
        assert_eq!(titles, [Some("Needs you"), Some("Others")]);
        // The red antenna wins over the amber.
        assert_eq!(model.icon.unwrap().status, Some(Tone::Failed));

        // A subagent's report is the agent's activity too.
        tool.status(
            HERE,
            "s1",
            "a",
            "review",
            record("claude-code", "working", 400),
        );
        assert_eq!(ids(&tool.model())[1], ["a", "c", "e"]);
    }

    #[test]
    fn with_one_group_there_are_no_headings() {
        let mut tool = tool();
        tool.status(HERE, "s1", "a", "", record("claude-code", "blocked", 1));
        let model = tool.model();
        assert_eq!(model.sections.len(), 1);
        assert_eq!(model.sections[0].title, None);
    }

    #[test]
    fn a_row_says_what_the_agent_is_doing() {
        let mut tool = tool();
        let mut asks = record("claude-code", "blocked", 1);
        asks.kind = Some("permission".into());
        asks.msg = Some("Run cargo test?\x07".into());
        tool.status(HERE, "s1", "a", "", asks);
        let mut builds = record("codex", "working", 2);
        builds.progress = Some(62);
        builds.msg = Some("Building".into());
        builds.title = Some("fjordxy-web".into());
        tool.status(FOX, "s3", "b", "", builds);
        tool.status(HERE, "s1", "c", "", record("claude-code", "idle", 0));
        tool.title(HERE, "s1", "c", "dotfiles");
        let model = tool.model();
        let row = |id| model.row(id).unwrap();
        assert_eq!(
            row("a").sub.as_deref(),
            Some("permission · Run cargo test?")
        );
        assert_eq!(row("a").tone, Some(Tone::Attention));
        assert_eq!(row("a").name, "terminal");
        assert_eq!(row("b").sub.as_deref(), Some("62% · Building"));
        assert_eq!(row("b").name, "fjordxy-web");
        assert_eq!(row("b").trailing.as_deref(), Some("fox · ws 4"));
        let marker = row("b").marker.unwrap();
        assert_eq!(
            (marker.shape, marker.tone, marker.hollow),
            (Shape::Square, Some(Tone::Progress), false)
        );
        assert_eq!(
            (row("c").name.as_str(), row("c").sub.as_deref()),
            ("dotfiles", Some("idle"))
        );
        assert_eq!(row("c").marker.unwrap().tone, None);
    }

    #[test]
    fn a_lost_link_hollows_the_marker_and_moves_nothing() {
        let mut tool = tool();
        tool.status(FOX, "s3", "b", "", record("codex", "working", 300));
        tool.status(HERE, "s1", "a", "", record("claude-code", "idle", 100));
        let before = ids(&tool.model());
        tool.down(FOX);
        let mut told = tool.told.clone().unwrap();
        told[1].link = LinkState::Reconnecting;
        tool.sessions(Some(told.clone()));
        let model = tool.model();
        assert_eq!(ids(&model), before);
        let marker = model.row("b").unwrap().marker.unwrap();
        assert!(marker.hollow);
        assert_eq!(marker.tone, Some(Tone::Attention));
        assert_eq!(model.row("b").unwrap().sub.as_deref(), Some("working"));
        told[1].link = LinkState::Offline;
        tool.sessions(Some(told));
        assert_eq!(
            tool.model().row("b").unwrap().marker.unwrap().tone,
            Some(Tone::Failed)
        );
    }

    #[test]
    fn only_attached_sessions_are_listed() {
        let mut tool = tool();
        tool.status(HERE, "s2", "x", "", record("claude-code", "blocked", 1));
        tool.status(FOX, "s3", "y", "", record("claude-code", "working", 1));
        tool.status(FOX, "s4", "z", "", record("claude-code", "blocked", 1));
        assert_eq!(ids(&tool.model()), [["y"]]);
        // Detached in the shell: gone at once.
        tool.sessions(Some(vec![told("s1", HERE, None, "ws 2")]));
        assert!(tool.model().sections.is_empty());

        // With no shell, the sessions here that a client is attached to.
        tool.sessions(None);
        tool.status(HERE, "s1", "w", "", record("aider", "idle", 1));
        let model = tool.model();
        assert_eq!(ids(&model), [["w"]]);
        assert_eq!(model.row("w").unwrap().trailing.as_deref(), Some("main"));
    }

    #[test]
    fn records_and_terminals_come_and_go() {
        let mut tool = tool();
        tool.status(HERE, "s1", "a", "", record("claude-code", "working", 1));
        tool.status(HERE, "s1", "a", "sub", record("claude-code", "working", 2));
        tool.removed(HERE, "a", &["".into(), "sub".into()]);
        assert!(tool.model().sections.is_empty());
        tool.status(HERE, "s1", "a", "", record("claude-code", "done", 3));
        tool.status(HERE, "s1", "b", "", record("claude-code", "done", 3));
        tool.closed(HERE, "a");
        assert_eq!(ids(&tool.model()), [["b"]]);
        tool.ended(HERE, "s1");
        assert!(tool.model().sections.is_empty());
    }

    #[test]
    fn with_none_the_robot_hides_and_the_drawer_says_so() {
        let mut tool = tool();
        let model = tool.model();
        assert_eq!(model.icon, None);
        assert_eq!(model.status.unwrap().text, NONE);
        let verbs: Vec<_> = model.verbs.iter().map(|v| v.id.as_str()).collect();
        assert_eq!(verbs, ["close"]);
        assert!(tool.news().is_some());
        assert!(tool.news().is_none());
    }

    #[test]
    fn nothing_is_said_before_the_server_here_has_been_tried() {
        let mut tool = Tool::new(HERE);
        assert!(tool.news().is_none());
        tool.down(HERE);
        assert_eq!(
            tool.news().unwrap().absent.as_deref(),
            Some("Rex isn't running")
        );
    }

    #[test]
    fn without_a_shell_or_a_server_rex_isn_t_running() {
        let mut tool = Tool::new(HERE);
        assert_eq!(tool.servers(), [HERE]);
        assert_eq!(tool.model().absent.as_deref(), Some("Rex isn't running"));
        tool.up(HERE, Snapshot::default());
        assert_eq!(tool.model().absent, None);
        tool.down(HERE);
        assert!(tool.model().absent.is_some());
        // A shell that has said what it attached is shown that.
        tool.sessions(Some(vec![told("s3", FOX, Some("fox"), "ws 4")]));
        assert_eq!(tool.servers(), [FOX]);
        assert_eq!(tool.model().absent, None);
    }
}
