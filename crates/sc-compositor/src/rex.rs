//! Rex sessions as workspaces. A session's terminal blocks open as windows,
//! each a terminal running `sc-rex-attach`. The server keeps the session:
//! closing the windows detaches from it and ends nothing.

use std::error::Error;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use sc_catalog::AppEntry;
use sc_omnibar::Session;
use sc_rex::Control;
use serde_json::{json, Value};
use tracing::{debug, warn};

use crate::state::State;

/// What every Rex block's window is a window of.
const REX_APP_ID: &str = "rex";

// shortcut: the compositor waits on these calls. A local server answers in
// about a millisecond and a stuck one costs this much per call; put the
// connection on the event loop with the first transport that leaves the
// machine.
const TIMEOUT: Duration = Duration::from_millis(250);

type Views = Vec<(String, Value)>;

/// Every session on the local server, each with its `session.view`.
fn views() -> Result<Views, Box<dyn Error>> {
    let socket = sc_rex::local_socket().ok_or("no XDG_RUNTIME_DIR")?;
    let stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let mut control = Control::open(stream, "springchick", None)?;
    // Lets this connection read every session without joining any as a
    // client other clients would see.
    let (all, _) = control.call("session.attach_all", json!({"event_scope": "session"}))?;
    let mut views = Vec::new();
    for session in all["sessions"].as_array().into_iter().flatten() {
        let Some(id) = session["session_id"].as_str() else {
            continue;
        };
        let (view, _) = control.call("session.view", json!({"session_id": id}))?;
        views.push((id.to_owned(), view));
    }
    control.close();
    Ok(views)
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
    /// Every session on the local server; none when there is no server.
    pub(crate) fn rex_sessions(&self) -> Vec<Session> {
        let views = views()
            .inspect_err(|e| debug!(%e, "no Rex sessions to list"))
            .unwrap_or_default();
        views
            .into_iter()
            .map(|(id, view)| Session {
                name: view["label"].as_str().unwrap_or_default().to_owned(),
                host: "here".to_owned(),
                blocks: sc_rex::view::terminals(&view).len(),
                attached: self.rex_windows.values().any(|(session, _)| *session == id),
                id,
            })
            .collect()
    }

    /// Opens the session's terminal blocks on the empty workspace at the
    /// bottom of the stack, and names it after the session.
    // shortcut: every block is launched at once, so they tile in the order
    // their windows map, not the session's. Launch one per mapped window if
    // the order matters in use.
    pub(crate) fn attach_session(&mut self, id: &str) {
        let view = match views() {
            Ok(views) => views.into_iter().find(|(session, _)| session == id),
            Err(e) => {
                warn!(%e, id, "cannot reach the Rex server to attach");
                return;
            }
        };
        let Some((_, view)) = view else {
            warn!(id, "the Rex session to attach is gone");
            return;
        };
        let blocks = sc_rex::view::terminals(&view);
        if blocks.is_empty() {
            warn!(id, "the Rex session has no terminal blocks");
            return;
        }
        self.workspace_go(usize::MAX);
        if let Some(ws) = self.workspaces.row_of_any(&[]) {
            self.workspaces
                .rename_at(ws, view["label"].as_str().unwrap_or_default());
        }
        let program = attach_program();
        for block in blocks {
            let entry = AppEntry {
                id: REX_APP_ID.to_owned(),
                name: block.label,
                exec: format!("{program} {id} {}", block.id),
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
