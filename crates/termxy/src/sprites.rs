#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        alpha: f32,
    },
    Polygon {
        points: Vec<(f32, f32)>,
    },
    Stroke {
        path: Vec<Segment>,
        width: f32,
    },
    Fill {
        path: Vec<Segment>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Segment {
    Move(f32, f32),
    Line(f32, f32),
    Cubic([(f32, f32); 3]),
}

pub fn covers(c: char) -> bool {
    matches!(c as u32, 0x2500..=0x259F | 0x2800..=0x28FF | 0x1FB00..=0x1FB3B | 0xE0B0..=0xE0B7)
}

pub fn shapes(c: char, width: u32, height: u32, thickness: u32) -> Option<Vec<Shape>> {
    if !covers(c) {
        return None;
    }
    let cell = Cell {
        w: width.max(1),
        h: height.max(1),
        t: thickness.max(1),
    };
    let u = c as u32;
    Some(match u {
        0x2500..=0x257F => box_char(&cell, u),
        0x2580..=0x259F => block(&cell, u),
        0x2800..=0x28FF => braille(&cell, u - 0x2800),
        0x1FB00..=0x1FB3B => sextant(&cell, u),
        _ => powerline(&cell, u),
    })
}

#[derive(Clone, Copy)]
struct Cell {
    w: u32,
    h: u32,
    t: u32,
}

impl Cell {
    fn rect(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> Option<Shape> {
        self.shade(x0, y0, x1, y1, 1.0)
    }

    fn shade(&self, x0: u32, y0: u32, x1: u32, y1: u32, alpha: f32) -> Option<Shape> {
        let (x1, y1) = (x1.min(self.w), y1.min(self.h));
        if x0 >= x1 || y0 >= y1 {
            return None;
        }
        Some(Shape::Rect {
            x: x0 as f32,
            y: y0 as f32,
            w: (x1 - x0) as f32,
            h: (y1 - y0) as f32,
            alpha,
        })
    }

    fn fw(&self) -> f32 {
        self.w as f32
    }

    fn fh(&self) -> f32 {
        self.h as f32
    }

    fn ft(&self) -> f32 {
        self.t as f32
    }
}

const KAPPA: f32 = 0.552_284_8;

// (left, up, right, down) weights per char; 0 none, 1 light, 2 heavy, 3 double
const ROWS: [&str; 8] = [
    "1010202001010202101020200101020210102020010102020011002100120022",
    "1001200110022002011001200210022011002100120022000111012102110112",
    "0212022101220222110121011201110212022201210222021011201110212021",
    "1012201210222022111021101120212012102210122022201111211111212121",
    "1211111212122211122121121122222121222212122222221010202001010202",
    "3030030300310013003330011003300301300310033031001300330001310313",
    "0333310113033303303110133033313013103330313113133333001110011100",
    "0110000000000000100001000010000120000200002000021020010220100201",
];

fn weights(u: u32) -> [u32; 4] {
    let i = (u - 0x2500) as usize;
    let row = ROWS[i / 16].as_bytes();
    std::array::from_fn(|j| (row[(i % 16) * 4 + j] - b'0') as u32)
}

fn ext(wt: u32, t: u32, across: u32) -> (u32, u32) {
    let th = wt * t;
    let o = across.saturating_sub(th) / 2;
    (o, o + th)
}

fn strokes(wt: u32, t: u32, across: u32) -> Vec<(u32, u32)> {
    let (o, e) = ext(wt, t, across);
    if wt == 3 {
        vec![(o, o + t), (o + 2 * t, e)]
    } else {
        vec![(o, e)]
    }
}

fn arms(lo: u32, hi: u32, pl: u32, ph: u32, t: u32, len: u32, across: u32) -> Vec<[u32; 4]> {
    let perps: Vec<(u32, u32, u32, bool)> = [(pl, false), (ph, true)]
        .into_iter()
        .filter(|p| p.0 > 0)
        .map(|(wt, high)| {
            let (a, b) = ext(wt, t, len);
            (wt, a, b, high)
        })
        .collect();
    let mut out = Vec::new();
    for (is_lo, wt) in [(true, lo), (false, hi)] {
        if wt == 0 {
            continue;
        }
        for (i, (c0, c1)) in strokes(wt, t, across).into_iter().enumerate() {
            let high = i == 1;
            let cover = |p: &(u32, u32, u32, bool)| if is_lo { p.2 } else { p.1 };
            let butt = |p: &(u32, u32, u32, bool)| if is_lo { p.1 } else { p.2 };
            let inner = |p: &(u32, u32, u32, bool)| if is_lo { p.1 + t } else { p.2 - t };
            let e = if perps.is_empty() {
                let tw = lo.max(hi) * t;
                let a = len.saturating_sub(tw) / 2;
                if is_lo { a + tw } else { a }
            } else if wt < 3 {
                if is_lo {
                    perps.iter().map(|p| p.2).max().unwrap()
                } else {
                    perps.iter().map(|p| p.1).min().unwrap()
                }
            } else {
                let same = perps.iter().find(|p| p.3 == high);
                let other = perps.iter().find(|p| p.3 != high);
                let all_double = perps.iter().all(|p| p.0 == 3);
                match (same, other) {
                    (Some(s), _) if all_double => inner(s),
                    (Some(s), _) => butt(s),
                    (None, Some(o)) => cover(o),
                    (None, None) => unreachable!(),
                }
            };
            out.push(if is_lo {
                [0, e.min(len), c0, c1]
            } else {
                [e.min(len), len, c0, c1]
            });
        }
    }
    out
}

fn box_char(c: &Cell, u: u32) -> Vec<Shape> {
    match u {
        0x2504..=0x250B | 0x254C..=0x254F => return dashes(c, u),
        0x256D..=0x2570 => return rounded(c, u),
        0x2571..=0x2573 => {
            let mut v = Vec::new();
            if u != 0x2572 {
                v.extend(diagonal(c, true));
            }
            if u != 0x2571 {
                v.extend(diagonal(c, false));
            }
            return v;
        }
        _ => {}
    }
    let [l, up, r, d] = weights(u);
    let mut out = Vec::new();
    for [a0, a1, c0, c1] in arms(l, r, up, d, c.t, c.w, c.h) {
        out.extend(c.rect(a0, c0, a1, c1));
    }
    for [a0, a1, c0, c1] in arms(up, d, l, r, c.t, c.h, c.w) {
        out.extend(c.rect(c0, a0, c1, a1));
    }
    out
}

fn dashes(c: &Cell, u: u32) -> Vec<Shape> {
    let (n, vertical, heavy) = if u >= 0x254C {
        let k = u - 0x254C;
        (2, k >= 2, k % 2 == 1)
    } else {
        let k = u - 0x2504;
        (3 + k / 4, k % 4 >= 2, k % 2 == 1)
    };
    let (len, across) = if vertical { (c.h, c.w) } else { (c.w, c.h) };
    let (c0, c1) = ext(1 + heavy as u32, c.t, across);
    let gap = (len / (3 * n)).max(1);
    let lead = gap / 2;
    let mut out = Vec::new();
    for i in 0..n {
        let s = len * i / n + lead;
        let e = (len * (i + 1) / n).saturating_sub(gap - lead).max(s + 1);
        out.extend(if vertical {
            c.rect(c0, s, c1, e)
        } else {
            c.rect(s, c0, e, c1)
        });
    }
    out
}

fn rounded(c: &Cell, u: u32) -> Vec<Shape> {
    let (right, down) = match u {
        0x256D => (true, true),
        0x256E => (false, true),
        0x256F => (false, false),
        _ => (true, false),
    };
    let t = c.ft();
    let cx = ext(1, c.t, c.w).0 as f32 + t / 2.0;
    let cy = ext(1, c.t, c.h).0 as f32 + t / 2.0;
    let (ex, ey) = (
        if right { c.fw() } else { 0.0 },
        if down { c.fh() } else { 0.0 },
    );
    let r = (ex - cx).abs().min((ey - cy).abs());
    let (sx, sy) = (
        if right { 1.0 } else { -1.0 },
        if down { 1.0 } else { -1.0 },
    );
    let k = 1.0 - KAPPA;
    vec![Shape::Stroke {
        path: vec![
            Segment::Move(cx, ey),
            Segment::Line(cx, cy + sy * r),
            Segment::Cubic([
                (cx, cy + sy * r * k),
                (cx + sx * r * k, cy),
                (cx + sx * r, cy),
            ]),
            Segment::Line(ex, cy),
        ],
        width: t,
    }]
}

fn clip(poly: Vec<(f32, f32)>, w: f32, h: f32) -> Vec<(f32, f32)> {
    let planes = [
        (1.0, 0.0, 0.0),
        (-1.0, 0.0, w),
        (0.0, 1.0, 0.0),
        (0.0, -1.0, h),
    ];
    let mut cur = poly;
    for (a, b, k) in planes {
        let side = |p: (f32, f32)| a * p.0 + b * p.1 + k;
        let mut next = Vec::new();
        for i in 0..cur.len() {
            let (p, q) = (cur[i], cur[(i + 1) % cur.len()]);
            let (dp, dq) = (side(p), side(q));
            if dp >= 0.0 {
                next.push(p);
            }
            if (dp >= 0.0) != (dq >= 0.0) {
                let s = dp / (dp - dq);
                next.push((p.0 + s * (q.0 - p.0), p.1 + s * (q.1 - p.1)));
            }
        }
        cur = next;
        if cur.is_empty() {
            break;
        }
    }
    cur.into_iter()
        .map(|p| (p.0.clamp(0.0, w), p.1.clamp(0.0, h)))
        .collect()
}

fn polygon(points: Vec<(f32, f32)>) -> Option<Shape> {
    (points.len() >= 3).then_some(Shape::Polygon { points })
}

fn diagonal(c: &Cell, rising: bool) -> Option<Shape> {
    let (w, h) = (c.fw(), c.fh());
    let hd = c.ft() * w.hypot(h) / (2.0 * w);
    let at = |s: f32| {
        if rising {
            (w * s, h * (1.0 - s))
        } else {
            (w * s, h * s)
        }
    };
    let (a, b) = (at(-1.0), at(2.0));
    polygon(clip(
        vec![
            (a.0, a.1 - hd),
            (b.0, b.1 - hd),
            (b.0, b.1 + hd),
            (a.0, a.1 + hd),
        ],
        w,
        h,
    ))
}

fn block(c: &Cell, u: u32) -> Vec<Shape> {
    let (w, h) = (c.w, c.h);
    let bx = |k: u32| (w * k + 4) / 8;
    let by = |k: u32| (h * k + 4) / 8;
    let mut out = Vec::new();
    match u {
        0x2580 => out.extend(c.rect(0, 0, w, by(4))),
        0x2581..=0x2587 => out.extend(c.rect(0, by(8 - (u - 0x2580)), w, h)),
        0x2588 => out.extend(c.rect(0, 0, w, h)),
        0x2589..=0x258F => out.extend(c.rect(0, 0, bx(0x2590 - u), h)),
        0x2590 => out.extend(c.rect(bx(4), 0, w, h)),
        0x2591..=0x2593 => out.extend(c.shade(0, 0, w, h, (u - 0x2590) as f32 * 0.25)),
        0x2594 => out.extend(c.rect(0, 0, w, by(1))),
        0x2595 => out.extend(c.rect(bx(7), 0, w, h)),
        _ => {
            let mask = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14][(u - 0x2596) as usize];
            let (mx, my) = (bx(4), by(4));
            let quads = [
                (0, 0, mx, my),
                (mx, 0, w, my),
                (0, my, mx, h),
                (mx, my, w, h),
            ];
            for (i, q) in quads.into_iter().enumerate() {
                if mask >> i & 1 == 1 {
                    out.extend(c.rect(q.0, q.1, q.2, q.3));
                }
            }
        }
    }
    out
}

fn braille(c: &Cell, bits: u32) -> Vec<Shape> {
    const DOTS: [(u32, u32); 8] = [
        (0, 0),
        (0, 1),
        (0, 2),
        (1, 0),
        (1, 1),
        (1, 2),
        (0, 3),
        (1, 3),
    ];
    let xb = |i: u32| (c.w * i).div_ceil(2);
    let yb = |i: u32| (c.h * i + 2) / 4;
    let mut out = Vec::new();
    for (i, (col, row)) in DOTS.into_iter().enumerate() {
        if bits >> i & 1 == 0 {
            continue;
        }
        let (cw, rh) = (xb(col + 1) - xb(col), yb(row + 1) - yb(row));
        let s = ((cw.min(rh) * 3 + 2) / 5).max(1);
        let x = xb(col) + cw.saturating_sub(s) / 2;
        let y = yb(row) + rh.saturating_sub(s) / 2;
        out.extend(c.rect(x, y, x + s, y + s));
    }
    out
}

fn sextant(c: &Cell, u: u32) -> Vec<Shape> {
    let mut n = u - 0x1FB00 + 1;
    if n >= 21 {
        n += 1;
    }
    if n >= 42 {
        n += 1;
    }
    let xs = [0, c.w.div_ceil(2), c.w];
    let ys = [0, (2 * c.h + 3) / 6, (4 * c.h + 3) / 6, c.h];
    let mut out = Vec::new();
    for i in 0..6usize {
        if n >> i & 1 == 1 {
            let (col, row) = (i % 2, i / 2);
            out.extend(c.rect(xs[col], ys[row], xs[col + 1], ys[row + 1]));
        }
    }
    out
}

fn mirror(s: Shape, w: f32) -> Shape {
    let m = |p: (f32, f32)| (w - p.0, p.1);
    let seg = |g: Segment| match g {
        Segment::Move(x, y) => Segment::Move(w - x, y),
        Segment::Line(x, y) => Segment::Line(w - x, y),
        Segment::Cubic(p) => Segment::Cubic(p.map(m)),
    };
    match s {
        Shape::Polygon { points } => Shape::Polygon {
            points: points.into_iter().map(m).collect(),
        },
        Shape::Stroke { path, width } => Shape::Stroke {
            path: path.into_iter().map(seg).collect(),
            width,
        },
        Shape::Fill { path } => Shape::Fill {
            path: path.into_iter().map(seg).collect(),
        },
        r => r,
    }
}

fn powerline(c: &Cell, u: u32) -> Vec<Shape> {
    let k = u - 0xE0B0;
    let (w, h, t) = (c.fw(), c.fh(), c.ft());
    let hh = h / 2.0;
    let shape = match (k / 4) * 2 + (k & 1) {
        0 => polygon(vec![(0.0, 0.0), (w, hh), (0.0, h)]),
        1 => {
            let dh = t * w.hypot(hh) / hh;
            polygon(clip(
                vec![
                    (0.0, 0.0),
                    (w, hh),
                    (0.0, h),
                    (-dh, h),
                    (w - dh, hh),
                    (-dh, 0.0),
                ],
                w,
                h,
            ))
        }
        2 => {
            let mut path = half_ellipse(w, hh, hh);
            path.push(Segment::Line(0.0, 0.0));
            Some(Shape::Fill { path })
        }
        _ => {
            let (rx, ry) = ((w - t / 2.0).max(0.0), (hh - t / 2.0).max(0.0));
            Some(Shape::Stroke {
                path: half_ellipse(rx, ry, hh),
                width: t,
            })
        }
    };
    shape
        .into_iter()
        .map(|s| if k & 2 != 0 { mirror(s, w) } else { s })
        .collect()
}

fn half_ellipse(rx: f32, ry: f32, cy: f32) -> Vec<Segment> {
    let (y0, y1) = (cy - ry, cy + ry);
    vec![
        Segment::Move(0.0, y0),
        Segment::Cubic([(KAPPA * rx, y0), (rx, cy - KAPPA * ry), (rx, cy)]),
        Segment::Cubic([(rx, cy + KAPPA * ry), (KAPPA * rx, y1), (0.0, y1)]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(c: char, w: u32, h: u32, t: u32) -> Vec<u8> {
        let mut g = vec![0u8; (w * h) as usize];
        for s in shapes(c, w, h, t).unwrap() {
            if let Shape::Rect {
                x, y, w: rw, h: rh, ..
            } = s
            {
                assert!(
                    x.fract() == 0.0 && y.fract() == 0.0 && rw.fract() == 0.0 && rh.fract() == 0.0
                );
                assert!(x >= 0.0 && y >= 0.0 && x + rw <= w as f32 && y + rh <= h as f32);
                for yy in y as u32..(y + rh) as u32 {
                    for xx in x as u32..(x + rw) as u32 {
                        g[(yy * w + xx) as usize] += 1;
                    }
                }
            }
        }
        g
    }

    fn col(g: &[u8], w: u32, h: u32, x: u32) -> Vec<bool> {
        (0..h).map(|y| g[(y * w + x) as usize] > 0).collect()
    }

    fn row(g: &[u8], w: u32, y: u32) -> Vec<bool> {
        (0..w).map(|x| g[(y * w + x) as usize] > 0).collect()
    }

    fn each_size(mut f: impl FnMut(u32, u32, u32)) {
        for w in 7..=22 {
            for h in 15..=45 {
                for t in 1..=3 {
                    f(w, h, t);
                }
            }
        }
    }

    fn all_chars() -> impl Iterator<Item = char> {
        [
            0x2500..=0x259F,
            0x2800..=0x28FF,
            0x1FB00..=0x1FB3B,
            0xE0B0..=0xE0B7,
        ]
        .into_iter()
        .flatten()
        .map(|u| char::from_u32(u).unwrap())
    }

    #[test]
    fn coverage_and_small_cells() {
        for c in all_chars() {
            assert!(covers(c));
            for (w, h, t) in [
                (1, 1, 1),
                (1, 1, 3),
                (2, 1, 2),
                (1, 5, 3),
                (0, 0, 0),
                (9, 18, 1),
            ] {
                assert!(shapes(c, w, h, t).is_some(), "{c:?}");
            }
        }
        for c in [
            'a',
            '\u{24FF}',
            '\u{27FF}',
            '\u{2900}',
            '\u{1FAFF}',
            '\u{1FB3C}',
            '\u{E0AF}',
            '\u{E0B8}',
        ] {
            assert!(!covers(c));
            assert!(shapes(c, 9, 18, 1).is_none());
        }
        assert_eq!(shapes('\u{2800}', 9, 18, 1), Some(vec![]));
    }

    #[test]
    fn lines_touch_edges_at_one_offset() {
        let refs = [
            None,
            Some(('\u{2500}', '\u{2502}')),
            Some(('\u{2501}', '\u{2503}')),
            Some(('\u{2550}', '\u{2551}')),
        ];
        each_size(|w, h, t| {
            if w < 3 * t + 2 || h < 3 * t + 2 {
                return;
            }
            let rg = refs.map(|r| r.map(|(a, b)| (grid(a, w, h, t), grid(b, w, h, t))));
            for u in 0x2500..=0x257Fu32 {
                if matches!(u, 0x2504..=0x250B | 0x254C..=0x254F | 0x256D..=0x2573) {
                    continue;
                }
                let g = grid(char::from_u32(u).unwrap(), w, h, t);
                let [l, up, r, d] = weights(u);
                let none_x = vec![false; h as usize];
                let none_y = vec![false; w as usize];
                let href = |wt: usize, x: u32| {
                    rg[wt]
                        .as_ref()
                        .map_or(none_x.clone(), |p| col(&p.0, w, h, x))
                };
                let vref =
                    |wt: usize, y: u32| rg[wt].as_ref().map_or(none_y.clone(), |p| row(&p.1, w, y));
                let ctx = format!("{u:x} {w}x{h} t{t}");
                assert_eq!(col(&g, w, h, 0), href(l as usize, 0), "left {ctx}");
                assert_eq!(col(&g, w, h, w - 1), href(r as usize, w - 1), "right {ctx}");
                assert_eq!(row(&g, w, 0), vref(up as usize, 0), "up {ctx}");
                assert_eq!(row(&g, w, h - 1), vref(d as usize, h - 1), "down {ctx}");
            }
        });
    }

    #[test]
    fn rounded_corners_share_line_offsets() {
        each_size(|w, h, t| {
            let hl = grid('\u{2500}', w, h, t);
            let vl = grid('\u{2502}', w, h, t);
            let first_row = col(&hl, w, h, 0).iter().position(|&b| b).unwrap() as f32;
            let first_col = row(&vl, w, 0).iter().position(|&b| b).unwrap() as f32;
            let tf = t as f32;
            for u in 0x256D..=0x2570 {
                let s = shapes(char::from_u32(u).unwrap(), w, h, t).unwrap();
                let Shape::Stroke { path, width } = &s[0] else {
                    panic!()
                };
                assert_eq!(*width, tf);
                let Segment::Move(x0, y0) = path[0] else {
                    panic!()
                };
                let Some(&Segment::Line(x1, y1)) = path.last() else {
                    panic!()
                };
                assert!(y0 == 0.0 || y0 == h as f32);
                assert!(x1 == 0.0 || x1 == w as f32);
                assert_eq!(x0 - tf / 2.0, first_col);
                assert_eq!(y1 - tf / 2.0, first_row);
            }
        });
    }

    fn assert_tiles(parts: &[char], w: u32, h: u32, t: u32) {
        let mut sum = vec![0u8; (w * h) as usize];
        for &p in parts {
            for (a, b) in sum.iter_mut().zip(grid(p, w, h, t)) {
                *a += b;
            }
        }
        assert!(sum.iter().all(|&n| n == 1), "{parts:?} {w}x{h}");
    }

    #[test]
    fn complementary_blocks_tile() {
        each_size(|w, h, t| {
            assert_tiles(&['\u{2580}', '\u{2584}'], w, h, t);
            assert_tiles(&['\u{258C}', '\u{2590}'], w, h, t);
            assert_tiles(&['\u{2594}', '\u{2587}'], w, h, t);
            assert_tiles(&['\u{2595}', '\u{2589}'], w, h, t);
            assert_tiles(&['\u{2598}', '\u{259D}', '\u{2596}', '\u{2597}'], w, h, t);
            assert_tiles(&['\u{2598}', '\u{259D}', '\u{2584}'], w, h, t);
            assert_tiles(&['\u{2580}', '\u{2596}', '\u{2597}'], w, h, t);
            assert_tiles(&['\u{259B}', '\u{2597}'], w, h, t);
            assert_tiles(&['\u{259C}', '\u{2596}'], w, h, t);
            assert_tiles(&['\u{2599}', '\u{259D}'], w, h, t);
            assert_tiles(&['\u{259F}', '\u{2598}'], w, h, t);
            assert_tiles(&['\u{259A}', '\u{259E}'], w, h, t);
            assert_tiles(&['\u{258C}', '\u{259D}', '\u{2597}'], w, h, t);
        });
    }

    fn sextant_char(n: u32) -> char {
        let u = match n {
            63 => 0x2588,
            21 => 0x258C,
            42 => 0x2590,
            _ => 0x1FB00 + n - 1 - (n > 21) as u32 - (n > 42) as u32,
        };
        char::from_u32(u).unwrap()
    }

    #[test]
    fn sextants_tile() {
        each_size(|w, h, t| {
            for n in 1..63 {
                assert_tiles(&[sextant_char(n), sextant_char(63 - n)], w, h, t);
            }
        });
        let one = grid('\u{1FB00}', 9, 18, 1);
        assert_eq!(one.iter().map(|&n| n as u32).sum::<u32>(), 5 * 6);
    }

    #[test]
    fn eighths_are_monotone() {
        each_size(|w, h, t| {
            let mut prev = 0;
            for u in 0x2581..=0x2588 {
                let n: u32 = grid(char::from_u32(u).unwrap(), w, h, t)
                    .iter()
                    .map(|&b| b as u32)
                    .sum();
                assert!(n >= prev);
                prev = n;
            }
            assert_eq!(prev, w * h);
        });
    }

    #[test]
    fn double_joints_are_open() {
        let (w, h, t) = (13, 25, 1);
        let (ox, oy) = (ext(3, t, w).0, ext(3, t, h).0);
        let cross = grid('\u{256C}', w, h, t);
        assert_eq!(cross[((oy + t) * w + ox + t) as usize], 0);
        assert_eq!(cross[((oy + t) * w + ox) as usize], 0);
        assert_eq!(cross[((oy + t) * w) as usize], 0);
        assert!(cross[(oy * w) as usize] > 0);
        let single = grid('\u{253C}', w, h, t);
        assert!(single[((h / 2) * w + w / 2) as usize] > 0);
        let corner = grid('\u{2554}', w, h, t);
        assert!(corner[(oy * w + ox) as usize] > 0);
        assert_eq!(corner[((oy + t) * w + ox + t) as usize], 0);
        assert!(corner[((oy + 2 * t) * w + ox + 2 * t) as usize] > 0);
    }

    #[test]
    fn diagonals_meet_corners() {
        each_size(|w, h, t| {
            let (fw, fh) = (w as f32, h as f32);
            let near = |pts: &[(f32, f32)], x: f32, y: f32| {
                pts.iter()
                    .any(|p| (p.0 - x).abs() < 1e-3 && (p.1 - y).abs() < 1e-3)
            };
            for (u, corners) in [
                (0x2571, [(0.0, fh), (fw, 0.0)]),
                (0x2572, [(0.0, 0.0), (fw, fh)]),
            ] {
                let s = shapes(char::from_u32(u).unwrap(), w, h, t).unwrap();
                let Shape::Polygon { points } = &s[0] else {
                    panic!()
                };
                assert!(
                    points.iter().all(|p| p.0 >= -1e-3
                        && p.0 <= fw + 1e-3
                        && p.1 >= -1e-3
                        && p.1 <= fh + 1e-3)
                );
                for c in corners {
                    assert!(near(points, c.0, c.1));
                }
            }
            assert_eq!(shapes('\u{2573}', w, h, t).unwrap().len(), 2);
        });
    }

    #[test]
    fn powerline_stays_in_cell() {
        each_size(|w, h, t| {
            for u in 0xE0B0..=0xE0B7 {
                for s in shapes(char::from_u32(u).unwrap(), w, h, t).unwrap() {
                    let pts: Vec<(f32, f32)> = match s {
                        Shape::Polygon { points } => points,
                        Shape::Stroke { path, .. } | Shape::Fill { path } => path
                            .iter()
                            .flat_map(|g| match *g {
                                Segment::Move(x, y) | Segment::Line(x, y) => vec![(x, y)],
                                Segment::Cubic(p) => p.to_vec(),
                            })
                            .collect(),
                        Shape::Rect { .. } => panic!(),
                    };
                    let (fw, fh) = (w as f32, h as f32);
                    assert!(!pts.is_empty());
                    assert!(
                        pts.iter().all(|p| p.0 >= -1e-3
                            && p.0 <= fw + 1e-3
                            && p.1 >= -1e-3
                            && p.1 <= fh + 1e-3),
                        "{u:x}"
                    );
                }
            }
        });
    }
}
