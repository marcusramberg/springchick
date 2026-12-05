//! Workspaces: rows of windows in spatial order, stacked vertically. Nothing
//! reorders a row but opening, closing or moving a window. There is always
//! exactly one empty row, at the end; a row emptied elsewhere is removed.

use crate::ui_state::ToplevelId;
use std::collections::HashMap;

/// Column widths on a wide output, as fractions of the tiling area.
pub const COLUMN_WIDTHS: [f32; 4] = [1.0 / 3.0, 0.5, 2.0 / 3.0, 1.0];
/// What growing and shrinking a column steps through: quarters and thirds.
pub const STEP_WIDTHS: [f32; 6] = [0.25, 1.0 / 3.0, 0.5, 2.0 / 3.0, 0.75, 1.0];
const DEFAULT_WIDTH: f32 = 0.5;
/// Two widths closer than this are the same step.
const WIDTH_EPS: f32 = 1e-3;
/// How far past a row's end a swipe can pull the view, in area widths.
pub const OVERSHOOT: f32 = 0.08;
/// Letting go this fast, in area widths a second, moves a column regardless
/// of distance.
pub const FLICK: f32 = 1.0;

/// Overshoot for `x` of finger travel past an end: 1:1 at first, then less
/// and less, approaching [`OVERSHOOT`].
fn stretch(x: f32) -> f32 {
    OVERSHOOT * x / (OVERSHOOT + x)
}

fn unstretch(over: f32) -> f32 {
    OVERSHOOT * over / (OVERSHOOT - over).max(1e-6)
}

#[derive(Clone, Debug, Default)]
struct Row {
    /// Left to right.
    windows: Vec<ToplevelId>,
    focus: usize,
    /// Left edge of the wide view over this row's columns, in area widths.
    scroll: f32,
}

#[derive(Clone, Debug)]
pub struct Workspaces {
    rows: Vec<Row>,
    current: usize,
    /// Fraction of the tiling area, for windows off the default.
    widths: HashMap<ToplevelId, f32>,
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

impl Workspaces {
    pub fn new() -> Self {
        Self {
            rows: vec![Row::default()],
            current: 0,
            widths: HashMap::new(),
        }
    }

    /// Fraction of the tiling area the window's column takes.
    pub fn width(&self, id: ToplevelId) -> f32 {
        self.widths.get(&id).copied().unwrap_or(DEFAULT_WIDTH)
    }

    /// The next wider preset, wrapping to the narrowest.
    pub fn cycle_width(&mut self, id: ToplevelId) {
        let cur = self.width(id);
        let mut wider = COLUMN_WIDTHS.iter().filter(|&&w| w > cur + WIDTH_EPS);
        self.widths
            .insert(id, *wider.next().unwrap_or(&COLUMN_WIDTHS[0]));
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

    /// The current row's columns as `(window, left, width)` in area widths
    /// from the row's start, and the view's left edge after moving it to
    /// show the focused one.
    pub fn columns(&mut self, center: bool) -> (Vec<(ToplevelId, f32, f32)>, f32) {
        let mut left = 0.0;
        let mut cols = Vec::new();
        for &id in &self.rows[self.current].windows {
            let w = self.width(id);
            cols.push((id, left, w));
            left += w;
        }
        let row = &mut self.rows[self.current];
        if let Some(&(_, l, w)) = cols.get(row.focus) {
            row.scroll = scroll_to_show(row.scroll, l, w, left, center);
        } else {
            row.scroll = 0.0;
        }
        (cols, row.scroll)
    }

    /// The view's left edge that puts each of the current row's columns in
    /// its place: mid-view with `center`, else at the view's left edge.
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

    /// A swipe that `moved` the view to `scroll` was let go at `velocity`
    /// area widths a second. A flick goes its way however short; otherwise
    /// past `commit` the focus moves that way. Either way it lands on the
    /// nearest anchor at least one column along, or nothing changes.
    pub fn settle_swipe(
        &mut self,
        scroll: f32,
        moved: f32,
        velocity: f32,
        commit: f32,
        center: bool,
    ) -> Option<ToplevelId> {
        let way = if velocity.abs() >= FLICK {
            velocity
        } else if moved.abs() > commit {
            moved
        } else {
            return None;
        };
        let anchors = self.anchors(center);
        let focus = self.row().focus;
        let ahead = |i: &usize| if way > 0.0 { *i > focus } else { *i < focus };
        let i = (0..anchors.len()).filter(ahead).min_by(|&a, &b| {
            (anchors[a] - scroll)
                .abs()
                .total_cmp(&(anchors[b] - scroll).abs())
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

    /// Directly after the row's focused window, taking the focus.
    fn put(&mut self, r: usize, id: ToplevelId) {
        let row = &mut self.rows[r];
        let at = if row.windows.is_empty() {
            0
        } else {
            row.focus + 1
        };
        row.windows.insert(at, id);
        row.focus = at;
    }

    /// Focus stays on the same window, or passes to the right neighbour of a
    /// focused one (the left at the row's end).
    fn take(&mut self, r: usize, i: usize) {
        let row = &mut self.rows[r];
        row.windows.remove(i);
        if i < row.focus || row.focus == row.windows.len() {
            row.focus = row.focus.saturating_sub(1);
        }
    }

    fn normalize(&mut self) {
        for r in (0..self.rows.len() - 1).rev() {
            if self.rows[r].windows.is_empty() {
                self.rows.remove(r);
                if r < self.current {
                    self.current -= 1;
                }
            }
        }
        if self.rows.last().is_some_and(|r| !r.windows.is_empty()) {
            self.rows.push(Row::default());
        }
    }

    /// Switches to the window's row. A new window opens directly after the
    /// focused one in the current row.
    pub fn focus(&mut self, id: ToplevelId) {
        match self.find(id) {
            Some((r, i)) => {
                self.current = r;
                self.rows[r].focus = i;
            }
            None => {
                self.put(self.current, id);
                self.normalize();
            }
        }
    }

    pub fn remove(&mut self, id: ToplevelId) {
        self.widths.remove(&id);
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
    /// way. `None` only before the first window and after the last.
    pub fn peek(&self, dx: i32) -> Option<ToplevelId> {
        let row = self.row();
        let i = row.focus.checked_add_signed(dx as isize);
        if let Some(&id) = i.and_then(|i| row.windows.get(i)) {
            return Some(id);
        }
        let beyond = &self.rows[self.step_from_current(dx.signum())?].windows;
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

    /// `dy` workspaces down, stopping at the ends. False if it didn't move.
    pub fn step_row(&mut self, dy: i32) -> bool {
        let Some(r) = self.step_from_current(dy) else {
            return false;
        };
        self.current = r;
        true
    }

    /// Stops at the ends. False if it didn't move.
    pub fn go_to(&mut self, row: usize) -> bool {
        let row = row.min(self.rows.len() - 1);
        let moved = row != self.current;
        self.current = row;
        moved
    }

    /// Carries the focused window `dy` workspaces down and follows it. Down
    /// from the last occupied workspace makes a new one.
    pub fn move_focused(&mut self, dy: i32) -> bool {
        let (Some(id), Some(to)) = (self.focused(), self.step_from_current(dy)) else {
            return false;
        };
        self.move_to(id, to)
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
        self.put(row, id);
        self.current = row;
        self.normalize();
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

    /// Windows per workspace, and the focused one as `(row, column)`.
    pub fn marks(&self) -> (Vec<usize>, (usize, usize)) {
        (
            self.rows.iter().map(|r| r.windows.len()).collect(),
            (self.current, self.row().focus),
        )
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

    fn layout(w: &Workspaces) -> Vec<Vec<ToplevelId>> {
        w.rows.iter().map(|r| r.windows.clone()).collect()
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
        w.move_focused(1);
        w.focus(3);
        w.move_focused(1);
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
        assert!(w.move_focused(1));
        assert_eq!(layout(&w), vec![vec![1], vec![2], vec![]]);
        assert_eq!(w.focused(), Some(2), "the view follows the window");
        assert!(w.step_row(-1));
        assert_eq!(w.focused(), Some(1));
        assert!(!w.step_row(-1), "stops at the top");
    }

    #[test]
    fn moved_window_lands_after_the_target_rows_focus() {
        let mut w = with(&[1, 2, 3]);
        w.move_focused(1);
        w.step_row(-1);
        w.focus(1);
        w.move_focused(1);
        assert_eq!(layout(&w), vec![vec![2], vec![3, 1], vec![]]);
    }

    #[test]
    fn an_emptied_row_is_removed_and_one_empty_row_trails() {
        let mut w = with(&[1, 2]);
        w.move_focused(1);
        w.remove(2);
        assert_eq!(layout(&w), vec![vec![1], vec![]]);
        assert_eq!(w.focused(), None, "left on the empty workspace");
        w.step_row(-1);
        w.remove(1);
        assert_eq!(layout(&w), vec![Vec::<ToplevelId>::new()]);
        assert!(!w.step_row(1));
    }

    #[test]
    fn removing_a_row_above_keeps_the_current_one_current() {
        let mut w = with(&[1, 2]);
        w.move_focused(1);
        w.remove(1);
        assert_eq!(layout(&w), vec![vec![2], vec![]]);
        assert_eq!(w.focused(), Some(2));
    }

    #[test]
    fn moving_a_rows_only_window_up_merges_the_rows() {
        let mut w = with(&[1, 2]);
        w.move_focused(1);
        assert!(w.move_focused(-1));
        assert_eq!(layout(&w), vec![vec![1, 2], vec![]]);
        assert_eq!(w.focused(), Some(2));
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
    fn the_switcher_hands_its_view_back() {
        let mut w = with(&[1, 2, 3]);
        w.move_focused(1);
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
            w.settle_swipe(0.9, 0.4, -2.0, C, false),
            Some(2),
            "flicked back"
        );
        assert_eq!(
            w.settle_swipe(0.5, 0.01, 0.5, C, false),
            None,
            "short and slow"
        );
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
    fn focus_switches_to_the_windows_row() {
        let mut w = with(&[1, 2]);
        w.move_focused(1);
        w.focus(1);
        assert_eq!(w.focused(), Some(1));
        assert_eq!(w.deck(), (vec![1], 0));
    }

    #[test]
    fn windows_lists_the_front_one_first() {
        let mut w = with(&[1, 2, 3]);
        w.move_focused(1);
        w.step_row(-1);
        w.focus(1);
        w.step_row(1);
        assert_eq!(w.windows(), vec![3, 1, 2]);
        assert_eq!(w.before(2), Some(1));
        assert_eq!(w.before(1), None);
    }
}
