//! The workspace minimap: one strip of marks per workspace that has windows,
//! shown briefly when a step changes the window or workspace under an app.
//! Timed like the volume OSD.

use sc_layout::Rect;
use std::time::Instant;

/// A strip's height by its distance from the current workspace, logical px;
/// the last is for everything further.
const HEIGHTS: [f32; 4] = [16.0, 10.0, 7.0, 5.0];
/// `foreground` on a strip's marks, by the same distance. The window in
/// front is solid.
const WASHES: [f32; 4] = [0.5, 0.4, 0.25, 0.16];
/// A column as wide as the screen, logical px.
const UNIT: f32 = 66.0;
const GAP: f32 = 2.0;
/// Between the windows of a vertical split, within their column's mark.
const SPLIT_GAP: f32 = 1.0;
/// The least a split's piece is high; a strip too low for that draws its
/// columns whole.
const SPLIT_MIN: f32 = 2.0;
const ROW_GAP: f32 = 5.0;
const PAD: f32 = 10.0;
/// The bracket's reach past the marks it frames.
const BRACKET_OUT: f32 = 3.0;
/// A name's size by distance, logical px, and how opaque it is.
const NAME_SIZES: [f32; 4] = [11.0, 9.0, 8.0, 8.0];
const NAME_WASHES: [f32; 4] = [1.0, 0.55, 0.4, 0.3];
/// The widest a name gets before it is cut short, logical px.
pub const NAME_MAX: f32 = 88.0;
const NAME_GAP: f32 = 8.0;
/// A host's size by distance, logical px, and how opaque it is.
const HOST_SIZES: [f32; 4] = [10.0, 8.0, 7.0, 7.0];
const HOST_WASHES: [f32; 4] = [1.0, 0.6, 0.45, 0.35];
const HOST_GAP: f32 = 6.0;
/// What a cut workspace's marks keep of their wash.
const CUT_WASH: f32 = 0.5;
/// The least kept clear between the panel and the screen's sides.
const MARGIN: f32 = 16.0;
/// The panel's bottom, as a fraction of the screen height.
const BOTTOM: f32 = 0.91;

pub const MARK_RADIUS: f32 = 2.0;
pub const BRACKET_RADIUS: f32 = 4.0;
pub const BRACKET_STROKE: f32 = 1.5;
pub const PANEL_RADIUS: f32 = 8.0;
/// The panel's glass: `surface` at this over the blur, a `foreground`
/// hairline around it.
pub const PANEL_FILL: f32 = 0.72;
pub const PANEL_HAIRLINE: f32 = 0.08;
/// Sigma of the blur behind the panel, logical px.
pub const BLUR_SIGMA: f32 = 18.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Minimap {
    /// Column widths per workspace that has windows, in screen widths.
    pub rows: Vec<Vec<f32>>,
    /// `(row, column)` of the window in front.
    pub current: (usize, usize),
    /// How many windows each column holds, stacked top to bottom: a
    /// vertical split. A column not given holds one.
    pub stacks: Vec<Vec<usize>>,
    /// Where the window in front is in its column's stack, from the top.
    pub place: usize,
    /// Left edge of the view over the current row, in screen widths.
    pub scroll: f32,
    /// One per row.
    pub labels: Vec<Label>,
    shown_at: Option<Instant>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Label {
    /// Empty: none drawn.
    pub name: String,
    /// The machine a Rex session runs on; empty for this one.
    pub host: String,
    /// Its link is down.
    pub cut: bool,
}

impl Label {
    fn host_text(&self) -> Option<String> {
        match (self.host.is_empty(), self.cut) {
            (true, _) => None,
            (false, false) => Some(self.host.clone()),
            (false, true) => Some(format!("{} · offline", self.host)),
        }
    }
}

/// A name to draw, right-aligned on `right` and centred on `mid`.
#[derive(Clone, Debug, PartialEq)]
pub struct Name {
    pub text: String,
    pub right: f32,
    pub mid: f32,
    pub size: f32,
    pub wash: f32,
}

/// A remote workspace's host, left-aligned on `left` and centred on `mid`;
/// `cut` is drawn in `foreground`, the rest in `muted`.
#[derive(Clone, Debug, PartialEq)]
pub struct Host {
    pub text: String,
    pub left: f32,
    pub mid: f32,
    pub size: f32,
    pub wash: f32,
    pub cut: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    pub rect: Rect,
    /// `foreground` at this alpha.
    pub wash: f32,
}

/// Where everything goes, in physical px.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub panel: Rect,
    pub marks: Vec<Mark>,
    pub names: Vec<Name>,
    pub hosts: Vec<Host>,
    /// What the screen shows of the current row, when that isn't all of it.
    pub bracket: Option<Rect>,
}

impl Layout {
    /// The part of the panel to blur behind: pulled in until its square
    /// corners sit on the panel's round ones.
    pub fn frost(&self, scale: f32) -> Rect {
        let inset = PANEL_RADIUS * scale * (1.0 - std::f32::consts::FRAC_1_SQRT_2);
        Rect {
            x: self.panel.x + inset,
            y: self.panel.y + inset,
            w: self.panel.w - inset * 2.0,
            h: self.panel.h - inset * 2.0,
        }
    }
}

fn by_distance(steps: [f32; 4], d: usize) -> f32 {
    steps[d.min(steps.len() - 1)]
}

impl Minimap {
    pub fn show(
        &mut self,
        rows: Vec<Vec<f32>>,
        current: (usize, usize),
        scroll: f32,
        labels: Vec<Label>,
        now: Instant,
    ) {
        self.rows = rows;
        self.current = current;
        self.stacks = Vec::new();
        self.place = 0;
        self.scroll = scroll;
        self.labels = labels;
        self.shown_at = Some(now);
    }

    pub fn hide(&mut self) {
        self.shown_at = None;
    }

    pub fn alpha(&self, now: Instant) -> f32 {
        crate::osd::fade_alpha(self.shown_at, now)
    }

    pub fn is_active(&self, now: Instant) -> bool {
        self.alpha(now) > 0.0
    }

    /// The columns shown hold `stacks` windows each, and the window in
    /// front is `place` from the top of its own.
    pub fn stacked(&mut self, stacks: Vec<Vec<usize>>, place: usize) {
        self.stacks = stacks;
        self.place = place;
    }

    /// On a `width` by `height` screen: centred, its bottom at [`BOTTOM`].
    /// `None` with no windows anywhere. `measure` gives a name's width in
    /// physical px at a size in physical px, `measure_mono` a host's.
    pub fn layout(
        &self,
        width: f32,
        height: f32,
        scale: f32,
        measure: impl Fn(&str, f32) -> f32,
        measure_mono: impl Fn(&str, f32) -> f32,
    ) -> Option<Layout> {
        let total = |row: &Vec<f32>| row.iter().sum::<f32>();
        let widest = self.rows.iter().map(total).fold(0.0, f32::max);
        if widest <= 0.0 {
            return None;
        }
        let (gap, pad) = (GAP * scale, PAD * scale);
        let distance = |j: usize| j.abs_diff(self.current.0);
        let label = |j: usize| self.labels.get(j).filter(|l| !l.name.is_empty());
        let name_w = (0..self.rows.len())
            .filter_map(|j| {
                let size = by_distance(NAME_SIZES, distance(j)) * scale;
                label(j).map(|l| measure(&l.name, size).min(NAME_MAX * scale))
            })
            .fold(0.0, f32::max);
        let names_w = if name_w > 0.0 {
            name_w + NAME_GAP * scale
        } else {
            0.0
        };
        let host = |j: usize| {
            let l = self.labels.get(j)?;
            let text = l.host_text()?;
            let size = by_distance(HOST_SIZES, distance(j)) * scale;
            let w = measure_mono(&text, size);
            Some((l, text, size, HOST_GAP * scale + w))
        };
        let tails: Vec<f32> = (0..self.rows.len())
            .map(|j| host(j).map_or(0.0, |(.., tail)| tail))
            .collect();
        // Narrower marks before a panel wider than the screen.
        let room = width - (MARGIN + PAD) * 2.0 * scale - names_w + gap;
        let unit = self
            .rows
            .iter()
            .zip(&tails)
            .filter(|(row, _)| total(row) > 0.0)
            .map(|(row, tail)| (room - tail) / total(row))
            .fold(UNIT * scale, f32::min);
        let strips: f32 = (0..self.rows.len())
            .map(|j| by_distance(HEIGHTS, distance(j)) * scale)
            .sum();
        let content = self
            .rows
            .iter()
            .zip(&tails)
            .map(|(row, tail)| total(row) * unit + tail)
            .fold(0.0, f32::max);
        let panel_w = names_w + content - gap + pad * 2.0;
        let panel_h = strips + (self.rows.len() - 1) as f32 * ROW_GAP * scale + pad * 2.0;
        let panel = Rect {
            x: (width - panel_w) / 2.0,
            y: height * BOTTOM - panel_h,
            w: panel_w,
            h: panel_h,
        };

        let mut marks = Vec::new();
        let mut names = Vec::new();
        let mut hosts = Vec::new();
        let mut bracket = None;
        let (x, mut y) = (panel.x + pad + names_w, panel.y + pad);
        for (j, row) in self.rows.iter().enumerate() {
            let d = distance(j);
            let h = by_distance(HEIGHTS, d) * scale;
            if let Some(l) = label(j) {
                names.push(Name {
                    text: l.name.clone(),
                    right: panel.x + pad + name_w,
                    mid: y + h / 2.0,
                    size: by_distance(NAME_SIZES, d) * scale,
                    wash: by_distance(NAME_WASHES, d),
                });
            }
            let cut = self
                .labels
                .get(j)
                .is_some_and(|l| l.cut && !l.host.is_empty());
            let mut left = 0.0;
            for (i, &w) in row.iter().enumerate() {
                // A vertical split: one piece per window, top to bottom.
                let windows = self.stacks.get(j).and_then(|s| s.get(i));
                let windows = windows.copied().unwrap_or(1).max(1);
                let split = SPLIT_GAP * scale;
                let piece = (h + split) / windows as f32 - split;
                let pieces = if piece < SPLIT_MIN * scale {
                    1
                } else {
                    windows
                };
                let piece = (h + split) / pieces as f32 - split;
                for k in 0..pieces {
                    // A column drawn whole is in front if any of it is.
                    let front = (j, i) == self.current && (pieces == 1 || k == self.place);
                    marks.push(Mark {
                        rect: Rect {
                            x: x + left * unit,
                            y: y + k as f32 * (piece + split),
                            w: w * unit - gap,
                            h: piece,
                        },
                        wash: if front { 1.0 } else { by_distance(WASHES, d) }
                            * if cut { CUT_WASH } else { 1.0 },
                    });
                }
                left += w;
            }
            if let Some((l, text, size, _)) = host(j) {
                hosts.push(Host {
                    text,
                    left: x + left * unit - gap + HOST_GAP * scale,
                    mid: y + h / 2.0,
                    size,
                    wash: by_distance(HOST_WASHES, d),
                    cut: l.cut,
                });
            }
            if d == 0 && left > 1.0 + 1e-3 {
                let out = BRACKET_OUT * scale;
                bracket = Some(Rect {
                    x: x + self.scroll * unit - out,
                    y: y - out,
                    w: unit - gap + out * 2.0,
                    h: h + out * 2.0,
                });
            }
            y += h + ROW_GAP * scale;
        }
        Some(Layout {
            panel,
            marks,
            names,
            hosts,
            bracket,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn map(rows: &[&[f32]], current: (usize, usize), scroll: f32) -> Minimap {
        let mut m = Minimap::default();
        let rows = rows.iter().map(|r| r.to_vec()).collect();
        m.show(rows, current, scroll, Vec::new(), Instant::now());
        m
    }

    fn measure(text: &str, size: f32) -> f32 {
        text.chars().count() as f32 * size / 2.0
    }

    #[test]
    fn shows_holds_and_fades_like_the_volume_osd() {
        let mut m = Minimap::default();
        let t0 = Instant::now();
        assert!(!m.is_active(t0));
        m.show(vec![vec![0.5, 0.5], vec![0.5]], (1, 0), 0.0, Vec::new(), t0);
        assert_eq!(m.alpha(t0 + Duration::from_millis(1500)), 1.0);
        let mid = m.alpha(t0 + Duration::from_millis(1650));
        assert!((0.4..=0.6).contains(&mid), "{mid}");
        assert!(!m.is_active(t0 + Duration::from_millis(1800)));
        m.show(vec![vec![0.5]], (0, 0), 0.0, Vec::new(), t0);
        m.hide();
        assert!(!m.is_active(t0));
    }

    #[test]
    fn strips_taper_and_fade_with_distance_from_the_current_workspace() {
        let one: &[f32] = &[1.0];
        let m = map(&[one; 6], (1, 0), 0.0);
        let l = m.layout(1280.0, 800.0, 1.0, measure, measure).unwrap();
        let heights: Vec<f32> = l.marks.iter().map(|m| m.rect.h).collect();
        assert_eq!(heights, vec![10.0, 16.0, 10.0, 7.0, 5.0, 5.0]);
        let washes: Vec<f32> = l.marks.iter().map(|m| m.wash).collect();
        assert_eq!(washes, vec![0.4, 1.0, 0.4, 0.25, 0.16, 0.16]);
        let tops: Vec<f32> = l.marks.iter().map(|m| m.rect.y - l.panel.y).collect();
        assert_eq!(tops, vec![10.0, 25.0, 46.0, 61.0, 73.0, 83.0]);
        assert_eq!(l.panel.h, 98.0);
    }

    #[test]
    fn a_mark_is_as_wide_as_its_column_and_only_the_front_one_is_solid() {
        let m = map(&[&[0.5, 0.5, 1.0 / 3.0], &[1.0]], (0, 1), 0.0);
        let l = m.layout(1280.0, 800.0, 1.0, measure, measure).unwrap();
        let spans: Vec<(f32, f32)> = l
            .marks
            .iter()
            .map(|m| (m.rect.x - l.panel.x - 10.0, m.rect.w))
            .collect();
        assert_eq!(
            spans,
            vec![(0.0, 31.0), (33.0, 31.0), (66.0, 20.0), (0.0, 64.0)]
        );
        let washes: Vec<f32> = l.marks.iter().map(|m| m.wash).collect();
        assert_eq!(washes, vec![0.5, 1.0, 0.5, 0.4]);
    }

    #[test]
    fn the_panel_is_centred_with_its_bottom_at_91_percent() {
        let m = map(&[&[0.5, 0.5, 1.0 / 3.0], &[0.5]], (1, 0), 0.0);
        let l = m.layout(1280.0, 800.0, 2.0, measure, measure).unwrap();
        // Widest row 4/3 of 132, less a gap, in 20 of padding.
        assert_eq!(l.panel.w, 176.0 - 4.0 + 40.0);
        assert_eq!(l.panel.h, 40.0 + 20.0 + 10.0 + 32.0);
        assert_eq!(l.panel.x, (1280.0 - l.panel.w) / 2.0);
        assert_eq!(l.panel.y + l.panel.h, 728.0);
        assert_eq!(
            Minimap::default().layout(1280.0, 800.0, 1.0, measure, measure),
            None
        );
    }

    #[test]
    fn the_bracket_frames_the_view_only_over_a_row_wider_than_the_screen() {
        let fits = map(&[&[0.5, 0.5], &[1.0, 1.0]], (0, 0), 0.0);
        assert_eq!(
            fits.layout(1280.0, 800.0, 1.0, measure, measure)
                .unwrap()
                .bracket,
            None
        );

        let m = map(&[&[0.5, 0.5, 0.5]], (0, 2), 0.5);
        let l = m.layout(1280.0, 800.0, 1.0, measure, measure).unwrap();
        let b = l.bracket.unwrap();
        let (second, third) = (l.marks[1].rect, l.marks[2].rect);
        assert_eq!(b.x, second.x - 3.0);
        assert_eq!(b.x + b.w, third.x + third.w + 3.0);
        assert_eq!((b.y, b.h), (second.y - 3.0, 22.0));
    }

    #[test]
    fn a_long_row_gets_narrower_marks_before_it_leaves_the_screen() {
        let m = map(&[&[1.0; 10]], (0, 9), 9.0);
        let l = m.layout(360.0, 720.0, 1.0, measure, measure).unwrap();
        assert!((l.panel.x - 16.0).abs() < 1e-3, "{:?}", l.panel);
        assert!((l.panel.w - 328.0).abs() < 1e-3);
        let b = l.bracket.unwrap();
        let last = l.marks[9].rect;
        assert!((b.x + b.w - (last.x + last.w + 3.0)).abs() < 1e-3);
    }

    #[test]
    fn names_sit_left_of_the_strips_and_taper_with_them() {
        let mut m = map(&[&[1.0], &[1.0], &[1.0]], (1, 0), 0.0);
        let label = |name: &str| Label {
            name: name.into(),
            ..Default::default()
        };
        m.labels = vec![label("web"), label("code"), label("")];
        let l = m.layout(1280.0, 800.0, 1.0, measure, measure).unwrap();
        let names: Vec<(&str, f32, f32)> = l
            .names
            .iter()
            .map(|n| (n.text.as_str(), n.size, n.wash))
            .collect();
        assert_eq!(names, vec![("web", 9.0, 0.55), ("code", 11.0, 1.0)]);
        assert_eq!(l.marks[0].rect.x - l.panel.x, 10.0 + 22.0 + 8.0);
        assert_eq!(l.names[0].right, l.panel.x + 10.0 + 22.0);
        assert_eq!(l.names[1].mid, l.marks[1].rect.y + 8.0);
        assert_eq!(l.panel.w, 20.0 + 30.0 + 64.0);
    }

    #[test]
    fn a_long_name_is_cut_and_no_names_take_no_room() {
        let mut m = map(&[&[1.0]], (0, 0), 0.0);
        m.labels = vec![Label {
            name: "a".repeat(40),
            ..Default::default()
        }];
        let l = m.layout(1280.0, 800.0, 1.0, measure, measure).unwrap();
        assert_eq!(l.marks[0].rect.x - l.panel.x, 10.0 + NAME_MAX + 8.0);

        m.labels = vec![Label::default()];
        let l = m.layout(1280.0, 800.0, 1.0, measure, measure).unwrap();
        assert_eq!(l.marks[0].rect.x - l.panel.x, 10.0);
        assert!(l.names.is_empty());
    }

    #[test]
    fn a_remote_workspaces_host_hugs_the_end_of_its_own_strip() {
        let mut m = map(&[&[1.0, 1.0, 1.0], &[0.5], &[1.0]], (0, 0), 0.0);
        let host = |host: &str, cut| Label {
            host: host.into(),
            cut,
            ..Default::default()
        };
        m.labels = vec![Label::default(), host("fox", false), host("pi", true)];
        let l = m.layout(1280.0, 800.0, 1.0, measure, measure).unwrap();
        let hosts: Vec<(&str, f32, f32, bool)> = l
            .hosts
            .iter()
            .map(|h| (h.text.as_str(), h.size, h.wash, h.cut))
            .collect();
        assert_eq!(
            hosts,
            vec![("fox", 8.0, 0.6, false), ("pi · offline", 7.0, 0.45, true)]
        );
        let (fox, pi) = (l.marks[3].rect, l.marks[4].rect);
        assert_eq!(l.hosts[0].left, fox.x + fox.w + 6.0);
        assert_eq!(l.hosts[0].mid, fox.y + fox.h / 2.0);
        assert_eq!(l.hosts[1].left, pi.x + pi.w + 6.0);
        // The widest strip, not the tags, sets the panel.
        assert_eq!(l.panel.w, 20.0 + 3.0 * 66.0 - 2.0);
        assert_eq!(l.marks[4].wash, 0.25 * 0.5);
        assert_eq!(l.marks[3].wash, 0.4);
    }

    #[test]
    fn a_host_after_the_widest_strip_widens_the_panel() {
        let mut m = map(&[&[1.0]], (0, 0), 0.0);
        m.labels = vec![Label {
            host: "fox".into(),
            ..Default::default()
        }];
        let l = m.layout(1280.0, 800.0, 1.0, measure, measure).unwrap();
        assert_eq!(l.panel.w, 20.0 + 64.0 + 6.0 + 15.0);

        let mut m = map(&[&[1.0; 10]], (0, 9), 9.0);
        m.labels = vec![Label {
            host: "fox".into(),
            ..Default::default()
        }];
        let l = m.layout(360.0, 720.0, 1.0, measure, measure).unwrap();
        assert!((l.panel.w - 328.0).abs() < 1e-3, "{:?}", l.panel);
    }

    #[test]
    fn the_frost_stays_inside_the_panels_round_corners() {
        let m = map(&[&[1.0]], (0, 0), 0.0);
        let l = m.layout(1280.0, 800.0, 1.0, measure, measure).unwrap();
        let f = l.frost(1.0);
        // The frost's corner, from the centre of the panel's corner arc.
        let d = PANEL_RADIUS - (f.x - l.panel.x);
        assert!((d.hypot(d) - PANEL_RADIUS).abs() < 1e-3);
        assert_eq!(f.x + f.w / 2.0, l.panel.x + l.panel.w / 2.0);
    }

    #[test]
    fn a_vertical_split_divides_its_column_s_mark_top_to_bottom() {
        let mut m = map(&[&[0.5, 0.5]], (0, 0), 0.0);
        let whole = m.layout(1000.0, 1000.0, 1.0, measure, measure).unwrap();
        m.stacked(vec![vec![3, 1]], 1);
        let l = m.layout(1000.0, 1000.0, 1.0, measure, measure).unwrap();
        assert_eq!(l.panel, whole.panel, "the panel is the same");
        assert_eq!(l.marks.len(), 4);
        let column = whole.marks[0].rect;
        for piece in &l.marks[..3] {
            assert_eq!((piece.rect.x, piece.rect.w), (column.x, column.w));
        }
        assert_eq!(l.marks[0].rect.y, column.y, "from the column's top");
        let last = l.marks[2].rect;
        assert!(
            (last.y + last.h - (column.y + column.h)).abs() < 1e-3,
            "to its bottom"
        );
        for pair in l.marks[..3].windows(2) {
            let between = pair[1].rect.y - (pair[0].rect.y + pair[0].rect.h);
            assert!((between - SPLIT_GAP).abs() < 1e-3);
            assert!((pair[0].rect.h - pair[1].rect.h).abs() < 1e-3, "evenly");
        }
        let washes: Vec<f32> = l.marks.iter().map(|m| m.wash).collect();
        assert_eq!(
            washes,
            [WASHES[0], 1.0, WASHES[0], WASHES[0]],
            "only the window in front"
        );
        assert_eq!(l.marks[3], whole.marks[1], "a column of one is whole");
    }

    #[test]
    fn a_strip_too_low_to_split_draws_its_columns_whole() {
        let one: &[f32] = &[1.0];
        let mut m = map(&[one, one, one, one], (0, 0), 0.0);
        let whole = m.layout(1000.0, 1000.0, 1.0, measure, measure).unwrap();
        m.stacked(vec![vec![6], vec![1], vec![1], vec![3]], 4);
        let l = m.layout(1000.0, 1000.0, 1.0, measure, measure).unwrap();
        let rects = |l: &Layout| l.marks.iter().map(|m| m.rect).collect::<Vec<_>>();
        assert_eq!(rects(&l), rects(&whole), "six in 16 px, three in 5");
        assert_eq!(
            l.marks[0].wash, 1.0,
            "in front, whichever of its windows is"
        );
        m.stacked(vec![vec![1], vec![1], vec![1], vec![2]], 0);
        let l = m.layout(1000.0, 1000.0, 1.0, measure, measure).unwrap();
        assert_eq!(l.marks.len(), 5, "two fit the lowest strip");
    }

    #[test]
    fn showing_again_forgets_the_splits() {
        let mut m = map(&[&[1.0]], (0, 0), 0.0);
        m.stacked(vec![vec![2]], 1);
        m.show(vec![vec![1.0]], (0, 0), 0.0, Vec::new(), Instant::now());
        assert_eq!((m.stacks.len(), m.place), (0, 0));
    }
}
