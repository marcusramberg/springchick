//! Rex sessions as workspaces. A session's terminal blocks open as windows,
//! each a terminal running `sc-rex-attach`. The server keeps the session:
//! closing the windows detaches from it and ends nothing.
//!
//! Servers are found, not configured: the one on this machine, and every
//! tailnet device named like one ([`sc_rex::tailnet`]). Asking them happens
//! on a thread, since a machine that is away answers slowly or never; the
//! compositor only ever reads the last answer.

use std::error::Error;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use sc_catalog::{quote_exec, AppEntry};
use sc_omnibar::Session;
use sc_rex::Control;
use serde_json::{json, Value};
use tracing::{debug, warn};

use crate::state::State;
use crate::ui_state::ToplevelId;

/// What every Rex block's window is a window of.
const REX_APP_ID: &str = "rex";

/// For each call to a server, on the search thread.
const TIMEOUT: Duration = Duration::from_secs(3);

/// A search out this long has hung somewhere no timeout reaches, and the
/// next one stops waiting for it.
const GIVE_UP: Duration = Duration::from_secs(60);

/// A session some server reported, and what attaching it takes.
struct Found {
    session: Session,
    /// For [`sc_rex::connect`].
    endpoint: String,
    /// Its terminal blocks, in the session's order.
    blocks: Vec<sc_rex::view::Block>,
}

#[derive(Default)]
pub(crate) struct Rex {
    found: Vec<Found>,
    /// The search in flight, and when it went out.
    search: Option<(Receiver<Vec<Found>>, Instant)>,
}

type Failure = Box<dyn Error + Send + Sync>;

/// Every session on the server at `endpoint`.
fn sessions_on(host: &str, endpoint: &str) -> Result<Vec<Found>, Failure> {
    let link = sc_rex::connect(endpoint)?;
    link.set_timeout(Some(TIMEOUT))?;
    let mut control = Control::open(link, "springchick", None)?;
    // Lets this connection read every session without joining any as a
    // client other clients would see.
    let (all, _) = control.call("session.attach_all", json!({"event_scope": "session"}))?;
    let mut found = Vec::new();
    for session in all["sessions"].as_array().into_iter().flatten() {
        let Some(id) = session["session_id"].as_str() else {
            continue;
        };
        let view = match control.call("session.view", json!({"session_id": id})) {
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
        let blocks = sc_rex::view::terminals(&view);
        // Nothing of it could be shown.
        if blocks.is_empty() {
            continue;
        }
        found.push(Found {
            session: Session {
                id: id.to_owned(),
                name: view["label"].as_str().unwrap_or_default().to_owned(),
                host: host.to_owned(),
                blocks: blocks.len(),
                attached: false,
            },
            endpoint: endpoint.to_owned(),
            blocks,
        });
    }
    control.close();
    Ok(found)
}

/// The tailnet devices named like a Rex server; none without Tailscale.
fn tailnet_servers() -> Vec<sc_rex::tailnet::Peer> {
    let child = Command::new("tailscale")
        .args(["status", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        return Vec::new();
    };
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
    let status: Value = serde_json::from_slice(&out).unwrap_or_default();
    sc_rex::tailnet::servers(&status)
}

/// This machine's server first, so a session it also serves over the tailnet
/// is listed once, as `here`.
// shortcut: servers are asked one after another, so each one that hangs adds
// TIMEOUT; ask them side by side if a tailnet grows many.
fn search() -> Vec<Found> {
    let mut servers = Vec::new();
    if let Some(socket) = sc_rex::local_socket() {
        servers.push(("here".to_owned(), socket.to_string_lossy().into_owned()));
    }
    servers.extend(tailnet_servers().into_iter().map(|p| (p.label, p.endpoint)));
    let mut found: Vec<Found> = Vec::new();
    for (host, endpoint) in servers {
        match sessions_on(&host, &endpoint) {
            Ok(sessions) => {
                for s in sessions {
                    if !found.iter().any(|f| f.session.id == s.session.id) {
                        found.push(s);
                    }
                }
            }
            Err(e) => debug!(%e, host, endpoint, "no Rex sessions from"),
        }
    }
    found
}

/// Beside our own binary when it is there (a build tree, a package), else
/// from PATH.
fn attach_program() -> String {
    const NAME: &str = "sc-rex-attach";
    std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join(NAME)))
        .filter(|beside| beside.exists())
        .map_or(NAME.to_owned(), |p| p.to_string_lossy().into_owned())
}

impl State {
    /// Asks every server again, unless a search is already out.
    pub(crate) fn rex_search(&mut self) {
        let out = |(_, since): &(_, Instant)| since.elapsed() < GIVE_UP;
        if self.rex.search.as_ref().is_some_and(out) {
            return;
        }
        let (tx, rx) = channel();
        let spawned = std::thread::Builder::new()
            .name("rex-search".into())
            .spawn(move || {
                let _ = tx.send(search());
            });
        match spawned {
            Ok(_) => self.rex.search = Some((rx, Instant::now())),
            Err(e) => warn!(%e, "cannot start the Rex search"),
        }
    }

    /// Takes a finished search's answer; an open omnibar shows it at once.
    pub(crate) fn poll_rex(&mut self) {
        let Some((search, _)) = &self.rex.search else {
            return;
        };
        match search.try_recv() {
            Ok(found) => self.rex.found = found,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
        }
        self.rex.search = None;
        if self.omnibar.open {
            let sessions = self.rex_sessions();
            self.omnibar.model.set_sessions(sessions);
            self.needs_render = true;
        }
    }

    /// The session and block of every Rex window here and every one on its
    /// way.
    fn rex_open(&self) -> impl Iterator<Item = &(String, String)> {
        let launching = self.launching.iter().filter_map(|l| l.rex.as_ref());
        self.rex_windows.values().chain(launching)
    }

    /// The sessions the last search found.
    pub(crate) fn rex_sessions(&self) -> Vec<Session> {
        let found = self.rex.found.iter();
        found
            .map(|f| Session {
                attached: self.rex_open().any(|(session, _)| *session == f.session.id),
                ..f.session.clone()
            })
            .collect()
    }

    /// Moves to the workspace a Rex block's new window belongs on, right
    /// before it is placed: its session's, or the empty one at the bottom of
    /// the stack, which takes the session's name. Windows map long after the
    /// attach, and the workspace in view then may be any.
    pub(crate) fn go_to_session(&mut self, id: ToplevelId) {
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
        self.workspaces.go_to(usize::MAX);
        if let Some(found) = self.rex.found.iter().find(|f| f.session.id == *session) {
            if let Some(ws) = self.workspaces.row_of_any(&[]) {
                self.workspaces.rename_at(ws, &found.session.name);
            }
        }
    }

    /// Opens the session's terminal blocks that aren't open yet, on a
    /// workspace of their own ([`Self::go_to_session`]).
    // shortcut: every block is launched at once, so they tile in the order
    // their windows map, not the session's. Launch one per mapped window if
    // the order matters in use.
    pub(crate) fn attach_session(&mut self, id: &str) {
        let Some(found) = self.rex.found.iter().find(|f| f.session.id == id) else {
            warn!(id, "the Rex session to attach is not one the search found");
            return;
        };
        let (endpoint, blocks) = (found.endpoint.clone(), found.blocks.clone());
        if blocks.is_empty() {
            warn!(id, "the Rex session has no terminal blocks");
            return;
        }
        // Where the windows will land, when the screen can go there now.
        self.workspace_go(usize::MAX);
        let program = attach_program();
        for block in blocks {
            if self.rex_open().any(|(s, b)| s == id && *b == block.id) {
                continue;
            }
            // Quoted: the entry's exec is parsed again, and none of these is
            // ours to vouch for.
            let argv = [program.as_str(), "--server", &endpoint, id, &block.id];
            let exec: Vec<String> = argv.iter().map(|arg| quote_exec(arg)).collect();
            let entry = AppEntry {
                id: REX_APP_ID.to_owned(),
                name: block.label,
                exec: exec.join(" "),
                terminal: true,
                ..Default::default()
            };
            self.launch(
                &entry,
                REX_APP_ID,
                sc_layout::Side::Right,
                Some((id.to_owned(), block.id)),
            );
        }
        self.needs_render = true;
    }
}
