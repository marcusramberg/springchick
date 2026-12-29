//! Workspaces: rows of windows in spatial order, stacked vertically. Nothing
//! reorders a row but opening, closing or moving a window, and nothing the
//! rows but moving one. A row is one Rex session, once it has one. There is
//! always exactly one unused row, at the end: with no window and no session,
//! and not locked. One that becomes so elsewhere is removed.
//!
//! On a wide output a row's windows tile as columns. A column can hold a
//! vertical split: windows stacked top to bottom (Rex's `direction:
//! "vertical"`). The row's list stays flat, and a window in a stack below
//! its column's first is marked as under its left neighbour in the list.

use crate::ui_state::ToplevelId;
use sc_layout::Side;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

/// Column widths on a wide output, as fractions of the tiling area.
pub const COLUMN_WIDTHS: [f32; 4] = [1.0 / 3.0, 0.5, 2.0 / 3.0, 1.0];
/// What growing and shrinking a column steps through: quarters and thirds.
pub const STEP_WIDTHS: [f32; 6] = [0.25, 1.0 / 3.0, 0.5, 2.0 / 3.0, 0.75, 1.0];
pub const DEFAULT_WIDTH: f32 = 0.5;
/// Two widths closer than this are the same step.
const WIDTH_EPS: f32 = 1e-3;
/// How far past a row's end a swipe can pull the view, in area widths.
pub const OVERSHOOT: f32 = 0.08;
/// Letting go this fast, in views a second, is a flick: it goes its way
/// regardless of distance.
pub const FLICK: f32 = 1.0;
/// Seconds of its release speed a let-go view is thrown on by.
const THROW: f32 = 0.1;

/// Overshoot for `x` of finger travel past an end: 1:1 at first, then less
/// and less, approaching [`OVERSHOOT`].
pub fn stretch(x: f32) -> f32 {
    OVERSHOOT * x / (OVERSHOOT + x)
}

fn unstretch(over: f32) -> f32 {
    OVERSHOOT * over / (OVERSHOOT - over).max(1e-6)
}

/// Where a window is tiled on a wide output: `left` and `width` in area
/// widths from the row's start, `top` and `height` in column heights from
/// the column's top. A window alone in its column has `top` 0, `height` 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tile {
    pub id: ToplevelId,
    pub left: f32,
    pub width: f32,
    pub top: f32,
    pub height: f32,
}

#[cfg(test)]
impl Tile {
    /// A window alone in its column.
    pub fn column(id: ToplevelId, left: f32, width: f32) -> Self {
        Self {
            id,
            left,
            width,
            top: 0.0,
            height: 1.0,
        }
    }
}

/// A workspace for as long as it is there; its number changes as others
/// come and go.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RowId(pub u64);

/// Where somebody is: in a window, or on a workspace with none in front.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Window(ToplevelId),
    Workspace(RowId),
}

#[derive(Clone, Debug)]
struct Row {
    id: RowId,
    /// Left to right, and top to bottom within a column.
    windows: Vec<ToplevelId>,
    focus: usize,
    /// Left edge of the wide view over this row's columns, in area widths.
    scroll: f32,
    /// Empty when it has none; goes with the row.
    name: String,
    /// The Rex session its windows are the blocks of.
    session: Option<String>,
    /// Stays when it empties.
    locked: bool,
}

impl Row {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self {
            id: RowId(NEXT.fetch_add(1, Ordering::Relaxed)),
            windows: Vec::new(),
            focus: 0,
            scroll: 0.0,
            name: String::new(),
            session: None,
            locked: false,
        }
    }

    fn unused(&self) -> bool {
        self.windows.is_empty() && self.session.is_none() && !self.locked
    }

    fn awaits(&self, name: &str) -> bool {
        let free = self.session.is_none() && self.windows.is_empty();
        self.locked && free && !name.is_empty() && self.name == name
    }
}

#[derive(Clone, Debug)]
pub struct Workspaces {
    rows: Vec<Row>,
    current: usize,
    /// Fraction of the tiling area, for windows off the default.
    widths: HashMap<ToplevelId, f32>,
    /// What a maximized column goes back to.
    unmaximized: HashMap<ToplevelId, f32>,
    /// Windows stacked under their left neighbour in the row's list, in the
    /// same column. A row's first window never is.
    under: HashSet<ToplevelId>,
    /// The window of a stack the focus was on when it last left its column.
    kept: HashSet<ToplevelId>,
    /// Every window, the most recently used first.
    recent: Vec<ToplevelId>,
    /// Where each window that is gone was: its workspace, and its place there.
    left: HashMap<ToplevelId, (RowId, usize)>,
}

/// Where a wide view `scroll` (its left edge) goes to show the column at
/// `left..left + width` of a strip `total` wide; all in view widths. It
/// moves only as far as needed, or with `center` puts the column mid-view.
pub fn scroll_to_show(scroll: f32, left: f32, width: f32, total: f32, center: bool) -> f32 {
    let want = if center {
        left + width / 2.0 - 0.5
    } else {
        scroll.min(left).max(left + width - 1.0)
    };
    want.clamp(0.0, (total - 1.0).max(0.0))
}

/// Whether a swipe between workspaces settles on the one it uncovered. The
/// view was let go `at` view heights off the current workspace, having
/// `moved` under the fingers, at `velocity` heights a second. A flick goes
/// its way, as does a swipe past `commit`; otherwise the nearer one wins.
pub fn row_swipe_leaves(at: f32, moved: f32, velocity: f32, commit: f32) -> bool {
    let way = if velocity.abs() >= FLICK {
        velocity
    } else if moved.abs() > commit {
        moved
    } else {
        return at.abs() > 0.5;
    };
    way * at > 0.0
}

impl Workspaces {
    pub fn new() -> Self {
        Self {
            rows: vec![Row::new()],
            current: 0,
            widths: HashMap::new(),
            unmaximized: HashMap::new(),
            under: HashSet::new(),
            kept: HashSet::new(),
            recent: Vec::new(),
            left: HashMap::new(),
        }
    }

    /// Locked empty workspaces, top to bottom, then the empty last one; the
    /// view on the first. Each has its place in [`Self::locked`]'s two lists.
    pub fn with_locked(names: &[String], sessions: &[String]) -> Self {
        let mut w = Self::new();
        let locked = names.iter().enumerate().map(|(i, name)| Row {
            name: name.trim().to_string(),
            session: sessions.get(i).filter(|id| !id.is_empty()).cloned(),
            locked: true,
            ..Row::new()
        });
        w.rows.splice(0..0, locked);
        w
    }

    /// Locks the current workspace, or unlocks it; an empty one unlocked
    /// goes. Whether it is locked now.
    pub fn toggle_lock(&mut self) -> bool {
        let row = &mut self.rows[self.current];
        row.locked = !row.locked;
        let locked = row.locked;
        self.let_go(self.current);
        self.normalize();
        locked
    }

    /// Whether each workspace is locked.
    pub fn locks(&self) -> Vec<bool> {
        self.rows.iter().map(|r| r.locked).collect()
    }

    /// The locked workspaces' names, and the sessions they are, top to
    /// bottom; empty for none.
    pub fn locked(&self) -> (Vec<String>, Vec<String>) {
        let locked = self.rows.iter().filter(|r| r.locked);
        let of = |r: &Row| (r.name.clone(), r.session.clone().unwrap_or_default());
        locked.map(of).unzip()
    }

    /// The Rex session `row` is.
    pub fn session_at(&self, row: usize) -> Option<&str> {
        self.rows.get(row)?.session.as_deref()
    }

    /// The workspace that is Rex session `session`.
    pub fn row_of_session(&self, session: &str) -> Option<usize> {
        let is = |r: &Row| r.session.as_deref() == Some(session);
        self.rows.iter().position(is)
    }

    /// Whether Rex session `session` has a workspace that is there without
    /// it: a locked one, one with a window, whose block may be on its way, or
    /// one that something was `asked` for on.
    pub fn stays(&self, session: &str, asked: impl Fn(RowId) -> bool) -> bool {
        let row = self.row_of_session(session).map(|row| &self.rows[row]);
        row.is_some_and(|row| row.locked || !row.windows.is_empty() || asked(row.id))
    }

    /// The workspace that is Rex session `session`, else the locked one with
    /// its `name` that is no session.
    pub fn awaits(&self, session: &str, name: &str) -> Option<usize> {
        let named = || self.rows.iter().position(|row| row.awaits(name.trim()));
        self.row_of_session(session).or_else(named)
    }

    /// The workspace of Rex session `session`, which takes its `name`: `home`,
    /// else the one that awaits it, else the last. The view stays where it is.
    pub fn host(&mut self, session: &str, name: &str, home: Option<RowId>) -> usize {
        let home = home.and_then(|home| self.index_of(home));
        let row = home.or_else(|| self.awaits(session, name));
        let row = row.unwrap_or(self.rows.len() - 1);
        self.rows[row].session = Some(session.to_owned());
        if !name.trim().is_empty() {
            self.rename_at(row, name);
        }
        self.normalize();
        row
    }

    /// Workspaces whose session is not `held` are no session's any more.
    /// Whether there were any.
    pub fn keep_sessions(&mut self, held: impl Fn(&str) -> bool) -> bool {
        let mut left = false;
        for row in &mut self.rows {
            left |= row.session.take_if(|s| !held(s)).is_some();
        }
        if left {
            self.normalize();
        }
        left
    }

    /// `id` was just used: it goes to the front of [`Self::recent`].
    pub fn used(&mut self, id: ToplevelId) {
        if self.recent.first() == Some(&id) || self.find(id).is_none() {
            return;
        }
        self.recent.retain(|&w| w != id);
        self.recent.insert(0, id);
    }

    /// The windows, the most recently used first.
    pub fn recent(&self) -> Vec<ToplevelId> {
        let mut out = self.recent.clone();
        let rest = self.rows.iter().flat_map(|r| &r.windows);
        out.extend(rest.filter(|w| !self.recent.contains(w)));
        out
    }

    /// Fraction of the tiling area the window's column takes.
    pub fn width(&self, id: ToplevelId) -> f32 {
        self.widths.get(&id).copied().unwrap_or(DEFAULT_WIDTH)
    }

    /// The next wider preset, wrapping to the narrowest.
    pub fn next_width(&self, id: ToplevelId) -> f32 {
        let cur = self.width(id);
        COLUMN_WIDTHS
            .into_iter()
            .find(|&w| w > cur + WIDTH_EPS)
            .unwrap_or(COLUMN_WIDTHS[0])
    }

    pub fn cycle_width(&mut self, id: ToplevelId) {
        self.set_width(id, self.next_width(id));
    }

    /// A column has one width: every window stacked in `id`'s takes it.
    fn set_width(&mut self, id: ToplevelId, width: f32) {
        for w in self.column_of(id) {
            self.widths.insert(w, width);
        }
    }

    /// The windows in `id`'s column, top to bottom; `id` alone when it is
    /// in no row.
    pub fn column_of(&self, id: ToplevelId) -> Vec<ToplevelId> {
        match self.find(id) {
            Some((r, i)) => self.rows[r].windows[self.span(r, i)].to_vec(),
            None => vec![id],
        }
    }

    /// Where `id` is in its column's stack, from the top, and how many
    /// windows the stack holds.
    pub fn stack(&self, id: ToplevelId) -> (usize, usize) {
        match self.find(id) {
            Some((r, i)) => {
                let span = self.span(r, i);
                (i - span.start, span.len())
            }
            None => (0, 1),
        }
    }

    /// The column that holds window `i` of row `r`, as a range of the row.
    fn span(&self, r: usize, i: usize) -> Range<usize> {
        let windows = &self.rows[r].windows;
        let under = |i: usize| windows.get(i).is_some_and(|w| self.under.contains(w));
        let (mut start, mut end) = (i, i + 1);
        while start > 0 && under(start) {
            start -= 1;
        }
        while under(end) {
            end += 1;
        }
        start..end.min(windows.len())
    }

    /// Row `r`'s columns, left to right.
    fn spans(&self, r: usize) -> Vec<Range<usize>> {
        let len = self.rows[r].windows.len();
        let mut spans = Vec::new();
        let mut at = 0;
        while at < len {
            let span = self.span(r, at);
            at = span.end;
            spans.push(span);
        }
        spans
    }

    /// The focus is about to leave row `r`'s focused column, which keeps
    /// the window it was on.
    fn keep(&mut self, r: usize) {
        let row = &self.rows[r];
        if row.windows.is_empty() {
            return;
        }
        let span = self.span(r, row.focus);
        let row = &self.rows[r];
        for w in &row.windows[span.clone()] {
            self.kept.remove(w);
        }
        if span.len() > 1 {
            self.kept.insert(row.windows[row.focus]);
        }
    }

    /// The window of column `span` the focus comes back to: the one it
    /// left from, else the top one.
    fn kept_in(&self, r: usize, span: Range<usize>) -> usize {
        let windows = &self.rows[r].windows;
        span.clone()
            .find(|&i| self.kept.contains(&windows[i]))
            .unwrap_or(span.start)
    }

    /// One step of [`STEP_WIDTHS`] wider or narrower, wrapping.
    pub fn step_width(&mut self, id: ToplevelId, grow: bool) {
        let cur = self.width(id);
        let [first, .., last] = STEP_WIDTHS;
        let next = if grow {
            STEP_WIDTHS.iter().find(|&&w| w > cur + WIDTH_EPS)
        } else {
            STEP_WIDTHS.iter().rev().find(|&&w| w < cur - WIDTH_EPS)
        };
        let wrapped = if grow { first } else { last };
        self.set_width(id, next.copied().unwrap_or(wrapped));
    }

    /// To the whole area, and back to the width it had.
    pub fn toggle_maximize_width(&mut self, id: ToplevelId) {
        let cur = self.width(id);
        if (cur - 1.0).abs() < WIDTH_EPS {
            let back = self.unmaximized.remove(&id).unwrap_or(DEFAULT_WIDTH);
            self.set_width(id, back);
        } else {
            self.unmaximized.insert(id, cur);
            self.set_width(id, 1.0);
        }
    }

    /// Moves the window to place `at` of its row, as far as the row goes,
    /// as a column of its own: out of a stack it was in, and past one `at`
    /// falls inside. The focus stays on the window that had it.
    pub fn slot(&mut self, id: ToplevelId, at: usize) {
        let Some((r, i)) = self.find(id) else {
            return;
        };
        let row = &self.rows[r];
        let focused = row.windows[row.focus];
        self.take(r, i);
        let at = self.between(r, at);
        let row = &mut self.rows[r];
        row.windows.insert(at, id);
        row.focus = row.windows.iter().position(|&w| w == focused).unwrap_or(0);
    }

    /// Those of `ids` that are in row `at` go in this order, and any other
    /// window stays right of the one it is right of. The focus stays on the
    /// window that had it.
    pub fn order(&mut self, at: usize, ids: &[ToplevelId]) {
        let row = &mut self.rows[at];
        let focused = row.windows.get(row.focus).copied();
        let mut place = None;
        let mut placed: Vec<(Option<usize>, ToplevelId)> = Vec::new();
        for &window in &row.windows {
            place = ids.iter().position(|id| *id == window).or(place);
            placed.push((place, window));
        }
        placed.sort_by_key(|(place, _)| *place);
        row.windows = placed.into_iter().map(|(_, window)| window).collect();
        let focus = row.windows.iter().position(|&w| Some(w) == focused);
        row.focus = focus.unwrap_or(0);
    }

    /// Place `at` of row `r`, as far as the row goes, or past the column it
    /// falls inside.
    fn between(&self, r: usize, at: usize) -> usize {
        let left = at.min(self.rows[r].windows.len()).checked_sub(1);
        left.map_or(0, |left| self.span(r, left).end)
    }

    /// Where each window of the current row is tiled, and the view's left
    /// edge after moving it to show the focused one.
    pub fn columns(&mut self, center: bool) -> (Vec<Tile>, f32) {
        let (cols, scroll) = self.columns_of(self.current, center);
        self.rows[self.current].scroll = scroll;
        (cols, scroll)
    }

    /// [`Self::columns`] for any row, as it would show once current.
    pub fn columns_of(&self, row: usize, center: bool) -> (Vec<Tile>, f32) {
        let spans = self.spans(row);
        let row = &self.rows[row];
        let mut left = 0.0;
        let mut cols = Vec::new();
        for span in spans {
            let width = self.width(row.windows[span.start]);
            let height = 1.0 / span.len() as f32;
            for (place, &id) in row.windows[span].iter().enumerate() {
                cols.push(Tile {
                    id,
                    left,
                    width,
                    top: place as f32 * height,
                    height,
                });
            }
            left += width;
        }
        let scroll = match cols.get(row.focus) {
            Some(t) => scroll_to_show(row.scroll, t.left, t.width, left, center),
            None => 0.0,
        };
        (cols, scroll)
    }

    /// The row `dy` workspaces down from the current one, if there is one.
    pub fn neighbour(&self, dy: i32) -> Option<usize> {
        self.step_from_current(dy)
    }

    /// The current row's column widths, left to right.
    fn column_widths(&self, r: usize) -> Vec<f32> {
        let windows = &self.rows[r].windows;
        let spans = self.spans(r).into_iter();
        spans.map(|s| self.width(windows[s.start])).collect()
    }

    /// The view's left edge that shows each column of the current row.
    fn anchors(&self, center: bool) -> Vec<f32> {
        let mut left = 0.0;
        self.column_widths(self.current)
            .into_iter()
            .map(|w| {
                let anchor = if center { left + w / 2.0 - 0.5 } else { left };
                left += w;
                anchor
            })
            .collect()
    }

    /// How far right the current row's view can scroll, in area widths.
    fn max_scroll(&self) -> f32 {
        let total: f32 = self.column_widths(self.current).iter().sum();
        (total - 1.0).max(0.0)
    }

    /// A view's left edge, within the row.
    pub fn clamp_scroll(&self, scroll: f32) -> f32 {
        scroll.clamp(0.0, self.max_scroll())
    }

    /// The view's left edge after a swipe moves it `by` from `scroll`. Past
    /// the row's ends it gives less and less, never more than [`OVERSHOOT`].
    pub fn swipe_by(&self, scroll: f32, by: f32) -> f32 {
        let max = self.max_scroll();
        let next = scroll + by;
        if (0.0..=max).contains(&next) {
            return next;
        }
        let (edge, out) = if next < 0.0 { (0.0, -1.0) } else { (max, 1.0) };
        if by * out <= 0.0 {
            return next;
        }
        let over = ((scroll - edge) * out).max(0.0);
        let rest = by * out - ((edge - scroll) * out).max(0.0);
        edge + out * stretch(unstretch(over) + rest)
    }

    /// A swipe that `moved` the view to `scroll` was let go at `velocity` area
    /// widths a second. A flick, or a swipe past `commit`, moves the focus at
    /// least one column its way; a flick back toward the start changes nothing.
    pub fn settle_swipe(
        &mut self,
        scroll: f32,
        moved: f32,
        velocity: f32,
        commit: f32,
        center: bool,
    ) -> Option<ToplevelId> {
        let flick = velocity.abs() >= FLICK;
        let way = match (flick, moved.abs() > commit) {
            (true, true) if moved * velocity < 0.0 => return None,
            (true, _) => velocity,
            (false, true) => moved,
            (false, false) => return None,
        };
        let anchors = self.anchors(center);
        let spans = self.spans(self.current);
        let at = self.row().focus;
        let focus = spans.iter().position(|s| s.contains(&at))?;
        let thrown = scroll + velocity * THROW;
        let ahead = |i: &usize| if way > 0.0 { *i > focus } else { *i < focus };
        let i = (0..anchors.len()).filter(ahead).min_by(|&a, &b| {
            (anchors[a] - thrown)
                .abs()
                .total_cmp(&(anchors[b] - thrown).abs())
        })?;
        let settled = self.clamp_scroll(anchors[i]);
        self.keep(self.current);
        let i = self.kept_in(self.current, spans[i].clone());
        let row = &mut self.rows[self.current];
        row.focus = i;
        row.scroll = settled;
        Some(row.windows[i])
    }

    fn row(&self) -> &Row {
        &self.rows[self.current]
    }

    fn find(&self, id: ToplevelId) -> Option<(usize, usize)> {
        self.rows.iter().enumerate().find_map(|(r, row)| {
            let i = row.windows.iter().position(|&w| w == id)?;
            Some((r, i))
        })
    }

    fn step_from_current(&self, dy: i32) -> Option<usize> {
        self.current
            .checked_add_signed(dy as isize)
            .filter(|&r| r < self.rows.len())
    }

    /// The focus of a window taken passes right, or left at the row's end.
    /// In a stack it passes down, or up at the bottom, and the window under
    /// a column's first becomes its first.
    fn take(&mut self, r: usize, i: usize) {
        let span = self.span(r, i);
        let row = &mut self.rows[r];
        let id = row.windows.remove(i);
        self.under.remove(&id);
        self.kept.remove(&id);
        if let (true, Some(next)) = (i == span.start, row.windows.get(i)) {
            self.under.remove(next);
        }
        let bottom = span.len() > 1 && i + 1 == span.end;
        if i < row.focus || row.focus == row.windows.len() || (i == row.focus && bottom) {
            row.focus = row.focus.saturating_sub(1);
        }
    }

    /// [`Self::take`], for good.
    fn leave(&mut self, r: usize, i: usize) {
        self.take(r, i);
        self.let_go(r);
    }

    /// A row left empty is no session's any more, unless it is locked.
    fn let_go(&mut self, r: usize) {
        let row = &mut self.rows[r];
        if row.windows.is_empty() && !row.locked {
            row.session = None;
        }
    }

    fn normalize(&mut self) {
        for r in (0..self.rows.len() - 1).rev() {
            if self.rows[r].unused() {
                self.rows.remove(r);
                if r < self.current {
                    self.current -= 1;
                }
            }
        }
        if !self.rows.last().is_some_and(Row::unused) {
            self.rows.push(Row::new());
        }
        self.forget_left_name();
    }

    /// The unused last workspace keeps a name only while you're on it.
    fn forget_left_name(&mut self) {
        let last = self.rows.len() - 1;
        if last != self.current && self.rows[last].unused() {
            self.rows[last].name.clear();
        }
    }

    /// Names a workspace; empty takes the name away. The empty last one
    /// takes none while you're elsewhere.
    pub fn rename_at(&mut self, row: usize, name: &str) {
        if let Some(r) = self.rows.get_mut(row) {
            r.name = name.trim().to_string();
        }
        self.forget_left_name();
    }

    /// Each workspace's [`RowId`], top to bottom.
    pub fn ids(&self) -> Vec<RowId> {
        self.rows.iter().map(|r| r.id).collect()
    }

    /// The current workspace's [`RowId`].
    pub fn current_id(&self) -> RowId {
        self.rows[self.current].id
    }

    /// Where workspace `id` is now; `None` once it is gone.
    pub fn index_of(&self, id: RowId) -> Option<usize> {
        self.rows.iter().position(|r| r.id == id)
    }

    /// To workspace `id`, or, once it is gone, the empty last one: an empty
    /// workspace that goes is folded into that one.
    pub fn go_to_id(&mut self, id: RowId) -> bool {
        self.go_to(self.index_of(id).unwrap_or(usize::MAX))
    }

    /// Where the row that held `windows` is now: rows before it may have
    /// gone since. One that held none is the empty last one; one whose
    /// windows all went is gone itself.
    pub fn row_of_any(&self, windows: &[ToplevelId]) -> Option<usize> {
        if windows.is_empty() {
            return Some(self.rows.len() - 1);
        }
        windows.iter().find_map(|&w| self.find(w).map(|(r, _)| r))
    }

    pub fn names(&self) -> Vec<String> {
        self.rows.iter().map(|r| r.name.clone()).collect()
    }

    /// Whether the window is on a workspace, or the workspace is there.
    pub fn is_there(&self, place: Place) -> bool {
        match place {
            Place::Window(id) => self.find(id).is_some(),
            Place::Workspace(id) => self.index_of(id).is_some(),
        }
    }

    /// The row and the place in it on `side` of a window's column, or where
    /// that was once it is gone, or on `side` of a workspace's focused
    /// column. None once the workspace is gone.
    fn beside(&self, place: Place, side: Side) -> Option<(usize, usize)> {
        let (r, i) = match place {
            Place::Window(id) => match self.find(id) {
                Some(found) => found,
                None => {
                    let &(row, at) = self.left.get(&id)?;
                    let r = self.index_of(row)?;
                    return Some((r, self.between(r, at)));
                }
            },
            Place::Workspace(id) => {
                let r = self.index_of(id)?;
                (r, self.rows[r].focus)
            }
        };
        let column = self.span(r, i);
        let at = match side {
            Side::Left => column.start,
            Side::Right => column.end,
        };
        Some((r, at))
    }

    /// [`Self::open`]'s row and place in it.
    fn opens(&self, place: Option<Place>, side: Side, forward: bool) -> (usize, usize) {
        let here = Place::Workspace(self.current_id());
        let alone = !forward && self.focused().is_none();
        let last = self.recent().first().copied().map(Place::Window);
        let near = last.filter(|_| alone).unwrap_or(here);
        let found = place.and_then(|place| self.beside(place, side));
        found
            .or_else(|| self.beside(near, side))
            .unwrap_or_default()
    }

    /// The row [`Self::open`] opens a window in.
    pub fn row_for(&self, place: Option<Place>, forward: bool) -> usize {
        self.opens(place, Side::Right, forward).0
    }

    /// Opens a window on `side` of `place`, or, with nothing left of that, of
    /// the focused window. Unless it comes `forward`, the view and every
    /// row's focus stay, and so does an empty workspace in view: with nothing
    /// focused it opens beside the window used last.
    pub fn open(&mut self, id: ToplevelId, place: Option<Place>, side: Side, forward: bool) {
        let (r, at) = self.opens(place, side, forward);
        let row = &mut self.rows[r];
        if at <= row.focus && !row.windows.is_empty() {
            row.focus += 1;
        }
        row.windows.insert(at, id);
        if forward {
            self.focus(id);
        }
        self.normalize();
    }

    /// Switches to the window's row. A new window opens directly after the
    /// focused one in the current row.
    pub fn focus(&mut self, id: ToplevelId) {
        let Some((r, i)) = self.find(id) else {
            return self.open(id, None, Side::Right, true);
        };
        self.keep(r);
        self.current = r;
        self.rows[r].focus = i;
        self.forget_left_name();
    }

    /// A new window at the end of `row`, while the view and every row's
    /// focus stay where they are.
    pub fn open_in(&mut self, id: ToplevelId, row: usize) {
        self.rows[row].windows.push(id);
        self.normalize();
    }

    pub fn remove(&mut self, id: ToplevelId) {
        self.widths.remove(&id);
        self.unmaximized.remove(&id);
        self.recent.retain(|&w| w != id);
        if let Some((r, i)) = self.find(id) {
            self.left.insert(id, (self.rows[r].id, i));
            self.leave(r, i);
            self.normalize();
        }
    }

    /// Window `id`, which may be on some workspace, is where `old` is from
    /// now on, and `old` nowhere.
    pub fn take_over(&mut self, id: ToplevelId, old: ToplevelId) {
        self.remove(id);
        let Some((r, i)) = self.find(old) else {
            return;
        };
        self.rows[r].windows[i] = id;
        for widths in [&mut self.widths, &mut self.unmaximized] {
            if let Some(width) = widths.remove(&old) {
                widths.insert(id, width);
            }
        }
        for stacked in [&mut self.under, &mut self.kept] {
            if stacked.remove(&old) {
                stacked.insert(id);
            }
        }
        self.recent.retain(|&w| w != old);
        self.left.insert(old, (self.rows[r].id, i));
    }

    /// `None` on the empty workspace.
    pub fn focused(&self) -> Option<ToplevelId> {
        self.row().windows.get(self.row().focus).copied()
    }

    /// The window `dx` columns right of the focused one. Past the row's end
    /// it wraps as text does: onto the near end of the next workspace that
    /// way with windows. `None` only before the first window and after the
    /// last.
    pub fn peek(&self, dx: i32) -> Option<ToplevelId> {
        let row = self.row();
        let i = row.focus.checked_add_signed(dx as isize);
        if let Some(&id) = i.and_then(|i| row.windows.get(i)) {
            return Some(id);
        }
        let occupied = |r: &usize| !self.rows[*r].windows.is_empty();
        let beyond = match dx.signum() {
            1 => (self.current + 1..self.rows.len()).find(occupied),
            -1 => (0..self.current).rev().find(occupied),
            _ => None,
        };
        let beyond = &self.rows[beyond?].windows;
        if dx > 0 {
            beyond.first()
        } else {
            beyond.last()
        }
        .copied()
    }

    pub fn step(&mut self, dx: i32) -> Option<ToplevelId> {
        let id = self.peek(dx)?;
        self.focus(id);
        Some(id)
    }

    /// One window along the row, whatever column it is in, as a narrow
    /// output shows them: one at a time. Stops at the row's ends.
    pub fn step_window(&mut self, dx: i32) -> Option<ToplevelId> {
        let row = &mut self.rows[self.current];
        let i = row.focus.checked_add_signed(dx as isize)?;
        let &id = row.windows.get(i)?;
        row.focus = i;
        Some(id)
    }

    /// Swaps the focused window with the one `dx` along the row, whatever
    /// column each is in; the focus moves with it. Each takes the other's
    /// place in the stacks and its column's width. That window; none at the
    /// row's ends.
    pub fn move_focused_window(&mut self, dx: i32) -> Option<ToplevelId> {
        let row = &mut self.rows[self.current];
        let i = row.focus.checked_add_signed(dx.signum() as isize)?;
        if i >= row.windows.len() || i == row.focus {
            return None;
        }
        let (a, b) = (row.windows[row.focus], row.windows[i]);
        row.windows.swap(row.focus, i);
        row.focus = i;
        let (a_under, b_under) = (self.under.remove(&a), self.under.remove(&b));
        if a_under {
            self.under.insert(b);
        }
        if b_under {
            self.under.insert(a);
        }
        let (a_width, b_width) = (self.widths.remove(&a), self.widths.remove(&b));
        self.widths.extend(a_width.map(|w| (b, w)));
        self.widths.extend(b_width.map(|w| (a, w)));
        for id in [a, b] {
            self.kept.remove(&id);
            self.unmaximized.remove(&id);
        }
        Some(b)
    }

    /// Stacks `id` directly under `above` in its column, at the column's
    /// width, wherever in the row it was; what was under `above` is under
    /// `id` now. The focus stays on the window that had it. False when they
    /// are not in one row, or `id` is there already.
    pub fn stack_under(&mut self, id: ToplevelId, above: ToplevelId) -> bool {
        let (Some((r, i)), Some((to, a))) = (self.find(id), self.find(above)) else {
            return false;
        };
        if r != to || id == above || (i == a + 1 && self.under.contains(&id)) {
            return false;
        }
        let row = &self.rows[r];
        let focused = row.windows[row.focus];
        let width = self.width(above);
        self.take(r, i);
        let row = &mut self.rows[r];
        let a = row.windows.iter().position(|&w| w == above).unwrap_or(0);
        row.windows.insert(a + 1, id);
        row.focus = row.windows.iter().position(|&w| w == focused).unwrap_or(0);
        self.under.insert(id);
        self.unmaximized.remove(&id);
        self.widths.insert(id, width);
        true
    }

    /// Takes `id` out from under the window above it in its stack, as a
    /// column of its own directly to the right; the focus stays on the
    /// window that had it. False when it is at the top of its column.
    pub fn unstack(&mut self, id: ToplevelId) -> bool {
        let Some((r, i)) = self.find(id) else {
            return false;
        };
        let span = self.span(r, i);
        if i == span.start {
            return false;
        }
        let row = &self.rows[r];
        let focused = row.windows[row.focus];
        self.take(r, i);
        let row = &mut self.rows[r];
        row.windows.insert(span.end - 1, id);
        row.focus = row.windows.iter().position(|&w| w == focused).unwrap_or(0);
        true
    }

    /// The current row's columns, and which one holds the focus. `None`
    /// on the empty workspace.
    fn focused_span(&self) -> Option<(Vec<Range<usize>>, usize)> {
        let spans = self.spans(self.current);
        let focus = self.row().focus;
        let at = spans.iter().position(|s| s.contains(&focus))?;
        Some((spans, at))
    }

    /// `dx` columns along the row, to the window of that column the focus
    /// last left from. Stops at the row's ends.
    pub fn step_in_row(&mut self, dx: i32) -> Option<ToplevelId> {
        let (spans, at) = self.focused_span()?;
        let to = spans.get(at.checked_add_signed(dx as isize)?)?.clone();
        self.keep(self.current);
        let i = self.kept_in(self.current, to);
        let row = &mut self.rows[self.current];
        row.focus = i;
        Some(row.windows[i])
    }

    /// `dy` windows down the focused column's stack. `None` past its top
    /// and bottom.
    pub fn step_in_column(&mut self, dy: i32) -> Option<ToplevelId> {
        let (spans, at) = self.focused_span()?;
        let row = &mut self.rows[self.current];
        let i = row.focus.checked_add_signed(dy as isize)?;
        if !spans[at].contains(&i) {
            return None;
        }
        row.focus = i;
        Some(row.windows[i])
    }

    /// Swaps the focused column with its neighbour `dx` along the row, every
    /// window in them; the focus moves with it. The first window of
    /// that neighbour; none at the row's ends.
    pub fn move_focused_in_row(&mut self, dx: i32) -> Option<ToplevelId> {
        let (spans, at) = self.focused_span()?;
        let other = at.checked_add_signed(dx.signum() as isize)?;
        let other = spans.get(other).filter(|_| dx != 0)?;
        let mine = &spans[at];
        let row = &mut self.rows[self.current];
        let passed = row.windows[other.start];
        if dx > 0 {
            row.windows[mine.start..other.end].rotate_left(mine.len());
            row.focus += other.len();
        } else {
            row.windows[other.start..mine.end].rotate_left(other.len());
            row.focus -= other.len();
        }
        Some(passed)
    }

    /// Swaps the focused window with its neighbour `dy` down its column's
    /// stack; the focus moves with it. False at the stack's ends.
    pub fn move_focused_in_column(&mut self, dy: i32) -> bool {
        let Some((spans, at)) = self.focused_span() else {
            return false;
        };
        let span = spans[at].clone();
        let row = &mut self.rows[self.current];
        let to = row.focus.checked_add_signed(dy.signum() as isize);
        let Some(to) = to.filter(|i| span.contains(i) && dy != 0) else {
            return false;
        };
        row.windows.swap(row.focus, to);
        row.focus = to;
        self.under.remove(&row.windows[span.start]);
        self.under.extend(&row.windows[span.start + 1..span.end]);
        true
    }

    /// The first window of the column right of the focused one joins the
    /// bottom of the focused column's stack, at the column's width; the
    /// focus stays. The window, if there was one.
    pub fn consume(&mut self) -> Option<ToplevelId> {
        let (spans, at) = self.focused_span()?;
        let from = spans.get(at + 1)?;
        let windows = &self.rows[self.current].windows;
        let id = windows[from.start];
        let width = self.width(windows[spans[at].start]);
        // What was under it is its column's first now.
        if let Some(next) = windows.get(from.start + 1) {
            self.under.remove(next);
        }
        self.under.insert(id);
        self.kept.remove(&id);
        self.unmaximized.remove(&id);
        self.widths.insert(id, width);
        Some(id)
    }

    /// The focused window leaves its column's stack and becomes a column
    /// of its own directly to the right, keeping the focus and the width.
    /// False when it is alone in its column.
    pub fn expel(&mut self) -> bool {
        let Some((spans, at)) = self.focused_span() else {
            return false;
        };
        let span = spans[at].clone();
        if span.len() < 2 {
            return false;
        }
        let r = self.current;
        let i = self.rows[r].focus;
        let id = self.rows[r].windows[i];
        self.take(r, i);
        let row = &mut self.rows[r];
        row.windows.insert(span.end - 1, id);
        row.focus = span.end - 1;
        true
    }

    /// `dy` workspaces down, stopping at the ends. False if it didn't move.
    pub fn step_row(&mut self, dy: i32) -> bool {
        let Some(r) = self.step_from_current(dy) else {
            return false;
        };
        self.current = r;
        self.forget_left_name();
        true
    }

    /// Stops at the ends. False if it didn't move.
    pub fn go_to(&mut self, row: usize) -> bool {
        let row = row.min(self.rows.len() - 1);
        let moved = row != self.current;
        self.current = row;
        self.forget_left_name();
        moved
    }

    /// Carries the focused window to the nearest workspace up (`dy` < 0) or
    /// down that is not `closed` to it, making one if there is none, and
    /// follows it.
    pub fn move_focused(&mut self, dy: i32, closed: impl Fn(usize) -> bool) -> bool {
        let Some(id) = self.focused() else {
            return false;
        };
        let open = |r: &usize| !closed(*r);
        let to = match dy.signum() {
            1 => (self.current + 1..self.rows.len()).find(open),
            -1 => (0..self.current).rev().find(open),
            _ => return false,
        };
        let to = match to {
            Some(to) => to,
            None if dy < 0 && self.current > 0 => {
                self.insert_row(0);
                0
            }
            None => return false,
        };
        self.move_to(id, to)
    }

    /// A new empty workspace just above the last, which is on its way to be
    /// somebody's: it goes again unless something opens there now.
    pub fn add_above_last(&mut self) -> usize {
        let at = self.rows.len() - 1;
        self.insert_row(at);
        at
    }

    /// A new empty workspace at `at`; the ones from there on go one down.
    fn insert_row(&mut self, at: usize) {
        self.rows.insert(at, Row::new());
        if self.current >= at {
            self.current += 1;
        }
    }

    /// Lands after `row`'s focused window, and the view follows. The unused
    /// row makes a new workspace, to which another's only window takes that
    /// one's name and session, unless it is locked.
    pub fn move_to(&mut self, id: ToplevelId, row: usize) -> bool {
        let Some((from, i)) = self.find(id) else {
            return false;
        };
        if from == row || row >= self.rows.len() {
            return false;
        }
        let left = &self.rows[from];
        if left.windows.len() == 1 && !left.locked && self.rows[row].unused() {
            let (name, session) = (left.name.clone(), left.session.clone());
            (self.rows[row].name, self.rows[row].session) = (name, session);
        }
        self.leave(from, i);
        let there = Place::Workspace(self.rows[row].id);
        self.open(id, Some(there), Side::Right, true);
        true
    }

    /// Takes the window to the end of `row`, while the view stays on the
    /// workspace it was on and `row` keeps its focused window.
    pub fn move_aside(&mut self, id: ToplevelId, row: usize) -> bool {
        let Some((from, i)) = self.find(id) else {
            return false;
        };
        if from == row || row >= self.rows.len() {
            return false;
        }
        self.leave(from, i);
        self.open_in(id, row);
        true
    }

    /// Swaps workspace `row` with its neighbour `dy` down the stack, windows,
    /// name and all; the view stays on the workspace it was on. False at
    /// the stack's ends, and the unused last workspace stays last.
    pub fn move_row(&mut self, row: usize, dy: i32) -> bool {
        let last = self.rows.len() - 1;
        let Some(to) = row.checked_add_signed(dy.signum() as isize) else {
            return false;
        };
        if to == row || row >= last || to >= last {
            return false;
        }
        self.rows.swap(row, to);
        if self.current == row {
            self.current = to;
        } else if self.current == to {
            self.current = row;
        }
        true
    }

    /// Every workspace as [`Self::deck`] gives the current one, and the
    /// current one's index.
    pub fn decks(&self) -> (Vec<(Vec<ToplevelId>, usize)>, usize) {
        let decks = self
            .rows
            .iter()
            .map(|row| {
                (
                    row.windows.iter().rev().copied().collect(),
                    row.windows.len().saturating_sub(row.focus + 1),
                )
            })
            .collect();
        (decks, self.current)
    }

    /// Takes the view back from the switcher: the row in front and each
    /// row's focused deck index. Ignored if the rows changed meanwhile.
    pub fn set_view(&mut self, row: usize, deck_focus: &[usize]) {
        if deck_focus.len() != self.rows.len() {
            return;
        }
        for r in 0..self.rows.len() {
            self.keep(r);
        }
        for (r, &f) in self.rows.iter_mut().zip(deck_focus) {
            r.focus = r.windows.len().saturating_sub(f + 1);
        }
        self.current = row.min(self.rows.len() - 1);
    }

    /// Each workspace's windows left to right, and the current workspace.
    pub fn layout(&self) -> (Vec<&[ToplevelId]>, usize) {
        let rows = self.rows.iter().map(|r| r.windows.as_slice()).collect();
        (rows, self.current)
    }

    /// Each workspace's focused column.
    pub fn focuses(&self) -> Vec<usize> {
        self.rows.iter().map(|r| r.focus).collect()
    }

    /// Windows per workspace, and the focused one as `(row, column)`.
    pub fn marks(&self) -> (Vec<usize>, (usize, usize)) {
        (
            self.rows.iter().map(|r| r.windows.len()).collect(),
            (self.current, self.row().focus),
        )
    }

    /// What the minimap draws: the column widths of each workspace that has
    /// windows, the focused column as `(row, column)` among those, and the
    /// view's left edge over its row once [`Self::columns`] has moved it to
    /// show that window. `None` on the empty workspace.
    #[allow(clippy::type_complexity)]
    pub fn strips(&self, center: bool) -> Option<(Vec<Vec<f32>>, (usize, usize), f32)> {
        let cur = self.row();
        if cur.windows.is_empty() {
            return None;
        }
        let occupied = |r: &&Row| !r.windows.is_empty();
        let rows = (0..self.rows.len())
            .filter(|&r| occupied(&&self.rows[r]))
            .map(|r| self.column_widths(r))
            .collect();
        let row = self.rows[..self.current].iter().filter(occupied).count();
        let widths = self.column_widths(self.current);
        let (_, focus) = self.focused_span()?;
        let left: f32 = widths[..focus].iter().sum();
        let total: f32 = widths.iter().sum();
        let scroll = scroll_to_show(cur.scroll, left, widths[focus], total, center);
        Some((rows, (row, focus), scroll))
    }

    /// [`Self::strips`] without columns: every window is a screen of its
    /// own, stacked in a column or not, and the view is on the focused one.
    #[allow(clippy::type_complexity)]
    pub fn screens(&self) -> Option<(Vec<Vec<f32>>, (usize, usize), f32)> {
        let cur = self.row();
        if cur.windows.is_empty() {
            return None;
        }
        let occupied = |r: &&Row| !r.windows.is_empty();
        let rows = self.rows.iter().filter(occupied);
        let rows = rows.map(|r| vec![1.0; r.windows.len()]).collect();
        let row = self.rows[..self.current].iter().filter(occupied).count();
        Some((rows, (row, cur.focus), cur.focus as f32))
    }

    /// What the minimap splits its marks by: how many windows each column
    /// of [`Self::strips`] holds, and where the focused one is in its
    /// column's stack, from the top.
    pub fn stacks(&self) -> (Vec<Vec<usize>>, usize) {
        let occupied = |r: &usize| !self.rows[*r].windows.is_empty();
        let counts = |r| self.spans(r).iter().map(Range::len).collect();
        let stacks = (0..self.rows.len()).filter(occupied).map(counts).collect();
        let place = self.focused().map_or(0, |id| self.stack(id).0);
        (stacks, place)
    }

    /// One workspace per ` / `, the current one starred and each focused
    /// window bracketed: `0 [1] / *[2] 3 / `.
    pub fn describe(&self) -> String {
        let row = |(r, row): (usize, &Row)| {
            let wins: Vec<String> = row
                .windows
                .iter()
                .enumerate()
                .map(|(i, w)| {
                    if i == row.focus {
                        format!("[{w}]")
                    } else {
                        w.to_string()
                    }
                })
                .collect();
            format!(
                "{}{}",
                if r == self.current { "*" } else { "" },
                wins.join(" ")
            )
        };
        let rows: Vec<String> = self.rows.iter().enumerate().map(row).collect();
        rows.join(" / ")
    }

    /// The current row as the switcher deck, and the focused window's index
    /// in it. The deck runs right to left: cards after the front one fan out
    /// to its left, as the windows left of it in the row do.
    pub fn deck(&self) -> (Vec<ToplevelId>, usize) {
        let row = self.row();
        (
            row.windows.iter().rev().copied().collect(),
            row.windows.len().saturating_sub(row.focus + 1),
        )
    }

    /// The focused window, then its left neighbours nearest first: the live
    /// fan of a grab.
    pub fn fan(&self) -> Vec<ToplevelId> {
        let (mut deck, focus) = self.deck();
        deck.split_off(focus)
    }

    /// The window `id` opened after: its left neighbour.
    pub fn before(&self, id: ToplevelId) -> Option<ToplevelId> {
        let (r, i) = self.find(id)?;
        self.rows[r].windows.get(i.checked_sub(1)?).copied()
    }

    /// Every window, the current row first and each row's focused window
    /// first, so "raise the app" lands on the window nearest the front.
    pub fn windows(&self) -> Vec<ToplevelId> {
        let rows = (0..self.rows.len()).filter(|&r| r != self.current);
        let mut out = Vec::new();
        for r in std::iter::once(self.current).chain(rows) {
            let row = &self.rows[r];
            out.extend(row.windows.get(row.focus));
            out.extend(
                row.windows
                    .iter()
                    .enumerate()
                    .filter(|&(i, _)| i != row.focus)
                    .map(|(_, w)| w),
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(ids: &[ToplevelId]) -> Workspaces {
        let mut w = Workspaces::new();
        for &id in ids {
            w.focus(id);
        }
        w
    }

    fn open(_: usize) -> bool {
        false
    }

    fn sessions(w: &Workspaces) -> Vec<Option<&str>> {
        (0..w.rows.len()).map(|r| w.session_at(r)).collect()
    }

    fn layout(w: &Workspaces) -> Vec<Vec<ToplevelId>> {
        w.rows.iter().map(|r| r.windows.clone()).collect()
    }

    #[test]
    fn a_name_lasts_while_its_workspace_has_windows() {
        let mut w = with(&[1, 2]);
        w.rename_at(w.current, " web ");
        w.move_focused(1, open);
        w.rename_at(w.current, "mail");
        assert_eq!(w.names(), ["web", "mail", ""]);
        w.remove(2);
        assert_eq!(w.names(), ["web", ""]);
        w.go_to(1);
        w.rename_at(w.current, "draft");
        w.step_row(-1);
        assert_eq!(w.names(), ["web", ""]);
    }

    #[test]
    fn any_workspace_can_be_renamed_from_anywhere() {
        let mut w = with(&[1, 2]);
        w.move_focused(1, open);
        w.rename_at(0, "web");
        w.rename_at(7, "nowhere");
        assert_eq!(w.names(), ["web", "", ""]);
        w.rename_at(2, "draft");
        assert_eq!(w.names(), ["web", "", ""], "but the empty one you left");
    }

    #[test]
    fn a_row_is_found_again_by_its_windows_after_the_rows_shift() {
        let mut w = with(&[1, 2, 3]);
        w.move_to(3, 1);
        w.move_to(2, 2);
        // 1 | 3 | 2, and the empty last one.
        assert_eq!(w.row_of_any(&[2]), Some(2));
        w.remove(1);
        assert_eq!(w.row_of_any(&[2]), Some(1));
        assert_eq!(w.row_of_any(&[1, 2]), Some(1));
        assert_eq!(w.row_of_any(&[1]), None);
        assert_eq!(w.row_of_any(&[]), Some(2), "the empty one");
        w.go_to(0);
        assert_eq!(w.row_of_any(&[]), Some(2), "wherever you are");
    }

    #[test]
    fn new_windows_open_after_the_focused_one() {
        let mut w = with(&[1, 2, 3]);
        assert_eq!(layout(&w), vec![vec![1, 2, 3], vec![]]);
        w.focus(1);
        w.focus(9);
        assert_eq!(layout(&w), vec![vec![1, 9, 2, 3], vec![]]);
        assert_eq!(w.focused(), Some(9));
    }

    fn beside(id: ToplevelId) -> Option<Place> {
        Some(Place::Window(id))
    }

    /// `ids` on the first workspace, 7 on the second; the first in view.
    fn and_seven_below(ids: &[ToplevelId]) -> Workspaces {
        let mut w = with(ids);
        w.go_to(1);
        w.focus(7);
        w.go_to(0);
        w
    }

    #[test]
    fn a_window_that_comes_forward_takes_the_view_and_the_focus() {
        let mut w = and_seven_below(&[1, 2, 3]);
        w.open(9, beside(1), Side::Right, true);
        assert_eq!(w.describe(), "*1 [9] 2 3 / [7] / ");
        w.open(8, beside(7), Side::Left, true);
        assert_eq!(w.describe(), "1 [9] 2 3 / *[8] 7 / ");
    }

    #[test]
    fn a_window_that_stays_behind_leaves_the_view_and_every_focus_alone() {
        let mut w = and_seven_below(&[1, 2, 3]);
        w.open(9, beside(1), Side::Right, false);
        w.open(8, beside(7), Side::Left, false);
        assert_eq!(w.describe(), "*1 9 2 [3] / 8 [7] / ");
    }

    #[test]
    fn a_window_asked_for_on_a_workspace_opens_beside_the_focused_one_there() {
        let mut w = and_seven_below(&[1, 2]);
        w.focus(1);
        let ids = w.ids();
        let on = |row: usize| Some(Place::Workspace(ids[row]));
        w.open(9, on(0), Side::Left, false);
        w.open(8, on(1), Side::Right, false);
        w.open(6, on(2), Side::Right, false);
        assert_eq!(w.describe(), "*9 [1] 2 / [7] 8 / [6] / ");
    }

    #[test]
    fn a_window_opens_where_the_one_it_was_asked_from_was() {
        let mut w = and_seven_below(&[1, 2, 3]);
        w.remove(2);
        w.open(9, beside(2), Side::Right, false);
        assert_eq!(w.describe(), "*1 9 [3] / [7] / ");
        w.remove(3);
        w.remove(9);
        w.open(8, beside(3), Side::Right, false);
        assert_eq!(w.describe(), "*[1] 8 / [7] / ", "as far as the row goes");
    }

    #[test]
    fn with_that_workspace_gone_it_opens_beside_the_focused_window() {
        for forward in [false, true] {
            let mut w = and_seven_below(&[1, 2]);
            w.focus(1);
            w.remove(7);
            w.open(9, beside(7), Side::Right, forward);
            let focused = if forward { "1 [9]" } else { "[1] 9" };
            assert_eq!(w.describe(), format!("*{focused} 2 / "));
        }
    }

    #[test]
    fn an_empty_workspace_in_view_is_left_alone_by_what_stays_behind() {
        let mut w = and_seven_below(&[1, 2]);
        w.used(2);
        w.go_to(2);
        w.open(9, None, Side::Right, false);
        assert_eq!(
            w.describe(),
            "1 [2] 9 / [7] / *",
            "beside the one used last"
        );
        assert_eq!(w.row_for(None, false), 0);
        w.open(8, None, Side::Right, true);
        assert_eq!(w.describe(), "1 [2] 9 / [7] / *[8] / ");
    }

    #[test]
    fn stepping_in_a_row_stops_at_its_ends() {
        let mut w = with(&[1, 2, 3]);
        w.move_focused(1, open);
        w.step_row(-1);
        assert_eq!(w.focused(), Some(2));
        assert_eq!(w.step_in_row(1), None, "not onto the next workspace");
        assert_eq!(w.step_in_row(-1), Some(1));
        assert_eq!(w.step_in_row(-1), None);
        assert_eq!(w.focused(), Some(1));
        w.go_to(9);
        assert_eq!(w.step_in_row(1), None);
        assert_eq!(w.step_in_row(-1), None);
    }

    #[test]
    fn moving_in_a_row_swaps_with_the_neighbour_and_stops_at_its_ends() {
        let mut w = with(&[1, 2, 3]);
        w.focus(2);
        assert!(w.move_focused_in_row(1).is_some());
        assert_eq!(layout(&w), vec![vec![1, 3, 2], vec![]]);
        assert_eq!(w.focused(), Some(2));
        assert!(w.move_focused_in_row(1).is_none());
        assert!(w.move_focused_in_row(-1).is_some());
        assert!(w.move_focused_in_row(-1).is_some());
        assert_eq!(layout(&w), vec![vec![2, 1, 3], vec![]]);
        assert!(w.move_focused_in_row(-1).is_none());
        let mut one = with(&[1]);
        assert!(one.move_focused_in_row(1).is_none() && one.move_focused_in_row(-1).is_none());
    }

    #[test]
    fn focusing_never_reorders() {
        let mut w = with(&[1, 2, 3]);
        w.focus(1);
        w.focus(3);
        w.focus(2);
        assert_eq!(layout(&w), vec![vec![1, 2, 3], vec![]]);
        assert_eq!(w.focused(), Some(2));
    }

    #[test]
    fn stepping_stops_at_the_first_and_last_window() {
        let mut w = with(&[1, 2, 3]);
        assert_eq!(w.step(1), None);
        assert_eq!(w.step(-1), Some(2));
        assert_eq!(w.peek(1), Some(3));
        assert_eq!(w.step(-1), Some(1));
        assert_eq!(w.step(-1), None);
        assert_eq!(w.focused(), Some(1));
    }

    #[test]
    fn stepping_past_a_row_end_wraps_onto_the_next_workspace() {
        let mut w = with(&[1, 2, 3, 4]);
        w.move_focused(1, open);
        w.focus(3);
        w.move_focused(1, open);
        assert_eq!(w.describe(), "1 [2] / *4 [3] / ");
        assert_eq!(w.step(1), None, "the empty workspace is not a stop");
        assert_eq!(w.step(-1), Some(4));
        assert_eq!(w.step(-1), Some(2), "onto the row above's right end");
        assert_eq!(w.step(-1), Some(1));
        assert_eq!(w.step(-1), None);
        assert_eq!(w.step(1), Some(2));
        assert_eq!(w.step(1), Some(4), "and the row below's left end");
        w.go_to(2);
        assert_eq!(w.peek(-1), Some(3), "back in from the empty workspace");
    }

    #[test]
    fn recent_puts_the_last_used_first_and_forgets_closed_windows() {
        let mut w = with(&[1, 2, 3]);
        w.used(2);
        w.used(3);
        w.used(9);
        assert_eq!(w.recent(), [3, 2, 1]);
        w.used(2);
        w.remove(3);
        assert_eq!(w.recent(), [2, 1]);
    }

    #[test]
    fn closing_keeps_the_focus_or_passes_it_to_a_neighbour() {
        let mut w = with(&[1, 2, 3]);
        w.focus(2);
        w.remove(1);
        assert_eq!(w.focused(), Some(2), "closing another window");
        w.remove(2);
        assert_eq!(w.focused(), Some(3), "right neighbour takes over");
        let mut w = with(&[1, 2, 3]);
        w.remove(3);
        assert_eq!(w.focused(), Some(2), "left one at the row's end");
    }

    #[test]
    fn deck_runs_right_to_left_and_the_fan_starts_at_the_focus() {
        let mut w = with(&[1, 2, 3]);
        w.focus(2);
        assert_eq!(w.deck(), (vec![3, 2, 1], 1));
        assert_eq!(w.fan(), vec![2, 1]);
        assert_eq!(Workspaces::new().deck(), (vec![], 0));
        assert!(Workspaces::new().fan().is_empty());
    }

    #[test]
    fn moving_down_from_the_last_row_makes_a_workspace() {
        let mut w = with(&[1, 2]);
        assert!(w.move_focused(1, open));
        assert_eq!(layout(&w), vec![vec![1], vec![2], vec![]]);
        assert_eq!(w.focused(), Some(2), "the view follows the window");
        assert!(w.step_row(-1));
        assert_eq!(w.focused(), Some(1));
        assert!(!w.step_row(-1), "stops at the top");
    }

    #[test]
    fn a_workspace_moves_through_the_stack_and_the_view_stays_on_its_own() {
        let mut w = with(&[1, 2, 3, 4]);
        w.move_focused(1, open);
        w.focus(3);
        w.move_focused(1, open);
        w.rename_at(1, "mail");
        assert_eq!(w.describe(), "1 [2] / *4 [3] / ");
        assert!(w.move_row(1, -1), "the one in view");
        assert_eq!(w.describe(), "*4 [3] / 1 [2] / ");
        assert_eq!(w.names(), ["mail", "", ""]);
        assert!(w.move_row(1, -1), "another, past the one in view");
        assert_eq!(w.describe(), "1 [2] / *4 [3] / ");
        assert!(w.move_row(0, 1));
        assert_eq!(w.describe(), "*4 [3] / 1 [2] / ");
        assert_eq!(w.focused(), Some(3));
        assert!(!w.move_row(0, -1), "stops at the top");
        assert!(!w.move_row(1, 1), "the empty one stays last");
        assert!(!w.move_row(2, -1), "and where it is");
        assert!(!w.move_row(0, 0));
        assert!(!w.move_row(9, -1));
        assert_eq!(w.describe(), "*4 [3] / 1 [2] / ");
        w.go_to(2);
        assert!(w.move_row(0, 1));
        assert_eq!(w.describe(), "1 [2] / 4 [3] / *", "on the empty one");

        // With one workspace or none there is nowhere to go.
        let mut w = with(&[1]);
        assert!(!w.move_row(0, 1));
        assert!(!w.move_row(0, -1));
        assert_eq!(w.describe(), "*[1] / ");
        let mut w = Workspaces::new();
        assert!(!w.move_row(0, 1));
        assert!(!w.move_row(0, -1));
    }

    #[test]
    fn moved_window_lands_after_the_target_rows_focus() {
        let mut w = with(&[1, 2, 3]);
        w.move_focused(1, open);
        w.step_row(-1);
        w.focus(1);
        w.move_focused(1, open);
        assert_eq!(layout(&w), vec![vec![2], vec![3, 1], vec![]]);
    }

    #[test]
    fn a_window_takes_its_slot_and_the_focus_stays_where_it_was() {
        let mut ws = Workspaces::new();
        for id in [1, 2, 3] {
            ws.focus(id);
        }
        ws.slot(3, 0);
        assert_eq!(ws.describe(), "*[3] 1 2 / ");
        ws.focus(1);
        ws.slot(3, 9);
        assert_eq!(ws.describe(), "*[1] 2 3 / ");
        ws.slot(7, 0);
        assert_eq!(ws.describe(), "*[1] 2 3 / ");
    }

    #[test]
    fn an_emptied_row_is_removed_and_one_empty_row_trails() {
        let mut w = with(&[1, 2]);
        w.move_focused(1, open);
        w.remove(2);
        assert_eq!(layout(&w), vec![vec![1], vec![]]);
        assert_eq!(w.focused(), None, "left on the empty workspace");
        w.step_row(-1);
        w.remove(1);
        assert_eq!(layout(&w), vec![Vec::<ToplevelId>::new()]);
        assert!(!w.step_row(1));
    }

    #[test]
    fn a_locked_workspace_stays_when_emptied() {
        let mut w = with(&[1, 2]);
        w.move_focused(1, open);
        w.step_row(-1);
        assert!(w.toggle_lock());
        w.remove(1);
        assert_eq!(layout(&w), vec![vec![], vec![2], vec![]]);
        assert_eq!(w.describe(), "* / [2] / ");
        w.focus(3);
        assert_eq!(layout(&w), vec![vec![3], vec![2], vec![]]);
    }

    #[test]
    fn locking_the_empty_last_one_trails_another_and_unlocking_an_empty_one_drops_it() {
        let mut w = with(&[1]);
        w.step_row(1);
        w.rename_at(1, "draft");
        w.toggle_lock();
        assert_eq!(w.names(), ["", "draft", ""]);
        assert_eq!(w.locks(), [false, true, false]);
        assert!(!w.toggle_lock());
        assert_eq!(layout(&w), vec![vec![1], vec![]]);
        assert_eq!(w.describe(), "[1] / *");
    }

    #[test]
    fn a_locked_workspace_comes_back_empty_with_its_name_as_the_session_it_was() {
        let mut w = with(&[1, 2]);
        w.move_focused(1, open);
        w.toggle_lock();
        w.host("s:1", "mail", Some(w.current_id()));
        w.go_to(0);
        w.toggle_lock();
        w.move_row(0, 1);
        let (names, ids) = w.locked();
        let w = Workspaces::with_locked(&names, &ids);
        assert_eq!(w.names(), ["mail", "", ""]);
        assert_eq!(sessions(&w), [Some("s:1"), None, None]);
        assert_eq!(w.locks(), [true, true, false]);
        assert_eq!(w.describe(), "* /  / ");
    }

    #[test]
    fn a_locked_workspace_s_session_is_kept_from_when_it_has_one_until_it_has_none() {
        let mut w = with(&[1]);
        w.host("s:1", "mail", Some(w.current_id()));
        assert_eq!(w.locked(), (vec![], vec![]));
        w.toggle_lock();
        assert_eq!(w.locked(), (vec!["mail".into()], vec!["s:1".into()]));
        w.keep_sessions(|_| false);
        assert_eq!(w.locked(), (vec!["mail".into()], vec![String::new()]));
    }

    #[test]
    fn a_locked_workspace_takes_its_own_session_back_and_no_other_of_its_name() {
        let mut w = Workspaces::with_locked(&["mail".into()], &["s:1".into()]);
        assert_eq!(w.awaits("s:2", "mail"), None);
        assert_eq!(w.host("s:2", "mail", None), 1);
        assert_eq!(w.awaits("s:1", "post"), Some(0));
        assert_eq!(w.host("s:1", "post", None), 0);
        assert_eq!(w.names(), ["post", "mail", ""], "as the server has it");
    }

    #[test]
    fn an_empty_workspace_unlocked_before_its_session_is_back_goes() {
        let mut w = Workspaces::with_locked(&["mail".into()], &["s:1".into()]);
        w.toggle_lock();
        assert_eq!(sessions(&w), [None]);
    }

    #[test]
    fn a_session_comes_into_the_locked_workspace_with_its_name_that_is_no_session() {
        let names = ["work".into(), String::new(), "work".into()];
        let mut w = Workspaces::with_locked(&names, &[]);
        assert_eq!(w.host("s:1", "work", None), 0);
        assert_eq!(w.host("s:1", "work", None), 0, "it keeps it");
        assert_eq!(w.host("s:2", "work", None), 2);
        assert_eq!(w.host("s:3", "work", None), 3, "both are taken");
        assert_eq!(w.names(), ["work", "", "work", "work", ""]);
        assert_eq!(w.layout().1, 0, "the view stays");
    }

    #[test]
    fn a_locked_workspace_that_has_a_window_takes_no_session_by_its_name() {
        let mut w = Workspaces::with_locked(&["work".into()], &[]);
        w.focus(1);
        assert_eq!(w.host("s:1", "work", None), 1);
        assert_eq!(sessions(&w), [None, Some("s:1"), None]);
    }

    #[test]
    fn a_workspace_added_above_the_last_goes_again_unless_a_window_opens_there() {
        let mut w = with(&[1, 2]);
        assert_eq!(w.add_above_last(), 1);
        let there = Place::Workspace(w.ids()[1]);
        w.open(3, Some(there), Side::Right, false);
        assert_eq!(w.describe(), "*1 [2] / [3] / ");
        w.add_above_last();
        w.focus(1);
        w.open(4, None, Side::Right, false);
        assert_eq!(layout(&w), [vec![1, 4, 2], vec![3], vec![]]);
    }

    #[test]
    fn a_session_with_no_locked_workspace_takes_the_last() {
        let mut w = Workspaces::with_locked(&["mail".into(), String::new()], &[]);
        assert_eq!(w.host("s:1", " chat ", None), 2);
        let unnamed = w.host("s:2", "", None);
        assert_eq!(unnamed, 3, "it matches no unnamed locked one");
        assert_eq!(w.names(), ["mail", "", "chat", "", ""]);
        assert_eq!(
            sessions(&w),
            [None, None, Some("s:1"), Some("s:2"), None],
            "with an unused one after it"
        );
    }

    #[test]
    fn a_session_takes_the_workspace_it_was_started_on() {
        let mut w = with(&[1]);
        let home = Some(w.current_id());
        w.go_to(1);
        assert_eq!(w.host("s:1", "chat", home), 0, "with its windows");
        assert_eq!(w.host("s:2", "more", None), 1);
        assert_eq!(w.names(), ["chat", "more", ""]);
        assert_eq!(w.row_of_session("s:2"), Some(1));
        assert_eq!(w.row_of_session("s:3"), None);
    }

    #[test]
    fn a_workspace_is_called_what_its_session_is_unless_that_has_no_name() {
        let mut w = with(&[1]);
        w.rename_at(0, "work");
        let work = Some(w.current_id());
        w.host("s:1", "", work);
        assert_eq!(w.names(), ["work", ""]);
        w.host("s:1", "chat", work);
        assert_eq!(w.names(), ["chat", ""]);
    }

    #[test]
    fn a_workspace_waits_empty_for_its_session_s_windows() {
        let mut w = with(&[1]);
        w.host("s:1", "chat", None);
        w.go_to(0);
        assert_eq!(w.describe(), "*[1] /  / ");
        w.open_in(2, 1);
        w.open_in(3, 1);
        assert_eq!(w.describe(), "*[1] / [2] 3 / ");
        w.remove(2);
        w.remove(3);
        assert_eq!(w.describe(), "*[1] / ", "and goes with the last of them");
    }

    #[test]
    fn a_workspace_whose_session_is_let_go_stays_only_with_a_window() {
        let mut w = with(&[1]);
        let home = Some(w.current_id());
        w.host("s:1", "chat", home);
        w.host("s:2", "more", None);
        w.host("s:3", "work", None);
        assert!(w.keep_sessions(|s| s == "s:3"));
        assert!(!w.keep_sessions(|s| s == "s:3"));
        assert_eq!(sessions(&w), [None, Some("s:3"), None]);
        assert_eq!(w.names(), ["chat", "work", ""]);
    }

    #[test]
    fn a_session_s_workspace_stays_while_it_has_a_window_or_awaits_one_or_is_locked() {
        let mut w = with(&[1]);
        w.host("s:1", "chat", Some(w.current_id()));
        w.host("s:2", "more", None);
        assert!(w.stays("s:1", |_| false));
        assert!(!w.stays("s:2", |_| false), "its windows are yet to come");
        assert!(!w.stays("s:3", |_| true), "it has no workspace");
        w.go_to(1);
        let row = w.current_id();
        assert!(w.stays("s:2", |asked| asked == row));
        w.toggle_lock();
        assert!(w.stays("s:2", |_| false));
        w.toggle_lock();
        assert!(!w.stays("s:2", |_| false));
    }

    #[test]
    fn a_locked_workspace_left_empty_is_its_session_s_still() {
        let mut w = Workspaces::with_locked(&["mail".into()], &["s:1".into()]);
        for leave in [
            |w: &mut Workspaces| w.remove(1),
            |w: &mut Workspaces| assert!(w.move_to(1, 1)),
            |w: &mut Workspaces| assert!(w.move_aside(1, 1)),
        ] {
            w.go_to(0);
            w.focus(1);
            leave(&mut w);
            assert_eq!(sessions(&w)[..2], [Some("s:1"), None]);
            assert_eq!(w.names()[..2], ["mail", ""]);
            w.remove(1);
        }
    }

    #[test]
    fn a_session_with_nothing_open_is_awaited_only_by_the_locked_workspace_with_its_name() {
        let mut w = Workspaces::with_locked(&["mail".into(), String::new()], &[]);
        w.go_to(2);
        w.focus(1);
        w.rename_at(2, "chat");
        assert_eq!(w.awaits("s:1", "mail"), Some(0));
        assert_eq!(w.awaits("s:1", "chat"), None, "it is not locked");
        assert_eq!(w.awaits("s:1", ""), None);
    }

    #[test]
    fn a_workspace_moves_with_its_session() {
        let mut w = with(&[1, 2]);
        w.move_focused(1, open);
        let first = w.ids()[0];
        w.host("s:1", "", Some(first));
        w.host("s:2", "", Some(w.current_id()));
        assert!(w.move_row(0, 1));
        assert_eq!(sessions(&w), [Some("s:2"), Some("s:1"), None]);
    }

    #[test]
    fn a_window_opened_at_a_row_s_end_leaves_the_view_and_the_focus_alone() {
        let mut w = with(&[1, 2]);
        w.focus(1);
        w.go_to(1);
        w.open_in(3, 0);
        assert_eq!(w.describe(), "[1] 2 3 / *");
    }

    #[test]
    fn a_window_moved_into_an_empty_locked_workspace_leaves_its_name() {
        let mut w = Workspaces::with_locked(&["mail".into()], &[]);
        w.go_to(1);
        w.focus(1);
        w.rename_at(1, "work");
        assert!(w.move_focused(-1, open));
        assert_eq!(w.names(), ["mail", ""]);
    }

    #[test]
    fn a_workspace_is_found_by_id_while_it_is_there() {
        let mut w = Workspaces::with_locked(&["mail".into()], &[]);
        let mail = w.current_id();
        w.focus(1);
        w.remove(1);
        w.go_to(1);
        assert!(w.go_to_id(mail));
        assert_eq!(w.index_of(mail), Some(0));

        w.go_to(1);
        let empty = w.current_id();
        w.focus(2);
        w.go_to(0);
        w.remove(2);
        assert_eq!(w.index_of(empty), None);
        assert!(w.go_to_id(empty));
        assert_eq!(w.describe(), " / *");
    }

    #[test]
    fn stepping_passes_over_an_empty_locked_workspace() {
        let mut w = with(&[1, 2]);
        w.move_focused(1, open);
        w.go_to(2);
        w.toggle_lock();
        w.move_row(1, 1);
        w.focus(2);
        assert_eq!(w.describe(), "[1] /  / *[2] / ");
        assert_eq!(w.step(-1), Some(1));
        assert_eq!(w.step(1), Some(2));
    }

    #[test]
    fn removing_a_row_above_keeps_the_current_one_current() {
        let mut w = with(&[1, 2]);
        w.move_focused(1, open);
        w.remove(1);
        assert_eq!(layout(&w), vec![vec![2], vec![]]);
        assert_eq!(w.focused(), Some(2));
    }

    #[test]
    fn moving_a_rows_only_window_up_merges_the_rows() {
        let mut w = with(&[1, 2]);
        w.move_focused(1, open);
        assert!(w.move_focused(-1, open));
        assert_eq!(layout(&w), vec![vec![1, 2], vec![]]);
        assert_eq!(w.focused(), Some(2));
    }

    #[test]
    fn moving_past_closed_workspaces_lands_on_the_next_open_one() {
        let closed = |row: usize| row == 1;
        let mut w = with(&[1, 2, 3, 4]);
        w.move_to(2, 1);
        w.move_to(3, 2);
        w.focus(1);
        assert_eq!(w.describe(), "*[1] 4 / [2] / [3] / ");
        assert!(w.move_focused(1, closed));
        assert_eq!(w.describe(), "[4] / [2] / *3 [1] / ");
        assert!(w.move_focused(-1, closed));
        assert_eq!(w.describe(), "*4 [1] / [2] / [3] / ");
        let all = |row: usize| row == 1 || row == 2;
        assert!(w.move_focused(1, all), "the unused one makes a workspace");
        assert_eq!(w.describe(), "[4] / [2] / [3] / *[1] / ");
    }

    #[test]
    fn moving_up_past_only_closed_workspaces_makes_one_at_the_top() {
        let closed = |row: usize| row == 0;
        let mut w = with(&[1, 2, 3]);
        w.move_to(2, 1);
        w.move_to(3, 1);
        w.rename_at(1, "mail");
        assert_eq!(w.describe(), "[1] / *2 [3] / ");
        assert!(w.move_focused(-1, closed));
        assert_eq!(w.describe(), "*[3] / [1] / [2] / ");
        assert_eq!(w.names(), ["", "", "mail", ""]);
        assert_eq!(w.focused(), Some(3));
        w.focus(2);
        let closed = |row: usize| row == 1;
        assert!(w.move_focused(-1, closed), "past the closed one");
        assert_eq!(w.describe(), "*3 [2] / [1] / ");
        assert!(!w.move_focused(-1, closed), "nothing above the top");
        assert!(!w.move_focused(0, closed));
        assert_eq!(w.describe(), "*3 [2] / [1] / ");
    }

    #[test]
    fn a_rows_only_window_takes_its_name_and_session_to_a_new_workspace() {
        let closed = |row: usize| row == 0;
        let mut w = with(&[1, 2]);
        w.move_focused(1, open);
        w.rename_at(1, "web");
        w.host("s:1", "", Some(w.current_id()));
        assert!(w.move_focused(-1, closed));
        assert_eq!(w.describe(), "*[2] / [1] / ");
        assert_eq!(w.names(), ["web", "", ""]);
        assert_eq!(sessions(&w), [Some("s:1"), None, None]);
        assert!(w.move_focused(1, |row| row == 1));
        assert_eq!(w.describe(), "[1] / *[2] / ");
        assert_eq!(w.names(), ["", "web", ""]);
        assert_eq!(sessions(&w), [None, Some("s:1"), None]);
    }

    #[test]
    fn a_window_leaves_its_session_behind_for_a_workspace_that_is_one_or_with_others_left() {
        let mut w = with(&[1, 2, 3]);
        w.host("s:1", "", Some(w.current_id()));
        assert!(w.move_focused(1, open));
        assert_eq!(sessions(&w), [Some("s:1"), None, None]);
        assert!(w.move_focused(-1, open));
        assert_eq!(sessions(&w), [Some("s:1"), None]);
        w.host("s:2", "", None);
        w.move_to(3, 1);
        assert_eq!(sessions(&w), [Some("s:1"), Some("s:2"), None]);
    }

    #[test]
    fn a_window_opened_below_and_taken_out_again_leaves_the_view_findable() {
        let mut w = with(&[1, 2]);
        w.move_focused(1, open);
        w.go_to(0);
        let was = w.layout().0[0].to_vec();
        w.go_to(usize::MAX);
        w.focus(3);
        w.remove(3);
        assert_eq!(w.describe(), "[1] / [2] / *");
        let row = w.row_of_any(&was).unwrap();
        assert!(w.go_to(row));
        assert_eq!(w.describe(), "*[1] / [2] / ");
    }

    #[test]
    fn with_nothing_closed_a_window_moves_one_workspace() {
        let mut w = with(&[1, 2]);
        assert!(w.move_focused(1, open));
        assert_eq!(layout(&w), vec![vec![1], vec![2], vec![]]);
        assert!(w.move_focused(-1, open));
        assert_eq!(layout(&w), vec![vec![1, 2], vec![]]);
        assert!(!w.move_focused(-1, open), "stops at the top");
        w.go_to(1);
        assert!(!w.move_focused(1, open), "nothing to carry");
    }

    #[test]
    fn dropping_on_any_row_moves_there() {
        let mut w = with(&[1, 2, 3]);
        assert!(w.move_to(1, 1), "the empty row makes a workspace");
        assert_eq!(layout(&w), vec![vec![2, 3], vec![1], vec![]]);
        assert!(!w.move_to(1, 1), "already there");
        assert!(!w.move_to(1, 7));
        assert!(w.move_to(3, 1));
        assert_eq!(w.describe(), "[2] / *1 [3] / ");
    }

    #[test]
    fn moving_aside_leaves_the_view_and_the_focus_alone() {
        let mut w = with(&[1, 2, 3]);
        w.move_focused(1, open);
        w.go_to(0);
        assert!(w.move_aside(1, 1));
        assert_eq!(layout(&w), vec![vec![2], vec![3, 1], vec![]]);
        assert_eq!((w.current, w.focused()), (0, Some(2)));
        w.go_to(1);
        assert!(w.move_aside(2, 2), "the row left goes");
        assert_eq!(layout(&w), vec![vec![3, 1], vec![2], vec![]]);
        assert!(w.move_aside(1, 2), "the empty row makes a workspace");
        assert_eq!(layout(&w), vec![vec![3], vec![2], vec![1], vec![]]);
        assert_eq!((w.current, w.focused()), (0, Some(3)));
        assert!(!w.move_aside(1, 2));
        assert!(!w.move_aside(9, 0));
    }

    #[test]
    fn the_switcher_hands_its_view_back() {
        let mut w = with(&[1, 2, 3]);
        w.move_focused(1, open);
        let (decks, row) = w.decks();
        assert_eq!(decks, vec![(vec![2, 1], 0), (vec![3], 0), (vec![], 0)]);
        assert_eq!(row, 1);
        w.set_view(0, &[1, 0, 0]);
        assert_eq!(w.focused(), Some(1));
        assert_eq!(w.marks(), (vec![2, 1, 0], (0, 0)));
        w.set_view(1, &[0]);
        assert_eq!(w.focused(), Some(1), "a stale view is ignored");
        assert!(w.go_to(9));
        assert_eq!(w.focused(), None);
        assert_eq!(w.describe(), "[1] 2 / [3] / *");
    }

    #[test]
    fn the_wide_view_scrolls_only_as_far_as_needed() {
        // Three half-width columns: 0..0.5, 0.5..1, 1..1.5.
        assert_eq!(
            scroll_to_show(0.0, 0.5, 0.5, 1.5, false),
            0.0,
            "already shown"
        );
        assert_eq!(scroll_to_show(0.0, 1.0, 0.5, 1.5, false), 0.5);
        assert_eq!(scroll_to_show(0.5, 0.0, 0.5, 1.5, false), 0.0);
        assert_eq!(scroll_to_show(0.5, 0.5, 0.5, 1.5, false), 0.5, "stays put");
    }

    #[test]
    fn centring_keeps_the_focused_column_mid_view_within_the_strip() {
        assert_eq!(scroll_to_show(0.0, 0.5, 0.5, 1.5, true), 0.25);
        assert_eq!(
            scroll_to_show(0.0, 0.0, 0.5, 1.5, true),
            0.0,
            "clamped left"
        );
        assert_eq!(
            scroll_to_show(0.0, 1.0, 0.5, 1.5, true),
            0.5,
            "clamped right"
        );
        assert_eq!(
            scroll_to_show(0.3, 0.0, 0.5, 0.5, true),
            0.0,
            "nothing to scroll"
        );
    }

    #[test]
    fn columns_tile_left_to_right_and_follow_the_focus() {
        let mut w = with(&[1, 2, 3]);
        let (cols, scroll) = w.columns(false);
        assert_eq!(
            cols,
            vec![
                Tile::column(1, 0.0, 0.5),
                Tile::column(2, 0.5, 0.5),
                Tile::column(3, 1.0, 0.5)
            ]
        );
        assert_eq!(scroll, 0.5, "the new window is in view");
        w.focus(2);
        assert_eq!(w.columns(false).1, 0.5, "2 was visible already");
        w.focus(1);
        assert_eq!(w.columns(false).1, 0.0);
    }

    const C: f32 = 0.03;

    #[test]
    fn the_minimaps_strips_skip_the_empty_workspace_and_follow_the_view() {
        let mut w = with(&[1, 2, 3, 4]);
        w.move_focused(1, open);
        assert_eq!(
            w.strips(false),
            Some((vec![vec![0.5; 3], vec![0.5]], (1, 0), 0.0))
        );
        w.step_row(-1);
        w.step_width(3, true);
        w.step_width(3, true);
        assert_eq!(
            w.strips(false),
            Some((vec![vec![0.5, 0.5, 0.75], vec![0.5]], (0, 2), 0.75)),
            "where the view will be, before `columns` moves it"
        );
        w.focus(2);
        assert_eq!(w.strips(true).map(|s| (s.1, s.2)), Some(((0, 1), 0.25)));
        w.go_to(9);
        assert_eq!(w.strips(false), None);
    }

    #[test]
    fn a_swipe_moves_at_least_one_column_its_way() {
        // Four half-width columns; the view can scroll 0..1.
        let mut w = with(&[1, 2, 3, 4]);
        w.focus(1);
        assert_eq!(w.columns(false).1, 0.0);
        assert_eq!(w.clamp_scroll(1.5), 1.0);
        assert_eq!(w.clamp_scroll(-0.2), 0.0);
        assert_eq!(w.settle_swipe(0.02, 0.02, 0.0, C, false), None, "too short");
        assert_eq!(w.focused(), Some(1));
        assert_eq!(w.settle_swipe(0.05, 0.05, 0.0, C, false), Some(2));
        assert_eq!(w.columns(false).1, 0.5, "on 2's left edge");
        assert_eq!(w.settle_swipe(1.04, 0.54, 0.0, C, false), Some(3));
        assert_eq!(w.columns(false).1, 1.0);
        assert_eq!(w.settle_swipe(1.05, 0.05, 0.0, C, false), Some(4));
        assert_eq!(w.columns(false).1, 1.0, "clamped to the row's end");
        assert_eq!(w.settle_swipe(0.96, -0.04, 0.0, C, false), Some(3));
        assert_eq!(w.settle_swipe(0.0, -1.0, 0.0, C, false), Some(1));
        assert_eq!(
            w.settle_swipe(-0.05, -0.05, 0.0, C, false),
            None,
            "at the start"
        );
    }

    #[test]
    fn a_flick_moves_a_column_however_short_and_its_own_way() {
        let mut w = with(&[1, 2, 3, 4]);
        w.focus(2);
        w.columns(false);
        assert_eq!(
            w.settle_swipe(0.51, 0.01, 2.0, C, false),
            Some(3),
            "short but fast"
        );
        assert_eq!(
            w.settle_swipe(0.9, -0.1, -2.0, C, false),
            Some(2),
            "its own way"
        );
        assert_eq!(
            w.settle_swipe(0.9, 0.4, -2.0, C, false),
            None,
            "thrown back to where it began"
        );
        assert_eq!(w.focused(), Some(2));
        assert_eq!(
            w.settle_swipe(0.5, 0.01, 0.5, C, false),
            None,
            "short and slow"
        );
    }

    #[test]
    fn a_harder_flick_throws_the_view_further() {
        let mut w = with(&[1, 2, 3, 4, 5, 6]);
        w.focus(1);
        w.columns(false);
        assert_eq!(w.settle_swipe(0.3, 0.3, 2.0, C, false), Some(2));
        w.focus(1);
        assert_eq!(w.settle_swipe(0.3, 0.3, 5.0, C, false), Some(3));
        w.focus(1);
        assert_eq!(w.settle_swipe(0.3, 0.3, 12.0, C, false), Some(4));
    }

    #[test]
    fn a_swipe_between_workspaces_goes_by_flick_then_distance_then_nearness() {
        assert!(row_swipe_leaves(-0.1, -0.1, -2.0, C), "flicked on");
        assert!(!row_swipe_leaves(-0.6, -0.6, 2.0, C), "flicked back");
        assert!(row_swipe_leaves(-0.1, -0.1, 0.0, C), "past the threshold");
        assert!(!row_swipe_leaves(-0.02, -0.02, 0.0, C), "too short");
        assert!(!row_swipe_leaves(0.3, -0.1, 0.0, C), "dragged back");
        assert!(row_swipe_leaves(0.7, 0.0, 0.0, C), "caught nearly there");
        assert!(!row_swipe_leaves(0.3, 0.0, 0.0, C), "caught nearly home");
    }

    #[test]
    fn another_rows_columns_are_as_it_would_show_them() {
        let mut w = with(&[1, 2, 3, 4]);
        w.step_row(1);
        w.focus(9);
        assert_eq!(w.neighbour(-1), Some(0));
        assert_eq!(w.neighbour(-2), None);
        let (cols, scroll) = w.columns_of(0, false);
        assert_eq!(cols.len(), 4);
        assert_eq!(scroll, 1.0, "scrolled to its focused column");
        w.step_row(-1);
        assert_eq!(w.columns(false), (cols, scroll));
    }

    #[test]
    fn past_the_row_ends_the_view_gives_less_and_less() {
        let w = with(&[1, 2, 3, 4]);
        assert!((w.swipe_by(0.5, 0.3) - 0.8).abs() < 1e-6, "inside: 1:1");
        let a = w.swipe_by(1.0, 0.05);
        let b = w.swipe_by(a, 0.05);
        let c = w.swipe_by(b, 1.0);
        assert!(a > 1.0 && b - a < a - 1.0, "{a} {b}");
        assert!(c < 1.0 + OVERSHOOT, "{c}");
        assert_eq!(w.swipe_by(c, -0.01), c - 0.01, "back in: 1:1");
        let d = w.swipe_by(0.95, 0.1);
        assert!(d > 1.0 && d < 1.05, "crosses the end: {d}");
        assert!(w.swipe_by(0.0, -1.0) > -OVERSHOOT, "the start too");
        let one = w.swipe_by(1.0, 0.2);
        let split = w.swipe_by(w.swipe_by(1.0, 0.1), 0.1);
        assert!((one - split).abs() < 1e-5, "same however it's sliced");
    }

    #[test]
    fn a_centred_swipe_settles_with_the_column_mid_view() {
        let mut w = with(&[1, 2, 3]);
        assert_eq!(w.settle_swipe(0.5, -0.1, 0.0, C, true), Some(2));
        assert_eq!(w.columns(true).1, 0.25);
        assert_eq!(w.settle_swipe(-0.2, -0.4, 0.0, C, true), Some(1));
        assert_eq!(w.columns(true).1, 0.0);
    }

    #[test]
    fn a_swipe_over_an_empty_row_settles_nowhere() {
        let mut w = Workspaces::new();
        assert_eq!(w.swipe_by(0.0, 0.5), 0.0 + stretch(0.5));
        assert_eq!(w.settle_swipe(0.0, 0.5, 3.0, C, false), None);
    }

    #[test]
    fn column_width_cycles_through_the_presets_and_dies_with_the_window() {
        let mut w = with(&[1]);
        assert_eq!(w.width(1), 0.5);
        w.cycle_width(1);
        assert_eq!(w.width(1), 2.0 / 3.0);
        w.cycle_width(1);
        w.cycle_width(1);
        assert_eq!(w.width(1), 1.0 / 3.0);
        w.remove(1);
        assert_eq!(w.width(1), 0.5);
        assert_eq!(Workspaces::new().columns(false), (vec![], 0.0));
    }

    #[test]
    fn column_width_steps_through_quarters_and_thirds_and_wraps() {
        let mut w = with(&[1]);
        w.step_width(1, true);
        assert_eq!(w.width(1), 2.0 / 3.0);
        w.step_width(1, true);
        assert_eq!(w.width(1), 0.75);
        w.step_width(1, true);
        assert_eq!(w.width(1), 1.0);
        w.step_width(1, true);
        assert_eq!(w.width(1), 0.25, "past the widest is the narrowest");
        w.step_width(1, false);
        assert_eq!(w.width(1), 1.0, "and back");
        w.step_width(1, true);
        w.cycle_width(1);
        assert_eq!(w.width(1), 1.0 / 3.0, "cycling leaves an off-preset width");
    }

    #[test]
    fn maximize_toggles_between_the_whole_width_and_the_one_before() {
        let mut w = with(&[1]);
        w.step_width(1, false);
        assert_eq!(w.width(1), 1.0 / 3.0);
        w.toggle_maximize_width(1);
        assert_eq!(w.width(1), 1.0);
        w.toggle_maximize_width(1);
        assert_eq!(w.width(1), 1.0 / 3.0, "back to the width it had");
        w.cycle_width(1);
        w.cycle_width(1);
        w.cycle_width(1);
        assert_eq!(w.width(1), 1.0, "widened by hand");
        w.toggle_maximize_width(1);
        assert_eq!(w.width(1), 0.5, "nothing remembered: the default");
    }

    #[test]
    fn focus_switches_to_the_windows_row() {
        let mut w = with(&[1, 2]);
        w.move_focused(1, open);
        w.focus(1);
        assert_eq!(w.focused(), Some(1));
        assert_eq!(w.deck(), (vec![1], 0));
    }

    #[test]
    fn windows_lists_the_front_one_first() {
        let mut w = with(&[1, 2, 3]);
        w.move_focused(1, open);
        w.step_row(-1);
        w.focus(1);
        w.step_row(1);
        assert_eq!(w.windows(), vec![3, 1, 2]);
        assert_eq!(w.before(2), Some(1));
        assert_eq!(w.before(1), None);
    }

    /// The current row: columns apart by a space, a stack's windows by `/`
    /// top to bottom, the focused window bracketed.
    fn stacks(w: &Workspaces) -> String {
        let row = w.row();
        let column = |span: Range<usize>| {
            let name = |i: usize| match i == row.focus {
                true => format!("[{}]", row.windows[i]),
                false => row.windows[i].to_string(),
            };
            span.map(name).collect::<Vec<_>>().join("/")
        };
        let columns: Vec<String> = w.spans(w.current).into_iter().map(column).collect();
        columns.join(" ")
    }

    /// 1, 2 and 3 stacked in one column with 4 beside it, the focus on 1.
    fn stacked() -> Workspaces {
        let mut w = with(&[1, 2, 3, 4]);
        w.focus(1);
        w.consume();
        w.consume();
        assert_eq!(stacks(&w), "[1]/2/3 4");
        w
    }

    #[test]
    fn windows_put_in_another_order_keep_their_stacks_and_the_focus() {
        let mut w = stacked();
        w.focus(2);
        w.order(0, &[4, 1, 2, 3]);
        assert_eq!(stacks(&w), "4 1/[2]/3");
        w.order(0, &[1, 2, 3, 9, 4]);
        assert_eq!(stacks(&w), "1/[2]/3 4", "9 is not there");
    }

    #[test]
    fn a_window_that_another_order_leaves_out_stays_beside_the_one_it_is_right_of() {
        let mut w = with(&[8, 1, 9, 2, 3]);
        assert!(w.stack_under(3, 2));
        assert_eq!(stacks(&w), "8 1 9 2/[3]");
        w.order(0, &[2, 3, 1]);
        assert_eq!(stacks(&w), "8 2/[3] 1 9");
    }

    #[test]
    fn consuming_puts_the_window_on_the_right_under_the_focused_column() {
        let mut w = with(&[1, 2, 3]);
        w.focus(1);
        assert_eq!(w.consume(), Some(2));
        assert_eq!(stacks(&w), "[1]/2 3", "the focus stays");
        assert_eq!(w.consume(), Some(3), "at the bottom");
        assert_eq!(stacks(&w), "[1]/2/3");
        assert_eq!(w.consume(), None, "nothing to the right");
        assert_eq!(layout(&w), [vec![1, 2, 3], vec![]], "the row's order holds");
        assert_eq!(w.stack(1), (0, 3));
        assert_eq!(w.stack(3), (2, 3));
        assert_eq!(w.column_of(2), [1, 2, 3]);
    }

    #[test]
    fn consuming_takes_only_the_first_window_of_a_stack() {
        let mut w = with(&[1, 2, 3]);
        w.focus(2);
        w.consume();
        w.focus(1);
        assert_eq!(stacks(&w), "[1] 2/3");
        assert_eq!(w.consume(), Some(2));
        assert_eq!(stacks(&w), "[1]/2 3", "3 is a column of its own");
        assert_eq!(w.stack(3), (0, 1));
    }

    #[test]
    fn consuming_from_the_middle_of_a_stack_adds_to_its_bottom() {
        let mut w = with(&[1, 2, 3, 4]);
        w.focus(1);
        w.consume();
        w.step_in_column(1);
        assert_eq!(stacks(&w), "1/[2] 3 4");
        assert_eq!(w.consume(), Some(3));
        assert_eq!(stacks(&w), "1/[2]/3 4");
    }

    #[test]
    fn a_consumed_window_takes_the_column_s_width() {
        let mut w = with(&[1, 2]);
        w.cycle_width(2);
        w.focus(1);
        w.cycle_width(1);
        w.cycle_width(1);
        assert_eq!((w.width(1), w.width(2)), (1.0, 2.0 / 3.0));
        w.consume();
        assert_eq!(w.width(2), 1.0);
    }

    #[test]
    fn nothing_is_consumed_or_expelled_on_the_empty_workspace() {
        let mut w = Workspaces::new();
        assert_eq!(w.consume(), None);
        assert!(!w.expel());
        assert_eq!(w.step_in_column(1), None);
        assert!(!w.move_focused_in_column(1));
    }

    #[test]
    fn expelling_makes_the_focused_window_the_column_to_the_right() {
        let mut w = stacked();
        assert!(w.expel());
        assert_eq!(stacks(&w), "2/3 [1] 4", "the one under it leads the column");
        assert!(!w.expel(), "alone in its column");
        w.step_in_row(-1);
        w.step_in_column(1);
        assert_eq!(stacks(&w), "2/[3] 1 4");
        assert!(w.expel());
        assert_eq!(stacks(&w), "2 [3] 1 4");
        assert_eq!(layout(&w), [vec![2, 3, 1, 4], vec![]]);
    }

    #[test]
    fn expelling_from_the_middle_keeps_the_rest_stacked() {
        let mut w = stacked();
        w.step_in_column(1);
        assert!(w.expel());
        assert_eq!(stacks(&w), "1/3 [2] 4");
        assert_eq!(w.width(2), w.width(1), "at the column's width");
    }

    #[test]
    fn consuming_what_was_expelled_puts_it_back_at_the_bottom() {
        let mut w = stacked();
        w.expel();
        w.step_in_row(-1);
        assert_eq!(stacks(&w), "[2]/3 1 4");
        w.consume();
        assert_eq!(stacks(&w), "[2]/3/1 4");
    }

    #[test]
    fn the_focus_steps_within_a_stack_and_stops_at_its_ends() {
        let mut w = stacked();
        assert_eq!(w.step_in_column(-1), None, "at the top");
        assert_eq!(w.step_in_column(1), Some(2));
        assert_eq!(w.step_in_column(1), Some(3));
        assert_eq!(w.step_in_column(1), None, "at the bottom");
        assert_eq!(stacks(&w), "1/2/[3] 4");
        assert_eq!(w.step_in_column(-1), Some(2));
        w.step_in_row(1);
        assert_eq!(w.step_in_column(1), None, "a column of one");
        assert_eq!(w.step_in_column(-1), None);
    }

    #[test]
    fn stepping_along_the_row_goes_by_column_and_each_keeps_its_window() {
        let mut w = stacked();
        w.step_in_column(1);
        assert_eq!(w.step_in_row(1), Some(4), "past the rest of the stack");
        assert_eq!(w.step_in_row(1), None, "the row's end");
        assert_eq!(w.step_in_row(-1), Some(2), "where the focus left it");
        assert_eq!(stacks(&w), "1/[2]/3 4");
        assert_eq!(w.step_in_row(-1), None);
    }

    #[test]
    fn a_column_keeps_its_window_when_the_focus_is_taken_elsewhere() {
        let mut w = stacked();
        w.step_in_column(2);
        w.focus(4);
        assert_eq!(w.step_in_row(-1), Some(3));
        w.focus(1);
        w.step_in_row(1);
        assert_eq!(w.step_in_row(-1), Some(1));
        // A window that opens takes the focus from the stack too.
        w.step_in_column(1);
        w.focus(5);
        assert_eq!(stacks(&w), "1/2/3 [5] 4");
        assert_eq!(w.step_in_row(-1), Some(2));
    }

    #[test]
    fn a_column_whose_kept_window_went_comes_back_to_its_top() {
        let mut w = stacked();
        w.step_in_column(1);
        w.step_in_row(1);
        w.remove(2);
        assert_eq!(w.step_in_row(-1), Some(1));
        assert_eq!(stacks(&w), "[1]/3 4");
    }

    #[test]
    fn closing_in_a_stack_passes_the_focus_down_and_up_at_the_bottom() {
        let mut w = stacked();
        w.remove(1);
        assert_eq!(stacks(&w), "[2]/3 4", "down, and 2 leads the column");
        w.step_in_column(1);
        w.remove(3);
        assert_eq!(stacks(&w), "[2] 4", "up at the bottom");
        assert_eq!(w.stack(2), (0, 1));
    }

    #[test]
    fn closing_an_unfocused_window_of_a_stack_leaves_the_focus() {
        let mut w = stacked();
        w.step_in_column(2);
        w.remove(1);
        assert_eq!(stacks(&w), "2/[3] 4");
        w.remove(2);
        assert_eq!(stacks(&w), "[3] 4");
        let mut w = stacked();
        w.step_in_row(1);
        w.remove(3);
        assert_eq!(stacks(&w), "1/2 [4]");
    }

    #[test]
    fn closing_a_lone_column_beside_a_stack_passes_the_focus_as_before() {
        let mut w = stacked();
        w.step_in_row(1);
        w.remove(4);
        assert_eq!(stacks(&w), "1/2/[3]", "left at the row's end");
    }

    #[test]
    fn a_new_window_opens_as_a_column_right_of_the_focused_stack() {
        let mut w = stacked();
        w.focus(5);
        assert_eq!(stacks(&w), "1/2/3 [5] 4");
        let mut w = stacked();
        w.open(6, beside(3), Side::Left, true);
        assert_eq!(stacks(&w), "[6] 1/2/3 4", "left of the whole column");
        w.open(7, beside(1), Side::Right, false);
        assert_eq!(stacks(&w), "[6] 1/2/3 7 4", "right of it");
        w.remove(2);
        w.open(8, beside(2), Side::Right, false);
        assert_eq!(stacks(&w), "[6] 1/3 8 7 4", "a stack stays whole");
    }

    #[test]
    fn the_windows_of_a_stack_share_its_column_s_place_and_split_its_height() {
        let mut w = stacked();
        let (cols, scroll) = w.columns(false);
        let third = 1.0 / 3.0;
        let tile = |id, place: f32| Tile {
            id,
            left: 0.0,
            width: 0.5,
            top: place * third,
            height: third,
        };
        assert_eq!(
            cols,
            vec![
                tile(1, 0.0),
                tile(2, 1.0),
                tile(3, 2.0),
                Tile::column(4, 0.5, 0.5)
            ]
        );
        assert_eq!(scroll, 0.0, "two columns fit the view");
    }

    #[test]
    fn a_stack_counts_once_in_the_row_s_width_and_on_the_minimap() {
        let mut w = stacked();
        w.focus(5);
        w.focus(6);
        assert_eq!(stacks(&w), "1/2/3 5 [6] 4");
        assert_eq!(w.clamp_scroll(9.0), 1.0, "four half-width columns");
        let (rows, focus, _) = w.strips(false).unwrap();
        assert_eq!(rows, [vec![0.5; 4]]);
        assert_eq!(focus, (0, 2));
        w.focus(2);
        assert_eq!(w.strips(false).unwrap().1, (0, 0));
    }

    #[test]
    fn width_actions_act_on_the_whole_column() {
        let mut w = stacked();
        w.step_in_column(1);
        w.cycle_width(2);
        assert_eq!([w.width(1), w.width(2), w.width(3)], [2.0 / 3.0; 3]);
        assert_eq!(w.width(4), 0.5);
        w.step_width(2, false);
        assert_eq!([w.width(1), w.width(3)], [0.5; 2]);
        w.toggle_maximize_width(2);
        assert_eq!([w.width(1), w.width(2), w.width(3)], [1.0; 3]);
        w.toggle_maximize_width(2);
        assert_eq!([w.width(1), w.width(2), w.width(3)], [0.5; 3]);
        w.columns(false);
        let (cols, _) = w.columns(false);
        assert_eq!(cols[3].left, 0.5, "one column's width before 4");
    }

    #[test]
    fn moving_along_the_row_swaps_whole_columns() {
        let mut w = stacked();
        w.step_in_column(1);
        assert!(w.move_focused_in_row(1).is_some());
        assert_eq!(stacks(&w), "4 1/[2]/3");
        assert!(w.move_focused_in_row(1).is_none(), "the row's end");
        assert!(w.move_focused_in_row(-1).is_some());
        assert_eq!(stacks(&w), "1/[2]/3 4");
        w.step_in_row(1);
        assert!(
            w.move_focused_in_row(-1).is_some(),
            "a column of one past a stack"
        );
        assert_eq!(stacks(&w), "[4] 1/2/3");
        assert!(w.move_focused_in_row(-1).is_none());
    }

    #[test]
    fn moving_within_a_stack_swaps_with_the_neighbour_and_stops_at_its_ends() {
        let mut w = stacked();
        assert!(!w.move_focused_in_column(-1), "at the top");
        assert!(w.move_focused_in_column(1));
        assert_eq!(stacks(&w), "2/[1]/3 4", "2 leads the column now");
        assert!(w.move_focused_in_column(1));
        assert_eq!(stacks(&w), "2/3/[1] 4");
        assert!(!w.move_focused_in_column(1), "at the bottom");
        assert!(w.move_focused_in_column(-1));
        assert!(w.move_focused_in_column(-1));
        assert_eq!(stacks(&w), "[1]/2/3 4");
        w.step_in_row(1);
        assert!(!w.move_focused_in_column(1), "a column of one");
    }

    #[test]
    fn carrying_to_another_workspace_takes_only_the_window_as_its_own_column() {
        let mut w = stacked();
        w.step_in_column(1);
        assert!(w.move_focused(1, open));
        assert_eq!(layout(&w), [vec![1, 3, 4], vec![2], vec![]]);
        assert_eq!(stacks(&w), "[2]");
        w.step_row(-1);
        assert_eq!(stacks(&w), "1/[3] 4", "the rest stay stacked");
        // Onto a workspace with a stack: beside it, not into it.
        w.step_in_row(1);
        w.step_row(1);
        w.focus(5);
        w.step_in_row(-1);
        w.consume();
        assert_eq!(stacks(&w), "[2]/5");
        w.step_row(-1);
        assert!(w.move_focused(1, open));
        assert_eq!(stacks(&w), "2/5 [4]");
        assert_eq!(w.stack(4), (0, 1));
    }

    #[test]
    fn carrying_the_first_of_a_stack_leaves_the_next_to_lead_it() {
        let mut w = stacked();
        assert!(w.move_focused(1, open));
        w.step_row(-1);
        assert_eq!(stacks(&w), "[2]/3 4");
        assert!(w.move_aside(2, 1));
        assert_eq!(layout(&w), [vec![3, 4], vec![1, 2], vec![]]);
        assert_eq!(stacks(&w), "[3] 4");
        w.step_row(1);
        assert_eq!(stacks(&w), "[1] 2", "aside lands as a column too");
    }

    #[test]
    fn slotting_takes_a_window_out_of_its_stack_and_never_into_one() {
        let mut w = stacked();
        w.slot(2, 0);
        assert_eq!(stacks(&w), "2 [1]/3 4");
        w.slot(4, 2);
        assert_eq!(stacks(&w), "2 [1]/3 4", "past the stack that place is in");
        w.slot(2, 9);
        assert_eq!(stacks(&w), "[1]/3 4 2");
        w.slot(1, 1);
        assert_eq!(stacks(&w), "3 [1] 4 2", "the focus stays with its window");
    }

    #[test]
    fn a_swipe_settles_on_a_column_and_the_window_it_kept() {
        let mut w = stacked();
        w.focus(5);
        w.focus(6);
        w.focus(2);
        w.step_in_row(1);
        w.columns(false);
        assert_eq!(stacks(&w), "1/2/3 [5] 6 4");
        // A flick left from 5 lands on the stack, on the window it kept.
        assert_eq!(w.settle_swipe(0.0, -0.3, -2.0, 0.2, false), Some(2));
        assert_eq!(stacks(&w), "1/[2]/3 5 6 4");
        // And one right from the stack goes a column on, not down the stack.
        assert_eq!(w.settle_swipe(0.4, 0.4, 0.0, 0.2, false), Some(5));
    }

    #[test]
    fn the_switcher_s_view_and_decks_see_a_stack_as_windows_in_a_row() {
        let mut w = stacked();
        w.step_in_column(1);
        assert_eq!(w.deck(), (vec![4, 3, 2, 1], 2));
        w.set_view(0, &[0, 0]);
        assert_eq!(stacks(&w), "1/2/3 [4]");
        assert_eq!(w.step_in_row(-1), Some(2), "the stack kept its window");
    }

    #[test]
    fn the_minimap_is_told_how_many_windows_each_column_stacks() {
        let mut w = stacked();
        w.step_in_column(2);
        assert!(w.move_focused(1, open));
        assert_eq!(stacks(&w), "[3]");
        assert_eq!(w.stacks(), (vec![vec![2, 1], vec![1]], 0));
        w.step_row(-1);
        assert_eq!(stacks(&w), "1/[2] 4");
        assert_eq!(w.stacks(), (vec![vec![2, 1], vec![1]], 1));
        assert_eq!(Workspaces::new().stacks(), (vec![], 0));
    }

    #[test]
    fn a_narrow_output_steps_through_a_stack_s_windows_one_at_a_time() {
        let mut w = stacked();
        assert_eq!(w.step_window(1), Some(2));
        assert_eq!(w.step_window(1), Some(3));
        assert_eq!(w.step_window(1), Some(4));
        assert_eq!(w.step_window(1), None, "the row's end");
        assert_eq!(w.step_window(-3), Some(1));
        assert_eq!(w.step_window(-1), None);
        assert_eq!(stacks(&w), "[1]/2/3 4", "the stacks are as they were");
    }

    #[test]
    fn a_narrow_output_moves_one_window_and_the_stacks_keep_their_shape() {
        let mut w = stacked();
        w.cycle_width(4);
        w.step_window(2);
        assert!(w.move_focused_window(1).is_some());
        assert_eq!(stacks(&w), "1/2/4 [3]", "past the stack's end, out of it");
        assert_eq!(layout(&w), [vec![1, 2, 4, 3], vec![]]);
        assert_eq!(
            (w.width(4), w.width(3)),
            (0.5, 2.0 / 3.0),
            "widths stay put"
        );
        assert!(w.move_focused_window(1).is_none(), "the row's end");
        assert!(w.move_focused_window(-1).is_some());
        assert!(w.move_focused_window(-1).is_some());
        assert!(w.move_focused_window(-1).is_some());
        assert_eq!(stacks(&w), "[3]/1/2 4", "to the top of the stack");
        assert!(w.move_focused_window(-1).is_none());
        assert_eq!(w.stack(3), (0, 3));
    }

    #[test]
    fn without_columns_the_minimap_shows_every_window_as_a_screen() {
        let mut w = stacked();
        w.step_in_column(2);
        w.move_focused(1, open);
        w.step_row(-1);
        assert_eq!(stacks(&w), "1/[2] 4");
        assert_eq!(
            w.screens(),
            Some((vec![vec![1.0; 3], vec![1.0]], (0, 1), 1.0)),
            "a stack's windows side by side"
        );
        w.step_row(2);
        assert_eq!(w.screens(), None, "the empty workspace");
    }

    #[test]
    fn a_window_is_stacked_under_another_from_anywhere_in_the_row() {
        let mut w = with(&[1, 2, 3, 4]);
        w.cycle_width(1);
        assert!(w.stack_under(4, 1));
        assert_eq!(stacks(&w), "1/[4] 2 3", "the focus stays with its window");
        assert_eq!(w.width(4), 2.0 / 3.0, "at the column's width");
        assert!(!w.stack_under(4, 1), "there already");
        assert!(w.stack_under(3, 1));
        assert_eq!(
            stacks(&w),
            "1/3/[4] 2",
            "what was under it is under the new one"
        );
        assert!(w.stack_under(1, 2));
        assert_eq!(
            stacks(&w),
            "3/[4] 2/1",
            "the next one leads the column it left"
        );
        assert!(!w.stack_under(2, 2));
        assert!(!w.stack_under(2, 9));
        w.move_focused(1, open);
        assert!(!w.stack_under(4, 3), "not across workspaces");
    }

    #[test]
    fn a_window_that_takes_another_s_place_has_its_stack_its_width_and_its_focus() {
        let mut w = stacked();
        w.cycle_width(1);
        w.take_over(9, 1);
        assert_eq!(stacks(&w), "[9]/2/3 4");
        assert_eq!(w.width(9), 2.0 / 3.0);
        w.take_over(8, 3);
        assert_eq!(stacks(&w), "[9]/2/8 4", "under the others");
        assert!(!w.is_there(Place::Window(3)));
        assert!(!w.recent().contains(&1));
    }

    #[test]
    fn a_window_that_takes_a_place_leaves_the_one_it_had() {
        let mut w = and_seven_below(&[1, 2, 3]);
        w.take_over(1, 7);
        assert_eq!(layout(&w), [vec![2, 3], vec![1], vec![]]);
        w.take_over(3, 2);
        assert_eq!(layout(&w), [vec![3], vec![1], vec![]]);
        w.take_over(1, 3);
        assert_eq!(layout(&w), [vec![1], vec![]]);
    }

    #[test]
    fn a_window_taken_out_of_its_stack_is_the_column_to_the_right() {
        let mut w = stacked();
        w.step_in_column(2);
        assert!(!w.unstack(1), "at the top of its column, under nothing");
        assert!(w.unstack(2));
        assert_eq!(stacks(&w), "1/[3] 2 4", "the focus stays with its window");
        assert!(w.unstack(3));
        assert_eq!(stacks(&w), "1 [3] 2 4");
        assert!(!w.unstack(3), "alone in its column");
        assert!(!w.unstack(9));
    }
}
