//! Where a new window opens, and whether the screen goes to it. What the
//! person opens goes right of the window they are in, and comes forward.
//! What an agent opens goes right of the agent's own terminal, and the
//! person stays where they are.

use std::time::Duration;

use sc_layout::Side;
use sc_rex::program::Program;
use sc_rex::view::Kind;
use smithay::wayland::xdg_activation::{XdgActivationToken, XdgActivationTokenData};
use tracing::info;

use crate::layer_shell;
use crate::provenance::{self, Origin};
use crate::state::State;
use crate::ui_state::{self, transition, OpenMode, ToplevelId, UiEvent, UiState};
use crate::workspaces::RowId;

/// How long a window has just opened. It may still move to the origin its
/// token names, and while it is in front the person has not left the window
/// it came from.
const JUST_OPENED: Duration = Duration::from_secs(5);

pub(crate) const TOKEN_LIFE: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Opening {
    /// Forward, right of the focused window, or `left_of` this one while
    /// that is the focused one. `from` the window it came from, if any did.
    Front {
        left_of: Option<ToplevelId>,
        from: Option<ToplevelId>,
    },
    /// Right of this window, while the screen and the focus stay.
    Behind(ToplevelId),
    /// A block, where its session's layout has it.
    Placed { front: bool },
    /// A block of a session that was attached or came back on start, where
    /// the session's layout has it. A screen that is on the session, or on
    /// nothing, shows the session's first window.
    WithSession,
}

impl Opening {
    pub(crate) const FRONT: Opening = Opening::Front {
        left_of: None,
        from: None,
    };

    /// The window that what opens so came from, if that is known.
    pub(crate) fn origin(self) -> Option<ToplevelId> {
        match self {
            Opening::Front { from, .. } => from,
            Opening::Behind(origin) => Some(origin),
            Opening::Placed { .. } | Opening::WithSession => None,
        }
    }
}

/// Who had a window open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum By {
    /// The person, by a press in the window it came from.
    Press,
    /// A program.
    Program,
    /// A program, while a launch of the person's still waits for a window
    /// and may have come to this one.
    Launch,
}

/// Whether the person, with window `front` in front, is in `origin`: the two
/// are one, or `front` came forward `from` it, by way of others or not.
fn is_in(
    origin: ToplevelId,
    front: Option<ToplevelId>,
    from: impl Fn(ToplevelId) -> Option<ToplevelId>,
) -> bool {
    // A window can only be from an older one, but for a token that says else.
    let older = |id: &ToplevelId| from(*id).filter(|from| from < id);
    std::iter::successors(front, older).any(|id| id == origin)
}

/// Whether a window comes forward. `in_front`, the person is in the window
/// it came from, which is an `agent`'s terminal or not.
fn forward(by: By, in_front: bool, agent: bool) -> bool {
    match by {
        By::Press => in_front,
        By::Program => in_front && !agent,
        By::Launch => !agent,
    }
}

/// Whether a client's token counts. `made_in` is the window it names, which
/// [`State::token_opening`] judges it by; `in_use`, the person is in its
/// client.
pub(crate) fn heard(made_in: Option<ToplevelId>, in_use: bool) -> bool {
    made_in.is_some() || in_use
}

/// What a token says of what it opens: where that is from, who by, and how
/// it was to open `then`, as the token was made.
struct Made {
    origin: Origin,
    by: By,
    then: Opening,
}

/// How what comes from a window that is gone opens: as it was to while that
/// was there, with the window that one was `from` in its place.
fn outlived(then: Opening, from: impl Fn(ToplevelId) -> Option<ToplevelId>) -> Opening {
    match then {
        Opening::Behind(gone) => Opening::Behind(from(gone).unwrap_or(gone)),
        then => then,
    }
}

/// Whether the program that said so of itself is still there: by its
/// process, on this machine, else by what it said last.
fn runs(program: &Program, here: bool, is_running: impl Fn(u32) -> bool) -> bool {
    match program.pid.filter(|_| here) {
        Some(pid) => is_running(pid),
        None => program.working,
    }
}

/// What `opening` comes to as the window is placed. `home` is a block's
/// workspace, its session's, and `row_of` any window's.
fn settled(
    opening: Opening,
    home: Option<usize>,
    row_of: impl Fn(ToplevelId) -> Option<usize>,
    focused: Option<ToplevelId>,
) -> Opening {
    let Opening::Behind(origin) = opening else {
        return opening;
    };
    match (row_of(origin), home) {
        (Some(_), None) => opening,
        (Some(row), Some(home)) if row == home => opening,
        (_, Some(_)) => Opening::Placed { front: false },
        (None, None) => focused.map_or(Opening::FRONT, Opening::Behind),
    }
}

/// Whether a window that opened as `was`, `age` ago, opens anew now that its
/// token has it open as `to`. `unseen`, nobody has seen it where it is.
fn reopens(was: Opening, to: Opening, unseen: bool, age: Duration) -> bool {
    match (was, to) {
        (Opening::Behind(_), _) => to != was && (unseen || age <= JUST_OPENED),
        (Opening::Front { .. }, Opening::Behind(_)) => unseen,
        _ => false,
    }
}

impl State {
    /// For what the person opens on `side` of the window they are in.
    pub(crate) fn opening_on(&self, side: Side) -> Opening {
        let left_of = match side {
            Side::Left => self.workspaces.focused(),
            Side::Right => None,
        };
        let from = None;
        Opening::Front { left_of, from }
    }

    /// For what process `pid` asks for over the control socket.
    pub(crate) fn opening_for(&self, pid: Option<u32>) -> Opening {
        self.opening_from(self.origin_of_pid(pid), By::Program, self.in_front())
    }

    /// For a window from `origin`, as window `front` was in front.
    pub(crate) fn opening_from(
        &self,
        origin: Origin,
        by: By,
        front: Option<ToplevelId>,
    ) -> Opening {
        let Some(origin) = self.shown(&origin) else {
            let focused = self.workspaces.focused();
            let focused = focused.filter(|_| origin != Origin::Unknown);
            return focused.map_or(Opening::FRONT, Opening::Behind);
        };
        let in_front = is_in(origin, front, |id| self.came_from(id)) || self.pip(origin);
        match forward(by, in_front, self.is_agent(origin)) {
            true => Opening::Front {
                left_of: None,
                from: Some(origin),
            },
            false => Opening::Behind(origin),
        }
    }

    /// The window that `origin` is, while there is one.
    fn shown(&self, origin: &Origin) -> Option<ToplevelId> {
        match origin {
            Origin::Unknown => None,
            Origin::Window(id) => self.toplevels.get(*id)?.as_ref().map(|_| *id),
            Origin::Block(block) => self.beside_block(block),
        }
    }

    /// For a block that `by`, a block of the same session, had made on their
    /// server; `alone`, in a Rex window of its own.
    pub(crate) fn opening_of_made(&self, session: &str, by: Option<&str>, alone: bool) -> Opening {
        let maker = by.and_then(|by| self.rex_window(session, by));
        let opening = match maker {
            Some(maker) => self.opening_from(Origin::Window(maker), By::Program, self.in_front()),
            None => match self.agent_at_work(session) {
                Some(agent) => Opening::Behind(agent),
                None => Opening::Placed { front: false },
            },
        };
        match opening {
            opening if alone => opening,
            opening => Opening::Placed {
                front: matches!(opening, Opening::Front { .. }),
            },
        }
    }

    /// The window the user is in, if any.
    pub(crate) fn in_front(&self) -> Option<ToplevelId> {
        ui_state::keyboard_focus(&self.ui)
    }

    /// The window the user is in, or was in as window `id` came forward if
    /// that is the one in front.
    fn in_front_but_for(&self, id: ToplevelId) -> Option<ToplevelId> {
        let front = self.in_front();
        match &self.before_map {
            Some((came, before, _)) if *came == id && front == Some(id) => {
                ui_state::keyboard_focus(before)
            }
            _ => front,
        }
    }

    pub(crate) fn opened_from(&self, id: ToplevelId) -> Option<ToplevelId> {
        self.toplevels.get(id)?.as_ref()?.opening.origin()
    }

    /// The window that window `id` just came forward from.
    fn came_from(&self, id: ToplevelId) -> Option<ToplevelId> {
        let tl = self.toplevels.get(id)?.as_ref()?;
        match tl.opening {
            Opening::Front { from, .. } if tl.opened_at.elapsed() <= JUST_OPENED => from,
            _ => None,
        }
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

    /// How the window a token is presented for is to open, `id` if that is
    /// open, when the token says.
    pub(crate) fn token_opening(
        &self,
        token: &XdgActivationToken,
        data: &XdgActivationTokenData,
        id: Option<ToplevelId>,
    ) -> Option<Opening> {
        let mut launches = self.launching.iter();
        if let Some(launch) = launches.find(|l| l.token == token.as_str()) {
            return Some(launch.opening);
        }
        let made = data.user_data.get::<Made>()?;
        let Some(origin) = self.shown(&made.origin) else {
            return Some(made.then);
        };
        let front = id.map_or(self.in_front(), |id| self.in_front_but_for(id));
        Some(self.opening_from(Origin::Window(origin), made.by, front))
    }

    /// Has a token say that what it opens is from `origin`.
    pub(crate) fn sign(&self, data: &XdgActivationTokenData, origin: Origin) {
        let by = match data.serial {
            Some(_) => By::Press,
            None => By::Program,
        };
        let then = self.opening_from(origin.clone(), by, self.in_front());
        let then = outlived(then, |id| self.opened_from(id));
        data.user_data
            .insert_if_missing_threadsafe(|| Made { origin, by, then });
    }

    /// A token for `XDG_ACTIVATION_TOKEN`: what is opened with it is from
    /// `origin`.
    pub(crate) fn token_from(&mut self, origin: Origin) -> String {
        let data = XdgActivationTokenData::default();
        self.sign(&data, origin);
        let (token, _) = self.xdg_activation_state.create_external_token(data);
        token.as_str().to_owned()
    }

    /// Puts window `id` on its workspace as its opening says.
    pub(crate) fn place(&mut self, id: ToplevelId) {
        let Some(Some(tl)) = self.toplevels.get(id) else {
            return;
        };
        let opening = tl.opening;
        self.pull_switcher_view();
        let home = self.rex_home(id);
        let row_of = |w| self.workspaces.row_of_any(&[w]);
        let opening = settled(opening, home, row_of, self.workspaces.focused());
        let was = self.workspaces.current_id();
        let (_, current) = self.workspaces.layout();
        let row = home.unwrap_or(current);
        match opening {
            Opening::Front { left_of, .. } => {
                self.workspaces.go_to(row);
                self.workspaces.open(id, left_of);
                self.come_forward(id, was);
                self.rex_reordered(id);
            }
            Opening::Behind(origin) => {
                info!(toplevel = id, origin, "opened beside its origin, behind");
                self.workspaces.open_after(id, origin);
                self.rex_reordered(id);
            }
            Opening::Placed { front } => {
                self.workspaces.open_in(id, row);
                self.place_block(id);
                if front {
                    self.workspaces.focus(id);
                    self.come_forward(id, was);
                }
            }
            Opening::WithSession => {
                self.workspaces.open_in(id, row);
                self.place_block(id);
                self.land(row, was);
            }
        }
        self.sync_switcher();
        self.refresh_omnibar(false);
        self.needs_render = true;
    }

    /// The first window of workspace `row` comes forward if the screen is on
    /// that workspace, or on an empty one that is no session's.
    fn land(&mut self, row: usize, was: RowId) {
        let (rows, current) = self.workspaces.layout();
        let nothing = rows[current].is_empty() && self.workspaces.session_at(current).is_none();
        let Some(&first) = rows[row].first().filter(|_| current == row || nothing) else {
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

    /// Window `id` is open, and only now its token names the window it came
    /// from: a browser that was running, a client that activates after its
    /// first commit. Whether it moved to where that has it open, `to`.
    pub(crate) fn reopen(&mut self, id: ToplevelId, to: Opening) -> bool {
        // A block's place is its session's to say.
        if to.origin() == Some(id) || self.is_kept_by_rex(id) {
            return false;
        }
        let Some(Some(tl)) = self.toplevels.get_mut(id) else {
            return false;
        };
        let awaiting = self.awaiting_buffer.contains(&id);
        let before = self.before_map.as_ref().is_some_and(|(t, ..)| *t == id);
        let drawn = layer_shell::is_mapped(tl.surface.wl_surface());
        let opening = matches!(self.ui, UiState::AppOpening { toplevel, .. } if toplevel == id);
        let unseen = awaiting || (before && (!drawn || opening));
        if !reopens(tl.opening, to, unseen, tl.opened_at.elapsed()) {
            // It came forward from a guess, if from any.
            if let (Opening::Front { from, .. }, Some(origin)) = (&mut tl.opening, to.origin()) {
                *from = Some(origin);
            }
            return false;
        }
        info!(toplevel = id, ?to, "moved to where its token has it");
        tl.opening = to;
        if awaiting {
            return true;
        }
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
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PERSON: bool = false;
    const AGENT: bool = true;

    #[test]
    fn what_the_person_runs_comes_forward_while_they_are_still_there() {
        assert!(forward(By::Program, true, PERSON));
        assert!(forward(By::Press, true, PERSON));
        assert!(!forward(By::Program, false, PERSON));
        assert!(!forward(By::Press, false, PERSON));
    }

    #[test]
    fn what_an_agent_opens_never_comes_forward() {
        assert!(!forward(By::Program, true, AGENT));
        assert!(!forward(By::Program, false, AGENT));
        assert!(!forward(By::Launch, true, AGENT));
    }

    #[test]
    fn a_link_the_person_presses_in_an_agent_s_terminal_comes_forward() {
        assert!(forward(By::Press, true, AGENT));
        assert!(!forward(By::Press, false, AGENT));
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
    fn a_launch_s_token_is_good_for_as_long_as_its_window_is_waited_for() {
        assert!(TOKEN_LIFE > provenance::PULSE);
        assert!(TOKEN_LIFE > sc_rex::page::PATIENCE);
        assert!(TOKEN_LIFE > sc_web::browser::PATIENCE);
    }

    #[test]
    fn what_comes_from_a_window_that_is_gone_opens_as_it_was_to_beside_where_that_one_was_from() {
        let from = |id| (id == 4).then_some(1);
        let front = Opening::Front {
            left_of: None,
            from: Some(4),
        };
        assert_eq!(outlived(front, from), front);
        assert_eq!(outlived(Opening::Behind(4), from), Opening::Behind(1));
        assert_eq!(outlived(Opening::Behind(3), from), Opening::Behind(3));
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
    fn what_comes_forward_from_a_window_takes_nobody_out_of_it() {
        // 7 has just come forward from 3, and 9 from 7.
        let from = |id: ToplevelId| match id {
            7 => Some(3),
            9 => Some(7),
            _ => None,
        };
        for front in [3, 7, 9] {
            assert!(is_in(3, Some(front), from), "{front} in front");
        }
        assert!(!is_in(3, Some(5), from), "the person went to 5");
        assert!(!is_in(9, Some(7), from), "or back from 9");
        assert!(!is_in(3, None, from), "or Home");
    }

    #[test]
    fn two_windows_whose_tokens_name_each_other_are_no_endless_way_back() {
        let from = |id: ToplevelId| Some(if id == 7 { 9 } else { 7 });
        assert!(!is_in(3, Some(9), from));
        assert!(!is_in(3, Some(7), from));
    }

    #[test]
    fn a_window_that_may_be_the_person_s_launch_comes_forward() {
        assert!(forward(By::Launch, false, PERSON));
    }

    #[test]
    fn a_window_opens_beside_its_origin_wherever_that_is() {
        let rows = |w: ToplevelId| (w == 7).then_some(2);
        let behind = Opening::Behind(7);
        assert_eq!(settled(behind, None, rows, Some(3)), behind);
        assert_eq!(settled(behind, Some(2), rows, Some(3)), behind);
    }

    #[test]
    fn with_its_origin_gone_a_window_opens_beside_the_focused_one_and_stays_behind() {
        let gone = |_: ToplevelId| None;
        let behind = Opening::Behind(7);
        assert_eq!(settled(behind, None, gone, Some(3)), Opening::Behind(3));
        assert_eq!(settled(behind, None, gone, None), Opening::FRONT);
    }

    #[test]
    fn a_block_stays_on_its_session_s_workspace_whoever_opened_it() {
        let placed = Opening::Placed { front: false };
        let elsewhere = |_: ToplevelId| Some(0);
        assert_eq!(
            settled(Opening::Behind(7), Some(2), elsewhere, Some(3)),
            placed
        );
        let gone = |_: ToplevelId| None;
        assert_eq!(settled(Opening::Behind(7), Some(2), gone, Some(3)), placed);
    }

    #[test]
    fn a_window_beside_a_guess_at_its_origin_goes_where_its_token_has_it() {
        let soon = Duration::from_millis(300);
        let guess = Opening::Behind(37);
        for to in [Opening::FRONT, Opening::Behind(41)] {
            assert!(reopens(guess, to, false, soon));
            assert!(!reopens(guess, to, false, JUST_OPENED * 2), "long open");
        }
        assert!(!reopens(guess, guess, true, soon), "already there");
    }

    #[test]
    fn a_window_in_front_goes_behind_only_until_somebody_saw_it() {
        let soon = Duration::from_millis(300);
        let behind = Opening::Behind(41);
        assert!(reopens(Opening::FRONT, behind, true, soon));
        assert!(!reopens(Opening::FRONT, behind, false, soon));
        assert!(!reopens(Opening::FRONT, Opening::FRONT, true, soon));
    }
}
