//! Supersampling for mirrors. The shell renders finer than the phone panel so
//! the largest mirror gets its pixels 1:1; the panel shows that frame scaled
//! down. Physical sizes and the client scale grow by the same factor, so the
//! logical layout barely moves (the scale is snapped to a fractional-scale
//! step, the size is not). Pure.

/// A 4K monitor on a 1200-line panel lands at 1.8. Past 2 the GPU cost
/// outgrows what a phone-class part can draw every frame.
pub const MAX: f64 = 2.0;

/// Below this the mirror is so near the panel's size that a second resample
/// costs more sharpness than the extra pixels buy.
const MIN_GAIN: f64 = 1.05;

/// Fractional-scale steps are 1/120.
const STEPS: f64 = 120.0;

/// The factor that fits the panel's frame to the largest mirror pixel for
/// pixel, or 1 when no mirror wants more than the panel has.
pub fn for_mirrors(panel: (i32, i32), mirrors: impl IntoIterator<Item = (i32, i32)>) -> f64 {
    let (pw, ph) = panel;
    if pw <= 0 || ph <= 0 {
        return 1.0;
    }
    let best = mirrors
        .into_iter()
        .filter(|&(w, h)| w > 0 && h > 0)
        .map(|(w, h)| f64::min(f64::from(w) / f64::from(pw), f64::from(h) / f64::from(ph)))
        .fold(1.0, f64::max);
    if best < MIN_GAIN {
        1.0
    } else {
        best.min(MAX)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Resolved {
    /// Physical sizes grow by this: `size / base`.
    pub scale: f64,
    pub dpi: f64,
    pub size: (i32, i32),
}

/// The frame is `base * scale` exactly, so a mirror stays 1:1. The client
/// scale is snapped to a fractional-scale step: clients can only be told
/// those, and a buffer at any other scale would be resampled. Logical sizes
/// shift by the snap, under half a percent.
pub fn resolve(base_dpi: f64, base: (i32, i32), scale: f64) -> Resolved {
    let scale = scale.clamp(1.0, MAX);
    if scale == 1.0 {
        return Resolved {
            scale,
            dpi: base_dpi,
            size: base,
        };
    }
    let dpi = (base_dpi * scale * STEPS).round() / STEPS;
    let size = (
        (f64::from(base.0) * scale).round() as i32,
        (f64::from(base.1) * scale).round() as i32,
    );
    Resolved { scale, dpi, size }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_mirror_no_supersampling() {
        assert_eq!(for_mirrors((1920, 1200), []), 1.0);
    }

    #[test]
    fn fits_the_limiting_axis() {
        // 16:10 into 16:9: height limits, 1440/1200.
        let s = for_mirrors((1920, 1200), [(2560, 1440)]);
        assert!((s - 1.2).abs() < 1e-9, "{s}");
    }

    #[test]
    fn the_largest_mirror_wins() {
        let s = for_mirrors((1920, 1200), [(1920, 1080), (2560, 1440)]);
        assert!((s - 1.2).abs() < 1e-9, "{s}");
    }

    #[test]
    fn smaller_or_near_mirrors_dont_supersample() {
        assert_eq!(for_mirrors((1920, 1200), [(1920, 1080)]), 1.0);
        assert_eq!(for_mirrors((1920, 1200), [(2000, 1240)]), 1.0);
    }

    #[test]
    fn capped() {
        assert_eq!(for_mirrors((720, 1440), [(7680, 4320)]), MAX);
    }

    #[test]
    fn resolve_keeps_the_dpi_on_a_step() {
        let r = resolve(1.1, (1920, 1200), 1.2);
        assert!(((r.dpi * STEPS) - (r.dpi * STEPS).round()).abs() < 1e-9);
        // 1.32 is between steps; 158/120 is the nearest.
        assert!((r.dpi - 158.0 / 120.0).abs() < 1e-9, "{r:?}");
        // The size isn't snapped: a 2560x1440 mirror stays 1:1.
        assert_eq!(r.size, (2304, 1440));
        assert!((r.scale - 1.2).abs() < 1e-9);
    }

    #[test]
    fn resolve_identity() {
        let r = resolve(1.1, (1920, 1200), 1.0);
        assert_eq!(
            r,
            Resolved {
                scale: 1.0,
                dpi: 1.1,
                size: (1920, 1200)
            }
        );
    }
}
