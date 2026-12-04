//! The rail's battery: a status dot over a 3×3 grid, a ninth of the charge
//! to a grid dot. Which dots are lit and in what tone; drawing is `draw`'s.

/// Grid cells in reading order (0 top left, 8 bottom right), in the order they
/// light: the bottom row first, then up; in a row the centre, left, right.
pub const FILL: [usize; 9] = [7, 6, 8, 4, 3, 5, 1, 0, 2];

/// One fade of the charging dot, in seconds.
pub const FADE_PERIOD: f64 = 3.2;

/// Grid dots lit at `percent`: the nearest ninth, and one for any charge.
pub fn lit(percent: f32) -> usize {
    if percent <= 0.0 {
        0
    } else {
        ((percent / 100.0 * 9.0).round() as usize).clamp(1, 9)
    }
}

/// The grid's colour, by how many dots are lit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Green, above 3 dots.
    Good,
    /// Amber, at 2 or 3.
    Low,
    /// Red, at 1 or none.
    Critical,
}

pub fn tone(lit: usize) -> Tone {
    match lit {
        0..=1 => Tone::Critical,
        2..=3 => Tone::Low,
        _ => Tone::Good,
    }
}

/// The dot over the grid; the first that applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Blue, fading.
    Charging,
    /// Red, below 10%.
    Critical,
    /// Orange, below 30%.
    Low,
    /// In the grid's tone, at 100%.
    Full,
    Off,
}

pub fn status(percent: f32, charging: bool) -> Status {
    if charging {
        Status::Charging
    } else if percent < 10.0 {
        Status::Critical
    } else if percent < 30.0 {
        Status::Low
    } else if percent.round() >= 100.0 {
        Status::Full
    } else {
        Status::Off
    }
}

/// The charging dot's opacity `t` seconds in: from full down to 60% and back
/// over `FADE_PERIOD`.
pub fn fade(t: f64) -> f32 {
    let phase = (t / FADE_PERIOD).fract() * std::f64::consts::TAU;
    (0.8 + 0.2 * phase.cos()) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_dot_is_a_ninth_and_any_charge_lights_one() {
        assert_eq!(lit(0.0), 0);
        assert_eq!(lit(0.5), 1);
        assert_eq!(lit(5.0), 1);
        assert_eq!(lit(17.0), 2);
        assert_eq!(lit(67.0), 6);
        assert_eq!(lit(94.0), 8);
        assert_eq!(lit(95.0), 9);
        assert_eq!(lit(100.0), 9);
        assert_eq!(lit(120.0), 9);
    }

    #[test]
    fn the_grid_fills_bottom_up_centre_then_left_then_right() {
        let rows: Vec<_> = FILL.chunks(3).map(|r| r.to_vec()).collect();
        assert_eq!(rows, [vec![7, 6, 8], vec![4, 3, 5], vec![1, 0, 2]]);
        let mut every = FILL;
        every.sort();
        assert_eq!(every, [0, 1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn the_tone_follows_the_dots_lit() {
        assert_eq!(tone(0), Tone::Critical);
        assert_eq!(tone(1), Tone::Critical);
        assert_eq!(tone(2), Tone::Low);
        assert_eq!(tone(3), Tone::Low);
        assert_eq!(tone(4), Tone::Good);
        assert_eq!(tone(9), Tone::Good);
    }

    #[test]
    fn the_status_dot_takes_the_first_rule_that_applies() {
        assert_eq!(status(5.0, true), Status::Charging);
        assert_eq!(status(100.0, true), Status::Charging);
        assert_eq!(status(9.9, false), Status::Critical);
        assert_eq!(status(10.0, false), Status::Low);
        assert_eq!(status(29.9, false), Status::Low);
        assert_eq!(status(30.0, false), Status::Off);
        assert_eq!(status(99.0, false), Status::Off);
        assert_eq!(status(99.6, false), Status::Full);
        assert_eq!(status(100.0, false), Status::Full);
    }

    #[test]
    fn the_fade_runs_from_full_to_sixty_percent_and_back() {
        assert!((fade(0.0) - 1.0).abs() < 1e-6);
        assert!((fade(FADE_PERIOD / 2.0) - 0.6).abs() < 1e-6);
        assert!((fade(FADE_PERIOD) - 1.0).abs() < 1e-6);
        assert!((0..200).all(|i| (0.6 - 1e-6..=1.0 + 1e-6).contains(&fade(i as f64 * 0.05))));
    }
}
