//! Wide outputs: at the app level a workspace's windows tile as columns
//! beside a rail that carries the workspace dots. The focused column is the
//! foreground app, drawn and fed input at its column's origin; the others are
//! drawn beside it and take the focus on a press. A column can hold a
//! vertical split: windows stacked top to bottom, sharing its height evenly.

use crate::switcher::CardRect;
use crate::ui_state::{self, transition, ToplevelId, UiEvent, UiState};
use crate::workspaces::Tile;
use crate::State;
use sc_anim::Spring;
use sc_config::style::GAP as GAP_LOGICAL;
use sc_input::fingers::Moving;
use sc_layout::Rect;

/// Scrim over the columns that don't have the focus.
const UNFOCUSED_DIM: f32 = 0.25;
/// Logical px the view moves per unaccelerated touchpad unit (1/1000 inch)
/// at `swipe_speed = 1`. Unaccelerated so a distance always moves the same.
const SWIPE_GAIN: f64 = 2.0;
/// Fingers resting this long before lifting carry no velocity.
const STILL_MS: u32 = 50;
/// Logical px a swipe travels before it is taken as sideways or up and down.
const AXIS_LOCK: f64 = 8.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Axis {
    Columns,
    Rows,
    /// The fingers part or close: nothing follows them, and parted far
    /// enough they toggle fullscreen as they lift.
    Spread,
}

/// Fingers swiping on the touchpad or the screen. It goes one way for as
/// long as they are down: sideways through the columns, or up and down
/// between workspaces.
#[derive(Clone, Copy, Debug)]
pub struct Swiping {
    axis: Option<Axis>,
    /// How far the fingers have taken the content, in px right and down.
    travel: (f32, f32),
    /// Px a second.
    velocity: (f32, f32),
    /// `Fingers::spread`, of fingers on the screen.
    spread: f32,
    time: u32,
    /// Where the view was caught and is now: its left edge in area widths
    /// through the columns, its offset in view heights between workspaces,
    /// there before any resistance.
    start: f32,
    at: f32,
}

impl Swiping {
    /// The view's left edge while it is under the fingers.
    fn scroll(&self) -> Option<f32> {
        (self.axis == Some(Axis::Columns)).then_some(self.at)
    }
}

/// How the rail lies: down the left of a wide output with the workspace
/// dots, or along the top of a phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RailForm {
    Column,
    Bar,
}

/// The rail as drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Rail {
    pub form: RailForm,
    /// Across its strip in physical px: a column's width, a bar's height.
    pub breadth: f32,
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
    top: Spring,
    height: Spring,
}

impl Motion {
    fn springs(&mut self) -> [&mut Spring; 4] {
        [
            &mut self.left,
            &mut self.width,
            &mut self.top,
            &mut self.height,
        ]
    }
}

/// Stiffer than the zoom: columns settle in about 0.3 s.
fn quick(value: f32) -> Spring {
    Spring {
        stiffness: 900.0,
        damping: 60.0,
        ..Spring::new(value)
    }
}

/// Where each window is drawn: it follows its place in the layout on a
/// spring, along the row and down its column's stack, and a newly mapped
/// window opens out from nothing at its slot.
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

    /// The windows `targets` gives another size than they were last stepped
    /// toward: a column's width changed, or its stack grew or shrank.
    pub fn resized(&self, row: usize, targets: &[Tile]) -> Vec<ToplevelId> {
        if self.row != Some(row) {
            return Vec::new();
        }
        let differs = |t: &&Tile| {
            let was = self.cols.iter().find(|(c, _)| *c == t.id);
            was.is_some_and(|(_, m)| m.width.target != t.width || m.height.target != t.height)
        };
        targets.iter().filter(differs).map(|t| t.id).collect()
    }

    /// Steps toward `targets` and gives where each window is now. Another
    /// row starts in place.
    pub fn step(&mut self, row: usize, targets: &[Tile], dt: f32) -> Vec<Tile> {
        let old = if self.row == Some(row) {
            std::mem::take(&mut self.cols)
        } else {
            Vec::new()
        };
        self.row = Some(row);
        let mut out = Vec::with_capacity(targets.len());
        self.cols = targets
            .iter()
            .map(|&target| {
                let Tile {
                    id, left, width, ..
                } = target;
                let arriving = self.arriving.iter().position(|&a| a == id);
                let from = arriving
                    .map(|i| self.arriving.swap_remove(i))
                    .map_or(width, |_| 0.0);
                let mut m = match old.iter().find(|(c, _)| *c == id) {
                    Some(&(_, m)) => m,
                    None => Motion {
                        left: quick(left),
                        width: quick(from),
                        top: quick(target.top),
                        height: quick(target.height),
                    },
                };
                let targets = [left, width, target.top, target.height];
                for (s, target) in m.springs().into_iter().zip(targets) {
                    s.retarget(target);
                    if !s.step(dt) {
                        s.value = target;
                        s.velocity = 0.0;
                    }
                }
                out.push(Tile {
                    id,
                    left: m.left.value,
                    width: m.width.value,
                    top: m.top.value,
                    height: m.height.value,
                });
                (id, m)
            })
            .collect();
        out
    }

    pub fn is_settled(&self) -> bool {
        let settled = |m: &Motion| {
            m.left.is_settled()
                && m.width.is_settled()
                && m.top.is_settled()
                && m.height.is_settled()
        };
        self.cols.iter().all(|(_, m)| settled(m))
    }
}

/// A change of workspace under the columns: the new row comes in from
/// below (going down) or above, and the old one leaves the other way.
#[derive(Clone, Debug)]
pub struct RowSlide {
    leaving: Vec<(ToplevelId, Rect)>,
    dir: f32,
    offset: Spring,
    /// Under the fingers: nothing moves by itself.
    held: bool,
}

impl Default for RowSlide {
    fn default() -> Self {
        Self {
            leaving: Vec::new(),
            dir: 0.0,
            offset: Spring::new(0.0),
            held: false,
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
        self.held = false;
        self.offset = Self::spring(dir);
    }

    fn spring(from: f32) -> Spring {
        let mut s = Spring {
            stiffness: 1600.0,
            damping: 80.0,
            ..Spring::new(from)
        };
        s.retarget(0.0);
        s
    }

    /// Whether the fingers hold the row with the one on `side` uncovered:
    /// +1 the one above, the row being pulled down, -1 the one below.
    pub fn holds(&self, side: f32) -> bool {
        self.held && self.dir == side
    }

    pub fn is_held(&self) -> bool {
        self.held
    }

    /// The fingers hold the row `at` view heights from its place, over
    /// `uncovered`, the row on that side where it rests; `None` keeps the
    /// one already there.
    pub fn hold(&mut self, at: f32, side: f32, uncovered: Option<Vec<(ToplevelId, Rect)>>) {
        if let Some(rects) = uncovered {
            self.leaving = rects;
        }
        self.dir = side;
        self.held = true;
        self.offset = Self::spring(at);
    }

    /// The fingers let go at `velocity` view heights a second: the row
    /// carries on from there to its place.
    pub fn release(&mut self, velocity: f32) {
        self.held = false;
        self.offset.velocity = velocity;
    }

    /// The row just started coming in was already `by` view heights along
    /// under the fingers, moving at `velocity`.
    pub fn carry(&mut self, by: f32, velocity: f32) {
        self.offset.value += by;
        self.offset.velocity = velocity;
    }

    /// View heights the row is from its place.
    pub fn offset(&self) -> f32 {
        self.offset.value
    }

    pub fn step(&mut self, dt: f32) {
        if !self.held && !self.offset.step(dt) {
            self.offset = Spring::new(0.0);
            self.leaving.clear();
        }
    }

    /// Nothing left to animate; a held row waits for the fingers.
    pub fn is_settled(&self) -> bool {
        self.held || self.offset.is_settled()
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

/// The top and bottom edge of a window whose tile is `top`, `height` of
/// its column's stack, in an area from `y` and `h` high. The stack's
/// windows are one `gap` apart, as columns are, and one from the area's
/// edges; a window alone in its column takes the whole height.
pub fn stack_edges(y: f32, h: f32, gap: f32, top: f32, height: f32) -> (f32, f32) {
    let gap = gap.round();
    let pitch = h - gap;
    let y0 = y + gap + top * pitch;
    // A window opening from nothing is shorter than its gap.
    (
        y0.round(),
        (y0 + height * pitch - gap).round().max(y0.round()),
    )
}

/// Rects of the windows of the columns at least partly inside `area`.
/// `scroll` is the view's left edge.
pub fn column_rects(cols: &[Tile], scroll: f32, area: Rect, gap: f32) -> Vec<(ToplevelId, Rect)> {
    let gap = gap.round();
    let pitch = area.w - gap;
    cols.iter()
        .map(|t| {
            let x = area.x + gap + (t.left - scroll) * pitch;
            // A column opening from nothing is narrower than its gap.
            let (x0, x1) = (
                x.round(),
                (x + t.width * pitch - gap).round().max(x.round()),
            );
            let (y0, y1) = stack_edges(area.y, area.h, gap, t.top, t.height);
            let rect = Rect {
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
            };
            (t.id, rect)
        })
        .filter(|(_, r)| r.x < area.x + area.w && r.x + r.w > area.x)
        .collect()
}

impl State {
    pub(crate) fn columns_mode(&self) -> bool {
        // `rotation`, not the view's: a lock's turn back resizes no window.
        // Without `rotate_ui` only a fullscreen app turns, and the shell
        // stays as mounted.
        let (w, h) = if self.layout.turns() && self.rotate_ui {
            self.rotation.app_size(self.panel_size)
        } else {
            self.panel_size
        };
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

    /// A wide output's rail is a column beside its columns; a phone's is a
    /// bar, however it is held.
    pub(crate) fn rail_form(&self) -> RailForm {
        if self.columns_mode() {
            RailForm::Column
        } else {
            RailForm::Bar
        }
    }

    /// Keeps the bar's strip clear of windows, and gives it back on a wide
    /// output, whose rail is beside them.
    pub(crate) fn sync_rail_bar(&mut self) {
        if self.set_rail_bar() {
            self.reconfigure_toplevels(self.layers.settled_usable(), true);
            self.reconstrain_popups();
        }
    }

    /// Returns true if it changed; the caller must reconfigure toplevels.
    pub(crate) fn set_rail_bar(&mut self) -> bool {
        let bar = match self.rail_form() {
            RailForm::Column => 0,
            RailForm::Bar => sc_config::style::RAIL_BAR as i32,
        };
        self.layers.set_rail_bar(bar, self.dpi)
    }

    /// Where a press is the rail's: anywhere on it, or on the dots when a
    /// bar docked there has the rest.
    pub(crate) fn on_rail(&self, x: f32, y: f32) -> bool {
        let docked = self.layers.usable(self.dpi).x > 0.0;
        let shell = |s: &Self| {
            s.rail_dot_at(x, y).is_some() || s.drawer_icon_at(x, y).is_some() || s.clock_at(x, y)
        };
        self.rail_column()
            .is_some_and(|r| r.contains(x, y) && (!docked || shell(self)))
    }

    /// The workspace whose dot's line is under (`x`, `y`).
    pub(crate) fn rail_dot_at(&self, x: f32, y: f32) -> Option<usize> {
        use sc_config::style::rail::{DOTS_TOP, LINE};
        self.rail_column().filter(|r| r.contains(x, y))?;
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
        let form = self.rail_form();
        // Arranging Home, the bar's strip is the buttons'.
        if form == RailForm::Bar && self.arrange.is_some() {
            return None;
        }
        let (rows, (current, _)) = self.workspaces.marks();
        let now = std::time::Instant::now();
        let marks = self.rex_marks(now);
        let breathing = form == RailForm::Column && marks.iter().flatten().any(Mark::breathes);
        Some(Rail {
            form,
            breadth: match form {
                RailForm::Column => r.w,
                RailForm::Bar => r.h,
            },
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
        self.sync_rail_bar();
        let shown = self.rail_rect().is_some();
        if self.rail_status.poll(std::time::Instant::now(), shown) {
            self.needs_render = true;
        }
        self.poll_drawer(shown);
    }

    /// The rail's strip, while it is shown: everywhere but over a
    /// fullscreen window.
    pub(crate) fn rail_rect(&self) -> Option<Rect> {
        let (w, h) = self.output_size_f();
        let (w, h) = match self.rail_form() {
            RailForm::Column => (self.rail_width(), h),
            RailForm::Bar => (w, sc_config::style::RAIL_BAR * self.dpi as f32),
        };
        let at = |w, h| Rect {
            x: 0.0,
            y: 0.0,
            w,
            h,
        };
        (!self.foreground_is_fullscreen()).then(|| at(w, h))
    }

    /// The rail as a column, which has the workspace dots, the clock's
    /// drawer and the icons' drawers beside it.
    pub(crate) fn rail_column(&self) -> Option<Rect> {
        self.rail_rect()
            .filter(|_| self.rail_form() == RailForm::Column)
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

    /// Logical size a non-fullscreen window is configured to: its share of
    /// its column on a wide output, else the usable area.
    pub(crate) fn window_logical(&self, tid: Option<ToplevelId>, usable: Rect) -> (i32, i32) {
        if !self.columns_mode() {
            return self.maximized_logical(usable);
        }
        let area = self.columns_area(usable);
        let gap = (GAP_LOGICAL * self.dpi as f32).round();
        // A window not yet in a workspace gets the default width.
        let frac = tid.map_or(0.5, |t| self.workspaces.width(t));
        let (place, of) = tid.map_or((0, 1), |t| self.workspaces.stack(t));
        let share = 1.0 / of as f32;
        let (y0, y1) = stack_edges(area.y, area.h, gap, place as f32 * share, share);
        let px = |v: f32| (v as f64 / self.dpi).round() as i32;
        let band = tid.map_or(0.0, |t| self.web_band(t));
        (px((area.w - gap) * frac - gap), px(y1 - y0 - band))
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
        if self.swiping.is_none() && self.row_slide.is_held() {
            // The swipe went without letting go.
            self.row_slide.release(0.0);
        }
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
        // Not for a window outside the workspaces: it has no column.
        let mut resized = Vec::new();
        let rects = match front.filter(|t| cols.iter().any(|c| c.id == *t)) {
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
                if let Some(at) = self.swiping.and_then(|s| s.scroll()) {
                    // Under the fingers; the spring takes over on release.
                    self.column_scroll = sc_anim::Spring::new(at);
                } else if !self.column_scroll.step(dt) {
                    // Settled is within a pixel or so; land on it.
                    self.column_scroll = sc_anim::Spring::new(scroll);
                }
                resized = self.column_motion.resized(row, &cols);
                let placed = self.column_motion.step(row, &cols, dt);
                let area = self.columns_area(self.layers.usable(self.dpi));
                let gap = GAP_LOGICAL * self.dpi as f32;
                self.row_slide.step(dt);
                let (_, h) = self.output_size_f();
                let dy = self.row_slide.incoming(h);
                let mut rects = column_rects(&placed, self.column_scroll.value, area, gap);
                let now = std::time::Instant::now();
                for (t, r) in &mut rects {
                    let band = self.web_band(*t).min(r.h);
                    r.y += dy + band;
                    r.h -= band;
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
                    self.swiping = self
                        .swiping
                        .filter(|s| matches!(s.axis, None | Some(Axis::Spread)));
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
        // A stack that grew or shrank changed the height of the rest.
        resized.retain(|t| shown(&self.columns, *t));
        for tid in arrived.into_iter().chain(resized) {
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
        if self.press_rail(x, y) || self.press_web_band(x, y) {
            return true;
        }
        let front = ui_state::desired_focus(&self.ui);
        match self.column_under(x, y).filter(|(t, _)| Some(*t) != front) {
            Some((tid, _)) => {
                self.raise_toplevel_centered(tid, true);
                self.needs_render = true;
                true
            }
            None => false,
        }
    }

    /// The window tiled there, and its top left corner.
    pub(crate) fn column_under(&self, x: f32, y: f32) -> Option<(ToplevelId, (f64, f64))> {
        let (tid, r) = self.columns.iter().find(|(_, r)| r.contains(x, y))?;
        Some((*tid, (f64::from(r.x), f64::from(r.y))))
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

    /// One column left or right in the workspace, stopping at its ends.
    /// Without columns, one window: every window is a screen of its own
    /// there, also those stacked in a column.
    pub(crate) fn window_step(&mut self, dx: i32) {
        match self.ui {
            // The deck runs right to left.
            UiState::Switcher { .. } => {
                transition(&mut self.ui, UiEvent::SwitcherStep { delta: -dx });
            }
            UiState::App { .. } => {
                let stepped = if self.columns_mode() {
                    self.workspaces.step_in_row(dx)
                } else {
                    self.workspaces.step_window(dx)
                };
                if let Some(tid) = stepped {
                    self.raise_toplevel_centered(tid, false);
                }
                self.show_minimap();
            }
            _ => {}
        }
        self.needs_render = true;
    }

    /// One window up or down the focused column's stack, and past its ends
    /// (and wherever there are no columns) to the workspace that way.
    pub(crate) fn window_step_in_column(&mut self, dy: i32) {
        let stacked = self.columns_mode() && matches!(self.ui, UiState::App { .. });
        match stacked
            .then(|| self.workspaces.step_in_column(dy))
            .flatten()
        {
            Some(tid) => {
                self.raise_toplevel_centered(tid, false);
                self.show_minimap();
            }
            None => self.workspace_step(dy, false),
        }
    }

    /// Moves the front window up or down its column's stack, and past its
    /// ends (and wherever there are no columns) to the workspace that way.
    pub(crate) fn move_window_in_column(&mut self, dy: i32) {
        let stacked = self.columns_mode() && matches!(self.ui, UiState::App { .. });
        if stacked && self.workspaces.move_focused_in_column(dy) {
            if let Some(id) = self.workspaces.focused() {
                self.rex_stacked(id);
            }
            self.show_minimap();
        } else {
            self.workspace_step(dy, true);
        }
    }

    /// The first window of the column to the right joins the bottom of the
    /// focused column: a vertical split. The focus stays.
    pub(crate) fn consume_window_into_column(&mut self) {
        if !self.columns_mode() || !matches!(self.ui, UiState::App { .. }) {
            return;
        }
        if let Some(tid) = self.workspaces.consume() {
            // One that was out of view is sized as it comes in.
            self.resize_if_stale(tid);
            self.rex_stacked(tid);
            self.show_minimap();
        }
    }

    /// The focused window leaves its column's stack for a column of its own
    /// directly to the right, keeping the focus.
    pub(crate) fn expel_window_from_column(&mut self) {
        if !self.columns_mode() || !matches!(self.ui, UiState::App { .. }) {
            return;
        }
        let stack = self
            .workspaces
            .focused()
            .map(|id| (id, self.workspaces.column_of(id)));
        if self.workspaces.expel() {
            if let Some((id, column)) = stack {
                self.rex_unstacked(id, &column);
            }
            self.show_minimap();
        }
    }

    /// Swaps the front column with its neighbour in the row, stopping at its
    /// ends. Without columns, the front window with the one beside it.
    pub(crate) fn move_window_in_row(&mut self, dx: i32) {
        if !matches!(self.ui, UiState::App { .. }) {
            return;
        }
        let columns = self.columns_mode();
        let passed = match columns {
            true => self.workspaces.move_focused_in_row(dx),
            false => self.workspaces.move_focused_window(dx),
        };
        if let Some((moved, passed)) = self.workspaces.focused().zip(passed) {
            match columns {
                true => self.rex_traded(moved, passed),
                false => self.rex_swapped(moved, passed),
            }
            self.rex_reordered(moved);
        }
        self.show_minimap();
    }

    /// True while that many fingers coming down begin a swipe: they are
    /// `swipe_fingers`, over the columns or an empty workspace.
    pub(crate) fn swipes(&self, fingers: u32) -> bool {
        let over = match self.ui {
            UiState::App { .. } => !self.columns.is_empty(),
            UiState::Home { .. } => self.columns_mode(),
            _ => false,
        };
        fingers == self.swipe.fingers && over
    }

    /// True while that many fingers coming down are the shell's: they swipe,
    /// or over an app they spread.
    pub(crate) fn gathers(&self, fingers: u32) -> bool {
        self.swipes(fingers)
            || (fingers == self.swipe.fingers && matches!(self.ui, UiState::App { .. }))
    }

    /// Which way the swipe goes is settled once the fingers have moved.
    pub(crate) fn swipe_begin(&mut self, fingers: u32, time: u32) {
        if self.gathers(fingers) {
            self.swiping = Some(Swiping {
                axis: None,
                travel: (0.0, 0.0),
                velocity: (0.0, 0.0),
                spread: 0.0,
                time,
                start: 0.0,
                at: 0.0,
            });
        }
    }

    pub(crate) fn swipe_spread(&mut self, spread: f32) {
        if let Some(s) = &mut self.swiping {
            s.spread = spread;
        }
    }

    /// The px a swipe of one column, and of one workspace, covers.
    fn swipe_spans(&self) -> (f32, f32) {
        let area = self.columns_area(self.layers.usable(self.dpi));
        let gap = (GAP_LOGICAL * self.dpi as f32).round();
        ((area.w - gap).max(1.0), self.output_size_f().1.max(1.0))
    }

    /// The fingers moved `dx`, `dy` touchpad units, unaccelerated, at `time`
    /// ms. With natural scrolling what is on screen moves with them;
    /// without, the view does.
    pub(crate) fn swipe_update(&mut self, dx: f64, dy: f64, time: u32) {
        let natural = self.pointers.touchpad.natural_scroll;
        let gain = SWIPE_GAIN * self.swipe.speed * self.dpi * if natural { 1.0 } else { -1.0 };
        self.swipe_move(((dx * gain) as f32, (dy * gain) as f32), time);
    }

    /// The fingers took what is on screen `by` px right and down, at `time`
    /// ms.
    pub(crate) fn swipe_move(&mut self, mut by: (f32, f32), time: u32) {
        let Some(mut s) = self.swiping else {
            return;
        };
        let (pitch, h) = self.swipe_spans();
        let dt = time.wrapping_sub(s.time) as f32 / 1000.0;
        if dt > 0.0 {
            s.velocity.0 = 0.5 * s.velocity.0 + 0.5 * by.0 / dt;
            s.velocity.1 = 0.5 * s.velocity.1 + 0.5 * by.1 / dt;
        }
        s.time = time;
        s.travel = (s.travel.0 + by.0, s.travel.1 + by.1);
        let axis = match s.axis {
            Some(Axis::Rows) if !self.row_slide.is_held() => {
                // Something else changed the workspace under the fingers.
                self.swiping = None;
                return;
            }
            Some(axis) => axis,
            None => {
                let (x, y) = s.travel;
                if f64::from(x.hypot(y).max(s.spread.abs())) < AXIS_LOCK * self.dpi {
                    self.swiping = Some(s);
                    return;
                }
                let clear = (self.swipe.threshold * self.dpi) as f32;
                let moving = if self.swipes(self.swipe.fingers) {
                    sc_input::fingers::moving(s.travel, s.spread, clear)
                } else {
                    Moving::Spreading
                };
                if moving != Moving::Swiping {
                    if moving == Moving::Spreading {
                        s.axis = Some(Axis::Spread);
                    }
                    self.swiping = Some(s);
                    return;
                }
                // The view is caught where it is, mid-flight too, and
                // follows from where the fingers came down.
                by = s.travel;
                let axis = if x.abs() >= y.abs() {
                    s.start = self.column_scroll.value;
                    Axis::Columns
                } else {
                    s.start = self.row_slide.offset();
                    Axis::Rows
                };
                s.at = s.start;
                s.axis = Some(axis);
                axis
            }
        };
        match axis {
            Axis::Spread => {}
            Axis::Columns => s.at = self.workspaces.swipe_by(s.at, -by.0 / pitch),
            Axis::Rows => {
                s.at = (s.at + by.1 / h).clamp(-1.0, 1.0);
                self.hold_rows(s.at);
            }
        }
        self.swiping = Some(s);
        self.needs_render = true;
    }

    /// The row `at` view heights off its place under the fingers.
    fn hold_rows(&mut self, at: f32) {
        use crate::workspaces::stretch;
        let side = if at == 0.0 {
            self.row_slide.dir.signum()
        } else {
            at.signum()
        };
        let other = self.workspaces.neighbour(-(side as i32));
        let shown = match other {
            Some(_) => at,
            None => side * stretch(at.abs()),
        };
        let uncovered = (!self.row_slide.holds(side)).then(|| match other {
            Some(row) => {
                let center = self.center_focused_column;
                let (cols, scroll) = self.workspaces.columns_of(row, center);
                let area = self.columns_area(self.layers.usable(self.dpi));
                column_rects(&cols, scroll, area, GAP_LOGICAL * self.dpi as f32)
            }
            None => Vec::new(),
        });
        self.row_slide.hold(shown, side, uncovered);
    }

    /// The fingers lifted at `time` ms: the focus or the workspace goes the
    /// swipe's way, carrying on at the fingers' speed. A short, slow or
    /// cancelled swipe springs back.
    pub(crate) fn swipe_end(&mut self, cancelled: bool, time: u32) {
        let Some(s) = self.swiping.take() else {
            return;
        };
        let Some(axis) = s.axis else {
            return;
        };
        self.needs_render = true;
        let (pitch, h) = self.swipe_spans();
        // Fingers that stopped before lifting threw nothing.
        let thrown = !cancelled && time.wrapping_sub(s.time) <= STILL_MS;
        let threshold = (self.swipe.threshold * self.dpi) as f32;
        match axis {
            Axis::Spread => {
                if !cancelled && s.spread >= threshold {
                    self.toggle_fullscreen();
                }
            }
            Axis::Columns => {
                let velocity = if thrown { -s.velocity.0 / pitch } else { 0.0 };
                self.column_scroll = sc_anim::Spring::new(s.at);
                self.column_scroll.velocity = velocity;
                if cancelled {
                    return;
                }
                let center = self.center_focused_column;
                let moved = s.at - s.start;
                let commit = threshold / pitch;
                let settled = self
                    .workspaces
                    .settle_swipe(s.at, moved, velocity, commit, center);
                let Some(tid) = settled else {
                    return;
                };
                if ui_state::desired_focus(&self.ui) != Some(tid) {
                    self.raise_toplevel_centered(tid, false);
                }
            }
            Axis::Rows => {
                if !self.row_slide.is_held() {
                    return;
                }
                let velocity = if thrown { s.velocity.1 / h } else { 0.0 };
                let dy = -(self.row_slide.dir as i32);
                let leaves = !cancelled
                    && self.workspaces.neighbour(dy).is_some()
                    && crate::workspaces::row_swipe_leaves(
                        s.at,
                        s.at - s.start,
                        velocity,
                        threshold / h,
                    );
                if !leaves {
                    self.row_slide.release(velocity);
                    return;
                }
                // The slide takes the columns from where they rest and
                // carries on from where the fingers left them.
                let at = self.row_slide.offset();
                let (_, view) = self.output_size_f();
                let held = self.row_slide.incoming(view);
                for (_, r) in &mut self.columns {
                    r.y -= held;
                }
                let from = self.workspaces.marks().1 .0;
                self.workspace_step(dy, false);
                if self.workspaces.marks().1 .0 != from {
                    self.row_slide.carry(at, velocity);
                } else {
                    self.row_slide.release(velocity);
                }
            }
        }
    }

    /// Sizes every window of `tid`'s column to it.
    fn resize_column(&mut self, tid: ToplevelId) {
        for tid in self.workspaces.column_of(tid) {
            self.resize_if_stale(tid);
        }
    }

    /// The front column's next preset width.
    pub(crate) fn cycle_column_width(&mut self) {
        let Some(tid) = ui_state::desired_focus(&self.ui) else {
            return;
        };
        self.workspaces.cycle_width(tid);
        self.resize_column(tid);
        self.needs_render = true;
    }

    /// The front column the whole width, and back to the width it had.
    pub(crate) fn toggle_maximize_column_width(&mut self) {
        let Some(tid) = ui_state::desired_focus(&self.ui) else {
            return;
        };
        self.workspaces.toggle_maximize_width(tid);
        self.resize_column(tid);
        self.needs_render = true;
    }

    /// The front column one step wider or narrower.
    pub(crate) fn step_column_width(&mut self, grow: bool) {
        let Some(tid) = ui_state::desired_focus(&self.ui) else {
            return;
        };
        self.workspaces.step_width(tid, grow);
        self.resize_column(tid);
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
            form: RailForm::Column,
            breadth: 64.0,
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
            form: RailForm::Column,
            breadth: 64.0,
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

    fn settle(m: &mut ColumnMotion, row: usize, cols: &[Tile]) {
        for _ in 0..200 {
            m.step(row, cols, 1.0 / 60.0);
        }
        assert!(m.is_settled());
    }

    #[test]
    fn an_arriving_window_opens_out_at_its_slot_and_its_neighbours_make_room() {
        let mut m = ColumnMotion::default();
        settle(
            &mut m,
            0,
            &[Tile::column(1, 0.0, 0.5), Tile::column(2, 0.5, 0.5)],
        );
        m.arrive(3);
        let first = m.step(
            0,
            &[
                Tile::column(1, 0.0, 0.5),
                Tile::column(3, 0.5, 0.5),
                Tile::column(2, 1.0, 0.5),
            ],
            1.0 / 60.0,
        );
        let Tile { left, width, .. } = first[1];
        assert_eq!(left, 0.5, "in its slot from the start");
        assert!(width > 0.0 && width < 0.1, "from nothing");
        let Tile { left, .. } = first[2];
        assert!(
            (left - (0.5 + width)).abs() < 1e-4,
            "the neighbour keeps to its edge"
        );
        settle(
            &mut m,
            0,
            &[
                Tile::column(1, 0.0, 0.5),
                Tile::column(3, 0.5, 0.5),
                Tile::column(2, 1.0, 0.5),
            ],
        );
        let last = m.step(
            0,
            &[
                Tile::column(1, 0.0, 0.5),
                Tile::column(3, 0.5, 0.5),
                Tile::column(2, 1.0, 0.5),
            ],
            0.0,
        );
        assert_eq!(
            last,
            vec![
                Tile::column(1, 0.0, 0.5),
                Tile::column(3, 0.5, 0.5),
                Tile::column(2, 1.0, 0.5)
            ]
        );
    }

    #[test]
    fn a_window_that_was_already_there_does_not_open_out() {
        let mut m = ColumnMotion::default();
        let out = m.step(0, &[Tile::column(1, 0.0, 0.5)], 1.0 / 60.0);
        assert_eq!(out, vec![Tile::column(1, 0.0, 0.5)]);
    }

    #[test]
    fn another_workspace_starts_in_place() {
        let mut m = ColumnMotion::default();
        settle(
            &mut m,
            0,
            &[Tile::column(1, 0.0, 0.5), Tile::column(2, 0.5, 0.5)],
        );
        let out = m.step(1, &[Tile::column(2, 0.0, 0.5)], 1.0 / 60.0);
        assert_eq!(out, vec![Tile::column(2, 0.0, 0.5)]);
    }

    #[test]
    fn a_forgotten_window_does_not_open_out_later() {
        let mut m = ColumnMotion::default();
        m.arrive(4);
        m.forget(4);
        assert_eq!(
            m.step(0, &[Tile::column(4, 0.0, 0.5)], 1.0 / 60.0)[0].width,
            0.5
        );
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
    fn a_held_row_waits_for_the_fingers_and_carries_on_when_let_go() {
        let r = Rect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 800.0,
        };
        let mut slide = RowSlide::default();
        slide.hold(-0.25, -1.0, Some(vec![(7, r)]));
        assert!(slide.holds(-1.0) && !slide.holds(1.0));
        slide.step(1.0);
        assert_eq!(slide.incoming(800.0), -200.0, "where the fingers put it");
        assert_eq!(slide.leaving(800.0, &[])[0].1.y, 600.0, "the row below");
        slide.hold(-0.5, -1.0, None);
        assert_eq!(slide.leaving(800.0, &[])[0].1.y, 400.0);
        assert!(slide.is_settled(), "no frames while the fingers rest");
        slide.release(-8.0);
        assert!(!slide.is_held() && !slide.is_settled());
        slide.step(1.0 / 120.0);
        assert!(slide.offset() < -0.5, "still going the fingers' way");
        for _ in 0..120 {
            slide.step(1.0 / 60.0);
        }
        assert!(slide.is_settled() && slide.leaving(800.0, &[]).is_empty());
        assert_eq!(slide.incoming(800.0), 0.0);
    }

    #[test]
    fn a_row_let_go_past_the_threshold_comes_in_from_where_it_was() {
        let mut slide = RowSlide::default();
        slide.hold(-0.25, -1.0, Some(Vec::new()));
        let at = slide.offset();
        slide.start(Vec::new(), 1.0);
        slide.carry(at, -2.0);
        assert!(!slide.is_held());
        assert_eq!(
            slide.incoming(800.0),
            600.0,
            "the row below, where it showed"
        );
        slide.step(1.0 / 120.0);
        assert!(slide.incoming(800.0) < 600.0);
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
        let cols = [Tile::column(7, 0.0, 0.5), Tile::column(8, 0.5, 0.5)];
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
                Tile::column(i as ToplevelId, left - w, w)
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
        let cols = [
            Tile::column(1, 0.0, 0.5),
            Tile::column(2, 0.5, 0.25),
            Tile::column(3, 0.75, 0.75),
        ];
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
        let cols = [
            Tile::column(1, 0.0, 0.5),
            Tile::column(2, 0.5, 0.5),
            Tile::column(3, 1.0, 0.5),
            Tile::column(4, 1.5, 1.0),
        ];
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

    /// 1 and 2 stacked in the first half, 3 beside them.
    fn split(top: f32) -> [Tile; 3] {
        let half = |id, top| Tile {
            id,
            left: 0.0,
            width: 0.5,
            top,
            height: 0.5,
        };
        [half(1, top), half(2, top + 0.5), Tile::column(3, 0.5, 0.5)]
    }

    #[test]
    fn a_stack_splits_its_column_s_height_with_the_same_gap_between() {
        let rects = column_rects(&split(0.0), 0.0, AREA, 4.0);
        let at = |x, y, h| Rect { x, y, w: 494.0, h };
        assert_eq!(
            rects,
            vec![
                (1, at(36.0, 4.0, 394.0)),
                (2, at(36.0, 402.0, 394.0)),
                (3, at(534.0, 4.0, 792.0)),
            ]
        );
    }

    #[test]
    fn every_stack_fills_its_column_with_one_gap_everywhere() {
        for (h, gap) in [(800.0, 4.0), (1333.0, 5.0), (1079.0, 6.0)] {
            for n in 1..=5 {
                let share = 1.0 / n as f32;
                let edges: Vec<(f32, f32)> = (0..n)
                    .map(|i| stack_edges(10.0, h, gap, i as f32 * share, share))
                    .collect();
                assert_eq!(edges[0].0, 10.0 + gap, "{n} in {h}: top");
                assert_eq!(edges[n - 1].1, 10.0 + h - gap, "{n} in {h}: bottom");
                for pair in edges.windows(2) {
                    assert_eq!(pair[1].0 - pair[0].1, gap, "{n} in {h}: between");
                }
                let heights = edges.iter().map(|(y0, y1)| y1 - y0);
                let (min, max) =
                    heights.fold((f32::MAX, 0.0_f32), |(a, b), h| (a.min(h), b.max(h)));
                assert!(max - min <= 1.0, "{n} in {h}: even to the pixel");
            }
        }
    }

    #[test]
    fn a_window_alone_in_its_column_takes_the_height_it_always_had() {
        assert_eq!(stack_edges(0.0, 800.0, 4.0, 0.0, 1.0), (4.0, 796.0));
        assert_eq!(
            stack_edges(0.0, 800.0, 4.0, 0.0, 0.0),
            (4.0, 4.0),
            "from nothing"
        );
    }

    #[test]
    fn a_window_joining_a_stack_slides_under_it_as_the_stack_makes_room() {
        let mut m = ColumnMotion::default();
        let apart = [Tile::column(1, 0.0, 0.5), Tile::column(2, 0.5, 0.5)];
        settle(&mut m, 0, &apart);
        let [one, two, _] = split(0.0);
        let stacked = [one, two];
        assert_eq!(
            m.resized(0, &stacked),
            vec![1, 2],
            "both get half the height"
        );
        let first = m.step(0, &stacked, 1.0 / 60.0);
        assert!(first[0].height < 1.0 && first[0].height > 0.5, "shrinking");
        assert!(
            first[1].left > 0.0 && first[1].left < 0.5,
            "on its way left"
        );
        assert!(first[1].top > 0.0 && first[1].top < 0.5, "and down");
        assert!(!m.is_settled());
        settle(&mut m, 0, &stacked);
        assert_eq!(m.step(0, &stacked, 0.0), stacked.to_vec());
        assert!(m.resized(0, &stacked).is_empty(), "nothing changed since");
        // Pulled out again: both are resized back.
        assert_eq!(m.resized(0, &apart), vec![1, 2]);
    }

    #[test]
    fn a_column_s_new_width_resizes_every_window_in_it_and_no_other() {
        let mut m = ColumnMotion::default();
        settle(&mut m, 0, &split(0.0));
        let mut wider = split(0.0);
        wider[0].width = 1.0;
        wider[1].width = 1.0;
        wider[2].left = 1.0;
        assert_eq!(m.resized(0, &wider), vec![1, 2]);
        assert!(m.resized(1, &wider).is_empty(), "another row starts afresh");
        let mut with_new = split(0.0).to_vec();
        with_new.push(Tile::column(9, 1.0, 0.5));
        assert!(
            m.resized(0, &with_new).is_empty(),
            "a new window is sized as it arrives"
        );
    }
}
