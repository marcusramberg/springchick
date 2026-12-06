//! A backlight or LED in sysfs: read there, set through logind, which lets
//! the session's user. Shared by sc-bar's slider and the compositor's
//! brightness keys.
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use dbus::blocking::Connection;

pub struct Light {
    dir: PathBuf,
    pub max: u32,
    min: u32,
    /// The value maps logarithmically onto the levels, as perceived
    /// brightness does, unless the driver says its scale already is (Phosh's
    /// `brightness-manager.c`).
    logarithmic: bool,
}

impl Light {
    pub fn backlight() -> Option<Light> {
        let dir = std::fs::read_dir("/sys/class/backlight")
            .ok()?
            .flatten()
            .next()?
            .path();
        let max: u32 = number(&dir.join("max_brightness"))?;
        let raw = std::fs::read_to_string(dir.join("type")).is_ok_and(|t| t.trim() == "raw");
        let min = if raw && max < 99 {
            0
        } else {
            (max / 100).max(1)
        };
        let scale = std::fs::read_to_string(dir.join("scale")).unwrap_or_default();
        Some(Light {
            dir,
            max,
            min,
            logarithmic: scale.trim() != "non-linear",
        })
    }

    /// The camera flash, where the kernel names it so.
    pub fn torch() -> Option<Light> {
        let dir = std::fs::read_dir("/sys/class/leds")
            .ok()?
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.to_str()
                    .is_some_and(|n| n.contains("torch") || n.contains("flash"))
            })?;
        let max = number(&dir.join("max_brightness"))?;
        Some(Light {
            dir,
            max,
            min: 0,
            logarithmic: false,
        })
    }

    pub fn level(&self) -> u32 {
        number(&self.dir.join("brightness")).unwrap_or(0)
    }

    /// 0..=1, perceptual.
    pub fn value(&self) -> Option<f32> {
        let level = number(&self.dir.join("brightness"))?;
        Some(self.value_of(level))
    }

    fn value_of(&self, level: u32) -> f32 {
        let level = level.clamp(self.min, self.max) as f32;
        let (min, max) = (self.min.max(1) as f32, self.max as f32);
        let value = if self.logarithmic {
            (level.max(1.0).log10() - min.log10()) / (max.log10() - min.log10())
        } else {
            (level - self.min as f32) / (max - self.min as f32)
        };
        // A one-step backlight has no range to be anywhere in.
        if value.is_nan() {
            1.0
        } else {
            value.clamp(0.0, 1.0)
        }
    }

    pub fn level_for(&self, value: f32) -> u32 {
        let (min, max) = (self.min.max(1) as f32, self.max as f32);
        let level = if self.logarithmic {
            10f32.powf(min.log10() + (max.log10() - min.log10()) * value)
        } else {
            self.min as f32 + (max - self.min as f32) * value
        };
        (level.round() as u32).clamp(self.min, self.max)
    }

    /// The level `delta` away in perceptual value, at least one level so a
    /// coarse scale still moves.
    pub fn step(&self, level: u32, delta: f32) -> u32 {
        let next = self.level_for(self.value_of(level) + delta);
        match next.cmp(&level) {
            std::cmp::Ordering::Equal if delta > 0.0 => (level + 1).min(self.max),
            std::cmp::Ordering::Equal if delta < 0.0 => level.saturating_sub(1).max(self.min),
            _ => next,
        }
    }

    /// `subsystem` is "backlight" or "leds".
    pub fn set(
        &self,
        system_bus: &Connection,
        subsystem: &str,
        level: u32,
        timeout: Duration,
    ) -> Result<(), dbus::Error> {
        let Some(name) = self.dir.file_name().and_then(|n| n.to_str()) else {
            return Ok(());
        };
        system_bus
            .with_proxy(
                "org.freedesktop.login1",
                "/org/freedesktop/login1/session/auto",
                timeout,
            )
            .method_call(
                "org.freedesktop.login1.Session",
                "SetBrightness",
                (subsystem, name, level),
            )
    }
}

fn number(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panel() -> Light {
        Light {
            dir: PathBuf::new(),
            max: 3628,
            min: 36,
            logarithmic: true,
        }
    }

    #[test]
    fn backlight_maps_the_value_logarithmically_and_back() {
        let light = panel();
        assert_eq!(light.level_for(0.0), 36);
        assert_eq!(light.level_for(1.0), 3628);
        let middle = light.level_for(0.5);
        assert!(middle > 300 && middle < 400, "{middle}");
        assert!((light.value_of(middle) - 0.5).abs() < 0.01);
    }

    #[test]
    fn steps_stay_in_range() {
        let light = panel();
        assert_eq!(light.step(3628, 0.05), 3628);
        assert_eq!(light.step(36, -0.05), 36);
        let up = light.step(360, 0.05);
        assert!(up > 360 && light.step(up, -0.05).abs_diff(360) <= 1);
    }

    #[test]
    fn a_coarse_scale_still_moves_one_level() {
        let light = Light {
            dir: PathBuf::new(),
            max: 7,
            min: 0,
            logarithmic: false,
        };
        assert_eq!(light.step(3, 0.05), 4);
        assert_eq!(light.step(3, -0.05), 2);
    }
}
