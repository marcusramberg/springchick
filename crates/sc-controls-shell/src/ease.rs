//! CSS's timing curves, since the design is written in them.

/// `cubic-bezier(x1, y1, x2, y2)` at `t` of the way through.
pub fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let at = |a: f32, b: f32, s: f32| {
        let r = 1.0 - s;
        3.0 * r * r * s * a + 3.0 * r * s * s * b + s * s * s
    };
    // x rises with s, so halving finds the s whose x is t.
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..24 {
        let mid = (low + high) / 2.0;
        if at(x1, x2, mid) < t {
            low = mid;
        } else {
            high = mid;
        }
    }
    at(y1, y2, (low + high) / 2.0)
}

/// The drawer's way in: `cubic-bezier(.2, .8, .2, 1)`.
pub fn ease_out(t: f32) -> f32 {
    cubic_bezier(0.2, 0.8, 0.2, 1.0, t)
}

/// CSS's `ease`.
pub fn ease(t: f32) -> f32 {
    cubic_bezier(0.25, 0.1, 0.25, 1.0, t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_from_nought_to_one() {
        for curve in [ease, ease_out] {
            assert_eq!((curve(0.0), curve(1.0)), (0.0, 1.0));
            let mut last = 0.0;
            for i in 1..=20 {
                let v = curve(i as f32 / 20.0);
                assert!(v >= last);
                last = v;
            }
        }
    }

    #[test]
    fn the_way_in_is_mostly_done_early() {
        assert!(ease_out(0.3) > 0.75);
        assert!((cubic_bezier(0.0, 0.0, 1.0, 1.0, 0.4) - 0.4).abs() < 1e-3);
    }
}
