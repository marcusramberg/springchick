//! The omnibar's model: a field, what it finds, and for the selected row what
//! Enter will do. No drawing and no Wayland; the compositor feeds it a
//! [`Facts`] snapshot and runs the [`Target`] it hands back.

#![forbid(unsafe_code)]

use std::borrow::Cow;

mod diagram;
mod field;
mod finger;
mod notices;
pub mod provider;
mod sheet;

pub use diagram::{fraction, Cell, Diagram, Look, StackRow};
pub use field::Field;
pub use finger::Finger;
pub use notices::{ago, Notice, Source};
pub use sc_controls_model::protocol::Found;
pub use sheet::{Form, Room};

/// Rows an empty field lists: the most used apps.
pub const RECENT: usize = 6;
/// Rows a query lists, which is also the sheet's height.
pub const ROWS: usize = 9;
/// Group breaks the sheet has room for beside its rows.
pub const BREAKS: usize = 3;
/// Rows one provider may add to a query's.
pub const PROVIDED: usize = 3;
/// Rows all providers may add to a query's together.
pub const PROVIDED_ALL: usize = 6;
/// The label over an empty launcher's rows.
const RECENT_LABEL: &str = "recent";

/// What the sheet is for; the bar names it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Launch,
    /// Every window, by workspace.
    Overview,
    /// Names the focused workspace.
    Rename,
    /// What sc-notices keeps.
    Notices,
    /// Rex sessions that run with no client here.
    Attach,
    /// The Rex servers to start a session on, and one to add.
    Hosts,
}

impl Mode {
    pub fn word(self) -> &'static str {
        match self {
            Mode::Launch => "launch",
            Mode::Overview => "overview",
            Mode::Rename => "rename",
            Mode::Notices => "notices",
            Mode::Attach => "attach",
            Mode::Hosts => "new session",
        }
    }

    /// The modes a phone's bar steps through at rest, a swipe apart.
    pub const AT_REST: [Mode; 3] = [Mode::Launch, Mode::Overview, Mode::Notices];

    /// The mode `by` steps along [`Self::AT_REST`], stopping at its ends.
    /// One not at rest counts as the first.
    pub fn step(self, by: i32) -> Mode {
        let at = Self::AT_REST.iter().position(|m| *m == self).unwrap_or(0) as i32;
        Self::AT_REST[(at + by).clamp(0, Self::AT_REST.len() as i32 - 1) as usize]
    }

    /// The placeholder beside the workspace count, where there is less room.
    pub fn brief(self) -> &'static str {
        match self {
            Mode::Launch => "apps, windows, modes",
            Mode::Overview => "windows, workspaces",
            _ => self.placeholder(),
        }
    }

    pub fn placeholder(self) -> &'static str {
        match self {
            Mode::Launch => "apps, windows, workspaces, modes",
            Mode::Overview => "filter windows and workspaces",
            Mode::Rename => "a name, or empty for its number",
            Mode::Notices => "filter notices",
            Mode::Attach => "detached sessions",
            Mode::Hosts => "a host, or an address to add",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
    pub frecency: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub id: u64,
    pub title: String,
    pub app_id: String,
    pub workspace: usize,
    pub column: usize,
    /// Of the output's width.
    pub width: f32,
}

/// A Rex session on a server we can reach.
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub id: String,
    pub name: String,
    /// The machine it runs on; `here` for this one.
    pub host: String,
    pub blocks: usize,
    /// Its blocks are windows here already.
    pub attached: bool,
    /// Its workspace, once a block of it is a window here.
    pub workspace: Option<usize>,
}

impl Session {
    /// Where it runs, as a sentence says it.
    pub fn machine(&self) -> &str {
        match self.host.as_str() {
            "here" => "this machine",
            host => host,
        }
    }
}

/// A Rex server a session can be started on.
#[derive(Clone, Debug, PartialEq)]
pub struct Host {
    /// What [`Target::NewSession`] names it by: its id in the host list,
    /// else where it answers.
    pub key: String,
    /// What its sessions' `host` says; `here` for this machine.
    pub label: String,
    /// The machine names it answers at, lowercase.
    pub names: Vec<String>,
    pub source: HostSource,
    pub reach: Reach,
}

/// How springchick knows of a Rex server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostSource {
    Here,
    /// It answered as one on the tailnet.
    Tailnet,
    /// In this machine's server's host list; declared at, such as `init.lua:4`.
    Listed(Option<String>),
}

/// What a Rex server answered on the last search.
#[derive(Clone, Debug, PartialEq)]
pub enum Reach {
    Answering,
    /// Not yet asked, or asked and not yet answered.
    Asking,
    Silent,
    /// Something answered that is no Rex server.
    NoServer,
    Refused(String),
}

impl Host {
    pub fn machine(&self) -> &str {
        match self.source {
            HostSource::Here => "this machine",
            _ => &self.label,
        }
    }

    /// Whether `entry`, as the omnibar's add spells one, names this server.
    pub fn is(&self, entry: &str) -> bool {
        let entry = entry.trim();
        if self.key == entry {
            return true;
        }
        let Some(server) = sc_rex::probe::configured(entry) else {
            return false;
        };
        server
            .endpoints
            .iter()
            .filter_map(|e| sc_rex::remote(e).map(|(name, _)| name))
            .any(|name| self.names.contains(&name))
    }

    fn meta(&self) -> String {
        let source = match &self.source {
            HostSource::Here | HostSource::Listed(None) => "",
            HostSource::Tailnet => "tailnet",
            HostSource::Listed(Some(declared)) => declared,
        };
        let reach = match &self.reach {
            Reach::Answering => String::new(),
            Reach::Asking => "asking…".into(),
            Reach::Silent => "not answering".into(),
            Reach::NoServer => "no Rex server".into(),
            Reach::Refused(why) => format!("refuses: {why}"),
        };
        [source, &reach]
            .into_iter()
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

/// What the omnibar can know about the session, taken when it opens.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    pub apps: Vec<App>,
    pub windows: Vec<Window>,
    pub workspaces: usize,
    pub workspace: usize,
    pub focused: Option<u64>,
    /// Each workspace's focused column.
    pub row_focus: Vec<usize>,
    /// A new column's width.
    pub new_width: f32,
    /// The focused column's next preset width.
    pub next_width: Option<f32>,
    /// Each workspace's name; empty when it has none.
    pub names: Vec<String>,
    /// Whether each workspace is locked: it stays when it empties.
    pub locked: Vec<bool>,
    /// Each workspace's id, which it keeps while others come and go.
    pub rows: Vec<u64>,
    /// Names given before, the latest first.
    pub used: Vec<String>,
    /// Newest first.
    pub notices: Vec<Notice>,
    /// Unix seconds.
    pub now: u64,
    pub sessions: Vec<Session>,
    pub hosts: Vec<Host>,
    /// The keys bound to an action, as its row shows them.
    pub keys: Vec<(Action, String)>,
    /// The drawers of the tools installed besides the built-in rows': each
    /// one's id, and its name as a row says it.
    pub drawers: Vec<(String, String)>,
}

impl Facts {
    pub fn name(&self, ws: usize) -> &str {
        self.names.get(ws).map_or("", String::as_str)
    }

    pub fn is_locked(&self, ws: usize) -> bool {
        self.locked.get(ws).copied().unwrap_or(false)
    }

    /// A workspace's name, or its number when it has none.
    pub fn label(&self, ws: usize) -> String {
        match self.name(ws) {
            "" => (ws + 1).to_string(),
            name => name.to_string(),
        }
    }

    /// The session the focused workspace is.
    pub fn session(&self) -> Option<&Session> {
        self.sessions
            .iter()
            .find(|s| s.workspace == Some(self.workspace))
    }

    /// The other workspace already called `name`, if one is.
    pub fn named(&self, name: &str) -> Option<usize> {
        let name = name.to_lowercase();
        (!name.is_empty())
            .then(|| {
                (0..self.workspaces)
                    .find(|&ws| ws != self.workspace && self.name(ws).to_lowercase() == name)
            })
            .flatten()
    }
}

pub use sc_config::Action;
pub use sc_layout::Side;

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// Opens a new window of the app.
    App(String),
    /// Opens a new window of the browser at this address.
    Url(String),
    Window(u64),
    Workspace(usize),
    /// A built-in action, the one `springchick run` runs by name.
    Action(Action),
    /// Switches the sheet in place.
    Mode(Mode),
    /// Names the workspace being renamed; empty takes its name away.
    Rename(String),
    /// Opens a notice; `alt` runs its other action.
    Notice {
        id: u32,
        alt: bool,
    },
    /// A group of notices, under its header: a label the cursor passes over.
    Notices(Vec<u32>),
    /// Opens the Rex session with this id as a workspace; empty when there
    /// is none to open.
    Attach(String),
    /// Takes the focused workspace's session out of the stack; it keeps
    /// running where it lives.
    Detach,
    /// Ends the focused workspace's session for every client. Asked twice.
    End,
    /// A new session on the Rex server with this [`Host::key`].
    NewSession(String),
    /// Asks this server on every search from now on; the sheet stays.
    AddHost(String),
    /// No longer asks the server added as this; the sheet stays.
    ForgetHost(String),
    /// A row of the provider `tool`, which alone knows what `id` means.
    Provider {
        tool: String,
        id: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    App,
    Url,
    Window,
    Workspace,
    Mode,
    Action,
    Name,
    Notice,
    /// A group's first row: a label, never selected.
    Header,
    Session,
    Host,
    /// A row a provider added.
    Provided,
}

impl Kind {
    const ALL: [Kind; 12] = [
        Kind::App,
        Kind::Url,
        Kind::Window,
        Kind::Workspace,
        Kind::Mode,
        Kind::Action,
        Kind::Name,
        Kind::Notice,
        Kind::Header,
        Kind::Session,
        Kind::Host,
        Kind::Provided,
    ];

    /// Its name in the singular, as the control socket lists a row.
    pub fn word(self) -> &'static str {
        match self {
            Kind::App => "app",
            Kind::Url => "url",
            Kind::Window => "window",
            Kind::Workspace => "workspace",
            Kind::Mode => "mode",
            Kind::Action => "action",
            Kind::Name => "name",
            Kind::Notice => "notice",
            Kind::Header => "header",
            Kind::Session => "session",
            Kind::Host => "host",
            Kind::Provided => "result",
        }
    }

    fn group(self) -> &'static str {
        match self {
            Kind::App => "apps",
            Kind::Url => "web",
            Kind::Window => "windows",
            Kind::Workspace => "spaces",
            Kind::Mode => "modes",
            Kind::Action => "actions",
            Kind::Name => "names",
            Kind::Notice | Kind::Header => "notices",
            Kind::Session => "sessions",
            Kind::Host => "hosts",
            Kind::Provided => "results",
        }
    }
}

/// Whether `label` is one of the omnibar's own groups, which no provider may take.
pub fn is_own_group(label: &str) -> bool {
    label == RECENT_LABEL || Kind::ALL.iter().any(|k| k.group() == label)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub kind: Kind,
    /// Shown on a group's first row only.
    pub group: String,
    pub name: String,
    pub meta: String,
    /// Char indices of `name` the query matched.
    pub hits: Vec<usize>,
    /// What Enter does, as a verb: "open", "focus", "go to", "run".
    pub verb: Cow<'static, str>,
    pub target: Target,
    /// A notice not read yet.
    pub unread: bool,
    score: f64,
}

/// `Some` when the omnibar wants something done.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Close,
    Run(Target),
    /// These notices go; the sheet stays.
    Dismiss(Vec<u32>),
    /// The workspace `window` is on goes one place down the stack, or up
    /// for a negative `dy`; the sheet stays.
    Move {
        window: u64,
        dy: i32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    /// On an app, the next of its open windows; elsewhere, down.
    Tab,
    BackTab,
    Enter,
    /// Shift+Enter: a notice's other action; plain Enter off a notice.
    AltEnter,
    /// Ctrl+D: the notice under the cursor goes.
    Dismiss,
    /// Ctrl+Shift+D: every notice in its group goes.
    DismissGroup,
    /// Ctrl+Shift+J: in the overview, the workspace under the cursor goes
    /// one place down the stack; elsewhere, nothing.
    MoveDown,
    /// Ctrl+Shift+K: as [`Key::MoveDown`], up.
    MoveUp,
    Escape,
}

/// What Enter will do, drawn as a map, with the keys that change it.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub target: Target,
    pub diagram: Option<Diagram>,
    /// A notice's own words, above the map.
    pub text: Option<Text>,
    /// The item whose thumbnail shows under them.
    pub thumb: Option<u32>,
    /// A line under the map; a warning means Enter does nothing, or has
    /// to be pressed again.
    pub note: Option<Note>,
    pub hints: Vec<(&'static str, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    /// Where it's from and when.
    pub kind: String,
    pub title: String,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub text: String,
    pub warn: bool,
}

#[derive(Debug, Default)]
pub struct Omnibar {
    pub field: Field,
    mode: Mode,
    facts: Facts,
    rows: Vec<Row>,
    cursor: usize,
    /// The first row on the sheet.
    top: usize,
    room: Room,
    /// On an app row, which of its windows Tab has picked; `None` opens a new one.
    instance: Option<usize>,
    shift: Shift,
    renaming: usize,
    /// Notices the cursor landed on since they were last taken.
    seen: Vec<u32>,
    /// Enter was pressed on an action that asks twice; the next one runs it.
    armed: bool,
    /// What providers answered for the field's text, by `order`, then tool.
    provided: Vec<Provided>,
}

/// A provider's rows for one query.
#[derive(Clone, Debug, PartialEq)]
pub struct Provided {
    /// The tool's manifest id.
    pub tool: String,
    /// The label over its rows, which is no group of the omnibar's own.
    pub group: String,
    /// Where its group comes among the providers'.
    pub order: usize,
    /// The query these rows answer, trimmed.
    pub text: String,
    /// Made safe to show and cut to what the list keeps ([`provider::cleaned`]).
    pub rows: Vec<Found>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Shift {
    #[default]
    Up,
    /// Held on its own: Enter opens to the left.
    Held,
    /// Held for another key (a capital, Shift+Tab); nothing until let go.
    Used,
}

/// A key going down, as far as a held Shift is concerned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    /// Shift itself, or another modifier.
    Modifier,
    Enter,
    /// Up or Down: Shift changes nothing about them, so it can stay held
    /// while picking a row.
    Pick,
    /// Shift is this key's: a capital, Shift+Tab, a binding's chord.
    Other,
}

impl Omnibar {
    /// Shift already held belongs to whatever opened the sheet.
    pub fn open(&mut self, facts: Facts, mode: Mode, shift_held: bool) {
        self.facts = facts;
        self.shift = if shift_held { Shift::Used } else { Shift::Up };
        self.switch(mode);
    }

    /// Into `mode` with an empty field, keeping the facts. Rename starts
    /// with the current name, selected.
    pub fn switch(&mut self, mode: Mode) {
        self.renaming = self.facts.workspace;
        self.enter(mode);
    }

    fn enter(&mut self, mode: Mode) {
        self.mode = mode;
        self.field = Field::default();
        self.provided.clear();
        if mode == Mode::Rename {
            self.field.fill(self.facts.name(self.renaming));
        }
        self.edited();
    }

    /// A key event while the sheet is open: whether Shift is held after
    /// it, and the key if one went down. True when that changes the plan.
    pub fn shift_key(&mut self, held: bool, press: Option<Press>) -> bool {
        let was = self.side();
        let seen = self.shift != Shift::Up;
        self.shift = match (held, self.shift) {
            (false, _) => Shift::Up,
            (true, Shift::Up) => Shift::Held,
            (true, shift) => shift,
        };
        let spent = match press {
            None | Some(Press::Modifier) => false,
            // Shift first seen under a key was never on the map: an OSK's
            // latch comes with no key event of its own.
            Some(_) if !seen => true,
            Some(Press::Enter | Press::Pick) => false,
            Some(Press::Other) => true,
        };
        if spent && self.shift == Shift::Held {
            self.shift = Shift::Used;
        }
        self.side() != was
    }

    /// Where Enter opens a new window: left of yours while Shift is held
    /// for it, right otherwise and when there is no window to be left of.
    pub fn side(&self) -> Side {
        if self.shift == Shift::Held && self.has_windows_here() {
            Side::Left
        } else {
            Side::Right
        }
    }

    fn has_windows_here(&self) -> bool {
        let f = &self.facts;
        f.windows.iter().any(|w| w.workspace == f.workspace)
    }

    /// From the overview: renames the workspace of the window under the
    /// cursor. False anywhere else.
    pub fn rename_here(&mut self) -> bool {
        if self.mode != Mode::Overview {
            return false;
        }
        let Some(Target::Window(id)) = self.current().map(|r| r.target.clone()) else {
            return false;
        };
        let Some(ws) = self.facts.windows.iter().find(|w| w.id == id) else {
            return false;
        };
        self.renaming = ws.workspace;
        self.enter(Mode::Rename);
        true
    }

    /// The workspace rename names, as it was numbered when the sheet took
    /// its facts.
    pub fn renaming(&self) -> usize {
        self.renaming
    }

    /// Its id, which says where it is by Enter.
    pub fn renaming_row(&self) -> Option<u64> {
        self.facts.rows.get(self.renaming).copied()
    }

    /// The windows that were on it then: where it went, once it is gone.
    pub fn renaming_windows(&self) -> Vec<u64> {
        let on_it = |w: &&Window| w.workspace == self.renaming;
        self.facts
            .windows
            .iter()
            .filter(on_it)
            .map(|w| w.id)
            .collect()
    }

    /// The facts as rename sees them: on the workspace it names.
    fn rename_facts(&self) -> Facts {
        Facts {
            workspace: self.renaming,
            ..self.facts.clone()
        }
    }

    /// New notices arrived or went: the list follows, the cursor stays on
    /// its row while that row is there. A closed sheet only keeps them for
    /// the count: nothing under its cursor is seen.
    pub fn set_notices(&mut self, notices: Vec<Notice>, now: u64, open: bool) {
        self.facts.notices = notices;
        self.facts.now = now;
        if !open || self.mode != Mode::Notices {
            return;
        }
        let at = self.current().map(|r| r.target.clone());
        let top = self.top;
        self.rows = notices::rows(&self.facts, self.field.text());
        let i = at
            .and_then(|t| self.rows.iter().position(|r| r.target == t))
            .unwrap_or(self.cursor);
        self.top = top.min(self.rows.len().saturating_sub(1));
        self.settle(i);
    }

    /// The workspaces changed under the open sheet: the rows follow and the
    /// field stays. With `follow` the overview's cursor goes with the focus;
    /// otherwise it stays on its row. The notices stay [`Self::set_notices`]'s:
    /// the sheet knows of ones read that the store may not have heard of yet.
    pub fn set_facts(&mut self, facts: Facts, follow: bool) {
        let on = self.current().map(|r| r.target.clone());
        let picked = self.picked();
        let mine = (follow && self.mode == Mode::Overview)
            .then(|| facts.focused.map(Target::Window))
            .flatten();
        self.renaming = self.renamed_in(&facts);
        let notices = std::mem::take(&mut self.facts.notices);
        self.facts = Facts { notices, ..facts };
        self.rows = self.find();
        let at = |t: &Option<Target>| self.rows.iter().position(|r| Some(&r.target) == t.as_ref());
        let (followed, kept) = (at(&mine), at(&on));
        self.settle(followed.or(kept).unwrap_or(self.cursor));
        if followed.is_none() && kept.is_some() {
            // By the window: the order is by distance from the workspace.
            let windows = self.instances();
            self.instance = picked.and_then(|id| windows.iter().position(|w| w.id == id));
        }
    }

    fn picked(&self) -> Option<u64> {
        let windows = self.instances();
        self.instance.and_then(|i| windows.get(i)).map(|w| w.id)
    }

    /// Where the workspace rename names is in `facts`: by its id. Once that
    /// is gone, with its windows; one with none is the empty last one.
    fn renamed_in(&self, facts: &Facts) -> usize {
        let id = self.renaming_row();
        if let Some(i) = id.and_then(|id| facts.rows.iter().position(|&r| r == id)) {
            return i;
        }
        let was = self.renaming_windows();
        if was.is_empty() {
            return if facts.workspaces > self.facts.workspaces {
                self.renaming
            } else {
                facts.workspaces.saturating_sub(1)
            };
        }
        let mut now = facts
            .windows
            .iter()
            .filter(|w| was.contains(&w.id))
            .map(|w| w.workspace);
        if now.clone().any(|ws| ws == self.renaming) {
            self.renaming
        } else {
            now.next().unwrap_or(self.renaming)
        }
    }

    /// The notices the cursor landed on, to be marked read.
    pub fn take_seen(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.seen)
    }

    /// What an empty list says, and what the ledger says beside it.
    pub fn empty(&self) -> (&'static str, &'static str) {
        if self.mode == Mode::Notices && self.facts.notices.is_empty() {
            (
                "all clear",
                "New notices arrive as a banner, then wait here.",
            )
        } else {
            ("no match", "Nothing has those letters in that order.")
        }
    }

    /// Unread notices: the bar counts them.
    pub fn unread(&self) -> usize {
        self.facts.notices.iter().filter(|n| !n.read).count()
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn facts(&self) -> &Facts {
        &self.facts
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn selected(&self) -> usize {
        self.cursor.min(self.rows.len().saturating_sub(1))
    }

    /// The selected app's windows, nearest first: this workspace, then outward.
    fn instances(&self) -> Vec<&Window> {
        let Some(Target::App(id)) = self.current().map(|r| &r.target) else {
            return Vec::new();
        };
        let here = self.facts.workspace;
        let mut found: Vec<&Window> = self
            .facts
            .windows
            .iter()
            .filter(|w| &w.app_id == id)
            .collect();
        found.sort_by_key(|w| (w.workspace.abs_diff(here), w.workspace, w.column));
        found
    }

    /// What Enter will do on the selected row, as the ledger shows it.
    pub fn plan(&self) -> Option<Plan> {
        let r = self.current()?;
        let f = &self.facts;
        let side = self.side();
        if r.kind == Kind::Notice {
            let mut plan = notices::plan(f, &r.target)?;
            let n = self.group_ids().len();
            if n > 1 {
                let at = plan
                    .hints
                    .iter()
                    .position(|h| h.0 == "ctrl+d")
                    .map_or(0, |i| i + 1);
                let hint = ("ctrl+shift+d", format!("dismiss {}", plural(n, "notice")));
                plan.hints.insert(at, hint);
            }
            return Some(plan);
        }
        let mut plan = Plan {
            target: r.target.clone(),
            diagram: Some(diagram::diagram(f, &r.target, side)),
            note: None,
            hints: vec![("enter", r.verb.to_string())],
            text: None,
            thumb: None,
        };
        if let Target::Action(action) = &r.target {
            if *action != Action::CycleColumnWidth {
                plan.diagram = None;
            }
            if *action == Action::ClearNotices {
                plan.note = Some(Note {
                    text: format!(
                        "{} go, screenshots and copies too.",
                        plural(f.notices.len(), "notice")
                    ),
                    warn: false,
                });
            }
            if self.armed {
                plan.note = Some(Note {
                    text: format!("Enter again to {}.", r.name),
                    warn: true,
                });
                plan.hints[0].1 = "confirm".into();
            }
            plan.hints.push(("esc", "close".into()));
            return Some(plan);
        }
        if let Target::Provider { .. } = &r.target {
            plan.diagram = None;
            let found = self.found(&r.target);
            plan.note = found
                .and_then(|f| f.note.clone())
                .map(|text| Note { text, warn: false });
            if self.armed && found.is_some_and(|f| f.confirm) {
                plan.note = Some(Note {
                    text: format!("Enter again to {}.", r.verb),
                    warn: true,
                });
                plan.hints[0].1 = "confirm".into();
            }
            plan.hints.push(("esc", "close".into()));
            return Some(plan);
        }
        if let Target::Rename(to) = &r.target {
            let f = &self.rename_facts();
            plan.diagram = Some(diagram::diagram(f, &r.target, side));
            let note = rename_note(f, to);
            if note.warn {
                plan.hints.clear();
            }
            plan.note = Some(note);
            plan.hints
                .push(("esc", format!("keep {}", f.label(f.workspace))));
            return Some(plan);
        }
        if let Target::Attach(id) = &r.target {
            let note = attach_note(f, id);
            if note.warn {
                plan.hints.clear();
            }
            plan.note = Some(note);
            plan.hints.push(("esc", "close".into()));
            return Some(plan);
        }
        if let Target::NewSession(key) | Target::AddHost(key) = &r.target {
            let note = host_note(f, &r.target);
            if note.warn {
                plan.hints.clear();
            }
            plan.note = Some(note);
            let added = |h: &&Host| &h.key == key && h.source == HostSource::Listed(None);
            if matches!(r.target, Target::NewSession(_)) && f.hosts.iter().any(|h| added(&h)) {
                plan.hints.push(("ctrl+d", "forget".into()));
            }
            plan.hints.push(("esc", "close".into()));
            return Some(plan);
        }
        if let (Target::End, Some(s)) = (&r.target, f.session()) {
            plan.note = Some(end_note(s, self.armed));
            if self.armed {
                plan.hints[0].1 = format!("end {} for everyone", s.name);
            }
            plan.hints.push(("esc", format!("keep {}", s.name)));
            return Some(plan);
        }
        if r.target == Target::Window(f.focused.unwrap_or(u64::MAX)) && self.mode == Mode::Overview
        {
            plan.hints[0].1 = "stay".into();
        }
        let windows = self.instances();
        if let Some(w) = self.instance.and_then(|i| windows.get(i)) {
            plan.target = Target::Window(w.id);
            plan.diagram = Some(diagram::diagram(f, &plan.target, side));
            plan.hints = vec![("enter", "focus".into())];
        }
        if matches!(plan.target, Target::App(_) | Target::Url(_)) && self.has_windows_here() {
            match side {
                Side::Left => plan.hints[0].1 = format!("{} left", r.verb),
                // Not while it is held for something else.
                Side::Right if self.shift == Shift::Up => {
                    plan.hints.push(("shift", "left".into()));
                }
                Side::Right => {}
            }
        }
        if !windows.is_empty() {
            let tab = if self.instance.is_some_and(|i| i + 1 >= windows.len()) {
                "a new one".to_string()
            } else if self.instance.is_some() {
                "next window".to_string()
            } else {
                plural(windows.len(), "window")
            };
            plan.hints.push(("tab", tab));
        }
        if self.mode == Mode::Overview && matches!(r.target, Target::Window(_)) {
            plan.hints.push(("ctrl+shift+j/k", "reorder".into()));
        }
        plan.hints.push(("esc", "close".into()));
        Some(plan)
    }

    /// What the provider said of the row `target` is.
    fn found(&self, target: &Target) -> Option<&Found> {
        let Target::Provider { tool, id } = target else {
            return None;
        };
        let provided = self.provided.iter().find(|p| &p.tool == tool)?;
        provided.rows.iter().find(|f| &f.id == id)
    }

    pub fn current(&self) -> Option<&Row> {
        self.rows.get(self.selected())
    }

    /// For each row, whether it is the first of its group.
    pub fn firsts(&self) -> impl Iterator<Item = bool> + '_ {
        let rows = &self.rows;
        (0..rows.len()).map(move |i| i == 0 || rows[i - 1].group != rows[i].group)
    }

    /// The rows on the sheet: as many as fit from the top one, which moves
    /// only as far as it must to keep the cursor in view.
    pub fn visible(&self) -> std::ops::Range<usize> {
        let mut end = self.top;
        while end < self.rows.len() && self.fits(self.top..end + 1) {
            end += 1;
        }
        self.top..end
    }

    /// Each row and each group break costs what it is tall on the sheet.
    fn fits(&self, rows: std::ops::Range<usize>) -> bool {
        let breaks = (rows.start + 1..rows.end)
            .filter(|&i| self.rows[i - 1].group != self.rows[i].group)
            .count();
        let Room { row, gap, all } = self.room;
        rows.len() as u32 * row + breaks as u32 * gap <= all
    }

    /// The sheet's list holds this much now; the cursor stays in view.
    pub fn set_room(&mut self, room: Room) {
        if self.room != room {
            self.room = room;
            self.frame();
        }
    }

    /// The focused workspace, counted from 1, and how many there are.
    pub fn session(&self) -> (usize, usize) {
        (self.facts.workspace + 1, self.facts.workspaces.max(1))
    }

    /// The field changed: search again from the top. An empty overview
    /// starts on your window, and notices on the newest.
    pub fn edited(&mut self) {
        let text = self.asking().map(str::to_owned);
        self.provided
            .retain(|p| Some(p.text.as_str()) == text.as_deref());
        self.rows = self.find();
        self.top = 0;
        self.armed = false;
        let mine = self.facts.focused.map(Target::Window);
        let start = match self.mode {
            Mode::Overview if self.field.text().is_empty() => self
                .rows
                .iter()
                .position(|r| Some(&r.target) == mine.as_ref())
                .unwrap_or(0),
            _ => 0,
        };
        self.settle(start);
    }

    fn find(&self) -> Vec<Row> {
        match self.mode {
            Mode::Launch => {
                let mut rows = search(&self.facts, self.field.text());
                rows.extend(provider::rows(&self.provided, self.field.text()));
                rows
            }
            Mode::Overview => overview(&self.facts, self.field.text()),
            Mode::Rename => names(
                &self.rename_facts(),
                self.field.text(),
                self.field.is_selected(),
            ),
            Mode::Notices => notices::rows(&self.facts, self.field.text()),
            Mode::Attach => sessions(&self.facts, self.field.text()),
            Mode::Hosts => hosts(&self.facts, self.field.text()),
        }
    }

    /// Opens on the notice a banner showed.
    pub fn show_notice(&mut self, id: u32) {
        if let Some(i) = self
            .rows
            .iter()
            .position(|r| matches!(r.target, Target::Notice { id: n, .. } if n == id))
        {
            self.select(i);
        }
    }

    /// The Rex sessions arrive after the sheet opens, and again when a
    /// search finishes. The rows follow; the cursor stays on what it was on,
    /// wherever that row went, with the window Tab picked.
    pub fn set_sessions(&mut self, sessions: Vec<Session>) {
        self.refind(|f| f.sessions = sessions);
    }

    /// What to ask providers now: Launch mode's text, trimmed, when there is any.
    pub fn asking(&self) -> Option<&str> {
        let text = self.field.text().trim();
        (self.mode == Mode::Launch && !text.is_empty()).then_some(text)
    }

    /// A provider's rows arrived. Ones that answer another text than the
    /// field's are for nothing and dropped. As [`Self::set_sessions`]: the
    /// rows follow, and the cursor stays on the row it was on, with the window
    /// Tab picked and an Enter already pressed once.
    pub fn set_provided(&mut self, provided: Provided) {
        if self.asking() != Some(provided.text.as_str()) {
            return;
        }
        self.provided.retain(|p| p.tool != provided.tool);
        self.provided.push(provided);
        self.provided
            .sort_by(|a, b| (a.order, &a.tool).cmp(&(b.order, &b.tool)));
        self.refind(|_| {});
    }

    /// The Rex servers, as [`Self::set_sessions`] takes the sessions.
    pub fn set_hosts(&mut self, hosts: Vec<Host>) {
        self.refind(|f| f.hosts = hosts);
    }

    /// The host added as `key`: the field empties and the cursor goes to it.
    pub fn added(&mut self, key: &str) {
        self.field = Field::default();
        self.edited();
        let to = Target::NewSession(key.to_owned());
        if let Some(i) = self.rows.iter().position(|r| r.target == to) {
            self.select(i);
        }
    }

    fn refind(&mut self, change: impl FnOnce(&mut Facts)) {
        let on = self.current().map(|r| r.target.clone());
        let (instance, armed) = (self.instance, self.armed);
        change(&mut self.facts);
        self.rows = self.find();
        let kept = self
            .rows
            .iter()
            .position(|r| Some(&r.target) == on.as_ref());
        self.settle(kept.unwrap_or(self.cursor));
        if kept.is_some() {
            (self.instance, self.armed) = (instance, armed);
        }
    }

    /// The app row `i` opens, which a finger held there lifts onto Home.
    pub fn app_at(&self, i: usize) -> Option<&str> {
        match &self.rows.get(i)?.target {
            Target::App(id) => Some(id),
            _ => None,
        }
    }

    /// A tap picks its row before it enters it. A header is no row to
    /// pick: false, and the cursor stays where it was.
    pub fn select(&mut self, i: usize) -> bool {
        let at = i.min(self.rows.len().saturating_sub(1));
        if self.rows.get(at).is_some_and(|r| r.kind == Kind::Header) {
            return false;
        }
        self.put(at);
        true
    }

    fn rests(&self, i: usize) -> bool {
        self.rows.get(i).is_some_and(|r| r.kind != Kind::Header)
    }

    /// Row `i`, or past a header to the nearest row below it, else above.
    fn settle(&mut self, i: usize) {
        let n = self.rows.len();
        let at = i.min(n.saturating_sub(1));
        let to = (at..n).chain((0..at).rev()).find(|&j| self.rests(j));
        self.put(to.unwrap_or(at));
    }

    /// One row up or down, over the headers; it stays when there is none.
    fn step(&mut self, down: bool) {
        let from = self.selected();
        let to = if down {
            (from + 1..self.rows.len()).find(|&j| self.rests(j))
        } else {
            (0..from).rev().find(|&j| self.rests(j))
        };
        self.put(to.unwrap_or(from));
    }

    fn put(&mut self, at: usize) {
        // The second tap on an armed row confirms.
        self.armed &= at == self.cursor;
        self.cursor = at;
        self.instance = None;
        self.landed();
        self.frame();
    }

    /// Moves the top row only as far as keeps the cursor, and a header
    /// right above it, on the sheet.
    fn frame(&mut self) {
        let at = self.cursor;
        let head = match at.checked_sub(1) {
            Some(above) if !self.rests(above) => above,
            _ => at,
        };
        self.top = self.top.min(head);
        while !self.fits(self.top..at + 1) {
            self.top += 1;
        }
    }

    /// The cursor is on a notice: that's it read.
    fn landed(&mut self) {
        let Some(r) = self.rows.get_mut(self.cursor) else {
            return;
        };
        let Target::Notice { id, .. } = r.target else {
            return;
        };
        if !r.unread {
            return;
        }
        r.unread = false;
        self.seen.push(id);
        if let Some(n) = self.facts.notices.iter_mut().find(|n| n.id == id) {
            n.read = true;
        }
    }

    pub fn key(&mut self, key: Key) -> Option<Outcome> {
        let kind = self.current().map(|r| r.kind);
        let is_app = kind == Some(Kind::App);
        let key = match key {
            Key::AltEnter if kind != Some(Kind::Notice) => Key::Enter,
            key => key,
        };
        match key {
            Key::Up => self.step(false),
            Key::Down => self.step(true),
            Key::Tab if is_app => self.step_instance(1),
            Key::BackTab if is_app => self.step_instance(-1),
            Key::Tab => self.step(true),
            Key::BackTab => self.step(false),
            Key::Escape => return Some(Outcome::Close),
            Key::Dismiss => return self.dismiss(false),
            Key::DismissGroup => return self.dismiss(true),
            Key::MoveDown | Key::MoveUp if self.mode != Mode::Overview => return None,
            Key::MoveDown | Key::MoveUp => {
                let Target::Window(window) = self.current()?.target else {
                    return None;
                };
                let dy = if key == Key::MoveDown { 1 } else { -1 };
                return Some(Outcome::Move { window, dy });
            }
            Key::AltEnter => {
                let Some(Target::Notice { id, .. }) = self.current().map(|r| r.target.clone())
                else {
                    return None;
                };
                let n = self.facts.notices.iter().find(|n| n.id == id)?;
                if notices::alt_label(n).is_some() {
                    return Some(Outcome::Run(Target::Notice { id, alt: true }));
                }
            }
            Key::Enter if kind == Some(Kind::Notice) => {
                let Target::Notice { id, .. } = self.current()?.target else {
                    return None;
                };
                let n = self.facts.notices.iter().find(|n| n.id == id)?;
                if notices::enters(n) {
                    return Some(Outcome::Run(Target::Notice { id, alt: false }));
                }
            }
            Key::Enter => match self.plan()? {
                Plan {
                    target: Target::Action(a),
                    ..
                } if a.confirms() && !self.armed => self.armed = true,
                Plan {
                    target: target @ Target::Action(_),
                    ..
                } => return Some(Outcome::Run(target)),
                Plan {
                    target: ref target @ Target::Provider { .. },
                    ..
                } if self.found(target).is_some_and(|f| f.confirm) && !self.armed => {
                    self.armed = true
                }
                Plan {
                    target: target @ Target::Provider { .. },
                    ..
                } => return Some(Outcome::Run(target)),
                Plan {
                    note: Some(Note { warn: true, .. }),
                    ..
                } => {}
                Plan {
                    target: Target::End,
                    ..
                } if !self.armed => self.armed = true,
                Plan {
                    target: Target::Mode(m),
                    ..
                } => self.switch(m),
                plan => return Some(Outcome::Run(plan.target)),
            },
        }
        None
    }

    /// The notices of the selected one's group, as the list shows them.
    fn group_ids(&self) -> Vec<u32> {
        let Some(on) = self.current().filter(|r| r.kind == Kind::Notice) else {
            return Vec::new();
        };
        self.rows
            .iter()
            .filter(|r| r.group == on.group)
            .filter_map(|r| match r.target {
                Target::Notice { id, .. } => Some(id),
                _ => None,
            })
            .collect()
    }

    /// The notice under the cursor goes, or with `group` all its group;
    /// the cursor takes the next one, or the one before when there is none.
    fn dismiss(&mut self, group: bool) -> Option<Outcome> {
        if let Target::NewSession(key) = &self.current()?.target {
            let added = |h: &Host| &h.key == key && h.source == HostSource::Listed(None);
            return match self.facts.hosts.iter().any(added) {
                true => Some(Outcome::Run(Target::ForgetHost(key.clone()))),
                false => None,
            };
        }
        let Target::Notice { id, .. } = self.current()?.target else {
            return None;
        };
        let (ids, at) = if group {
            let on = &self.rows[self.cursor].group;
            let head = self.rows.iter().position(|r| &r.group == on);
            (self.group_ids(), head.unwrap_or(self.cursor))
        } else {
            (vec![id], self.cursor)
        };
        self.facts.notices.retain(|n| !ids.contains(&n.id));
        self.rows = notices::rows(&self.facts, self.field.text());
        self.settle(at);
        Some(Outcome::Dismiss(ids))
    }

    /// Through the app's windows and back round to a new one.
    fn step_instance(&mut self, by: isize) {
        let n = self.instances().len();
        if n == 0 {
            return;
        }
        let slots = n as isize + 1;
        let at = self.instance.map_or(0, |i| i as isize + 1);
        let next = (at + by).rem_euclid(slots);
        self.instance = (next > 0).then(|| next as usize - 1);
    }
}

/// Grouped by kind, groups in the order of their best row, so the top hit
/// always comes first.
pub fn search(facts: &Facts, query: &str) -> Vec<Row> {
    let q = query.trim().to_lowercase();
    let all = everything(facts);
    if q.is_empty() {
        let mut apps: Vec<Row> = all.into_iter().filter(|r| r.kind == Kind::App).collect();
        best_first(&mut apps);
        apps.truncate(RECENT);
        for r in &mut apps {
            r.group = RECENT_LABEL.into();
        }
        return apps;
    }
    let mut found: Vec<Row> = all
        .into_iter()
        .filter_map(|mut r| {
            let m = match &r.target {
                Target::Attach(id) => {
                    let s = facts.sessions.iter().find(|s| &s.id == id)?;
                    session_match(&q, s)?
                }
                _ => sc_catalog::scored(&q, &r.name, r.score)?,
            };
            r.score = m.score;
            r.hits = m.hits;
            Some(r)
        })
        .collect();
    best_first(&mut found);
    found.truncate(ROWS);
    if let Some(url) = as_url(query) {
        found.truncate(ROWS - 1);
        found.insert(
            0,
            row(
                Kind::Url,
                &url,
                "in a new browser window",
                "open",
                Target::Url(url.clone()),
                0.0,
            ),
        );
    }
    grouped(found)
}

/// The address `query` names, when it looks like one: a web URL, or a
/// host with a dot and a name after it, or localhost or an IP address, with
/// any port and path.
pub fn as_url(query: &str) -> Option<String> {
    let q = query.trim();
    if q.is_empty() || q.contains(char::is_whitespace) {
        return None;
    }
    if let Some((scheme, rest)) = q.split_once("://") {
        let web = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
        return (web && !rest.is_empty()).then(|| q.to_string());
    }
    let end = q.find(['/', '?', '#']).unwrap_or(q.len());
    let host = &q[..end];
    let host = match host.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => host,
        Some(_) => return None,
        None => host,
    };
    if host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::Ipv4Addr>().is_ok() {
        return Some(format!("http://{q}"));
    }
    let labels: Vec<&str> = host.split('.').collect();
    let named = labels.len() > 1
        && labels
            .iter()
            .all(|l| !l.is_empty() && l.chars().all(|c| c.is_alphanumeric() || c == '-'))
        && labels
            .last()
            .is_some_and(|tld| tld.chars().count() >= 2 && tld.chars().all(char::is_alphabetic));
    named.then(|| format!("https://{q}"))
}

/// Each group together, in the order of its first row.
fn grouped(rows: Vec<Row>) -> Vec<Row> {
    let mut order: Vec<String> = Vec::new();
    for r in &rows {
        if !order.contains(&r.group) {
            order.push(r.group.clone());
        }
    }
    order
        .iter()
        .flat_map(|g| rows.iter().filter(move |r| &r.group == g).cloned())
        .collect()
}

fn best_first(rows: &mut [Row]) {
    rows.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.name.cmp(&b.name))
    });
}

fn everything(f: &Facts) -> Vec<Row> {
    let mut rows = Vec::new();
    for a in &f.apps {
        let open = f.windows.iter().filter(|w| w.app_id == a.id).count();
        let meta = if open == 0 {
            String::new()
        } else {
            plural(open, "window")
        };
        rows.push(row(
            Kind::App,
            &a.name,
            &meta,
            "open",
            Target::App(a.id.clone()),
            a.frecency,
        ));
    }
    for w in &f.windows {
        let meta = format!("on {}", f.label(w.workspace));
        rows.push(row(
            Kind::Window,
            &w.title,
            &meta,
            "focus",
            Target::Window(w.id),
            0.0,
        ));
    }
    for ws in 0..f.workspaces {
        let n = f.windows.iter().filter(|w| w.workspace == ws).count();
        let name = match f.name(ws) {
            "" => format!("workspace {}", ws + 1),
            name => name.to_string(),
        };
        let mut meta = plural(n, "window");
        if f.is_locked(ws) {
            meta.push_str(" · locked");
        }
        rows.push(row(
            Kind::Workspace,
            &name,
            &meta,
            "go to",
            Target::Workspace(ws),
            0.0,
        ));
    }
    for s in f.sessions.iter().filter(|s| !s.attached) {
        rows.push(row(
            Kind::Session,
            &s.name,
            &format!("on {} · {}", s.machine(), plural(s.blocks, "block")),
            "attach",
            Target::Attach(s.id.clone()),
            0.0,
        ));
    }
    for h in f.hosts.iter().filter(|h| h.reach == Reach::Answering) {
        rows.push(row(
            Kind::Host,
            &format!("new session on {}", h.machine()),
            "",
            "start",
            Target::NewSession(h.key.clone()),
            0.0,
        ));
    }
    rows.push(row(
        Kind::Mode,
        "overview",
        "",
        "switch to",
        Target::Mode(Mode::Overview),
        0.0,
    ));
    rows.push(row(
        Kind::Mode,
        "new session",
        "on a Rex server",
        "switch to",
        Target::Mode(Mode::Hosts),
        0.0,
    ));
    rows.push(row(
        Kind::Mode,
        "rename workspace",
        "",
        "switch to",
        Target::Mode(Mode::Rename),
        0.0,
    ));
    if f.sessions.iter().any(|s| !s.attached) {
        rows.push(row(
            Kind::Mode,
            "attach session",
            "",
            "switch to",
            Target::Mode(Mode::Attach),
            0.0,
        ));
    }
    if let Some(s) = f.session() {
        if s.host != "here" {
            rows.push(row(
                Kind::Action,
                "detach session",
                &format!("{} keeps running on {}", s.name, s.machine()),
                "run",
                Target::Detach,
                0.0,
            ));
        }
        rows.push(row(
            Kind::Action,
            "end session",
            &format!("closes {} for every client", s.name),
            "end",
            Target::End,
            0.0,
        ));
    }
    for a in sc_config::ACTIONS {
        // Nothing to clear.
        if a.label.is_empty() || (a.action == Action::ClearNotices && f.notices.is_empty()) {
            continue;
        }
        let keys = f.keys.iter().find(|(bound, _)| *bound == a.action);
        let label = match a.action {
            Action::WorkspaceLock if f.is_locked(f.workspace) => "unlock workspace",
            _ => a.label,
        };
        rows.push(row(
            Kind::Action,
            label,
            keys.map_or("", |(_, keys)| keys),
            if a.action == Action::ClearNotices {
                "clear"
            } else {
                "run"
            },
            Target::Action(a.action.clone()),
            0.0,
        ));
    }
    for (id, name) in &f.drawers {
        let action = Action::Drawer(id.clone());
        let keys = f.keys.iter().find(|(bound, _)| *bound == action);
        let keys = keys.map_or("", |(_, keys)| keys);
        rows.push(row(
            Kind::Action,
            name,
            keys,
            "run",
            Target::Action(action),
            0.0,
        ));
    }
    rows
}

pub fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// Every window, a group per workspace, in the stack's order. A query keeps
/// a whole workspace when it matches the workspace's name, and otherwise the
/// windows whose title or app matches.
pub fn overview(f: &Facts, query: &str) -> Vec<Row> {
    let q = query.trim().to_lowercase();
    let mut windows: Vec<&Window> = f.windows.iter().collect();
    windows.sort_by_key(|w| (w.workspace, w.column));
    windows
        .into_iter()
        .filter_map(|w| {
            let label = f.label(w.workspace);
            let mut r = row(
                Kind::Window,
                &w.title,
                &fraction(w.width),
                "go to",
                Target::Window(w.id),
                0.0,
            );
            r.group = label.clone();
            if q.is_empty() || sc_catalog::scored(&q, &label, 0.0).is_some() {
                return Some(r);
            }
            if let Some(m) = sc_catalog::scored(&q, &w.title, 0.0) {
                r.hits = m.hits;
                return Some(r);
            }
            let app = f.apps.iter().find(|a| a.id == w.app_id)?;
            sc_catalog::scored(&q, &app.name, 0.0).map(|_| r)
        })
        .collect()
}

/// The sessions with no windows here, a group per machine. With none, one
/// row that says so.
pub fn sessions(f: &Facts, query: &str) -> Vec<Row> {
    let q = query.trim().to_lowercase();
    let mut rows: Vec<Row> = f
        .sessions
        .iter()
        .filter(|s| !s.attached)
        .filter_map(|s| {
            let mut r = row(
                Kind::Session,
                &s.name,
                &plural(s.blocks, "block"),
                "attach",
                Target::Attach(s.id.clone()),
                0.0,
            );
            r.group = s.host.clone();
            if !q.is_empty() {
                r.hits = session_match(&q, s)?.hits;
            }
            Some(r)
        })
        .collect();
    let mut groups: Vec<String> = rows.iter().map(|r| r.group.clone()).collect();
    groups.dedup();
    for group in groups {
        let host = f.hosts.iter().find(|h| h.label == group);
        let Some(h) = host.filter(|h| h.reach == Reach::Answering) else {
            continue;
        };
        let last = rows
            .iter()
            .rposition(|r| r.group == group)
            .map_or(0, |i| i + 1);
        let mut r = row(
            Kind::Host,
            "new session",
            "",
            "start",
            Target::NewSession(h.key.clone()),
            0.0,
        );
        r.group = group;
        rows.insert(last, r);
    }
    if rows.is_empty() {
        rows.push(row(
            Kind::Session,
            "nothing",
            "",
            "attach",
            Target::Attach(String::new()),
            0.0,
        ));
    }
    rows
}

/// By name, or by machine then name; the hits are only those in the name.
fn session_match(q: &str, s: &Session) -> Option<sc_catalog::Match> {
    let by_name = sc_catalog::scored(q, &s.name, 0.0);
    let machine = s.machine();
    let both = format!("{machine} {}", s.name);
    let by_both = sc_catalog::scored(q, &both, 0.0).map(|mut m| {
        let skip = machine.chars().count() + 1;
        m.hits = m
            .hits
            .iter()
            .filter(|&&h| h >= skip)
            .map(|h| h - skip)
            .collect();
        m
    });
    match (by_name, by_both) {
        (Some(a), Some(b)) if b.score > a.score => Some(b),
        (Some(a), _) => Some(a),
        (None, b) => b,
    }
}

/// Every Rex server known, to start a session on, then what you typed as
/// a server to add, unless it names one known or only filters them.
pub fn hosts(f: &Facts, query: &str) -> Vec<Row> {
    let typed = query.trim();
    let q = typed.to_lowercase();
    let mut rows: Vec<Row> = f
        .hosts
        .iter()
        .filter_map(|h| {
            let mut r = row(
                Kind::Host,
                h.machine(),
                &h.meta(),
                "start",
                Target::NewSession(h.key.clone()),
                0.0,
            );
            if !q.is_empty() {
                let m = sc_catalog::scored(&q, &r.name, 0.0)?;
                (r.score, r.hits) = (m.score, m.hits);
            }
            Some(r)
        })
        .collect();
    if !q.is_empty() {
        best_first(&mut rows);
    }
    let known = f.hosts.iter().any(|h| h.is(typed));
    let address = sc_rex::probe::configured(typed).is_some();
    if !typed.is_empty() && !known && (address || rows.is_empty()) {
        let mut r = row(
            Kind::Host,
            &format!("add {typed}"),
            "",
            "add",
            Target::AddHost(typed.to_owned()),
            0.0,
        );
        r.group = "new host".into();
        rows.push(r);
    }
    rows
}

/// Under a host to start a session on, or one to add.
fn host_note(f: &Facts, target: &Target) -> Note {
    let note = |text: String, warn| Note { text, warn };
    if let Target::AddHost(entry) = target {
        return match sc_rex::probe::configured(entry) {
            Some(_) => note(format!("Adds {entry} to this machine's Rex hosts."), false),
            None => note(
                "Not a Rex server's address: NAME, NAME:PORT or https://NAME:PORT.".into(),
                true,
            ),
        };
    }
    let Target::NewSession(key) = target else {
        return note(String::new(), false);
    };
    let Some(h) = f.hosts.iter().find(|h| &h.key == key) else {
        return note("That server is gone.".into(), true);
    };
    let m = h.machine();
    match &h.reach {
        Reach::Answering => {
            let named = match f.name(f.workspace) {
                "" => String::new(),
                name => format!(", named {name}"),
            };
            note(
                format!("Starts a session on {m} with one shell{named}."),
                false,
            )
        }
        Reach::Asking => note(format!("Asking {m}…"), true),
        Reach::Silent => note(format!("{m} is not answering."), true),
        Reach::NoServer => note(format!("No Rex server answers on {m}."), true),
        Reach::Refused(why) => note(format!("{m} does not let springchick in: {why}"), true),
    }
}

fn end_note(s: &Session, armed: bool) -> Note {
    let (name, on) = (&s.name, s.machine());
    let text = if armed {
        format!("Enter again ends {name} on {on}. Rex holds it a minute.")
    } else {
        format!("Ends {name} on {on} for every client. Asks once more.")
    };
    Note { text, warn: false }
}

fn attach_note(f: &Facts, id: &str) -> Note {
    match f.sessions.iter().find(|s| s.id == id) {
        Some(s) => Note {
            text: format!(
                "Running on {} with no client here. Attaching puts it at the bottom of your stack.",
                s.machine()
            ),
            warn: false,
        },
        None => Note {
            text: "No session is waiting to be attached.".to_string(),
            warn: true,
        },
    }
}

/// What to call the focused workspace: what you typed, then the apps in it
/// and names used before, then no name. While the field still holds the
/// current name, every suggestion shows.
pub fn names(f: &Facts, text: &str, untouched: bool) -> Vec<Row> {
    let typed = text.trim();
    let named = |group: &str, name: &str, meta: &str| {
        let mut r = row(
            Kind::Name,
            name,
            meta,
            "rename",
            Target::Rename(name.to_string()),
            0.0,
        );
        r.group = group.into();
        r
    };
    let mut rows = Vec::new();
    if !typed.is_empty() {
        rows.push(named("typed", typed, "as typed"));
    }
    let mut windows: Vec<&Window> = f
        .windows
        .iter()
        .filter(|w| w.workspace == f.workspace)
        .collect();
    windows.sort_by_key(|w| w.column);
    let apps = windows.iter().map(|w| {
        f.apps
            .iter()
            .find(|a| a.id == w.app_id)
            .map_or(w.title.as_str(), |a| a.name.as_str())
    });
    let mut seen = vec![typed.to_lowercase()];
    let mut pool = Vec::new();
    for (group, meta, name) in apps
        .map(|n| ("windows", "from window", n))
        .chain(f.used.iter().map(|n| ("recent", "used before", n.as_str())))
    {
        let key = name.to_lowercase();
        if !seen.contains(&key) {
            seen.push(key);
            pool.push(named(group, name, meta));
        }
    }
    let q = typed.to_lowercase();
    if !untouched && !q.is_empty() {
        pool.retain_mut(|r| match sc_catalog::scored(&q, &r.name, 0.0) {
            Some(m) => {
                r.hits = m.hits;
                r.score = m.score;
                true
            }
            None => false,
        });
        best_first(&mut pool);
    }
    pool.truncate(ROWS - 2);
    rows.extend(grouped(pool));
    if !f.name(f.workspace).is_empty() {
        let shows = format!("shows {}", f.workspace + 1);
        let mut r = named("clear", "no name", &shows);
        r.target = Target::Rename(String::new());
        rows.push(r);
    }
    rows
}

fn rename_note(f: &Facts, to: &str) -> Note {
    let ws = f.workspace;
    let (text, warn) = if let Some(other) = f.named(to) {
        (
            format!(
                "{to} already names workspace {}. Pick another name.",
                other + 1
            ),
            true,
        )
    } else if to == f.name(ws) {
        ("No change.".to_string(), false)
    } else if to.is_empty() {
        (
            format!("Workspace {} goes back to its number.", ws + 1),
            false,
        )
    } else {
        (
            "The name lasts while the workspace has windows, and goes with the last one."
                .to_string(),
            false,
        )
    };
    Note { text, warn }
}

fn row(kind: Kind, name: &str, meta: &str, verb: &'static str, target: Target, score: f64) -> Row {
    Row {
        kind,
        group: kind.group().into(),
        name: name.to_string(),
        meta: meta.to_string(),
        hits: Vec::new(),
        verb: Cow::Borrowed(verb),
        target,
        unread: false,
        score,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bar_at_rest_steps_through_three_modes_and_stops_at_the_ends() {
        assert_eq!(Mode::Launch.step(1), Mode::Overview);
        assert_eq!(Mode::Overview.step(1), Mode::Notices);
        assert_eq!(Mode::Notices.step(1), Mode::Notices);
        assert_eq!(Mode::Notices.step(-1), Mode::Overview);
        assert_eq!(Mode::Launch.step(-1), Mode::Launch);
        assert_eq!(Mode::Rename.step(1), Mode::Overview);
    }

    #[test]
    fn an_installed_tool_s_drawer_is_a_row_that_runs_its_action() {
        let mut f = facts();
        f.drawers = vec![("org.example.tailscale".into(), "tailscale".into())];
        let action = Action::Drawer("org.example.tailscale".into());
        f.keys.push((action.clone(), "Super+t".into()));
        let rows = search(&f, "tailsc");
        let row = rows.iter().find(|r| r.name == "tailscale").unwrap();
        assert_eq!(row.target, Target::Action(action));
        assert_eq!(row.meta, "Super+t");
        // And the one built in is a row of its own.
        let rows = search(&f, "wi-fi");
        assert!(rows
            .iter()
            .any(|r| r.target == Target::Action(Action::Wifi)));
    }

    fn facts() -> Facts {
        let app = |id: &str, name: &str, frecency| App {
            id: id.into(),
            name: name.into(),
            frecency,
        };
        let win = |id, title: &str, app_id: &str, workspace, column| Window {
            id,
            title: title.into(),
            app_id: app_id.into(),
            workspace,
            column,
            width: 0.5,
        };
        Facts {
            apps: vec![
                app("com.mitchellh.ghostty", "Ghostty", 25.0),
                app("librewolf", "LibreWolf", 21.0),
                app("org.telegram.desktop", "Telegram", 8.0),
                app("firefox", "Firefox", 4.0),
                app("yazi", "Yazi", 0.0),
            ],
            windows: vec![
                win(1, "browser", "librewolf", 0, 0),
                win(2, "notes", "helix", 0, 1),
                win(3, "chat", "org.telegram.desktop", 2, 0),
            ],
            workspaces: 3,
            workspace: 0,
            focused: Some(1),
            row_focus: vec![0, 0, 0],
            new_width: 0.5,
            next_width: Some(2.0 / 3.0),
            names: Vec::new(),
            locked: Vec::new(),
            rows: Vec::new(),
            used: Vec::new(),
            notices: Vec::new(),
            now: 0,
            sessions: Vec::new(),
            hosts: Vec::new(),
            keys: vec![(Action::Lock, "Super+l".into())],
            drawers: Vec::new(),
        }
    }

    fn named() -> Facts {
        Facts {
            names: vec!["web".into(), String::new(), "chat".into()],
            used: vec!["mail".into(), "web".into()],
            ..facts()
        }
    }

    /// Workspaces of LibreWolf windows, an empty last one, and the one in view.
    fn stacked(rows: &[&[u64]], workspace: usize) -> Facts {
        let mut f = facts();
        f.windows.clear();
        for (workspace, ids) in rows.iter().enumerate() {
            for (column, &id) in ids.iter().enumerate() {
                f.windows.push(Window {
                    id,
                    title: format!("tab {id}"),
                    app_id: "librewolf".into(),
                    workspace,
                    column,
                    width: 0.5,
                });
            }
        }
        f.workspaces = rows.len() + 1;
        f.workspace = workspace;
        f.focused = rows.get(workspace).and_then(|ids| ids.first().copied());
        f.row_focus = vec![0; f.workspaces];
        f
    }

    fn looks(cells: &[Cell]) -> Vec<(&str, Look)> {
        cells.iter().map(|c| (c.title.as_str(), c.look)).collect()
    }

    #[test]
    fn opening_an_app_draws_its_new_column_right_of_yours() {
        let Diagram::Strip {
            workspace, cells, ..
        } = diagram::diagram(&facts(), &Target::App("yazi".into()), Side::Right)
        else {
            panic!("not a strip");
        };
        assert_eq!(workspace, 0);
        assert_eq!(
            looks(&cells),
            [
                ("LibreWolf", Look::Plain),
                ("Yazi", Look::New),
                ("notes", Look::Plain)
            ]
        );
    }

    #[test]
    fn holding_shift_opens_the_new_column_left_of_yours() {
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Launch, false);
        o.field.insert("yazi");
        o.edited();
        assert!(o.plan().unwrap().hints.contains(&("shift", "left".into())));
        assert!(o.shift_key(true, Some(Press::Modifier)));
        assert!(
            !o.shift_key(true, Some(Press::Pick)),
            "picking a row keeps it"
        );
        assert!(!o.shift_key(true, Some(Press::Enter)));
        let plan = o.plan().unwrap();
        let Some(Diagram::Strip { cells, .. }) = plan.diagram else {
            panic!("not a strip");
        };
        assert_eq!(
            looks(&cells),
            [
                ("Yazi", Look::New),
                ("LibreWolf", Look::Plain),
                ("notes", Look::Plain)
            ]
        );
        assert_eq!(plan.hints[0], ("enter", "open left".into()));
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Run(Target::App("yazi".into())))
        );
        assert_eq!(o.side(), Side::Left);
        assert!(o.shift_key(false, None));
        assert_eq!(o.side(), Side::Right);
    }

    #[test]
    fn shift_spent_on_another_key_does_not_open_left() {
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Launch, false);
        o.field.insert("yazi");
        o.edited();
        o.shift_key(true, Some(Press::Modifier));
        assert!(o.shift_key(true, Some(Press::Other)));
        assert!(!o.shift_key(true, Some(Press::Enter)), "the same hold");
        assert_eq!(o.side(), Side::Right);
        let hints = o.plan().unwrap().hints;
        assert_eq!(hints[0], ("enter", "open".into()));
        assert!(!hints.iter().any(|h| h.0 == "shift"), "it is held already");
        o.shift_key(false, None);
        assert!(o.shift_key(true, Some(Press::Modifier)), "held again");
        assert_eq!(o.side(), Side::Left);
    }

    #[test]
    fn shift_that_arrives_with_a_key_was_never_asked_for() {
        for press in [Press::Enter, Press::Pick, Press::Other] {
            let mut o = Omnibar::default();
            o.open(facts(), Mode::Launch, false);
            assert!(!o.shift_key(true, Some(press)), "{press:?}");
            assert!(!o.shift_key(true, Some(Press::Enter)), "{press:?}");
            assert_eq!(o.side(), Side::Right, "{press:?}");
        }
    }

    #[test]
    fn shift_held_when_the_sheet_opens_is_not_for_it() {
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Launch, true);
        assert!(!o.shift_key(true, Some(Press::Enter)));
        assert_eq!(o.side(), Side::Right);
        o.shift_key(false, None);
        o.shift_key(true, Some(Press::Modifier));
        assert_eq!(o.side(), Side::Left);
        o.open(facts(), Mode::Launch, false);
        assert_eq!(o.side(), Side::Right, "not kept from the last time");
    }

    #[test]
    fn nothing_opens_left_on_an_empty_workspace() {
        let mut f = facts();
        f.workspace = 1;
        f.focused = None;
        let mut o = Omnibar::default();
        o.open(f, Mode::Launch, false);
        o.field.insert("yazi");
        o.edited();
        assert!(!o.shift_key(true, Some(Press::Modifier)));
        assert_eq!(o.side(), Side::Right);
        let hints = o.plan().unwrap().hints;
        assert_eq!(hints[0], ("enter", "open".into()));
        assert!(!hints.iter().any(|h| h.0 == "shift"));
    }

    #[test]
    fn an_empty_workspace_gets_the_new_column_alone() {
        let mut f = facts();
        f.workspace = 1;
        f.focused = None;
        let Diagram::Strip { cells, .. } =
            diagram::diagram(&f, &Target::App("yazi".into()), Side::Right)
        else {
            panic!("not a strip");
        };
        assert_eq!(looks(&cells), [("Yazi", Look::New)]);
    }

    #[test]
    fn focusing_lights_the_window_in_the_stack() {
        let Diagram::Stack(rows) = diagram::diagram(&facts(), &Target::Window(3), Side::Right)
        else {
            panic!("not a stack");
        };
        let ws: Vec<usize> = rows.iter().map(|r| r.workspace).collect();
        assert_eq!(ws, [0, 2]);
        assert!(rows[0].current);
        assert_eq!(
            looks(&rows[0].cells),
            [("LibreWolf", Look::Here), ("notes", Look::Plain)]
        );
        assert_eq!(looks(&rows[1].cells), [("Telegram", Look::Lit)]);
    }

    #[test]
    fn going_to_an_empty_workspace_still_draws_its_row() {
        let Diagram::Stack(rows) = diagram::diagram(&facts(), &Target::Workspace(1), Side::Right)
        else {
            panic!("not a stack");
        };
        let sel: Vec<(usize, bool)> = rows.iter().map(|r| (r.workspace, r.selected)).collect();
        assert_eq!(sel, [(0, false), (1, true), (2, false)]);
    }

    #[test]
    fn cycling_width_shows_the_column_before_and_after() {
        let Diagram::Strip { cells, .. } = diagram::diagram(
            &facts(),
            &Target::Action(Action::CycleColumnWidth),
            Side::Right,
        ) else {
            panic!("not a strip");
        };
        assert_eq!(cells[0].look, Look::Lit);
        assert_eq!(cells[0].from, Some(0.5));
        assert_eq!(fraction(cells[0].width), "2/3");
        assert_eq!(fraction(cells[0].from.unwrap()), "1/2");
        assert_eq!(fraction(0.4), "40%");
    }

    fn names(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn an_empty_field_lists_the_most_used_apps() {
        let rows = search(&facts(), "");
        assert_eq!(
            names(&rows),
            ["Ghostty", "LibreWolf", "Telegram", "Firefox", "Yazi"]
        );
        assert!(rows.iter().all(|r| r.group == "recent"));
    }

    #[test]
    fn a_query_groups_by_kind_with_the_top_hit_first() {
        let rows = search(&facts(), "e");
        assert_eq!(rows[0].kind, Kind::App);
        let mut runs: Vec<&str> = rows.iter().map(|r| r.group.as_str()).collect();
        runs.dedup();
        let mut groups = runs.clone();
        groups.sort();
        groups.dedup();
        assert_eq!(runs.len(), groups.len(), "{runs:?}");
        assert!(runs.len() > 1);
        assert!(rows.len() <= ROWS);
    }

    #[test]
    fn what_looks_like_an_address_is_one() {
        for (typed, url) in [
            ("example.com", "https://example.com"),
            ("docs.rs/smithay?q=1", "https://docs.rs/smithay?q=1"),
            ("fox.x.ts.net:7297/api", "https://fox.x.ts.net:7297/api"),
            ("localhost:3000", "http://localhost:3000"),
            ("10.0.0.2/admin", "http://10.0.0.2/admin"),
            ("http://a", "http://a"),
            (" HTTPS://Code.bas.es/Marcus ", "HTTPS://Code.bas.es/Marcus"),
        ] {
            assert_eq!(as_url(typed).as_deref(), Some(url), "{typed}");
        }
        for typed in [
            "telegram",
            "v1.2",
            "a b.com",
            "ftp://x",
            "https://",
            "x.com:port",
            ".com",
            "a..b",
        ] {
            assert_eq!(as_url(typed), None, "{typed}");
        }
    }

    #[test]
    fn enter_on_an_address_opens_it_in_a_new_window() {
        let rows = search(&facts(), "docs.rs/smithay");
        assert_eq!(rows[0].kind, Kind::Url);
        assert_eq!(rows[0].name, "https://docs.rs/smithay");
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Launch, false);
        o.field.insert("docs.rs/smithay");
        o.edited();
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Run(Target::Url("https://docs.rs/smithay".into())))
        );
    }

    #[test]
    fn enter_on_an_app_opens_a_new_window_even_with_one_open() {
        let rows = search(&facts(), "telegram");
        assert_eq!(rows[0].verb, "open");
        assert_eq!(rows[0].meta, "1 window");
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Launch, false);
        o.field.insert("telegram");
        o.edited();
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Run(Target::App("org.telegram.desktop".into())))
        );
    }

    #[test]
    fn tab_walks_an_apps_windows_nearest_first_then_back_to_new() {
        let mut f = facts();
        f.workspace = 2;
        f.windows.push(Window {
            id: 4,
            title: "mail".into(),
            app_id: "librewolf".into(),
            workspace: 2,
            column: 1,
            width: 0.5,
        });
        let mut o = Omnibar::default();
        o.open(f, Mode::Launch, false);
        o.field.insert("librewolf");
        o.edited();
        let hint = |o: &Omnibar, key| {
            let hints = o.plan().unwrap().hints;
            hints.into_iter().find(|h| h.0 == key).map(|h| h.1)
        };
        let hints = |o: &Omnibar| hint(o, "tab").unwrap();
        let enter = |o: &Omnibar| o.plan().unwrap().hints[0].1.clone();
        assert_eq!(hints(&o), "2 windows");
        assert_eq!(hint(&o, "shift").as_deref(), Some("left"));
        o.key(Key::Tab);
        assert_eq!(o.plan().unwrap().target, Target::Window(4));
        assert_eq!(enter(&o), "focus");
        assert_eq!(hints(&o), "next window");
        o.key(Key::Tab);
        assert_eq!(o.plan().unwrap().target, Target::Window(1));
        assert_eq!(hints(&o), "a new one");
        o.key(Key::Tab);
        assert_eq!(enter(&o), "open");
        o.key(Key::BackTab);
        assert_eq!(o.key(Key::Enter), Some(Outcome::Run(Target::Window(1))));
    }

    #[test]
    fn tab_off_an_app_moves_down_and_resets_the_pick() {
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Launch, false);
        o.field.insert("o");
        o.edited();
        let first_non_app = o.rows().iter().position(|r| r.kind != Kind::App).unwrap();
        o.select(first_non_app);
        o.key(Key::Tab);
        assert_eq!(o.selected(), first_non_app + 1);
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Launch, false);
        o.key(Key::Down);
        assert_eq!(o.current().unwrap().name, "LibreWolf");
        o.key(Key::Tab);
        assert!(matches!(o.plan().unwrap().target, Target::Window(_)));
        o.key(Key::Down);
        o.key(Key::Up);
        assert!(matches!(o.plan().unwrap().target, Target::App(_)));
    }

    #[test]
    fn nothing_matches_letters_out_of_order() {
        assert!(search(&facts(), "zq").is_empty());
    }

    #[test]
    fn keys_move_the_cursor_within_the_rows_and_enter_runs_it() {
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Launch, false);
        assert_eq!(o.key(Key::Up), None);
        assert_eq!(o.selected(), 0);
        for _ in 0..20 {
            o.key(Key::Down);
        }
        assert_eq!(o.selected(), 4);
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Run(Target::App("yazi".into())))
        );
        assert_eq!(o.key(Key::Escape), Some(Outcome::Close));
    }

    #[test]
    fn typing_starts_from_the_top_again() {
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Launch, false);
        o.key(Key::Down);
        o.field.insert("w");
        o.edited();
        assert_eq!(o.selected(), 0);
        assert_eq!(o.session(), (1, 3));
    }

    #[test]
    fn the_overview_row_switches_in_place() {
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Launch, false);
        o.field.insert("overv");
        o.edited();
        assert_eq!(o.current().unwrap().group, "modes");
        assert_eq!(o.key(Key::Enter), None);
        assert_eq!(o.mode(), Mode::Overview);
        assert_eq!(o.field.text(), "");
    }

    #[test]
    fn the_overview_lists_every_window_by_workspace_from_yours() {
        let mut f = facts();
        f.focused = Some(2);
        let mut o = Omnibar::default();
        o.open(f, Mode::Overview, false);
        let rows: Vec<(&str, &str)> = o
            .rows()
            .iter()
            .map(|r| (r.group.as_str(), r.name.as_str()))
            .collect();
        assert_eq!(rows, [("1", "browser"), ("1", "notes"), ("3", "chat")]);
        assert_eq!(o.current().unwrap().meta, "1/2");
        assert_eq!(o.selected(), 1);
        assert_eq!(o.plan().unwrap().hints[0].1, "stay");
        o.key(Key::Down);
        let plan = o.plan().unwrap();
        assert_eq!(plan.hints[0].1, "go to");
        let Some(Diagram::Stack(stack)) = plan.diagram else {
            panic!("not a stack");
        };
        assert!(stack.iter().any(|r| r.workspace == 2 && r.selected));
        assert_eq!(o.key(Key::Enter), Some(Outcome::Run(Target::Window(3))));
    }

    #[test]
    fn the_overview_filters_by_workspace_title_or_app() {
        let f = facts();
        let names = |q| {
            overview(&f, q)
                .into_iter()
                .map(|r| r.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names("1"), ["browser", "notes"]);
        assert_eq!(names("note"), ["notes"]);
        assert_eq!(names("telegram"), ["chat"]);
    }

    #[test]
    fn only_an_app_s_row_has_an_app_to_lift() {
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Launch, false);
        assert_eq!(o.app_at(0), Some("com.mitchellh.ghostty"));
        o.field.insert("chat");
        o.edited();
        let window = o.rows().iter().position(|r| r.kind == Kind::Window);
        assert_eq!(o.app_at(window.unwrap()), None);
        assert_eq!(o.app_at(99), None);
    }

    #[test]
    fn a_shorter_sheet_lists_less_and_keeps_the_cursor_in_view() {
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Launch, false);
        o.set_room(Form::Narrow.room(f32::MAX));
        assert_eq!(o.visible(), 0..5, "the five apps, most used first");
        for _ in 0..3 {
            o.key(Key::Down);
        }
        // Above a keyboard: the bar and two rows.
        o.set_room(Form::Narrow.room(45.0 + 16.0 + 2.0 * 44.0));
        assert_eq!(o.visible(), 2..4);
        assert_eq!(o.selected(), 3);
        o.key(Key::Up);
        o.key(Key::Up);
        assert_eq!(o.visible(), 1..3);
        o.set_room(Room::default());
        assert_eq!(o.visible(), 1..5, "it grows from where it was");
    }

    #[test]
    fn a_long_list_scrolls_only_as_far_as_the_cursor() {
        let mut f = facts();
        f.windows = (0..20)
            .map(|i| Window {
                id: i,
                title: format!("w{i}"),
                app_id: "yazi".into(),
                workspace: i as usize / 5,
                column: i as usize % 5,
                width: 0.5,
            })
            .collect();
        f.focused = None;
        let mut o = Omnibar::default();
        o.open(f, Mode::Overview, false);
        assert_eq!(o.visible(), 0..9);
        for _ in 0..9 {
            o.key(Key::Down);
        }
        assert_eq!(o.visible().end, 10);
        o.key(Key::Up);
        assert_eq!(o.visible().end, 10);
        for _ in 0..9 {
            o.key(Key::Up);
        }
        assert_eq!(o.visible().start, 0);
    }

    #[test]
    fn a_window_row_focuses_that_window() {
        let rows = search(&facts(), "notes");
        assert_eq!(rows[0].target, Target::Window(2));
    }

    fn renaming(f: Facts) -> Omnibar {
        let mut o = Omnibar::default();
        o.open(f, Mode::Rename, false);
        o
    }

    #[test]
    fn rename_starts_on_the_name_and_suggests_apps_then_used_names() {
        let o = renaming(named());
        assert_eq!(o.field.text(), "web");
        assert!(o.field.is_selected());
        assert_eq!(
            names(o.rows()),
            ["web", "LibreWolf", "notes", "mail", "no name"]
        );
        let groups: Vec<&str> = o.rows().iter().map(|r| r.group.as_str()).collect();
        assert_eq!(groups, ["typed", "windows", "windows", "recent", "clear"]);
        assert_eq!(o.plan().unwrap().note.unwrap().text, "No change.");
    }

    #[test]
    fn typing_replaces_the_name_and_enter_renames() {
        let mut o = renaming(named());
        o.field.insert("Mail");
        o.edited();
        assert_eq!(names(o.rows()), ["Mail", "no name"]);
        let Some(Diagram::Stack(rows)) = o.plan().unwrap().diagram else {
            panic!("not a stack");
        };
        let labels: Vec<(&str, bool)> =
            rows.iter().map(|r| (r.label.as_str(), r.renamed)).collect();
        assert_eq!(labels, [("Mail", true), ("chat", false)]);
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Run(Target::Rename("Mail".into())))
        );
    }

    #[test]
    fn a_name_another_workspace_has_is_refused() {
        let mut o = renaming(named());
        o.field.insert("Chat");
        o.edited();
        let note = o.plan().unwrap().note.unwrap();
        assert!(note.warn);
        assert_eq!(
            note.text,
            "Chat already names workspace 3. Pick another name."
        );
        assert_eq!(o.plan().unwrap().hints[0].0, "esc");
        assert_eq!(o.key(Key::Enter), None);
    }

    #[test]
    fn no_name_gives_the_workspace_its_number_back() {
        let mut o = renaming(named());
        let last = o.rows().len() - 1;
        o.select(last);
        assert_eq!(o.rows()[last].meta, "shows 1");
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Run(Target::Rename(String::new())))
        );
        let mut f = named();
        f.workspace = 1;
        let o = renaming(f);
        assert_eq!(o.field.text(), "");
        assert!(o.rows().iter().all(|r| r.name != "no name"));
    }

    #[test]
    fn names_show_in_the_launcher_and_the_overview() {
        let rows = search(&named(), "chat");
        assert!(rows
            .iter()
            .any(|r| r.kind == Kind::Workspace && r.name == "chat"));
        let groups: Vec<String> = overview(&named(), "")
            .into_iter()
            .map(|r| r.group)
            .collect();
        assert_eq!(groups, ["web", "web", "chat"]);
        assert_eq!(overview(&named(), "web").len(), 2);
    }

    fn notice(id: u32, source: &str, title: &str, at: u64) -> Notice {
        Notice {
            id,
            source: source.into(),
            title: title.into(),
            body: format!("{title}, in full"),
            at,
            read: false,
            earlier: false,
            window: None,
            app: None,
            alt: None,
            ..Default::default()
        }
    }

    fn with_notices() -> Omnibar {
        let mut chat = notice(1, "Telegram", "Sigrid", 100);
        chat.app = Some("org.telegram.desktop".into());
        chat.window = Some(3);
        chat.alt = Some("Reply".into());
        let mut old = notice(2, "Telegram", "Ada", 50);
        old.read = true;
        let build = notice(3, "ghostty", "nix build finished", 80);
        let mut battery = notice(4, "battery", "Battery at 20%", 10);
        battery.earlier = true;
        let mut f = facts();
        f.notices = vec![chat, build, old, battery];
        f.now = 160;
        let mut o = Omnibar::default();
        o.open(f, Mode::Notices, false);
        o
    }

    #[test]
    fn notices_group_by_source_newest_group_first_under_a_header() {
        let o = with_notices();
        let rows: Vec<_> = o
            .rows()
            .iter()
            .map(|r| (r.kind, r.group.as_str(), r.name.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                (Kind::Header, "Telegram", "2 notices, 1 unread"),
                (Kind::Notice, "Telegram", "Sigrid"),
                (Kind::Notice, "Telegram", "Ada"),
                (Kind::Header, "ghostty", "1 notice, 1 unread"),
                (Kind::Notice, "ghostty", "nix build finished"),
                (Kind::Header, "battery", "1 notice, 1 unread"),
                (Kind::Notice, "battery", "Battery at 20%"),
            ]
        );
        assert_eq!(o.rows()[1].meta, "1m");
        assert_eq!(o.rows()[6].meta, "earlier");
    }

    #[test]
    fn the_cursor_starts_on_the_newest_and_reads_what_it_lands_on() {
        let mut o = with_notices();
        assert_eq!(o.selected(), 1);
        assert_eq!(o.take_seen(), [1]);
        assert!(!o.rows()[1].unread);
        o.key(Key::Down);
        o.key(Key::Down);
        assert_eq!(o.take_seen(), [3]);
        assert_eq!(o.unread(), 1);
    }

    #[test]
    fn shift_enter_off_a_notice_is_enter() {
        let open = || {
            let mut o = Omnibar::default();
            o.open(facts(), Mode::Launch, false);
            o
        };
        let plain = open().key(Key::Enter);
        assert!(matches!(plain, Some(Outcome::Run(_))));
        assert_eq!(open().key(Key::AltEnter), plain);
        // And still to the left, with Shift held for it.
        let mut o = open();
        o.shift_key(true, Some(Press::Modifier));
        o.shift_key(true, Some(Press::Enter));
        assert_eq!(o.key(Key::AltEnter), plain);
        assert_eq!(o.side(), Side::Left);
    }

    #[test]
    fn a_closed_sheet_reads_nothing_that_arrives() {
        let mut o = with_notices();
        assert_eq!(o.take_seen(), [1]);
        // The one under the cursor is sent again, then taken back.
        let mut notices = o.facts().notices.clone();
        notices[0].read = false;
        o.set_notices(notices.clone(), 170, false);
        assert_eq!(o.unread(), 3);
        notices.remove(0);
        o.set_notices(notices.clone(), 180, false);
        assert_eq!(o.unread(), 2);
        assert!(o.take_seen().is_empty());
        // Open, the list follows.
        assert!(o.rows().iter().any(|r| r.name == "Sigrid"));
        o.set_notices(notices, 190, true);
        assert!(!o.rows().iter().any(|r| r.name == "Sigrid"));
    }

    #[test]
    fn enter_goes_to_the_window_and_shift_enter_runs_the_other_action() {
        let mut o = with_notices();
        let plan = o.plan().unwrap();
        assert_eq!(plan.hints[0], ("enter", "focus".to_string()));
        assert_eq!(plan.hints[1], ("shift+enter", "reply".to_string()));
        assert!(matches!(plan.diagram, Some(Diagram::Stack(_))));
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Run(Target::Notice { id: 1, alt: false }))
        );
        assert_eq!(
            o.key(Key::AltEnter),
            Some(Outcome::Run(Target::Notice { id: 1, alt: true }))
        );
    }

    fn with_sessions() -> Facts {
        let session = |id: &str, name: &str, attached| Session {
            id: id.into(),
            name: name.into(),
            host: "here".into(),
            blocks: 2,
            attached,
            workspace: None,
        };
        Facts {
            sessions: vec![session("s1", "build", true), session("s2", "bench", false)],
            ..facts()
        }
    }

    #[test]
    fn attach_lists_the_sessions_with_no_windows_here() {
        let mut o = Omnibar::default();
        o.open(with_sessions(), Mode::Attach, false);
        let rows: Vec<_> = o
            .rows()
            .iter()
            .map(|r| (&*r.group, &*r.name, &*r.meta))
            .collect();
        assert_eq!(rows, [("here", "bench", "2 blocks")]);
        assert!(!o.plan().unwrap().note.unwrap().warn);
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Run(Target::Attach("s2".into())))
        );
    }

    #[test]
    fn a_machine_s_name_finds_its_sessions() {
        let session = |id: &str, name: &str, host: &str| Session {
            id: id.into(),
            name: name.into(),
            host: host.into(),
            blocks: 1,
            attached: false,
            workspace: None,
        };
        let f = Facts {
            sessions: vec![
                session("s1", "api", "fox"),
                session("s2", "web", "fox"),
                session("s3", "notes", "mac"),
            ],
            ..facts()
        };
        let attach = |rows: Vec<Row>| -> Vec<(String, Vec<usize>)> {
            rows.into_iter()
                .filter(|r| matches!(r.target, Target::Attach(_)))
                .map(|r| (r.name, r.hits))
                .collect()
        };
        let both = [("api".to_string(), vec![]), ("web".to_string(), vec![])];
        assert_eq!(attach(search(&f, "fox")), both);
        assert_eq!(attach(sessions(&f, "fox")), both);
        assert_eq!(
            attach(sessions(&f, "fox web")),
            [("web".to_string(), vec![0, 1, 2])]
        );
        assert_eq!(
            attach(sessions(&f, "notes")),
            [("notes".to_string(), vec![0, 1, 2, 3, 4])]
        );
    }

    fn host(label: &str, source: HostSource, reach: Reach) -> Host {
        let name = format!("{label}.x.ts.net");
        Host {
            key: match source {
                HostSource::Tailnet => format!("https://{name}:7297"),
                HostSource::Listed(_) => format!("host:{label}"),
                _ => name.clone(),
            },
            label: label.into(),
            names: vec![name],
            source,
            reach,
        }
    }

    fn with_hosts() -> Facts {
        Facts {
            hosts: vec![
                Host {
                    key: "/run/rex.sock".into(),
                    label: "here".into(),
                    names: Vec::new(),
                    source: HostSource::Here,
                    reach: Reach::Answering,
                },
                host("fox", HostSource::Tailnet, Reach::Answering),
                host(
                    "mtop",
                    HostSource::Listed(Some("init.lua:4".into())),
                    Reach::Silent,
                ),
                host("box", HostSource::Listed(None), Reach::Answering),
            ],
            ..facts()
        }
    }

    fn shown(o: &Omnibar) -> Vec<(&str, &str, &str)> {
        o.rows()
            .iter()
            .map(|r| (&*r.group, &*r.name, &*r.meta))
            .collect()
    }

    #[test]
    fn hosts_list_every_server_and_enter_starts_on_one_that_answers() {
        let mut o = Omnibar::default();
        o.open(with_hosts(), Mode::Hosts, false);
        assert_eq!(
            shown(&o),
            [
                ("hosts", "this machine", ""),
                ("hosts", "fox", "tailnet"),
                ("hosts", "mtop", "init.lua:4 · not answering"),
                ("hosts", "box", ""),
            ]
        );
        o.select(1);
        assert_eq!(
            o.plan().unwrap().note.unwrap().text,
            "Starts a session on fox with one shell."
        );
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Run(Target::NewSession(
                "https://fox.x.ts.net:7297".into()
            )))
        );
        o.select(2);
        assert!(o.plan().unwrap().note.unwrap().warn);
        assert_eq!(o.key(Key::Enter), None);
    }

    #[test]
    fn a_session_started_takes_the_workspace_s_name() {
        let mut f = with_hosts();
        f.names = vec!["build".into()];
        let mut o = Omnibar::default();
        o.open(f, Mode::Hosts, false);
        assert_eq!(
            o.plan().unwrap().note.unwrap().text,
            "Starts a session on this machine with one shell, named build."
        );
    }

    #[test]
    fn an_address_no_server_has_is_offered_to_add() {
        let added = |text: &str| -> Vec<String> {
            hosts(&with_hosts(), text)
                .into_iter()
                .filter(|r| matches!(r.target, Target::AddHost(_)))
                .map(|r| r.name)
                .collect()
        };
        assert_eq!(added("ruter.x.ts.net:7297"), ["add ruter.x.ts.net:7297"]);
        assert!(added("fox.x.ts.net").is_empty());
        assert!(added("https://mtop.x.ts.net").is_empty());
        assert!(added("").is_empty());
        let mut o = Omnibar::default();
        o.open(with_hosts(), Mode::Hosts, false);
        o.field.fill("fox/x");
        o.edited();
        assert_eq!(shown(&o), [("new host", "add fox/x", "")]);
        assert!(o.plan().unwrap().note.unwrap().warn);
        assert_eq!(o.key(Key::Enter), None);
        o.field.fill("ruter");
        o.edited();
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Run(Target::AddHost("ruter".into())))
        );
    }

    #[test]
    fn a_host_its_server_s_config_declares_is_not_forgotten_here() {
        let mut o = Omnibar::default();
        o.open(with_hosts(), Mode::Hosts, false);
        o.select(2);
        assert_eq!(o.key(Key::Dismiss), None);
        o.select(3);
        let hints = o.plan().unwrap().hints;
        assert!(hints.contains(&("ctrl+d", "forget".into())));
        assert_eq!(
            o.key(Key::Dismiss),
            Some(Outcome::Run(Target::ForgetHost("host:box".into())))
        );
    }

    #[test]
    fn a_host_added_takes_the_cursor_as_it_is_asked() {
        let mut o = Omnibar::default();
        let mut f = with_hosts();
        o.open(f.clone(), Mode::Hosts, false);
        o.field.fill("ruter");
        o.edited();
        f.hosts
            .push(host("ruter", HostSource::Listed(None), Reach::Asking));
        o.set_hosts(f.hosts.clone());
        o.added("host:ruter");
        assert_eq!(o.current().unwrap().name, "ruter");
        assert_eq!(o.key(Key::Enter), None);
        f.hosts.last_mut().unwrap().reach = Reach::Answering;
        f.hosts
            .insert(0, host("aaa", HostSource::Tailnet, Reach::Answering));
        o.set_hosts(f.hosts);
        assert_eq!(o.current().unwrap().name, "ruter");
        assert!(o.key(Key::Enter).is_some());
    }

    #[test]
    fn the_launcher_and_attach_offer_a_new_session_on_a_server_that_answers() {
        let mut f = with_hosts();
        f.sessions = vec![Session {
            id: "s1".into(),
            name: "api".into(),
            host: "fox".into(),
            blocks: 1,
            attached: false,
            workspace: None,
        }];
        let new = |rows: Vec<Row>| -> Vec<(String, String)> {
            rows.into_iter()
                .filter(|r| matches!(r.target, Target::NewSession(_)))
                .map(|r| (r.group, r.name))
                .collect()
        };
        let pair = |g: &str, n: &str| (g.to_string(), n.to_string());
        assert_eq!(
            new(search(&f, "new fox")),
            [pair("hosts", "new session on fox")]
        );
        assert!(new(search(&f, "new mtop")).is_empty());
        assert!(search(&f, "new sess")
            .iter()
            .any(|r| r.target == Target::Mode(Mode::Hosts)));
        let rows = sessions(&f, "");
        assert_eq!(new(rows.clone()), [pair("fox", "new session")]);
        assert_eq!(rows[0].name, "api");
    }

    #[test]
    fn one_with_nothing_to_open_only_shows() {
        let mut o = with_notices();
        o.select(6);
        let plan = o.plan().unwrap();
        assert!(plan.diagram.is_none());
        assert_eq!(
            plan.note.unwrap().text,
            "From an earlier session: there's nothing to open."
        );
        assert_eq!(o.key(Key::Enter), None);
        assert_eq!(o.key(Key::AltEnter), None);
    }

    #[test]
    fn keys_pass_over_the_headers_both_ways() {
        let mut o = with_notices();
        let mut down = vec![o.selected()];
        for _ in 0..4 {
            o.key(Key::Down);
            down.push(o.selected());
        }
        assert_eq!(down, [1, 2, 4, 6, 6]);
        o.key(Key::BackTab);
        assert_eq!(o.selected(), 4);
        o.key(Key::Tab);
        assert_eq!(o.selected(), 6);
        let mut up = Vec::new();
        for _ in 0..4 {
            o.key(Key::Up);
            up.push(o.selected());
        }
        assert_eq!(up, [4, 2, 1, 1]);
    }

    #[test]
    fn the_cursor_opens_and_filters_onto_a_notice() {
        let o = with_notices();
        assert_eq!(o.rows()[0].kind, Kind::Header);
        assert_eq!(o.current().unwrap().kind, Kind::Notice);
        let mut o = with_notices();
        o.field.insert("nix");
        o.edited();
        assert_eq!(o.current().unwrap().name, "nix build finished");
    }

    #[test]
    fn a_tap_on_a_header_is_ignored() {
        let mut o = with_notices();
        o.select(2);
        assert!(!o.select(3));
        assert_eq!(o.selected(), 2);
        assert!(o.select(4));
        assert_eq!(o.selected(), 4);
    }

    #[test]
    fn ctrl_d_dismisses_the_notice_alone_and_takes_the_next() {
        let mut o = with_notices();
        o.key(Key::Down);
        assert_eq!(o.key(Key::Dismiss), Some(Outcome::Dismiss(vec![2])));
        assert_eq!(o.rows()[0].name, "1 notice");
        assert_eq!(o.current().unwrap().name, "nix build finished");
        o.key(Key::Down);
        assert_eq!(o.key(Key::Dismiss), Some(Outcome::Dismiss(vec![4])));
        assert_eq!(o.current().unwrap().name, "nix build finished");
        o.key(Key::Up);
        assert_eq!(o.key(Key::Dismiss), Some(Outcome::Dismiss(vec![1])));
        assert_eq!(o.rows().len(), 2);
        assert_eq!(o.current().unwrap().name, "nix build finished");
        let hints = o.plan().unwrap().hints;
        assert!(hints.contains(&("ctrl+d", "dismiss".to_string())));
    }

    #[test]
    fn ctrl_shift_d_dismisses_the_whole_group() {
        let mut o = with_notices();
        o.key(Key::Down);
        assert_eq!(o.key(Key::DismissGroup), Some(Outcome::Dismiss(vec![1, 2])));
        assert_eq!(o.current().unwrap().name, "nix build finished");
        assert_eq!(o.rows()[0].group, "ghostty");
        assert_eq!(o.facts().notices.len(), 2);

        let mut o = with_notices();
        o.select(6);
        assert_eq!(o.key(Key::DismissGroup), Some(Outcome::Dismiss(vec![4])));
        assert_eq!(o.current().unwrap().name, "nix build finished");

        let mut o = with_notices();
        o.key(Key::Down);
        assert_eq!(o.key(Key::Dismiss), Some(Outcome::Dismiss(vec![2])));
        assert_eq!(o.rows()[0].name, "1 notice");
    }

    #[test]
    fn the_group_hint_shows_only_for_a_group_of_more_than_one() {
        let mut o = with_notices();
        let hints = o.plan().unwrap().hints;
        let d = hints.iter().position(|h| h.0 == "ctrl+d").unwrap();
        assert_eq!(
            hints[d + 1],
            ("ctrl+shift+d", "dismiss 2 notices".to_string())
        );
        o.select(4);
        let hints = o.plan().unwrap().hints;
        assert!(!hints.iter().any(|h| h.0 == "ctrl+shift+d"));
    }

    #[test]
    fn scrolling_up_to_a_group_s_first_notice_shows_its_header() {
        let mut f = facts();
        f.notices = (0..12)
            .map(|i| notice(i, if i < 6 { "a" } else { "b" }, "n", 100 - i as u64))
            .collect();
        let mut o = Omnibar::default();
        o.open(f, Mode::Notices, false);
        for _ in 0..12 {
            o.key(Key::Down);
        }
        assert!(o.visible().start > 0);
        for _ in 0..11 {
            o.key(Key::Up);
        }
        assert_eq!(o.selected(), 1);
        assert_eq!(o.visible().start, 0);
    }

    #[test]
    fn new_notices_keep_the_cursor_on_its_row() {
        let mut o = with_notices();
        o.select(4);
        let mut notices = o.facts().notices.clone();
        notices.insert(0, notice(9, "Signal", "Sverre", 150));
        o.set_notices(notices, 160, true);
        assert_eq!(o.current().unwrap().name, "nix build finished");
    }

    #[test]
    fn typing_filters_notices_by_title_source_or_body() {
        let mut o = with_notices();
        o.field.insert("full");
        o.edited();
        assert_eq!(
            o.rows().iter().filter(|r| r.kind == Kind::Notice).count(),
            4
        );
        o.field.clear();
        o.field.insert("ghostty");
        o.edited();
        assert_eq!(o.rows()[1].name, "nix build finished");
    }

    #[test]
    fn no_notices_is_all_clear() {
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Notices, false);
        assert!(o.rows().is_empty());
        assert_eq!(o.empty().0, "all clear");
    }

    #[test]
    fn ctrl_n_in_the_overview_renames_the_workspace_under_the_cursor() {
        let mut o = Omnibar::default();
        o.open(named(), Mode::Overview, false);
        let chat = o
            .rows()
            .iter()
            .position(|r| r.target == Target::Window(3))
            .unwrap();
        o.select(chat);
        assert!(o.rename_here());
        assert_eq!(o.mode(), Mode::Rename);
        assert_eq!(o.renaming(), 2);
        assert_eq!(o.field.text(), "chat");
    }

    #[test]
    fn ctrl_shift_j_and_k_in_the_overview_move_the_workspace_under_the_cursor() {
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Overview, false);
        o.select(2);
        let hints = o.plan().unwrap().hints;
        assert!(hints.contains(&("ctrl+shift+j/k", "reorder".into())));
        assert_eq!(
            o.key(Key::MoveUp),
            Some(Outcome::Move { window: 3, dy: -1 })
        );
        assert_eq!(
            o.key(Key::MoveDown),
            Some(Outcome::Move { window: 3, dy: 1 })
        );
        assert_eq!(o.selected(), 2, "the cursor is not theirs");

        // Anywhere else they are nothing, on a window too.
        o.open(facts(), Mode::Launch, false);
        o.field.insert("libre");
        o.edited();
        o.key(Key::Tab);
        assert!(matches!(o.plan().unwrap().target, Target::Window(_)));
        let at = o.selected();
        assert_eq!(o.key(Key::MoveDown), None);
        assert_eq!(o.key(Key::MoveUp), None);
        assert_eq!(o.selected(), at);
    }

    #[test]
    fn the_overviews_cursor_goes_with_a_focus_that_moved_under_the_sheet() {
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Overview, false);
        assert_eq!(o.current().unwrap().target, Target::Window(1));
        let mut f = facts();
        (f.workspace, f.focused) = (2, Some(3));
        o.set_facts(f.clone(), true);
        assert_eq!(o.current().unwrap().target, Target::Window(3));
        assert_eq!(o.session(), (3, 3));
        assert_eq!(o.plan().unwrap().hints[0].1, "stay");

        // Not told to follow, the cursor keeps its row, whatever the focus
        // did since the sheet last heard.
        o.select(0);
        f.windows[0].width = 1.0;
        (f.workspace, f.focused) = (0, Some(2));
        o.set_facts(f.clone(), false);
        assert_eq!(o.current().unwrap().target, Target::Window(1));
        assert_eq!(o.current().unwrap().meta, "full");

        // A filter that hides your window leaves the cursor too.
        o.field.insert("note");
        o.edited();
        (f.workspace, f.focused) = (0, Some(1));
        o.set_facts(f.clone(), true);
        assert_eq!(o.field.text(), "note");
        assert_eq!(o.current().unwrap().target, Target::Window(2));

        // Its row gone, it stays as near as there is one.
        f.windows.retain(|w| w.id != 2);
        o.set_facts(f, false);
        assert!(o.rows().is_empty());
        assert_eq!(o.selected(), 0);
    }

    #[test]
    fn a_moved_workspace_takes_the_cursor_and_its_rename_along() {
        // Workspace 3 went to the top: chat | browser notes.
        let mut moved = named();
        moved.names = vec!["chat".into(), "web".into(), String::new()];
        for w in &mut moved.windows {
            w.workspace = if w.id == 3 { 0 } else { 1 };
        }
        moved.workspace = 1;

        let mut o = Omnibar::default();
        o.open(named(), Mode::Overview, false);
        o.select(2);
        o.set_facts(moved.clone(), false);
        assert_eq!(o.selected(), 0);
        assert_eq!(o.current().unwrap().target, Target::Window(3));

        o.open(named(), Mode::Overview, false);
        o.select(2);
        assert!(o.rename_here());
        o.set_facts(moved, false);
        assert_eq!(o.renaming(), 0);
        assert_eq!(o.renaming_windows(), [3]);
        assert_eq!(o.field.text(), "chat", "what was typed stays");
    }

    #[test]
    fn rename_stays_on_its_workspace_when_a_window_is_carried_off_it() {
        // 9 | 1 2, naming the second: 1 goes up.
        let mut o = renaming(stacked(&[&[9], &[1, 2]], 1));
        assert_eq!(o.renaming(), 1);
        o.set_facts(stacked(&[&[9, 1], &[2]], 0), true);
        assert_eq!((o.renaming(), o.renaming_windows()), (1, vec![2]));

        // And down, onto a workspace of its own.
        let mut o = renaming(stacked(&[&[9], &[1, 2]], 1));
        o.set_facts(stacked(&[&[9], &[2], &[1]], 2), true);
        assert_eq!((o.renaming(), o.renaming_windows()), (1, vec![2]));

        // The workspace above it went: it is where its window is.
        o.set_facts(stacked(&[&[2, 9], &[1]], 0), true);
        assert_eq!((o.renaming(), o.renaming_windows()), (0, vec![2, 9]));
    }

    #[test]
    fn rename_on_the_empty_workspace_stays_on_it_when_you_leave() {
        let mut o = renaming(stacked(&[&[1], &[2]], 2));
        assert!(o.renaming_windows().is_empty());
        o.set_facts(stacked(&[&[1], &[2]], 1), true);
        assert_eq!(o.renaming(), 2);
        assert!(o.renaming_windows().is_empty());

        // A workspace above closed: it is still the last.
        o.set_facts(stacked(&[&[2]], 0), true);
        assert_eq!(o.renaming(), 1);

        // A window carried into it makes it a workspace like any other.
        let mut o = renaming(stacked(&[&[1, 2]], 1));
        o.set_facts(stacked(&[&[1], &[2]], 1), true);
        assert_eq!((o.renaming(), o.renaming_windows()), (1, vec![2]));
    }

    #[test]
    fn rename_follows_its_workspace_by_id() {
        let with_ids = |rows: &[&[u64]], ids: &[u64], workspace| Facts {
            rows: ids.to_vec(),
            ..stacked(rows, workspace)
        };
        // An empty locked one, its number taken from under it.
        let mut o = renaming(with_ids(&[&[1], &[]], &[10, 11, 12], 1));
        o.set_facts(with_ids(&[&[1], &[]], &[10, 11, 12], 0), true);
        assert_eq!(o.renaming(), 1);
        o.set_facts(with_ids(&[&[]], &[11, 12], 0), true);
        assert_eq!((o.renaming(), o.renaming_row()), (0, Some(11)));

        // Its windows all gone, it is still there.
        let mut o = renaming(with_ids(&[&[1], &[2]], &[10, 11, 12], 1));
        o.set_facts(with_ids(&[&[1], &[]], &[10, 11, 12], 1), true);
        assert_eq!((o.renaming(), o.renaming_row()), (1, Some(11)));
    }

    #[test]
    fn a_locked_workspace_says_so_and_its_action_unlocks() {
        let f = Facts {
            workspace: 1,
            locked: vec![false, true, false],
            ..facts()
        };
        let row = |rows: Vec<Row>, name: &str| rows.into_iter().find(|r| r.name == name);
        let space = row(search(&f, "workspace 2"), "workspace 2").unwrap();
        assert_eq!(space.meta, "0 windows · locked");
        assert!(row(search(&f, "unlock"), "unlock workspace").is_some());
        let f = Facts { workspace: 0, ..f };
        assert!(row(search(&f, "lock workspace"), "lock workspace").is_some());
        assert!(row(search(&f, "unlock"), "unlock workspace").is_none());
    }

    #[test]
    fn other_modes_keep_their_row_and_the_window_tab_picked() {
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Launch, false);
        o.field.insert("libre");
        o.edited();
        o.key(Key::Tab);
        assert_eq!(o.plan().unwrap().target, Target::Window(1));
        let mut f = facts();
        (f.workspace, f.focused) = (2, Some(3));
        o.set_facts(f, true);
        assert_eq!(o.field.text(), "libre");
        assert_eq!(o.plan().unwrap().target, Target::Window(1));
        assert_eq!(o.session(), (3, 3));
    }

    #[test]
    fn the_window_tab_picked_is_kept_as_the_nearest_one_changes() {
        let mut o = Omnibar::default();
        o.open(stacked(&[&[1], &[2], &[4]], 0), Mode::Launch, false);
        o.field.insert("libre");
        o.edited();
        o.key(Key::Tab);
        assert_eq!(o.plan().unwrap().target, Target::Window(1));
        // From the last workspace it is the farthest of the three.
        o.set_facts(stacked(&[&[1], &[2], &[4]], 2), true);
        assert_eq!(o.plan().unwrap().target, Target::Window(1));
        o.key(Key::Tab);
        assert_eq!(o.plan().unwrap().target, Target::App("librewolf".into()));

        // One that closed is no pick.
        o.key(Key::Tab);
        assert_eq!(o.plan().unwrap().target, Target::Window(4));
        o.set_facts(stacked(&[&[1], &[2]], 1), true);
        assert_eq!(o.plan().unwrap().target, Target::App("librewolf".into()));
    }

    #[test]
    fn new_facts_leave_the_notices_as_the_sheet_has_them() {
        let mut o = with_notices();
        assert_eq!(o.take_seen(), [1]);
        // The compositor's facts, from a store that has not heard yet.
        let mut f = facts();
        f.workspace = 2;
        o.set_facts(f, true);
        assert_eq!(o.unread(), 2, "what the cursor read stays read");
        assert_eq!(o.current().unwrap().name, "Sigrid");
        assert!(o.take_seen().is_empty(), "and is not read again");
        assert_eq!(o.session(), (3, 3));
    }

    fn kept() -> Omnibar {
        let mut shot = notice(5, "screens", "Screenshot", 150);
        shot.kind = Source::Screenshot;
        shot.read = true;
        shot.thumb = true;
        shot.path = Some("/home/t/Pictures/Screenshots/a.png".into());
        let mut copy = notice(6, "clipboard", "hello", 140);
        copy.kind = Source::Clip;
        copy.read = true;
        let mut f = facts();
        f.notices = vec![shot, copy];
        f.now = 160;
        let mut o = Omnibar::default();
        o.open(f, Mode::Notices, false);
        o
    }

    #[test]
    fn screenshots_and_copies_group_quietly_and_enter_copies_them() {
        let mut o = kept();
        let headers: Vec<_> = o
            .rows()
            .iter()
            .filter(|r| r.kind == Kind::Header)
            .map(|r| r.name.as_str())
            .collect();
        assert_eq!(headers, ["1 screenshot", "1 copy"]);
        assert_eq!(o.unread(), 0);
        let plan = o.plan().unwrap();
        assert_eq!(plan.thumb, Some(5));
        assert!(plan.diagram.is_none());
        assert_eq!(plan.hints[0], ("enter", "copy".to_string()));
        assert_eq!(plan.hints[1], ("shift+enter", "open".to_string()));
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Run(Target::Notice { id: 5, alt: false }))
        );
        assert_eq!(
            o.key(Key::AltEnter),
            Some(Outcome::Run(Target::Notice { id: 5, alt: true }))
        );
        o.select(3);
        assert_eq!(o.plan().unwrap().thumb, None);
        assert_eq!(o.key(Key::AltEnter), None);
    }

    #[test]
    fn launch_offers_to_clear_the_history_only_when_there_is_one() {
        let o = kept();
        let found = search(o.facts(), "clear");
        let clear = Target::Action(Action::ClearNotices);
        assert!(found.iter().any(|r| r.target == clear));
        assert!(!search(&facts(), "clear").iter().any(|r| r.target == clear));
    }

    fn typed(text: &str) -> Omnibar {
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Launch, false);
        o.field.insert(text);
        o.edited();
        o
    }

    #[test]
    fn an_action_is_a_row_that_shows_its_keys_and_runs_on_enter() {
        let mut o = typed("lock");
        let r = o.current().unwrap();
        assert_eq!((r.name.as_str(), r.meta.as_str()), ("lock", "Super+l"));
        assert_eq!(r.group, "actions");
        assert_eq!(o.plan().unwrap().diagram, None);
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Run(Target::Action(Action::Lock)))
        );
        // The ones only a key makes sense for stay off the sheet.
        assert!(search(&facts(), "volume").is_empty());
    }

    #[test]
    fn powering_off_takes_enter_twice() {
        let mut o = typed("power off");
        assert_eq!(o.plan().unwrap().note, None);
        assert_eq!(o.key(Key::Enter), None);
        let plan = o.plan().unwrap();
        assert_eq!(plan.note.unwrap().text, "Enter again to power off.");
        assert_eq!(plan.hints[0], ("enter", "confirm".to_string()));
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Run(Target::Action(Action::PowerOff)))
        );
    }

    #[test]
    fn a_second_tap_on_the_row_confirms() {
        let mut o = typed("power off");
        let row = o.selected();
        o.select(row);
        assert_eq!(o.key(Key::Enter), None);
        o.select(row);
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Run(Target::Action(Action::PowerOff)))
        );
    }

    #[test]
    fn moving_or_typing_takes_the_first_enter_back() {
        // Several rows, `restart` among them.
        let mut o = typed("r");
        let restart = Target::Action(Action::Restart);
        let row = o.rows().iter().position(|r| r.target == restart).unwrap();
        let other = if row == 0 { 1 } else { 0 };
        o.select(row);
        assert_eq!(o.key(Key::Enter), None);
        o.select(other);
        o.select(row);
        assert_eq!(o.plan().unwrap().note, None);
        assert_eq!(o.key(Key::Enter), None);
        o.field.backspace();
        o.edited();
        assert_eq!(o.plan().unwrap().note, None);
    }

    #[test]
    fn attach_with_nothing_waiting_says_so_and_enter_does_nothing() {
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Attach, false);
        assert_eq!(o.rows().len(), 1);
        assert!(o.plan().unwrap().note.unwrap().warn);
        assert_eq!(o.key(Key::Enter), None);
        assert_eq!(sessions(&with_sessions(), "zzz").len(), 1);
        assert_eq!(sessions(&with_sessions(), "ben")[0].name, "bench");
    }

    #[test]
    fn attach_is_the_launcher_s_and_never_the_overview_s() {
        let to_attach = |r: &Row| r.target == Target::Mode(Mode::Attach);
        assert!(search(&with_sessions(), "attach").iter().any(to_attach));
        assert!(!search(&facts(), "attach").iter().any(to_attach));
        let mut all = with_sessions();
        all.sessions[1].attached = true;
        assert!(!search(&all, "attach").iter().any(to_attach));

        let bench = search(&with_sessions(), "ben");
        let bench = bench.iter().find(|r| r.kind == Kind::Session).unwrap();
        assert_eq!(bench.target, Target::Attach("s2".into()));
        assert_eq!(bench.meta, "on this machine · 2 blocks");
        assert!(!search(&with_sessions(), "build")
            .iter()
            .any(|r| r.kind == Kind::Session));
        assert!(!search(&with_sessions(), "")
            .iter()
            .any(|r| r.kind == Kind::Session));

        let mut o = Omnibar::default();
        o.open(with_sessions(), Mode::Launch, false);
        o.field.insert("bench");
        o.edited();
        assert!(!o.plan().unwrap().note.unwrap().warn);
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Run(Target::Attach("s2".into())))
        );

        let f = in_the_stack();
        assert!(!overview(&f, "").iter().any(|r| r.kind == Kind::Session));
        assert!(!overview(&f, "").iter().any(to_attach));
    }

    #[test]
    fn sessions_that_arrive_late_show_without_moving_the_cursor() {
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Attach, false);
        assert_eq!(o.rows()[0].name, "nothing");
        o.set_sessions(with_sessions().sessions);
        assert_eq!(o.rows()[0].name, "bench");

        o.open(facts(), Mode::Overview, false);
        o.select(1);
        o.set_sessions(with_sessions().sessions);
        assert_eq!(o.selected(), 1);
    }

    #[test]
    fn late_sessions_that_move_the_rows_take_the_cursor_along() {
        let mut o = Omnibar::default();
        o.open(facts(), Mode::Launch, false);
        o.field.insert("a");
        o.edited();
        let width = Target::Action(Action::MaximizeColumnWidth);
        let at = o.rows().iter().position(|r| r.target == width).unwrap();
        o.select(at);
        o.set_sessions(with_sessions().sessions);
        assert_ne!(o.selected(), at);
        assert_eq!(o.current().unwrap().target, width);

        // The session under the cursor stays there when one lands above it.
        o.open(with_sessions(), Mode::Attach, false);
        let mut more = with_sessions().sessions;
        more.insert(
            0,
            Session {
                id: "s0".into(),
                name: "alpha".into(),
                ..more[1].clone()
            },
        );
        o.set_sessions(more);
        assert_eq!(o.current().unwrap().target, Target::Attach("s2".into()));
    }

    /// `build` is the focused workspace, on fox.
    fn in_the_stack() -> Facts {
        let mut f = with_sessions();
        f.sessions[0] = Session {
            host: "fox".into(),
            workspace: Some(f.workspace),
            ..f.sessions[0].clone()
        };
        f
    }

    #[test]
    fn detach_is_offered_on_a_session_s_workspace_only() {
        let detach = |r: &Row| r.target == Target::Detach;
        let rows = search(&in_the_stack(), "detach");
        let row = rows.iter().find(|r| detach(r)).unwrap();
        assert_eq!(row.meta, "build keeps running on fox");
        assert!(!search(&with_sessions(), "detach").iter().any(detach));
    }

    #[test]
    fn a_session_on_this_machine_is_never_detached() {
        let mut f = in_the_stack();
        for s in &mut f.sessions {
            s.host = "here".into();
        }
        let rows = search(&f, "session");
        assert!(!rows.iter().any(|r| r.target == Target::Detach));
        assert!(rows.iter().any(|r| r.target == Target::End));
    }

    fn on_end() -> Omnibar {
        let mut o = Omnibar::default();
        o.open(in_the_stack(), Mode::Launch, false);
        o.field.insert("session");
        o.edited();
        let end = |r: &Row| r.target == Target::End;
        o.select(o.rows().iter().position(end).unwrap());
        o
    }

    #[test]
    fn ending_a_session_asks_twice() {
        let mut o = on_end();
        assert_eq!(o.current().unwrap().meta, "closes build for every client");
        let before = o.plan().unwrap();
        assert!(before.note.unwrap().text.contains("Asks once more"));
        assert_eq!(o.key(Key::Enter), None);
        let sure = o.plan().unwrap();
        assert_eq!(sure.hints[0], ("enter", "end build for everyone".into()));
        assert!(sure
            .note
            .unwrap()
            .text
            .starts_with("Enter again ends build on fox"));
        assert_eq!(o.key(Key::Enter), Some(Outcome::Run(Target::End)));
        assert!(!search(&with_sessions(), "end session")
            .iter()
            .any(|r| r.target == Target::End));
    }

    #[test]
    fn looking_away_from_an_end_takes_the_first_enter_back() {
        let mut o = on_end();
        o.key(Key::Enter);
        let mut later = in_the_stack().sessions;
        later[0].blocks += 1;
        o.set_sessions(later);
        assert!(o.plan().unwrap().hints[0].1.starts_with("end build"));
        o.key(Key::Up);
        o.key(Key::Down);
        assert_eq!(o.key(Key::Enter), None);
        o.field.insert(" ");
        o.edited();
        let end = |r: &Row| r.target == Target::End;
        o.select(o.rows().iter().position(end).unwrap());
        assert_eq!(o.plan().unwrap().hints[0].1, "end");
    }

    fn provided(tool: &str, order: usize, text: &str, rows: &[(&str, &str)]) -> Provided {
        Provided {
            tool: tool.into(),
            group: tool.into(),
            order,
            text: text.into(),
            rows: rows
                .iter()
                .map(|(id, name)| Found {
                    id: (*id).into(),
                    name: (*name).into(),
                    meta: None,
                    verb: None,
                    note: None,
                    confirm: false,
                })
                .collect(),
        }
    }

    fn the_provided(o: &Omnibar) -> Vec<&Row> {
        o.rows()
            .iter()
            .filter(|r| r.kind == Kind::Provided)
            .collect()
    }

    fn pick(tool: &str, id: &str) -> Target {
        Target::Provider {
            tool: tool.into(),
            id: id.into(),
        }
    }

    #[test]
    fn provider_rows_come_after_every_built_in_group_each_under_its_own_label() {
        let mut o = typed("a");
        let built_in = o.rows().len();
        o.set_provided(provided("second", 2, "a", &[("s1", "Sa")]));
        o.set_provided(provided("first", 1, "a", &[("f1", "Fa"), ("f2", "Fb")]));
        let rows = o.rows();
        assert!(rows[..built_in].iter().all(|r| r.kind != Kind::Provided));
        let groups: Vec<_> = rows[built_in..].iter().map(|r| r.group.as_str()).collect();
        assert_eq!(groups, ["first", "first", "second"]);
        let firsts: Vec<_> = o.firsts().skip(built_in).collect();
        assert_eq!(firsts, [true, false, true]);
        assert_eq!(rows[built_in].target, pick("first", "f1"));
    }

    #[test]
    fn built_in_rows_stay_the_same_nine_with_providers_present() {
        let mut o = typed("a");
        let before = o.rows().to_vec();
        assert_eq!(before.len(), ROWS);
        o.set_provided(provided("store", 0, "a", &[("1", "Alpha"), ("2", "Beta")]));
        assert_eq!(o.rows()[..ROWS], before[..]);
        assert_eq!(the_provided(&o).len(), 2);
    }

    #[test]
    fn a_provider_adds_three_rows_and_all_of_them_six() {
        let mut o = typed("a");
        let built_in = o.rows().len();
        for (i, tool) in ["one", "two", "three"].into_iter().enumerate() {
            let rows = [("1", "a"), ("2", "b"), ("3", "c"), ("4", "d")];
            o.set_provided(provided(tool, i, "a", &rows));
        }
        let groups: Vec<_> = o.rows()[built_in..]
            .iter()
            .map(|r| r.group.as_str())
            .collect();
        assert_eq!(groups, ["one", "one", "one", "two", "two", "two"]);
    }

    #[test]
    fn a_later_provider_loses_what_the_earlier_ones_leave_no_room_for() {
        let mut o = typed("a");
        let rows = [("1", "a"), ("2", "b"), ("3", "c")];
        o.set_provided(provided("one", 0, "a", &rows));
        o.set_provided(provided("two", 1, "a", &rows));
        o.set_provided(provided("three", 2, "a", &rows));
        let counts = |g: &str| the_provided(&o).iter().filter(|r| r.group == g).count();
        assert_eq!((counts("one"), counts("two"), counts("three")), (3, 3, 0));
    }

    #[test]
    fn a_provider_that_answers_again_replaces_its_rows() {
        let mut o = typed("a");
        o.set_provided(provided("store", 0, "a", &[("1", "Alpha")]));
        o.set_provided(provided("store", 0, "a", &[("2", "Beta"), ("3", "Gamma")]));
        let ids: Vec<_> = the_provided(&o).iter().map(|r| r.name.as_str()).collect();
        assert_eq!(ids, ["Beta", "Gamma"]);
        o.set_provided(provided("store", 0, "a", &[]));
        assert!(the_provided(&o).is_empty());
    }

    #[test]
    fn rows_for_another_text_are_not_stored() {
        let mut o = typed("zzqx");
        o.set_provided(provided("store", 0, "zzq", &[("1", "Alpha")]));
        assert!(o.rows().is_empty());
        assert!(o.provided.is_empty());
        o.set_provided(provided("store", 0, "zzqx ", &[("1", "Alpha")]));
        assert!(o.provided.is_empty());
    }

    #[test]
    fn an_edit_drops_provider_rows_for_good_and_a_trailing_space_keeps_them() {
        let mut o = typed("zzqx");
        o.set_provided(provided("store", 0, "zzqx", &[("1", "Alpha")]));
        assert_eq!(the_provided(&o).len(), 1);
        o.field.insert(" ");
        o.edited();
        assert_eq!(the_provided(&o).len(), 1);
        o.field.insert("a");
        o.edited();
        assert!(the_provided(&o).is_empty());
        o.field.backspace();
        o.field.backspace();
        o.edited();
        assert_eq!(o.asking(), Some("zzqx"));
        assert!(the_provided(&o).is_empty());
    }

    #[test]
    fn late_provider_rows_leave_the_cursor_on_its_row_wherever_it_went() {
        let mut o = typed("a");
        o.set_provided(provided("two", 1, "a", &[("1", "Alpha"), ("2", "Beta")]));
        let at = o.rows().len() - 1;
        o.select(at);
        assert_eq!(o.current().unwrap().target, pick("two", "2"));
        o.set_provided(provided("one", 0, "a", &[("9", "Nine")]));
        assert_eq!(o.selected(), at + 1);
        assert_eq!(o.current().unwrap().target, pick("two", "2"));
        o.set_provided(provided("two", 1, "a", &[("2", "Beta")]));
        assert_eq!(o.current().unwrap().target, pick("two", "2"));

        // A row on the built-in side stays where it is.
        o.select(1);
        let on = o.current().unwrap().target.clone();
        o.set_provided(provided("three", 2, "a", &[("7", "Seven")]));
        assert_eq!((o.selected(), &o.current().unwrap().target), (1, &on));
    }

    #[test]
    fn late_provider_rows_keep_the_window_tab_picked() {
        let mut o = typed("libre");
        o.key(Key::Tab);
        assert_eq!(o.plan().unwrap().target, Target::Window(1));
        o.set_provided(provided("store", 0, "libre", &[("1", "Libre thing")]));
        assert_eq!(o.plan().unwrap().target, Target::Window(1));
    }

    #[test]
    fn late_provider_rows_keep_an_enter_already_pressed() {
        let mut o = typed("power off");
        assert_eq!(o.key(Key::Enter), None);
        o.set_provided(provided("store", 0, "power off", &[("1", "Power tool")]));
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Run(Target::Action(Action::PowerOff)))
        );
    }

    #[test]
    fn with_no_built_in_match_enter_runs_the_provider_s_first_row() {
        let mut o = typed("zzqx");
        assert!(o.rows().is_empty());
        o.set_provided(provided(
            "store",
            0,
            "zzqx",
            &[("1", "Alpha"), ("2", "Beta")],
        ));
        assert_eq!(o.selected(), 0);
        assert_eq!(o.key(Key::Enter), Some(Outcome::Run(pick("store", "1"))));
    }

    fn confirming() -> Omnibar {
        let mut o = typed("zzqx");
        let mut p = provided("store", 0, "zzqx", &[("1", "Alpha"), ("2", "Beta")]);
        p.rows[0].verb = Some("install".into());
        p.rows[0].confirm = true;
        o.set_provided(p);
        o
    }

    #[test]
    fn a_row_that_confirms_takes_enter_twice() {
        let mut o = confirming();
        assert_eq!(o.plan().unwrap().note, None);
        assert_eq!(o.key(Key::Enter), None);
        let plan = o.plan().unwrap();
        let note = plan.note.unwrap();
        assert_eq!(note.text, "Enter again to install.");
        assert!(note.warn);
        assert_eq!(plan.hints[0], ("enter", "confirm".to_string()));
        assert_eq!(o.key(Key::Enter), Some(Outcome::Run(pick("store", "1"))));
    }

    #[test]
    fn moving_away_or_typing_takes_the_first_enter_on_a_provider_row_back() {
        let mut o = confirming();
        o.key(Key::Enter);
        o.key(Key::Down);
        o.key(Key::Up);
        assert_eq!(o.plan().unwrap().hints[0], ("enter", "install".to_string()));
        assert_eq!(o.key(Key::Enter), None);
        o.field.insert(" ");
        o.edited();
        assert_eq!(o.plan().unwrap().hints[0], ("enter", "install".to_string()));
        assert_eq!(o.key(Key::Enter), None);
        assert_eq!(o.key(Key::Enter), Some(Outcome::Run(pick("store", "1"))));
    }

    #[test]
    fn a_row_that_does_not_confirm_runs_on_the_first_enter_whatever_its_note_says() {
        let mut o = typed("zzqx");
        let mut p = provided("store", 0, "zzqx", &[("1", "Alpha")]);
        p.rows[0].note = Some("Needs a restart.".into());
        o.set_provided(p);
        assert_eq!(o.key(Key::Enter), Some(Outcome::Run(pick("store", "1"))));
    }

    #[test]
    fn the_plan_of_a_provider_row_is_its_note_and_its_verb() {
        let mut o = typed("zzqx");
        let mut p = provided("store", 0, "zzqx", &[("1", "Alpha"), ("2", "Beta")]);
        p.rows[0].verb = Some("install".into());
        p.rows[0].note = Some("From nixpkgs.".into());
        o.set_provided(p);
        let plan = o.plan().unwrap();
        assert_eq!(plan.target, pick("store", "1"));
        assert_eq!(plan.diagram, None);
        let note = plan.note.unwrap();
        assert_eq!((note.text.as_str(), note.warn), ("From nixpkgs.", false));
        assert_eq!(
            plan.hints,
            [
                ("enter", "install".to_string()),
                ("esc", "close".to_string())
            ]
        );
        o.key(Key::Down);
        let plan = o.plan().unwrap();
        assert_eq!(plan.note, None);
        assert_eq!(plan.hints[0], ("enter", "run".to_string()));
    }

    #[test]
    fn a_provider_row_highlights_what_the_text_matched_and_shows_without_a_match() {
        let mut o = typed("zzqx");
        o.set_provided(provided(
            "store",
            0,
            "zzqx",
            &[("1", "zz-qx tool"), ("2", "Beta")],
        ));
        assert_eq!(o.rows()[0].hits, [0, 1, 3, 4]);
        assert!(o.rows()[1].hits.is_empty());
        assert_eq!(o.rows().len(), 2);
    }

    #[test]
    fn no_other_mode_has_provider_rows() {
        let mut o = typed("zzqx");
        o.set_provided(provided("store", 0, "zzqx", &[("1", "Alpha")]));
        o.switch(Mode::Overview);
        assert!(the_provided(&o).is_empty());
        for mode in [
            Mode::Overview,
            Mode::Rename,
            Mode::Notices,
            Mode::Attach,
            Mode::Hosts,
        ] {
            o.open(facts(), mode, false);
            assert_eq!(o.asking(), None, "{mode:?}");
            o.set_provided(provided("store", 0, "", &[("1", "Alpha")]));
            o.set_provided(provided(
                "store",
                0,
                o.field.text().trim(),
                &[("1", "Alpha")],
            ));
            assert!(the_provided(&o).is_empty(), "{mode:?}");
            assert!(o.provided.is_empty(), "{mode:?}");
        }
    }

    #[test]
    fn nothing_is_asked_or_added_for_an_empty_field() {
        let mut o = typed("");
        assert_eq!(o.asking(), None);
        o.set_provided(provided("store", 0, "", &[("1", "Alpha")]));
        assert!(the_provided(&o).is_empty());
        let o = typed("  zzqx ");
        assert_eq!(o.asking(), Some("zzqx"));
    }

    #[test]
    fn an_address_keeps_its_web_row_first_and_provider_rows_last() {
        let mut o = typed("example.com");
        o.set_provided(provided("store", 0, "example.com", &[("1", "Example")]));
        assert_eq!(o.rows()[0].kind, Kind::Url);
        assert_eq!(o.rows().last().unwrap().target, pick("store", "1"));
        assert_eq!(o.selected(), 0);
    }

    #[test]
    fn opening_the_sheet_again_starts_with_no_provider_rows() {
        let mut o = typed("zzqx");
        o.set_provided(provided("store", 0, "zzqx", &[("1", "Alpha")]));
        o.open(facts(), Mode::Launch, false);
        o.field.insert("zzqx");
        o.edited();
        assert!(the_provided(&o).is_empty());
        assert!(o.provided.is_empty());
    }

    #[test]
    fn a_provider_s_row_is_a_result_and_every_kind_is_listed() {
        assert_eq!(Kind::Provided.word(), "result");
        let arms = |k: Kind| match k {
            Kind::App
            | Kind::Url
            | Kind::Window
            | Kind::Workspace
            | Kind::Mode
            | Kind::Action
            | Kind::Name
            | Kind::Notice
            | Kind::Header
            | Kind::Session
            | Kind::Host
            | Kind::Provided => 12,
        };
        assert_eq!(Kind::ALL.len(), arms(Kind::App));
        let words: std::collections::HashSet<_> = Kind::ALL.iter().map(|k| k.word()).collect();
        assert_eq!(words.len(), Kind::ALL.len());
    }
}
