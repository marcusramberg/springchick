//! Wide outputs: at the app level a workspace's windows tile as columns
//! beside a rail that carries the workspace dots. The focused column is the
//! foreground app, drawn and fed input at its column's origin; the others are
//! drawn beside it and take the focus on a press.

use crate::switcher::CardRect;
use crate::ui_state::{self, transition, ToplevelId, UiEvent, UiState};
use crate::State;
use sc_anim::Spring;
use sc_config::style::GAP as GAP_LOGICAL;
use sc_layout::Rect;

/// Scrim over the columns that don't have the focus.
const UNFOCUSED_DIM: f32 = 0.25;

/// The rail as drawn: its width in physical px, whether each workspace has
/// windows, the current one, what the ones that are Rex sessions show, the
/// clock and the status at the foot.
#[derive(Clone, Debug, PartialEq)]
pub struct Rail {
    pub width: f32,
    pub occupied: Vec<bool>,
    pub current: usize,
    pub marks: Vec<Option<Mark>>,
    /// How opaque a breathing dot is this frame.
    pub breath: f32,
    pub clock: String,
    pub status: sc_status::Status,
    /// The time the icons move by, `None` while they hold still.
    pub secs: Option<f64>,
    /// `[bar] rail`.
    pub order: Option<Vec<sc_config::RailIcon>>,
}

/// What a workspace that is a Rex session shows on the rail. Shape says
/// where it runs: round is this machine, square another one, and a hollow
/// square one whose link is down. Colour says how it is doing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    pub remote: bool,
    pub cut: bool,
    pub tone: Option<sc_rex::link::Tone>,
}

impl Mark {
    /// In progress, or coming back: not settled either way yet.
    pub fn breathes(&self) -> bool {
        use sc_rex::link::Tone;
        match self.tone {
            Some(Tone::Progress) => true,
            Some(Tone::Asks) => self.cut,
            Some(Tone::Failed) | None => false,
        }
    }
}

/// A state's colour, on the rail and wherever else it is named.
pub fn tone_colour(tone: sc_rex::link::Tone, theme: &sc_config::Theme) -> u32 {
    use sc_rex::link::Tone;
    match tone {
        Tone::Progress => theme.charging,
        Tone::Asks => theme.warning,
        Tone::Failed => theme.danger,
    }
}

impl Rail {
    /// Workspace `i`'s dot, after fjordxy's rail: `accent` for the current
    /// one, `muted` if it has windows, `dim` if not. A session that is not
    /// simply attached takes its state's colour instead.
    pub fn dot_colour(&self, i: usize, theme: &sc_config::Theme) -> u32 {
        if let Some(tone) = self.mark(i).and_then(|m| m.tone) {
            tone_colour(tone, theme)
        } else if i == self.current {
            theme.accent
        } else if self.occupied.get(i).copied().unwrap_or(false) {
            theme.muted
        } else {
            theme.dim
        }
    }

    pub fn mark(&self, i: usize) -> Option<Mark> {
        self.marks.get(i).copied().flatten()
    }

    /// The current workspace's dot is ringed when its colour is its
    /// state's, and no longer says which one you are on.
    pub fn ringed(&self, i: usize) -> bool {
        i == self.current && self.mark(i).is_some_and(|m| m.tone.is_some())
    }
}

#[derive(Clone, Copy, Debug)]
struct Motion {
    left: Spring,
    width: Spring,
}

/// Stiffer than the zoom: columns settle in about 0.3 s.
fn quick(value: f32) -> Spring {
    Spring {
        stiffness: 900.0,
        damping: 60.0,
        ..Spring::new(value)
    }
}

/// Where each column is drawn: it follows its place in the layout on a
/// spring, and a newly mapped window opens out from nothing at its slot.
#[derive(Clone, Debug, Default)]
pub struct ColumnMotion {
    row: Option<usize>,
    cols: Vec<(ToplevelId, Motion)>,
    arriving: Vec<ToplevelId>,
}

impl ColumnMotion {
    /// The window opens out at its slot when it is first tiled.
    pub fn arrive(&mut self, id: ToplevelId) {
        self.arriving.push(id);
    }

    pub fn forget(&mut self, id: ToplevelId) {
        self.arriving.retain(|&a| a != id);
        self.cols.retain(|(c, _)| *c != id);
    }

    /// Nothing tiled: the next layout starts where it is.
    pub fn clear(&mut self) {
        self.row = None;
        self.cols.clear();
    }

    /// Steps toward `targets`, `(window, left, width)` in area widths, and
    /// gives where each is now. Another row starts in place.
    pub fn step(
        &mut self,
        row: usize,
        targets: &[(ToplevelId, f32, f32)],
        dt: f32,
    ) -> Vec<(ToplevelId, f32, f32)> {
        let old = if self.row == Some(row) {
            std::mem::take(&mut self.cols)
        } else {
            Vec::new()
        };
        self.row = Some(row);
        let mut out = Vec::with_capacity(targets.len());
        self.cols = targets
            .iter()
            .map(|&(id, left, width)| {
                let arriving = self.arriving.iter().position(|&a| a == id);
                let from = arriving
                    .map(|i| self.arriving.swap_remove(i))
                    .map_or(width, |_| 0.0);
                let mut m = match old.iter().find(|(c, _)| *c == id) {
                    Some(&(_, m)) => m,
                    None => Motion {
                        left: quick(left),
                        width: quick(from),
                    },
                };
                for (s, target) in [(&mut m.left, left), (&mut m.width, width)] {
                    s.retarget(target);
                    if !s.step(dt) {
                        s.value = target;
                        s.velocity = 0.0;
                    }
                }
                out.push((id, m.left.value, m.width.value));
                (id, m)
            })
            .collect();
        out
    }

    pub fn is_settled(&self) -> bool {
        self.cols
            .iter()
            .all(|(_, m)| m.left.is_settled() && m.width.is_settled())
    }
}

/// A change of workspace under the columns: the new row comes in from
/// below (going down) or above, and the old one leaves the other way.
#[derive(Clone, Debug)]
pub struct RowSlide {
    leaving: Vec<(ToplevelId, Rect)>,
    dir: f32,
    /// View heights the incoming row is from its place.
    offset: Spring,
}

impl Default for RowSlide {
    fn default() -> Self {
        Self {
            leaving: Vec::new(),
            dir: 0.0,
            offset: Spring::new(0.0),
        }
    }
}

impl RowSlide {
    /// The windows sliding out were captured in the old space; let them go.
    pub fn drop_leaving(&mut self) {
        self.leaving.clear();
    }

    /// `dir` is +1 going down a workspace, -1 going up.
    pub fn start(&mut self, leaving: Vec<(ToplevelId, Rect)>, dir: f32) {
        self.leaving = leaving;
        self.dir = dir;
        self.offset = Spring {
            stiffness: 1600.0,
            damping: 80.0,
            ..Spring::new(dir)
        };
        self.offset.retarget(0.0);
    }

    pub fn step(&mut self, dt: f32) {
        if !self.offset.step(dt) {
            self.offset = Spring::new(0.0);
            self.leaving.clear();
        }
    }

    pub fn is_settled(&self) -> bool {
        self.offset.is_settled()
    }

    /// Px the incoming row is drawn below its place, for a view `h` high.
    pub fn incoming(&self, h: f32) -> f32 {
        (self.offset.value * h).round()
    }

    /// The old row's columns where they are drawn now, but for any that
    /// came along to the new row.
    pub fn leaving(&self, h: f32, staying: &[(ToplevelId, Rect)]) -> Vec<(ToplevelId, Rect)> {
        let dy = ((self.offset.value - self.dir) * h).round();
        self.leaving
            .iter()
            .filter(|(t, _)| !staying.iter().any(|(s, _)| s == t))
            .map(|&(t, r)| (t, Rect { y: r.y + dy, ..r }))
            .collect()
    }
}

/// Rects of the columns at least partly inside `area`. `cols` are
/// `(window, left, width)` in area widths and `scroll` the view's left edge.
pub fn column_rects(
    cols: &[(ToplevelId, f32, f32)],
    scroll: f32,
    area: Rect,
    gap: f32,
) -> Vec<(ToplevelId, Rect)> {
    let gap = gap.round();
    let pitch = area.w - gap;
    let (top, bottom) = ((area.y + gap).round(), (area.y + area.h - gap).round());
    cols.iter()
        .map(|&(id, left, width)| {
            let x = area.x + gap + (left - scroll) * pitch;
            // A column opening from nothing is narrower than its gap.
            let (x0, x1) = (x.round(), (x + width * pitch - gap).round().max(x.round()));
            let rect = Rect {
                x: x0,
                y: top,
                w: x1 - x0,
                h: bottom - top,
            };
            (id, rect)
        })
        .filter(|(_, r)| r.x < area.x + area.w && r.x + r.w > area.x)
        .collect()
}

impl State {
    pub(crate) fn columns_mode(&self) -> bool {
        let (w, h) = self.panel_size;
        self.layout.columns(w as f32, h as f32)
    }

    /// A wide output draws no Home, so on Home it shows only the wallpaper.
    pub(crate) fn on_bare_home(&self) -> bool {
        self.columns_mode() && matches!(self.ui, UiState::Home { .. })
    }

    /// Before each scene: how wide the switcher draws each card. Columns
    /// are narrower than the view, and the overview packs them.
    pub(crate) fn sync_card_spans(&mut self) {
        if !self.columns_mode() {
            return;
        }
        let (w, _) = self.output_size_f();
        let usable = self.layers.settled_usable();
        // What the window committed; until then, what it was configured to.
        let span = |t: ToplevelId| {
            let logical = self
                .committed_width(t)
                .unwrap_or_else(|| self.window_logical(Some(t), usable).0);
            (logical as f32 * self.dpi as f32 / w).min(1.0)
        };
        let spans: Vec<Vec<f32>> = match &self.ui {
            UiState::Switcher { rows, .. } => rows
                .iter()
                .map(|r| r.cards.iter().map(|&t| span(t)).collect())
                .collect(),
            _ => return,
        };
        if let UiState::Switcher { rows, .. } = &mut self.ui {
            for (row, spans) in rows.iter_mut().zip(spans) {
                row.spans = spans;
            }
        }
    }

    fn committed_width(&self, tid: ToplevelId) -> Option<i32> {
        let tl = self.toplevels.get(tid)?.as_ref()?;
        let geo = smithay::wayland::compositor::with_states(tl.surface.wl_surface(), |states| {
            states
                .cached_state
                .get::<smithay::wayland::shell::xdg::SurfaceCachedState>()
                .current()
                .geometry
        })?;
        (geo.size.w > 0).then_some(geo.size.w)
    }

    fn rail_width(&self) -> f32 {
        sc_config::style::RAIL * self.dpi as f32
    }

    /// Where a press is the rail's: anywhere on it, or on the dots when a
    /// bar docked there has the rest.
    pub(crate) fn on_rail(&self, x: f32, y: f32) -> bool {
        let docked = self.layers.usable(self.dpi).x > 0.0;
        let shell = |s: &Self| {
            s.rail_dot_at(x, y).is_some() || s.drawer_icon_at(x, y).is_some() || s.clock_at(x, y)
        };
        self.rail_rect()
            .is_some_and(|r| r.contains(x, y) && (!docked || shell(self)))
    }

    /// The workspace whose dot's line is under (`x`, `y`).
    pub(crate) fn rail_dot_at(&self, x: f32, y: f32) -> Option<usize> {
        use sc_config::style::rail::{DOTS_TOP, LINE};
        self.rail_rect().filter(|r| r.contains(x, y))?;
        let line = (y / self.dpi as f32 - DOTS_TOP) / LINE;
        let rows = self.workspaces.marks().0.len();
        (line >= 0.0 && (line as usize) < rows).then_some(line as usize)
    }

    /// A press on the rail: a dot goes to its workspace, the clock and the
    /// icons with a drawer open theirs, the rest does nothing. False off
    /// the rail.
    pub(crate) fn press_rail(&mut self, x: f32, y: f32) -> bool {
        if !self.on_rail(x, y) {
            return false;
        }
        if let Some(row) = self.rail_dot_at(x, y) {
            self.workspace_go(row);
        } else if let Some(tool) = self.drawer_icon_at(x, y) {
            self.toggle_drawer(tool);
        } else if self.clock_at(x, y) {
            self.toggle_clock();
        }
        true
    }

    /// The rail to draw this frame, while it is shown.
    pub(crate) fn rail(&self) -> Option<Rail> {
        let r = self.rail_rect()?;
        let (rows, (current, _)) = self.workspaces.marks();
        let now = std::time::Instant::now();
        let marks = self.rex_marks(now);
        let breathing = marks.iter().flatten().any(Mark::breathes);
        Some(Rail {
            width: r.w,
            occupied: rows.iter().map(|&n| n > 0).collect(),
            current,
            breath: if breathing { self.rex_breath(now) } else { 1.0 },
            marks,
            clock: self.rail_status.clock.clone(),
            status: self.rail_status.status.clone(),
            secs: self.rail_status.secs(now),
            order: self.rail_status.order.clone(),
        })
    }

    /// The clock and the status, redrawn when they change while shown.
    pub(crate) fn poll_rail_status(&mut self) {
        let shown = self.rail_rect().is_some();
        if self.rail_status.poll(std::time::Instant::now(), shown) {
            self.needs_render = true;
        }
        self.poll_drawer(shown);
    }

    /// The rail, while it is shown: beside columns, over the overview, and
    /// on Home, which is what an empty workspace shows.
    pub(crate) fn rail_rect(&self) -> Option<Rect> {
        let shown = self.columns_mode() && !self.foreground_is_fullscreen();
        let (_, h) = self.output_size_f();
        shown.then(|| Rect {
            x: 0.0,
            y: 0.0,
            w: self.rail_width(),
            h,
        })
    }

    /// What is left of the usable area beside the rail. A bar docked down
    /// the left already keeps the rail's strip clear.
    pub(crate) fn columns_area(&self, usable: Rect) -> Rect {
        let x = usable.x.max(self.rail_width());
        Rect {
            x,
            w: usable.x + usable.w - x,
            ..usable
        }
    }

    /// Logical size a non-fullscreen window is configured to: its column on
    /// a wide output, else the usable area.
    pub(crate) fn window_logical(&self, tid: Option<ToplevelId>, usable: Rect) -> (i32, i32) {
        if !self.columns_mode() {
            return self.maximized_logical(usable);
        }
        let area = self.columns_area(usable);
        let gap = (GAP_LOGICAL * self.dpi as f32).round();
        // A window not yet in a workspace gets the default width.
        let frac = tid.map_or(0.5, |t| self.workspaces.width(t));
        let px = |v: f32| (v as f64 / self.dpi).round() as i32;
        (px((area.w - gap) * frac - gap), px(area.h - gap * 2.0))
    }

    /// The focused column's rect, while columns are tiled.
    pub(crate) fn focused_column(&self) -> Option<Rect> {
        let tid = ui_state::desired_focus(&self.ui)?;
        let (_, rect) = self.columns.iter().find(|(t, _)| *t == tid)?;
        Some(*rect)
    }

    /// Once per frame: scrolls the view to the focused column and works out
    /// which columns are on screen. Those are sized to their column and kept
    /// awake.
    pub(crate) fn tick_columns(&mut self, dt: f32) {
        let wide = self.columns_mode();
        // A wide output has no deck: its switcher is the overview.
        if let (true, UiState::Switcher { zoom, .. }) = (wide, &mut self.ui) {
            if zoom.target < 0.5 {
                *zoom = sc_anim::Spring::new(1.0).zoomed();
            }
        }
        let front = match &self.ui {
            UiState::App { toplevel, .. } if wide && !self.foreground_is_fullscreen() => {
                Some(*toplevel)
            }
            _ => None,
        };
        let (cols, scroll) = self.workspaces.columns(self.center_focused_column);
        // Not for a window outside the workspaces (search): it has no column.
        let rects = match front.filter(|t| cols.iter().any(|(c, ..)| c == t)) {
            Some(_) => {
                let (_, (row, _)) = self.workspaces.marks();
                if self.column_row != row || self.columns.is_empty() {
                    // Another workspace: no scroll to animate from.
                    if self.column_row != row && !self.columns.is_empty() {
                        let dir = if row > self.column_row { 1.0 } else { -1.0 };
                        self.row_slide.start(std::mem::take(&mut self.columns), dir);
                    }
                    self.column_row = row;
                    self.column_scroll = sc_anim::Spring::new(scroll);
                }
                self.column_scroll.retarget(scroll);
                if !self.column_scroll.step(dt) {
                    // Settled is within a pixel or so; land on it.
                    self.column_scroll = sc_anim::Spring::new(scroll);
                }
                let placed = self.column_motion.step(row, &cols, dt);
                let area = self.columns_area(self.layers.usable(self.dpi));
                let gap = GAP_LOGICAL * self.dpi as f32;
                self.row_slide.step(dt);
                let (_, h) = self.output_size_f();
                let dy = self.row_slide.incoming(h);
                let mut rects = column_rects(&placed, self.column_scroll.value, area, gap);
                let now = std::time::Instant::now();
                for (t, r) in &mut rects {
                    r.y += dy;
                    r.x += self.rex_shake(*t, now).round();
                }
                rects
            }
            None => {
                // Nothing tiled: no scroll left to wait for.
                self.column_scroll = sc_anim::Spring::new(self.column_scroll.target);
                self.column_motion.clear();
                if wide && matches!(self.ui, UiState::Home { .. }) {
                    // An empty workspace: the old row slides off over it.
                    self.row_slide.step(dt);
                } else {
                    self.row_slide = RowSlide::default();
                }
                Vec::new()
            }
        };
        let shown = |list: &[(ToplevelId, Rect)], t: ToplevelId| list.iter().any(|(c, _)| *c == t);
        let arrived: Vec<ToplevelId> = rects
            .iter()
            .map(|(t, _)| *t)
            .filter(|t| !shown(&self.columns, *t))
            .collect();
        let changed = !arrived.is_empty() || rects.len() != self.columns.len();
        self.columns = rects;
        for tid in arrived {
            self.resize_if_stale(tid);
        }
        if changed {
            // Wake what came into view now, not on the freezer's next round.
            self.freezer.force();
            self.needs_render = true;
        }
    }

    /// Starts the vertical slide for a change of workspace from row `from`
    /// on a wide output, also to or from the empty one.
    pub(crate) fn slide_rows(&mut self, from: usize) {
        let (_, (row, _)) = self.workspaces.marks();
        self.slide_rows_toward(row.cmp(&from) as i32);
    }

    /// [`Self::slide_rows`] down (`dir` > 0) or up, for a change of
    /// workspace that removed the one left, whose row says nothing.
    pub(crate) fn slide_rows_toward(&mut self, dir: i32) {
        let (_, (row, _)) = self.workspaces.marks();
        if dir == 0 {
            return;
        }
        let dir = if dir > 0 { 1.0 } else { -1.0 };
        self.row_slide.start(std::mem::take(&mut self.columns), dir);
        self.column_row = row;
        self.needs_render = true;
    }

    /// The columns beside the focused one, and a row sliding away, as
    /// full-scale cards.
    pub(crate) fn column_cards(&self) -> Vec<CardRect> {
        let front = ui_state::desired_focus(&self.ui);
        let (w, h) = self.output_size_f();
        let leaving = self.row_slide.leaving(h, &self.columns);
        let corner_radius = sc_config::style::radius::WINDOW * self.dpi as f32;
        self.columns
            .iter()
            .chain(&leaving)
            .filter(|(t, _)| Some(*t) != front)
            .map(|&(toplevel, r)| CardRect {
                dim: UNFOCUSED_DIM,
                span: r.w / w,
                // A card's slot is the whole view; its window draws from the
                // slot's top-left.
                ..CardRect::at(
                    toplevel,
                    (r.x + w / 2.0, r.y + h / 2.0),
                    1.0,
                    corner_radius,
                    0,
                )
            })
            .collect()
    }

    /// A press beside the focused column: on another column it takes the
    /// focus, on the rail see [`Self::press_rail`]. False if it was neither.
    pub(crate) fn press_columns(&mut self, x: f32, y: f32) -> bool {
        if self.press_rail(x, y) {
            return true;
        }
        let front = ui_state::desired_focus(&self.ui);
        let hit = self
            .columns
            .iter()
            .find(|(t, r)| Some(*t) != front && r.contains(x, y))
            .map(|(t, _)| *t);
        match hit {
            Some(tid) => {
                self.raise_toplevel_centered(tid, true);
                self.needs_render = true;
                true
            }
            None => false,
        }
    }

    /// True where a wide output shows something other than the focused
    /// column: the app gets no input from there.
    pub(crate) fn beside_focused_column(&self, x: f32, y: f32) -> bool {
        self.focused_column().is_some_and(|r| !r.contains(x, y))
    }

    /// Out to the overview, or back. A phone's switcher toggles between its
    /// deck and the overview; a wide output's switcher is the overview, so
    /// there it leaves for the workspace in front.
    pub(crate) fn toggle_overview(&mut self) {
        let (decks, row) = self.workspaces.decks();
        match &mut self.ui {
            UiState::Switcher { zoom, .. } => {
                let overview = zoom.target < 0.5;
                if self.columns_mode() {
                    self.leave_overview();
                } else {
                    transition(&mut self.ui, UiEvent::SwitcherZoom { overview });
                }
            }
            UiState::App { .. } => {
                transition(&mut self.ui, UiEvent::EnterSwitcher { decks, row });
                if let UiState::Switcher { zoom, .. } = &mut self.ui {
                    *zoom = sc_anim::Spring::new(1.0).zoomed();
                }
            }
            UiState::Home { .. } => {
                transition(&mut self.ui, UiEvent::OpenSwitcherFromHome { decks, row });
                transition(&mut self.ui, UiEvent::SwitcherZoom { overview: true });
            }
            _ => {}
        }
        self.needs_render = true;
    }

    /// From the switcher to the workspace in front: its focused window, or
    /// Home if it is the empty one.
    pub(crate) fn leave_overview(&mut self) {
        match self.ui.foreground_toplevel() {
            Some(toplevel) => self.open_card(toplevel),
            None => self.handle_return_home(),
        }
    }

    /// One window left or right in the workspace, stopping at its ends.
    pub(crate) fn window_step(&mut self, dx: i32) {
        match self.ui {
            // The deck runs right to left.
            UiState::Switcher { .. } => {
                transition(&mut self.ui, UiEvent::SwitcherStep { delta: -dx });
            }
            UiState::App { .. } => {
                if let Some(tid) = self.workspaces.step_in_row(dx) {
                    self.raise_toplevel_centered(tid, false);
                }
                self.show_minimap();
            }
            _ => {}
        }
        self.needs_render = true;
    }

    /// Swaps the front window with its neighbour in the row, stopping at its
    /// ends.
    pub(crate) fn move_window_in_row(&mut self, dx: i32) {
        if !matches!(self.ui, UiState::App { .. }) {
            return;
        }
        self.workspaces.move_focused_in_row(dx);
        self.show_minimap();
    }

    /// The front column's next preset width.
    pub(crate) fn cycle_column_width(&mut self) {
        let Some(tid) = ui_state::desired_focus(&self.ui) else {
            return;
        };
        self.workspaces.cycle_width(tid);
        self.resize_if_stale(tid);
        self.needs_render = true;
    }

    /// The front column the whole width, and back to the width it had.
    pub(crate) fn toggle_maximize_column_width(&mut self) {
        let Some(tid) = ui_state::desired_focus(&self.ui) else {
            return;
        };
        self.workspaces.toggle_maximize_width(tid);
        self.resize_if_stale(tid);
        self.needs_render = true;
    }

    /// The front column one step wider or narrower.
    pub(crate) fn step_column_width(&mut self, grow: bool) {
        let Some(tid) = ui_state::desired_focus(&self.ui) else {
            return;
        };
        self.workspaces.step_width(tid, grow);
        self.resize_if_stale(tid);
        self.needs_render = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rail_dots_are_accent_then_muted_or_dim_by_windows() {
        let theme = sc_config::Theme::default();
        let rail = Rail {
            width: 64.0,
            occupied: vec![true, true, false],
            current: 1,
            marks: Vec::new(),
            breath: 1.0,
            clock: "08:48".into(),
            status: sc_status::Status::default(),
            secs: None,
            order: None,
        };
        assert_eq!(rail.dot_colour(0, &theme), theme.muted);
        assert_eq!(rail.dot_colour(1, &theme), theme.accent);
        assert_eq!(rail.dot_colour(2, &theme), theme.dim);
        assert_eq!(rail.dot_colour(3, &theme), theme.dim);
    }

    #[test]
    fn a_session_s_dot_takes_its_state_s_colour_and_a_ring_when_current() {
        use sc_rex::link::Tone;
        let theme = sc_config::Theme::default();
        let mark = |cut, tone| {
            Some(Mark {
                remote: true,
                cut,
                tone,
            })
        };
        let rail = Rail {
            width: 64.0,
            occupied: vec![true; 5],
            current: 2,
            marks: vec![
                mark(false, None),
                mark(false, Some(Tone::Progress)),
                mark(true, Some(Tone::Asks)),
                mark(true, Some(Tone::Failed)),
                None,
            ],
            breath: 1.0,
            clock: "08:48".into(),
            status: sc_status::Status::default(),
            secs: None,
            order: None,
        };
        // Attached: a square in the colours every workspace has.
        assert_eq!(rail.dot_colour(0, &theme), theme.muted);
        assert!(!rail.ringed(0));
        assert_eq!(rail.dot_colour(1, &theme), theme.charging);
        assert_eq!(rail.dot_colour(2, &theme), theme.warning);
        assert!(rail.ringed(2));
        assert_eq!(rail.dot_colour(3, &theme), theme.danger);
        assert!(!rail.ringed(3));
        // What is in progress or coming back breathes; what failed is still.
        let breathes: Vec<bool> = rail.marks.iter().flatten().map(Mark::breathes).collect();
        assert_eq!(breathes, [false, true, true, false]);
        assert!(!mark(false, Some(Tone::Asks)).unwrap().breathes());
    }

    #[test]
    fn golden() {
        use sc_config::style::rail;
        use sc_config::RailIcon;
        use sc_rex::link::Tone;
        use serde_json::{json, Value};
        let theme = sc_config::Theme::default();
        let colour = |c: u32| {
            let named = [
                ("charging", theme.charging),
                ("warning", theme.warning),
                ("danger", theme.danger),
                ("accent", theme.accent),
                ("muted", theme.muted),
                ("dim", theme.dim),
            ];
            named.iter().find(|n| n.1 == c).map_or("?", |n| n.0)
        };
        let tone = |t: Option<Tone>| t.map(|t| format!("{t:?}").to_lowercase());
        let mark = |remote, cut, tone| Some(Mark { remote, cut, tone });
        let states: Vec<(Vec<bool>, usize, Vec<Option<Mark>>)> = vec![
            (vec![true, true, false], 1, vec![]),
            (vec![false], 0, vec![]),
            (vec![true, false, true, false], 3, vec![]),
            (
                vec![true; 5],
                2,
                vec![
                    mark(true, false, None),
                    mark(true, false, Some(Tone::Progress)),
                    mark(true, true, Some(Tone::Asks)),
                    mark(true, true, Some(Tone::Failed)),
                    None,
                ],
            ),
            (
                vec![true, true, true, false],
                0,
                vec![
                    mark(false, false, None),
                    mark(false, false, Some(Tone::Progress)),
                    mark(false, false, Some(Tone::Asks)),
                    mark(false, false, Some(Tone::Failed)),
                ],
            ),
            (
                vec![true, true, false],
                1,
                vec![
                    None,
                    mark(false, false, Some(Tone::Progress)),
                    mark(true, true, None),
                ],
            ),
            (
                vec![true, true],
                0,
                vec![
                    mark(true, false, Some(Tone::Failed)),
                    mark(true, true, Some(Tone::Asks)),
                ],
            ),
        ];
        let dots: Vec<Value> = states
            .into_iter()
            .map(|(occupied, current, marks)| {
                let r = Rail {
                    width: sc_config::style::RAIL,
                    occupied,
                    current,
                    marks,
                    breath: 1.0,
                    clock: "08:48".into(),
                    status: sc_status::Status::default(),
                    secs: None,
                    order: None,
                };
                let each: Vec<Value> = (0..r.occupied.len())
                    .map(|i| {
                        let m = r.mark(i);
                        json!({
                            "fill": colour(r.dot_colour(i, &theme)),
                            "square": m.is_some_and(|m| m.remote),
                            "hollow": m.is_some_and(|m| m.cut),
                            "ringed": r.ringed(i),
                            "breathes": m.is_some_and(|m| m.breathes()),
                            "y": rail::dot_y(i),
                        })
                    })
                    .collect();
                let marks: Vec<Value> = r
                    .marks
                    .iter()
                    .map(|m| {
                        m.map_or(Value::Null, |m| {
                            json!({ "remote": m.remote, "cut": m.cut, "tone": tone(m.tone) })
                        })
                    })
                    .collect();
                json!({ "occupied": r.occupied, "current": r.current, "marks": marks, "dots": each })
            })
            .collect();
        let full = sc_status::Status {
            battery: Some((80.0, false)),
            wifi: Some(sc_status::Wifi::Connected {
                strength: 80,
                online: true,
            }),
            bluetooth: Some(sc_status::Bluetooth {
                radio: sc_status::Radio::Idle,
                status: None,
            }),
            sound: Some(sc_status::Sound {
                volume: 0.5,
                muted: false,
                failed: false,
            }),
            displays: Some(sc_status::Displays::BUILT_IN),
            tailscale: Some(sc_status::Tailscale::Off),
            ..Default::default()
        };
        let web = [
            RailIcon::Tailscale,
            RailIcon::Displays,
            RailIcon::Sound,
            RailIcon::Bluetooth,
            RailIcon::Wifi,
            RailIcon::Battery,
        ];
        let few = [RailIcon::Wifi, RailIcon::Battery];
        let h = 800.0;
        let slots = |order: Option<&[RailIcon]>| -> Vec<Value> {
            sc_status::rail::slots((sc_config::style::RAIL, h), &full, order)
                .into_iter()
                .map(|s| {
                    json!({
                        "icon": format!("{:?}", s.icon).to_lowercase(),
                        "x": s.x, "y": s.y, "w": s.w, "h": s.h,
                        "bottom": h - s.y - s.h,
                    })
                })
                .collect()
        };
        let geometry = json!({
            "width": sc_config::style::RAIL,
            "pad": rail::PAD,
            "line": rail::LINE,
            "gap": rail::GAP,
            "dot": rail::DOT,
            "dotsTop": rail::DOTS_TOP,
            "clockY": [rail::clock_y(0), rail::clock_y(1)],
            "dotY": (0..6).map(rail::dot_y).collect::<Vec<_>>(),
            "level": {
                "w": rail::LEVEL_W,
                "h": rail::LEVEL_H,
                "foot": rail::LEVEL_FOOT,
                "label": rail::LEVEL_LABEL,
                "labelGap": rail::LEVEL_LABEL_GAP,
            },
        });
        let icons = json!({
            "height": h,
            "all": slots(None),
            "web": slots(Some(&web)),
            "few": slots(Some(&few)),
        });
        let Ok(dir) = std::env::var("SC_WRITE_GOLDEN") else {
            return;
        };
        let out = json!({ "geometry": geometry, "dots": dots, "icons": icons });
        let text = serde_json::to_string_pretty(&out).unwrap();
        std::fs::write(std::path::Path::new(&dir).join("rail.json"), text + "\n").unwrap();
    }

    fn settle(m: &mut ColumnMotion, row: usize, cols: &[(ToplevelId, f32, f32)]) {
        for _ in 0..200 {
            m.step(row, cols, 1.0 / 60.0);
        }
        assert!(m.is_settled());
    }

    #[test]
    fn an_arriving_window_opens_out_at_its_slot_and_its_neighbours_make_room() {
        let mut m = ColumnMotion::default();
        settle(&mut m, 0, &[(1, 0.0, 0.5), (2, 0.5, 0.5)]);
        m.arrive(3);
        let first = m.step(
            0,
            &[(1, 0.0, 0.5), (3, 0.5, 0.5), (2, 1.0, 0.5)],
            1.0 / 60.0,
        );
        let (_, left, width) = first[1];
        assert_eq!(left, 0.5, "in its slot from the start");
        assert!(width > 0.0 && width < 0.1, "from nothing");
        let (_, left, _) = first[2];
        assert!(
            (left - (0.5 + width)).abs() < 1e-4,
            "the neighbour keeps to its edge"
        );
        settle(&mut m, 0, &[(1, 0.0, 0.5), (3, 0.5, 0.5), (2, 1.0, 0.5)]);
        let last = m.step(0, &[(1, 0.0, 0.5), (3, 0.5, 0.5), (2, 1.0, 0.5)], 0.0);
        assert_eq!(last, vec![(1, 0.0, 0.5), (3, 0.5, 0.5), (2, 1.0, 0.5)]);
    }

    #[test]
    fn a_window_that_was_already_there_does_not_open_out() {
        let mut m = ColumnMotion::default();
        let out = m.step(0, &[(1, 0.0, 0.5)], 1.0 / 60.0);
        assert_eq!(out, vec![(1, 0.0, 0.5)]);
    }

    #[test]
    fn another_workspace_starts_in_place() {
        let mut m = ColumnMotion::default();
        settle(&mut m, 0, &[(1, 0.0, 0.5), (2, 0.5, 0.5)]);
        let out = m.step(1, &[(2, 0.0, 0.5)], 1.0 / 60.0);
        assert_eq!(out, vec![(2, 0.0, 0.5)]);
    }

    #[test]
    fn a_forgotten_window_does_not_open_out_later() {
        let mut m = ColumnMotion::default();
        m.arrive(4);
        m.forget(4);
        assert_eq!(m.step(0, &[(4, 0.0, 0.5)], 1.0 / 60.0)[0].2, 0.5);
    }

    #[test]
    fn a_row_change_brings_the_new_row_in_and_takes_the_old_one_out() {
        let r = Rect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 800.0,
        };
        let mut slide = RowSlide::default();
        slide.start(vec![(1, r), (2, r)], 1.0);
        assert_eq!(slide.incoming(800.0), 800.0, "from below going down");
        let staying = [(2, r)];
        assert_eq!(
            slide.leaving(800.0, &staying),
            vec![(1, r)],
            "carried along"
        );
        slide.step(1.0 / 60.0);
        let dy = slide.incoming(800.0);
        assert!(dy > 0.0 && dy < 800.0);
        assert_eq!(
            slide.leaving(800.0, &[])[0].1.y,
            dy - 800.0,
            "one view above"
        );
        for _ in 0..60 {
            slide.step(1.0 / 60.0);
        }
        assert!(slide.is_settled() && slide.leaving(800.0, &[]).is_empty());
        assert_eq!(slide.incoming(800.0), 0.0);
    }

    #[test]
    fn going_up_comes_in_from_above() {
        let mut slide = RowSlide::default();
        slide.start(Vec::new(), -1.0);
        assert_eq!(slide.incoming(800.0), -800.0);
    }

    #[test]
    fn a_row_coming_from_the_empty_workspace_still_slides() {
        let mut slide = RowSlide::default();
        assert!(slide.is_settled());
        slide.start(Vec::new(), 1.0);
        assert!(!slide.is_settled());
        for _ in 0..60 {
            slide.step(1.0 / 60.0);
        }
        assert!(slide.is_settled());
    }

    const AREA: Rect = Rect {
        x: 32.0,
        y: 0.0,
        w: 1000.0,
        h: 800.0,
    };

    #[test]
    fn columns_tile_the_area_with_one_gap_everywhere() {
        let cols = [(7, 0.0, 0.5), (8, 0.5, 0.5)];
        let rects = column_rects(&cols, 0.0, AREA, 4.0);
        assert_eq!(
            rects,
            vec![
                (
                    7,
                    Rect {
                        x: 36.0,
                        y: 4.0,
                        w: 494.0,
                        h: 792.0
                    }
                ),
                (
                    8,
                    Rect {
                        x: 534.0,
                        y: 4.0,
                        w: 494.0,
                        h: 792.0
                    }
                ),
            ]
        );
    }

    fn edges(widths: &[f32], area: Rect, gap: f32) -> Vec<(f32, f32)> {
        let mut left = 0.0;
        let cols: Vec<_> = widths
            .iter()
            .enumerate()
            .map(|(i, &w)| {
                left += w;
                (i as ToplevelId, left - w, w)
            })
            .collect();
        column_rects(&cols, 0.0, area, gap)
            .into_iter()
            .map(|(_, r)| (r.x, r.x + r.w))
            .collect()
    }

    #[test]
    fn every_split_has_the_same_gap_at_the_edges_and_between() {
        for (area, gap) in [
            (AREA, 4.0),
            (Rect { w: 1887.0, ..AREA }, 6.0),
            (Rect { w: 1333.0, ..AREA }, 5.0),
        ] {
            for split in [
                &[0.5, 0.5][..],
                &[0.25, 0.75],
                &[0.75, 0.25],
                &[1.0 / 3.0, 2.0 / 3.0],
                &[0.25, 0.25, 0.25, 0.25],
                &[1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0],
                &[1.0],
            ] {
                let e = edges(split, area, gap);
                assert_eq!(e[0].0 - area.x, gap, "{split:?} in {area:?}: left edge");
                assert_eq!(
                    area.x + area.w - e[e.len() - 1].1,
                    gap,
                    "{split:?}: right edge"
                );
                for pair in e.windows(2) {
                    assert_eq!(pair[1].0 - pair[0].1, gap, "{split:?}: between");
                }
            }
        }
    }

    #[test]
    fn quarters_halves_and_three_quarters_share_one_grid() {
        let area = Rect { w: 1887.0, ..AREA };
        let quarters = edges(&[0.25; 4], area, 4.0);
        let halves = edges(&[0.5, 0.5], area, 4.0);
        let quarter_three = edges(&[0.25, 0.75], area, 4.0);
        let three_quarter = edges(&[0.75, 0.25], area, 4.0);
        assert_eq!(halves[0].1, quarters[1].1);
        assert_eq!(halves[1].0, quarters[2].0);
        assert_eq!(quarter_three[0], quarters[0]);
        assert_eq!(quarter_three[1].1, quarters[3].1);
        assert_eq!(three_quarter[0].1, quarters[2].1);
        let thirds = edges(&[1.0 / 3.0; 3], area, 4.0);
        let third_two = edges(&[1.0 / 3.0, 2.0 / 3.0], area, 4.0);
        assert_eq!(third_two[0], thirds[0]);
        assert_eq!(third_two[1].1, thirds[2].1);
    }

    #[test]
    fn a_column_scrolled_to_the_start_sits_one_gap_in() {
        let cols = [(1, 0.0, 0.5), (2, 0.5, 0.25), (3, 0.75, 0.75)];
        let at = |scroll, id| {
            column_rects(&cols, scroll, AREA, 4.0)
                .into_iter()
                .find(|(t, _)| *t == id)
                .map(|(_, r)| r)
                .unwrap()
        };
        assert_eq!(at(0.5, 2).x, AREA.x + 4.0);
        let r = at(0.5, 3);
        assert_eq!(AREA.x + AREA.w - (r.x + r.w), 4.0);
    }

    #[test]
    fn columns_scrolled_out_of_view_are_dropped() {
        let cols = [(1, 0.0, 0.5), (2, 0.5, 0.5), (3, 1.0, 0.5), (4, 1.5, 1.0)];
        let ids = |scroll| -> Vec<ToplevelId> {
            column_rects(&cols, scroll, AREA, 4.0)
                .into_iter()
                .map(|(t, _)| t)
                .collect()
        };
        assert_eq!(ids(0.0), vec![1, 2]);
        assert_eq!(ids(0.5), vec![2, 3]);
        assert_eq!(ids(0.75), vec![2, 3, 4], "a partly visible one stays");
        assert_eq!(ids(1.5), vec![4]);
    }
}
