//! The default output's volume as `wpctl get-volume` prints it. The rail's
//! icon comes from the Sound tool; this is for a shell without it, which
//! asks `wpctl` after a volume key.

use crate::Sound;

pub const SINK: &str = "@DEFAULT_AUDIO_SINK@";

/// Parses `Volume: 0.45` or `Volume: 0.45 [MUTED]`.
pub fn parse(output: &str) -> Option<Sound> {
    let line = output
        .lines()
        .find(|l| l.trim_start().starts_with("Volume:"))?;
    let rest = line.trim_start().strip_prefix("Volume:")?.trim();
    let volume = rest.split_whitespace().next()?.parse().ok()?;
    Some(Sound {
        volume,
        muted: rest.contains("[MUTED]"),
        failed: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sound(volume: f32, muted: bool) -> Option<Sound> {
        Some(Sound {
            volume,
            muted,
            failed: false,
        })
    }

    #[test]
    fn reads_wpctls_volume_line() {
        assert_eq!(parse("Volume: 0.45\n"), sound(0.45, false));
        assert_eq!(parse("Volume: 0.45 [MUTED]\n"), sound(0.45, true));
        assert_eq!(parse("noise\n  Volume: 1.25\nmore"), sound(1.25, false));
        assert_eq!(parse("nope"), None);
        assert_eq!(parse("Volume: abc"), None);
    }
}
