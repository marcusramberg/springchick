#![forbid(unsafe_code)]

//! Home screen geometry and hit-testing: (output size, page, model) → rects.

pub mod library;
pub mod menu;
pub mod pip;

use sc_shell_model::{ShellModel, COLS, DOCK_CAP, PAGE_CAP, ROWS};

/// Which side of the focused window a new one opens on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Side {
    #[default]
    Right,
    Left,
}

/// Origin top-left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }

    pub fn intersects(&self, o: &Rect) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }

    pub fn center_x(&self) -> f32 {
        self.x + self.w / 2.0
    }

    pub fn center_y(&self) -> f32 {
        self.y + self.h / 2.0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct IconSlot {
    pub app_id: String,
    pub icon_rect: Rect,
    pub label_rect: Rect,
    /// Arrange-mode remove badge, centered on the icon's top-left corner.
    pub badge_rect: Rect,
    /// Running indicator; drawn only, never hit-tested.
    pub dot_rect: Rect,
}

impl IconSlot {
    /// Same size, icon moved to (`cx`, `cy`).
    pub fn centered_at(&self, cx: f32, cy: f32) -> IconSlot {
        let (dx, dy) = (
            cx - self.icon_rect.center_x(),
            cy - self.icon_rect.center_y(),
        );
        let mv = |r: Rect| Rect {
            x: r.x + dx,
            y: r.y + dy,
            ..r
        };
        IconSlot {
            app_id: self.app_id.clone(),
            icon_rect: mv(self.icon_rect),
            label_rect: mv(self.label_rect),
            badge_rect: mv(self.badge_rect),
            dot_rect: mv(self.dot_rect),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub grid: Vec<IconSlot>,
    pub dock: Vec<IconSlot>,
    pub dots_rect: Rect,
    pub bar_rect: Rect,
    pub page_count: usize,
    /// Full-width strip behind the dock icons.
    pub dock_zone: Rect,
    /// Arrange-mode buttons, in the top band where the status bar is hidden.
    pub add_button: Rect,
    pub done_button: Rect,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    GridIcon { app_id: String, index: usize },
    DockIcon { app_id: String, index: usize },
    Bar,
    RemoveBadge { app_id: String },
    AddButton,
    DoneButton,
    Miss,
}

// Fractions of output dimensions.

/// Status bar area.
const TOP_PAD: f32 = 0.04;
const BAR_HEIGHT: f32 = 0.03;
/// Of the short edge, so the compositor (physical px) and the lock screen
/// (logical) draw one pill.
const PILL_HEIGHT: f32 = 0.01;
const PILL_WIDTH: f32 = 0.35;
const DOCK_HEIGHT: f32 = 0.10;
const DOTS_HEIGHT: f32 = 0.02;
/// Each side.
const H_MARGIN: f32 = 0.04;
/// Of the short edge.
const BUTTON_INSET: f32 = 0.01;
/// Of cell width.
const ICON_SIZE_FRAC: f32 = 0.62;
/// Of cell height.
const LABEL_HEIGHT_FRAC: f32 = 0.18;
/// Gap below a label, as a fraction of the icon+label band.
const CELL_V_PAD_FRAC: f32 = 0.18;

/// Fits both the cell width and the band shared with the label. Width alone
/// overflows on cells wider than tall (4x6 on a portrait phone), and the
/// label gets painted over by the next row.
fn fit_icon_size(cell_w: f32, band_h: f32, label_h: f32) -> f32 {
    let available = band_h - label_h - band_h * CELL_V_PAD_FRAC;
    (cell_w * ICON_SIZE_FRAC).min(available).max(0.0)
}

/// Off the long edge, so a landscape dock keeps a portrait-sized band.
fn dock_band_h(width: f32, height: f32) -> f32 {
    width.max(height) * DOCK_HEIGHT
}

/// The shell's own strips over Home, px, where it has them: the rail's bar
/// along the top, and along the bottom the foot that takes the pill band's
/// place.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Chrome {
    pub top: f32,
    pub foot: f32,
}

impl Chrome {
    /// What Home keeps clear along the bottom: the foot, or the pill's band.
    pub fn band(self, width: f32, height: f32) -> Rect {
        if self.foot <= 0.0 {
            return bar_rect(width, height);
        }
        Rect {
            x: 0.0,
            y: height - self.foot,
            w: width,
            h: self.foot,
        }
    }
}

pub fn bar_rect(width: f32, height: f32) -> Rect {
    Rect {
        x: 0.0,
        y: height * (1.0 - BAR_HEIGHT),
        w: width,
        h: height * BAR_HEIGHT,
    }
}

pub fn pill_rect(width: f32, height: f32) -> Rect {
    let bar = bar_rect(width, height);
    let (w, h) = (width * PILL_WIDTH, width.min(height) * PILL_HEIGHT);
    Rect {
        x: (width - w) / 2.0,
        y: bar.y + (bar.h - h) / 2.0,
        w,
        h,
    }
}

/// The pill inside a card's bottom bar band, scaled with the card so it
/// doesn't jump as the card returns to fullscreen.
pub fn pill_under(card: Rect, width: f32, height: f32) -> Rect {
    let scale = if width > 0.0 { card.w / width } else { 1.0 };
    let pill_w = card.w * PILL_WIDTH;
    let band = height * BAR_HEIGHT * scale;
    let pill_h = width.min(height) * PILL_HEIGHT * scale;
    Rect {
        x: card.x + (card.w - pill_w) / 2.0,
        y: card.y + card.h - band + (band - pill_h) / 2.0,
        w: pill_w,
        h: pill_h,
    }
}

struct GridMetrics {
    dock_top: f32,
    dots_top: f32,
    grid_left: f32,
    grid_top: f32,
    cell_w: f32,
    cell_h: f32,
    icon_size: f32,
    label_h: f32,
    cols: usize,
}

fn grid_metrics(width: f32, height: f32, chrome: Chrome) -> GridMetrics {
    let dock_top = chrome.band(width, height).y - dock_band_h(width, height);
    let grid_top = (height * TOP_PAD).max(chrome.top);
    let dots_top = dock_top - height * DOTS_HEIGHT;

    let grid_bottom = dots_top;
    let grid_height = grid_bottom - grid_top;

    let usable_width = width * (1.0 - 2.0 * H_MARGIN);
    let grid_left = width * H_MARGIN;

    // Landscape transposes the page: same PAGE_CAP and row-major order.
    let (cols, rows) = if width > height {
        (ROWS, COLS)
    } else {
        (COLS, ROWS)
    };
    let cell_w = usable_width / cols as f32;
    let cell_h = grid_height / rows as f32;
    let label_h = cell_h * LABEL_HEIGHT_FRAC;
    let icon_size = fit_icon_size(cell_w, cell_h, label_h);

    GridMetrics {
        dock_top,
        dots_top,
        grid_left,
        grid_top,
        cell_w,
        cell_h,
        icon_size,
        label_h,
        cols,
    }
}

fn grid_slot(gm: &GridMetrics, index: usize, x_offset: f32, app_id: String) -> IconSlot {
    let col = index % gm.cols;
    let row = index / gm.cols;
    let cell_x = gm.grid_left + col as f32 * gm.cell_w + x_offset;
    let cell_y = gm.grid_top + row as f32 * gm.cell_h;
    let icon_rect = Rect {
        x: cell_x + (gm.cell_w - gm.icon_size) / 2.0,
        y: cell_y + (gm.cell_h - gm.icon_size - gm.label_h) / 2.0,
        w: gm.icon_size,
        h: gm.icon_size,
    };
    let label_rect = Rect {
        x: cell_x,
        y: icon_rect.y + gm.icon_size,
        w: gm.cell_w,
        h: gm.label_h,
    };
    IconSlot {
        app_id,
        icon_rect,
        label_rect,
        badge_rect: badge_of(icon_rect),
        dot_rect: dot_of(icon_rect, label_rect, cell_y + gm.cell_h),
    }
}

fn badge_of(ir: Rect) -> Rect {
    let s = ir.w * 0.34;
    Rect {
        x: ir.x - s / 2.0,
        y: ir.y - s / 2.0,
        w: s,
        h: s,
    }
}

const DOT_SIZE_FRAC: f32 = 0.07;

/// Centered between the label and `bottom`; shrinks to fit a short dock band.
fn dot_of(icon: Rect, label: Rect, bottom: f32) -> Rect {
    let top = label.y + label.h;
    let space = (bottom - top).max(0.0);
    let s = (icon.w * DOT_SIZE_FRAC).min(space / 2.0);
    Rect {
        x: icon.center_x() - s / 2.0,
        y: top + (space - s) / 2.0,
        w: s,
        h: s,
    }
}

/// Global space: pages sit edge to edge, one `width` apart. Subtract
/// `page_scroll * width` for screen space.
pub fn global_slot_pos(
    page: usize,
    index: usize,
    width: f32,
    height: f32,
    chrome: Chrome,
) -> (f32, f32) {
    let gm = grid_metrics(width, height, chrome);
    let icon = grid_slot(&gm, index, page as f32 * width, String::new()).icon_rect;
    (icon.center_x(), icon.center_y())
}

/// `x` is screen-space.
pub fn nearest_grid_index(width: f32, height: f32, chrome: Chrome, x: f32, y: f32) -> usize {
    let gm = grid_metrics(width, height, chrome);
    let rows = PAGE_CAP / gm.cols;
    let col =
        (((x - gm.grid_left) / gm.cell_w).floor() as isize).clamp(0, gm.cols as isize - 1) as usize;
    let row =
        (((y - gm.grid_top) / gm.cell_h).floor() as isize).clamp(0, rows as isize - 1) as usize;
    row * gm.cols + col
}

pub fn nearest_dock_cell(width: f32, x: f32) -> usize {
    let left = width * H_MARGIN;
    let cell_w = width * (1.0 - 2.0 * H_MARGIN) / DOCK_CAP as f32;
    (((x - left) / cell_w).floor() as isize).clamp(0, DOCK_CAP as isize - 1) as usize
}

/// Same sizing as the grid, for icons in flight between slots.
pub fn slot_at_center(
    app_id: String,
    cx: f32,
    cy: f32,
    width: f32,
    height: f32,
    chrome: Chrome,
) -> IconSlot {
    let gm = grid_metrics(width, height, chrome);
    let icon_rect = Rect {
        x: cx - gm.icon_size / 2.0,
        y: cy - gm.icon_size / 2.0,
        w: gm.icon_size,
        h: gm.icon_size,
    };
    let label_rect = Rect {
        x: cx - gm.cell_w / 2.0,
        y: icon_rect.y + gm.icon_size,
        w: gm.cell_w,
        h: gm.label_h,
    };
    IconSlot {
        app_id,
        icon_rect,
        label_rect,
        badge_rect: badge_of(icon_rect),
        dot_rect: dot_of(
            icon_rect,
            label_rect,
            label_rect.y + label_rect.h + (gm.cell_h - gm.icon_size - gm.label_h) / 2.0,
        ),
    }
}

impl Layout {
    /// Slides the arrange buttons sideways off camera cutouts (a corner
    /// punch-hole sits right where "Add" goes).
    pub fn avoid_cutouts(&mut self, cutouts: &[Rect]) {
        // As far off the cutout as off the top.
        let inset = self.add_button.y;
        for c in cutouts {
            if self.add_button.intersects(c) {
                self.add_button.x = c.x + c.w + inset;
            }
            if self.done_button.intersects(c) {
                self.done_button.x = c.x - inset - self.done_button.w;
            }
        }
    }
}

/// `page == model.pages.len()` is the library page: no grid, but the same
/// dock, dots and bar.
pub fn compute(width: f32, height: f32, chrome: Chrome, page: usize, model: &ShellModel) -> Layout {
    // +1 for the library page, which the model never stores.
    let page_count = model.pages.len().max(1) + 1;

    let bar_rect = chrome.band(width, height);

    let gm = grid_metrics(width, height, chrome);
    let dock_top = gm.dock_top;
    let dots_top = gm.dots_top;
    let dots_rect = Rect {
        x: 0.0,
        y: dots_top,
        w: width,
        h: height * DOTS_HEIGHT,
    };

    let usable_width = width * (1.0 - 2.0 * H_MARGIN);
    let grid_left = gm.grid_left;

    let grid = model
        .pages
        .get(page)
        .map(|apps| {
            apps.iter()
                .enumerate()
                .filter(|(_, app_id)| !app_id.is_empty())
                .map(|(i, app_id)| grid_slot(&gm, i, 0.0, app_id.clone()))
                .collect()
        })
        .unwrap_or_default();

    let dock_cell_w = usable_width / DOCK_CAP as f32;
    let dock_band_h = dock_band_h(width, height);
    let dock_label_h = dock_band_h * LABEL_HEIGHT_FRAC;
    let dock_icon_size = fit_icon_size(dock_cell_w, dock_band_h, dock_label_h);
    let dock = model
        .dock
        .iter()
        .enumerate()
        .filter(|(_, app_id)| !app_id.is_empty())
        .map(|(i, app_id)| {
            let cell_x = grid_left + i as f32 * dock_cell_w;
            let icon_x = cell_x + (dock_cell_w - dock_icon_size) / 2.0;
            let icon_y = dock_top + (dock_band_h - dock_icon_size - dock_label_h) / 2.0;
            let icon_rect = Rect {
                x: icon_x,
                y: icon_y,
                w: dock_icon_size,
                h: dock_icon_size,
            };
            let label_rect = Rect {
                x: cell_x,
                y: icon_y + dock_icon_size,
                w: dock_cell_w,
                h: dock_label_h,
            };
            IconSlot {
                app_id: app_id.clone(),
                icon_rect,
                label_rect,
                badge_rect: badge_of(icon_rect),
                dot_rect: dot_of(icon_rect, label_rect, dock_top + dock_band_h),
            }
        })
        .collect();

    let dock_zone = Rect {
        x: 0.0,
        y: dock_top,
        w: width,
        h: dock_band_h,
    };
    // Inside the top padding, so they never overlap grid icons; inset off
    // the panel's rounded corners.
    let button_w = width * 0.2;
    let inset = width.min(height) * BUTTON_INSET;
    let add_button = Rect {
        x: grid_left + inset,
        y: inset,
        w: button_w,
        h: gm.grid_top,
    };
    let done_button = Rect {
        x: width - grid_left - inset - button_w,
        ..add_button
    };

    Layout {
        grid,
        dock,
        dots_rect,
        bar_rect,
        page_count,
        dock_zone,
        add_button,
        done_button,
    }
}

pub fn hit_test(layout: &Layout, x: f32, y: f32) -> Hit {
    if layout.bar_rect.contains(x, y) {
        return Hit::Bar;
    }

    for (i, slot) in layout.dock.iter().enumerate() {
        if slot.icon_rect.contains(x, y) || slot.label_rect.contains(x, y) {
            return Hit::DockIcon {
                app_id: slot.app_id.clone(),
                index: i,
            };
        }
    }

    for (i, slot) in layout.grid.iter().enumerate() {
        if slot.icon_rect.contains(x, y) || slot.label_rect.contains(x, y) {
            return Hit::GridIcon {
                app_id: slot.app_id.clone(),
                index: i,
            };
        }
    }

    Hit::Miss
}

/// Badges overlap icons, so they're checked first.
pub fn hit_test_arrange(layout: &Layout, x: f32, y: f32) -> Hit {
    if layout.add_button.contains(x, y) {
        return Hit::AddButton;
    }
    if layout.done_button.contains(x, y) {
        return Hit::DoneButton;
    }
    for s in layout.grid.iter().chain(layout.dock.iter()) {
        if s.badge_rect.contains(x, y) {
            return Hit::RemoveBadge {
                app_id: s.app_id.clone(),
            };
        }
    }
    hit_test(layout, x, y)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_pill_meets_a_fullscreen_card_exactly_where_the_screen_pill_sits() {
        let (w, h) = (1224.0, 2700.0);
        let app = Rect {
            x: 0.0,
            y: 0.0,
            w,
            h,
        };
        let under = pill_under(app, w, h);
        let screen = pill_rect(w, h);
        assert!((under.x - screen.x).abs() < 0.01, "{under:?} vs {screen:?}");
        assert!((under.y - screen.y).abs() < 0.01, "{under:?} vs {screen:?}");
        assert!((under.w - screen.w).abs() < 0.01);
        assert!((under.h - screen.h).abs() < 0.01);

        let half = Rect {
            x: 100.0,
            y: 200.0,
            w: w / 2.0,
            h: app.h / 2.0,
        };
        let small = pill_under(half, w, h);
        assert!((small.w - under.w / 2.0).abs() < 0.01);
        assert!((small.h - under.h / 2.0).abs() < 0.01);
        let inset = |p: Rect, card: Rect| (card.y + card.h) - (p.y + p.h);
        assert!((inset(small, half) - inset(under, app) / 2.0).abs() < 0.01);
    }

    use super::*;
    use sc_shell_model::{ShellModel, PAGE_CAP};

    fn sample_model() -> ShellModel {
        let mut m = ShellModel::default();
        for i in 0..6 {
            m.place(format!("app{i}"));
        }
        m.dock.push("dock0".into());
        m.dock.push("dock1".into());
        m
    }

    const BARE: Chrome = Chrome {
        top: 0.0,
        foot: 0.0,
    };
    /// A phone's rail and foot at dpi 3.
    const PHONE: Chrome = Chrome {
        top: 108.0,
        foot: 231.0,
    };

    const SIZES: &[(f32, f32)] = &[
        (1224.0, 2700.0), // Fairphone 5, portrait
        (1901.0, 2088.0),
        (2700.0, 1224.0),
        (720.0, 1440.0),
        (1080.0, 1080.0),
        (400.0, 800.0),
    ];

    #[test]
    fn label_never_overlaps_the_next_row() {
        let mut m = ShellModel::default();
        for i in 0..(COLS * ROWS) {
            m.place(format!("app{i}"));
        }

        for &(w, h) in SIZES {
            let l = compute(w, h, BARE, 0, &m);
            for (i, slot) in l.grid.iter().enumerate() {
                if let Some(below) = l.grid.get(i + grid_metrics(w, h, BARE).cols) {
                    let label_bottom = slot.label_rect.y + slot.label_rect.h;
                    assert!(
                        label_bottom <= below.icon_rect.y,
                        "{w}x{h}: slot {i} label ends at {label_bottom} but the icon below \
                         starts at {}",
                        below.icon_rect.y
                    );
                }
            }
        }
    }

    #[test]
    fn running_dot_sits_under_its_icon_and_clears_the_row_below() {
        let mut m = ShellModel::default();
        for i in 0..(COLS * ROWS) {
            m.place(format!("app{i}"));
        }
        m.dock.push("dock0".into());

        for &(w, h) in SIZES {
            let l = compute(w, h, BARE, 0, &m);
            for (i, slot) in l.grid.iter().chain(l.dock.iter()).enumerate() {
                let dot = slot.dot_rect;
                assert!(
                    (dot.center_x() - slot.icon_rect.center_x()).abs() < 0.01,
                    "{w}x{h}: slot {i} dot is not centered under its icon"
                );
                assert!(
                    dot.y >= slot.label_rect.y + slot.label_rect.h,
                    "{w}x{h}: slot {i} dot overlaps its label"
                );
            }
            for slot in &l.dock {
                let dot_bottom = slot.dot_rect.y + slot.dot_rect.h;
                assert!(
                    dot_bottom <= l.dock_zone.y + l.dock_zone.h,
                    "{w}x{h}: dock dot ends at {dot_bottom}, past the dock band"
                );
            }
            for (i, slot) in l.grid.iter().enumerate() {
                if let Some(below) = l.grid.get(i + grid_metrics(w, h, BARE).cols) {
                    let dot_bottom = slot.dot_rect.y + slot.dot_rect.h;
                    assert!(
                        dot_bottom <= below.icon_rect.y,
                        "{w}x{h}: slot {i} dot ends at {dot_bottom} but the icon below \
                         starts at {}",
                        below.icon_rect.y
                    );
                }
            }
        }
    }

    #[test]
    fn icon_and_label_fit_inside_their_cell() {
        let mut m = ShellModel::default();
        for i in 0..(COLS * ROWS) {
            m.place(format!("app{i}"));
        }

        for &(w, h) in SIZES {
            let gm = grid_metrics(w, h, BARE);
            assert!(
                gm.icon_size + gm.label_h <= gm.cell_h,
                "{w}x{h}: icon {} + label {} exceeds cell height {}",
                gm.icon_size,
                gm.label_h,
                gm.cell_h
            );
            assert!(gm.icon_size > 0.0, "{w}x{h}: icon collapsed to nothing");

            let l = compute(w, h, BARE, 0, &m);
            for slot in &l.grid {
                assert!(
                    slot.icon_rect.y >= gm.grid_top - 0.5,
                    "{w}x{h}: icon at {} is above grid_top {}",
                    slot.icon_rect.y,
                    gm.grid_top
                );
            }
        }
    }

    #[test]
    fn dock_icon_and_label_fit_their_band() {
        let m = sample_model();
        for &(w, h) in SIZES {
            let l = compute(w, h, BARE, 0, &m);
            let dock_top = h * (1.0 - BAR_HEIGHT) - dock_band_h(w, h);
            let dock_bottom = dock_top + dock_band_h(w, h);
            for slot in &l.dock {
                assert!(
                    slot.icon_rect.y >= dock_top - 0.5,
                    "{w}x{h}: dock icon starts above its band"
                );
                let label_bottom = slot.label_rect.y + slot.label_rect.h;
                assert!(
                    label_bottom <= dock_bottom + 0.5,
                    "{w}x{h}: dock label ends at {label_bottom}, past band bottom {dock_bottom}"
                );
            }
        }
    }

    #[test]
    fn layout_produces_correct_grid_count() {
        let m = sample_model();
        let l = compute(1224.0, 2700.0, BARE, 0, &m);
        assert_eq!(l.grid.len(), 6);
        assert_eq!(l.dock.len(), 2);
        assert_eq!(l.page_count, 2);
    }

    #[test]
    fn grid_icons_within_bounds() {
        let m = sample_model();
        let l = compute(1224.0, 2700.0, BARE, 0, &m);
        for slot in &l.grid {
            assert!(slot.icon_rect.x >= 0.0);
            assert!(slot.icon_rect.y >= 0.0);
            assert!(slot.icon_rect.x + slot.icon_rect.w <= 1224.0);
            assert!(slot.icon_rect.y + slot.icon_rect.h <= 2700.0);
        }
    }

    #[test]
    fn hit_test_bar() {
        let m = sample_model();
        let l = compute(1224.0, 2700.0, BARE, 0, &m);
        let hit = hit_test(&l, 612.0, 2690.0);
        assert_eq!(hit, Hit::Bar);
    }

    #[test]
    fn hit_test_grid_icon() {
        let m = sample_model();
        let l = compute(1224.0, 2700.0, BARE, 0, &m);
        let slot = &l.grid[0];
        let cx = slot.icon_rect.center_x();
        let cy = slot.icon_rect.center_y();
        let hit = hit_test(&l, cx, cy);
        assert_eq!(
            hit,
            Hit::GridIcon {
                app_id: "app0".into(),
                index: 0
            }
        );
    }

    #[test]
    fn hit_test_dock_icon() {
        let m = sample_model();
        let l = compute(1224.0, 2700.0, BARE, 0, &m);
        let slot = &l.dock[0];
        let cx = slot.icon_rect.center_x();
        let cy = slot.icon_rect.center_y();
        let hit = hit_test(&l, cx, cy);
        assert_eq!(
            hit,
            Hit::DockIcon {
                app_id: "dock0".into(),
                index: 0
            }
        );
    }

    #[test]
    fn hit_test_miss() {
        let m = sample_model();
        let l = compute(1224.0, 2700.0, BARE, 0, &m);
        let hit = hit_test(&l, 5.0, 5.0);
        assert_eq!(hit, Hit::Miss);
    }

    #[test]
    fn page_count_from_model() {
        let mut m = ShellModel::default();
        for i in 0..30 {
            m.place(format!("app{i}"));
        }
        let l = compute(1224.0, 2700.0, BARE, 0, &m);
        assert_eq!(l.page_count, 3);
    }

    #[test]
    fn second_page_shows_correct_icons() {
        let mut m = ShellModel::default();
        for i in 0..30 {
            m.place(format!("app{i}"));
        }
        let l = compute(1224.0, 2700.0, BARE, 1, &m);
        assert_eq!(l.grid.len(), 6);
        assert_eq!(l.grid[0].app_id, "app24");
    }

    #[test]
    fn empty_model_produces_empty_layout() {
        let m = ShellModel::default();
        let l = compute(1224.0, 2700.0, BARE, 0, &m);
        assert!(l.grid.is_empty());
        assert!(l.dock.is_empty());
        assert_eq!(l.page_count, 2);
    }

    #[test]
    fn library_page_has_no_grid_of_its_own() {
        let mut m = ShellModel::default();
        m.place("x".into());
        m.dock.push("d".into());
        let l = compute(1224.0, 2700.0, BARE, 1, &m); // page 1 == the library
        assert!(l.grid.is_empty());
        assert_eq!(l.dock.len(), 1);
        assert_eq!(l.page_count, 2);
        assert!(compute(1224.0, 2700.0, BARE, 99, &m).grid.is_empty());
    }

    #[test]
    fn badge_rect_at_icon_top_left() {
        let m = sample_model();
        let l = compute(1224.0, 2700.0, BARE, 0, &m);
        let s = &l.grid[0];
        assert!((s.badge_rect.center_x() - s.icon_rect.x).abs() < s.icon_rect.w);
        assert!((s.badge_rect.center_y() - s.icon_rect.y).abs() < s.icon_rect.h);
        assert!(s.badge_rect.w > 0.0 && s.badge_rect.h > 0.0);
    }

    #[test]
    fn dock_zone_spans_dock_band() {
        let m = sample_model();
        let l = compute(1224.0, 2700.0, BARE, 0, &m);
        let d = &l.dock[0];
        assert!(l
            .dock_zone
            .contains(d.icon_rect.center_x(), d.icon_rect.center_y()));
        assert!(!l.dock_zone.contains(612.0, 100.0));
    }

    #[test]
    fn arrange_buttons_sit_above_the_grid_on_either_side() {
        let m = sample_model();
        let l = compute(1224.0, 2700.0, BARE, 0, &m);
        for b in [l.add_button, l.done_button] {
            assert!(b.w > 0.0 && b.h > 0.0);
            assert!(l.grid.iter().all(|s| b.y + b.h <= s.badge_rect.y));
        }
        assert!(l.add_button.x + l.add_button.w < l.done_button.x);
        assert_eq!(
            hit_test_arrange(&l, l.add_button.center_x(), l.add_button.center_y()),
            Hit::AddButton
        );
    }

    #[test]
    fn arrange_buttons_slide_off_a_corner_camera() {
        let m = sample_model();
        let mut l = compute(1080.0, 2412.0, BARE, 0, &m);
        // FuriLabs FLX1's punch-hole, and a mirrored one.
        let left = Rect {
            x: 61.0,
            y: 27.0,
            w: 84.0,
            h: 84.0,
        };
        let right = Rect {
            x: 1080.0 - 145.0,
            ..left
        };
        assert!(l.add_button.intersects(&left));
        l.avoid_cutouts(&[left, right]);
        assert!(!l.add_button.intersects(&left) && !l.done_button.intersects(&right));
        assert!(l.add_button.x + l.add_button.w < l.done_button.x);
        let before = compute(1224.0, 2700.0, BARE, 0, &m);
        let mut fp5 = before.clone();
        fp5.avoid_cutouts(&[Rect {
            x: 570.0,
            y: 16.0,
            w: 84.0,
            h: 84.0,
        }]);
        assert_eq!(fp5.add_button, before.add_button);
        assert_eq!(fp5.done_button, before.done_button);
    }

    #[test]
    fn empty_dock_cells_keep_their_place() {
        let mut m = sample_model();
        m.dock = vec!["".into(), "b".into()];
        let l = compute(1224.0, 2700.0, BARE, 0, &m);
        assert_eq!(l.dock.len(), 1);
        assert_eq!(nearest_dock_cell(1224.0, l.dock[0].icon_rect.center_x()), 1);
        assert_eq!(nearest_dock_cell(1224.0, -50.0), 0);
        assert_eq!(nearest_dock_cell(1224.0, 9e9), DOCK_CAP - 1);
    }

    #[test]
    fn arrange_hit_prefers_badge_then_done_then_icon() {
        let m = sample_model();
        let l = compute(1224.0, 2700.0, BARE, 0, &m);
        let s = &l.grid[0];
        let hit = hit_test_arrange(&l, s.badge_rect.center_x(), s.badge_rect.center_y());
        assert!(matches!(hit, Hit::RemoveBadge { .. }));
        let hit = hit_test_arrange(&l, l.done_button.center_x(), l.done_button.center_y());
        assert_eq!(hit, Hit::DoneButton);
        let far_x = s.icon_rect.x + s.icon_rect.w * 0.9;
        let far_y = s.icon_rect.y + s.icon_rect.h * 0.9;
        assert!(matches!(
            hit_test_arrange(&l, far_x, far_y),
            Hit::GridIcon { .. }
        ));
    }

    #[test]
    fn normal_hit_test_ignores_badge_and_done() {
        let m = sample_model();
        let l = compute(1224.0, 2700.0, BARE, 0, &m);
        assert_eq!(
            hit_test(&l, l.done_button.center_x(), l.done_button.center_y()),
            Hit::Miss
        );
    }

    #[test]
    fn global_slot_pos_matches_compute_first_slot() {
        let m = sample_model();
        let l = compute(1224.0, 2700.0, BARE, 0, &m);
        let (gx, gy) = global_slot_pos(0, 0, 1224.0, 2700.0, BARE);
        assert!((gx - l.grid[0].icon_rect.center_x()).abs() < 0.01);
        assert!((gy - l.grid[0].icon_rect.center_y()).abs() < 0.01);
    }

    #[test]
    fn global_slot_pos_page1_offset_by_width() {
        let (x0, y0) = global_slot_pos(0, 0, 1224.0, 2700.0, BARE);
        let (x1, y1) = global_slot_pos(1, 0, 1224.0, 2700.0, BARE);
        assert!((x1 - (x0 + 1224.0)).abs() < 0.01);
        assert!((y1 - y0).abs() < 0.01);
    }

    #[test]
    fn global_slot_pos_advances_by_cell_within_page() {
        let (x0, _) = global_slot_pos(0, 0, 1224.0, 2700.0, BARE);
        let (x1, _) = global_slot_pos(0, 1, 1224.0, 2700.0, BARE);
        assert!(x1 > x0);
    }

    #[test]
    fn slot_at_center_places_icon_and_badge() {
        let s = slot_at_center("x".into(), 500.0, 600.0, 1224.0, 2700.0, BARE);
        assert_eq!(s.app_id, "x");
        assert!((s.icon_rect.center_x() - 500.0).abs() < 0.01);
        assert!((s.icon_rect.center_y() - 600.0).abs() < 0.01);
        let m = sample_model();
        let l = compute(1224.0, 2700.0, BARE, 0, &m);
        assert!((s.icon_rect.w - l.grid[0].icon_rect.w).abs() < 0.01);
        assert!(s.badge_rect.w > 0.0);
        assert!((s.badge_rect.center_x() - s.icon_rect.x).abs() < s.icon_rect.w);
    }

    #[test]
    fn nearest_grid_index_maps_and_clamps() {
        let (w, h) = (1224.0, 2700.0);
        let p0 = global_slot_pos(0, 0, w, h, BARE);
        assert_eq!(nearest_grid_index(w, h, BARE, p0.0, p0.1), 0);
        let p1 = global_slot_pos(0, 1, w, h, BARE);
        assert_eq!(nearest_grid_index(w, h, BARE, p1.0, p1.1), 1);
        assert!(nearest_grid_index(w, h, BARE, -9999.0, -9999.0) < PAGE_CAP);
        assert!(nearest_grid_index(w, h, BARE, 9e9, 9e9) < PAGE_CAP);
    }

    #[test]
    fn centered_at_keeps_the_dock_slot_size() {
        let l = compute(2700.0, 1224.0, BARE, 0, &sample_model());
        let d = &l.dock[0];
        let m = d.centered_at(10.0, 20.0);
        assert_eq!(m.icon_rect.w, d.icon_rect.w);
        assert!((m.icon_rect.center_x() - 10.0).abs() < 0.01);
        assert!((m.label_rect.y - m.icon_rect.y - (d.label_rect.y - d.icon_rect.y)).abs() < 0.01);
    }

    #[test]
    fn landscape_transposes_the_grid() {
        let (w, h) = (2700.0, 1224.0);
        let row0 = global_slot_pos(0, ROWS - 1, w, h, BARE);
        assert!((row0.1 - global_slot_pos(0, 0, w, h, BARE).1).abs() < 0.01);
        let row1 = global_slot_pos(0, ROWS, w, h, BARE);
        assert!(row1.1 > row0.1);
        assert_eq!(nearest_grid_index(w, h, BARE, 9e9, 9e9), PAGE_CAP - 1);
    }

    #[test]
    fn the_foot_takes_the_pill_band_s_place_and_lifts_the_dock() {
        let m = sample_model();
        let (w, h) = (1170.0, 2532.0);
        let (bare, phone) = (compute(w, h, BARE, 0, &m), compute(w, h, PHONE, 0, &m));
        assert_eq!(bare.bar_rect, bar_rect(w, h));
        assert_eq!(phone.bar_rect.y, h - PHONE.foot);
        assert_eq!(phone.bar_rect.h, PHONE.foot);
        let lift = bare.bar_rect.y - phone.bar_rect.y;
        assert_eq!(bare.dock_zone.y - phone.dock_zone.y, lift);
        assert_eq!(bare.dock[0].icon_rect.y - phone.dock[0].icon_rect.y, lift);
        assert_eq!(hit_test(&phone, w / 2.0, h - 1.0), Hit::Bar);
        assert_eq!(hit_test(&phone, w / 2.0, h - PHONE.foot + 1.0), Hit::Bar);
    }

    #[test]
    fn the_grid_starts_under_the_rail_s_bar_and_ends_over_the_dock() {
        let mut m = ShellModel::default();
        for i in 0..(COLS * ROWS) {
            m.place(format!("app{i}"));
        }
        for &(w, h) in SIZES {
            let l = compute(w, h, PHONE, 0, &m);
            for slot in &l.grid {
                assert!(slot.icon_rect.y >= PHONE.top, "{w}x{h}");
                let label_bottom = slot.label_rect.y + slot.label_rect.h;
                assert!(label_bottom <= l.dots_rect.y + 0.01, "{w}x{h}");
            }
            assert!(
                l.dock_zone.y + l.dock_zone.h <= l.bar_rect.y + 0.01,
                "{w}x{h}"
            );
        }
    }

    #[test]
    fn a_bar_shorter_than_the_top_padding_moves_nothing() {
        let m = sample_model();
        let low = Chrome {
            top: 40.0,
            foot: 0.0,
        };
        let (bare, under) = (
            compute(1224.0, 2700.0, BARE, 0, &m),
            compute(1224.0, 2700.0, low, 0, &m),
        );
        assert_eq!(bare.grid, under.grid);
    }
}
