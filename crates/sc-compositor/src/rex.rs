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

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sc_rex::link;
use sc_rex::place::{
    block_slot, block_target, is_remote_workspace, local_opening, remote_blocks, shuts_out,
};
use sc_rex::probe::Memory;
use sc_rex::sessions::{self, Arrange, Attached, Event, Sessions, HERE};
use sc_rex::view::Kind;
use tracing::{debug, warn};

use crate::columns::Mark;
use crate::notices::Said;
use crate::rex_blocks::*;
use crate::rex_hosts::*;
use crate::rex_view::*;
use crate::rex_watch::*;
use crate::state::State;
use crate::ui_state::{self, ToplevelId};
use crate::workspaces::RowId;

/// What every Rex block's window is a window of.
pub(crate) const REX_APP_ID: &str = "rex";

/// How often, and how many times, the sessions here are asked for on start:
/// the server may come up after the compositor.
const RESTORE_EVERY: Duration = Duration::from_secs(2);

const RESTORE_TRIES: u32 = 15;

/// Everything a Rex thread tells the compositor.
pub(crate) enum RexNews {
    /// What this machine's server's host list is, or what asking it did.
    Hosts(HostsTold),
    /// What search `search` has heard so far.
    Answers {
        search: u64,
        answers: Answers,
    },
    /// Search `search` is over.
    Searched(u64),
    /// This machine's sessions, asked for on start.
    Restored(Vec<Found>),
    /// How making the session asked for as `ask` went.
    Created {
        ask: u64,
        created: Created,
    },
    /// What the server's watch `watch` tells, in the order it came about.
    Watch {
        endpoint: String,
        watch: u64,
        told: Told,
    },
    Web(crate::web::Told),
}

/// The channel the Rex threads tell on. Each sends on a clone of `tell`,
/// and the event loop takes `told`.
pub(crate) struct News {
    pub(crate) tell: calloop::channel::Sender<RexNews>,
    pub(crate) told: Option<calloop::channel::Channel<RexNews>>,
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

#[derive(Default)]
pub(crate) struct Rex {
    pub(crate) found: Vec<Found>,
    /// The servers the last search reached, or knew of.
    pub(crate) reached: Vec<Reached>,
    pub(crate) news: News,
    /// The last number given to a search, an ask or a watch.
    pub(crate) numbered: u64,
    /// The search in flight, and when it went out.
    pub(crate) search: Option<(u64, Instant)>,
    /// A host was added while a search was out: another goes when it ends.
    pub(crate) search_again: bool,
    /// This machine's server's host list, asked on every search.
    pub(crate) hosts: Vec<Named>,
    /// That list is followed, from the first turn on.
    pub(crate) hosts_followed: bool,
    /// The host just added, for an open omnibar to go to.
    pub(crate) added: Option<String>,
    /// What each server answered; only search threads lock it.
    pub(crate) memory: Arc<Mutex<Memory>>,
    /// The terminal key makes a session on this machine's server.
    pub(crate) local_terminals: bool,
    pub(crate) term: crate::term_link::TermLink,
    pub(crate) pages: crate::rex_page::Pages,
    /// By the number each was asked as.
    pub(crate) creating: HashMap<u64, Creating>,
    /// By session id: the empty workspace it was made on.
    pub(crate) homes: HashMap<String, RowId>,
    /// That no server answers here was said, and none has since.
    pub(crate) said_no_server: bool,
    /// This machine's sessions were asked for, once on start.
    pub(crate) restore_asked: bool,
    /// New blocks' windows not yet placed, opening beside the focused one.
    pub(crate) beside: HashSet<ToplevelId>,
    /// The sessions attached here, and what is moving of
    /// them: what the watches tell goes in, and what to do comes out.
    pub(crate) attached: Sessions,
    /// By endpoint.
    pub(crate) watches: HashMap<String, Watch>,
    /// The session and block of each window, here or on its way, that the
    /// sessions are yet to be told went.
    pub(crate) open: HashSet<(String, String)>,
    /// The block that refused a key, and when.
    pub(crate) shake: Option<(ToplevelId, Instant)>,
    /// What the last frame was told to draw.
    pub(crate) drawn: Option<RexView>,
    pub(crate) marked: Vec<Option<Mark>>,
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

    pub(crate) fn teller(&self) -> calloop::channel::Sender<RexNews> {
        self.news.tell.clone()
    }

    pub(crate) fn number(&mut self) -> u64 {
        self.numbered += 1;
        self.numbered
    }
}

impl State {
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
    pub(crate) fn show_session(&mut self, id: &str) {
        self.rex_take(Event::Show(id.to_owned()));
    }

    /// Runs the terminal key's own command.
    pub(crate) fn plain_terminal(&mut self, cmd: &str) {
        crate::keybinds::spawn_command(cmd, &mut self.keys.children);
    }

    /// Says that no server answers here, once until one does.
    pub(crate) fn say_no_server(&mut self) {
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
    pub(crate) fn rex_session(&self, id: ToplevelId) -> Option<(&str, &Attached)> {
        let (session, _) = self.rex_windows.get(&id)?;
        Some((session, self.rex.attached.get(session)?))
    }

    /// When the session's machine last answered, by the clock.
    pub(crate) fn rex_heard(&self, session: &Attached) -> &str {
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
    pub(crate) fn rex_rows(&self) -> HashMap<&str, usize> {
        let (rows, _) = self.workspaces.layout();
        let mut found = HashMap::new();
        for (row, windows) in rows.iter().enumerate() {
            for (session, _) in windows.iter().filter_map(|w| self.rex_session(*w)) {
                found.entry(session).or_insert(row);
            }
        }
        found
    }

    /// The session and block of every Rex window here or on its way.
    pub(crate) fn rex_open(&self) -> impl Iterator<Item = &(String, String)> {
        let coming = self.rex.term.coming.iter().map(|c| &c.block);
        let pages = self.rex.pages.coming.iter().map(|c| &c.block);
        self.rex_windows.values().chain(coming).chain(pages)
    }

    pub(crate) fn rex_endpoint(&self, session: &str) -> Option<&str> {
        Some(self.rex.attached.get(session)?.endpoint.as_str())
    }

    pub(crate) fn rex_holds(&self, session: &str) -> bool {
        self.rex.attached.get(session).is_some_and(|a| !a.ended)
    }

    /// The block's window is to map without moving the screen.
    pub(crate) fn rex_hush(&mut self, block: (String, String)) {
        self.rex.attached.hush(block);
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

    /// The windows of blocks whose session is on another machine.
    pub(crate) fn rex_remote_blocks(&self) -> HashSet<ToplevelId> {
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
    pub(crate) fn move_block(&mut self, id: ToplevelId, dy: i32) -> bool {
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
    pub(crate) fn open_session(&mut self, id: &str, about: Attached, show: bool) {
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
}
