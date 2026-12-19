//! Rex sessions as workspaces. A session's terminal blocks open as windows
//! on a workspace of the session's own. The server keeps the session:
//! closing the windows detaches from it and ends nothing.
//!
//! Servers (this machine's, the hosts in its list, and the tailnet's) are
//! asked side by side on a thread ([`search`]); the compositor only reads
//! the last answer. The list is this machine's server's own (`hosts.list`),
//! read and followed on a thread ([`follow_hosts`]): the omnibar's add and
//! forget go to that server.
//! A thread per attached server ([`watch_server`]) reads its sessions once
//! and then takes the server's events, and ends a session and brings it
//! back: the server holds an ended session only for the client that ended it.

use std::collections::{HashMap, HashSet, VecDeque};
use std::error::Error;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, SendError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use sc_catalog::{quote_exec, AppEntry};
use sc_layout::Rect;
use sc_omnibar::{Host, HostSource, Reach, Session};
use sc_rex::hosts::{self, Listed, Move};
use sc_rex::link;
use sc_rex::place::{
    block_slot, block_target, is_remote_workspace, local_opening, may_move_to, remote_blocks,
};
use sc_rex::probe::{self, Answer, Memory, Server};
use sc_rex::proto::Incoming;
use sc_rex::sessions::{self, Attached, Event, Sessions, HERE};
use sc_rex::verbs::{self, Went};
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

/// The program in each block's terminal, as a server's client list names it.
const ATTACH: &str = "sc-rex-attach";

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

/// How long before this machine's server is asked for its hosts again
/// after it did not answer, and after it answered as one too old to keep any.
const HOSTS_RETRY: Duration = Duration::from_secs(5);
const HOSTS_RETRY_OLD: Duration = Duration::from_secs(60);

/// How long the thread following the hosts sleeps without an event.
const HOSTS_WAIT: Duration = Duration::from_secs(60);

/// A session some server reported, and what attaching it takes.
#[derive(Clone)]
struct Found {
    session: Session,
    /// For [`sc_rex::connect`].
    endpoint: String,
    /// Its terminal blocks, in the session's order.
    blocks: Vec<sc_rex::view::Block>,
}

/// A session being made for the terminal key, or from the omnibar.
struct Creating {
    made: Receiver<Created>,
    /// Runs instead when no session comes: the terminal key's own command.
    cmd: Option<String>,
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
    /// What it is known by: its id in the host list, the entry of an older
    /// config or `state.toml`, or this machine's socket.
    key: String,
}

/// What the threads that ask this machine's server about its hosts tell.
enum HostsTold {
    /// The list, on joining and each time it changed.
    Listed(Vec<Listed>),
    /// The entry the omnibar added, and its key in the list or why not.
    Added(String, Result<String, String>),
    /// The label of the host the omnibar could not forget, and why.
    Kept(String, String),
    /// How giving the list each older entry went ([`move_hosts`]).
    Moved(MovedHosts),
}

/// Why the list was not given an older entry.
struct Unmoved {
    why: String,
    /// The server did not answer: it is tried again when it does.
    away: bool,
}

/// Whether the list has been given what an older config and `state.toml` hold.
#[derive(Default, PartialEq)]
enum Moving {
    #[default]
    Idle,
    Out,
    /// Tried, with the server answering: what is left waits for a restart.
    Tried,
}

/// A server as the last search left it, and where it answered.
#[derive(Clone, Debug, PartialEq)]
struct Reached {
    host: Host,
    endpoint: Option<String>,
}

/// What a search found: the sessions, and the servers to start one on.
#[derive(Default)]
struct Answers {
    sessions: Vec<Found>,
    hosts: Vec<Reached>,
}

/// How making a session went.
enum Created {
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
    /// A new shell block in the session, answered through `reply`: made on
    /// the watch's connection, which is already attached and spared the
    /// dial-and-handshake a fresh one costs.
    NewBlock {
        session: String,
        reply: Sender<Made>,
    },
}

/// What a watch tells. A failure comes as the words to say.
enum Told {
    /// The server answered a beat, this fast.
    Heard(Duration),
    /// The followed sessions: on each beat, and when an event changed them.
    Seen(Seen),
    /// The session asked to end.
    Ended(String, Result<(), String>),
    /// The session had no window left, and the watch ended it.
    Emptied(String),
    /// The session that came back.
    Undone(Result<String, String>),
    /// The label asked for the session went to its server, or failed to.
    Labelled(String),
    /// Where the block asked to move went, or why it stayed.
    Moved(String, Result<Went, String>),
    /// The session that holds the block, with its label; `None` when none does.
    Found(String, Result<Option<(String, String)>, String>),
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
    told: Receiver<Told>,
}

/// What making a block came to: the session and the new blocks' ids.
type Made = Result<(String, Vec<String>), String>;

#[derive(Default)]
pub(crate) struct Rex {
    found: Vec<Found>,
    /// The servers the last search reached, or knew of.
    reached: Vec<Reached>,
    /// The search in flight, and when it went out.
    search: Option<(Receiver<Answers>, Instant)>,
    /// A host was added while a search was out: another goes when it ends.
    search_again: bool,
    /// The hosts in this machine's server's list, then those still to move
    /// there, asked on every search.
    hosts: Vec<Named>,
    /// This machine's server's host list, as it last gave it.
    listed: Vec<Listed>,
    /// An older config's `[rex] hosts`.
    config_old: Vec<String>,
    /// What an older config or `state.toml` names that the list lacks.
    old: Vec<String>,
    moving: Moving,
    /// What the threads asking about the hosts tell, and the end they tell on.
    hosts_told: Option<(Sender<HostsTold>, Receiver<HostsTold>)>,
    hosts_asked: bool,
    /// What each server answered; only search threads lock it.
    memory: Arc<Mutex<Memory>>,
    /// The blocks being made on a server, one receiver per ask.
    making: Vec<Receiver<Made>>,
    /// The terminal key makes a session on this machine's server.
    local_terminals: bool,
    /// `[rex] terminal`: termxy shows the blocks.
    pub(crate) use_term: bool,
    pub(crate) term: crate::term_link::TermLink,
    creating: Vec<Creating>,
    /// By session id: the empty workspace it was made on.
    homes: HashMap<String, RowId>,
    /// That no server answers here was said, and none has since.
    said_no_server: bool,
    /// This machine's sessions, asked for once on start.
    restoring: Option<Receiver<Vec<Found>>>,
    restore_asked: bool,
    /// New blocks' windows not yet placed, opening beside the focused one.
    beside: HashSet<ToplevelId>,
    /// The sessions attached here, and what is held, moving and lost of
    /// them: what the watches tell goes in, and what to do comes out.
    attached: Sessions,
    /// By endpoint.
    watches: HashMap<String, Watch>,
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
        self.use_term = config.terminal == sc_config::RexTerminal::Termxy;
        if !config.old_hosts.is_empty() && config.old_hosts != self.config_old {
            warn!("`[rex] hosts` is no longer read: its hosts go to this machine's Rex server's list once; remove it");
        }
        self.config_old = config.old_hosts.clone();
    }

    /// What an older config and `model`'s `state.toml` still name is asked
    /// as before, until this machine's server's list has it.
    pub(crate) fn set_old(&mut self, model: &sc_shell_model::ShellModel) {
        self.old = model.rex_hosts_to_move(&self.config_old);
        self.name_hosts();
    }

    fn name_hosts(&mut self) {
        let listed = self.listed.iter().map(|host| Named {
            server: host.server(),
            source: HostSource::Listed(host.source.clone()),
            key: listed_key(host),
        });
        let old = self.old.iter().filter_map(|entry| {
            Some(Named {
                server: probe::configured(entry)?,
                source: HostSource::Old,
                key: entry.clone(),
            })
        });
        self.hosts = listed.chain(old).collect();
        let keys: Vec<&str> = self.hosts.iter().map(|n| n.key.as_str()).collect();
        let named_once = |r: &Reached| {
            matches!(r.host.source, HostSource::Here | HostSource::Tailnet)
                || keys.contains(&r.host.key.as_str())
        };
        self.reached.retain(named_once);
    }
}

/// What the omnibar names a listed host by.
fn listed_key(host: &Listed) -> String {
    match host.id.as_str() {
        "" => host.label.clone(),
        id => id.to_owned(),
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

/// A connection to `endpoint` that joins no session, and what it listed.
fn reader(endpoint: &str) -> Result<(Control<sc_rex::Link>, Value), sc_rex::Error> {
    let link = sc_rex::connect(endpoint).map_err(sc_rex::Error::Io)?;
    link.set_timeout(Some(TIMEOUT)).map_err(sc_rex::Error::Io)?;
    let mut control = Control::open(link, "springchick", None)?;
    let (all, _) = verbs::attach_all(&mut control)?;
    Ok((control, all))
}

/// Session `id` as its `view` shows it; `None` when nothing could be shown.
fn found(host: &str, endpoint: &str, id: &str, view: &Value) -> Option<Found> {
    let blocks = sc_rex::view::terminals(view);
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
fn create_session(host: &str, endpoint: &str, label: Option<&str>) -> Created {
    let mut control = match reader(endpoint) {
        Ok((control, _)) => control,
        Err(e) => return Created::NoServer(e.to_string()),
    };
    let id = match verbs::create(&mut control, label, Some(shell_block(endpoint))) {
        Ok(id) => id,
        Err(e) => return Created::Failed(e.to_string()),
    };
    let view = verbs::view(&mut control, &id);
    let shown = match &view {
        Ok((view, _)) => found(host, endpoint, &id, view).ok_or("it has no terminal".into()),
        Err(e) => Err(e.to_string()),
    };
    if shown.is_err() {
        if let Err(e) = verbs::end(&mut control, &id, false) {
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
fn shell_block(endpoint: &str) -> Value {
    let mut block = json!({"flavor": SHELL});
    if sc_rex::remote(endpoint).is_none() {
        let display = std::env::var("WAYLAND_DISPLAY").ok();
        block["options"] = json!({"env": desktop_env(display.as_deref())});
    }
    block
}

fn desktop_env(display: Option<&str>) -> Value {
    let mut env = json!({
        "XDG_CURRENT_DESKTOP": "springchick",
        "XDG_SESSION_TYPE": "wayland",
        // Asks the client showing the block, sc-rex-attach.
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
        let endpoints = self.named.server.endpoints.iter();
        let names = endpoints.filter_map(|e| sc_rex::remote(e).map(|(name, _)| name));
        Some(Reached {
            host: Host {
                key: self.named.key.clone(),
                label: self.named.server.label.clone(),
                names: names.collect(),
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
fn search(hosts: Vec<Named>, memory: &Arc<Mutex<Memory>>, out: &Sender<Answers>) {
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
        let _ = out.send(Answers {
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

/// A connection to this machine's server at `endpoint` that joins nothing:
/// it can ask about the hosts, and is sent `hosts_changed` all the same.
fn home(endpoint: &str) -> Result<Control<sc_rex::Link>, sc_rex::Error> {
    let link = sc_rex::connect(endpoint).map_err(sc_rex::Error::Io)?;
    link.set_timeout(Some(TIMEOUT)).map_err(sc_rex::Error::Io)?;
    Control::open(link, "springchick", None)
}

/// Why this machine's server did not take a change to its hosts, as it is
/// said.
fn hosts_why(e: &sc_rex::Error) -> String {
    match e {
        e if hosts::unknown(e) => "this machine's Rex server is too old to keep hosts".into(),
        sc_rex::Error::Rpc(e) => e.message.clone(),
        _ => "no Rex server answers on this machine".into(),
    }
}

/// Reads the host list of this machine's server at `endpoint` and tells it,
/// then again each time the server says it changed. A server that is not
/// there, or went, is asked again every [`HOSTS_RETRY`]. Lasts until nothing
/// listens to `told`.
fn follow_hosts(endpoint: &str, told: &Sender<HostsTold>) {
    let follow = || -> Result<(), sc_rex::Error> {
        let mut control = home(endpoint)?;
        let socket = control.get_ref().fd().map_err(sc_rex::Error::Io)?;
        let mut hash: Option<String> = None;
        loop {
            if hash.is_none() {
                let list = hosts::list(&mut control)?;
                hash = Some(list.hash);
                if told.send(HostsTold::Listed(list.hosts)).is_err() {
                    control.close();
                    return Ok(());
                }
            }
            let link = control.get_ref();
            link.set_nonblocking(true).map_err(sc_rex::Error::Io)?;
            let end = loop {
                match control.poll() {
                    Ok(Some(Incoming::Event { payload, .. })) => {
                        let new = hosts::changed(&payload);
                        if new.is_some_and(|new| Some(new) != hash.as_deref()) {
                            hash = None;
                        }
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => break Ok(()),
                    Err(e) => break Err(e),
                }
            };
            let link = control.get_ref();
            link.set_nonblocking(false).map_err(sc_rex::Error::Io)?;
            end?;
            if hash.is_some() {
                wait(Some(&socket), None, Instant::now() + HOSTS_WAIT);
            }
        }
    };
    let mut said_old = false;
    loop {
        let retry = match follow() {
            Ok(()) => return,
            Err(e) if hosts::unknown(&e) => {
                if !std::mem::replace(&mut said_old, true) {
                    warn!(%e, "this machine's Rex server is too old to keep hosts");
                }
                HOSTS_RETRY_OLD
            }
            Err(e) => {
                debug!(%e, endpoint, "no host list from this machine's Rex server");
                HOSTS_RETRY
            }
        };
        std::thread::sleep(retry);
    }
}

/// Puts the server `entry` names in the host list of the server at
/// `endpoint`: the host as stored, and the list after.
fn add_host(endpoint: &str, entry: &str) -> Result<(Listed, Vec<Listed>), String> {
    let mut control = home(endpoint).map_err(|e| hosts_why(&e))?;
    let list = hosts::list(&mut control).map_err(|e| hosts_why(&e))?;
    let host = match hosts::moving(entry, &list.hosts) {
        Move::Put(host) => host,
        Move::There => return Err("its machine is in the host list already".into()),
        Move::NoServer => return Err("it is not a Rex server's address".into()),
    };
    let stored = hosts::put(&mut control, host).map_err(|e| hosts_why(&e))?;
    let list = hosts::list(&mut control).map_err(|e| hosts_why(&e))?;
    control.close();
    Ok((stored, list.hosts))
}

/// Removes host `id` from the host list of the server at `endpoint`: the
/// list after.
fn forget_host(endpoint: &str, id: &str) -> Result<Vec<Listed>, String> {
    let mut control = home(endpoint).map_err(|e| hosts_why(&e))?;
    hosts::remove(&mut control, id).map_err(|e| hosts_why(&e))?;
    let list = hosts::list(&mut control).map_err(|e| hosts_why(&e))?;
    control.close();
    Ok(list.hosts)
}

type MovedHosts = Vec<(String, Result<(), Unmoved>)>;

/// Gives the host list of the server at `endpoint` each of `entries`, which
/// an older config or `state.toml` named, unless it has the machine
/// already: how each went, and the list after. An entry is done only once
/// the server has answered for it, so one it could not take is kept.
fn move_hosts(endpoint: &str, entries: Vec<String>) -> (MovedHosts, Option<Vec<Listed>>) {
    let unmoved = |e: &sc_rex::Error| Unmoved {
        why: hosts_why(e),
        away: !matches!(e, sc_rex::Error::Rpc(_)),
    };
    let mut control = match home(endpoint) {
        Ok(control) => control,
        Err(e) => {
            let went = entries.into_iter().map(|entry| (entry, Err(unmoved(&e))));
            return (went.collect(), None);
        }
    };
    let mut put = |entry: &str| -> Result<(), sc_rex::Error> {
        let list = hosts::list(&mut control)?;
        match hosts::moving(entry, &list.hosts) {
            Move::Put(host) => {
                let label = hosts::put(&mut control, host)?.label;
                info!(
                    entry,
                    label, "a Rex host moved to this machine's server's list"
                );
            }
            Move::There => debug!(entry, "the Rex host is in the server's list already"),
            Move::NoServer => warn!(entry, "not a Rex server's address, dropped"),
        }
        Ok(())
    };
    let went: MovedHosts = entries
        .into_iter()
        .map(|entry| {
            let how = put(&entry).map_err(|e| unmoved(&e));
            (entry, how)
        })
        .collect();
    let list = hosts::list(&mut control).ok().map(|list| list.hosts);
    control.close();
    (went, list)
}

/// A connection that can ask about every session and is sent their events,
/// and the sessions there with the `seq` they were listed at. `token`
/// continues the client of a connection that dropped, which is who can
/// bring back what it ended.
fn join(
    endpoint: &str,
    token: Option<&str>,
) -> Result<(Control<sc_rex::Link>, Value, u64), Failure> {
    let link = sc_rex::connect(endpoint)?;
    link.set_timeout(Some(WATCH_TIMEOUT))?;
    let mut control = Control::open(link, "springchick", token)?;
    let (list, seq) = verbs::attach_all(&mut control)?;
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

    /// Makes one call and tells the sessions its answer.
    fn make(&mut self, call: Call, told: &Sender<Told>) -> Result<(), sc_rex::Error> {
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
                let ours = [ATTACH, crate::term_link::NAME];
                let (others, seq) = match verbs::clients(&mut self.control, id) {
                    Ok((clients, seq)) => (link::others(&clients, &self.me, &ours), seq),
                    Err(e) if verbs::gone(&e) => {
                        self.take(Input::Gone(id), now);
                        return Ok(());
                    }
                    // The server answered, and the session is there.
                    Err(sc_rex::Error::Rpc(_)) => (Vec::new(), 0),
                    Err(e) => return Err(e),
                };
                self.take(Input::Clients { id, others, seq }, now);
            }
            Call::End(id) => match verbs::end(&mut self.control, &id, false) {
                Ok(()) => {
                    info!(id, "ended a Rex session with no window left");
                    self.take(Input::Ended(&id), now);
                    let _ = told.send(Told::Emptied(id));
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
        Ok(())
    }

    /// Takes the events and makes the calls they ask for, until none is left.
    fn settle(&mut self, told: &Sender<Told>) -> Result<(), sc_rex::Error> {
        loop {
            self.drain()?;
            let Some(call) = self.calls.pop_front() else {
                return Ok(());
            };
            self.make(call, told)?;
        }
    }

    /// Tells the sessions when they changed, or `again`.
    fn tell(&mut self, told: &Sender<Told>, again: bool) {
        let seen = self.sessions.seen();
        if again || self.told.as_ref() != Some(&seen) {
            self.told = Some(seen.clone());
            let _ = told.send(Told::Seen(seen));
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
/// silent server is rejoined on the next beat.
fn watch_server(endpoint: &str, asked: Receiver<Ask>, wake: UnixStream, told: Sender<Told>) {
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
                Ask::NewBlock { session, reply } => {
                    let made = match &mut server {
                        None => Err("the server is not answering".to_string()),
                        Some(joined) => {
                            let block = shell_block(endpoint);
                            verbs::new_window(&mut joined.control, &session, block).map_err(|e| {
                                dead = !matches!(e, sc_rex::Error::Rpc(_));
                                e.to_string()
                            })
                        }
                    };
                    let _ = reply.send(made.map(|blocks| (session, blocks)));
                    None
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
                Ask::Session(Asked::Find(block)) => {
                    let found = match &mut server {
                        Some(joined) => verbs::list(&mut joined.control).and_then(|(list, _)| {
                            verbs::holder(&mut joined.control, &list, &block)
                        }),
                        None => Err(away()),
                    };
                    dead = found
                        .as_ref()
                        .is_err_and(|e| !matches!(e, sc_rex::Error::Rpc(_)));
                    Some(Told::Found(block, found.map_err(|e| e.to_string())))
                }
                Ask::Session(Asked::End(id)) => {
                    let ended = match &mut server {
                        Some(joined) => verbs::end(&mut joined.control, &id, true),
                        None => Err(away()),
                    };
                    if let (Ok(()), Some(joined)) = (&ended, &mut server) {
                        sessions.retain(|s| *s != id);
                        joined.take(Input::Ended(&id), now);
                    }
                    Some(Told::Ended(id, ended.map_err(why)))
                }
                Ask::Session(Asked::Undo) => {
                    let back = match &mut server {
                        Some(joined) => verbs::undo(&mut joined.control),
                        None => Err(away()),
                    };
                    Some(Told::Undone(back.map_err(why)))
                }
            };
            if let Some(answer) = answer {
                let _ = told.send(answer);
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
                    let _ = told.send(Told::Heard(rtt));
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

fn watch(endpoint: &str) -> Option<Watch> {
    let (asks, asked) = channel();
    let (tell, told) = channel();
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
        .spawn(move || watch_server(&server, asked, woken, tell))
        .map_err(|e| warn!(%e, endpoint, "cannot start the Rex watch"))
        .ok()?;
    Some(Watch {
        ask: Asks { asks, wake },
        told,
    })
}

/// `14:02`, local time.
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
        let (tx, rx) = channel();
        let (hosts, memory) = (self.rex.hosts.clone(), self.rex.memory.clone());
        let spawned = std::thread::Builder::new()
            .name("rex-search".into())
            .spawn(move || {
                search(hosts, &memory, &tx);
            });
        match spawned {
            Ok(_) => self.rex.search = Some((rx, Instant::now())),
            Err(e) => warn!(%e, "cannot start the Rex search"),
        }
    }

    /// Once per loop turn: takes what the threads have answered, and asks
    /// for a frame when what the sessions show has changed. An open omnibar
    /// follows too.
    pub(crate) fn poll_rex(&mut self) {
        self.poll_rex_hosts();
        self.poll_rex_search();
        self.poll_rex_making();
        self.poll_rex_creating();
        self.poll_rex_restore();
        let now = Instant::now();
        self.poll_term(now);
        self.poll_rex_watches(now);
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

    fn poll_rex_search(&mut self) {
        let Some((search, _)) = &self.rex.search else {
            return;
        };
        loop {
            match search.try_recv() {
                Ok(answers) => {
                    self.rex.found = answers.sessions;
                    self.rex.reached = answers.hosts;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
            }
        }
        self.rex.search = None;
        if self.rex.search_again {
            self.rex_search();
        }
    }

    /// Starts following this machine's server's hosts, once, and takes what
    /// the threads asking about them have told.
    fn poll_rex_hosts(&mut self) {
        if !std::mem::replace(&mut self.rex.hosts_asked, true) {
            if let Some(socket) = sc_rex::local_socket() {
                let endpoint = socket.to_string_lossy().into_owned();
                let (tx, rx) = channel();
                let tell = tx.clone();
                let spawned = std::thread::Builder::new()
                    .name("rex-hosts".into())
                    .spawn(move || follow_hosts(&endpoint, &tell));
                match spawned {
                    Ok(_) => self.rex.hosts_told = Some((tx, rx)),
                    Err(e) => warn!(%e, "cannot follow the Rex hosts"),
                }
            }
        }
        loop {
            let told = match &self.rex.hosts_told {
                Some((_, told)) => told.try_recv(),
                None => return,
            };
            match told {
                Ok(told) => self.rex_hosts_told(told),
                Err(_) => return,
            }
        }
    }

    fn rex_hosts_told(&mut self, told: HostsTold) {
        match told {
            HostsTold::Listed(listed) => {
                if listed != self.rex.listed {
                    self.rex.listed = listed;
                    self.rex.name_hosts();
                    self.rex_hosts_named();
                }
                self.rex_move_hosts();
            }
            HostsTold::Added(_, Ok(key)) => {
                if self.omnibar.open {
                    self.omnibar.model.set_hosts(self.rex_hosts());
                    self.omnibar.model.added(&key);
                    self.needs_render = true;
                }
            }
            HostsTold::Added(entry, Err(why)) => {
                warn!(why, entry, "the Rex host was not added");
                let text = format!("{entry} was not added · {why}");
                self.say("rex", Said::News(text));
            }
            HostsTold::Kept(label, why) => {
                warn!(why, label, "the Rex host was not forgotten");
                let text = format!("{label} was not forgotten · {why}");
                self.say("rex", Said::News(text));
            }
            HostsTold::Moved(went) => {
                let mut moved = false;
                let mut kept: Vec<(String, Unmoved)> = Vec::new();
                for (entry, how) in went {
                    match how {
                        Ok(()) => moved |= self.model.rex_host_moved(&entry, &self.rex.config_old),
                        Err(unmoved) => kept.push((entry, unmoved)),
                    }
                }
                if moved {
                    self.rex_keep_old();
                }
                let away = kept.iter().any(|(_, unmoved)| unmoved.away);
                self.rex.moving = match away {
                    true => Moving::Idle,
                    false => Moving::Tried,
                };
                if let Some((entry, unmoved)) = kept.first().filter(|_| !away) {
                    let why = &unmoved.why;
                    warn!(why, entry, left = kept.len(), "Rex hosts were not moved");
                    let text = match kept.len() {
                        1 => format!("{entry} is not in the Rex host list yet · {why}"),
                        n => format!("{n} hosts are not in the Rex host list yet · {why}"),
                    };
                    self.say("rex", Said::News(text));
                }
            }
        }
    }

    /// Gives this machine's server's list what an older config and
    /// `state.toml` still name ([`move_hosts`]), unless that is out or was
    /// tried.
    fn rex_move_hosts(&mut self) {
        if self.rex.old.is_empty() || self.rex.moving != Moving::Idle {
            return;
        }
        let (Some((tell, _)), Some(socket)) = (&self.rex.hosts_told, sc_rex::local_socket()) else {
            return;
        };
        let endpoint = socket.to_string_lossy().into_owned();
        let (tell, entries) = (tell.clone(), self.rex.old.clone());
        let spawned = std::thread::Builder::new()
            .name("rex-hosts-move".into())
            .spawn(move || {
                let (went, listed) = move_hosts(&endpoint, entries);
                if let Some(listed) = listed {
                    let _ = tell.send(HostsTold::Listed(listed));
                }
                let _ = tell.send(HostsTold::Moved(went));
            });
        match spawned {
            Ok(_) => self.rex.moving = Moving::Out,
            Err(e) => warn!(%e, "cannot move the Rex hosts"),
        }
    }

    /// The config was read again: what it names of old is moved too.
    pub(crate) fn rex_old_hosts_changed(&mut self) {
        self.rex.set_old(&self.model);
        if self.rex.moving == Moving::Tried {
            self.rex.moving = Moving::Idle;
        }
        self.rex_move_hosts();
    }

    /// Saves what is left to move, and asks only that.
    fn rex_keep_old(&mut self) {
        let path = sc_shell_model::persist::state_path();
        if let Err(e) = sc_shell_model::persist::save(&self.model, &path) {
            warn!(?e, "the Rex hosts left to move could not be kept");
        }
        self.rex.set_old(&self.model);
        self.rex_hosts_named();
    }

    /// The hosts asked changed: a search that is out, or an open omnibar,
    /// asks them.
    fn rex_hosts_named(&mut self) {
        if self.omnibar.open || self.rex.search.is_some() {
            self.rex.search_again = true;
            self.rex_search();
        }
        self.needs_render = true;
    }

    /// Opens the windows of blocks a keypress made ([`Self::rex_terminal`]).
    fn poll_rex_making(&mut self) {
        let making = std::mem::take(&mut self.rex.making);
        for rx in making {
            match rx.try_recv() {
                Ok(Ok((session, blocks))) => self.open_new_blocks(&session, &blocks),
                Ok(Err(e)) => {
                    warn!(e, "the Rex server would not make a block");
                    self.say("rex", Said::News("no block from the server".into()));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => self.rex.making.push(rx),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
            }
        }
    }

    /// Opens the sessions the terminal key or the omnibar made, or the
    /// terminal key's plain terminal when none came.
    fn poll_rex_creating(&mut self) {
        let creating = std::mem::take(&mut self.rex.creating);
        for c in creating {
            let Creating {
                made,
                cmd,
                home,
                host,
            } = &c;
            let on = match host.as_str() {
                HERE => "this machine",
                host => host,
            };
            match made.try_recv() {
                Ok(Created::Session(found))
                    if self.rex.attached.contains_key(&found.session.id) =>
                {
                    self.rex.said_no_server = false;
                    self.show_session(&found.session.id);
                }
                Ok(Created::Session(found)) => {
                    self.rex.said_no_server = false;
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
                        self.rex.homes.insert(found.session.id.clone(), *home);
                    }
                    self.open_session(&found.session.id, about, true);
                }
                Ok(Created::NoServer(e)) => match cmd {
                    Some(cmd) => {
                        debug!(e, "no Rex server here");
                        self.plain_terminal(cmd);
                        self.say_no_server();
                    }
                    None => {
                        warn!(e, host, "no Rex server to make a session on");
                        let text = format!("no Rex server answers on {on}");
                        self.say("rex", Said::News(text));
                    }
                },
                Ok(Created::Failed(why)) => match cmd {
                    Some(cmd) => {
                        warn!(why, "no Rex session from this machine's server");
                        self.plain_terminal(cmd);
                        let text = format!("no Rex session here · {why} · a plain terminal");
                        self.say("rex", Said::News(text));
                    }
                    None => {
                        warn!(why, host, "no Rex session from the server");
                        let text = format!("no Rex session on {on} · {why}");
                        self.say("rex", Said::News(text));
                    }
                },
                Err(std::sync::mpsc::TryRecvError::Empty) => self.rex.creating.push(c),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    if let Some(cmd) = cmd {
                        self.plain_terminal(cmd);
                    }
                }
            }
        }
    }

    /// On start, this machine's sessions come back on their own workspaces.
    fn poll_rex_restore(&mut self) {
        if !std::mem::replace(&mut self.rex.restore_asked, true) && self.rex.local_terminals {
            if let Some(socket) = sc_rex::local_socket() {
                let endpoint = socket.to_string_lossy().into_owned();
                let (tx, rx) = channel();
                let spawned = std::thread::Builder::new()
                    .name("rex-restore".into())
                    .spawn(move || {
                        for _ in 0..RESTORE_TRIES {
                            match sessions_on(HERE, &endpoint) {
                                Ok(found) => {
                                    let _ = tx.send(found);
                                    return;
                                }
                                Err(e) => debug!(%e, "no Rex server here yet"),
                            }
                            std::thread::sleep(RESTORE_EVERY);
                        }
                    });
                match spawned {
                    Ok(_) => self.rex.restoring = Some(rx),
                    Err(e) => warn!(%e, "cannot ask for this machine's Rex sessions"),
                }
            }
        }
        let Some(rx) = &self.rex.restoring else {
            return;
        };
        let found = match rx.try_recv() {
            Ok(found) => {
                self.rex.said_no_server = false;
                found
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Vec::new(),
        };
        self.rex.restoring = None;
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

    /// Opens windows for blocks the server just made in an attached session.
    fn open_new_blocks(&mut self, session: &str, blocks: &[String]) {
        let (session, blocks) = (session.to_owned(), blocks.to_vec());
        self.rex_take(Event::Made { session, blocks });
    }

    /// Gives the sessions `event`, and does what they say.
    fn rex_take(&mut self, event: Event) {
        self.rex_take_at(event, Instant::now());
    }

    fn rex_take_at(&mut self, event: Event, now: Instant) {
        let open: Vec<(String, String)> = self.rex_open().cloned().collect();
        let effects = self.rex.attached.transition(event, &open, now);
        self.rex_run(effects);
    }

    /// Turns what the sessions say into windows, workspaces and asks.
    fn rex_run(&mut self, effects: Vec<sessions::Effect>) {
        use sessions::Effect;
        for effect in effects {
            match effect {
                Effect::Watch(endpoint) => {
                    if let Some(watch) = watch(&endpoint) {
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
                    endpoint,
                    block,
                    label,
                    beside,
                } => {
                    self.open_block(&session, &endpoint, &block, &label, beside);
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

    /// Takes what the watches tell: first what they saw, then, once what
    /// has no window left is forgotten, their answers, and last what they
    /// saw arrive.
    fn poll_rex_watches(&mut self, now: Instant) {
        if self.rex.attached.is_idle() {
            return;
        }
        let open: Vec<(String, String)> = self.rex_open().cloned().collect();
        let mut effects = Vec::new();
        let mut answers = Vec::new();
        for (endpoint, watch) in &self.rex.watches {
            while let Ok(told) = watch.told.try_recv() {
                let endpoint = endpoint.clone();
                let event = match told {
                    Told::Heard(rtt) => Event::Heard {
                        endpoint,
                        rtt,
                        clock: clock(),
                    },
                    Told::Seen(seen) => Event::Seen { endpoint, seen },
                    Told::Labelled(session) => Event::Labelled { endpoint, session },
                    Told::Ended(session, how) => {
                        answers.push(Event::Ended { session, how });
                        continue;
                    }
                    Told::Emptied(session) => {
                        answers.push(Event::Emptied(session));
                        continue;
                    }
                    Told::Undone(back) => {
                        answers.push(Event::Undone { endpoint, back });
                        continue;
                    }
                    Told::Moved(block, went) => {
                        if let Err(why) = &went {
                            debug!(block, why, "the Rex block did not move");
                        }
                        answers.push(Event::Moved {
                            endpoint,
                            block,
                            went,
                        });
                        continue;
                    }
                    Told::Found(block, found) => {
                        if let Err(why) = &found {
                            debug!(block, why, "no Rex session was found for a block");
                        }
                        answers.push(Event::Found {
                            endpoint,
                            block,
                            found,
                        });
                        continue;
                    }
                };
                effects.extend(self.rex.attached.transition(event, &open, now));
            }
        }
        effects.extend(self.rex.attached.transition(Event::Settle, &open, now));
        let attached = &self.rex.attached;
        self.rex.homes.retain(|id, _| attached.contains_key(id));
        self.rex_run(effects);
        for answer in answers {
            self.rex_take_at(answer, now);
        }
        self.rex_take_at(Event::Arrive, now);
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
        let on_their_way = self.launching.iter_mut().filter_map(|l| l.rex.as_mut());
        for (s, b) in on_their_way.chain(coming) {
            if b == block && ours(s) {
                // It maps on its new session's workspace.
                to.clone_into(s);
                launching = true;
            }
        }
        let Some(id) = self.rex_window_of(endpoint, block) else {
            if !launching {
                self.open_block(to, endpoint, block, "shell", false);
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
        let launching = self.launching.iter().filter_map(|l| l.rex.as_ref());
        let coming = self.rex.term.coming.iter().map(|c| &c.block);
        let attaching = launching.chain(coming).any(|(s, _)| s == id);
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
        let launching = self.launching.iter().filter_map(|l| l.rex.as_ref());
        let coming = self.rex.term.coming.iter().map(|c| &c.block);
        self.rex_windows.values().chain(launching).chain(coming)
    }

    /// The session block `id` is open in here.
    pub(crate) fn rex_session_of(&self, id: &str) -> Option<String> {
        self.rex_open()
            .find(|(_, b)| b == id)
            .map(|(s, _)| s.clone())
    }

    pub(crate) fn rex_endpoint(&self, session: &str) -> Option<&str> {
        Some(self.rex.attached.get(session)?.endpoint.as_str())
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

    /// The workspace session `id` was made on, while it is still empty.
    fn rex_home(&self, id: &str) -> Option<usize> {
        let home = self.rex.homes.get(id)?;
        self.workspaces.empty_at(*home)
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
            Some(about) => self.workspaces.go_to_session(&about.name, home),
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
            return;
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
        if let Some(at) = block_slot(&order, block, &siblings) {
            // The siblings were counted without this window in the row.
            let from = rows[row].iter().position(|w| *w == id);
            let at = at - usize::from(from.is_some_and(|from| from < at));
            self.workspaces.slot(id, at);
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

    /// Ends the session for every client, on every machine. Its server holds
    /// it for [`sessions::HELD`], and [`Self::undo_end`] brings it back.
    pub(crate) fn end_session(&mut self, session: &str) {
        self.rex_take(Event::End(session.to_owned()));
    }

    /// The session ended last that its server still holds, by name.
    pub(crate) fn rex_held(&self) -> Option<String> {
        let held = self.rex.attached.held(Instant::now());
        held.map(str::to_owned)
    }

    /// Brings back the session ended last. The watch answers.
    pub(crate) fn undo_end(&mut self) {
        self.rex_take(Event::Undo);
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
        let (tx, rx) = channel();
        match watch.ask.send(Ask::NewBlock { session, reply: tx }) {
            Ok(()) => self.rex.making.push(rx),
            Err(e) => warn!(%e, "the Rex watch is gone"),
        }
        true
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
        let endpoint = socket.to_string_lossy().into_owned();
        self.start_session(endpoint, HERE.to_owned(), Some(cmd.to_owned()))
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
        self.start_session(endpoint, host, None);
    }

    /// Makes a session on the server at `endpoint`, the one called `host`,
    /// on a thread; [`Self::poll_rex_creating`] opens it. It takes the
    /// workspace in view and its name when that is empty, else one of its
    /// own: no workspace holds two sessions. `cmd` runs instead when none
    /// comes.
    fn start_session(&mut self, endpoint: String, host: String, cmd: Option<String>) -> bool {
        let (_, current) = self.workspaces.layout();
        let home = self.workspaces.empty_in_view();
        let name = home.map(|_| self.workspaces.names().swap_remove(current));
        let label = name.filter(|n| !n.is_empty());
        let (tx, rx) = channel();
        let on = host.clone();
        let spawned = std::thread::Builder::new()
            .name("rex-create".into())
            .spawn(move || {
                let _ = tx.send(create_session(&on, &endpoint, label.as_deref()));
            });
        match spawned {
            Ok(_) => {
                self.rex.creating.push(Creating {
                    made: rx,
                    cmd,
                    home,
                    host,
                });
                true
            }
            Err(e) => {
                warn!(%e, "cannot start making a Rex session");
                false
            }
        }
    }

    /// The Rex servers to start a session on: those the last search reached
    /// or knew of, and the named ones it has not asked yet.
    pub(crate) fn rex_hosts(&self) -> Vec<Host> {
        let mut hosts: Vec<Host> = self.rex.reached.iter().map(|r| r.host.clone()).collect();
        for named in &self.rex.hosts {
            if hosts.iter().any(|h| h.is(&named.key)) {
                continue;
            }
            let endpoints = named.server.endpoints.iter();
            let names = endpoints.filter_map(|e| sc_rex::remote(e).map(|(name, _)| name));
            hosts.push(Host {
                key: named.key.clone(),
                label: named.server.label.clone(),
                names: names.collect(),
                source: named.source.clone(),
                reach: Reach::Asking,
            });
        }
        hosts
    }

    /// Adds the server `entry` names to this machine's server's host list,
    /// on a thread: an open omnibar goes to it once it is there, and a
    /// notice says why when it is not. `Err` says why it was not tried.
    pub(crate) fn rex_add_host(&mut self, entry: &str) -> Result<(), String> {
        let entry = entry.trim().to_owned();
        if probe::configured(&entry).is_none() {
            return Err(format!("{entry} is not a Rex server's address"));
        }
        if let Some(h) = self.rex_hosts().iter().find(|h| h.is(&entry)) {
            return Err(format!("{} is known already", h.machine()));
        }
        let (Some((tell, _)), Some(socket)) = (&self.rex.hosts_told, sc_rex::local_socket()) else {
            return Err("no Rex server on this machine to keep it".into());
        };
        let endpoint = socket.to_string_lossy().into_owned();
        let tell = tell.clone();
        std::thread::Builder::new()
            .name("rex-host-add".into())
            .spawn(move || {
                let added = add_host(&endpoint, &entry).map(|(stored, listed)| {
                    let _ = tell.send(HostsTold::Listed(listed));
                    listed_key(&stored)
                });
                let _ = tell.send(HostsTold::Added(entry, added));
            })
            .map_err(|e| format!("cannot ask the Rex server: {e}"))?;
        Ok(())
    }

    /// Removes the host known as `entry` (its key, its label or its
    /// address) from this machine's server's host list, on a thread; one
    /// still to move there is only no longer asked. `Err` says why it was
    /// not tried: a host the server's configuration declares stays.
    pub(crate) fn rex_forget_host(&mut self, entry: &str) -> Result<(), String> {
        let entry = entry.trim();
        let hosts = self.rex_hosts();
        let named = |h: &&Host| h.key == entry || h.label == entry || h.is(entry);
        let listed = |h: &&Host| matches!(h.source, HostSource::Listed(_) | HostSource::Old);
        let Some(host) = hosts.iter().filter(listed).find(named) else {
            return Err(format!("{entry} is not in the host list"));
        };
        let label = host.label.clone();
        match &host.source {
            HostSource::Old => {
                self.model.rex_host_moved(&host.key, &self.rex.config_old);
                self.rex_keep_old();
                if self.omnibar.open {
                    self.omnibar.model.set_hosts(self.rex_hosts());
                }
                return Ok(());
            }
            HostSource::Listed(Some(declared)) => {
                return Err(format!(
                    "{label} is declared in the Rex server's {declared}"
                ));
            }
            _ => {}
        }
        let stored = self.rex.listed.iter().find(|h| listed_key(h) == host.key);
        let Some(id) = stored.map(|h| h.id.clone()).filter(|id| !id.is_empty()) else {
            return Err(format!("{label} has no id in the host list"));
        };
        let (Some((tell, _)), Some(socket)) = (&self.rex.hosts_told, sc_rex::local_socket()) else {
            return Err("no Rex server on this machine".into());
        };
        let endpoint = socket.to_string_lossy().into_owned();
        let tell = tell.clone();
        std::thread::Builder::new()
            .name("rex-host-forget".into())
            .spawn(move || {
                let _ = tell.send(match forget_host(&endpoint, &id) {
                    Ok(listed) => HostsTold::Listed(listed),
                    Err(why) => HostsTold::Kept(label, why),
                });
            })
            .map_err(|e| format!("cannot ask the Rex server: {e}"))?;
        Ok(())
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

    /// Opens a terminal window attached to the session's `block`, unless one
    /// is already here or on its way: beside the focused window with
    /// `beside`, else where the session's order has it.
    fn open_block(
        &mut self,
        session: &str,
        endpoint: &str,
        block: &str,
        label: &str,
        beside: bool,
    ) {
        if self.rex_open().any(|(s, b)| s == session && b == block) {
            return;
        }
        if self.term_ready() {
            let block = (session.to_owned(), block.to_owned());
            let coming = crate::term_link::Coming::new(block, beside);
            self.rex.term.coming.push(coming);
            return;
        }
        self.launch_block(session, endpoint, block, label, beside);
    }

    /// Opens a block in a terminal of its own after termxy couldn't.
    pub(crate) fn open_block_alone(&mut self, session: &str, block: &str, beside: bool) {
        let Some(about) = self.rex.attached.get(session) else {
            return;
        };
        let known = about.blocks.iter().find(|b| b.id == block);
        let label = known.map_or("shell", |b| &b.label).to_owned();
        let endpoint = about.endpoint.clone();
        self.launch_block(session, &endpoint, block, &label, beside);
    }

    fn launch_block(
        &mut self,
        session: &str,
        endpoint: &str,
        block: &str,
        label: &str,
        beside: bool,
    ) {
        let program = crate::launcher::beside(ATTACH);
        // Quoted: the entry's exec is parsed again, and none of these is
        // ours to vouch for.
        let argv = [program.as_str(), "--server", endpoint, session, block];
        let exec: Vec<String> = argv.iter().map(|arg| quote_exec(arg)).collect();
        let entry = AppEntry {
            id: REX_APP_ID.to_owned(),
            name: label.to_owned(),
            exec: exec.join(" "),
            terminal: true,
            closes_unasked: true,
            ..Default::default()
        };
        self.launch(
            &entry,
            REX_APP_ID,
            sc_layout::Side::Right,
            Some((session.to_owned(), block.to_owned())),
            beside,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_shell_on_this_machine_is_told_of_the_desktop() {
        let here = shell_block("/run/user/1000/rex/server.sock");
        assert_eq!(here["flavor"], SHELL);
        assert_eq!(here["options"]["env"]["BROWSER"], "rex-open");
        let away = shell_block("https://fox.example.ts.net:7297");
        assert_eq!(away, json!({"flavor": SHELL}));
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
        assert_eq!(
            asked(HostSource::Old, false, Some(Err(Answer::Other))),
            Some((Reach::NoServer, None))
        );
    }

    #[test]
    fn a_breath_goes_down_to_less_than_half_and_back() {
        assert!((breath(Duration::ZERO) - 1.0).abs() < 1e-3);
        assert!((breath(BREATH / 2) - 0.4).abs() < 1e-3);
        assert!((breath(BREATH) - 1.0).abs() < 1e-3);
    }
}
