//! Rex sessions as workspaces. A session's terminal blocks, and its web
//! pages ([`crate::rex_page`]), open as windows on a workspace of the
//! session's own. The server keeps the session:
//! closing the windows detaches from it and ends nothing.
//!
//! Servers (this machine's, the hosts in its server's list, and the
//! tailnet's) are asked side by side on a thread ([`search`]); the
//! compositor only reads the last answer.
//! A thread per attached server ([`watch_server`]) reads its sessions once
//! and then takes the server's events, and ends a session.
//!
//! Everything those threads say comes as [`RexNews`] on one channel the
//! event loop waits on, and [`State::rex_news`] takes each as it comes.

use std::collections::{HashMap, HashSet, VecDeque};
use std::error::Error;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::panic::catch_unwind;
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, SendError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use sc_layout::Rect;
use sc_omnibar::{Host, HostSource, Reach, Session};
use sc_rex::hosts::{self, Listed};
use sc_rex::link;
use sc_rex::place::{
    block_slot, block_target, is_remote_workspace, local_opening, may_move_to, remote_blocks,
    shuts_out,
};
use sc_rex::probe::{self, Answer, Memory, Server};
use sc_rex::proto::Incoming;
use sc_rex::sessions::{self, Arrange, Attached, Event, Sessions, HERE};
use sc_rex::verbs::{self, Went};
use sc_rex::view::Kind;
use sc_rex::watch::{Effect as Call, Input, Seen};
use sc_rex::Control;
use serde_json::{json, Value};
use tracing::{debug, info, warn};

use crate::columns::Mark;
use crate::notices::Said;
use crate::state::State;
use crate::ui_state::{self, ToplevelId};
use crate::workspaces::RowId;

/// What every Rex block's window is a window of.
pub(crate) const REX_APP_ID: &str = "rex";

/// What a new block runs.
const SHELL: &str = "com.superlogical.terminal.shell";

/// How often, and how many times, the sessions here are asked for on start:
/// the server may come up after the compositor.
const RESTORE_EVERY: Duration = Duration::from_secs(2);
const RESTORE_TRIES: u32 = 15;

/// How long a block that refused a key shakes, and how far, logical px.
const SHAKE: Duration = Duration::from_millis(260);
const SHAKE_REACH: f32 = 3.0;

/// One breath of a dot that is in progress.
const BREATH: Duration = Duration::from_millis(1600);

/// For each call a watch makes.
const WATCH_TIMEOUT: Duration = Duration::from_secs(2);

/// For each call to a server, on the search thread.
const TIMEOUT: Duration = Duration::from_secs(3);

/// How long a search waits for the servers it asked. One that answers later
/// is still kept as a server for the next.
const ANSWER: Duration = Duration::from_secs(5);

/// A search out this long has hung somewhere no timeout reaches, and the
/// next one stops waiting for it.
const GIVE_UP: Duration = Duration::from_secs(60);

/// How long before this machine's server is asked for its hosts again.
const HOSTS_RETRY: Duration = Duration::from_secs(5);

/// A session some server reported, and what attaching it takes.
#[derive(Clone)]
pub(crate) struct Found {
    session: Session,
    /// For [`sc_rex::connect`].
    endpoint: String,
    /// Its blocks that are shown, in the session's order.
    blocks: Vec<sc_rex::view::Block>,
}

/// A terminal app from the catalog, to run in a block of its own labelled
/// with its id, so a launch finds the block again ([`State::rex_app_window`]).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct App {
    pub id: String,
    pub argv: Vec<String>,
    pub cwd: Option<std::path::PathBuf>,
}

/// A session being made for the terminal key, the omnibar or an app.
struct Creating {
    /// Runs instead when no session comes: the terminal key's own command.
    cmd: Option<String>,
    /// The app it is made for, launched outside Rex when no session comes.
    app: Option<String>,
    /// The workspace it was asked on, when that was empty.
    home: Option<RowId>,
    /// The server's label.
    host: String,
}

/// A server a search asks every time, and how springchick knows it.
#[derive(Clone)]
struct Named {
    server: Server,
    source: HostSource,
    /// What it is known by: its id in the host list, or this machine's socket.
    key: String,
}

/// What the threads asking this machine's server about its hosts tell.
pub(crate) enum HostsTold {
    Listed(Vec<Listed>),
    /// The id of the host the omnibar added.
    Added(String),
    /// A call failed: what to say.
    Failed(String),
}

/// A server as the last search left it, and where it answered.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Reached {
    host: Host,
    endpoint: Option<String>,
}

/// What a search found: the sessions, and the servers to start one on.
#[derive(Default)]
pub(crate) struct Answers {
    sessions: Vec<Found>,
    hosts: Vec<Reached>,
}

/// How making a session went.
pub(crate) enum Created {
    Session(Found),
    /// Nothing answered as a Rex server.
    NoServer(String),
    /// The server gave no session to open; one it made was ended again.
    Failed(String),
}

/// What the compositor sends its watch thread.
enum Ask {
    /// What the sessions ask of their server.
    Session(sessions::Ask),
    /// A new shell block in the session: made on the watch's connection,
    /// which is already attached and spared the dial-and-handshake a fresh
    /// one costs. With an app, the block runs it.
    NewBlock(String, Option<App>),
    /// A new web page on `url` in the session, in a window of its own as a
    /// new shell is; asked as `ask`. Its asker is told there is none at
    /// `until`, and none is made after.
    NewPage {
        ask: u64,
        session: String,
        url: String,
        until: Instant,
    },
}

/// What a watch tells. A failure comes as the words to say.
pub(crate) enum Told {
    /// The server answered a beat, this fast.
    Heard(Duration),
    /// The followed sessions: on each beat, and when an event changed them.
    Seen(Seen),
    /// The session asked to end.
    Ended(String, Result<(), String>),
    /// The session had no window left, and the watch ended it.
    Emptied(String),
    /// The label asked for the session went to its server, or failed to.
    Labelled(String),
    /// Where the block asked to move went, or why it stayed.
    Moved(String, Result<Went, String>),
    /// The blocks asked for in a session, or why none came.
    /// With the id of the app the block was for.
    Made(Made, Option<String>),
    /// The page asked for as `ask`, or why none came.
    Paged { ask: u64, made: Made },
}

/// Everything a Rex thread tells the compositor.
pub(crate) enum RexNews {
    /// What this machine's server's host list is, or what asking it did.
    Hosts(HostsTold),
    /// What search `search` has heard so far.
    Answers { search: u64, answers: Answers },
    /// Search `search` is over.
    Searched(u64),
    /// This machine's sessions, asked for on start.
    Restored(Vec<Found>),
    /// How making the session asked for as `ask` went.
    Created { ask: u64, created: Created },
    /// What the server's watch `watch` tells, in the order it came about.
    Watch {
        endpoint: String,
        watch: u64,
        told: Told,
    },
    /// What a web block's forward tells.
    Web(crate::web::Told),
}

/// The channel the Rex threads tell on. Each sends on a clone of `tell`,
/// and the event loop takes `told`.
pub(crate) struct News {
    tell: calloop::channel::Sender<RexNews>,
    told: Option<calloop::channel::Channel<RexNews>>,
}

impl Default for News {
    fn default() -> Self {
        let (tell, told) = calloop::channel::channel();
        News {
            tell,
            told: Some(told),
        }
    }
}

/// A watch's end of the channel.
struct Teller {
    news: calloop::channel::Sender<RexNews>,
    endpoint: String,
    watch: u64,
}

impl Teller {
    fn tell(&self, told: Told) {
        let _ = self.news.send(RexNews::Watch {
            endpoint: self.endpoint.clone(),
            watch: self.watch,
            told,
        });
    }
}

/// What a watch thread is asked. A byte on `wake` has it look.
struct Asks {
    asks: Sender<Ask>,
    wake: UnixStream,
}

impl Asks {
    fn send(&self, ask: Ask) -> Result<(), SendError<Ask>> {
        self.asks.send(ask)?;
        let _ = (&self.wake).write(&[0]);
        Ok(())
    }
}

/// The thread following one server's sessions attached from here.
struct Watch {
    /// The sessions to follow, and anything else. Dropped, the thread ends.
    ask: Asks,
    /// What it tells is marked with; a watch before it may still be telling.
    id: u64,
}

/// What making a block came to: the session and the new blocks' ids.
pub(crate) type Made = Result<(String, Vec<String>), String>;

#[derive(Default)]
pub(crate) struct Rex {
    found: Vec<Found>,
    /// The servers the last search reached, or knew of.
    reached: Vec<Reached>,
    news: News,
    /// The last number given to a search, an ask or a watch.
    numbered: u64,
    /// The search in flight, and when it went out.
    search: Option<(u64, Instant)>,
    /// A host was added while a search was out: another goes when it ends.
    search_again: bool,
    /// This machine's server's host list, asked on every search.
    hosts: Vec<Named>,
    /// That list is followed, from the first turn on.
    hosts_followed: bool,
    /// The host just added, for an open omnibar to go to.
    added: Option<String>,
    /// What each server answered; only search threads lock it.
    memory: Arc<Mutex<Memory>>,
    /// The terminal key makes a session on this machine's server.
    local_terminals: bool,
    pub(crate) term: crate::term_link::TermLink,
    pub(crate) pages: crate::rex_page::Pages,
    /// By the number each was asked as.
    creating: HashMap<u64, Creating>,
    /// By session id: the empty workspace it was made on.
    homes: HashMap<String, RowId>,
    /// That no server answers here was said, and none has since.
    said_no_server: bool,
    /// This machine's sessions were asked for, once on start.
    restore_asked: bool,
    /// New blocks' windows not yet placed, opening beside the focused one.
    beside: HashSet<ToplevelId>,
    /// The sessions attached here, and what is moving of
    /// them: what the watches tell goes in, and what to do comes out.
    attached: Sessions,
    /// By endpoint.
    watches: HashMap<String, Watch>,
    /// The session and block of each window, here or on its way, that the
    /// sessions are yet to be told went.
    open: HashSet<(String, String)>,
    /// The block that refused a key, and when.
    shake: Option<(ToplevelId, Instant)>,
    /// What the last frame was told to draw.
    drawn: Option<RexView>,
    marked: Vec<Option<Mark>>,
}

impl Rex {
    pub(crate) fn with_config(config: &sc_config::Rex) -> Rex {
        let mut rex = Rex::default();
        rex.set_config(config);
        rex
    }

    pub(crate) fn set_config(&mut self, config: &sc_config::Rex) {
        self.local_terminals = config.local_terminals;
    }

    /// The threads' news, for the event loop to wait on; once.
    pub(crate) fn take_news(&mut self) -> Option<calloop::channel::Channel<RexNews>> {
        self.news.told.take()
    }

    /// For a thread that is no Rex thread to tell on the same channel.
    pub(crate) fn teller(&self) -> calloop::channel::Sender<RexNews> {
        self.news.tell.clone()
    }

    fn number(&mut self) -> u64 {
        self.numbered += 1;
        self.numbered
    }

    /// Takes the server's list: a host no longer in it is not known any more,
    /// nor is a tailnet machine that is now a listed host.
    fn set_listed(&mut self, listed: &[Listed]) {
        let named = listed.iter().map(|host| Named {
            server: host.server(),
            source: HostSource::Listed(host.source.clone()),
            key: host.id.clone(),
        });
        self.hosts = named.collect();
        let listed = |r: &Reached| self.hosts.iter().any(|n| n.key == r.host.key);
        let at = |r: &Reached| {
            self.hosts
                .iter()
                .any(|n| names(&n.server).any(|name| r.host.names.contains(&name)))
        };
        self.reached.retain(|r| match r.host.source {
            HostSource::Here => true,
            HostSource::Tailnet => !at(r),
            HostSource::Listed(_) => listed(r),
        });
    }
}

/// The machine names a server answers at.
fn names(server: &Server) -> impl Iterator<Item = String> + '_ {
    let endpoints = server.endpoints.iter();
    endpoints.filter_map(|e| sc_rex::remote(e).map(|(name, _)| name))
}

/// The host `entry` names (by key, label or address) to remove from the
/// list, or why the omnibar can't: a declared host is its config's.
fn forgettable<'a>(hosts: &'a [Host], entry: &str) -> Result<&'a Host, String> {
    let named = |h: &&Host| h.key == entry || h.label == entry || h.is(entry);
    let listed = |h: &&Host| matches!(h.source, HostSource::Listed(_));
    match hosts.iter().filter(listed).find(named) {
        Some(Host {
            source: HostSource::Listed(Some(at)),
            label,
            ..
        }) => Err(format!("{label} is declared in the Rex server's {at}")),
        Some(host) => Ok(host),
        None => Err(format!("{entry} is not in the host list")),
    }
}

/// What a frame draws of the sessions in view, physical px.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RexView {
    /// The blocks of a workspace whose machine is not answering: they keep
    /// their last screen, dimmed.
    pub stale: Vec<Rect>,
    pub notice: Option<Notice>,
    /// What the notice is centred in.
    pub area: Rect,
}

/// Over a workspace whose machine is not answering.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Notice {
    Reconnecting { host: String, secs: u64 },
    Offline { host: String, since: String },
}

type Failure = Box<dyn Error + Send + Sync>;

fn dial(endpoint: &str) -> Result<Control<sc_rex::Link>, sc_rex::Error> {
    let link = sc_rex::connect(endpoint).map_err(sc_rex::Error::Io)?;
    link.set_timeout(Some(TIMEOUT)).map_err(sc_rex::Error::Io)?;
    Control::open(link, "springchick", None)
}

/// A connection to `endpoint` that joins no session, and what it listed.
fn reader(endpoint: &str) -> Result<(Control<sc_rex::Link>, Value), sc_rex::Error> {
    let mut control = dial(endpoint)?;
    let (all, _) = verbs::attach_all(&mut control)?;
    Ok((control, all))
}

/// Session `id` as its `view` shows it; `None` when nothing could be shown.
fn found(host: &str, endpoint: &str, id: &str, view: &Value) -> Option<Found> {
    let blocks = sc_rex::view::blocks(view);
    if blocks.is_empty() {
        return None;
    }
    Some(Found {
        session: Session {
            id: id.to_owned(),
            name: view["label"].as_str().unwrap_or_default().to_owned(),
            host: host.to_owned(),
            blocks: blocks.len(),
            attached: false,
            workspace: None,
        },
        endpoint: endpoint.to_owned(),
        blocks,
    })
}

fn sessions_on(host: &str, endpoint: &str) -> Result<Vec<Found>, sc_rex::Error> {
    let (mut control, all) = reader(endpoint)?;
    let mut found_here = Vec::new();
    for session in all["sessions"].as_array().into_iter().flatten() {
        let Some(id) = session["session_id"].as_str() else {
            continue;
        };
        let view = match verbs::view(&mut control, id) {
            Ok((view, _)) => view,
            // Gone since the server listed it.
            Err(e @ sc_rex::Error::Rpc(_)) => {
                debug!(%e, id, "no view of the Rex session");
                continue;
            }
            // The connection failed: what it gave so far still stands.
            Err(e) => {
                debug!(%e, host, "the Rex server stopped answering");
                break;
            }
        };
        found_here.extend(found(host, endpoint, id, &view));
    }
    control.close();
    Ok(found_here)
}

/// A new session on the server at `endpoint`, the one called `host`, with
/// one shell block, and labelled `label` or by the server.
fn create_session(host: &str, endpoint: &str, label: Option<&str>, app: Option<&App>) -> Created {
    let mut control = match reader(endpoint) {
        Ok((control, _)) => control,
        Err(e) => return Created::NoServer(e.to_string()),
    };
    let id = match verbs::create(&mut control, label, Some(shell_block(endpoint, app))) {
        Ok(id) => id,
        Err(e) => return Created::Failed(e.to_string()),
    };
    let view = verbs::view(&mut control, &id);
    let shown = match &view {
        Ok((view, _)) => found(host, endpoint, &id, view).ok_or("it has no terminal".into()),
        Err(e) => Err(e.to_string()),
    };
    if shown.is_err() {
        if let Err(e) = verbs::end(&mut control, &id) {
            warn!(%e, id, "a Rex session made here could not be ended");
        }
    }
    control.close();
    match shown {
        Ok(found) => Created::Session(found),
        Err(why) => Created::Failed(why),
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

/// What `tailscale status --json` says; `None` without Tailscale.
fn tailnet_status() -> Option<Value> {
    let mut child = Command::new("tailscale")
        .args(["status", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Read on a thread, so a tailscale that hangs can be given up on.
    let (tx, rx) = channel();
    if let Some(mut stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = stdout.read_to_end(&mut out);
            let _ = tx.send(out);
        });
    }
    let out = rx.recv_timeout(TIMEOUT).unwrap_or_default();
    let _ = child.kill();
    let _ = child.wait();
    serde_json::from_slice(&out).ok()
}

fn lock(memory: &Mutex<Memory>) -> MutexGuard<'_, Memory> {
    memory.lock().unwrap_or_else(|e| e.into_inner())
}

/// The sessions on `server`, from the first of `endpoints` that answers as a
/// Rex server, and that endpoint; else what the last one answered. What
/// each answered goes into `memory`.
fn ask(
    label: &str,
    endpoints: &[String],
    memory: &Mutex<Memory>,
) -> (Vec<Found>, Result<String, Answer>) {
    let mut last = Answer::Silent;
    for endpoint in endpoints {
        let sessions = sessions_on(label, endpoint);
        let answer = sessions
            .as_ref()
            .map_or_else(Answer::of, |_| Answer::Server);
        let refused = lock(memory).record(endpoint, answer.clone(), Instant::now());
        if let Some(why) = refused {
            warn!(why, endpoint, "a Rex server does not let springchick in");
        }
        match sessions {
            Ok(sessions) => return (sessions, Ok(endpoint.clone())),
            Err(e) => debug!(%e, label, endpoint, "no Rex sessions from"),
        }
        last = answer;
        // A server that refused on one port refuses on every other.
        if matches!(last, Answer::Refused(_)) {
            break;
        }
    }
    (Vec::new(), Err(last))
}

/// A server a search asks, and what it has answered so far.
struct Asked {
    named: Named,
    /// It answered as a Rex server lately.
    known: bool,
    reach: Reach,
    endpoint: Option<String>,
}

impl Asked {
    /// As the omnibar lists it: a machine on the tailnet only once it has
    /// answered as a Rex server.
    fn reached(&self) -> Option<Reached> {
        let answered = matches!(self.reach, Reach::Answering | Reach::Refused(_));
        if self.named.source == HostSource::Tailnet && !self.known && !answered {
            return None;
        }
        Some(Reached {
            host: Host {
                key: self.named.key.clone(),
                label: self.named.server.label.clone(),
                names: names(&self.named.server).collect(),
                source: self.named.source.clone(),
                reach: self.reach.clone(),
            },
            endpoint: self.endpoint.clone(),
        })
    }
}

fn reach_of(answer: Result<String, Answer>) -> (Reach, Option<String>) {
    match answer {
        Ok(endpoint) => (Reach::Answering, Some(endpoint)),
        Err(Answer::Server) => (Reach::Answering, None),
        Err(Answer::Refused(why)) => (Reach::Refused(why), None),
        Err(Answer::Other) => (Reach::NoServer, None),
        Err(Answer::Silent) => (Reach::Silent, None),
    }
}

/// The sessions the servers answered with, in the order asked, each once.
fn merge(answers: &[(usize, Vec<Found>)]) -> Vec<Found> {
    let mut answers: Vec<&(usize, Vec<Found>)> = answers.iter().collect();
    answers.sort_by_key(|(i, _)| *i);
    let mut found: Vec<Found> = Vec::new();
    for s in answers.into_iter().flat_map(|(_, sessions)| sessions) {
        if !found.iter().any(|f| f.session.id == s.session.id) {
            found.push(s.clone());
        }
    }
    found
}

/// Asks every server side by side, for up to [`ANSWER`], and sends what
/// they answered: as soon as this machine's has, again as each server known
/// to be there does, and once more at the end. This machine's comes first,
/// so a session it also serves over the tailnet is listed once, as `here`.
fn search(hosts: Vec<Named>, memory: &Arc<Mutex<Memory>>, out: &dyn Fn(Answers)) {
    let start = Instant::now();
    let mut always = Vec::new();
    let local = sc_rex::local_socket();
    if let Some(socket) = &local {
        let endpoint = socket.to_string_lossy().into_owned();
        always.push(Named {
            server: Server {
                label: HERE.to_owned(),
                endpoints: vec![endpoint.clone()],
                always: true,
            },
            source: HostSource::Here,
            key: endpoint,
        });
    }
    always.extend(hosts);
    let status = tailnet_status();
    let tailnet = status.as_ref().map(sc_rex::tailnet::servers);
    let servers = probe::servers(
        always.iter().map(|n| n.server.clone()).collect(),
        tailnet.clone().unwrap_or_default(),
    );
    // Without a word from Tailscale, what is known of its devices stays.
    if tailnet.is_some() {
        let endpoints = servers.iter().flat_map(|s| &s.endpoints);
        lock(memory).retain(endpoints.map(String::as_str));
    }

    let (tx, rx) = channel();
    let mut asked: Vec<Asked> = Vec::new();
    let mut out_on: Vec<(usize, Vec<String>, bool)> = Vec::new();
    for server in servers {
        let i = asked.len();
        let named = always.iter().find(|n| n.server == server).cloned();
        let named = named.unwrap_or_else(|| Named {
            key: server.endpoints.first().cloned().unwrap_or_default(),
            source: HostSource::Tailnet,
            server: server.clone(),
        });
        let (endpoints, known, last) = {
            let memory = lock(memory);
            let now = Instant::now();
            let endpoints = memory.endpoints(&server, now);
            let known = server.endpoints.iter().any(|e| memory.is_server(e, now));
            let other = server
                .endpoints
                .iter()
                .any(|e| memory.last(e) == Some(&Answer::Other));
            (endpoints, known, other)
        };
        let mut entry = Asked {
            named,
            known,
            reach: Reach::Asking,
            endpoint: None,
        };
        if endpoints.is_empty() {
            entry.reach = if last { Reach::NoServer } else { Reach::Silent };
            asked.push(entry);
            continue;
        }
        let first = server.always || known;
        let (tx, memory, ask_at) = (tx.clone(), memory.clone(), endpoints.clone());
        let spawned = std::thread::Builder::new()
            .name("rex-ask".into())
            .spawn(move || {
                let _ = tx.send((i, ask(&server.label, &ask_at, &memory)));
            });
        match spawned {
            Ok(_) => out_on.push((i, endpoints, first)),
            Err(e) => {
                warn!(%e, "cannot ask a Rex server");
                entry.reach = Reach::Silent;
            }
        }
        asked.push(entry);
    }
    drop(tx);

    let send = |answers: &[(usize, Vec<Found>)], asked: &[Asked]| {
        out(Answers {
            sessions: merge(answers),
            hosts: asked.iter().filter_map(Asked::reached).collect(),
        });
    };
    let deadline = Instant::now() + ANSWER;
    let mut answers: Vec<(usize, Vec<Found>)> = Vec::new();
    let mut here_pending = local.is_some() && out_on.iter().any(|(i, _, _)| *i == 0);
    while answers.len() < out_on.len() {
        let wait = deadline.saturating_duration_since(Instant::now());
        let Ok((i, (sessions, answer))) = rx.recv_timeout(wait) else {
            break;
        };
        let first = out_on.iter().any(|(at, _, first)| *at == i && *first);
        here_pending &= !(local.is_some() && i == 0);
        (asked[i].reach, asked[i].endpoint) = reach_of(answer);
        answers.push((i, sessions));
        if first && !here_pending && answers.len() < out_on.len() {
            send(&answers, &asked);
        }
    }
    let mut memory = lock(memory);
    for (i, endpoints, _) in &out_on {
        if !answers.iter().any(|(answered, _)| answered == i) {
            asked[*i].reach = Reach::Silent;
            for endpoint in endpoints {
                memory.silent(endpoint, start, Instant::now());
            }
        }
    }
    drop(memory);
    send(&answers, &asked);
}

/// Tells the host list of the server at `endpoint`, and again each time the
/// server says it changed, until the connection fails.
fn follow_hosts(
    endpoint: &str,
    told: &calloop::channel::Sender<RexNews>,
) -> Result<(), sc_rex::Error> {
    let mut control = dial(endpoint)?;
    let mut hash = None;
    loop {
        if hash.is_none() {
            let (listed, new) = hosts::list(&mut control)?;
            hash = Some(new);
            let _ = told.send(RexNews::Hosts(HostsTold::Listed(listed)));
            control
                .get_ref()
                .set_timeout(None)
                .map_err(sc_rex::Error::Io)?;
        }
        if let Some(Incoming::Event { payload, .. }) = control.poll()? {
            if hosts::changed(&payload).is_some_and(|new| Some(new) != hash.as_deref()) {
                hash = None;
                let link = control.get_ref();
                link.set_timeout(Some(TIMEOUT)).map_err(sc_rex::Error::Io)?;
            }
        }
    }
}

/// A connection that can ask about every session and is sent their events,
/// and the sessions there with the `seq` they were listed at. `token`
/// continues the client of a connection that dropped.
fn join(
    endpoint: &str,
    token: Option<&str>,
) -> Result<(Control<sc_rex::Link>, Value, u64), Failure> {
    let link = sc_rex::connect(endpoint)?;
    link.set_timeout(Some(WATCH_TIMEOUT))?;
    let mut control = Control::open(link, "springchick", token)?;
    let (list, seq) = verbs::watch_all(&mut control)?;
    Ok((control, list, seq))
}

/// A server a watch has joined, and what it knows of the sessions there.
struct Joined {
    control: Control<sc_rex::Link>,
    /// The connection's socket, to wait on.
    socket: OwnedFd,
    /// How the server knows us, as the last beat told.
    me: Value,
    sessions: sc_rex::watch::Server,
    /// The calls the sessions asked for, not yet made.
    calls: VecDeque<Call>,
    told: Option<Seen>,
}

impl Joined {
    fn take(&mut self, input: Input, now: Instant) {
        for effect in self.sessions.transition(input, now) {
            if !self.calls.contains(&effect) {
                self.calls.push_back(effect);
            }
        }
    }

    /// The beat: whether the server answers, and how fast.
    fn ping(&mut self) -> Result<Duration, sc_rex::Error> {
        let start = Instant::now();
        self.me = verbs::whoami(&mut self.control)?;
        Ok(start.elapsed())
    }

    /// Takes the events that have come, without waiting for more.
    fn drain(&mut self) -> Result<(), sc_rex::Error> {
        let link = self.control.get_ref();
        link.set_nonblocking(true).map_err(sc_rex::Error::Io)?;
        let now = Instant::now();
        let end = loop {
            match self.control.poll() {
                Ok(Some(Incoming::Event { seq, payload })) => {
                    let event = &payload;
                    self.take(Input::Event { seq, event }, now);
                }
                Ok(Some(_)) => {}
                Ok(None) => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        let link = self.control.get_ref();
        link.set_nonblocking(false).map_err(sc_rex::Error::Io)?;
        end
    }

    /// Makes one call and tells the sessions its answer. False when none
    /// came in time to a call the watch can do without.
    fn make(&mut self, call: Call, told: &Teller) -> Result<bool, sc_rex::Error> {
        let now = Instant::now();
        match call {
            Call::List => {
                let (list, seq) = verbs::list(&mut self.control)?;
                self.take(Input::Listed { list: &list, seq }, now);
            }
            Call::View(id) => {
                let id = id.as_str();
                match verbs::view(&mut self.control, id) {
                    Ok((view, seq)) => {
                        let view = &view;
                        self.take(Input::Viewed { id, view, seq }, now);
                    }
                    Err(e) if verbs::gone(&e) => self.take(Input::Gone(id), now),
                    Err(sc_rex::Error::Rpc(_)) => self.take(Input::Unread(id), now),
                    Err(e) => return Err(e),
                }
            }
            Call::Clients(id) => {
                let id = id.as_str();
                let ours = [crate::term_link::NAME, sc_rex::page::PROGRAM];
                let (others, seq) = match verbs::clients(&mut self.control, id) {
                    Ok((clients, seq)) => (link::others(&clients, &self.me, &ours), seq),
                    Err(e) if verbs::gone(&e) => {
                        self.take(Input::Gone(id), now);
                        return Ok(true);
                    }
                    // The server answered, and the session is there.
                    Err(sc_rex::Error::Rpc(_)) => (Vec::new(), 0),
                    Err(e) => return Err(e),
                };
                self.take(Input::Clients { id, others, seq }, now);
            }
            Call::Ports { session, block } => {
                let Some(ports) = verbs::ports(&mut self.control, &session, &block)? else {
                    debug!(block, "the Rex server did not list a block's ports in time");
                    return Ok(false);
                };
                let block = block.as_str();
                self.take(Input::Ports { block, ports }, now);
            }
            Call::End(id) => match verbs::end(&mut self.control, &id) {
                Ok(()) => {
                    info!(id, "ended a Rex session with no window left");
                    self.take(Input::Ended(&id), now);
                    told.tell(Told::Emptied(id));
                }
                Err(e @ sc_rex::Error::Rpc(_)) => {
                    if verbs::gone(&e) {
                        self.take(Input::Gone(&id), now);
                    }
                    if let sc_rex::Error::Rpc(e) = e {
                        debug!(%e.message, id, "an empty Rex session did not end");
                    }
                }
                Err(e) => return Err(e),
            },
        }
        Ok(true)
    }

    /// Takes the events and makes the calls they ask for, until none is left
    /// or the server let one's time run out: the beat is due by then, and its
    /// ping tells a slow server from one that is gone. The rest, all of them
    /// for ports, come after it.
    fn settle(&mut self, told: &Teller) -> Result<(), sc_rex::Error> {
        loop {
            self.drain()?;
            let Some(call) = Call::next(&mut self.calls) else {
                return Ok(());
            };
            if !self.make(call, told)? {
                return Ok(());
            }
        }
    }

    /// Tells the sessions when they changed, or `again`.
    fn tell(&mut self, told: &Teller, again: bool) {
        let seen = self.sessions.seen();
        if again || self.told.as_ref() != Some(&seen) {
            self.told = Some(seen.clone());
            told.tell(Told::Seen(seen));
        }
    }
}

/// Sleeps until `until`, or until the server or the compositor says something.
fn wait(socket: Option<&OwnedFd>, wake: Option<&UnixStream>, until: Instant) {
    use rustix::event::{poll, PollFd, PollFlags, Timespec};
    let mut fds: Vec<PollFd> = Vec::new();
    fds.extend(socket.map(|fd| PollFd::new(fd, PollFlags::IN)));
    fds.extend(wake.map(|fd| PollFd::new(fd, PollFlags::IN)));
    let left = until.saturating_duration_since(Instant::now());
    let timeout = Timespec {
        tv_sec: left.as_secs() as i64,
        tv_nsec: left.subsec_nanos().into(),
    };
    let _ = poll(&mut fds, Some(&timeout));
}

/// Why a watch could not do what it was asked, as it is said.
fn why(e: sc_rex::Error) -> String {
    match e {
        sc_rex::Error::Rpc(e) if e.code == "not_found" => "Rex no longer holds it".to_owned(),
        sc_rex::Error::Rpc(e) => e.message,
        _ => "its machine is not answering".to_owned(),
    }
}

/// Follows `asked`'s latest sessions on `endpoint`: reads them on joining,
/// then takes the server's events as they come, and every [`link::BEAT`]
/// asks whether it still answers. Ends a session with no window for a beat
/// ([`sc_rex::watch`]), and runs what else is asked. Lasts until `asked` is
/// dropped and the sessions it followed last have a window, or ended. A
/// silent server is rejoined on the next beat. What it tells goes out in the
/// order it came about.
fn watch_server(endpoint: &str, asked: Receiver<Ask>, wake: UnixStream, told: Teller) {
    use sessions::Ask as Asked;
    let mut sessions: Vec<String> = Vec::new();
    let mut server: Option<Joined> = None;
    let mut token: Option<String> = None;
    let mut beat = Instant::now();
    let mut closing = false;
    loop {
        let mut woken = [0; 64];
        while matches!((&wake).read(&mut woken), Ok(n) if n > 0) {}
        loop {
            let ask = match asked.try_recv() {
                Ok(ask) => ask,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // Their last window may have just gone.
                    if !closing {
                        closing = true;
                        sessions.clear();
                        if let Some(joined) = &mut server {
                            joined.take(Input::Watch(&[]), Instant::now());
                        }
                    }
                    break;
                }
            };
            let now = Instant::now();
            let away = || sc_rex::Error::Io(std::io::ErrorKind::NotConnected.into());
            // An RPC error is the server answering; anything else is the
            // connection, which the next beat rejoins.
            let mut dead = false;
            let answer = match ask {
                Ask::Session(Asked::Follow(latest)) => {
                    sessions = latest;
                    if let Some(joined) = &mut server {
                        joined.take(Input::Watch(&sessions), now);
                    }
                    None
                }
                Ask::NewBlock(session, app) => {
                    let id = app.as_ref().map(|app| app.id.clone());
                    let made = match &mut server {
                        None => Err("the server is not answering".to_string()),
                        Some(joined) => {
                            let block = shell_block(endpoint, app.as_ref());
                            verbs::new_window(&mut joined.control, &session, block).map_err(|e| {
                                dead = !matches!(e, sc_rex::Error::Rpc(_));
                                e.to_string()
                            })
                        }
                    };
                    Some(Told::Made(made.map(|blocks| (session, blocks)), id))
                }
                Ask::NewPage {
                    ask,
                    session,
                    url,
                    until,
                } => {
                    let made = match server.as_mut().filter(|_| now < until) {
                        None => Err("the Rex server is not answering".to_string()),
                        Some(joined) => {
                            let block = sc_rex::page::block(&url);
                            let made = verbs::new_window(&mut joined.control, &session, block);
                            let made = made.map_err(|e| {
                                dead = !matches!(e, sc_rex::Error::Rpc(_));
                                sc_rex::page::refused(&e)
                            });
                            let none = || "the Rex server made no block".to_string();
                            made.and_then(|blocks| match blocks.is_empty() {
                                true => Err(none()),
                                false => Ok(blocks),
                            })
                        }
                    };
                    let made = made.map(|blocks| (session, blocks));
                    Some(Told::Paged { ask, made })
                }
                Ask::Session(Asked::Label { session, label }) => {
                    if let Some(joined) = &mut server {
                        if let Err(e) = verbs::set_label(&mut joined.control, &session, &label) {
                            debug!(%e, session, "the Rex server would not take the label");
                        }
                    }
                    Some(Told::Labelled(session))
                }
                Ask::Session(Asked::Move { session, block, to }) => {
                    let went = match &mut server {
                        Some(joined) => {
                            verbs::move_block(&mut joined.control, &session, &block, to.as_deref())
                        }
                        None => Err(away()),
                    };
                    if let Ok(Went { left: Some(e), .. }) = &went {
                        debug!(%e, session, "the Rex session a block left was not read or ended");
                    }
                    match (&went, &mut server) {
                        (Ok(went), Some(joined)) if went.ended => {
                            sessions.retain(|s| *s != session);
                            joined.take(Input::Ended(&session), now);
                        }
                        (Err(sc_rex::Error::Rpc(_) | sc_rex::Error::Protocol(_)), _) => {}
                        (Err(_), _) => dead = true,
                        _ => {}
                    }
                    Some(Told::Moved(block, went.map_err(|e| e.to_string())))
                }
                Ask::Session(Asked::Arrange { session, how }) => {
                    if let Some(joined) = &mut server {
                        let control = &mut joined.control;
                        let done = match &how {
                            Arrange::Under { block, above } => {
                                verbs::stack_under(control, &session, block, above)
                            }
                            Arrange::Out(block) => verbs::own_window(control, &session, block),
                            Arrange::Swap { block, other } => {
                                verbs::swap_blocks(control, &session, block, other)
                            }
                            Arrange::Order(blocks) => {
                                verbs::order_windows(control, &session, blocks)
                            }
                        };
                        // The arrangement here stands; the server's is what
                        // comes back on the next start.
                        if let Err(e) = done {
                            dead = !matches!(e, sc_rex::Error::Rpc(_) | sc_rex::Error::Protocol(_));
                            debug!(%e, session, ?how, "the Rex server would not arrange the block");
                        }
                    }
                    None
                }
                Ask::Session(Asked::End(id)) => {
                    let ended = match &mut server {
                        Some(joined) => verbs::end(&mut joined.control, &id),
                        None => Err(away()),
                    };
                    if let (Ok(()), Some(joined)) = (&ended, &mut server) {
                        sessions.retain(|s| *s != id);
                        joined.take(Input::Ended(&id), now);
                    }
                    Some(Told::Ended(id, ended.map_err(why)))
                }
            };
            if let Some(answer) = answer {
                told.tell(answer);
            }
            if dead && server.take().is_some() {
                debug!(endpoint, "the Rex server stopped answering");
            }
        }
        if closing && server.is_none() {
            break;
        }
        let now = Instant::now();
        let due = now >= beat;
        if due {
            beat = now + link::BEAT;
        }
        if due && server.is_none() {
            let joined = join(endpoint, token.as_deref())
                .map_err(|e| debug!(%e, endpoint, "the Rex server is not answering"));
            server = joined.ok().and_then(|(control, list, seq)| {
                let socket = control.get_ref().fd().ok()?;
                let fresh = control.welcome["client"]["reconnect_token"].as_str();
                token = fresh.map(str::to_owned).or(token.take());
                let mut joined = Joined {
                    control,
                    socket,
                    me: Value::Null,
                    sessions: Default::default(),
                    calls: VecDeque::new(),
                    told: None,
                };
                joined.take(Input::Watch(&sessions), now);
                joined.take(Input::Listed { list: &list, seq }, now);
                Some(joined)
            });
        }
        if let Some(joined) = &mut server {
            let heard = if due {
                joined.ping().map(Some)
            } else {
                Ok(None)
            };
            let settled = heard.and_then(|rtt| {
                if let Some(rtt) = rtt {
                    told.tell(Told::Heard(rtt));
                }
                joined.take(Input::Tick, Instant::now());
                joined.settle(&told)
            });
            match settled {
                Ok(()) => joined.tell(&told, due),
                Err(e) => {
                    debug!(%e, endpoint, "the Rex server stopped answering");
                    server = None;
                }
            }
        }
        let next = server.as_ref().and_then(|joined| joined.sessions.next());
        if closing && next.is_none() {
            break;
        }
        let socket = server.as_ref().map(|joined| &joined.socket);
        let until = next.map_or(beat, |next| next.min(beat));
        wait(socket, (!closing).then_some(&wake), until);
    }
    if let Some(joined) = server {
        joined.control.close();
    }
}

fn watch(endpoint: &str, id: u64, news: calloop::channel::Sender<RexNews>) -> Option<Watch> {
    let (asks, asked) = channel();
    let told = Teller {
        news,
        endpoint: endpoint.to_owned(),
        watch: id,
    };
    let server = endpoint.to_owned();
    let wake = UnixStream::pair().and_then(|(ours, theirs)| {
        ours.set_nonblocking(true)?;
        theirs.set_nonblocking(true)?;
        Ok((ours, theirs))
    });
    let (wake, woken) = wake
        .map_err(|e| warn!(%e, endpoint, "cannot start the Rex watch"))
        .ok()?;
    std::thread::Builder::new()
        .name("rex-watch".into())
        .spawn(move || watch_server(&server, asked, woken, told))
        .map_err(|e| warn!(%e, endpoint, "cannot start the Rex watch"))
        .ok()?;
    Some(Watch {
        ask: Asks { asks, wake },
        id,
    })
}

/// `14:02`, local time.
/// Which of a session's `known` blocks to place for a change to `blocks`:
/// those, and every block stacked under one of them, each with the block
/// it is directly under.
fn stack_places<'a>(
    known: &'a [sc_rex::view::Block],
    blocks: &[String],
) -> Vec<(&'a str, Option<&'a str>)> {
    let mut placed: Vec<&sc_rex::view::Block> =
        known.iter().filter(|b| blocks.contains(&b.id)).collect();
    loop {
        let has = |id: &str| placed.iter().any(|p| p.id == id);
        let follows = |b: &&sc_rex::view::Block| !has(&b.id) && b.over.as_deref().is_some_and(has);
        let more: Vec<_> = known.iter().filter(follows).collect();
        if more.is_empty() {
            break;
        }
        placed.extend(more);
    }
    let place = |b: &'a sc_rex::view::Block| (b.id.as_str(), b.over.as_deref());
    placed.into_iter().map(place).collect()
}

fn clock() -> String {
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&now, &mut tm) };
    format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
}

/// A refusing block's offset, in shake reaches; `None` once it is still.
fn shake_offset(since: Duration) -> Option<f32> {
    let t = since.as_secs_f32() / SHAKE.as_secs_f32();
    (t < 1.0).then(|| -(t * std::f32::consts::TAU).sin())
}

/// A breathing dot's opacity: full, down to 0.4, and back.
fn breath(since: Duration) -> f32 {
    let t = since.as_secs_f32() / BREATH.as_secs_f32();
    0.7 + 0.3 * (t * std::f32::consts::TAU).cos()
}

impl State {
    /// Asks every server again, unless a search is already out.
    pub(crate) fn rex_search(&mut self) {
        let out = |(_, since): &(_, Instant)| since.elapsed() < GIVE_UP;
        if self.rex.search.as_ref().is_some_and(out) {
            return;
        }
        self.rex.search_again = false;
        let (id, tx) = (self.rex.number(), self.rex.news.tell.clone());
        let (hosts, memory) = (self.rex.hosts.clone(), self.rex.memory.clone());
        let spawned = std::thread::Builder::new()
            .name("rex-search".into())
            .spawn(move || {
                let tell = |answers| {
                    drop(tx.send(RexNews::Answers {
                        search: id,
                        answers,
                    }))
                };
                search(hosts, &memory, &tell);
                let _ = tx.send(RexNews::Searched(id));
            });
        match spawned {
            Ok(_) => self.rex.search = Some((id, Instant::now())),
            Err(e) => warn!(%e, "cannot start the Rex search"),
        }
    }

    /// Takes what a Rex thread said, when it says it.
    pub(crate) fn rex_news(&mut self, news: RexNews) {
        let now = Instant::now();
        let searching = |id: u64| self.rex.search.is_some_and(|(search, _)| search == id);
        match news {
            RexNews::Answers { search, answers } if searching(search) => {
                self.rex.found = answers.sessions;
                self.rex.reached = answers.hosts;
            }
            RexNews::Searched(search) if searching(search) => {
                self.rex.search = None;
                if self.rex.search_again {
                    self.rex_search();
                }
            }
            // From a search given up on.
            RexNews::Answers { .. } | RexNews::Searched(_) => {}
            RexNews::Hosts(told) => self.rex_hosts_told(told),
            RexNews::Restored(found) => self.rex_restored(found),
            RexNews::Created { ask, created } => self.rex_created(ask, created),
            RexNews::Watch {
                endpoint,
                watch,
                told,
            } => self.rex_told(endpoint, watch, told, now),
            RexNews::Web(told) => self.web_told(told),
        }
    }

    /// Takes the news that has come, for a backend with no event loop to
    /// wait on it.
    pub(crate) fn poll_rex_news(&mut self) {
        let Some(told) = self.rex.news.told.take() else {
            return;
        };
        while let Ok(news) = told.try_recv() {
            self.rex_news(news);
        }
        self.rex.news.told = Some(told);
    }

    /// Once per loop turn: what only time or the windows change. The
    /// sessions are told which windows went, and a frame is asked for when
    /// what they show has changed. An open omnibar follows too.
    pub(crate) fn poll_rex(&mut self) {
        self.rex_follow_hosts();
        self.rex_restore();
        let now = Instant::now();
        self.poll_term(now);
        self.poll_pages(now);
        self.rex_closed(now);
        let view = self.rex_view(now);
        let marks = self.rex_marks(now);
        if view != self.rex.drawn || marks != self.rex.marked {
            self.rex.drawn = view;
            self.rex.marked = marks;
            self.needs_render = true;
        }
        if self.omnibar.open {
            let sessions = self.rex_sessions();
            if sessions != self.omnibar.model.facts().sessions {
                self.omnibar.model.set_sessions(sessions);
                self.needs_render = true;
            }
            let hosts = self.rex_hosts();
            if hosts != self.omnibar.model.facts().hosts {
                self.omnibar.model.set_hosts(hosts);
                self.needs_render = true;
            }
        }
    }

    /// Opens the session the terminal key or the omnibar asked for as
    /// `ask`, or the terminal key's plain terminal when none came.
    fn rex_created(&mut self, ask: u64, created: Created) {
        let Some(Creating {
            cmd,
            app,
            home,
            host,
        }) = self.rex.creating.remove(&ask)
        else {
            return;
        };
        let on = match host.as_str() {
            HERE => "this machine",
            host => host,
        };
        match created {
            Created::Session(found) if self.rex.attached.contains_key(&found.session.id) => {
                self.rex.said_no_server = false;
                if let Some(app) = &app {
                    self.record_launch(app);
                }
                self.show_session(&found.session.id);
            }
            Created::Session(found) => {
                self.rex.said_no_server = false;
                if let Some(app) = &app {
                    self.record_launch(app);
                }
                let about = Attached {
                    name: found.session.name,
                    host: found.session.host,
                    endpoint: found.endpoint,
                    blocks: found.blocks,
                    others: Vec::new(),
                    ended: false,
                    labelling: 0,
                };
                if let Some(home) = home {
                    self.rex.homes.insert(found.session.id.clone(), home);
                }
                self.open_session(&found.session.id, about, true);
            }
            Created::NoServer(e) | Created::Failed(e) if app.is_some() => {
                warn!(
                    e,
                    "no Rex session for a terminal app; it opens in a plain terminal"
                );
                if let Some(app) = app {
                    self.launch_outside_rex(&app);
                }
            }
            Created::NoServer(e) => match cmd {
                Some(cmd) => {
                    debug!(e, "no Rex server here");
                    self.plain_terminal(&cmd);
                    self.say_no_server();
                }
                None => {
                    warn!(e, host, "no Rex server to make a session on");
                    let text = format!("no Rex server answers on {on}");
                    self.say("rex", Said::News(text));
                }
            },
            Created::Failed(why) => match cmd {
                Some(cmd) => {
                    warn!(why, "no Rex session from this machine's server");
                    self.plain_terminal(&cmd);
                    let text = format!("no Rex session here · {why} · a plain terminal");
                    self.say("rex", Said::News(text));
                }
                None => {
                    warn!(why, host, "no Rex session from the server");
                    let text = format!("no Rex session on {on} · {why}");
                    self.say("rex", Said::News(text));
                }
            },
        }
    }

    /// Follows this machine's server's hosts, from the first turn on.
    fn rex_follow_hosts(&mut self) {
        if std::mem::replace(&mut self.rex.hosts_followed, true) {
            return;
        }
        let tell = self.rex.news.tell.clone();
        if let Some(socket) = sc_rex::local_socket() {
            let endpoint = socket.to_string_lossy().into_owned();
            let follow = move || loop {
                let e = follow_hosts(&endpoint, &tell);
                debug!(?e, "no host list from this machine's Rex server");
                std::thread::sleep(HOSTS_RETRY);
            };
            if let Err(e) = std::thread::Builder::new()
                .name("rex-hosts".into())
                .spawn(follow)
            {
                warn!(%e, "cannot follow the Rex hosts");
            }
        }
    }

    /// Takes what the threads following or changing the host list told.
    fn rex_hosts_told(&mut self, told: HostsTold) {
        match told {
            HostsTold::Listed(listed) => {
                self.rex.set_listed(&listed);
                if self.omnibar.open || self.rex.search.is_some() {
                    self.rex.search_again = true;
                    self.rex_search();
                }
            }
            HostsTold::Added(id) => self.rex.added = Some(id),
            HostsTold::Failed(why) => {
                warn!(why, "this machine's Rex server did not change its hosts");
                self.say("rex", Said::News(why));
            }
        }
        let hosts = self.rex_hosts();
        let added = self
            .rex
            .added
            .take_if(|id| hosts.iter().any(|h| h.key == *id));
        if let Some(id) = added.filter(|_| self.omnibar.open) {
            self.omnibar.model.set_hosts(hosts);
            self.omnibar.model.added(&id);
        }
        self.needs_render = true;
    }

    /// Runs `ask` on a thread, with a connection to this machine's server.
    /// `Err` when there is none to ask; what `ask` fails with is said.
    fn rex_ask_hosts(
        &mut self,
        what: String,
        ask: impl FnOnce(&mut Control<sc_rex::Link>) -> Result<Option<HostsTold>, sc_rex::Error>
            + Send
            + 'static,
    ) -> Result<(), String> {
        let none = "no Rex server on this machine keeps hosts";
        if !self.rex.hosts_followed {
            return Err(none.into());
        }
        let endpoint = sc_rex::local_socket().ok_or(none)?;
        let tell = self.rex.news.tell.clone();
        let asked = move || {
            let told = dial(&endpoint.to_string_lossy()).and_then(|mut control| {
                let told = ask(&mut control);
                control.close();
                told
            });
            let told = told.unwrap_or_else(|e| Some(HostsTold::Failed(format!("{what} · {e}"))));
            if let Some(told) = told {
                let _ = tell.send(RexNews::Hosts(told));
            }
        };
        let spawned = std::thread::Builder::new()
            .name("rex-hosts-ask".into())
            .spawn(asked);
        spawned.map(|_| ()).map_err(|e| e.to_string())
    }

    /// Asks for this machine's sessions, once on start: the thread tells
    /// them when the server answers.
    fn rex_restore(&mut self) {
        if std::mem::replace(&mut self.rex.restore_asked, true) || !self.rex.local_terminals {
            return;
        }
        let Some(socket) = sc_rex::local_socket() else {
            return;
        };
        let endpoint = socket.to_string_lossy().into_owned();
        let tx = self.rex.news.tell.clone();
        let spawned = std::thread::Builder::new()
            .name("rex-restore".into())
            .spawn(move || {
                for _ in 0..RESTORE_TRIES {
                    match sessions_on(HERE, &endpoint) {
                        Ok(found) => {
                            let _ = tx.send(RexNews::Restored(found));
                            return;
                        }
                        Err(e) => debug!(%e, "no Rex server here yet"),
                    }
                    std::thread::sleep(RESTORE_EVERY);
                }
            });
        if let Err(e) = spawned {
            warn!(%e, "cannot ask for this machine's Rex sessions");
        }
    }

    /// On start, this machine's sessions come back on their own workspaces.
    fn rex_restored(&mut self, found: Vec<Found>) {
        self.rex.said_no_server = false;
        if !self.rex.local_terminals {
            return;
        }
        for found in found {
            if self.rex.attached.contains_key(&found.session.id) {
                continue;
            }
            let about = Attached {
                name: found.session.name,
                host: found.session.host,
                endpoint: found.endpoint,
                blocks: found.blocks,
                others: Vec::new(),
                ended: false,
                labelling: 0,
            };
            self.open_session(&found.session.id, about, false);
        }
    }

    /// Goes to session `id`'s workspace; its blocks still coming map as usual.
    fn show_session(&mut self, id: &str) {
        self.rex_take(Event::Show(id.to_owned()));
    }

    /// Runs the terminal key's own command.
    fn plain_terminal(&mut self, cmd: &str) {
        crate::keybinds::spawn_command(cmd, &mut self.keys.children);
    }

    /// Says that no server answers here, once until one does.
    fn say_no_server(&mut self) {
        if !std::mem::replace(&mut self.rex.said_no_server, true) {
            let text = "no Rex server here · a plain terminal".to_owned();
            self.say("rex", Said::News(text));
        }
    }

    /// Gives the sessions `event`, and does what they say.
    fn rex_take(&mut self, event: Event) {
        self.rex_take_at(event, Instant::now());
    }

    fn rex_take_at(&mut self, event: Event, now: Instant) {
        let open: Vec<(String, String)> = self.rex_open().cloned().collect();
        let effects = self.rex.attached.transition(event, &open, now);
        let attached = &self.rex.attached;
        self.rex.homes.retain(|id, _| attached.contains_key(id));
        self.rex_run(effects);
        let open: Vec<(String, String)> = self.rex_open().cloned().collect();
        self.rex.open.extend(open);
    }

    /// Turns what the sessions say into windows, workspaces and asks.
    fn rex_run(&mut self, effects: Vec<sessions::Effect>) {
        use sessions::Effect;
        for effect in effects {
            match effect {
                Effect::Watch(endpoint) => {
                    let (id, news) = (self.rex.number(), self.rex.news.tell.clone());
                    if let Some(watch) = watch(&endpoint, id, news) {
                        self.rex.watches.insert(endpoint.clone(), watch);
                        let clock = clock();
                        self.rex_take(Event::Watching { endpoint, clock });
                    }
                }
                Effect::Unwatch(endpoint) => drop(self.rex.watches.remove(&endpoint)),
                Effect::Ask { endpoint, ask } => {
                    let watch = self.rex.watches.get(&endpoint);
                    let sent = watch.map(|watch| watch.ask.send(Ask::Session(ask.clone())));
                    if !matches!(sent, Some(Ok(()))) {
                        self.rex_take(Event::Unsent { endpoint, ask });
                    }
                }
                Effect::Say(sessions::Said::Done(text)) => self.say("rex", Said::Done(text)),
                Effect::Say(sessions::Said::News(text)) => self.say("rex", Said::News(text)),
                Effect::Open {
                    session,
                    block,
                    beside,
                    ..
                } => {
                    self.open_block(&session, &block, beside);
                    self.needs_render = true;
                }
                Effect::Show(id) => {
                    let windows: Vec<ToplevelId> = self
                        .rex_windows
                        .iter()
                        .filter(|(_, (s, _))| *s == id)
                        .map(|(w, _)| *w)
                        .collect();
                    if !windows.is_empty() {
                        if let Some(row) = self.workspaces.row_of_any(&windows) {
                            self.workspace_go(row);
                        }
                    }
                    self.needs_render = true;
                }
                // Where the windows will land, when the screen can go there now.
                Effect::Land(id) => {
                    let row = self.rex_home(&id).unwrap_or(usize::MAX);
                    self.workspace_go(row);
                }
                Effect::Close(id) => self.close_session(&id),
                Effect::Forget(id) => self.rex.found.retain(|f| f.session.id != id),
                Effect::Rehome {
                    endpoint,
                    block,
                    to,
                    name,
                    beside,
                    follow,
                } => self.rehome_block(&endpoint, &block, &to, &name, beside, follow),
                Effect::Stack { session, blocks } => self.rex_stack(&session, &blocks),
                Effect::Shut { session, block } => self.shut_page(&session, &block),
                Effect::Shake { endpoint, block } => {
                    if let Some(id) = self.rex_window_of(&endpoint, &block) {
                        self.rex.shake = Some((id, Instant::now()));
                        self.needs_render = true;
                    }
                }
                Effect::Rename { session, label } => {
                    let row = self.rex_rows().get(session.as_str()).copied();
                    if let Some(row) = row {
                        self.workspaces.rename_at(row, &label);
                        self.needs_render = true;
                    }
                }
            }
        }
    }

    /// Tells the sessions of each window, here or on its way, that went
    /// since they were last told: a session is detached with its last.
    /// Windows go in many places, so they are found here, by what is left.
    fn rex_closed(&mut self, now: Instant) {
        let open: HashSet<(String, String)> = self.rex_open().cloned().collect();
        let known = std::mem::replace(&mut self.rex.open, open);
        let mut gone: Vec<_> = known.difference(&self.rex.open).cloned().collect();
        gone.sort();
        for (session, block) in gone {
            self.rex_take_at(Event::Closed { session, block }, now);
        }
    }

    /// Takes what the server's watch `watch` told, unless the watch is one
    /// dropped since.
    fn rex_told(&mut self, endpoint: String, watch: u64, told: Told, now: Instant) {
        // Its asker waits, whatever became of the watch.
        if let Told::Paged { ask, made } = &told {
            self.page_answered(*ask, made);
        }
        if self.rex.watches.get(&endpoint).map(|w| w.id) != Some(watch) {
            return;
        }
        let event = match told {
            Told::Heard(rtt) => Event::Heard {
                endpoint,
                rtt,
                clock: clock(),
            },
            Told::Seen(seen) => {
                self.web_ports(&endpoint, &seen.ports);
                Event::Seen { endpoint, seen }
            }
            Told::Labelled(session) => Event::Labelled { endpoint, session },
            Told::Ended(session, how) => Event::Ended { session, how },
            Told::Emptied(session) => Event::Emptied(session),
            Told::Moved(block, went) => {
                if let Err(why) = &went {
                    debug!(block, why, "the Rex block did not move");
                }
                Event::Moved {
                    endpoint,
                    block,
                    went,
                }
            }
            Told::Made(Ok((session, blocks)), app) => {
                if let Some(app) = app {
                    self.record_launch(&app);
                }
                Event::Made {
                    session,
                    blocks,
                    kind: Kind::Terminal,
                }
            }
            Told::Made(Err(e), Some(app)) => {
                warn!(
                    e,
                    "no Rex block for a terminal app; it opens in a plain terminal"
                );
                self.launch_outside_rex(&app);
                return;
            }
            Told::Paged { made, .. } => match made {
                Ok((session, blocks)) => Event::Made {
                    session,
                    blocks,
                    kind: Kind::Web,
                },
                Err(e) => {
                    warn!(e, "the Rex server would not make a page");
                    return;
                }
            },
            Told::Made(Err(e), None) => {
                warn!(e, "the Rex server would not make a block");
                self.say("rex", Said::News("no block from the server".into()));
                return;
            }
        };
        self.rex_take_at(event, now);
    }

    /// A session's workspace renamed here renames the session on its
    /// server. An empty name gives back the label the server chose, which
    /// its watch then tells.
    pub(crate) fn rex_relabel(&mut self, row: usize, name: &str) {
        let rows = self.rex_rows();
        let Some(session) = rows
            .iter()
            .find(|(_, r)| **r == row)
            .map(|(s, _)| s.to_string())
        else {
            return;
        };
        let label = name.to_owned();
        self.rex_take(Event::Relabel { session, label });
    }

    /// Where `block` is, among the sessions attached here and then the
    /// ones the last search found: its session, its server, and what to
    /// call it, which is its window's title while it has one.
    pub(crate) fn rex_block_place(&self, block: &str) -> Option<(String, String, String)> {
        let of = |blocks: &[sc_rex::view::Block]| {
            let found = blocks.iter().find(|b| b.id == block);
            found.map(|b| b.label.clone())
        };
        let attached = self.rex.attached.iter().find_map(|(id, about)| {
            let label = of(&about.blocks)?;
            Some((id.clone(), about.endpoint.clone(), label))
        });
        let (session, endpoint, label) = attached.or_else(|| {
            self.rex.found.iter().find_map(|f| {
                let label = of(&f.blocks)?;
                Some((f.session.id.clone(), f.endpoint.clone(), label))
            })
        })?;
        let title = self
            .rex_window_of(&endpoint, block)
            .map(|id| self.toplevel_title(id))
            .filter(|title| !title.is_empty());
        Some((session, endpoint, title.unwrap_or(label)))
    }

    /// The attached sessions' blocks, each with its session.
    pub(crate) fn rex_blocks(&self) -> impl Iterator<Item = (&Attached, &str)> {
        self.rex.attached.iter().flat_map(|(_, about)| {
            let blocks = about.blocks.iter();
            blocks.map(move |b| (about, b.id.as_str()))
        })
    }

    fn rex_window_of(&self, endpoint: &str, block: &str) -> Option<ToplevelId> {
        self.rex_windows.iter().find_map(|(id, (s, b))| {
            let about = self.rex.attached.get(s)?;
            (b == block && about.endpoint == endpoint).then_some(*id)
        })
    }

    /// Block `block` is attached session `to`'s now: its window goes to that
    /// session's workspace, which is called `name` when it is new.
    fn rehome_block(
        &mut self,
        endpoint: &str,
        block: &str,
        to: &str,
        name: &str,
        beside: Option<ToplevelId>,
        follow: bool,
    ) {
        let attached = &self.rex.attached;
        let ours = |s: &str| attached.get(s).is_some_and(|a| a.endpoint == endpoint);
        let mut launching = false;
        let coming = self.rex.term.coming.iter_mut().map(|c| &mut c.block);
        let pages = self.rex.pages.coming.iter_mut().map(|c| &mut c.block);
        for (s, b) in coming.chain(pages) {
            if b == block && ours(s) {
                // It maps on its new session's workspace.
                to.clone_into(s);
                launching = true;
            }
        }
        let Some(id) = self.rex_window_of(endpoint, block) else {
            if !launching {
                self.open_block(to, block, false);
            }
            return;
        };
        self.rex_windows
            .insert(id, (to.to_owned(), block.to_owned()));
        let (rows, _) = self.workspaces.layout();
        let row_of = |w: ToplevelId| rows.iter().position(|r| r.contains(&w));
        let of_to =
            |w: &ToplevelId| *w != id && self.rex_windows.get(w).is_some_and(|(s, _)| s == to);
        let Some(from) = row_of(id) else {
            return;
        };
        let row = beside
            .filter(of_to)
            .and_then(row_of)
            .or_else(|| rows.iter().position(|r| r.iter().any(of_to)));
        let new = row.is_none();
        let row = row.unwrap_or(rows.len() - 1);
        let follow = follow && matches!(self.ui, ui_state::UiState::App { .. });
        let moved = if follow {
            self.workspaces.move_to(id, row)
        } else {
            self.workspaces.move_aside(id, row)
        };
        if !moved {
            return;
        }
        if new {
            if let Some(row) = self.workspaces.row_of_any(&[id]) {
                self.workspaces.rename_at(row, name);
            }
        }
        if follow {
            self.show_workspace_toward(true, row.cmp(&from) as i32);
        }
        self.needs_render = true;
    }

    /// The session behind a window, while it is attached.
    fn rex_session(&self, id: ToplevelId) -> Option<(&str, &Attached)> {
        let (session, _) = self.rex_windows.get(&id)?;
        Some((session, self.rex.attached.get(session)?))
    }

    fn rex_state(&self, id: &str, session: &Attached, now: Instant) -> link::State {
        let attaching = self.rex.term.coming.iter().any(|c| c.block.0 == id)
            || self.rex.pages.coming.iter().any(|c| c.block.0 == id);
        self.rex.attached.state(session, attaching, now)
    }

    /// When the session's machine last answered, by the clock.
    fn rex_heard(&self, session: &Attached) -> &str {
        self.rex.attached.heard(session)
    }

    /// The sessions attached here, as the Agents tool is told them: each
    /// one's server, its machine, its workspace and how its link is.
    pub(crate) fn rex_attached(&self) -> Vec<sc_controls_model::Session> {
        use sc_controls_model::protocol::LinkState;
        let now = Instant::now();
        let rows = self.rex_rows();
        let mut sessions: Vec<_> = self
            .rex
            .attached
            .iter()
            .filter(|(_, about)| !about.ended)
            .map(|(id, about)| sc_controls_model::Session {
                id: id.clone(),
                server: about.endpoint.clone(),
                host: (about.host != HERE).then(|| about.host.clone()),
                place: rows.get(id.as_str()).map(|row| format!("ws {}", row + 1)),
                link: match self.rex_state(id, about, now) {
                    link::State::Reconnecting { .. } => LinkState::Reconnecting,
                    link::State::Offline => LinkState::Offline,
                    _ => LinkState::Up,
                },
            })
            .collect();
        sessions.sort_by(|a, b| a.id.cmp(&b.id));
        sessions
    }

    /// Goes to the window of Rex block `block`, on its session's workspace.
    pub(crate) fn focus_rex_block(&mut self, block: &str) {
        let window = self.rex_windows.iter().find(|(_, (_, b))| b == block);
        match window.map(|(id, _)| *id) {
            Some(id) => self.go_to_window(id),
            None => debug!(block, "no window here for the block"),
        }
    }

    /// The workspace each attached session is: the row its blocks are in.
    fn rex_rows(&self) -> HashMap<&str, usize> {
        let (rows, _) = self.workspaces.layout();
        let mut found = HashMap::new();
        for (row, windows) in rows.iter().enumerate() {
            for (session, _) in windows.iter().filter_map(|w| self.rex_session(*w)) {
                found.entry(session).or_insert(row);
            }
        }
        found
    }

    /// Each workspace's mark on the rail, for the ones that are sessions. A
    /// session whose first block is still on its way marks the empty
    /// workspace it will land on.
    pub(crate) fn rex_marks(&self, now: Instant) -> Vec<Option<Mark>> {
        let (rows, _) = self.workspaces.layout();
        let mut marks = vec![None; rows.len()];
        if self.rex.attached.is_empty() {
            return marks;
        }
        let places = self.rex_rows();
        for (id, session) in &self.rex.attached {
            let state = self.rex_state(id, session, now);
            let row = places.get(id.as_str()).copied().unwrap_or(rows.len() - 1);
            marks[row] = Some(Mark {
                remote: session.host != HERE,
                cut: state.cut(),
                tone: state.tone(),
            });
        }
        marks
    }

    /// What a phone's recents say of workspace `row` when it is a session's:
    /// its name, then where it runs and how its link is.
    pub(crate) fn rex_heading(
        &self,
        row: usize,
        now: Instant,
    ) -> Option<(String, String, Option<link::Tone>)> {
        let places = self.rex_rows();
        let at = |id: &String| places.get(id.as_str()) == Some(&row);
        let (id, session) = self.rex.attached.iter().find(|(id, _)| at(id))?;
        let state = self.rex_state(id, session, now);
        let remote = session.host != HERE;
        let host = if remote {
            session.host.as_str()
        } else {
            "here"
        };
        let says = state.says(remote, self.rex_heard(session));
        let meta: Vec<&str> = ["rex", host, &says]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect();
        Some((session.name.clone(), meta.join(" · "), state.tone()))
    }

    /// The machine of each workspace that is a remote session.
    pub(crate) fn rex_remote_hosts(&self) -> Vec<Option<String>> {
        let (rows, _) = self.workspaces.layout();
        let mut hosts = vec![None; rows.len()];
        let places = self.rex_rows();
        for (id, session) in self.rex.attached.iter().filter(|(_, s)| s.host != HERE) {
            let row = places.get(id.as_str()).copied().unwrap_or(rows.len() - 1);
            hosts[row] = Some(session.host.clone());
        }
        hosts
    }

    /// How opaque a breathing dot is now.
    pub(crate) fn rex_breath(&self, now: Instant) -> f32 {
        static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        breath(now.saturating_duration_since(*EPOCH.get_or_init(|| now)))
    }

    /// Something of a session is moving on its own: a dot breathes, a block
    /// shakes.
    pub(crate) fn rex_animating(&self, now: Instant) -> bool {
        let shaking = |(_, at): &(ToplevelId, Instant)| now.saturating_duration_since(*at) < SHAKE;
        self.rex.shake.as_ref().is_some_and(shaking)
            || self.rex.pages.waiting()
            || self.rex.marked.iter().flatten().any(Mark::breathes)
    }

    /// How far right of its place a block that refused a key is drawn,
    /// physical px.
    pub(crate) fn rex_shake(&self, id: ToplevelId, now: Instant) -> f32 {
        let since = |(_, at): &(ToplevelId, Instant)| now.saturating_duration_since(*at);
        let shaking = self.rex.shake.as_ref().filter(|(t, _)| *t == id);
        shaking
            .and_then(|s| shake_offset(since(s)))
            .map_or(0.0, |reach| reach * SHAKE_REACH * self.dpi as f32)
    }

    /// True for a key the focused block must not get: its machine is not
    /// answering, and a key sent late lands on a screen nobody saw. The
    /// block shakes instead.
    pub(crate) fn rex_refuses_key(&mut self) -> bool {
        let now = Instant::now();
        let Some(id) = ui_state::keyboard_focus(&self.ui) else {
            return false;
        };
        let cut = self
            .rex_session(id)
            .is_some_and(|(session, about)| self.rex_state(session, about, now).cut());
        if cut {
            self.rex.shake = Some((id, now));
            self.needs_render = true;
        }
        cut
    }

    /// What this frame draws of the sessions in view; `None` with nothing.
    pub(crate) fn rex_view(&self, now: Instant) -> Option<RexView> {
        if self.rex.attached.is_empty() {
            return None;
        }
        let mut view = RexView {
            stale: Vec::new(),
            notice: None,
            area: self.columns_area(self.layers.usable(self.dpi)),
        };
        for &(id, rect) in &self.columns {
            let Some((session, about)) = self.rex_session(id) else {
                continue;
            };
            let state = self.rex_state(session, about, now);
            if state.cut() {
                view.stale.push(rect);
                view.notice = Some(match state {
                    link::State::Reconnecting { secs } => Notice::Reconnecting {
                        host: about.host.clone(),
                        secs,
                    },
                    _ => Notice::Offline {
                        host: about.host.clone(),
                        since: self.rex_heard(about).to_owned(),
                    },
                });
            }
        }
        (!view.stale.is_empty()).then_some(view)
    }

    /// The session and block of every Rex window here or on its way.
    fn rex_open(&self) -> impl Iterator<Item = &(String, String)> {
        let coming = self.rex.term.coming.iter().map(|c| &c.block);
        let pages = self.rex.pages.coming.iter().map(|c| &c.block);
        self.rex_windows.values().chain(coming).chain(pages)
    }

    pub(crate) fn rex_endpoint(&self, session: &str) -> Option<&str> {
        Some(self.rex.attached.get(session)?.endpoint.as_str())
    }

    /// Whether the session is attached here and not on its way out.
    pub(crate) fn rex_holds(&self, session: &str) -> bool {
        self.rex.attached.get(session).is_some_and(|a| !a.ended)
    }

    /// The block's window is to map without moving the screen.
    pub(crate) fn rex_hush(&mut self, block: (String, String)) {
        self.rex.attached.hush(block);
    }

    /// The sessions the last search found, and the ones attached here
    /// whatever it found: a machine that went away since is still in the
    /// stack. Each attached one with its workspace.
    pub(crate) fn rex_sessions(&self) -> Vec<Session> {
        let places = self.rex_rows();
        let found = self.rex.found.iter().map(|f| f.session.clone());
        let unfound = self.rex.attached.iter().filter(|(id, _)| {
            let known = |f: &Found| f.session.id == **id;
            !self.rex.found.iter().any(known)
        });
        let unfound = unfound.map(|(id, session)| Session {
            id: id.clone(),
            name: session.name.clone(),
            host: session.host.clone(),
            blocks: session.blocks.len(),
            attached: true,
            workspace: None,
        });
        let mut sessions: Vec<Session> = found.chain(unfound).collect();
        for s in &mut sessions {
            s.attached = self.rex_open().any(|(session, _)| *session == s.id);
            if self.rex.attached.contains_key(&s.id) {
                s.workspace = places.get(s.id.as_str()).copied();
            }
        }
        sessions
    }

    /// Whether window `id` is a block that came back on start, to map
    /// without moving the screen; asked once.
    pub(crate) fn rex_quiet(&mut self, id: ToplevelId) -> bool {
        self.rex_windows
            .get(&id)
            .is_some_and(|block| self.rex.attached.take_quiet(block))
    }

    /// Whether window `id` is a block made elsewhere (`rex run`); asked once.
    pub(crate) fn rex_aside(&mut self, id: ToplevelId) -> bool {
        self.rex_windows
            .get(&id)
            .is_some_and(|block| self.rex.attached.take_aside(block))
    }

    /// Moves to the workspace a new window opens on, right before it is
    /// placed: a block's session's, and for any other window the one in
    /// view unless that is a remote session's, which holds only its blocks.
    pub(crate) fn go_to_opening(&mut self, id: ToplevelId) {
        if self.rex_windows.contains_key(&id) {
            return self.go_to_session(id);
        }
        let remote = self.rex_remote_blocks();
        let (rows, current) = self.workspaces.layout();
        let row = local_opening(&rows, current, &remote);
        self.workspaces.go_to(row);
    }

    /// Whether window `id` may be moved to workspace `row`
    /// ([`may_move_to`]).
    pub(crate) fn may_move_to(&self, id: ToplevelId, row: usize) -> bool {
        let remote = self.rex_remote_blocks();
        let (rows, _) = self.workspaces.layout();
        rows.get(row)
            .is_some_and(|windows| may_move_to(id, windows, &self.rex_windows, &remote))
    }

    /// The windows of blocks whose session is on another machine.
    fn rex_remote_blocks(&self) -> HashSet<ToplevelId> {
        remote_blocks(&self.rex_windows, |s| {
            self.rex.attached.get(s).map(|a| a.host.as_str())
        })
    }

    /// The workspace session `id` was made on, while it may take it
    /// ([`shuts_out`]).
    fn rex_home(&self, id: &str) -> Option<usize> {
        let home = self.rex.homes.get(id)?;
        let host = &self.rex.attached.get(id)?.host;
        self.workspaces
            .free_at(*home, |w| shuts_out(w, host, &self.rex_windows))
    }

    /// Moves to the workspace a Rex block's new window belongs on, right before
    /// it is placed: windows map long after the attach, and the workspace in
    /// view then may be any.
    fn go_to_session(&mut self, id: ToplevelId) {
        let Some((session, _)) = self.rex_windows.get(&id) else {
            return;
        };
        let (rows, _) = self.workspaces.layout();
        let beside = rows.iter().position(|row| {
            let of_session =
                |w: &ToplevelId| self.rex_windows.get(w).is_some_and(|(s, _)| s == session);
            row.iter().any(|w| *w != id && of_session(w))
        });
        if let Some(row) = beside {
            self.workspaces.go_to(row);
            return;
        }
        let session = session.clone();
        let home = self.rex.homes.remove(&session);
        match self.rex.attached.get(&session) {
            Some(about) => {
                let taken = |w| w != id && shuts_out(w, &about.host, &self.rex_windows);
                self.workspaces.go_to_session(&about.name, home, taken)
            }
            None => {
                self.workspaces.go_to(usize::MAX);
            }
        }
    }

    /// A Rex block's window, once it is in its row: moved to where the
    /// session's order has it among the blocks already there. Windows map
    /// in any order. A new block of the session in view stays beside the
    /// focused window ([`Self::open_beside`]).
    pub(crate) fn place_block(&mut self, id: ToplevelId) {
        if self.rex.beside.remove(&id) {
            return self.rex_reordered(id);
        }
        let Some((session, block)) = self.rex_windows.get(&id) else {
            return;
        };
        let Some(about) = self.rex.attached.get(session) else {
            return;
        };
        let (rows, row) = self.workspaces.layout();
        let siblings: Vec<(usize, &str)> = rows[row]
            .iter()
            .enumerate()
            .filter(|(_, w)| **w != id)
            .filter_map(|(column, w)| {
                let (s, b) = self.rex_windows.get(w)?;
                (s == session).then_some((column, b.as_str()))
            })
            .collect();
        let order: Vec<String> = about.blocks.iter().map(|b| b.id.clone()).collect();
        let (session, block) = (session.clone(), block.clone());
        if let Some(at) = block_slot(&order, &block, &siblings) {
            // The siblings were counted without this window in the row.
            let from = rows[row].iter().position(|w| *w == id);
            let at = at - usize::from(from.is_some_and(|from| from < at));
            self.workspaces.slot(id, at);
        }
        self.rex_stack(&session, &[block]);
    }

    /// The window of a Rex block when `other` is one of the same session:
    /// that session, and the two blocks.
    fn rex_pair(&self, id: ToplevelId, other: ToplevelId) -> Option<(String, String, String)> {
        let (session, block) = self.rex_windows.get(&id)?;
        let (theirs, other) = self.rex_windows.get(&other)?;
        (session == theirs).then(|| (session.clone(), block.clone(), other.clone()))
    }

    /// Window `id` was stacked here under the window above it in its
    /// column: two blocks of one session are stacked on its server too.
    pub(crate) fn rex_stacked(&mut self, id: ToplevelId) {
        let column = self.workspaces.column_of(id);
        let above = column.iter().position(|w| *w == id);
        let above = above.and_then(|i| column.get(i.checked_sub(1)?));
        if let Some((session, block, above)) = above.and_then(|a| self.rex_pair(id, *a)) {
            let how = Arrange::Under { block, above };
            self.rex_take(Event::Arrange { session, how });
        }
    }

    /// Window `id` is about to leave `column`, its stack: a block stacked
    /// with another of its session gets a window of its own on its server.
    pub(crate) fn rex_unstacked(&mut self, id: ToplevelId, column: &[ToplevelId]) {
        let with = column
            .iter()
            .find(|w| **w != id && self.rex_pair(id, **w).is_some());
        if let Some((session, block, _)) = with.and_then(|w| self.rex_pair(id, *w)) {
            let how = Arrange::Out(block);
            self.rex_take(Event::Arrange { session, how });
        }
    }

    /// Window `id` moved in its row: its session's windows go in the row's
    /// order on its server too, which is the order they come back in.
    pub(crate) fn rex_reordered(&mut self, id: ToplevelId) {
        let Some((session, _)) = self.rex_windows.get(&id) else {
            return;
        };
        let (rows, _) = self.workspaces.layout();
        let Some(row) = rows.iter().find(|r| r.contains(&id)) else {
            return;
        };
        let blocks: Vec<String> = row
            .iter()
            .filter_map(|w| self.rex_windows.get(w))
            .filter(|(s, _)| s == session)
            .map(|(_, b)| b.clone())
            .collect();
        // Whether they are in that order already is the server's to say: what
        // is known of the blocks here keeps the order they were attached in.
        if blocks.len() < 2 {
            return;
        }
        let session = session.clone();
        let how = Arrange::Order(blocks);
        self.rex_take(Event::Arrange { session, how });
    }

    /// Windows `id` and `other` swapped places in their stack: two blocks
    /// of one session swap on its server too.
    pub(crate) fn rex_swapped(&mut self, id: ToplevelId, other: ToplevelId) {
        if let Some((session, block, other)) = self.rex_pair(id, other) {
            let how = Arrange::Swap { block, other };
            self.rex_take(Event::Arrange { session, how });
        }
    }

    /// Puts the windows of `blocks`, and of the blocks the session's layout
    /// stacks under them, where that layout has them: each under the window
    /// of the block it names, a vertical split, or out from under the one
    /// it is under here. One whose block above has no window yet waits.
    fn rex_stack(&mut self, session: &str, blocks: &[String]) {
        let Some(about) = self.rex.attached.get(session) else {
            return;
        };
        let window = |block: &str| {
            let of = |(id, (s, b)): (&ToplevelId, &(String, String))| {
                (s == session && b == block).then_some(*id)
            };
            self.rex_windows.iter().find_map(of)
        };
        let places = stack_places(&about.blocks, blocks);
        let places: Vec<(ToplevelId, Option<ToplevelId>)> = places
            .into_iter()
            .filter_map(|(block, over)| match over {
                Some(over) => Some((window(block)?, Some(window(over)?))),
                None => Some((window(block)?, None)),
            })
            .collect();
        // One under another that moves follows it on the next round.
        for _ in 0..places.len() {
            let mut moved = false;
            for &(id, above) in &places {
                moved |= match above {
                    Some(above) => self.workspaces.stack_under(id, above),
                    None => self.workspaces.unstack(id),
                };
            }
            if !moved {
                break;
            }
            self.needs_render = true;
        }
    }

    /// Takes a remote session out of the stack: its windows close, and the
    /// programs in them leave the server. The session keeps running there.
    /// A session on this machine is never detached.
    pub(crate) fn detach_session(&mut self, session: &str) {
        self.rex_take(Event::Detach(session.to_owned()));
    }

    fn close_session(&self, session: &str) {
        for (id, _) in self.rex_windows.iter().filter(|(_, (s, _))| s == session) {
            if let Some(Some(tl)) = self.toplevels.get(*id) {
                tl.surface.send_close();
            }
        }
    }

    /// Window `id` is closed here by hand. The last block of a session ends
    /// the session, as [`Self::end_session`] does; one that closes by itself,
    /// as at logout, leaves it to come back.
    pub(crate) fn rex_closing(&mut self, id: ToplevelId) {
        let Some((session, _)) = self.rex_windows.get(&id) else {
            return;
        };
        self.rex_take(Event::Closing(session.clone()));
    }

    /// Ends the session for every client, on every machine.
    pub(crate) fn end_session(&mut self, session: &str) {
        self.rex_take(Event::End(session.to_owned()));
    }

    /// The session the workspace in view is, if it is one.
    pub(crate) fn session_in_view(&self) -> Option<String> {
        let (rows, row) = self.workspaces.layout();
        let session = rows[row].iter().find_map(|w| self.rex_session(*w));
        session.map(|(id, _)| id.to_owned())
    }

    /// Carries the focused window `dy` workspaces down past every remote
    /// session's workspace, and follows it. A block goes to the nearest
    /// session that way on its own server ([`Self::move_block`]). False if
    /// nothing moved yet.
    pub(crate) fn carry_focused(&mut self, dy: i32) -> bool {
        let Some(id) = self.workspaces.focused() else {
            return false;
        };
        if self.rex_windows.contains_key(&id) {
            if !self.move_block(id, dy) {
                self.rex.shake = Some((id, Instant::now()));
                self.needs_render = true;
            }
            return false;
        }
        let remote = self.rex_remote_blocks();
        let closed = |windows: &[ToplevelId]| is_remote_workspace(windows, &remote);
        self.workspaces.move_focused(dy, closed)
    }

    /// Asks block `id`'s server to move it into the nearest session `dy` away
    /// ([`block_target`]), or a new one past the last; the answer brings it
    /// there. False if there is none to ask.
    fn move_block(&mut self, id: ToplevelId, dy: i32) -> bool {
        let Some((session, block)) = self.rex_windows.get(&id).cloned() else {
            return false;
        };
        let Some(about) = self.rex.attached.get(&session) else {
            return false;
        };
        if self.rex.attached.is_moving(&about.endpoint, &block) {
            return true;
        }
        let session_of = |w: ToplevelId| {
            let (s, _) = self.rex_windows.get(&w)?;
            let about = self.rex.attached.get(s).filter(|a| !a.ended)?;
            Some((s.as_str(), about.endpoint.as_str()))
        };
        let (rows, current) = self.workspaces.layout();
        let siblings = self.rex_open().filter(|(s, _)| *s == session).count();
        let (to, beside) = match block_target(&rows, current, dy, &session, session_of) {
            Some((row, to)) => {
                let beside = rows[row]
                    .iter()
                    .copied()
                    .find(|w| session_of(*w).is_some_and(|(s, _)| s == to));
                (Some(to.to_owned()), beside)
            }
            None if dy > 0 && siblings > 1 => (None, None),
            None => return false,
        };
        self.rex_take(Event::Move {
            session,
            block,
            to,
            beside,
        });
        true
    }

    /// The terminal keybinding, whose own command is `cmd`: a new shell block
    /// in the session in view, else a new session here
    /// ([`Self::rex_new_session`]). False leaves the key to its binding.
    pub(crate) fn rex_terminal(&mut self, cmd: &str) -> bool {
        let now = Instant::now();
        let Some(session) = self.session_in_view() else {
            return self.rex_new_session(cmd);
        };
        if !self.term_there() {
            return false;
        }
        let Some(about) = self.rex.attached.get(&session) else {
            return false;
        };
        // A block made on a machine that is not answering opens on a screen
        // nobody is sure of; the workspace's notice already says why.
        if self.rex_state(&session, about, now).cut() {
            let text = format!("{} is not answering", about.host);
            self.say("rex", Said::News(text));
            return true;
        }
        let endpoint = about.endpoint.clone();
        // The watch goes up with the attach, so a session's workspace has
        // one for its server; gone, the keypress has nowhere to go.
        let Some(watch) = self.rex.watches.get(&endpoint) else {
            warn!(session, "no watch for the session's server");
            return true;
        };
        if let Err(e) = watch.ask.send(Ask::NewBlock(session, None)) {
            warn!(%e, "the Rex watch is gone");
        }
        true
    }

    /// A new web page on the address `asker` typed, in the session in view:
    /// a block of its own window there, as a new shell is, which opens
    /// beside the focused window. `asker` hears the new block or why there
    /// is none, when the server has answered; what is wrong before it is
    /// asked comes back here.
    pub(crate) fn rex_page(&mut self, asker: crate::rex_page::Asker) -> Result<(), String> {
        let typed = asker.url();
        let url = sc_omnibar::as_url(typed).ok_or(format!("{typed} is not a web address"))?;
        let none = "no Rex session on this workspace";
        let session = self.session_in_view().ok_or(none)?;
        let about = self.rex.attached.get(&session).ok_or(none)?;
        if self.rex_state(&session, about, Instant::now()).cut() {
            return Err(format!("{} is not answering", about.host));
        }
        let endpoint = about.endpoint.clone();
        let ask = self.rex.number();
        let gone = "the session's server is not watched";
        let watch = self.rex.watches.get(&endpoint).ok_or(gone)?;
        let until = Instant::now() + crate::rex_page::ANSWER;
        let page = Ask::NewPage {
            ask,
            session,
            url,
            until,
        };
        watch.ask.send(page).map_err(|_| gone)?;
        self.rex.pages.ask(ask, asker, until);
        Ok(())
    }

    /// A new session on this machine's server ([`Self::start_session`]).
    /// `cmd` runs instead when no session comes.
    fn rex_new_session(&mut self, cmd: &str) -> bool {
        if !self.rex.local_terminals {
            return false;
        }
        let Some(socket) = sc_rex::local_socket() else {
            return false;
        };
        // With no server here either, that is what the user is told.
        if socket.exists() && !self.term_there() {
            return false;
        }
        let endpoint = socket.to_string_lossy().into_owned();
        self.start_session(endpoint, HERE.to_owned(), Some(cmd.to_owned()), None)
    }

    /// Opens a terminal app from the catalog in a Rex block on this machine,
    /// so it lives in the server's session: it stays when its window goes,
    /// comes back when the desktop does, and is resumed after a restart if it
    /// asks to be. The block goes in the session in view when that is on this
    /// machine, else in a new one. False leaves it to a plain terminal.
    pub(crate) fn rex_app(&mut self, app: App) -> bool {
        if !self.rex.local_terminals {
            return false;
        }
        let Some(socket) = sc_rex::local_socket() else {
            return false;
        };
        if !socket.exists() || !self.term_there() {
            return false;
        }
        let now = Instant::now();
        if let Some(session) = self.session_in_view() {
            if let Some(about) = self.rex.attached.get(&session) {
                let here = sc_rex::remote(&about.endpoint).is_none();
                if here && !self.rex_state(&session, about, now).cut() {
                    if let Some(watch) = self.rex.watches.get(&about.endpoint) {
                        if watch
                            .ask
                            .send(Ask::NewBlock(session, Some(app.clone())))
                            .is_ok()
                        {
                            return true;
                        }
                    }
                }
            }
        }
        let endpoint = socket.to_string_lossy().into_owned();
        self.start_session(endpoint, HERE.to_owned(), None, Some(app))
    }

    /// The window of a block that runs app `id`, in a session on this machine:
    /// apps run here only.
    pub(crate) fn rex_app_window(&self, id: &str) -> Option<ToplevelId> {
        let blocks: HashSet<&str> = self
            .rex
            .attached
            .iter()
            .filter(|(_, about)| !about.ended && sc_rex::remote(&about.endpoint).is_none())
            .flat_map(|(_, about)| about.blocks.iter())
            .filter(|b| b.label == id)
            .map(|b| b.id.as_str())
            .collect();
        self.rex_windows
            .iter()
            .find(|(_, (_, block))| blocks.contains(block.as_str()))
            .map(|(window, _)| *window)
    }

    /// A new session on the server the omnibar knows as `key`
    /// ([`Host::key`]) ([`Self::start_session`]).
    pub(crate) fn rex_start_on(&mut self, key: &str) {
        let Some(reached) = self.rex.reached.iter().find(|r| r.host.key == key) else {
            warn!(key, "the Rex server to start a session on is not known");
            return;
        };
        let Some(endpoint) = reached.endpoint.clone() else {
            let text = format!("{} is not answering", reached.host.machine());
            self.say("rex", Said::News(text));
            return;
        };
        let host = reached.host.label.clone();
        self.start_session(endpoint, host, None, None);
    }

    /// Makes a session on the server at `endpoint`, the one called `host`,
    /// on a thread; [`Self::rex_created`] opens it. It takes the
    /// workspace in view and its name when no window there keeps it out
    /// ([`shuts_out`]), else one of its own. `cmd` runs instead when none
    /// comes. With an app, its block runs the app, which opens outside Rex
    /// when no session comes.
    fn start_session(
        &mut self,
        endpoint: String,
        host: String,
        cmd: Option<String>,
        app: Option<App>,
    ) -> bool {
        let (_, current) = self.workspaces.layout();
        let home = self
            .workspaces
            .free_in_view(|w| shuts_out(w, &host, &self.rex_windows));
        let name = home.map(|_| self.workspaces.names().swap_remove(current));
        let label = name.filter(|n| !n.is_empty());
        let (ask, tx) = (self.rex.number(), self.rex.news.tell.clone());
        let on = host.clone();
        let app_for = app.clone();
        let spawned = std::thread::Builder::new()
            .name("rex-create".into())
            .spawn(move || {
                let made = catch_unwind(|| {
                    create_session(&on, &endpoint, label.as_deref(), app_for.as_ref())
                });
                let created = made.unwrap_or_else(|_| Created::Failed("it went wrong".into()));
                let _ = tx.send(RexNews::Created { ask, created });
            });
        match spawned {
            Ok(_) => {
                let app = app.map(|app| app.id);
                let creating = Creating {
                    cmd,
                    app,
                    home,
                    host,
                };
                self.rex.creating.insert(ask, creating);
                true
            }
            Err(e) => {
                warn!(%e, "cannot start making a Rex session");
                false
            }
        }
    }

    /// The Rex servers to start a session on: those the last search reached
    /// or knew of, and the listed ones it has not asked yet.
    pub(crate) fn rex_hosts(&self) -> Vec<Host> {
        let mut hosts: Vec<Host> = self.rex.reached.iter().map(|r| r.host.clone()).collect();
        for named in &self.rex.hosts {
            if hosts.iter().any(|h| h.key == named.key) {
                continue;
            }
            hosts.push(Host {
                key: named.key.clone(),
                label: named.server.label.clone(),
                names: names(&named.server).collect(),
                source: named.source.clone(),
                reach: Reach::Asking,
            });
        }
        hosts
    }

    /// Adds the server `entry` names to this machine's server's host list.
    pub(crate) fn rex_add_host(&mut self, entry: &str) -> Result<(), String> {
        let entry = entry.trim().to_owned();
        if probe::configured(&entry).is_none() {
            return Err(format!("{entry} is not a Rex server's address"));
        }
        if let Some(h) = self.rex_hosts().iter().find(|h| h.is(&entry)) {
            return Err(format!("{} is known already", h.machine()));
        }
        self.rex_ask_hosts(format!("{entry} was not added"), move |control| {
            Ok(Some(HostsTold::Added(hosts::put(control, &entry)?.id)))
        })
    }

    /// Removes the host `entry` names from this machine's server's host list.
    pub(crate) fn rex_forget_host(&mut self, entry: &str) -> Result<(), String> {
        let hosts = self.rex_hosts();
        let host = forgettable(&hosts, entry.trim())?;
        let id = host.key.clone();
        self.rex_ask_hosts(
            format!("{} was not forgotten", host.label),
            move |control| hosts::remove(control, &id).map(|()| None),
        )
    }

    /// Opens the session's terminal blocks that aren't open yet, on a
    /// workspace of their own ([`Self::go_to_session`]).
    pub(crate) fn attach_session(&mut self, id: &str) {
        let Some(found) = self.rex.found.iter().find(|f| f.session.id == id) else {
            warn!(id, "the Rex session to attach is not one the search found");
            return;
        };
        if found.blocks.is_empty() {
            warn!(id, "the Rex session has no terminal blocks");
            return;
        }
        let about = Attached {
            name: found.session.name.clone(),
            host: found.session.host.clone(),
            endpoint: found.endpoint.clone(),
            blocks: found.blocks.clone(),
            others: Vec::new(),
            ended: false,
            labelling: 0,
        };
        self.open_session(id, about, true);
    }

    /// Opens a session's blocks that aren't open yet; `show` goes to them.
    fn open_session(&mut self, id: &str, about: Attached, show: bool) {
        let id = id.to_owned();
        self.rex_take(Event::Attach { id, about, show });
        self.needs_render = true;
    }

    /// Window `id` of a block launched to open beside the focused window:
    /// [`Self::place_block`] leaves it there.
    pub(crate) fn open_beside(&mut self, id: ToplevelId) {
        self.rex.beside.insert(id);
    }

    /// Window `id` closed, placed or not.
    pub(crate) fn forget_beside(&mut self, id: ToplevelId) {
        self.rex.beside.remove(&id);
    }

    /// Has termxy open a window on the session's `block`, or starts the
    /// window of a web page ([`Self::open_page`]), unless one is already
    /// here or on its way: beside the focused window with `beside`, else
    /// where the session's order has it.
    fn open_block(&mut self, session: &str, block: &str, beside: bool) {
        if self.rex_open().any(|(s, b)| s == session && b == block) {
            return;
        }
        let known = self.rex.attached.get(session);
        let known = known.and_then(|about| about.blocks.iter().find(|b| b.id == block));
        if known.is_some_and(|b| b.kind == Kind::Web) {
            return self.open_page(session, block, beside);
        }
        let block = (session.to_owned(), block.to_owned());
        let coming = crate::term_link::Coming::new(block, beside);
        self.rex.term.coming.push(coming);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_session_s_view_is_found_only_with_a_terminal() {
        let view = json!({"label": "work", "windows": []});
        assert!(found(HERE, "/run/rex.sock", "session:a", &view).is_none());
    }

    #[test]
    fn a_session_of_one_page_is_found() {
        let page = json!({"block_id": "block:p", "label": "page",
            "creator_name": "com.fjordxy.web", "flavor": "com.fjordxy.web.page"});
        let files = json!({"block_id": "block:f", "creator_name": "com.superlogical.fs"});
        let layer = json!({"layout": {"block_id": "block:p"}, "blocks": [page, files]});
        let view = json!({"label": "read", "windows": [{"layers": [layer]}]});
        let found = found(HERE, "/run/rex.sock", "session:a", &view).unwrap();
        assert_eq!(found.session.blocks, 1);
        assert_eq!(found.blocks[0].kind, Kind::Web);
    }

    #[test]
    fn a_refused_key_shakes_the_block_and_leaves_it_in_place() {
        assert_eq!(shake_offset(Duration::ZERO), Some(-0.0));
        let quarter = shake_offset(SHAKE / 4).unwrap();
        assert!((quarter + 1.0).abs() < 1e-3, "left first: {quarter}");
        let three = shake_offset(SHAKE * 3 / 4).unwrap();
        assert!((three - 1.0).abs() < 1e-3, "then right: {three}");
        assert_eq!(shake_offset(SHAKE), None);
    }

    #[test]
    fn a_tailnet_machine_is_listed_only_once_it_answered_as_a_server() {
        let asked = |source: HostSource, known, answer: Option<Result<String, Answer>>| {
            let server = probe::configured("fox.x.ts.net:7297").unwrap();
            let (reach, endpoint) = answer.map_or((Reach::Asking, None), reach_of);
            Asked {
                named: Named {
                    key: "fox.x.ts.net:7297".into(),
                    source,
                    server,
                },
                known,
                reach,
                endpoint,
            }
            .reached()
            .map(|r| (r.host.reach, r.endpoint))
        };
        let tailnet = || HostSource::Tailnet;
        let silent = || Some(Err(Answer::Silent));
        assert_eq!(asked(tailnet(), false, None), None);
        assert_eq!(asked(tailnet(), false, silent()), None);
        assert_eq!(asked(tailnet(), false, Some(Err(Answer::Other))), None);
        assert_eq!(
            asked(tailnet(), true, silent()),
            Some((Reach::Silent, None))
        );
        let fox = "https://fox.x.ts.net:7297".to_string();
        assert_eq!(
            asked(tailnet(), false, Some(Ok(fox.clone()))),
            Some((Reach::Answering, Some(fox)))
        );
        let no = Some(Err(Answer::Refused("no account".into())));
        assert_eq!(
            asked(tailnet(), false, no),
            Some((Reach::Refused("no account".into()), None))
        );
        assert_eq!(
            asked(HostSource::Listed(None), false, silent()),
            Some((Reach::Silent, None))
        );
    }

    fn host(label: &str, source: HostSource) -> Reached {
        let name = format!("{label}.x.ts.net");
        Reached {
            host: Host {
                key: format!("host:{label}"),
                label: label.into(),
                names: vec![name.clone()],
                source,
                reach: Reach::Answering,
            },
            endpoint: Some(format!("https://{name}")),
        }
    }

    #[test]
    fn the_server_s_list_replaces_the_hosts_known_from_it() {
        let listed = |label: &str, source: Option<&str>| Listed {
            id: format!("host:{label}"),
            label: label.into(),
            endpoints: vec![format!("{label}.x.ts.net")],
            source: source.map(str::to_owned),
        };
        let mut rex = Rex {
            reached: vec![
                host("here", HostSource::Here),
                host("fox", HostSource::Listed(None)),
                host("gone", HostSource::Listed(None)),
                host("mtop", HostSource::Tailnet),
                host("box", HostSource::Tailnet),
            ],
            ..Default::default()
        };
        rex.set_listed(&[listed("fox", None), listed("mtop", Some("init.lua:4"))]);
        let keys: Vec<&str> = rex.hosts.iter().map(|n| n.key.as_str()).collect();
        assert_eq!(keys, ["host:fox", "host:mtop"]);
        assert_eq!(
            rex.hosts[1].source,
            HostSource::Listed(Some("init.lua:4".into()))
        );
        assert_eq!(
            rex.hosts[1].server.endpoints,
            ["https://mtop.x.ts.net", "https://mtop.x.ts.net:7297"]
        );
        let left: Vec<&str> = rex.reached.iter().map(|r| r.host.label.as_str()).collect();
        assert_eq!(left, ["here", "fox", "box"]);
    }

    #[test]
    fn only_a_host_a_client_put_in_the_list_is_forgotten() {
        let declared = HostSource::Listed(Some("init.lua:4".into()));
        let hosts = [
            host("fox", HostSource::Listed(None)).host,
            host("mtop", declared).host,
            host("box", HostSource::Tailnet).host,
        ];
        let key = |entry: &str| forgettable(&hosts, entry).map(|h| h.key.as_str());
        assert_eq!(key("host:fox"), Ok("host:fox"));
        assert_eq!(key("fox"), Ok("host:fox"));
        assert_eq!(key("fox.x.ts.net:7297"), Ok("host:fox"));
        assert_eq!(
            key("mtop"),
            Err("mtop is declared in the Rex server's init.lua:4".into())
        );
        assert_eq!(key("box"), Err("box is not in the host list".into()));
    }

    #[test]
    fn a_block_s_place_in_a_stack_takes_the_blocks_under_it_along() {
        let block = |id: &str, over: Option<&str>| sc_rex::view::Block {
            id: id.into(),
            label: String::new(),
            kind: Kind::Terminal,
            over: over.map(str::to_owned),
        };
        // a, b / c / d, e: in the order they were made, not the layout's.
        let known = [
            block("d", Some("c")),
            block("a", None),
            block("b", None),
            block("e", None),
            block("c", Some("b")),
        ];
        let places = |blocks: &[&str]| {
            let blocks: Vec<String> = blocks.iter().map(|b| (*b).to_owned()).collect();
            let mut places = stack_places(&known, &blocks);
            places.sort();
            places
        };
        assert_eq!(
            places(&["b"]),
            [("b", None), ("c", Some("b")), ("d", Some("c"))]
        );
        assert_eq!(places(&["d", "e"]), [("d", Some("c")), ("e", None)]);
        assert!(places(&["gone"]).is_empty());
    }

    #[test]
    fn a_breath_goes_down_to_less_than_half_and_back() {
        assert!((breath(Duration::ZERO) - 1.0).abs() < 1e-3);
        assert!((breath(BREATH / 2) - 0.4).abs() < 1e-3);
        assert!((breath(BREATH) - 1.0).abs() < 1e-3);
    }
}
