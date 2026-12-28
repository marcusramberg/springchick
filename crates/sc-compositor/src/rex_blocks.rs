//! Every window a block of its workspace's session. A workspace gets its
//! session when it first needs one. A block for a window that is open, or
//! for something new to show, is asked of that session's server, and a block
//! follows its window when it goes to another workspace ([`place::wants`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::panic::catch_unwind;
use std::path::{Path, PathBuf};
use std::sync::mpsc::SyncSender;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use sc_rex::place::{self, Machine, Row, Shown, Want};
use sc_rex::proto::{wayland::WINDOW, web::PAGE};
use sc_rex::sessions::{Event, HERE};
use sc_rex::verbs::{self, Unmade};
use sc_rex::view::{Block, Kind};
use sc_rex::watch::ASKED;
use sc_rex::wayland::{self, Desktop, Place};
use sc_rex::{link, Control};
use serde_json::{json, Value};
use tracing::{debug, warn};

use crate::layer_shell;
use crate::notices::Said;
use crate::opening::Opening;
use crate::provenance::Origin;
use crate::rex::RexNews;
use crate::rex_hosts::{self, reader, Found};
use crate::rex_watch::{Ask, Make};
use crate::state::{AppToplevel, State};
use crate::ui_state::ToplevelId;
use crate::workspaces::RowId;

/// What a new terminal runs.
const SHELL: &str = "com.superlogical.terminal.shell";

/// None is made later: whoever asked was told then that there is none.
const ANSWER: Duration = Duration::from_secs(5);

/// How long a server may take to open a file, which may be on a slow disk.
const OPENS: Duration = Duration::from_secs(30);

/// How long a server that made no block for a window is let be: one that
/// refused, and one that was away.
const REFUSED: Duration = Duration::from_secs(60);
const AWAY: Duration = Duration::from_secs(2);

/// How long a window whose block was closed has to close before it is taken
/// to stay open, and gets another.
const CLOSES: Duration = Duration::from_secs(3);

/// The app that is the server's file browser: its desktop entry.
pub(crate) const FILES: &str = "springchick-files";

const NO_SERVER: &str = "no Rex server here · a plain terminal";
const NO_WINDOW_BLOCKS: &str =
    "windows are no blocks here · declare springchick's wayland plugin in Rex's init.lua";

pub(crate) static DESKTOP: LazyLock<Desktop> = LazyLock::new(Desktop::here);

/// A terminal app from the catalog, to run in a block of its own labelled
/// with its id, so a launch finds the block again ([`State::rex_app_window`]).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct App {
    pub id: String,
    pub argv: Vec<String>,
    pub cwd: Option<PathBuf>,
}

/// Something new to show in a block.
pub(crate) enum What {
    /// A shell. `cmd` runs in its place when no block comes of it: the
    /// terminal key's own command.
    Shell {
        cmd: Option<String>,
    },
    App(App),
    /// A web page. `reply` hears how it went; without one the browser opens
    /// a page that no block comes of.
    Page {
        url: String,
        reply: Option<SyncSender<String>>,
    },
    /// A file or a directory, in the block the server chooses for it. `ours`,
    /// it is on this machine.
    File {
        path: String,
        ours: bool,
        reply: Option<SyncSender<String>>,
    },
}

impl What {
    /// The flavor a server may not have.
    fn needs(&self) -> Option<&'static str> {
        matches!(self, What::Page { .. }).then_some(PAGE)
    }

    /// Whether it opens on none but a workspace of this machine.
    fn is_ours(&self) -> bool {
        matches!(self, What::App(_) | What::File { ours: true, .. })
    }
}

struct Making {
    what: What,
    opening: Opening,
    /// The workspace it was asked on.
    row: RowId,
    /// The session whose server was asked for the block.
    session: Option<String>,
}

/// A session being looked for or made for a workspace: the one that is
/// `known`, or one called as the workspace was then.
#[derive(Clone)]
struct Founding {
    endpoint: String,
    host: String,
    known: Option<String>,
    name: String,
    needs: Option<&'static str>,
}

#[derive(Default)]
pub(crate) struct Blocks {
    /// By the number each was asked as.
    makings: BTreeMap<u64, Making>,
    /// The windows a block was asked for, each in a session, by a label.
    windows: BTreeMap<u64, (ToplevelId, String, String)>,
    founding: HashMap<RowId, Founding>,
    /// Until when this machine's server is asked for no window's block.
    refused: Option<Instant>,
    /// The windows asked to close, their blocks gone.
    shut: HashMap<ToplevelId, Instant>,
    /// What was said and need not be again.
    said: HashSet<String>,
}

impl Blocks {
    /// The sessions a block was asked for in.
    pub(crate) fn asked(&self) -> impl Iterator<Item = &str> {
        let makings = self.makings.values().filter_map(|m| m.session.as_deref());
        let windows = self.windows.values().map(|(_, on, _)| on.as_str());
        makings.chain(windows)
    }

    /// Whether something new was asked for on the workspace.
    pub(crate) fn asked_on(&self, row: RowId) -> bool {
        self.makings.values().any(|m| m.row == row)
    }

    /// How the block is to open that a client labelled `by` made, if that was
    /// for a file asked for here.
    pub(crate) fn opening_of(&self, by: Option<&str>) -> Option<Opening> {
        let mut makings = self.makings.iter();
        let making = makings.find(|(ask, _)| by == Some(&asked_as(**ask)));
        making.map(|(_, making)| making.opening.clone())
    }

    fn lets_be(&self, now: Instant) -> bool {
        self.refused.is_some_and(|until| now < until)
    }
}

/// A new shell block on the server at `endpoint`. The server started before
/// the desktop, so a shell on this machine is told of it here; one on another
/// machine can't reach it.
///
/// With an app, the block runs it directly, with no shell between: Rex
/// resumes a program only when the block's own process is the one that
/// asked. Its PATH is the desktop's, which found it in the catalog.
fn shell_block(endpoint: &str, app: Option<&App>) -> Value {
    let mut block = json!({"flavor": SHELL});
    if sc_rex::remote(endpoint).is_none() {
        let display = std::env::var("WAYLAND_DISPLAY").ok();
        block["options"] = json!({"env": desktop_env(display.as_deref())});
    }
    if let Some(app) = app {
        block["label"] = json!(app.id);
        let options = &mut block["options"];
        options["command"] = json!(app.argv);
        options["shell"] = json!("none");
        options["login"] = json!(false);
        if let Some(cwd) = &app.cwd {
            options["cwd"] = json!(cwd);
        }
        if let Ok(path) = std::env::var("PATH") {
            options["env"]["PATH"] = json!(path);
        }
    }
    block
}

fn desktop_env(display: Option<&str>) -> Value {
    let mut env = json!({
        "XDG_CURRENT_DESKTOP": "springchick",
        "XDG_SESSION_TYPE": "wayland",
        // Asks the client showing the block, termxy.
        "BROWSER": "rex-open",
    });
    if let Some(display) = display {
        env["WAYLAND_DISPLAY"] = json!(display);
    }
    env
}

/// The label of the client that has a file opened for `ask`.
fn asked_as(ask: u64) -> String {
    format!("{ASKED}{}", DESKTOP.key(ask))
}

/// Has the server open what is at `path`, on a connection of its own: nothing
/// else waits for its disk.
fn open_file(
    endpoint: &str,
    ask: u64,
    session: &str,
    path: &str,
) -> Result<(String, Kind), sc_rex::Error> {
    let link = sc_rex::connect(endpoint).map_err(sc_rex::Error::Io)?;
    link.set_timeout(Some(OPENS)).map_err(sc_rex::Error::Io)?;
    let mut control = Control::open_from(link, link::WATCH, &asked_as(ask))?;
    let opened = verbs::open_item(&mut control, session, path);
    control.close();
    opened
}

/// The session `known`, or when its server has none such a new one with no
/// window. None is made there if it lacks the flavor it `needs`.
fn found(asked: &Founding) -> Result<Found, Unmade> {
    let (mut control, all) = reader(&asked.endpoint)?;
    let there = |id: &&String| verbs::sessions(&all).any(|(there, _)| there == **id);
    let (id, view) = match (asked.known.as_ref().filter(there), asked.needs) {
        (Some(id), _) => (id.clone(), verbs::view(&mut control, id)?.0),
        (None, Some(flavor)) if !verbs::makes(&mut control, flavor)? => {
            return Err(Unmade::NoCreator);
        }
        (None, _) => {
            let name = Some(asked.name.as_str()).filter(|name| !name.is_empty());
            let id = verbs::create(&mut control, name)?;
            (id, json!({"label": name}))
        }
    };
    control.close();
    Ok(rex_hosts::found(&asked.host, &asked.endpoint, &id, &view))
}

/// A page's address, or webxy's own for an empty one.
fn page_address(typed: &str) -> Option<String> {
    match typed {
        "about:blank" => Some(typed.to_owned()),
        typed => sc_omnibar::as_url(typed),
    }
}

/// What is called this machine in a sentence.
fn machine(host: &str) -> &str {
    match host {
        HERE => "this machine",
        host => host,
    }
}

/// What the user is told when `why` left them without a terminal on `host`,
/// or with a `plain` one.
fn no_terminal(host: &str, why: &Unmade, plain: bool) -> String {
    match (plain, why) {
        (true, Unmade::Away) => NO_SERVER.to_owned(),
        (true, why) => format!("no Rex session here · {why} · a plain terminal"),
        (false, why) => format!("no terminal on {} · {why}", machine(host)),
    }
}

impl State {
    /// This machine's server, while sessions are made on it.
    fn rex_here(&self) -> Option<String> {
        let here = sc_rex::local_socket().filter(|_| self.rex.local_terminals)?;
        Some(here.to_string_lossy().into_owned())
    }

    /// The server workspace `row`'s windows are blocks on, or are to be.
    fn row_server(&self, row: usize) -> Option<&str> {
        if let Some(session) = self.workspaces.session_at(row) {
            return self.rex_endpoint(session);
        }
        let (rows, _) = self.workspaces.layout();
        let mut shown = rows
            .get(row)?
            .iter()
            .filter_map(|w| self.rex_windows.get(w));
        let kept = shown.find(|s| s.kind.portable());
        let founding = || {
            self.rex
                .blocks
                .founding
                .get(self.workspaces.ids().get(row)?)
        };
        kept.and_then(|s| self.rex_endpoint(&s.session))
            .or_else(|| Some(founding()?.endpoint.as_str()))
    }

    /// The machine of workspace `row`'s session, while it is not answering.
    fn row_cut(&self, row: usize) -> Option<&str> {
        let (id, about) = self.rex_at(row)?;
        let cut = self.rex_state(id, about, Instant::now()).cut();
        cut.then(|| about.machine())
    }

    /// The machine of window `id`: this one, but for what another's server
    /// keeps. A dialog is of the window it belongs to.
    fn machine_of(&self, id: ToplevelId) -> Machine<'_> {
        let shown = self.rex_windows.get(&self.dialog_parent(id).unwrap_or(id));
        let kept = shown.filter(|s| s.kind.portable());
        let server = kept.and_then(|s| self.rex_endpoint(&s.session));
        server.map_or(Machine::Here, Machine::of)
    }

    fn row_machine(&self, row: usize) -> Option<Machine<'_>> {
        let (rows, _) = self.workspaces.layout();
        let taken = !rows.get(row)?.is_empty() || self.workspaces.session_at(row).is_some();
        let server = self.row_server(row).map(Machine::of);
        server.or(taken.then_some(Machine::Here))
    }

    /// Whether window `id` may go to workspace `row` ([`place::may_go`]).
    pub(crate) fn may_move_to(&self, id: ToplevelId, row: usize) -> bool {
        place::may_go(self.machine_of(id), self.row_machine(row))
    }

    /// The workspace for an app of this machine that is asked for on `from`.
    /// None while the last is being made another machine's.
    pub(crate) fn own_row(&self, from: usize) -> Option<usize> {
        let rows = 0..self.workspaces.layout().0.len();
        let rows: Vec<_> = rows.map(|row| self.row_machine(row)).collect();
        place::opens_on(Machine::Here, &rows, from)
    }

    /// The terminal keybinding, whose own command is `cmd`: a shell in the
    /// session of the workspace in view. False leaves the key to its binding.
    pub(crate) fn rex_terminal(&mut self, cmd: &str) -> bool {
        let (_, row) = self.workspaces.layout();
        let server = self.row_server(row).map(str::to_owned);
        let Some(server) = server.or_else(|| self.rex_here()) else {
            return false;
        };
        // With no server either, that is what the user is told.
        let none = sc_rex::remote(&server).is_none() && !Path::new(&server).exists();
        if !none && !self.term_there() {
            return false;
        }
        // A block made on a machine that is not answering opens on a screen
        // nobody is sure of; the workspace's notice already says why.
        if let Some(machine) = self.row_cut(row) {
            let text = format!("{machine} is not answering");
            self.say("rex", Said::News(text));
            return true;
        }
        let cmd = Some(cmd.to_owned());
        self.rex_make(row, What::Shell { cmd }, self.opening_here());
        true
    }

    /// Opens a terminal app from the catalog in a block on this machine.
    /// False leaves it to a plain terminal.
    pub(crate) fn rex_app(&mut self, app: App, opening: Opening) -> bool {
        let asked = self.row_for(&opening);
        let row = self.own_row(asked).unwrap_or(asked);
        let here = self.rex_here().filter(|here| Path::new(here).exists());
        if here.is_none() || self.row_cut(row).is_some() || !self.term_there() {
            return false;
        }
        self.rex_make(row, What::App(app), opening);
        true
    }

    /// Opens `url` as a page of a session, or says why there can be none.
    pub(crate) fn rex_page(
        &mut self,
        url: &str,
        reply: Option<SyncSender<String>>,
        opening: Opening,
    ) -> Result<(), String> {
        let url = page_address(url).ok_or(format!("{url} is not a web address"))?;
        let row = self.row_for(&opening);
        self.row_makes(row)?;
        self.rex_make(row, What::Page { url, reply }, opening);
        Ok(())
    }

    /// Opens the file or directory at `path` as a block of the session of
    /// workspace `row`, on whose machine it is, or says why it can't be; with
    /// no `row`, one of this machine's, on a workspace that is too.
    pub(crate) fn rex_file(
        &mut self,
        path: &str,
        row: Option<usize>,
        reply: Option<SyncSender<String>>,
        opening: Opening,
    ) {
        let own = || self.own_row(self.row_for(&opening));
        let on = row
            .or_else(own)
            .ok_or("no workspace of this machine".into());
        let on = match on.and_then(|on| self.row_makes(on).map(|()| on)) {
            Ok(on) => on,
            Err(why) => return self.unopened(reply, &opening, &why),
        };
        let what = What::File {
            path: path.to_owned(),
            ours: row.is_none(),
            reply,
        };
        self.rex_make(on, what, opening);
    }

    /// Says why a file did not open: to who asked and, as the desktop's opener
    /// shows nobody that, to the person unless an agent did.
    fn unopened(&mut self, reply: Option<SyncSender<String>>, opening: &Opening, why: &str) {
        if let Some(reply) = reply {
            let _ = reply.send(format!("err {why}\n"));
        }
        if !matches!(opening, Opening::Asked(asked) if asked.agent) {
            self.say("rex", Said::News(why.to_owned()));
        }
    }

    /// Opens the home folder on the machine of the workspace it opens on.
    pub(crate) fn rex_files(&mut self, opening: Opening) {
        self.record_launch(FILES);
        let row = Some(self.row_for(&opening));
        self.rex_file("~", row, None, opening);
    }

    /// Whether a block can be asked for on workspace `row`, or why not.
    fn row_makes(&self, row: usize) -> Result<(), String> {
        let here = || self.rex_here().filter(|here| Path::new(here).exists());
        if self.row_server(row).is_none() && here().is_none() {
            return Err("no Rex session on this workspace".into());
        }
        match self.row_cut(row) {
            Some(machine) => Err(format!("{machine} is not answering")),
            None => Ok(()),
        }
    }

    /// A new session on the server the omnibar knows as `key`
    /// ([`sc_omnibar::Host::key`]), on the workspace in view while that is
    /// empty and no session's, else on one of its own.
    pub(crate) fn rex_start_on(&mut self, key: &str) {
        let Some((host, endpoint)) = self.rex_host(key) else {
            return warn!(key, "the Rex server to start a session on is not known");
        };
        let Some(endpoint) = endpoint else {
            let text = format!("{} is not answering", machine(&host));
            return self.say("rex", Said::News(text));
        };
        let (rows, current) = self.workspaces.layout();
        let taken = !rows[current].is_empty() || self.workspaces.session_at(current).is_some();
        let row = if taken { rows.len() - 1 } else { current };
        let id = self.workspaces.ids()[row];
        if self.rex.blocks.founding.contains_key(&id) {
            let text = "a session is on its way already".to_owned();
            return self.say("rex", Said::News(text));
        }
        self.found_session(id, endpoint, host, None);
        self.rex_make(row, What::Shell { cmd: None }, self.opening_here());
    }

    fn rex_make(&mut self, row: usize, what: What, opening: Opening) {
        let ask = self.rex.number();
        let making = Making {
            what,
            opening,
            row: self.workspaces.ids()[row],
            session: None,
        };
        self.rex.blocks.makings.insert(ask, making);
        self.send_making(ask);
    }

    /// Asks for the block once the workspace it goes on has a session. One
    /// whose workspace is gone goes on the one in view, and an app where one
    /// asked for there does.
    fn send_making(&mut self, ask: u64) {
        let Some(making) = self.rex.blocks.makings.get(&ask) else {
            return;
        };
        let ours = making.what.is_ours();
        let row = self.workspaces.index_of(making.row);
        let row = row.unwrap_or(self.workspaces.layout().1);
        let Some(row) = (if ours { self.own_row(row) } else { Some(row) }) else {
            return;
        };
        let id = self.workspaces.ids()[row];
        let Some(making) = self.rex.blocks.makings.get_mut(&ask) else {
            return;
        };
        making.row = id;
        let session = self.workspaces.session_at(row).map(str::to_owned);
        let here = session.and_then(|id| Some((self.rex.attached.get(&id)?, id)));
        let Some((about, session)) = here else {
            if self.rex.blocks.founding.contains_key(&id) {
                return;
            }
            let needs = making.what.needs();
            return match self.rex_here() {
                Some(here) => self.found_session(id, here, HERE.to_owned(), needs),
                None => self.unmade(ask, HERE, Unmade::Away),
            };
        };
        // Its windows are closing: another session takes the workspace then.
        if about.ended.is_some() {
            return;
        }
        let (endpoint, host) = (about.endpoint.clone(), about.host.clone());
        making.session = Some(session.clone());
        let block = match &making.what {
            What::Shell { .. } => shell_block(&endpoint, None),
            What::App(app) => shell_block(&endpoint, Some(app)),
            What::Page { url, .. } => sc_rex::page::block(url),
            What::File { path, .. } => {
                let path = path.clone();
                return self.ask_to_open(endpoint, ask, session, path);
            }
        };
        let make = Make {
            ask: Some(ask),
            key: DESKTOP.key(ask),
            session,
            label: None,
            block,
            until: Some(Instant::now() + ANSWER),
        };
        if !self.ask_for(&endpoint, make) {
            self.unmade(ask, &host, Unmade::Away);
        }
    }

    fn ask_to_open(&mut self, endpoint: String, ask: u64, session: String, path: String) {
        let news = self.rex.teller();
        let open = move || {
            let opened = catch_unwind(|| open_file(&endpoint, ask, &session, &path));
            let opened = opened.map(|opened| opened.map_err(Unmade::unopened));
            let wrong = |_| Err(Unmade::Refused("opening it went wrong".into()));
            let opened = opened.unwrap_or_else(wrong);
            let _ = news.send(RexNews::Opened { ask, opened });
        };
        let spawned = std::thread::Builder::new()
            .name("rex-open".into())
            .spawn(open);
        if let Err(e) = spawned {
            self.rex_opened(ask, Err(Unmade::Refused(e.to_string())));
        }
    }

    /// False with no watch on the server to ask.
    fn ask_for(&self, endpoint: &str, make: Make) -> bool {
        let watch = self.rex.watches.get(endpoint);
        watch.is_some_and(|watch| watch.ask(Ask::Make(Box::new(make))).is_ok())
    }

    /// Has the session of workspace `row` looked for, or one made for it, on
    /// the server at `endpoint`, the one called `host`, unless that is on its
    /// way.
    fn found_session(
        &mut self,
        row: RowId,
        endpoint: String,
        host: String,
        needs: Option<&'static str>,
    ) {
        let at = self.workspaces.index_of(row);
        let Some(at) = at.filter(|_| !self.rex.blocks.founding.contains_key(&row)) else {
            return;
        };
        let founding = Founding {
            endpoint,
            host,
            known: self.workspaces.session_at(at).map(str::to_owned),
            name: self.workspaces.names().swap_remove(at),
            needs,
        };
        let (asked, news) = (founding.clone(), self.rex.teller());
        self.rex.blocks.founding.insert(row, founding);
        let make = move || {
            let founded = catch_unwind(|| found(&asked));
            let wrong = |_| Err(Unmade::Refused("making it went wrong".into()));
            let founded = founded.unwrap_or_else(wrong);
            let _ = news.send(RexNews::Founded { row, founded });
        };
        let spawned = std::thread::Builder::new()
            .name("rex-found".into())
            .spawn(make);
        if let Err(e) = spawned {
            self.rex_founded(row, Err(Unmade::Refused(e.to_string())));
        }
    }

    /// The session found or made for workspace `row` is that workspace's,
    /// unless it has one here by now.
    pub(crate) fn rex_founded(&mut self, row: RowId, founded: Result<Found, Unmade>) {
        let Some(founding) = self.rex.blocks.founding.remove(&row) else {
            return;
        };
        self.needs_render = true;
        let found = match founded {
            Ok(found) => found,
            Err(why) => return self.unfounded(row, &founding, why),
        };
        self.rex.blocks.said.remove(NO_SERVER);
        let at = self.workspaces.index_of(row);
        let at = at.filter(|at| self.rex_at(*at).is_none());
        let name = at.map(|at| self.workspaces.names().swap_remove(at));
        self.attach(found, at.map(|_| row));
        let renamed = name.filter(|name| *name != founding.name);
        if let Some((at, name)) = self.workspaces.index_of(row).zip(renamed) {
            self.rename_workspace(at, &name);
        }
    }

    /// What was to go in the session does without, and a block that came
    /// from another goes back there.
    fn unfounded(&mut self, row: RowId, founding: &Founding, why: Unmade) {
        let lacks = why == Unmade::NoCreator;
        let ours = Machine::of(&founding.endpoint) == Machine::Here;
        if ours && (!lacks || founding.needs == Some(WINDOW)) {
            self.let_be(&why);
        }
        let makings = self.rex.blocks.makings.iter();
        let here = |m: &Making| m.row == row && m.session.is_none();
        let failed =
            makings.filter(|(_, m)| here(m) && (!lacks || m.what.needs() == founding.needs));
        let failed: Vec<u64> = failed.map(|(ask, _)| *ask).collect();
        for ask in failed {
            self.unmade(ask, &founding.host, why.clone());
        }
        let Some(at) = self.workspaces.index_of(row) else {
            return;
        };
        let kept = |w: &&ToplevelId| self.rex_windows.get(w).is_some_and(|s| s.kind.portable());
        let (rows, _) = self.workspaces.layout();
        let kept: Vec<ToplevelId> = rows[at].iter().filter(kept).copied().collect();
        for id in kept {
            self.send_back(id);
        }
    }

    /// Asks this machine's server for no window's block for a while.
    fn let_be(&mut self, why: &Unmade) {
        debug!(%why, "a window is no block");
        let wait = match why {
            Unmade::NoCreator | Unmade::Refused(_) => REFUSED,
            Unmade::Away | Unmade::Gone => AWAY,
        };
        self.rex.blocks.refused = Some(Instant::now() + wait);
        if *why == Unmade::NoCreator {
            self.say_once(NO_WINDOW_BLOCKS.to_owned());
        }
    }

    fn say_once(&mut self, text: String) {
        if self.rex.blocks.said.insert(text.clone()) {
            self.say("rex", Said::News(text));
        }
    }

    /// What was asked as `ask` was not made on `host`: what comes instead.
    fn unmade(&mut self, ask: u64, host: &str, why: Unmade) {
        let Some(Making { what, opening, .. }) = self.rex.blocks.makings.remove(&ask) else {
            return;
        };
        warn!(%why, host, "no Rex block");
        match what {
            What::Shell { cmd } => {
                let cmd = cmd.filter(|_| host == HERE);
                let text = no_terminal(host, &why, cmd.is_some());
                if let Some(cmd) = cmd {
                    let token = self.token_for(opening);
                    crate::keybinds::spawn_command(&cmd, Some(&token), &mut self.keys.children);
                }
                match text == NO_SERVER {
                    true => self.say_once(text),
                    false => self.say("rex", Said::News(text)),
                }
            }
            What::App(app) => self.launch_outside_rex(&app.id, opening),
            What::Page {
                reply: Some(reply), ..
            } => {
                let _ = reply.send(format!("err {why}\n"));
            }
            What::File { reply, .. } => self.unopened(reply, &opening, &why.to_string()),
            What::Page { url, reply: None } => {
                let text = format!("no page · {why}");
                match why {
                    Unmade::NoCreator => self.say_once(text),
                    _ => self.say("rex", Said::News(text)),
                }
                self.browse(&url, opening);
            }
        }
    }

    /// The server's answer to what was asked for as `ask`.
    pub(crate) fn rex_made(&mut self, ask: u64, made: Result<String, sc_rex::Error>) {
        self.needs_render = true;
        let made = made.map_err(Unmade::from);
        if let Some((id, session, label)) = self.rex.blocks.windows.remove(&ask) {
            if let Ok(block) = &made {
                self.know_block(&session, block, label, Kind::Wayland);
            }
            return self.window_made(id, session, made);
        }
        let making = self.rex.blocks.makings.get(&ask);
        let kind = match making.map(|m| &m.what) {
            Some(What::Page { .. }) => Kind::Web,
            _ => Kind::Terminal,
        };
        self.rex_opened(ask, made.map(|block| (block, kind)));
    }

    /// The server's answer to something new that was asked for as `ask`: the
    /// block that shows it, and how.
    pub(crate) fn rex_opened(&mut self, ask: u64, opened: Result<(String, Kind), Unmade>) {
        self.needs_render = true;
        let making = self.rex.blocks.makings.get(&ask);
        let Some(session) = making.and_then(|m| m.session.clone()) else {
            return;
        };
        let (block, kind) = match opened {
            Ok(opened) => opened,
            Err(why) => {
                let about = self.rex.attached.get(&session);
                let host = about.map_or(HERE, |about| &about.host).to_owned();
                return self.unmade(ask, &host, why);
            }
        };
        let Some(Making { what, opening, .. }) = self.rex.blocks.makings.remove(&ask) else {
            return;
        };
        let (mut label, mut reply) = (String::new(), None);
        match what {
            What::Shell { .. } => {}
            What::App(app) => {
                self.record_launch(&app.id);
                label = app.id;
            }
            What::Page { reply: asker, .. } => {
                self.record_launch(sc_rex::page::PROGRAM);
                reply = asker;
            }
            What::File { reply: asker, .. } => reply = asker,
        }
        if let Some(reply) = reply {
            let _ = reply.send(format!("ok {block}\n"));
        }
        self.know_block(&session, &block, label, kind);
        self.rex_open_block(&session, &block, opening);
    }

    fn know_block(&mut self, session: &str, block: &str, label: String, kind: Kind) {
        let (session, id) = (session.to_owned(), block.to_owned());
        self.rex.open.insert((session.clone(), id.clone()));
        let block = Block {
            id,
            label,
            kind,
            over: None,
            alone: true,
        };
        self.rex_take(Event::Made { session, block });
    }

    /// Window `id` is the block made for it, if its workspace is that session
    /// still and it took no block that was there.
    fn window_made(&mut self, id: ToplevelId, session: String, made: Result<String, Unmade>) {
        let block = match made {
            Ok(block) => block,
            Err(why) => {
                if self.rex.attached.contains_key(&session) {
                    self.let_be(&why);
                }
                return;
            }
        };
        let on = self.workspaces.row_of_any(&[id]);
        let on = on.and_then(|row| self.workspaces.session_at(row));
        if on != Some(session.as_str()) || self.rex_windows.contains_key(&id) {
            return;
        }
        let kind = Kind::Wayland;
        let shown = Shown {
            session,
            block,
            kind,
        };
        self.rex_windows.insert(id, shown);
        self.rex_stacked(id);
        self.rex_reordered(id);
    }

    /// The place of the window that `id` stands for ([`Sessions::empty`]).
    ///
    /// [`Sessions::empty`]: sc_rex::sessions::Sessions::empty
    pub(crate) fn empty_place(&self, id: ToplevelId) -> Option<&Place> {
        let shown = self.rex_windows.get(&id);
        let shown = shown.filter(|_| self.is_placeholder(id))?;
        self.rex.attached.empty(&shown.session, &shown.block)
    }

    /// Opens the app again whose window was where placeholder `id` is. False
    /// if there is none to open from here.
    pub(crate) fn reopen_app(&mut self, id: ToplevelId) -> bool {
        let Some(Place { app, name, .. }) = self.empty_place(id).cloned() else {
            return false;
        };
        if self.launching.iter().any(|launch| launch.app_id == app) {
            return true;
        }
        if !self.app_catalog.contains_key(&app) {
            let text = format!("{} is no longer installed", name.unwrap_or(app));
            self.say("rex", Said::News(text));
            return true;
        }
        let opening = self.opening_by(Origin::Window(id), true);
        self.spawn_instance(&app, self.last_origin, opening);
        true
    }

    /// Window `id` is the block from now on that placeholder `of` showed.
    pub(crate) fn take_block(&mut self, id: ToplevelId, of: ToplevelId) {
        let Some(shown) = self.rex_windows.remove(&of) else {
            return;
        };
        let (label, kind) = (self.window_label(id), Kind::Wayland);
        self.know_block(&shown.session, &shown.block, label, kind.clone());
        self.rex_windows.insert(id, Shown { kind, ..shown });
    }

    /// Tells this machine's server which of its blocks are windows here.
    fn rex_show(&mut self) {
        let ours = self.rex_windows.values();
        let ours = ours.filter(|s| s.kind == Kind::Wayland);
        let ours: BTreeSet<_> = ours.map(|s| (s.session.clone(), s.block.clone())).collect();
        let mut watches = self.rex.watches.iter_mut();
        let here = watches.find(|(endpoint, _)| sc_rex::remote(endpoint).is_none());
        if let Some((_, watch)) = here.filter(|(_, watch)| watch.shows != ours) {
            let _ = watch.ask(Ask::Show(ours.clone()));
            watch.shows = ours;
        }
    }

    /// The window's app, as its server is told it.
    pub(crate) fn window_app(&self, id: ToplevelId) -> &str {
        let Some(Some(tl)) = self.toplevels.get(id) else {
            return "";
        };
        match tl.app_id.starts_with("unknown_") {
            true => &tl.wl_app_id,
            false => &tl.app_id,
        }
    }

    fn window_label(&self, id: ToplevelId) -> String {
        wayland::label(&self.toplevel_title(id), self.window_app(id))
    }

    /// Tells the server at `endpoint` what the windows it has blocks for are
    /// called now.
    pub(crate) fn rex_titles(&mut self, endpoint: &str) {
        let ours =
            |s: &Shown| s.kind == Kind::Wayland && self.rex_endpoint(&s.session) == Some(endpoint);
        let shown = self.rex_windows.iter().filter(|(_, s)| ours(s));
        let titles = shown.map(|(id, s)| Event::Title {
            session: s.session.clone(),
            block: s.block.clone(),
            label: self.window_label(*id),
        });
        for title in titles.collect::<Vec<_>>() {
            self.rex_take(title);
        }
    }

    /// Once per loop turn: asks for what the workspaces lack to be their
    /// sessions' blocks through and through.
    pub(crate) fn rex_settle(&mut self, now: Instant) {
        let closing = |at: &mut Instant| now.saturating_duration_since(*at) < CLOSES;
        self.rex.blocks.shut.retain(|_, at| closing(at));
        self.fill_places();
        for want in self.rex_wants() {
            match want {
                (row, Want::Session { with, .. }) => self.session_for_windows(row, with, now),
                (_, Want::Block(id, session)) => self.block_for_window(id, session, now),
                (_, Want::Move(id, to)) => self.block_to(id, to),
                (_, Want::Drop(id)) => drop(self.rex_windows.remove(&id)),
            }
        }
        let waiting = self.rex.blocks.makings.iter();
        let waiting = waiting.filter(|(_, m)| m.session.is_none());
        for ask in waiting.map(|(ask, _)| *ask).collect::<Vec<_>>() {
            self.send_making(ask);
        }
        self.rex_show();
    }

    /// What each workspace wants, by its id. A window counts once it has
    /// drawn or taken a place, and no more once it was asked to close or its
    /// workspace's session is ending. A dialog is part of the window it belongs
    /// to, and another machine's session holds none of this one's.
    fn rex_wants(&self) -> Vec<(RowId, Want)> {
        if self.rex.attached.is_empty() && !self.rex.restored {
            return Vec::new();
        }
        let counts = |row: usize, id: ToplevelId| {
            let tl = self.toplevels.get(id).and_then(Option::as_ref);
            let there = |tl: &AppToplevel| {
                layer_shell::is_mapped(tl.surface.wl_surface())
                    || self.rex_windows.contains_key(&id)
            };
            tl.is_some_and(|tl| !tl.dialog && there(tl))
                && !self.rex.blocks.shut.contains_key(&id)
                && self.may_move_to(id, row)
        };
        let ending = |row| {
            let about = self.rex_at(row).map(|(_, about)| about);
            about.is_some_and(|about| about.ended.is_some())
        };
        let (rows, _) = self.workspaces.layout();
        let windows = rows.iter().enumerate().map(|(row, windows)| {
            let windows = windows.iter().filter(|w| !ending(row) && counts(row, **w));
            windows.copied().collect()
        });
        let windows: Vec<Vec<ToplevelId>> = windows.collect();
        let rows = windows.iter().enumerate().map(|(row, windows)| Row {
            session: self.workspaces.session_at(row),
            windows,
        });
        let rows: Vec<Row> = rows.collect();
        let held = |s: &Shown| self.rex.attached.has(&s.session, &s.block);
        let wants = place::wants(&rows, &self.rex_windows, held);
        let ids = self.workspaces.ids();
        let row = |want: &Want| match want {
            Want::Session { row, .. } => ids[*row],
            _ => self.workspaces.current_id(),
        };
        wants.into_iter().map(|want| (row(&want), want)).collect()
    }

    /// Where a block went, its server keeps the session. Windows alone get
    /// one on this machine, once its sessions of before are back.
    fn session_for_windows(&mut self, row: RowId, with: Option<String>, now: Instant) {
        let on = match with {
            Some(session) => {
                let about = self.rex.attached.get(&session);
                about.map(|about| (about.endpoint.clone(), about.host.clone(), None))
            }
            None => self
                .rex_here()
                .filter(|_| self.rex.restored && !self.rex.blocks.lets_be(now))
                .map(|here| (here, HERE.to_owned(), Some(WINDOW))),
        };
        if let Some((endpoint, host, needs)) = on {
            self.found_session(row, endpoint, host, needs);
        }
    }

    fn block_for_window(&mut self, id: ToplevelId, session: String, now: Instant) {
        let blocks = &self.rex.blocks;
        let mut asked = blocks.windows.values();
        if asked.any(|(window, on, _)| *window == id && *on == session) {
            return;
        }
        let endpoint = self.rex_endpoint(&session).map(str::to_owned);
        let Some(endpoint) = endpoint.filter(|_| !blocks.lets_be(now)) else {
            return;
        };
        let ask = self.rex.number();
        let app = self.window_app(id);
        let name = self.app_catalog.get(app).map(|entry| entry.name.as_str());
        let make = Make {
            ask: Some(ask),
            key: DESKTOP.key(ask),
            session: session.clone(),
            label: Some(name.unwrap_or(app).to_owned()),
            block: DESKTOP.block(app, name, &self.toplevel_title(id)),
            until: None,
        };
        if self.ask_for(&endpoint, make) {
            let asked = (id, session, self.window_label(id));
            self.rex.blocks.windows.insert(ask, asked);
        }
    }

    fn block_to(&mut self, id: ToplevelId, to: String) {
        let Some(Shown { session, block, .. }) = self.rex_windows.get(&id).cloned() else {
            return;
        };
        let endpoint = self.rex_endpoint(&session);
        if endpoint != self.rex_endpoint(&to) {
            return self.rex_stayed(id);
        }
        if endpoint.is_some_and(|on| !self.rex.attached.is_moving(on, &block)) {
            self.rex_take(Event::Move { session, block, to });
        }
    }

    /// The block of window `id` did not go along to another workspace: the
    /// window goes back to it, but for an app's, which gets another block.
    pub(crate) fn rex_stayed(&mut self, id: ToplevelId) {
        match self.is_kept_by_rex(id) {
            true => self.send_back(id),
            false => drop(self.rex_windows.remove(&id)),
        }
    }

    /// Closes the window of a block that is gone. One still on its way is
    /// closed as it comes.
    pub(crate) fn rex_shut(&mut self, session: &str, block: &str) {
        let Some(id) = self.rex_window(session, block) else {
            return;
        };
        self.rex.blocks.shut.insert(id, Instant::now());
        self.ask_to_close(id);
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;

    use sc_rex::proto::terminal::CREATOR;

    use super::*;
    use crate::opening::Asked;

    /// What comes of `session:mail` on a server that has the sessions `has`
    /// and hangs up when it is asked `hangs_up`, and what it was asked.
    fn look(has: &'static [&str], hangs_up: &'static str) -> (Result<Found, Unmade>, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("rex.sock");
        let server = UnixListener::bind(&socket).unwrap();
        let serve = move || {
            let mut asked = Vec::new();
            sc_rex::fake::serve(server.accept().unwrap().0, |msg| {
                let method = msg["method"].as_str().unwrap();
                asked.push(method.to_owned());
                let listed = |id| json!({"session_id": id, "label": "mail"});
                let block = json!({"block_id": "block:1", "creator_name": CREATOR});
                let window = json!({"window_id": "window:1", "layers": [{"blocks": [block]}]});
                let answer = match method {
                    "session.attach_all" => {
                        json!({"sessions": has.iter().map(listed).collect::<Vec<_>>()})
                    }
                    "session.view" => json!({"label": "post", "windows": [window]}),
                    _ => json!({"session_id": "session:new"}),
                };
                (method != hangs_up).then(|| json!({"payload": answer}))
            });
            asked
        };
        let asked = std::thread::spawn(serve);
        let founding = Founding {
            endpoint: socket.to_str().unwrap().to_owned(),
            host: HERE.to_owned(),
            known: Some("session:mail".to_owned()),
            name: "mail".to_owned(),
            needs: None,
        };
        (found(&founding), asked.join().unwrap())
    }

    #[test]
    fn the_session_a_workspace_is_comes_with_its_blocks_as_its_server_has_it() {
        let (found, asked) = look(&["session:twin", "session:mail"], "");
        let Found {
            session, blocks, ..
        } = found.unwrap();
        assert_eq!(session.id, "session:mail");
        assert_eq!(session.name, "post");
        assert_eq!(blocks[0].id, "block:1");
        assert_eq!(asked, ["session.attach_all", "session.view"]);
    }

    #[test]
    fn a_session_is_made_only_once_the_server_says_that_it_lacks_the_one_known() {
        let (found, asked) = look(&["session:twin"], "");
        let made = found.unwrap();
        assert_eq!(made.session.id, "session:new");
        assert_eq!(made.session.name, "mail");
        assert_eq!(asked, ["session.attach_all", "session.create"]);
        for hangs_up in ["session.attach_all", "session.view"] {
            let (found, asked) = look(&["session:mail"], hangs_up);
            assert_eq!(found.err(), Some(Unmade::Away));
            assert_eq!(asked.last().unwrap(), hangs_up);
        }
    }

    #[test]
    fn only_a_shell_on_this_machine_is_told_of_the_desktop() {
        let here = shell_block("/run/user/1000/rex/server.sock", None);
        assert_eq!(here["flavor"], SHELL);
        assert_eq!(here["options"]["env"]["BROWSER"], "rex-open");
        let away = shell_block("https://fox.example.ts.net:7297", None);
        assert_eq!(away, json!({"flavor": SHELL}));
    }

    #[test]
    fn an_app_runs_bare_in_a_block_labelled_with_its_id() {
        let app = App {
            id: "mju".into(),
            argv: vec!["mju".into(), "resume".into()],
            cwd: Some("/music".into()),
        };
        let block = shell_block("/run/user/1000/rex/server.sock", Some(&app));
        assert_eq!(block["label"], "mju");
        assert_eq!(block["options"]["command"], json!(["mju", "resume"]));
        assert_eq!(block["options"]["shell"], "none");
        assert_eq!(block["options"]["login"], false);
        assert_eq!(block["options"]["cwd"], "/music");
        assert_eq!(block["options"]["env"]["BROWSER"], "rex-open");
    }

    #[test]
    fn a_shell_is_told_the_display_there_is() {
        let env = desktop_env(Some("springchick-3"));
        assert_eq!(env["WAYLAND_DISPLAY"], "springchick-3");
        assert!(desktop_env(None).get("WAYLAND_DISPLAY").is_none());
    }

    #[test]
    fn a_missing_terminal_says_where_and_why_and_what_came_instead() {
        let refused = Unmade::Refused("too many sessions".into());
        assert_eq!(
            no_terminal(HERE, &Unmade::Away, true),
            "no Rex server here · a plain terminal"
        );
        assert_eq!(
            no_terminal(HERE, &refused, true),
            "no Rex session here · too many sessions · a plain terminal"
        );
        assert_eq!(
            no_terminal(HERE, &refused, false),
            "no terminal on this machine · too many sessions"
        );
        assert_eq!(
            no_terminal("mtop", &Unmade::Away, false),
            "no terminal on mtop · the Rex server is not answering"
        );
    }

    #[test]
    fn it_is_said_what_to_do_about_a_server_without_the_wayland_plugin() {
        assert_eq!(
            NO_WINDOW_BLOCKS,
            "windows are no blocks here · \
             declare springchick's wayland plugin in Rex's init.lua"
        );
    }

    #[test]
    fn a_page_is_a_web_address_or_a_blank_one() {
        let address = |typed: &str| page_address(typed);
        assert_eq!(address("about:blank").as_deref(), Some("about:blank"));
        let site = address("example.org").unwrap();
        assert!(site.starts_with("https://example.org"), "{site}");
        assert_eq!(address("about:config"), None);
        assert_eq!(address("two words"), None);
    }

    #[test]
    fn a_page_needs_a_server_with_the_web_plugin_and_a_terminal_any() {
        let page = What::Page {
            url: "https://example.org/".into(),
            reply: None,
        };
        assert_eq!(page.needs(), Some(PAGE));
        assert_eq!(What::Shell { cmd: None }.needs(), None);
    }

    #[test]
    fn the_block_of_a_file_opens_as_the_file_was_asked_for_whoever_tells_of_it() {
        let asked = Asked {
            there: true,
            ..Asked::default()
        };
        let making = Making {
            what: What::File {
                path: "/a".into(),
                ours: true,
                reply: None,
            },
            opening: Opening::Asked(asked),
            row: RowId(1),
            session: None,
        };
        let blocks = Blocks {
            makings: BTreeMap::from([(7, making)]),
            ..Blocks::default()
        };
        let there = |by: &str| match blocks.opening_of(Some(by)) {
            Some(Opening::Asked(asked)) => asked.there,
            _ => false,
        };
        assert!(there(&asked_as(7)));
        assert!(!there(&asked_as(8)) && !there("block:7"));
    }
}
