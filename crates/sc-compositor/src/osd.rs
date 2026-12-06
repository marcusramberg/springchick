//! Volume and brightness OSD state. The `wpctl` calls live in `keybinds`.
//! Drawn in the rail where there is one, else on the right edge.

use std::time::{Duration, Instant};

const HOLD: Duration = Duration::from_millis(1500);
const FADE: Duration = Duration::from_millis(300);
const FADE_IN: Duration = Duration::from_millis(120);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Level {
    #[default]
    Volume,
    Brightness,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Osd {
    pub kind: Level,
    /// 1.0 = 100%; the volume, as wpctl reports it, can exceed 1.
    pub level: f32,
    pub muted: bool,
    shown_at: Option<Instant>,
    /// When it last came up from hidden; repeats inside the hold keep it.
    appeared_at: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub kind: Level,
    pub level: f32,
    pub muted: bool,
    pub alpha: f32,
}

impl View {
    /// The rail's label: no % sign, which doesn't fit the rail.
    pub fn label(&self) -> String {
        match self.kind {
            Level::Volume if self.muted => "mute".into(),
            Level::Brightness if self.level <= 0.0 => "min".into(),
            _ => format!("{:.0}", self.level * 100.0),
        }
    }
}

impl Osd {
    pub fn new() -> Self {
        Osd::default()
    }

    pub fn show(&mut self, kind: Level, level: f32, muted: bool, now: Instant) {
        if !self.is_active(now) {
            self.appeared_at = Some(now);
        }
        self.kind = kind;
        self.level = level;
        self.muted = muted;
        self.shown_at = Some(now);
    }

    pub fn alpha(&self, now: Instant) -> f32 {
        let rise = self.appeared_at.map_or(1.0, |t| {
            now.saturating_duration_since(t).as_secs_f32() / FADE_IN.as_secs_f32()
        });
        fade_alpha(self.shown_at, now) * rise.min(1.0)
    }

    pub fn view(&self, now: Instant) -> Option<View> {
        self.is_active(now).then(|| View {
            kind: self.kind,
            level: self.level,
            muted: self.muted,
            alpha: self.alpha(now),
        })
    }

    pub fn is_active(&self, now: Instant) -> bool {
        fade_alpha(self.shown_at, now) > 0.0
    }
}

/// Full for [`HOLD`] after `shown_at`, then fading out over [`FADE`]. Shared
/// with the workspace minimap.
pub fn fade_alpha(shown_at: Option<Instant>, now: Instant) -> f32 {
    let Some(shown_at) = shown_at else {
        return 0.0;
    };
    let elapsed = now.saturating_duration_since(shown_at);
    if elapsed <= HOLD {
        1.0
    } else {
        let into_fade = elapsed - HOLD;
        if into_fade >= FADE {
            0.0
        } else {
            1.0 - into_fade.as_secs_f32() / FADE.as_secs_f32()
        }
    }
}

/// Parses `Volume: 0.45` or `Volume: 0.45 [MUTED]`.
pub fn parse_wpctl_volume(output: &str) -> Option<(f32, bool)> {
    let line = output
        .lines()
        .find(|l| l.trim_start().starts_with("Volume:"))?;
    let rest = line.trim_start().strip_prefix("Volume:")?.trim();
    let mut parts = rest.split_whitespace();
    let level: f32 = parts.next()?.parse().ok()?;
    let muted = rest.contains("[MUTED]");
    Some((level, muted))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_plain_volume_line() {
        assert_eq!(parse_wpctl_volume("Volume: 0.45\n"), Some((0.45, false)));
    }

    #[test]
    fn parses_a_muted_volume_line() {
        assert_eq!(
            parse_wpctl_volume("Volume: 0.45 [MUTED]\n"),
            Some((0.45, true))
        );
    }

    #[test]
    fn parses_amid_other_lines_and_over_100() {
        assert_eq!(
            parse_wpctl_volume("noise\n  Volume: 1.25\nmore"),
            Some((1.25, false))
        );
    }

    #[test]
    fn rejects_junk() {
        assert_eq!(parse_wpctl_volume("nope"), None);
        assert_eq!(parse_wpctl_volume("Volume: abc"), None);
    }

    #[test]
    fn alpha_is_zero_before_first_show() {
        assert_eq!(Osd::new().alpha(Instant::now()), 0.0);
    }

    #[test]
    fn alpha_holds_then_fades_then_gone() {
        let mut osd = Osd::new();
        let t0 = Instant::now();
        osd.show(Level::Volume, 0.5, false, t0);
        assert_eq!(osd.alpha(t0), 0.0);
        assert!(osd.is_active(t0));
        assert_eq!(osd.alpha(t0 + Duration::from_millis(120)), 1.0);
        assert_eq!(osd.alpha(t0 + Duration::from_millis(1500)), 1.0);
        let mid = osd.alpha(t0 + Duration::from_millis(1650));
        assert!((0.4..=0.6).contains(&mid), "mid alpha was {mid}");
        assert_eq!(osd.alpha(t0 + Duration::from_millis(1800)), 0.0);
        assert!(!osd.is_active(t0 + Duration::from_millis(1800)));
        assert!(osd.is_active(t0 + Duration::from_millis(1600)));
    }

    #[test]
    fn show_restarts_the_timer() {
        let mut osd = Osd::new();
        let t0 = Instant::now();
        osd.show(Level::Volume, 0.5, false, t0);
        let late = t0 + Duration::from_millis(1700);
        assert!(osd.alpha(late) < 1.0);
        osd.show(Level::Volume, 0.6, false, late);
        assert_eq!(osd.alpha(late), 1.0, "still up: no second fade-in");
        assert_eq!(osd.level, 0.6);
    }

    #[test]
    fn labels_fit_the_rail() {
        let view = |kind, level, muted| {
            View {
                kind,
                level,
                muted,
                alpha: 1.0,
            }
            .label()
        };
        assert_eq!(view(Level::Volume, 0.45, false), "45");
        assert_eq!(view(Level::Volume, 1.3, false), "130");
        assert_eq!(view(Level::Volume, 0.45, true), "mute");
        assert_eq!(view(Level::Brightness, 0.0, false), "min");
        assert_eq!(view(Level::Brightness, 1.0, false), "100");
    }
}
