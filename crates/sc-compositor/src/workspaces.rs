//! Workspaces: rows of windows in spatial order, stacked vertically. Nothing
//! reorders a row but opening, closing or moving a window, and nothing the
//! rows but moving one. There is always exactly one empty unlocked row, at
//! the end; an unlocked row emptied elsewhere is removed, a locked one stays.

use crate::ui_state::ToplevelId;
use sc_layout::Side;
use std::collections::HashMap;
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

/// A workspace for as long as it is there; its number changes as others
/// come and go.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RowId(pub u64);

#[derive(Clone, Debug)]
struct Row {
    id: RowId,
    /// Left to right.
    windows: Vec<ToplevelId>,
    focus: usize,
    /// Left edge of the wide view over this row's columns, in area widths.
    scroll: f32,
    /// Empty when it has none; goes with the row.
    name: String,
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
            locked: false,
        }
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
    /// Every window, the most recently used first.
    recent: Vec<ToplevelId>,
    /// A locked workspace was locked, unlocked, renamed or moved since
    /// [`Self::take_locks_changed`].
    locks_changed: bool,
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
            recent: Vec::new(),
            locks_changed: false,
        }
    }

    /// Locked empty workspaces called `names`, top to bottom, then the
    /// empty last one; the view on the first.
    pub fn with_locked(names: &[String]) -> Self {
        let mut w = Self::new();
        let locked = names.iter().map(|name| Row {
            name: name.trim().to_string(),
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
        self.locks_changed = true;
        self.normalize();
        locked
    }

    /// Whether each workspace is locked.
    pub fn locks(&self) -> Vec<bool> {
        self.rows.iter().map(|r| r.locked).collect()
    }

    /// The locked workspaces' names, top to bottom; empty when unnamed.
    pub fn locked_names(&self) -> Vec<String> {
        let locked = self.rows.iter().filter(|r| r.locked);
        locked.map(|r| r.name.clone()).collect()
    }

    /// The workspace in view, for a session started on it to take, while it
    /// is empty: one with windows keeps them, and the session gets its own.
    pub fn empty_in_view(&self) -> Option<RowId> {
        let row = self.row();
        row.windows.is_empty().then_some(row.id)
    }

    /// Where workspace `id` is, while it is there and empty.
    pub fn empty_at(&self, id: RowId) -> Option<usize> {
        let row = self.index_of(id)?;
        self.rows[row].windows.is_empty().then_some(row)
    }

    /// To the workspace for session `name`'s first window, always an empty
    /// one: `home`, where it was started ([`Self::empty_in_view`]), else
    /// the locked one called `name`, as one comes back on start, else the
    /// last. An unnamed one takes the name.
    pub fn go_to_session(&mut self, name: &str, home: Option<RowId>) {
        let name = name.trim();
        let home = home.and_then(|id| self.empty_at(id));
        let locked = || {
            let named = |r: &Row| r.locked && r.windows.is_empty() && r.name == name;
            self.rows
                .iter()
                .position(named)
                .filter(|_| !name.is_empty())
        };
        let last = self.rows.len() - 1;
        let row = home.or_else(locked).unwrap_or(last);
        self.go_to(row);
        if row == last || self.rows[row].name.is_empty() {
            self.rename_at(row, name);
        }
    }

    pub fn take_locks_changed(&mut self) -> bool {
        std::mem::take(&mut self.locks_changed)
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
        self.widths.insert(id, self.next_width(id));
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
        self.widths.insert(id, next.copied().unwrap_or(wrapped));
    }

    /// To the whole area, and back to the width it had.
    pub fn toggle_maximize_width(&mut self, id: ToplevelId) {
        let cur = self.width(id);
        if (cur - 1.0).abs() < WIDTH_EPS {
            let back = self.unmaximized.remove(&id).unwrap_or(DEFAULT_WIDTH);
            self.widths.insert(id, back);
        } else {
            self.unmaximized.insert(id, cur);
            self.widths.insert(id, 1.0);
        }
    }

    /// Moves the window to column `at` of its row, as far as the row goes.
    /// The focus stays on the window that had it.
    pub fn slot(&mut self, id: ToplevelId, at: usize) {
        let Some((r, i)) = self.find(id) else {
            return;
        };
        let row = &mut self.rows[r];
        let focused = row.windows[row.focus];
        row.windows.remove(i);
        row.windows.insert(at.min(row.windows.len()), id);
        row.focus = row.windows.iter().position(|&w| w == focused).unwrap_or(0);
    }

    /// The current row's columns as `(window, left, width)` in area widths
    /// from the row's start, and the view's left edge after moving it to
    /// show the focused one.
    pub fn columns(&mut self, center: bool) -> (Vec<(ToplevelId, f32, f32)>, f32) {
        let (cols, scroll) = self.columns_of(self.current, center);
        self.rows[self.current].scroll = scroll;
        (cols, scroll)
    }

    /// [`Self::columns`] for any row, as it would show once current.
    pub fn columns_of(&self, row: usize, center: bool) -> (Vec<(ToplevelId, f32, f32)>, f32) {
        let row = &self.rows[row];
        let mut left = 0.0;
        let mut cols = Vec::new();
        for &id in &row.windows {
            let w = self.width(id);
            cols.push((id, left, w));
            left += w;
        }
        let scroll = match cols.get(row.focus) {
            Some(&(_, l, w)) => scroll_to_show(row.scroll, l, w, left, center),
            None => 0.0,
        };
        (cols, scroll)
    }

    /// The row `dy` workspaces down from the current one, if there is one.
    pub fn neighbour(&self, dy: i32) -> Option<usize> {
        self.step_from_current(dy)
    }

    /// The view's left edge that shows each column of the current row.
    fn anchors(&self, center: bool) -> Vec<f32> {
        let mut left = 0.0;
        self.row()
            .windows
            .iter()
            .map(|&id| {
                let w = self.width(id);
                let anchor = if center { left + w / 2.0 - 0.5 } else { left };
                left += w;
                anchor
            })
            .collect()
    }

    /// How far right the current row's view can scroll, in area widths.
    fn max_scroll(&self) -> f32 {
        let total: f32 = self.row().windows.iter().map(|&id| self.width(id)).sum();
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
        let focus = self.row().focus;
        let thrown = scroll + velocity * THROW;
        let ahead = |i: &usize| if way > 0.0 { *i > focus } else { *i < focus };
        let i = (0..anchors.len()).filter(ahead).min_by(|&a, &b| {
            (anchors[a] - thrown)
                .abs()
                .total_cmp(&(anchors[b] - thrown).abs())
        })?;
        let settled = self.clamp_scroll(anchors[i]);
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

    /// Directly on `side` of the row's focused window, taking the focus.
    fn put(&mut self, r: usize, id: ToplevelId, side: Side) {
        let row = &mut self.rows[r];
        let at = match side {
            _ if row.windows.is_empty() => 0,
            Side::Left => row.focus,
            Side::Right => row.focus + 1,
        };
        row.windows.insert(at, id);
        row.focus = at;
    }

    /// The focus of a window taken passes right, or left at the row's end.
    fn take(&mut self, r: usize, i: usize) {
        let row = &mut self.rows[r];
        row.windows.remove(i);
        if i < row.focus || row.focus == row.windows.len() {
            row.focus = row.focus.saturating_sub(1);
        }
    }

    fn normalize(&mut self) {
        for r in (0..self.rows.len() - 1).rev() {
            if self.rows[r].windows.is_empty() && !self.rows[r].locked {
                self.rows.remove(r);
                if r < self.current {
                    self.current -= 1;
                }
            }
        }
        if self
            .rows
            .last()
            .is_some_and(|r| !r.windows.is_empty() || r.locked)
        {
            self.rows.push(Row::new());
        }
        self.forget_left_name();
    }

    /// The empty last workspace keeps a name only while you're on it.
    fn forget_left_name(&mut self) {
        let last = self.rows.len() - 1;
        if last != self.current && self.rows[last].windows.is_empty() {
            self.rows[last].name.clear();
        }
    }

    /// Names a workspace; empty takes the name away. The empty last one
    /// takes none while you're elsewhere.
    pub fn rename_at(&mut self, row: usize, name: &str) {
        if let Some(r) = self.rows.get_mut(row) {
            r.name = name.trim().to_string();
            self.locks_changed |= r.locked;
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

    /// Switches to the window's row. A new window opens directly after the
    /// focused one in the current row.
    pub fn focus(&mut self, id: ToplevelId) {
        self.open(id, None);
    }

    /// [`Self::focus`], but a new window opens left of `left_of` while that
    /// is still the focused window. Once the focus has moved on, the place
    /// its launch was shown no longer exists and it opens as any other.
    pub fn open(&mut self, id: ToplevelId, left_of: Option<ToplevelId>) {
        match self.find(id) {
            Some((r, i)) => {
                self.current = r;
                self.rows[r].focus = i;
                self.forget_left_name();
            }
            None => {
                let side = if left_of.is_some() && left_of == self.focused() {
                    Side::Left
                } else {
                    Side::Right
                };
                self.put(self.current, id, side);
                self.normalize();
            }
        }
    }

    /// A new window right of `origin`, in its row, while the view and every
    /// row's focus stay where they are. False if `origin` is in no row.
    pub fn open_after(&mut self, id: ToplevelId, origin: ToplevelId) -> bool {
        if self.find(id).is_some() {
            return false;
        }
        let Some((r, i)) = self.find(origin) else {
            return false;
        };
        let row = &mut self.rows[r];
        row.windows.insert(i + 1, id);
        if row.focus > i {
            row.focus += 1;
        }
        true
    }

    pub fn remove(&mut self, id: ToplevelId) {
        self.widths.remove(&id);
        self.unmaximized.remove(&id);
        self.recent.retain(|&w| w != id);
        if let Some((r, i)) = self.find(id) {
            self.take(r, i);
            self.normalize();
        }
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

    /// Like [`Self::step`], but stops at the row's ends.
    pub fn step_in_row(&mut self, dx: i32) -> Option<ToplevelId> {
        let row = &mut self.rows[self.current];
        let i = row.focus.checked_add_signed(dx as isize)?;
        let &id = row.windows.get(i)?;
        row.focus = i;
        Some(id)
    }

    /// Swaps the focused window with its neighbour `dx` along the row; the
    /// focus moves with it. False at the row's ends.
    pub fn move_focused_in_row(&mut self, dx: i32) -> bool {
        let row = &mut self.rows[self.current];
        let Some(i) = row.focus.checked_add_signed(dx.signum() as isize) else {
            return false;
        };
        if i >= row.windows.len() {
            return false;
        }
        row.windows.swap(row.focus, i);
        row.focus = i;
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
    /// down that `closed` does not hold shut, making one if there is none, and
    /// follows it. A row's only window takes the row's name to a new one.
    pub fn move_focused(&mut self, dy: i32, closed: impl Fn(&[ToplevelId]) -> bool) -> bool {
        let Some(id) = self.focused() else {
            return false;
        };
        let open = |r: &usize| !closed(&self.rows[*r].windows);
        let to = match dy.signum() {
            1 => (self.current + 1..self.rows.len()).find(open),
            -1 => (0..self.current).rev().find(open),
            _ => return false,
        };
        let row = &self.rows[self.current];
        let name = (row.windows.len() == 1).then(|| row.name.clone());
        let moved = match to {
            Some(row) => {
                // Into a new workspace; a locked one keeps its own name.
                let name = name.filter(|_| row == self.rows.len() - 1);
                self.move_to(id, row).then_some(name)
            }
            None if dy < 0 && self.current > 0 => {
                self.insert_row(0);
                self.move_to(id, 0).then_some(name)
            }
            None => None,
        };
        if let Some(Some(name)) = &moved {
            let row = &mut self.rows[self.current];
            row.name.clone_from(name);
            self.locks_changed |= row.locked;
        }
        moved.is_some()
    }

    /// A new empty workspace at `at`; the ones from there on go one down.
    fn insert_row(&mut self, at: usize) {
        self.rows.insert(at, Row::new());
        if self.current >= at {
            self.current += 1;
        }
    }

    /// Lands after `row`'s focused window, and the view follows. The empty
    /// last row makes a new workspace.
    pub fn move_to(&mut self, id: ToplevelId, row: usize) -> bool {
        let Some((from, i)) = self.find(id) else {
            return false;
        };
        if from == row || row >= self.rows.len() {
            return false;
        }
        self.take(from, i);
        self.put(row, id, Side::Right);
        self.current = row;
        self.normalize();
        true
    }

    /// [`Self::move_to`], but the view stays on the workspace it was on, and
    /// `row` keeps its focused window. Onto the empty last row, it makes a
    /// new workspace.
    pub fn move_aside(&mut self, id: ToplevelId, row: usize) -> bool {
        let Some((from, i)) = self.find(id) else {
            return false;
        };
        if from == row || row >= self.rows.len() {
            return false;
        }
        let on_empty = self.current == self.rows.len() - 1;
        self.take(from, i);
        let target = &mut self.rows[row];
        let at = if target.windows.is_empty() {
            0
        } else {
            target.focus + 1
        };
        target.windows.insert(at, id);
        self.normalize();
        if on_empty {
            self.current = self.rows.len() - 1;
        }
        true
    }

    /// Swaps workspace `row` with its neighbour `dy` down the stack, windows,
    /// name and all; the view stays on the workspace it was on. False at
    /// the stack's ends, and the empty last workspace stays last.
    pub fn move_row(&mut self, row: usize, dy: i32) -> bool {
        let last = self.rows.len() - 1;
        let Some(to) = row.checked_add_signed(dy.signum() as isize) else {
            return false;
        };
        if to == row || row >= last || to >= last {
            return false;
        }
        self.locks_changed |= self.rows[row].locked || self.rows[to].locked;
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
    /// windows, the focused window as `(row, column)` among those, and the
    /// view's left edge over its row once [`Self::columns`] has moved it to
    /// show that window. `None` on the empty workspace.
    #[allow(clippy::type_complexity)]
    pub fn strips(&self, center: bool) -> Option<(Vec<Vec<f32>>, (usize, usize), f32)> {
        let cur = self.row();
        if cur.windows.is_empty() {
            return None;
        }
        let occupied = |r: &&Row| !r.windows.is_empty();
        let rows = self
            .rows
            .iter()
            .filter(occupied)
            .map(|r| r.windows.iter().map(|&w| self.width(w)).collect())
            .collect();
        let row = self.rows[..self.current].iter().filter(occupied).count();
        let widths: Vec<f32> = cur.windows.iter().map(|&w| self.width(w)).collect();
        let left: f32 = widths[..cur.focus].iter().sum();
        let total: f32 = widths.iter().sum();
        let scroll = scroll_to_show(cur.scroll, left, widths[cur.focus], total, center);
        Some((rows, (row, cur.focus), scroll))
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

    fn open(_: &[ToplevelId]) -> bool {
        false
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

    #[test]
    fn a_window_opened_left_goes_before_the_focused_one() {
        let mut w = with(&[1, 2, 3]);
        w.focus(2);
        w.open(9, Some(2));
        assert_eq!(layout(&w), vec![vec![1, 9, 2, 3], vec![]]);
        assert_eq!(w.focused(), Some(9));
        w.open(1, Some(9));
        assert_eq!(layout(&w), vec![vec![1, 9, 2, 3], vec![]], "already open");
        assert_eq!(w.focused(), Some(1));
    }

    #[test]
    fn a_window_opens_right_once_the_focus_it_was_left_of_moved_on() {
        let mut w = with(&[1, 2, 3]);
        w.focus(1);
        w.open(9, Some(2));
        assert_eq!(layout(&w), vec![vec![1, 9, 2, 3], vec![]], "another focus");
        w.go_to(1);
        w.open(8, Some(9));
        assert_eq!(layout(&w), vec![vec![1, 9, 2, 3], vec![8], vec![]]);
        w.remove(8);
        w.open(7, Some(8));
        assert_eq!(w.focused(), Some(7), "the window it was left of closed");
    }

    #[test]
    fn a_window_opened_after_its_origin_leaves_the_view_alone() {
        let mut w = with(&[1, 2, 3]);
        w.move_to(3, 1);
        w.go_to(0);
        w.focus(2);
        assert!(w.open_after(9, 1));
        assert_eq!(layout(&w), vec![vec![1, 9, 2], vec![3], vec![]]);
        assert_eq!(w.focused(), Some(2));
        assert!(w.open_after(8, 3));
        assert_eq!(layout(&w), vec![vec![1, 9, 2], vec![3, 8], vec![]]);
        assert_eq!(w.layout().1, 0);
        assert_eq!(w.focused(), Some(2));
        w.go_to(1);
        assert_eq!(w.focused(), Some(3));
        assert!(!w.open_after(7, 42), "no origin");
        assert!(!w.open_after(8, 1), "already open");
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
        assert!(w.move_focused_in_row(1));
        assert_eq!(layout(&w), vec![vec![1, 3, 2], vec![]]);
        assert_eq!(w.focused(), Some(2));
        assert!(!w.move_focused_in_row(1));
        assert!(w.move_focused_in_row(-1));
        assert!(w.move_focused_in_row(-1));
        assert_eq!(layout(&w), vec![vec![2, 1, 3], vec![]]);
        assert!(!w.move_focused_in_row(-1));
        let mut one = with(&[1]);
        assert!(!one.move_focused_in_row(1) && !one.move_focused_in_row(-1));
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
    fn locked_workspaces_come_back_empty_with_their_names() {
        let mut w = with(&[1, 2]);
        w.move_focused(1, open);
        w.rename_at(1, "mail");
        w.toggle_lock();
        w.go_to(0);
        w.toggle_lock();
        assert!(w.take_locks_changed());
        assert!(!w.take_locks_changed());
        w.move_row(0, 1);
        assert!(w.take_locks_changed());
        let names = w.locked_names();
        assert_eq!(names, ["mail", ""]);
        let w = Workspaces::with_locked(&names);
        assert_eq!(w.names(), ["mail", "", ""]);
        assert_eq!(w.locks(), [true, true, false]);
        assert_eq!(w.describe(), "* /  / ");
    }

    #[test]
    fn a_session_comes_back_into_the_empty_locked_workspace_with_its_name() {
        let mut w = Workspaces::with_locked(&["mail".into(), String::new(), "work".into()]);
        w.go_to_session("work", None);
        assert_eq!(w.layout().1, 2);
        assert_eq!(w.names(), ["mail", "", "work", ""]);
        w.focus(1);
        w.go_to_session("work", None);
        assert_eq!(w.layout().1, 3, "that one is taken");
        assert_eq!(w.names(), ["mail", "", "work", "work"]);
    }

    #[test]
    fn a_session_with_no_locked_workspace_takes_the_last() {
        let mut w = Workspaces::with_locked(&["mail".into(), String::new()]);
        w.go_to_session("chat", None);
        assert_eq!(w.layout().1, 2);
        assert_eq!(w.names(), ["mail", "", "chat"]);
        w.go_to_session("", None);
        assert_eq!(
            w.layout().1,
            2,
            "an unnamed one matches no unnamed locked one"
        );
        assert_eq!(w.names(), ["mail", "", ""]);
    }

    #[test]
    fn a_session_takes_the_workspace_it_was_started_on_only_while_that_is_empty() {
        let mut w = with(&[1]);
        assert_eq!(w.empty_in_view(), None);
        w.go_to(1);
        let home = w.empty_in_view();
        assert!(home.is_some());
        w.go_to(0);
        w.go_to_session("chat", home);
        assert_eq!(w.layout().1, 1);
        w.open(2, None);
        w.go_to(0);
        w.go_to_session("more", home);
        assert_eq!(w.layout().1, 2, "taken since: one of its own");
        assert_eq!(w.names(), ["", "chat", "more"]);
    }

    #[test]
    fn a_session_started_on_an_empty_locked_workspace_takes_it() {
        let mut w = Workspaces::with_locked(&[String::new(), "work".into()]);
        let unnamed = w.empty_in_view();
        w.go_to(1);
        let work = w.empty_in_view();
        w.go_to_session("chat", unnamed);
        assert_eq!(w.layout().1, 0);
        w.go_to_session("chat", work);
        assert_eq!(w.layout().1, 1);
        assert_eq!(w.names(), ["chat", "work", ""], "a name it has stays");
        w.go_to(0);
        w.toggle_lock();
        assert_eq!(w.empty_at(unnamed.unwrap()), None, "gone");
        w.go_to_session("chat", unnamed);
        assert_eq!(w.layout().1, 1);
        assert_eq!(w.names(), ["work", "chat"]);
    }

    #[test]
    fn a_window_moved_into_an_empty_locked_workspace_leaves_its_name() {
        let mut w = Workspaces::with_locked(&["mail".into()]);
        w.go_to(1);
        w.focus(1);
        w.rename_at(1, "work");
        w.take_locks_changed();
        assert!(w.move_focused(-1, open));
        assert_eq!(w.names(), ["mail", ""]);
        assert!(!w.take_locks_changed());
    }

    #[test]
    fn a_workspace_is_found_by_id_while_it_is_there() {
        let mut w = Workspaces::with_locked(&["mail".into()]);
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
        let closed = |windows: &[ToplevelId]| windows.contains(&2);
        let mut w = with(&[1, 2, 3, 4]);
        w.move_to(2, 1);
        w.move_to(3, 2);
        w.focus(1);
        assert_eq!(w.describe(), "*[1] 4 / [2] / [3] / ");
        assert!(w.move_focused(1, closed));
        assert_eq!(w.describe(), "[4] / [2] / *3 [1] / ");
        assert!(w.move_focused(-1, closed));
        assert_eq!(w.describe(), "*4 [1] / [2] / [3] / ");
        let all = |windows: &[ToplevelId]| windows.contains(&2) || windows.contains(&3);
        assert!(w.move_focused(1, all), "the empty one makes a workspace");
        assert_eq!(w.describe(), "[4] / [2] / [3] / *[1] / ");
    }

    #[test]
    fn moving_up_past_only_closed_workspaces_makes_one_at_the_top() {
        let closed = |windows: &[ToplevelId]| windows.contains(&1);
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
        assert!(w.move_focused(-1, closed), "past the closed one");
        assert_eq!(w.describe(), "*3 [2] / [1] / ");
        assert!(!w.move_focused(-1, closed), "nothing above the top");
        assert!(!w.move_focused(0, closed));
        assert_eq!(w.describe(), "*3 [2] / [1] / ");
    }

    #[test]
    fn moving_a_rows_only_window_up_past_closed_ones_takes_the_workspace_with_it() {
        let closed = |windows: &[ToplevelId]| windows.contains(&1);
        let mut w = with(&[1, 2]);
        w.move_focused(1, open);
        w.rename_at(1, "web");
        assert!(w.move_focused(-1, closed));
        assert_eq!(w.describe(), "*[2] / [1] / ");
        assert_eq!(w.names(), ["web", "", ""]);
        assert!(w.move_focused(1, closed));
        assert_eq!(w.describe(), "[1] / *[2] / ");
        assert_eq!(w.names(), ["", "web", ""]);
    }

    #[test]
    fn a_window_opened_below_and_taken_out_again_leaves_the_view_findable() {
        let mut w = with(&[1, 2]);
        w.move_focused(1, open);
        w.go_to(0);
        let was = w.layout().0[0].to_vec();
        w.go_to(usize::MAX);
        w.open(3, None);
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
        assert_eq!((w.current, w.focused()), (0, Some(3)));
        w.go_to(2);
        assert!(w.move_aside(1, 2), "the empty row makes a workspace");
        assert_eq!(layout(&w), vec![vec![3], vec![2], vec![1], vec![]]);
        assert_eq!((w.current, w.focused()), (3, None));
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
        assert_eq!(cols, vec![(1, 0.0, 0.5), (2, 0.5, 0.5), (3, 1.0, 0.5)]);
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
        w.open(9, None);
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
}
