//! Where a new window opens, and whether the screen goes to it: beside the
//! window it was asked from, and forward while the person is still there,
//! unless an agent asked.

use std::time::{Duration, Instant};

use sc_layout::Side;
use sc_rex::program::Program;
use sc_rex::view::Kind;
use smithay::wayland::xdg_activation::{XdgActivationToken, XdgActivationTokenData};
use tracing::info;

use crate::layer_shell;
use crate::provenance::{self, Origin};
use crate::state::{AppToplevel, State};
use crate::ui_state::{self, transition, OpenMode, ToplevelId, UiEvent, UiState};
use crate::workspaces::{Place, RowId};

/// How long a window has just opened. It may still move to where its token
/// was asked from, and while it is in front the person has not left the
/// window it came from.
const JUST_OPENED: Duration = Duration::from_secs(5);

/// How long an app is coming back after its first window.
const COMES_BACK: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Opening {
    Asked(Asked),
    /// A block of a session that was attached or came back on start, where
    /// the session's layout has it. A screen that is on the session, or on
    /// nothing, shows the session's first window. An app's window is such a
    /// block once it took the place of one before it.
    WithSession,
}

/// Who asked for a window, as it was then: by default nobody who is here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Asked {
    /// The person, when it is unknown.
    pub by: Origin,
    /// Where they were.
    pub from: Option<Place>,
    pub side: Side,
    /// Whether the person was there.
    pub there: bool,
    pub agent: bool,
    /// When, if it was the person.
    pub at: Option<Instant>,
}

/// Where a window that just came forward was asked from, and when if it was
/// by the person.
type Came = (Place, Option<Instant>);

/// Where a window opens and whether it comes forward, with the person
/// `here`. `open` is where it was asked from, while that is there.
fn judge(
    asked: &Asked,
    open: Option<Place>,
    here: Place,
    came: impl Fn(ToplevelId) -> Option<Came>,
) -> (Option<Place>, bool) {
    let there = open.map_or(asked.there, |from| is_in(from, here, asked.at, came));
    let forward = there && !asked.agent;
    let beside = match open {
        Some(_) if forward => Some(here),
        open => open.or(asked.from),
    };
    (beside, forward)
}

/// Whether the person, `here`, is in `from`: the two are one, or the window
/// they are in just came forward from it, by way of others or not, and is
/// none that they asked for later than `at`.
fn is_in(
    from: Place,
    here: Place,
    at: Option<Instant>,
    came: impl Fn(ToplevelId) -> Option<Came>,
) -> bool {
    let back = |place: &Place| {
        let Place::Window(id) = *place else {
            return None;
        };
        let (from, _) = came(id).filter(|(_, asked)| *asked <= at)?;
        // A window can only be from an older one, but for a token that says
        // else.
        let older = !matches!(from, Place::Window(other) if other >= id);
        older.then_some(from)
    };
    std::iter::successors(Some(here), back).any(|place| place == from)
}

/// Whether a client's token counts. `made_in` is the window it names, which
/// says what it opens is from there; `in_use`, the person is in its client.
pub(crate) fn heard(made_in: Option<ToplevelId>, in_use: bool) -> bool {
    made_in.is_some() || in_use
}

/// Whether the program that said so of itself is still there: by its
/// process, on this machine, else by what it said last.
fn runs(program: &Program, here: bool, is_running: impl Fn(u32) -> bool) -> bool {
    match program.pid.filter(|_| here) {
        Some(pid) => is_running(pid),
        None => program.working,
    }
}

/// Whether a window that opened on a guess, `age` ago, opens anew as its
/// token has it: `forward` or not, and beside `another` than it is.
/// `came_forward` is what it did, and `unseen`, that nobody saw it there.
fn reopens(came_forward: bool, forward: bool, another: bool, unseen: bool, age: Duration) -> bool {
    match came_forward {
        true => !forward && unseen,
        false => (forward || another) && (unseen || age <= JUST_OPENED),
    }
}

/// The place that a window of `app` takes, of the empty `places` of windows
/// before it: the one it was opened `from`, or the next if its app `comes
/// back`.
fn place_of<'a>(
    app: &str,
    from: Option<ToplevelId>,
    comes_back: bool,
    places: impl Iterator<Item = (ToplevelId, &'a str)>,
) -> Option<ToplevelId> {
    let places = places.filter(|(_, of)| *of == app).map(|(place, _)| place);
    let places: Vec<ToplevelId> = places.collect();
    let asked = from.filter(|from| places.contains(from));
    asked.or_else(|| places.first().copied().filter(|_| comes_back))
}

impl State {
    /// The window the user is in, if any.
    pub(crate) fn in_front(&self) -> Option<ToplevelId> {
        ui_state::keyboard_focus(&self.ui)
    }

    /// Where the person is, or is on the way to.
    fn here(&self) -> Place {
        let window = match &self.ui {
            UiState::QuickSwitch { commit, .. } => commit.as_ref().map(|(to, _)| *to),
            _ => self.in_front(),
        };
        let nowhere = Place::Workspace(self.workspaces.current_id());
        window.map_or(nowhere, Place::Window)
    }

    /// For what the person asks for now.
    pub(crate) fn opening_here(&self) -> Opening {
        self.opening_on(Side::Right)
    }

    /// [`Self::opening_here`], on that side of where they are.
    pub(crate) fn opening_on(&self, side: Side) -> Opening {
        Opening::Asked(Asked {
            from: Some(self.here()),
            side,
            there: true,
            at: Some(Instant::now()),
            ..Asked::default()
        })
    }

    /// For what process `pid` asks for now.
    pub(crate) fn opening_for(&self, pid: Option<u32>) -> Opening {
        self.opening_by(self.origin_of_pid(pid), false)
    }

    /// For the page or the file process `pid` asks for: as the token it was
    /// started with has a window open, if that says.
    pub(crate) fn opening_of_page(&self, pid: Option<u32>) -> Opening {
        let token = pid.and_then(provenance::token_of);
        let said = token.and_then(|token| self.opening_by_token(&token.into()));
        said.unwrap_or_else(|| self.opening_for(pid))
    }

    /// For what `by` asks for now, or the person by a `press` in it. What
    /// nobody known asks for is the person's.
    pub(crate) fn opening_by(&self, by: Origin, press: bool) -> Opening {
        let window = self.window_of(&by);
        // A panel is in no row, and over whatever the person is in.
        if by == Origin::Unknown || window.is_some_and(|id| self.pip(id)) {
            return self.opening_here();
        }
        if let Some(id) = window.filter(|id| !self.awaiting_buffer.contains(id)) {
            let (from, at) = (Place::Window(id), press.then(Instant::now));
            return Opening::Asked(Asked {
                by,
                from: Some(from),
                there: is_in(from, self.here(), at, |id| self.came(id)),
                agent: !press && self.is_agent(id),
                at,
                ..Asked::default()
            });
        }
        // Its window is on its way: what it asks for is asked from where that
        // was.
        let its = match self.opening_of(&by) {
            Some(Opening::Asked(asked)) => asked.clone(),
            _ => Asked::default(),
        };
        Opening::Asked(Asked { by, ..its })
    }

    /// For a block of `session` that `by`, if that is known, had its server
    /// make.
    pub(crate) fn opening_of_made(&self, session: &str, by: Option<String>) -> Opening {
        let agent = || self.agent_at_work(session).map(Origin::Window);
        match by.map(Origin::Block).or_else(agent) {
            Some(by) => self.opening_by(by, false),
            None => Opening::Asked(Asked::default()),
        }
    }

    /// The window that `origin` is, or that shows it.
    fn window_of(&self, origin: &Origin) -> Option<ToplevelId> {
        match origin {
            Origin::Unknown => None,
            Origin::Window(id) => Some(*id),
            Origin::Block(block) => {
                let mut shown = self.rex_windows.iter();
                shown.find(|(_, s)| s.block == *block).map(|(id, _)| *id)
            }
        }
    }

    /// How the window that `origin` is opened, or is to open if it is on its
    /// way.
    fn opening_of(&self, origin: &Origin) -> Option<&Opening> {
        if let Some(id) = self.window_of(origin) {
            return Some(&self.toplevels.get(id)?.as_ref()?.opening);
        }
        let mut coming = self.rex.term.coming.iter();
        let coming = coming.find(|c| Origin::Block(c.block.1.clone()) == *origin);
        coming.map(|c| &c.opening)
    }

    /// Where `asked` was asked from, whose window may have come only since.
    fn asked_from(&self, asked: &Asked) -> Option<Place> {
        let by = self.window_of(&asked.by).map(Place::Window);
        by.filter(|by| self.workspaces.is_there(*by)).or(asked.from)
    }

    /// Window `id`, if it just came forward.
    fn came(&self, id: ToplevelId) -> Option<Came> {
        let tl = self.toplevels.get(id)?.as_ref()?;
        match &tl.opening {
            Opening::Asked(asked) if tl.came_forward && tl.opened_at.elapsed() <= JUST_OPENED => {
                Some((self.asked_from(asked)?, asked.at))
            }
            _ => None,
        }
    }

    /// [`judge`], as things are now.
    pub(crate) fn judged(&self, asked: &Asked) -> (Option<Place>, bool) {
        let closed = asked.by != Origin::Unknown && self.opening_of(&asked.by).is_none();
        let open = self.asked_from(asked).filter(|_| !closed);
        let open = open.filter(|from| self.workspaces.is_there(*from));
        judge(asked, open, self.here(), |id| self.came(id))
    }

    /// Whether what opens so would come forward now.
    pub(crate) fn comes_forward(&self, opening: &Opening) -> bool {
        matches!(opening, Opening::Asked(asked) if self.judged(asked).1)
    }

    /// The workspace what opens so would be on now.
    pub(crate) fn row_for(&self, opening: &Opening) -> usize {
        let (beside, forward) = match opening {
            Opening::Asked(asked) => self.judged(asked),
            Opening::WithSession => (None, true),
        };
        self.workspaces.row_for(beside, forward)
    }

    /// The agent that runs in terminal `id`.
    fn agent(&self, id: ToplevelId) -> Option<&Program> {
        let shown = self.rex_windows.get(&id)?;
        let shown = Some(shown).filter(|s| s.kind == Kind::Terminal)?;
        let program = self.rex.attached.program(&shown.session, &shown.block)?;
        let here = sc_rex::remote(self.rex_endpoint(&shown.session)?).is_none();
        let known = sc_controls_agents::APPS.contains(&program.app.as_str());
        (known && runs(program, here, provenance::is_running)).then_some(program)
    }

    fn is_agent(&self, id: ToplevelId) -> bool {
        self.agent(id).is_some()
    }

    /// The terminal in the session of the agent that said last that it is
    /// working.
    fn agent_at_work(&self, session: &str) -> Option<ToplevelId> {
        let ours = self
            .rex_windows
            .iter()
            .filter(|(_, s)| s.session == session);
        let agents = ours.filter_map(|(id, _)| Some((*id, self.agent(*id)?)));
        let working = agents.filter(|(_, program)| program.working);
        let last = working.max_by(|(_, a), (_, b)| a.at.cmp(&b.at));
        last.map(|(id, _)| id)
    }

    fn opening_by_token(&self, token: &XdgActivationToken) -> Option<Opening> {
        let data = self.xdg_activation_state.data_for_token(token)?;
        data.user_data.get::<Opening>().cloned()
    }

    /// How the one window a token is for is to open, when the token says.
    pub(crate) fn spend(&mut self, token: &str) -> Option<Opening> {
        let token = XdgActivationToken::from(token.to_owned());
        let opening = self.opening_by_token(&token);
        self.xdg_activation_state.remove_token(&token);
        opening
    }

    /// A token for `XDG_ACTIVATION_TOKEN`: the window opened with it opens so.
    pub(crate) fn token_for(&mut self, opening: Opening) -> String {
        let data = XdgActivationTokenData::default();
        data.user_data.insert_if_missing_threadsafe(|| opening);
        let (token, _) = self.xdg_activation_state.create_external_token(data);
        token.as_str().to_owned()
    }

    /// Puts window `id` on its workspace as its opening says.
    pub(crate) fn place(&mut self, id: ToplevelId) {
        let Some(Some(tl)) = self.toplevels.get(id) else {
            return;
        };
        let opening = tl.opening.clone();
        self.pull_switcher_view();
        let home = self.rex_home(id);
        let was = self.workspaces.current_id();
        let came_forward = match (opening, self.place_to_fill(id)) {
            (Opening::Asked(asked), Some(of)) => self.fill(id, of, &asked, was),
            (Opening::Asked(asked), None) => {
                let (mut beside, forward) = self.judged(&asked);
                let nobody = asked.by == Origin::Unknown && beside.is_none();
                let asked_on = self.workspaces.row_for(beside, forward);
                let row = home.unwrap_or_else(|| self.row_open_to(id, asked_on));
                if row != asked_on {
                    beside = Some(Place::Workspace(self.workspaces.ids()[row]));
                }
                info!(toplevel = id, ?asked, ?beside, forward, "opens");
                if home.is_some() && (nobody || self.is_split_in_rex(id)) {
                    self.workspaces.open_in(id, row);
                    self.place_block(id);
                } else {
                    self.workspaces.open(id, beside, asked.side, forward);
                    self.rex_reordered(id);
                }
                if forward {
                    self.workspaces.focus(id);
                    self.come_forward(id, was);
                }
                forward
            }
            (Opening::WithSession, _) => {
                let row = home.unwrap_or(self.workspaces.layout().1);
                self.workspaces.open_in(id, row);
                self.place_block(id);
                if !self.is_placeholder(id) || self.in_front().is_none() {
                    self.land(row, was);
                }
                false
            }
        };
        if let Some(Some(tl)) = self.toplevels.get_mut(id) {
            (tl.came_forward, tl.opened_at) = (came_forward, Instant::now());
        }
        self.sync_switcher();
        self.refresh_omnibar(false);
        self.needs_render = true;
    }

    /// The placeholder whose place window `id` takes: one of its app's, whose
    /// windows go where it had some when it comes back.
    fn place_to_fill(&self, id: ToplevelId) -> Option<ToplevelId> {
        let tl = self.toplevels.get(id)?.as_ref()?;
        let Opening::Asked(asked) = &tl.opening else {
            return None;
        };
        if tl.dialog || self.is_kept_by_rex(id) {
            return None;
        }
        let from = match asked.by {
            Origin::Window(from) => Some(from),
            _ => None,
        };
        let app = self.window_app(id);
        let new = |tl: &AppToplevel| tl.opened_at.elapsed() < COMES_BACK;
        let windows = self.toplevels.iter().enumerate();
        let mut windows = windows.filter(|(id, _)| self.window_app(*id) == app);
        let comes_back = windows.all(|(_, tl)| tl.as_ref().is_some_and(new));
        // From the workspace in view on down, and then from the top.
        let (rows, current) = self.workspaces.layout();
        let (above, below) = rows.split_at(current);
        let there = below.iter().chain(above).copied().flatten();
        let places = there.filter_map(|w| Some((*w, self.empty_place(*w)?.app.as_str())));
        place_of(app, from, comes_back, places)
    }

    /// Has the windows take their places that are known only now to have one.
    pub(crate) fn fill_places(&mut self) {
        for id in 0..self.toplevels.len() {
            let placed = self.workspaces.is_there(Place::Window(id));
            if placed && self.place_to_fill(id).is_some() {
                self.place_anew(id);
            }
        }
    }

    /// Puts window `id` where placeholder `of` is, as the block that was
    /// there. Whether it comes forward: for the person who asked for it, and
    /// before one who is at the placeholder.
    fn fill(&mut self, id: ToplevelId, of: ToplevelId, asked: &Asked, was: RowId) -> bool {
        info!(toplevel = id, ?asked, "opens where its app had a window");
        let front = self.in_front();
        let theirs = asked.at.is_some() && self.judged(asked).1;
        let forward = theirs || front == Some(of) || front == Some(id);
        self.take_block(id, of);
        self.workspaces.take_over(id, of);
        if let Some(Some(tl)) = self.toplevels.get_mut(id) {
            tl.opening = Opening::WithSession;
        }
        if forward {
            self.workspaces.focus(id);
            self.come_forward(id, was);
        }
        forward
    }

    /// The first window of workspace `row`, of placeholders only when there is
    /// no other, comes forward if the screen is on that workspace, or on one
    /// with no window there or on its way.
    fn land(&mut self, row: usize, was: RowId) {
        let (rows, current) = self.workspaces.layout();
        let session = self.workspaces.session_at(current);
        let coming = self.rex_open().any(|(of, _)| Some(of) == session);
        let nothing = rows[current].is_empty() && !coming;
        let mut windows = rows[row].iter();
        let first = windows.find(|w| !self.is_placeholder(**w));
        let first = first.or(rows[row].first());
        let Some(&first) = first.filter(|_| current == row || nothing) else {
            return;
        };
        if ui_state::keyboard_focus(&self.ui) != Some(first) {
            self.workspaces.focus(first);
            self.come_forward(first, was);
        }
    }

    /// Shows window `id`, focused in its row, with the screen on workspace
    /// `was` until then.
    fn come_forward(&mut self, id: ToplevelId, was: RowId) {
        self.close_omnibar();
        if self.columns_mode() {
            return self.raise_toplevel_centered(id, false);
        }
        let Some(Some(tl)) = self.toplevels.get(id) else {
            return;
        };
        let app_id = tl.app_id.clone();
        self.before_map = Some((id, self.ui.clone(), was));
        transition(
            &mut self.ui,
            UiEvent::AppMapped {
                toplevel: id,
                app_id,
                origin: self.last_origin,
                open_mode: OpenMode::Zoom,
            },
        );
    }

    /// Window `id` is open, and only now its token says who asked for it: a
    /// browser that was running, a client that activates after its first
    /// commit. Whether it moved to where that has it open.
    pub(crate) fn reopen(&mut self, id: ToplevelId, to: Asked) -> bool {
        let Some(Some(tl)) = self.toplevels.get(id) else {
            return false;
        };
        // A block's place is its session's to say.
        let block = tl.opening == Opening::WithSession || self.is_kept_by_rex(id);
        if to.by == Origin::Window(id) || block || self.pip(id) {
            return false;
        }
        let from = self.asked_from(&to);
        let another = !matches!(&tl.opening, Opening::Asked(was) if self.asked_from(was) == from);
        let awaiting = self.awaiting_buffer.contains(&id);
        let before = self.before_map.as_ref().is_some_and(|(t, ..)| *t == id);
        let drawn = layer_shell::is_mapped(tl.surface.wl_surface());
        let opening = matches!(self.ui, UiState::AppOpening { toplevel, .. } if toplevel == id);
        let unseen = before && (!drawn || opening);
        let (_, forward) = self.judged(&to);
        let age = tl.opened_at.elapsed();
        let reopens = reopens(tl.came_forward, forward, another, unseen, age);
        if let Some(Some(tl)) = self.toplevels.get_mut(id) {
            tl.opening = Opening::Asked(to);
        }
        if awaiting || !reopens {
            return awaiting;
        }
        self.place_anew(id);
        true
    }

    /// The workspace window `id` opens on, asked for on `row`: an app on one
    /// of this machine's, and a dialog with the window it belongs to.
    fn row_open_to(&mut self, id: ToplevelId, row: usize) -> usize {
        let tl = self.toplevels.get(id).and_then(Option::as_ref);
        let app = tl.is_some_and(|tl| !tl.dialog) && !self.is_kept_by_rex(id);
        if !app || self.may_move_to(id, row) {
            return row;
        }
        let own = self.own_row(row);
        own.unwrap_or_else(|| self.workspaces.add_above_last())
    }

    /// Window `id` is only now known to be a dialog: it goes where it was
    /// asked for, whichever machine's that is, if it went elsewhere as an app.
    pub(crate) fn place_dialog(&mut self, id: ToplevelId) {
        let Some(Some(tl)) = self.toplevels.get(id) else {
            return;
        };
        let (Opening::Asked(asked), Some(at)) = (&tl.opening, self.workspaces.row_of_any(&[id]))
        else {
            return;
        };
        if self.workspaces.row_for(self.asked_from(asked), false) != at {
            self.place_anew(id);
        }
    }

    fn place_anew(&mut self, id: ToplevelId) {
        info!(toplevel = id, "moves to where it was to open");
        self.pull_switcher_view();
        self.workspaces.remove(id);
        if let Some((_, ui, was)) = self.before_map.take_if(|(t, ..)| *t == id) {
            self.ui = ui;
            match self.in_front() {
                Some(front) => self.workspaces.focus(front),
                None => {
                    self.workspaces.go_to_id(was);
                }
            }
        }
        self.place(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: Place = Place::Workspace(RowId(1));
    const ANOTHER: Place = Place::Workspace(RowId(2));

    fn window(id: ToplevelId) -> Place {
        Place::Window(id)
    }

    /// 7 just came forward from 3, 9 from 7, and 8 from [`HOME`].
    fn came(id: ToplevelId) -> Option<Came> {
        match id {
            7 => Some((window(3), None)),
            9 => Some((window(7), None)),
            8 => Some((HOME, None)),
            _ => None,
        }
    }

    /// Asked for from `from`, `there` or not, by an `agent` or not.
    fn asked(from: Place, there: bool, agent: bool) -> Asked {
        Asked {
            from: Some(from),
            there,
            agent,
            ..Asked::default()
        }
    }

    #[test]
    fn a_window_opens_beside_the_one_it_was_asked_from_and_forward_while_the_person_is_there() {
        for there in [true, false] {
            let asked = asked(window(3), there, false);
            let now = |here| judge(&asked, asked.from, here, came);
            assert_eq!(now(window(3)), (asked.from, true));
            for elsewhere in [window(5), HOME] {
                assert_eq!(
                    now(elsewhere),
                    (asked.from, false),
                    "whoever was there then"
                );
            }
        }
    }

    #[test]
    fn at_home_or_on_an_empty_workspace_it_is_the_same() {
        let asked = asked(HOME, true, false);
        let now = |here| judge(&asked, asked.from, here, came);
        assert_eq!(now(HOME), (asked.from, true));
        assert_eq!(now(window(8)), (Some(window(8)), true));
        assert_eq!(now(window(5)), (asked.from, false));
        assert_eq!(now(ANOTHER), (asked.from, false));
    }

    #[test]
    fn the_person_has_not_left_a_window_for_what_just_came_forward_from_it() {
        let asked = asked(window(3), true, false);
        for here in [window(7), window(9)] {
            let now = judge(&asked, asked.from, here, came);
            assert_eq!(now, (Some(here), true), "it is the one it opens beside");
        }
        assert!(!is_in(window(9), window(7), None, came), "back from 9");
    }

    #[test]
    fn the_person_has_left_a_window_for_one_they_asked_for_since() {
        let start = Instant::now();
        let at = |second| Some(start + Duration::from_secs(second));
        let came = |_| Some((window(3), at(5)));
        let there = |at| is_in(window(3), window(7), at, came);
        assert!(there(at(6)) && there(at(5)));
        assert!(!there(at(4)));
        assert!(
            !there(None),
            "nor does what a program asked for come forward"
        );
    }

    #[test]
    fn what_an_agent_asked_for_opens_beside_it_and_never_comes_forward() {
        for there in [true, false] {
            let asked = asked(window(3), there, true);
            for here in [window(3), window(7), window(5), HOME] {
                let now = judge(&asked, asked.from, here, came);
                assert_eq!(now, (asked.from, false), "{here:?}");
            }
            assert_eq!(judge(&asked, None, HOME, came), (asked.from, false));
        }
    }

    #[test]
    fn asked_from_a_window_that_closed_it_comes_forward_if_the_person_was_in_it() {
        for there in [true, false] {
            let asked = asked(window(3), there, false);
            for here in [window(5), HOME] {
                let now = judge(&asked, None, here, came);
                assert_eq!(now, (asked.from, there), "{here:?}");
            }
        }
    }

    #[test]
    fn what_nobody_here_asked_for_stays_behind() {
        let asked = Asked::default();
        assert_eq!(judge(&asked, None, HOME, came), (None, false));
    }

    #[test]
    fn two_windows_whose_tokens_name_each_other_are_no_endless_way_back() {
        let came = |id: ToplevelId| Some((window(if id == 7 { 9 } else { 7 }), None));
        assert!(!is_in(window(3), window(9), None, came));
        assert!(!is_in(window(3), window(7), None, came));
    }

    /// The place that a window of Maps takes, opened `from` a window or not,
    /// while Maps has 4 and 6 and another app 5.
    fn takes(from: Option<ToplevelId>, comes_back: bool) -> Option<ToplevelId> {
        let places = [(5, "gimp"), (4, "maps"), (6, "maps")];
        place_of("maps", from, comes_back, places.into_iter())
    }

    #[test]
    fn the_windows_of_an_app_that_comes_back_fill_its_places_in_turn() {
        assert_eq!(takes(None, true), Some(4));
        assert_eq!(takes(Some(1), true), Some(4), "whoever opened it");
    }

    #[test]
    fn an_app_opened_from_a_place_of_its_own_takes_that_one() {
        for comes_back in [true, false] {
            assert_eq!(takes(Some(6), comes_back), Some(6));
        }
        assert_eq!(takes(Some(5), true), Some(4), "not another app's");
    }

    #[test]
    fn a_new_window_of_an_app_that_was_open_takes_no_place() {
        assert_eq!(takes(None, false), None);
        assert_eq!(takes(Some(1), false), None);
        assert_eq!(takes(Some(5), false), None);
    }

    #[test]
    fn a_token_that_names_its_window_is_heard_from_an_app_the_person_is_not_in() {
        assert!(heard(Some(3), false));
        assert!(heard(Some(3), true));
    }

    #[test]
    fn a_token_that_names_no_window_is_heard_only_from_the_app_the_person_is_in() {
        assert!(heard(None, true));
        assert!(!heard(None, false));
    }

    #[test]
    fn a_terminal_is_the_person_s_again_once_its_agent_exited() {
        let said = |working| Program {
            app: "claude-code".into(),
            working,
            pid: Some(7),
            ..Program::default()
        };
        for working in [true, false] {
            assert!(runs(&said(working), true, |pid| pid == 7));
            assert!(!runs(&said(working), true, |_| false));
        }
        let elsewhere = |working| runs(&said(working), false, |_| unreachable!());
        assert!(elsewhere(true));
        assert!(!elsewhere(false), "it may have exited there");
    }

    #[test]
    fn a_window_that_opened_on_a_guess_opens_anew_where_its_token_has_it() {
        let soon = Duration::from_millis(300);
        for (forward, another) in [(true, false), (true, true), (false, true)] {
            assert!(reopens(false, forward, another, false, soon));
            assert!(reopens(false, forward, another, true, JUST_OPENED * 2));
            let long_open = reopens(false, forward, another, false, JUST_OPENED * 2);
            assert!(!long_open);
        }
        assert!(!reopens(false, false, false, true, soon), "already there");
    }

    #[test]
    fn a_window_in_front_goes_behind_only_until_somebody_saw_it() {
        let soon = Duration::from_millis(300);
        assert!(reopens(true, false, true, true, soon));
        assert!(!reopens(true, false, true, false, soon));
        assert!(
            !reopens(true, true, true, true, soon),
            "nor for another place"
        );
    }
}
