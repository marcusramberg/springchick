//! Switcher geometry. A deck is one workspace, rightmost window first; its
//! `scroll` is a continuous focus index: 0 has the front card on the right
//! with the windows left of it fanned behind to the left. Workspaces stack
//! vertically, and the overview shrinks every one to a strip of small cards.

use crate::ui_state::ToplevelId;
use sc_anim::Spring;
use sc_layout::Rect;

#[derive(Clone, Copy, Debug)]
pub struct CardRect {
    pub toplevel: ToplevelId,
    pub center_x: f32,
    pub center_y: f32,
    pub scale: f32,
    pub corner_radius: f32,
    pub z: usize,
    /// Fades the live grab-preview fan; 1.0 once settled.
    pub alpha: f32,
    /// Scrim that grows with depth so back cards read as receding.
    pub dim: f32,
    /// Its workspace; 0 outside the switcher.
    pub row: usize,
    /// How much of the slot's width the window takes, from its left: 1.0
    /// but for a column.
    pub span: f32,
}

impl CardRect {
    /// A whole, opaque, undimmed card in row 0.
    pub fn at(
        toplevel: ToplevelId,
        (center_x, center_y): (f32, f32),
        scale: f32,
        corner_radius: f32,
        z: usize,
    ) -> Self {
        Self {
            toplevel,
            center_x,
            center_y,
            scale,
            corner_radius,
            z,
            alpha: 1.0,
            dim: 0.0,
            row: 0,
            span: 1.0,
        }
    }

    pub fn contains(&self, x: f32, y: f32, (w, h): (f32, f32)) -> bool {
        let left = self.center_x - w * self.scale / 2.0;
        (left..=left + w * self.scale * self.span).contains(&x)
            && (y - self.center_y).abs() <= h * self.scale / 2.0
    }
}

/// The outlined slot of the empty workspace.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub center_x: f32,
    pub center_y: f32,
    pub scale: f32,
    pub corner_radius: f32,
    pub alpha: f32,
}

/// One workspace in the switcher.
#[derive(Clone, Debug)]
pub struct DeckRow {
    /// Rightmost window first.
    pub cards: Vec<ToplevelId>,
    /// Continuous card index.
    pub scroll: Spring,
    /// Each card's [`CardRect::span`]; a card it is short of spans 1.0.
    pub spans: Vec<f32>,
}

impl DeckRow {
    pub fn new(cards: Vec<ToplevelId>, focus: usize) -> Self {
        Self {
            cards,
            scroll: Spring::new(focus as f32),
            spans: Vec::new(),
        }
    }

    fn span(&self, card: usize) -> f32 {
        self.spans.get(card).copied().unwrap_or(1.0)
    }

    /// Left edge of overview column `col`, in view widths from the row's first.
    fn overview_left(&self, col: f32) -> f32 {
        let n = self.cards.len();
        let step = |s: usize| self.span(n - 1 - s) * OVERVIEW_SCALE + OVERVIEW_COL_GAP;
        let whole = (col.max(0.0) as usize).min(n);
        let before: f32 = (0..whole).map(step).sum();
        if whole < n {
            before + (col - whole as f32).max(0.0) * step(whole)
        } else {
            before
        }
    }

    /// The card the scroll is settling on.
    pub fn focus(&self) -> usize {
        (self.scroll.target.round().max(0.0) as usize).min(self.cards.len().saturating_sub(1))
    }

    pub fn focused(&self) -> Option<ToplevelId> {
        self.cards.get(self.focus()).copied()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CardHit {
    Card(usize),
    Empty,
}

const FRONT_SCALE: f32 = 0.62;
/// Peek between stacked cards, fraction of output width.
const FOLDED_PEEK_FRAC: f32 = 0.17;
/// Per unit of scroll, once a card has passed the front slot.
const SLIDE_OFF_FRAC: f32 = 1.15;
/// The share of its width the newest passed card parks at the right edge.
const PASSED_PEEK_FRAC: f32 = 0.28;
const DIM_PER_STEP: f32 = 0.16;
const DIM_MAX: f32 = 0.55;

/// Between workspaces in the deck, in screen heights: the neighbours peek in.
const ROW_PITCH: f32 = 0.728;
/// Scrim on a workspace one row away.
const ROW_DIM: f32 = 0.45;
const OVERVIEW_SCALE: f32 = 0.24;
/// Fractions of the width.
const OVERVIEW_LEFT: f32 = 0.10;
const OVERVIEW_COL_GAP: f32 = 0.026;
/// Fractions of the height.
const OVERVIEW_TOP: f32 = 0.07;
const OVERVIEW_ROW_GAP: f32 = 0.057;
const OVERVIEW_ROW_DIM: f32 = 0.35;
/// Rows the overview shows before it scrolls.
const OVERVIEW_ROWS: f32 = 3.3;
/// Cards left of the focused one the overview keeps on screen.
const OVERVIEW_LEAD: f32 = 2.0;

/// Badge side over card width. It sits above the card, off the client's pixels.
const CARD_ICON_FRAC: f32 = 0.20;
/// Cap in logical px, so a wide low-dpi panel doesn't get a huge badge.
const CARD_ICON_MAX_LOGICAL: f32 = 45.0;
pub const CARD_ICON_INSET_FRAC: f32 = 0.05;
const CARD_ICON_GAP_FRAC: f32 = 0.3;
const CARD_CLOSE_INSET_FRAC: f32 = 0.03;
/// The dots' touch strip as a share of the width; the dots sit in the gutter.
const DOTS_STRIP_FRAC: f32 = 0.09;
pub const DOTS_GUTTER_FRAC: f32 = 0.06;

/// Top of the overview's first row: its margin, or badge room on a wide output.
fn overview_top((w, h): (f32, f32)) -> f32 {
    (h * OVERVIEW_TOP).max(w * OVERVIEW_SCALE * CARD_ICON_FRAC * 1.5)
}

/// Exact at both ends.
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a * (1.0 - t) + b * t
}

/// The app badge above a card's top edge and, at the other end of that row,
/// the close button's touch target. `(x, y, w)` is the card as drawn and
/// `shown` how much of its width the cards parked in front leave
/// ([`shown_width`]): the close button stays on that. `mirror` swaps the ends.
pub fn chrome_rects(x: f32, y: f32, w: f32, shown: f32, dpi: f32, mirror: bool) -> (Rect, Rect) {
    let side = (w * CARD_ICON_FRAC)
        .min(CARD_ICON_MAX_LOGICAL * dpi)
        .max(1.0);
    let top = y - side - side * CARD_ICON_GAP_FRAC;
    let near = x + w * CARD_ICON_INSET_FRAC;
    let far = x + shown - w * CARD_CLOSE_INSET_FRAC - side;
    let at = |x| Rect {
        x,
        y: top,
        w: side,
        h: side,
    };
    if mirror {
        (
            at(x + w - w * CARD_ICON_INSET_FRAC - side),
            at(x + w - shown + w * CARD_CLOSE_INSET_FRAC),
        )
    } else {
        (at(near), at(far))
    }
}

/// How much of a card spanning `x..x + w` shows beside the cards in `front`
/// (their `(x, w)`), which park over its far end. At least half, so a card
/// sliding across mid-scroll doesn't push the close button onto the badge.
pub fn shown_width(
    (x, w): (f32, f32),
    front: impl Iterator<Item = (f32, f32)>,
    mirror: bool,
) -> f32 {
    front
        .map(|(fx, fw)| if mirror { x + w - fx - fw } else { fx - x })
        .fold(w, f32::min)
        .max(w / 2.0)
}

/// Touch target of the workspace dots, on the edge the deck fans away from.
pub fn dots_rect((w, h): (f32, f32), mirror: bool) -> Rect {
    let strip = w * DOTS_STRIP_FRAC;
    Rect {
        x: if mirror { 0.0 } else { w - strip },
        y: h * 0.2,
        w: strip,
        h: h * 0.62,
    }
}

/// The switcher as the scene lays it out.
pub struct DeckView<'a> {
    pub rows: &'a [DeckRow],
    /// Continuous row index.
    pub row_pos: f32,
    /// 0 = the deck, 1 = the overview.
    pub zoom: f32,
    /// The deck fans to the right instead (`side = "left"`).
    pub mirror: bool,
    pub close: Option<(ToplevelId, f32)>,
    pub corner_radius: f32,
}

impl DeckView<'_> {
    fn zoom(&self) -> f32 {
        self.zoom.clamp(0.0, 1.0)
    }

    /// Pixels between workspaces.
    pub fn row_pitch(&self, h: f32) -> f32 {
        h * lerp(ROW_PITCH, OVERVIEW_SCALE + OVERVIEW_ROW_GAP, self.zoom())
    }

    /// Finger travel that scrolls a row by one card.
    pub fn col_pitch(&self, w: f32) -> f32 {
        w * lerp(
            sc_input::thresholds::CARD_SCROLL_PER_INDEX_FRAC,
            OVERVIEW_SCALE + OVERVIEW_COL_GAP,
            self.zoom(),
        )
    }

    /// The overview's first row, once there are too many to fit.
    fn top_row(&self) -> f32 {
        (self.row_pos - 1.0).clamp(0.0, (self.rows.len() as f32 - OVERVIEW_ROWS).max(0.0))
    }

    /// Centre of the overview slot `left` view widths along its row.
    fn overview_cell(&self, left: f32, row: usize, (w, h): (f32, f32)) -> (f32, f32) {
        let x = w * (OVERVIEW_LEFT + left);
        let y = overview_top((w, h))
            + h * (row as f32 - self.top_row()) * (OVERVIEW_SCALE + OVERVIEW_ROW_GAP);
        (x + w * OVERVIEW_SCALE / 2.0, y + h * OVERVIEW_SCALE / 2.0)
    }

    /// Every card of every workspace, off-screen ones included.
    pub fn layout(&self, size: (f32, f32)) -> Vec<CardRect> {
        let (w, h) = size;
        let z = self.zoom();
        let mut out = Vec::new();
        for (j, row) in self.rows.iter().enumerate() {
            let dy = j as f32 - self.row_pos;
            let away = dy.abs().min(1.0);
            let n = row.cards.len() as f32;
            // Spatial column of the first card the overview shows.
            let first =
                (n - 1.0 - clamp_focus(row.scroll.value, row.cards.len()) - OVERVIEW_LEAD).max(0.0);
            let deck = layout(
                &row.cards,
                row.scroll.value,
                size,
                self.close,
                self.corner_radius,
            );
            for (k, d) in deck.into_iter().enumerate() {
                let deck_x = if self.mirror {
                    w - d.center_x
                } else {
                    d.center_x
                };
                let left = row.overview_left(n - 1.0 - k as f32) - row.overview_left(first);
                let (ox, oy) = self.overview_cell(left, j, size);
                out.push(CardRect {
                    center_x: lerp(deck_x, ox, z),
                    center_y: lerp(d.center_y + dy * h * ROW_PITCH, oy, z),
                    scale: lerp(d.scale, OVERVIEW_SCALE, z),
                    corner_radius: d.corner_radius * lerp(1.0, OVERVIEW_SCALE / FRONT_SCALE, z),
                    dim: lerp(d.dim + away * ROW_DIM, away * OVERVIEW_ROW_DIM, z),
                    row: j,
                    span: row.span(k),
                    ..d
                });
            }
        }
        out
    }

    /// The empty workspaces' outlines, with their rows: places to drop a
    /// card. The last one, and any locked one.
    pub fn ghosts(&self, size: (f32, f32)) -> Vec<(usize, Slot)> {
        let empty = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.cards.is_empty());
        empty.map(|(j, _)| (j, self.ghost(j, size))).collect()
    }

    fn ghost(&self, j: usize, size: (f32, f32)) -> Slot {
        let (_, h) = size;
        let dy = j as f32 - self.row_pos;
        let z = self.zoom();
        let (cx, cy, scale) = front_slot(size, self.mirror);
        let (ox, oy) = self.overview_cell(0.0, j, size);
        Slot {
            center_x: lerp(cx, ox, z),
            center_y: lerp(cy + dy * h * ROW_PITCH, oy, z),
            scale: lerp(scale, OVERVIEW_SCALE, z),
            corner_radius: self.corner_radius * lerp(1.0, OVERVIEW_SCALE / FRONT_SCALE, z),
            alpha: 1.0 - dy.abs().min(1.0) * 0.5,
        }
    }

    /// The overview row under `y`.
    pub fn overview_row_at(&self, y: f32, size: (f32, f32)) -> Option<usize> {
        let h = size.1;
        let pitch = OVERVIEW_SCALE + OVERVIEW_ROW_GAP;
        let top = overview_top(size) / h;
        let j = ((y / h - top + OVERVIEW_ROW_GAP / 2.0) / pitch + self.top_row()).floor();
        (j >= 0.0 && (j as usize) < self.rows.len()).then_some(j as usize)
    }

    /// Where a card dragged `dy` px from `row` lands.
    pub fn drop_row(&self, row: usize, dy: f32, h: f32) -> usize {
        let to = (row as f32 + dy / self.row_pitch(h)).round().max(0.0) as usize;
        to.min(self.rows.len().saturating_sub(1))
    }
}

/// On-screen at all: the rest are neither drawn nor sent frame callbacks.
pub fn visible(r: &CardRect, (w, h): (f32, f32)) -> bool {
    let (hw, hh) = (w * r.scale / 2.0, h * r.scale / 2.0);
    r.center_x + hw > 0.0 && r.center_x - hw < w && r.center_y + hh > 0.0 && r.center_y - hh < h
}

fn depth_dim(depth: f32) -> f32 {
    (depth.max(0.0) * DIM_PER_STEP).min(DIM_MAX)
}

/// One deck's card rects, in deck order. As `scroll` grows the focused card
/// slides off right and parks as the right-hand sliver. `close` lifts that
/// toplevel by `progress * h` (negative pushes it down): a slide, not a shrink.
pub fn layout(
    cards: &[ToplevelId],
    scroll: f32,
    size: (f32, f32),
    close: Option<(ToplevelId, f32)>,
    corner_radius: f32,
) -> Vec<CardRect> {
    let (w, h) = size;
    let n = cards.len();
    if n == 0 {
        return Vec::new();
    }
    let (front_cx, cy, front_scale) = front_slot(size, false);
    let front_w = w * FRONT_SCALE;
    let gap_back = w * FOLDED_PEEK_FRAC;
    let slide_off = front_w * SLIDE_OFF_FRAC;
    let passed_cap = w + front_w * (0.5 - PASSED_PEEK_FRAC); // right-edge park

    let focus = clamp_focus(scroll, n);

    cards
        .iter()
        .enumerate()
        .map(|(i, &toplevel)| {
            let rel = i as f32 - focus;
            let center_x = if rel >= 0.0 {
                front_cx - rel * gap_back
            } else {
                // Older passed cards each continue a card-width further right,
                // off screen.
                let p = -rel;
                if p <= 1.0 {
                    (front_cx + p * slide_off).min(passed_cap)
                } else {
                    passed_cap + (p - 1.0) * front_w
                }
            };
            let close_progress = match close {
                Some((t, p)) if t == toplevel => p,
                _ => 0.0,
            };

            // The parked card nearest the focus is topmost, so the sliver is what you
            // came from, not the deck's first card.
            let z = if rel < 0.0 {
                (2000.0 + rel * 10.0) as usize
            } else {
                (1000.0 - rel * 10.0) as usize
            };

            CardRect {
                dim: depth_dim(rel),
                ..CardRect::at(
                    toplevel,
                    (center_x, cy - close_progress * h),
                    front_scale,
                    corner_radius,
                    z,
                )
            }
        })
        .collect()
}

/// The grab gesture's live fan: neighbours to the left of a finger-driven
/// front card (to the right with `mirror`). `cards[0]` is not returned; the
/// scene draws it.
#[allow(clippy::too_many_arguments)]
pub fn fan_around(
    front_cx: f32,
    front_cy: f32,
    scale: f32,
    cards: &[ToplevelId],
    alpha: f32,
    corner: f32,
    size: (f32, f32),
    mirror: bool,
) -> Vec<CardRect> {
    let (w, _h) = size;
    let gap = w * FOLDED_PEEK_FRAC * if mirror { -1.0 } else { 1.0 };
    cards
        .iter()
        .enumerate()
        .skip(1)
        .map(|(i, &toplevel)| CardRect {
            alpha,
            dim: depth_dim(i as f32),
            ..CardRect::at(
                toplevel,
                (front_cx - i as f32 * gap, front_cy),
                scale,
                corner,
                100usize.saturating_sub(i),
            )
        })
        .collect()
}

/// `(center_x, center_y, scale)`. A release into the switcher settles here.
pub fn front_slot(size: (f32, f32), mirror: bool) -> (f32, f32, f32) {
    let (w, h) = size;
    let cx = w - w * FRONT_SCALE / 2.0 - w * DOTS_GUTTER_FRAC;
    (if mirror { w - cx } else { cx }, h / 2.0, FRONT_SCALE)
}

/// Uses the same rubber-banded focus as the layout.
pub fn focused_card(cards: &[ToplevelId], scroll: f32) -> Option<ToplevelId> {
    let n = cards.len();
    if n == 0 {
        return None;
    }
    let i = clamp_focus(scroll, n).round().clamp(0.0, (n - 1) as f32) as usize;
    cards.get(i).copied()
}

/// Fades for the deck's icon badges and the focused card's title. Owns the
/// title text so the outgoing one survives its fade-out.
pub struct CardChrome {
    visible: Spring,
    title_alpha: Spring,
    shown: Option<ToplevelId>,
    text: String,
}

/// Below this a title counts as gone.
const TITLE_SWAP_ALPHA: f32 = 0.02;

impl Default for CardChrome {
    fn default() -> Self {
        Self::new()
    }
}

impl CardChrome {
    pub fn new() -> Self {
        Self {
            visible: Spring::new(0.0),
            title_alpha: Spring::new(0.0),
            shown: None,
            text: String::new(),
        }
    }

    /// `up`: the deck is on screen. `focused` is the card to title, if any.
    pub fn advance(&mut self, dt: f32, up: bool, focused: Option<(ToplevelId, &str)>) {
        self.visible.retarget(if up { 1.0 } else { 0.0 });
        self.visible.step(dt);

        match focused {
            Some((id, _)) if self.shown == Some(id) => self.title_alpha.retarget(1.0),
            Some((id, title)) => {
                // Nothing to cross-fade from: adopt at once.
                if self.shown.is_none() || self.title_alpha.value <= TITLE_SWAP_ALPHA {
                    self.shown = Some(id);
                    self.text.clear();
                    self.text.push_str(title);
                    self.title_alpha.value = 0.0;
                    self.title_alpha.velocity = 0.0;
                    self.title_alpha.retarget(1.0);
                } else {
                    self.title_alpha.retarget(0.0);
                }
            }
            None => self.title_alpha.retarget(0.0),
        }
        self.title_alpha.step(dt);
    }

    pub fn icon_alpha(&self) -> f32 {
        self.visible.value.clamp(0.0, 1.0)
    }

    /// `None` once fully faded.
    pub fn title(&self) -> Option<(ToplevelId, &str, f32)> {
        let alpha = self.icon_alpha() * self.title_alpha.value.clamp(0.0, 1.0);
        let id = self.shown?;
        (alpha > TITLE_SWAP_ALPHA && !self.text.is_empty()).then_some((
            id,
            self.text.as_str(),
            alpha,
        ))
    }

    pub fn is_animating(&self) -> bool {
        !self.visible.is_settled() || !self.title_alpha.is_settled()
    }
}

/// Soft rubber-banding past the ends.
fn clamp_focus(scroll: f32, n: usize) -> f32 {
    let max = (n as f32 - 1.0).max(0.0);
    if scroll < 0.0 {
        scroll * 0.3
    } else if scroll > max {
        max + (scroll - max) * 0.3
    } else {
        scroll
    }
}

pub fn hit_test(rects: &[CardRect], x: f32, y: f32, size: (f32, f32)) -> CardHit {
    let (w, h) = size;
    let mut best: Option<usize> = None;
    for (i, r) in rects.iter().enumerate() {
        if r.contains(x, y, (w, h)) && best.is_none_or(|b| r.z > rects[b].z) {
            best = Some(i);
        }
    }
    match best {
        Some(i) => CardHit::Card(i),
        None => CardHit::Empty,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (f32, f32) = (1224.0, 2700.0);
    const CORNER: f32 = 40.0;

    #[test]
    fn front_is_rightmost_when_folded() {
        let rects = layout(&[0, 1, 2], 0.0, SIZE, None, CORNER);
        let front = rects.iter().find(|r| r.toplevel == 0).unwrap();
        for r in &rects {
            if r.toplevel != 0 {
                assert!(front.center_x > r.center_x);
                assert!(front.scale >= r.scale);
                assert!(front.z >= r.z);
            }
        }
    }

    #[test]
    fn scroll_advances_focus_to_front_and_slides_active_off_right() {
        let s0 = layout(&[0, 1, 2], 0.0, SIZE, None, CORNER);
        let s1 = layout(&[0, 1, 2], 1.0, SIZE, None, CORNER);
        let front_x = s0.iter().find(|r| r.toplevel == 0).unwrap().center_x;
        let c1 = s1.iter().find(|r| r.toplevel == 1).unwrap();
        assert!((c1.center_x - front_x).abs() < 1.0);
        let c0 = s1.iter().find(|r| r.toplevel == 0).unwrap();
        assert!(c0.center_x > front_x);
        assert!(c0.z > c1.z);
    }

    #[test]
    fn newest_passed_card_parks_and_the_older_one_leaves() {
        let (w, _) = SIZE;
        let front_w = w * FRONT_SCALE;
        for focus in [1.0_f32, 2.0, 3.0] {
            let rects = layout(&[0, 1, 2, 3], focus, SIZE, None, CORNER);
            let f = focus as usize;
            let sliver = &rects[f - 1];
            let left = sliver.center_x - front_w / 2.0;
            assert!(left < w, "card vanished off the right at focus {focus}");
            assert!(
                (w - left) >= front_w * PASSED_PEEK_FRAC - 0.01,
                "peek too thin at focus {focus}: {}",
                w - left
            );
            for r in &rects[..f - 1] {
                assert!(
                    r.center_x - front_w / 2.0 >= w,
                    "superseded card still on screen at focus {focus}"
                );
            }
        }
    }

    #[test]
    fn right_sliver_is_the_card_above_the_active_one() {
        let rects = layout(&[0, 1, 2, 3], 2.0, SIZE, None, CORNER);
        let top = rects.iter().max_by_key(|r| r.z).unwrap();
        assert_eq!(top.toplevel, 1, "wrong card shows in the right sliver");
        assert!(rects[1].z > rects[0].z, "nearer parked card must win");
    }

    #[test]
    fn scroll_clamps_and_rubber_bands() {
        let a = layout(&[0, 1, 2], 5.0, SIZE, None, CORNER);
        let b = layout(&[0, 1, 2], 50.0, SIZE, None, CORNER);
        assert!(a.iter().all(|r| r.center_x.is_finite()));
        assert!(b.iter().all(|r| r.center_x.is_finite()));
    }

    #[test]
    fn single_card_centers() {
        let rects = layout(&[7], 0.0, SIZE, None, CORNER);
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0].toplevel, 7);
    }

    #[test]
    fn empty_is_empty() {
        assert!(layout(&[], 0.0, SIZE, None, CORNER).is_empty());
    }

    #[test]
    fn dim_grows_with_depth_and_front_is_clear() {
        let rects = layout(&[0, 1, 2, 3], 0.0, SIZE, None, CORNER);
        let front = rects.iter().find(|r| r.toplevel == 0).unwrap();
        assert_eq!(front.dim, 0.0, "front card is undimmed");
        for w in rects.windows(2) {
            assert!(w[1].dim > w[0].dim, "deeper card must be dimmer");
            assert!(w[1].dim <= DIM_MAX);
        }
    }

    #[test]
    fn dim_ramps_continuously_with_scroll() {
        let a = layout(&[0, 1, 2], 0.0, SIZE, None, CORNER)[1].dim;
        let b = layout(&[0, 1, 2], 0.5, SIZE, None, CORNER)[1].dim;
        assert!(b < a && b > 0.0, "dim {a} -> {b} should ease, not step");
        assert_eq!(layout(&[0, 1, 2], 1.0, SIZE, None, CORNER)[1].dim, 0.0);
    }

    #[test]
    fn passed_cards_are_never_dimmed() {
        let rects = layout(&[0, 1, 2], 1.5, SIZE, None, CORNER);
        assert_eq!(rects[0].dim, 0.0);
    }

    #[test]
    fn fan_neighbours_dim_by_depth() {
        let fan = fan_around(
            900.0,
            1350.0,
            FRONT_SCALE,
            &[0, 1, 2],
            1.0,
            CORNER,
            SIZE,
            false,
        );
        let mirrored = fan_around(900.0, 1350.0, FRONT_SCALE, &[0, 1], 1.0, CORNER, SIZE, true);
        assert!(
            mirrored[0].center_x > 900.0,
            "a mirrored fan opens rightwards"
        );
        assert_eq!(fan.len(), 2, "front card is not returned");
        assert!(fan[0].dim > 0.0 && fan[1].dim > fan[0].dim);
    }

    #[test]
    fn focused_card_follows_the_scroll() {
        assert_eq!(focused_card(&[7, 3, 1], 0.0), Some(7));
        assert_eq!(focused_card(&[7, 3, 1], 0.9), Some(3));
        assert_eq!(focused_card(&[7, 3, 1], 2.0), Some(1));
        assert_eq!(focused_card(&[7, 3, 1], -4.0), Some(7));
        assert_eq!(focused_card(&[7, 3, 1], 40.0), Some(1));
        assert_eq!(focused_card(&[], 0.0), None);
    }

    fn run(chrome: &mut CardChrome, focused: Option<(ToplevelId, &str)>, steps: usize) {
        for _ in 0..steps {
            chrome.advance(1.0 / 60.0, focused.is_some(), focused);
        }
    }

    #[test]
    fn chrome_fades_in_with_the_deck_and_out_when_it_leaves() {
        let mut c = CardChrome::new();
        assert_eq!(c.icon_alpha(), 0.0, "nothing drawn before the deck is up");
        c.advance(1.0 / 60.0, true, Some((1, "Terminal")));
        let first = c.icon_alpha();
        assert!(first > 0.0 && first < 1.0, "ramps in, doesn't pop: {first}");
        run(&mut c, Some((1, "Terminal")), 120);
        assert!(c.icon_alpha() > 0.99);
        c.advance(1.0 / 60.0, false, None);
        assert!(c.icon_alpha() < 1.0);
        run(&mut c, None, 120);
        assert!(c.icon_alpha() < 0.01);
        assert!(c.title().is_none());
    }

    #[test]
    fn title_cross_fades_when_the_focus_moves() {
        let mut c = CardChrome::new();
        run(&mut c, Some((1, "Terminal")), 120);
        let (id, text, alpha) = c.title().unwrap();
        assert_eq!((id, text), (1, "Terminal"));
        assert!(alpha > 0.99);

        c.advance(1.0 / 60.0, true, Some((2, "Browser")));
        let (id, text, alpha) = c.title().unwrap();
        assert_eq!((id, text), (1, "Terminal"), "old title fades out first");
        assert!(alpha < 1.0);

        run(&mut c, Some((2, "Browser")), 120);
        let (id, text, alpha) = c.title().unwrap();
        assert_eq!((id, text), (2, "Browser"));
        assert!(alpha > 0.99, "new title fades in to full: {alpha}");
    }

    #[test]
    fn first_title_needs_no_fade_out_first() {
        let mut c = CardChrome::new();
        run(&mut c, Some((1, "Terminal")), 12);
        let (id, _, alpha) = c.title().unwrap();
        assert_eq!(id, 1);
        assert!(alpha > 0.0);
    }

    #[test]
    fn untitled_window_draws_no_title() {
        let mut c = CardChrome::new();
        run(&mut c, Some((1, "")), 60);
        assert!(c.title().is_none());
        assert!(c.icon_alpha() > 0.0, "the badge still shows");
    }

    #[test]
    fn chrome_animates_only_while_a_fade_is_moving() {
        let mut c = CardChrome::new();
        assert!(!c.is_animating(), "idle at rest");
        c.advance(1.0 / 60.0, true, Some((1, "Terminal")));
        assert!(c.is_animating());
        run(&mut c, Some((1, "Terminal")), 300);
        assert!(!c.is_animating(), "settles so the render loop can idle");
    }

    fn view(rows: &[DeckRow], row_pos: f32, zoom: f32) -> DeckView<'_> {
        DeckView {
            rows,
            row_pos,
            zoom,
            mirror: false,
            close: None,
            corner_radius: CORNER,
        }
    }

    fn three_rows() -> Vec<DeckRow> {
        vec![
            DeckRow::new(vec![1, 0], 0),
            DeckRow::new(vec![5, 4, 3, 2], 1),
            DeckRow::new(vec![], 0),
        ]
    }

    #[test]
    fn every_empty_workspace_has_an_outline_in_its_row() {
        let rows = vec![
            DeckRow::new(vec![1], 0),
            DeckRow::new(vec![], 0),
            DeckRow::new(vec![2], 0),
            DeckRow::new(vec![], 0),
        ];
        let v = view(&rows, 0.0, 1.0);
        let ghosts = v.ghosts(SIZE);
        let at: Vec<_> = ghosts
            .iter()
            .map(|(j, g)| (*j, v.overview_row_at(g.center_y, SIZE)))
            .collect();
        assert_eq!(at, [(1, Some(1)), (3, Some(3))]);
    }

    #[test]
    fn the_current_row_lays_out_as_the_single_deck_does() {
        let rows = three_rows();
        let all = view(&rows, 1.0, 0.0).layout(SIZE);
        let alone = layout(&rows[1].cards, 1.0, SIZE, None, CORNER);
        for a in &alone {
            let r = all.iter().find(|r| r.toplevel == a.toplevel).unwrap();
            assert_eq!(
                (r.center_x, r.center_y, r.dim),
                (a.center_x, a.center_y, a.dim)
            );
            assert_eq!(r.row, 1);
        }
    }

    #[test]
    fn neighbour_rows_peek_in_dimmed_above_and_below() {
        let (_, h) = SIZE;
        let rows = three_rows();
        let v = view(&rows, 1.0, 0.0);
        let all = v.layout(SIZE);
        let above = all.iter().find(|r| r.toplevel == 1).unwrap();
        let bottom = above.center_y + h * above.scale / 2.0;
        assert!(
            bottom > 0.0 && bottom < h * 0.12,
            "a sliver at the top: {bottom}"
        );
        assert!(above.dim >= ROW_DIM);
        assert!(visible(above, SIZE));
        let [(_, ghost)] = v.ghosts(SIZE)[..] else {
            panic!("one empty workspace");
        };
        let top = ghost.center_y - h * ghost.scale / 2.0;
        assert!(top < h && top > h * 0.88, "and one at the bottom: {top}");
    }

    #[test]
    fn mirroring_flips_the_deck_but_not_the_overview() {
        let (w, _) = SIZE;
        let rows = three_rows();
        let plain = view(&rows, 1.0, 0.0).layout(SIZE);
        let mut v = view(&rows, 1.0, 0.0);
        v.mirror = true;
        for (a, b) in plain.iter().zip(v.layout(SIZE)) {
            assert!((a.center_x + b.center_x - w).abs() < 0.01);
        }
        let over = view(&rows, 1.0, 1.0).layout(SIZE);
        v.zoom = 1.0;
        for (a, b) in over.iter().zip(v.layout(SIZE)) {
            assert_eq!(a.center_x, b.center_x);
        }
    }

    #[test]
    fn overview_strips_run_left_to_right_one_per_row() {
        let rows = three_rows();
        let v = view(&rows, 1.0, 1.0);
        let all = v.layout(SIZE);
        let at = |t| all.iter().find(|r| r.toplevel == t).unwrap();
        // Row 1 is spatially 2 3 4 5.
        assert!(at(2).center_x < at(3).center_x && at(3).center_x < at(4).center_x);
        assert_eq!(at(2).center_y, at(5).center_y);
        assert!(at(0).center_y < at(2).center_y);
        assert!(all.iter().all(|r| r.scale == OVERVIEW_SCALE));
        assert!(all.iter().all(|r| visible(r, SIZE)), "everything fits");
        assert_eq!(v.overview_row_at(at(0).center_y, SIZE), Some(0));
        assert_eq!(v.overview_row_at(at(4).center_y, SIZE), Some(1));
        assert_eq!(v.overview_row_at(SIZE.1 * 0.99, SIZE), None);
        let [(_, ghost)] = v.ghosts(SIZE)[..] else {
            panic!("one empty workspace");
        };
        assert_eq!(v.overview_row_at(ghost.center_y, SIZE), Some(2));
        assert_eq!(ghost.center_x, at(2).center_x, "in the first column");
        // A wide output leaves room for the first row's badges.
        const WIDE: (f32, f32) = (1280.0, 800.0);
        let first = view(&rows, 1.0, 1.0).layout(WIDE)[0];
        let top = first.center_y - WIDE.1 * OVERVIEW_SCALE / 2.0;
        assert!(
            top > WIDE.0 * OVERVIEW_SCALE * CARD_ICON_FRAC * 1.3,
            "{top}"
        );
    }

    #[test]
    fn overview_packs_narrow_cards_with_an_even_gap() {
        let (w, _) = SIZE;
        let mut rows = vec![DeckRow::new(vec![3, 2, 1], 0), DeckRow::new(vec![], 0)];
        // Deck order: 3 is the rightmost. Spatially 1 (half), 2 (third), 3.
        rows[0].spans = vec![1.0, 1.0 / 3.0, 0.5];
        let all = view(&rows, 0.0, 1.0).layout(SIZE);
        let at = |t| all.iter().find(|r| r.toplevel == t).unwrap();
        let left = |t| at(t).center_x - w * OVERVIEW_SCALE / 2.0;
        let right = |t| left(t) + w * OVERVIEW_SCALE * at(t).span;
        let gap = w * OVERVIEW_COL_GAP;
        assert!((left(2) - right(1) - gap).abs() < 0.01);
        assert!((left(3) - right(2) - gap).abs() < 0.01);
        // A press lands on the card drawn there, not on a slot's empty rest.
        let y = at(1).center_y;
        let hit = |x| match hit_test(&all, x, y, SIZE) {
            CardHit::Card(i) => Some(all[i].toplevel),
            CardHit::Empty => None,
        };
        assert_eq!(hit(right(1) - 1.0), Some(1));
        assert_eq!(hit(right(1) + gap / 2.0), None);
        assert_eq!(hit(left(2) + 1.0), Some(2));
    }

    #[test]
    fn overview_keeps_the_focused_card_on_screen() {
        let rows = vec![DeckRow::new((0..9).collect(), 0), DeckRow::new(vec![], 0)];
        let all = view(&rows, 0.0, 1.0).layout(SIZE);
        // Deck index 0 is the rightmost window.
        assert!(visible(&all[0], SIZE));
        assert!(!visible(&all[8], SIZE), "the far end scrolled off");
    }

    #[test]
    fn a_dragged_card_drops_on_the_nearest_row() {
        let (_, h) = SIZE;
        let rows = three_rows();
        let v = view(&rows, 1.0, 0.0);
        assert_eq!(v.drop_row(1, 0.2 * h, h), 1);
        assert_eq!(v.drop_row(1, 0.5 * h, h), 2);
        assert_eq!(v.drop_row(1, -0.5 * h, h), 0);
        assert_eq!(v.drop_row(1, 5.0 * h, h), 2, "clamped to the empty row");
        assert_eq!(
            view(&rows, 1.0, 1.0).drop_row(0, 0.5 * h, h),
            2,
            "closer rows"
        );
    }

    #[test]
    fn close_button_sits_opposite_the_badge() {
        let (icon, cross) = chrome_rects(100.0, 500.0, 400.0, 400.0, 2.0, false);
        assert!(icon.x < cross.x && cross.x + cross.w <= 500.0);
        assert!(icon.y + icon.h < 500.0, "above the card");
        let (icon, cross) = chrome_rects(100.0, 500.0, 400.0, 400.0, 2.0, true);
        assert!(cross.x < icon.x && cross.x >= 100.0);
        assert!(dots_rect(SIZE, false).x > SIZE.0 / 2.0);
        assert_eq!(dots_rect(SIZE, true).x, 0.0);
    }

    #[test]
    fn close_button_keeps_clear_of_a_card_parked_in_front() {
        let (w, h) = SIZE;
        for mirror in [false, true] {
            let rows = [DeckRow::new(vec![0, 1, 2], 1)];
            let mut v = view(&rows, 0.0, 0.0);
            v.mirror = mirror;
            let all = v.layout(SIZE);
            let span = |c: &CardRect| (c.center_x - w * c.scale / 2.0, w * c.scale);
            let (x, cw) = span(&all[1]);
            let shown = shown_width((x, cw), all[..1].iter().map(span), mirror);
            assert!(shown < cw, "the parked card covers some of it");
            let (_, cross) = chrome_rects(x, h / 2.0, cw, shown, 2.0, mirror);
            let (px, pw) = span(&all[0]);
            assert!(
                cross.x + cross.w <= px || cross.x >= px + pw,
                "mirror={mirror}: {cross:?} under the parked card at {px}+{pw}"
            );
        }
        assert_eq!(
            shown_width((0.0, 100.0), [(10.0, 100.0)].into_iter(), false),
            50.0,
            "never less than half"
        );
    }

    #[test]
    fn deck_row_focus_follows_the_scroll_target() {
        let mut row = DeckRow::new(vec![7, 3, 1], 1);
        assert_eq!(row.focused(), Some(3));
        row.scroll.retarget(9.0);
        assert_eq!(row.focused(), Some(1));
        assert_eq!(DeckRow::new(vec![], 0).focused(), None);
    }

    #[test]
    fn hit_test_picks_topmost() {
        let rects = layout(&[0, 1, 2], 1.0, SIZE, None, CORNER);
        let front = rects.iter().max_by_key(|r| r.z).unwrap();
        match hit_test(&rects, front.center_x, front.center_y, SIZE) {
            CardHit::Card(i) => assert_eq!(rects[i].toplevel, front.toplevel),
            _ => panic!("expected a card hit at the front card center"),
        }
    }

    #[test]
    fn hit_test_empty_off_card() {
        let rects = layout(&[0], 0.0, SIZE, None, CORNER);
        assert!(matches!(hit_test(&rects, 5.0, 5.0, SIZE), CardHit::Empty));
    }

    #[test]
    fn close_lifts_only_that_card() {
        let base = layout(&[0, 1, 2], 0.0, SIZE, None, CORNER);
        let rects = layout(&[0, 1, 2], 0.0, SIZE, Some((1, 0.5)), CORNER);
        let closing = rects.iter().find(|r| r.toplevel == 1).unwrap();
        let base1 = base.iter().find(|r| r.toplevel == 1).unwrap();
        assert!(closing.center_y < base1.center_y);
        assert!((base1.center_y - closing.center_y - 0.5 * SIZE.1).abs() < 0.001);
        let other = rects.iter().find(|r| r.toplevel == 0).unwrap();
        assert_eq!(other.center_y, SIZE.1 / 2.0);
    }

    #[test]
    fn close_never_scales_the_card() {
        let base = layout(&[0, 1, 2], 0.0, SIZE, None, CORNER);
        let base1 = base.iter().find(|r| r.toplevel == 1).unwrap();
        for p in [0.25_f32, 0.5, 1.0, -0.08] {
            let rects = layout(&[0, 1, 2], 0.0, SIZE, Some((1, p)), CORNER);
            let c = rects.iter().find(|r| r.toplevel == 1).unwrap();
            assert_eq!(c.scale, base1.scale, "scale changed at progress {p}");
        }
    }

    #[test]
    fn negative_close_pushes_the_card_below_rest() {
        let base = layout(&[0, 1, 2], 0.0, SIZE, None, CORNER);
        let rects = layout(&[0, 1, 2], 0.0, SIZE, Some((1, -0.08)), CORNER);
        let base1 = base.iter().find(|r| r.toplevel == 1).unwrap();
        let pushed = rects.iter().find(|r| r.toplevel == 1).unwrap();
        assert!(pushed.center_y > base1.center_y);
        assert!((pushed.center_y - base1.center_y - 0.08 * SIZE.1).abs() < 0.001);
    }
}
