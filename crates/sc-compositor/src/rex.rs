//! What the desktop holds of Rex: the sessions attached here, one to a
//! workspace, and a watch on each of their servers ([`crate::rex_watch`]).
//! [`Sessions`] says what comes of what the watches tell and of what is done
//! here; this does it, in windows and workspaces.
//!
//! Everything the Rex threads say comes as [`RexNews`] on one channel the
//! event loop waits on, and [`State::rex_news`] takes each as it comes.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use sc_omnibar::Session;
use sc_rex::link;
use sc_rex::place::block_slot;
use sc_rex::sessions::{self, Arrange, Attached, Event, Sessions, Why, HERE};
use sc_rex::verbs::Unmade;
use sc_rex::view::{Block, Kind};
use tracing::{debug, warn};

use crate::columns::Mark;
use crate::notices::Said;
use crate::opening::{Asked, Opening};
use crate::rex_blocks::Blocks;
use crate::rex_hosts::{Answers, Found, HostsTold, Servers};
use crate::rex_view::RexView;
use crate::rex_watch::{Ask, Told, Watch};
use crate::state::State;
use crate::ui_state::ToplevelId;
use crate::workspaces::RowId;

/// What a terminal's window is a window of.
pub(crate) const REX_APP_ID: &str = "rex";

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
    /// This machine's sessions, once its server is first reached.
    Restored(Vec<Found>),
    /// The session the workspace is, or one made for it.
    Founded {
        row: RowId,
        founded: Result<Found, Unmade>,
    },
    /// The block asked for as `ask`.
    Made {
        ask: u64,
        made: Result<String, sc_rex::Error>,
    },
    /// The block that shows the file asked for as `ask`, and how.
    Opened {
        ask: u64,
        opened: Result<(String, Kind), Unmade>,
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
struct News {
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

#[derive(Default)]
pub(crate) struct Rex {
    news: News,
    /// The last number given to a search, an ask or a watch.
    numbered: u64,
    /// Sessions are made on this machine's server.
    pub local_terminals: bool,
    pub servers: Servers,
    /// This machine's sessions came back: a window may have one made.
    pub restored: bool,
    /// The sessions attached here, and what is moving of them.
    pub attached: Sessions,
    /// By endpoint.
    pub watches: HashMap<String, Watch>,
    pub blocks: Blocks,
    pub term: crate::term_link::TermLink,
    pub pages: crate::rex_page::Pages,
    /// The session and block of each window, here or on its way, and of each
    /// block made here, that the sessions are yet to be told went.
    pub open: HashSet<(String, String)>,
    /// The window that said no, and when.
    pub shake: Option<(ToplevelId, Instant)>,
    /// What the last frame was told to draw.
    drawn: Option<RexView>,
    pub marked: Vec<Option<Mark>>,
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

/// Which of a session's `known` blocks to place for a change to `blocks`:
/// those, and every block stacked under one of them, each with the block
/// it is directly under.
fn stack_places<'a>(known: &'a [Block], blocks: &[String]) -> Vec<(&'a str, Option<&'a str>)> {
    let mut placed: Vec<&Block> = known.iter().filter(|b| blocks.contains(&b.id)).collect();
    loop {
        let has = |id: &str| placed.iter().any(|p| p.id == id);
        let follows = |b: &&Block| !has(&b.id) && b.over.as_deref().is_some_and(has);
        let more: Vec<_> = known.iter().filter(follows).collect();
        if more.is_empty() {
            break;
        }
        placed.extend(more);
    }
    let place = |b: &'a Block| (b.id.as_str(), b.over.as_deref());
    placed.into_iter().map(place).collect()
}

/// `14:02`, local time.
fn clock() -> String {
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&now, &mut tm) };
    format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
}

impl State {
    /// Takes what a Rex thread said, when it says it.
    pub(crate) fn rex_news(&mut self, news: RexNews) {
        match news {
            RexNews::Hosts(told) => self.rex_hosts_told(told),
            RexNews::Answers { search, answers } => self.rex_answers(search, answers),
            RexNews::Searched(search) => self.rex_searched(search),
            RexNews::Restored(found) => self.rex_restored(found),
            RexNews::Founded { row, founded } => self.rex_founded(row, founded),
            RexNews::Made { ask, made } => self.rex_made(ask, made),
            RexNews::Opened { ask, opened } => self.rex_opened(ask, opened),
            RexNews::Watch {
                endpoint,
                watch,
                told,
            } => self.rex_told(endpoint, watch, told),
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

    /// Once per loop turn: what only time or the windows change. A frame is
    /// asked for when what is shown of the sessions has changed, and an open
    /// omnibar follows too.
    pub(crate) fn poll_rex(&mut self) {
        self.rex_follow_hosts();
        let now = Instant::now();
        self.poll_term(now);
        self.poll_pages(now);
        self.rex_settle(now);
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

    /// Gives the sessions `event`, and does what they say.
    pub(crate) fn rex_take(&mut self, event: Event) {
        self.rex_take_at(event, Instant::now());
    }

    fn rex_take_at(&mut self, event: Event, now: Instant) {
        let open = self.rex_open_now();
        let effects = self.rex.attached.transition(event, &open, now);
        self.rex_run(effects);
        let open = self.rex_open_now();
        self.rex.open.extend(open);
    }

    /// Turns what the sessions say into windows, workspaces and asks.
    fn rex_run(&mut self, effects: Vec<sessions::Effect>) {
        use sessions::Effect;
        for effect in effects {
            match effect {
                Effect::Watch(endpoint) => {
                    let (id, news) = (self.rex.number(), self.rex.teller());
                    let here = sc_rex::remote(&endpoint).is_none();
                    if let Some(watch) = Watch::start(&endpoint, here, id, news) {
                        self.rex.watches.insert(endpoint.clone(), watch);
                        let clock = clock();
                        self.rex_take(Event::Watching { endpoint, clock });
                    }
                }
                Effect::Unwatch(endpoint) => drop(self.rex.watches.remove(&endpoint)),
                Effect::Ask { endpoint, ask } => {
                    let watch = self.rex.watches.get(&endpoint);
                    let sent = watch.map(|watch| watch.ask(Ask::Session(ask.clone())));
                    if !matches!(sent, Some(Ok(()))) {
                        self.rex_take(Event::Unsent { endpoint, ask });
                    }
                }
                Effect::Say(sessions::Said::Done(text)) => self.say("rex", Said::Done(text)),
                Effect::Say(sessions::Said::News(text)) => self.say("rex", Said::News(text)),
                Effect::Open {
                    session,
                    block,
                    why,
                } => {
                    let opening = match why {
                        Why::Attached => Opening::WithSession,
                        Why::Elsewhere => Opening::Asked(Asked::default()),
                        Why::Made { by } => match self.rex.blocks.opening_of(by.as_deref()) {
                            Some(opening) => opening,
                            None => self.opening_of_made(&session, by),
                        },
                    };
                    self.rex_open_block(&session, &block, opening);
                }
                Effect::Forget(id) => self.rex.servers.found.retain(|f| f.session.id != id),
                Effect::Rehome {
                    endpoint,
                    block,
                    to,
                    name,
                    asked,
                } => self.rehome_block(&endpoint, &block, &to, &name, asked),
                Effect::Stack { session, blocks } => self.rex_stack(&session, &blocks),
                Effect::Order(session) => self.rex_order(&session),
                Effect::Shut { session, block } => self.rex_shut(&session, &block),
                Effect::Shake { endpoint, block } => {
                    if let Some(id) = self.rex_window_of(&endpoint, &block) {
                        self.rex_stayed(id);
                    }
                }
                Effect::Rename { session, label } => {
                    if let Some(row) = self.workspaces.row_of_session(&session) {
                        self.workspaces.rename_at(row, &label);
                        self.needs_render = true;
                    }
                }
            }
        }
    }

    /// Tells the sessions of each window, here or on its way, that went
    /// since they were last told, and lets go of what nothing keeps then.
    /// Windows go in many places, so they are found here, by what is left.
    fn rex_closed(&mut self, now: Instant) {
        let open: HashSet<(&str, &str)> = self.rex_open().collect();
        let left = |(s, b): &&(String, String)| !open.contains(&(s.as_str(), b.as_str()));
        let mut gone: Vec<_> = self.rex.open.iter().filter(left).cloned().collect();
        if !gone.is_empty() || open.len() != self.rex.open.len() {
            self.rex.open = self.rex_open_now().into_iter().collect();
            gone.sort();
            for (session, block) in gone {
                self.rex_take_at(Event::Closed { session, block }, now);
            }
        }
        let open = |session: &str| self.rex_open().any(|(of, _)| of == session);
        let asked = |row| self.rex.blocks.asked_on(row);
        let stays = |session: &str| self.workspaces.stays(session, asked);
        let left = self.rex.attached.unkept(open, stays);
        let attached = &self.rex.attached;
        let holds = |s: &str| attached.holds(s, now) && !left.iter().any(|left| left == s);
        let was = (self.workspaces.current_id(), self.workspaces.layout().1);
        if self.workspaces.keep_sessions(holds) {
            self.rows_went(was);
        }
        for session in left {
            self.rex_take_at(Event::Left(session), now);
        }
    }

    /// Takes what the server's watch `watch` told, unless the watch is one
    /// dropped since.
    fn rex_told(&mut self, endpoint: String, watch: u64, told: Told) {
        if self.rex.watches.get(&endpoint).map(|w| w.id) != Some(watch) {
            return;
        }
        let event = match told {
            Told::Heard(rtt) => {
                self.rex_titles(&endpoint);
                let clock = clock();
                Event::Heard {
                    endpoint,
                    rtt,
                    clock,
                }
            }
            Told::Seen(seen) => {
                self.web_ports(&endpoint, &seen.ports);
                Event::Seen { endpoint, seen }
            }
            Told::Labelled(session) => Event::Labelled { endpoint, session },
            Told::Ended(session, how) => Event::Ended { session, how },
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
        };
        self.rex_take(event);
    }

    /// The blocks whose windows are on their way, each with its session.
    pub(crate) fn rex_coming(&self) -> impl Iterator<Item = (&str, &str)> {
        let term = self.rex.term.coming.iter().map(|c| &c.block);
        let pages = self.launching.iter().filter_map(|l| l.block.as_ref());
        term.chain(pages).map(|(s, b)| (s.as_str(), b.as_str()))
    }

    /// What of the sessions is open here: each window's block, here or on
    /// its way, and an unnamed one for each asked for.
    pub(crate) fn rex_open(&self) -> impl Iterator<Item = (&str, &str)> {
        let shown = self.rex_windows.values();
        let shown = shown.map(|s| (s.session.as_str(), s.block.as_str()));
        let asked = self.rex.blocks.asked().map(|session| (session, ""));
        shown.chain(self.rex_coming()).chain(asked)
    }

    fn rex_open_now(&self) -> Vec<(String, String)> {
        let owned = |(s, b): (&str, &str)| (s.to_owned(), b.to_owned());
        self.rex_open().map(owned).collect()
    }

    fn rex_block(&self, session: &str, block: &str) -> Option<&Block> {
        let about = self.rex.attached.get(session)?;
        about.blocks.iter().find(|b| b.id == block)
    }

    pub(crate) fn rex_endpoint(&self, session: &str) -> Option<&str> {
        Some(self.rex.attached.get(session)?.endpoint.as_str())
    }

    /// The window of a session's block.
    pub(crate) fn rex_window(&self, session: &str, block: &str) -> Option<ToplevelId> {
        let mut shown = self.rex_windows.iter();
        let of = |s: &sc_rex::place::Shown| s.session == session && s.block == block;
        shown.find(|(_, s)| of(s)).map(|(id, _)| *id)
    }

    fn rex_window_of(&self, endpoint: &str, block: &str) -> Option<ToplevelId> {
        let of = |s: &sc_rex::place::Shown| {
            s.block == block && self.rex_endpoint(&s.session) == Some(endpoint)
        };
        let mut shown = self.rex_windows.iter();
        shown.find(|(_, s)| of(s)).map(|(id, _)| *id)
    }

    pub(crate) fn is_placeholder(&self, id: ToplevelId) -> bool {
        let shown = self.rex_windows.get(&id);
        shown.is_some_and(|s| s.kind == Kind::Placeholder)
    }

    /// Whether window `id` shows only what a session keeps, whose workspace
    /// is then the only one for it.
    pub(crate) fn is_kept_by_rex(&self, id: ToplevelId) -> bool {
        self.rex_windows.get(&id).is_some_and(|s| s.kind.portable())
    }

    /// Whether the block window `id` shows is part of a split. One that is
    /// gone already is part of nothing.
    pub(crate) fn is_split_in_rex(&self, id: ToplevelId) -> bool {
        let shown = self.rex_windows.get(&id);
        let block = shown.and_then(|s| self.rex_block(&s.session, &s.block));
        block.is_some_and(|b| !b.alone)
    }

    /// The workspace of the session that keeps what window `id` shows.
    pub(crate) fn rex_home(&mut self, id: ToplevelId) -> Option<usize> {
        let shown = self.rex_windows.get(&id).filter(|s| s.kind.portable())?;
        let about = self.rex.attached.get(&shown.session)?;
        Some(self.workspaces.host(&shown.session, &about.name, None))
    }

    /// Opens a window on the block, unless one is here or on its way.
    pub(crate) fn rex_open_block(&mut self, session: &str, block: &str, opening: Opening) {
        if self.rex_open().any(|open| open == (session, block)) {
            return;
        }
        self.needs_render = true;
        let known = self.rex_block(session, block);
        let kind = match known.map(|b| b.kind.clone()).unwrap_or_default() {
            Kind::Web => return self.open_page(session, block, opening),
            Kind::Wayland => Kind::Placeholder,
            kind => kind,
        };
        let block = (session.to_owned(), block.to_owned());
        let coming = crate::term_link::Coming::new(block, kind, opening);
        self.rex.term.coming.push(coming);
    }

    /// What this machine's server has on start comes back, and a locked
    /// workspace is not a session that it lacks.
    fn rex_restored(&mut self, found: Vec<Found>) {
        self.rex.restored = true;
        let attached = &self.rex.attached;
        let has = |id: &str| found.iter().any(|f| f.session.id == id);
        let there = |id: &str| attached.contains_key(id) || has(id);
        self.workspaces.keep_sessions(there);
        if self.rex.local_terminals {
            found.into_iter().for_each(|f| self.attach(f, None));
        }
    }

    /// Opens a session the search found, and goes there.
    pub(crate) fn attach_session(&mut self, id: &str) {
        let mut found = self.rex.servers.found.iter();
        let Some(found) = found.find(|f| f.session.id == id).cloned() else {
            return warn!(id, "the Rex session to attach is not one the search found");
        };
        self.attach(found, None);
        if let Some(row) = self.workspaces.row_of_session(id) {
            self.workspace_go(row);
        }
    }

    /// Opens the session, unless it is open, on workspace `home` or the one that
    /// awaits it, else on the last. With nothing to open it gets no other than
    /// one that awaits it, and ends without.
    pub(crate) fn attach(&mut self, found: Found, home: Option<RowId>) {
        let Found {
            session,
            endpoint,
            blocks,
        } = found;
        let Session { id, name, host, .. } = session;
        let known = self.rex.attached.get(&id);
        if known.is_some_and(|known| known.ended.is_none()) {
            return;
        }
        let awaited = home.is_some() || self.workspaces.awaits(&id, &name).is_some();
        if session.blocks > 0 || awaited {
            self.workspaces.host(&id, &name, home);
        }
        let about = Attached::new(name, host, endpoint, blocks);
        self.rex_take(Event::Attach { id, about });
        self.needs_render = true;
    }

    /// Takes a remote session out of the stack: its windows close, and the
    /// programs in them leave the server. The session keeps running there.
    /// A session on this machine is never detached.
    pub(crate) fn detach_session(&mut self, session: &str) {
        self.rex_take(Event::Detach(session.to_owned()));
    }

    /// Ends the session for every client, on every machine.
    pub(crate) fn end_session(&mut self, session: &str) {
        self.rex_take(Event::End(session.to_owned()));
    }

    /// Whether window `id` may be closed here ([`Sessions::closes`]). One
    /// that may not says so.
    pub(crate) fn may_close(&mut self, id: ToplevelId) -> bool {
        let shown = self.rex_windows.get(&id);
        let closes = shown.is_none_or(|s| self.rex.attached.closes(&s.session, &s.block));
        if !closes {
            self.shake(id);
        }
        closes
    }

    /// Window `id` is closed here by hand. One that closes by itself, as at
    /// logout, leaves what it shows to come back.
    pub(crate) fn rex_closing(&mut self, id: ToplevelId) {
        if let Some(shown) = self.rex_windows.get(&id).cloned() {
            self.rex_take(Event::Closing {
                session: shown.session,
                block: shown.block,
            });
        }
    }

    /// The session the workspace in view is, if it is one.
    pub(crate) fn session_in_view(&self) -> Option<String> {
        let (_, row) = self.workspaces.layout();
        self.rex_at(row).map(|(id, _)| id.to_owned())
    }

    /// A session's workspace renamed here renames the session on its
    /// server. An empty name gives back the label the server chose, which
    /// its watch then tells.
    pub(crate) fn rex_relabel(&mut self, row: usize, name: &str) {
        if let Some(session) = self.workspaces.session_at(row).map(str::to_owned) {
            let label = name.to_owned();
            self.rex_take(Event::Relabel { session, label });
        }
    }

    /// A block some session here or found by the search has: its session,
    /// its server, and what it is called.
    pub(crate) fn rex_block_place(&self, block: &str) -> Option<(String, String, String)> {
        let of = |blocks: &[Block]| {
            let found = blocks.iter().find(|b| b.id == block);
            found.map(|b| b.label.clone())
        };
        let attached = self.rex.attached.iter().find_map(|(id, about)| {
            let label = of(&about.blocks)?;
            Some((id.clone(), about.endpoint.clone(), label))
        });
        let (session, endpoint, label) = attached.or_else(|| {
            self.rex.servers.found.iter().find_map(|f| {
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

    /// The window of a block that runs app `id`, in a session on this machine:
    /// apps run here only.
    pub(crate) fn rex_app_window(&self, id: &str) -> Option<ToplevelId> {
        let runs = |b: &&Block| b.kind == Kind::Terminal && b.label == id;
        self.rex.attached.iter().find_map(|(session, about)| {
            let here = about.ended.is_none() && sc_rex::remote(&about.endpoint).is_none();
            let mut blocks = about.blocks.iter().filter(|b| here && runs(b));
            blocks.find_map(|b| self.rex_window(session, &b.id))
        })
    }

    /// Goes to the window of Rex block `block`, on its session's workspace.
    pub(crate) fn focus_rex_block(&mut self, block: &str) {
        let window = self.rex_windows.iter().find(|(_, s)| s.block == block);
        match window.map(|(id, _)| *id) {
            Some(id) => self.go_to_window(id),
            None => debug!(block, "no window here for the block"),
        }
    }

    /// The sessions attached here, as the Agents tool is told them: each
    /// one's server, its machine, its workspace and how its link is.
    pub(crate) fn rex_attached(&self) -> Vec<sc_controls_model::Session> {
        use sc_controls_model::protocol::LinkState;
        let now = Instant::now();
        let attached = self.rex.attached.iter();
        let attached = attached.filter(|(_, about)| about.ended.is_none());
        let sessions = attached.map(|(id, about)| {
            let row = self.workspaces.row_of_session(id);
            sc_controls_model::Session {
                id: id.clone(),
                server: about.endpoint.clone(),
                host: (about.host != HERE).then(|| about.host.clone()),
                place: row.map(|row| format!("ws {}", row + 1)),
                link: match self.rex_state(id, about, now) {
                    link::State::Reconnecting { .. } => LinkState::Reconnecting,
                    link::State::Offline => LinkState::Offline,
                    _ => LinkState::Up,
                },
            }
        });
        let mut sessions: Vec<_> = sessions.collect();
        sessions.sort_by(|a, b| a.id.cmp(&b.id));
        sessions
    }

    /// Moves window `id` to where its session's layout has its block, among
    /// the session's windows in the row.
    pub(crate) fn place_block(&mut self, id: ToplevelId) {
        let Some(shown) = self.rex_windows.get(&id).cloned() else {
            return;
        };
        let about = self.rex.attached.get(&shown.session);
        let (Some(about), Some(row)) = (about, self.workspaces.row_of_any(&[id])) else {
            return;
        };
        let (rows, _) = self.workspaces.layout();
        let others = rows[row].iter().filter(|w| **w != id).enumerate();
        let siblings = others.filter_map(|(at, w)| {
            let other = self.rex_windows.get(w)?;
            (other.session == shown.session).then_some((at, other.block.as_str()))
        });
        let siblings: Vec<(usize, &str)> = siblings.collect();
        let order: Vec<String> = about.blocks.iter().map(|b| b.id.clone()).collect();
        if let Some(at) = block_slot(&order, &shown.block, &siblings) {
            self.workspaces.slot(id, at);
        }
        self.rex_stack(&shown.session, &[shown.block]);
    }

    /// The window of a Rex block when `other` is one of the same session:
    /// that session, and the two blocks.
    fn rex_pair(&self, id: ToplevelId, other: ToplevelId) -> Option<(String, String, String)> {
        let (one, other) = (self.rex_windows.get(&id)?, self.rex_windows.get(&other)?);
        let pair = || (one.session.clone(), one.block.clone(), other.block.clone());
        (one.session == other.session).then(pair)
    }

    /// Window `id` came to its place in its column, or moved there: two
    /// blocks of one session, one above the other, are so on its server too.
    pub(crate) fn rex_stacked(&mut self, id: ToplevelId) {
        for pair in self.workspaces.column_of(id).windows(2) {
            if let Some((session, block, above)) = self.rex_pair(pair[1], pair[0]) {
                let how = Arrange::Under { block, above };
                self.rex_take(Event::Arrange { session, how });
            }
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

    /// The columns of these two windows changed places in the row.
    pub(crate) fn rex_traded(&mut self, moved: ToplevelId, passed: ToplevelId) {
        let Some(session) = self.rex_windows.get(&moved).map(|s| s.session.clone()) else {
            return;
        };
        if ![moved, passed].iter().any(|id| self.is_split_in_rex(*id)) {
            return;
        }
        let blocks = |id| {
            let column = self.workspaces.column_of(id);
            let shown = column.iter().filter_map(|w| self.rex_windows.get(w));
            let blocks = shown.filter(|shown| shown.session == session);
            blocks.map(|shown| shown.block.clone()).collect()
        };
        let how = Arrange::Trade([blocks(moved), blocks(passed)]);
        self.rex_take(Event::Arrange { session, how });
    }

    /// These two windows changed places, each into the other's stack.
    pub(crate) fn rex_swapped(&mut self, one: ToplevelId, other: ToplevelId) {
        if ![one, other].iter().any(|id| self.is_split_in_rex(*id)) {
            return;
        }
        let Some((session, one, other)) = self.rex_pair(one, other) else {
            return;
        };
        let how = Arrange::Swap([one, other]);
        self.rex_take(Event::Arrange { session, how });
    }

    /// Window `id` went out of `column`, its stack, to another workspace. Its
    /// block follows once that one has a session; back here before then, the
    /// window has a new place all the same.
    pub(crate) fn rex_carried(&mut self, id: ToplevelId, column: &[ToplevelId]) {
        self.rex_unstacked(id, column);
        self.rex_reordered(id);
    }

    /// Window `id` came to its place in the row, or moved there: its
    /// session's windows go in the row's order on its server too, which is
    /// the order they come back in.
    pub(crate) fn rex_reordered(&mut self, id: ToplevelId) {
        let shown = self.rex_windows.get(&id);
        let (Some(shown), Some(row)) = (shown, self.workspaces.row_of_any(&[id])) else {
            return;
        };
        let (rows, _) = self.workspaces.layout();
        let row = rows[row].iter().filter_map(|w| self.rex_windows.get(w));
        let blocks = row.filter(|other| other.session == shown.session);
        let blocks: Vec<String> = blocks.map(|other| other.block.clone()).collect();
        if blocks.len() < 2 {
            return;
        }
        let session = shown.session.clone();
        let how = Arrange::Order(blocks);
        self.rex_take(Event::Arrange { session, how });
    }

    /// Puts the windows of `blocks`, and of the blocks the session's layout
    /// stacks under them, where that layout has them: each under the window
    /// of the block it names, a vertical split, or out from under the one
    /// it is under here. One whose block above has no window yet waits.
    fn rex_stack(&mut self, session: &str, blocks: &[String]) {
        let Some(about) = self.rex.attached.get(session) else {
            return;
        };
        let places = stack_places(&about.blocks, blocks);
        let places: Vec<(ToplevelId, Option<ToplevelId>)> = places
            .into_iter()
            .filter_map(|(block, over)| match over {
                Some(over) => {
                    let above = self.rex_window(session, over)?;
                    Some((self.rex_window(session, block)?, Some(above)))
                }
                None => Some((self.rex_window(session, block)?, None)),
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

    /// Puts the windows of `session` in the order of its blocks.
    fn rex_order(&mut self, session: &str) {
        let about = self.rex.attached.get(session);
        let (Some(about), Some(row)) = (about, self.workspaces.row_of_session(session)) else {
            return;
        };
        let blocks = about.blocks.iter();
        let ids = blocks.filter_map(|b| self.rex_window(session, &b.id));
        let ids: Vec<ToplevelId> = ids.collect();
        self.pull_switcher_view();
        self.workspaces.order(row, &ids);
        self.sync_switcher();
        self.needs_render = true;
    }

    /// Block `block` is attached session `to`'s now. Its window went there
    /// first when it was `asked` to move here; when another client moved it,
    /// its window follows, to a workspace called `name` when it is new.
    fn rehome_block(&mut self, endpoint: &str, block: &str, to: &str, name: &str, asked: bool) {
        let attached = &self.rex.attached;
        let ours = |s: &str| attached.get(s).is_some_and(|a| a.endpoint == endpoint);
        let term = self.rex.term.coming.iter_mut().map(|c| &mut c.block);
        let pages = self.launching.iter_mut().filter_map(|l| l.block.as_mut());
        let coming = term.chain(pages);
        for (session, _) in coming.filter(|(s, b)| b == block && ours(s)) {
            to.clone_into(session);
        }
        let Some(id) = self.rex_window_of(endpoint, block) else {
            if !self.rex_coming().any(|open| open == (to, block)) {
                let (session, block) = (to.to_owned(), block.to_owned());
                self.rex_take(Event::Closed { session, block });
            }
            return;
        };
        if let Some(shown) = self.rex_windows.get_mut(&id) {
            to.clone_into(&mut shown.session);
        }
        if asked {
            return self.rex_reordered(id);
        }
        self.pull_switcher_view();
        let row = self.workspaces.host(to, name, None);
        let front = self.in_front() == Some(id);
        if self.workspaces.move_aside(id, row) {
            self.place_block(id);
            if front {
                self.show_workspace_toward(true, 0);
            }
        }
        self.sync_switcher();
        self.needs_render = true;
    }

    /// Window `id` went where what it shows can't: it goes back to its
    /// session's workspace, with the screen if it is in front, and says no.
    pub(crate) fn send_back(&mut self, id: ToplevelId) {
        self.pull_switcher_view();
        if let Some(row) = self.rex_home(id) {
            let from = self.workspaces.row_of_any(&[id]).unwrap_or(row);
            let moved = if self.in_front() == Some(id) {
                let moved = self.workspaces.move_to(id, row);
                self.show_workspace_toward(moved, row.cmp(&from) as i32);
                moved
            } else {
                self.workspaces.move_aside(id, row)
            };
            if moved {
                self.place_block(id);
            }
        }
        self.sync_switcher();
        self.shake(id);
    }

    /// Carries the focused window `dy` workspaces down, past every one that
    /// can't have it ([`Self::may_move_to`]), and follows it; its block
    /// follows too ([`Self::rex_settle`]). False if it stayed.
    pub(crate) fn carry_focused(&mut self, dy: i32) -> bool {
        let Some(id) = self.workspaces.focused() else {
            return false;
        };
        let rows = 0..self.workspaces.layout().0.len();
        let open: Vec<bool> = rows.map(|row| self.may_move_to(id, row)).collect();
        let column = self.workspaces.column_of(id);
        let moved = self.workspaces.move_focused(dy, |row| !open[row]);
        if moved {
            self.rex_carried(id, &column);
        } else {
            self.shake(id);
        }
        moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_s_place_in_a_stack_takes_the_blocks_under_it_along() {
        let block = |id: &str, over: Option<&str>| Block {
            id: id.into(),
            label: String::new(),
            kind: Kind::Terminal,
            over: over.map(str::to_owned),
            alone: false,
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
