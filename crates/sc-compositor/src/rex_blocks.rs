//! Makes sessions, and terminals and pages in them.

use std::panic::catch_unwind;
use std::time::Instant;

use sc_rex::place::{may_move_to, shuts_out};
use sc_rex::sessions::{Attached, HERE};
use sc_rex::verbs::{self};
use serde_json::{json, Value};
use tracing::{debug, warn};

use crate::notices::Said;
use crate::rex::*;
use crate::rex_hosts::*;
use crate::rex_watch::*;
use crate::state::State;
use crate::ui_state::ToplevelId;
use crate::workspaces::RowId;

/// What a new block runs.
const SHELL: &str = "com.superlogical.terminal.shell";

/// A terminal app from the catalog, to run in a block of its own labelled
/// with its id, so a launch finds the block again ([`State::rex_app_window`]).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct App {
    pub id: String,
    pub argv: Vec<String>,
    pub cwd: Option<std::path::PathBuf>,
}

/// A session being made for the terminal key, the omnibar or an app.
pub(crate) struct Creating {
    /// Runs instead when no session comes: the terminal key's own command.
    pub(crate) cmd: Option<String>,
    /// The app it is made for, launched outside Rex when no session comes.
    pub(crate) app: Option<String>,
    /// The workspace it was asked on, when that was empty.
    pub(crate) home: Option<RowId>,
    /// The server's label.
    pub(crate) host: String,
}

/// How making a session went.
pub(crate) enum Created {
    Session(Found),
    /// Nothing answered as a Rex server.
    NoServer(String),
    /// The server gave no session to open; one it made was ended again.
    Failed(String),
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
pub(crate) fn shell_block(endpoint: &str, app: Option<&App>) -> Value {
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

impl State {
    /// Opens the session the terminal key or the omnibar asked for as
    /// `ask`, or the terminal key's plain terminal when none came.
    pub(crate) fn rex_created(&mut self, ask: u64, created: Created) {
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

    /// Whether window `id` may be moved to workspace `row`
    /// ([`may_move_to`]).
    pub(crate) fn may_move_to(&self, id: ToplevelId, row: usize) -> bool {
        let remote = self.rex_remote_blocks();
        let (rows, _) = self.workspaces.layout();
        rows.get(row)
            .is_some_and(|windows| may_move_to(id, windows, &self.rex_windows, &remote))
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
}
