//! The default output's volume, from `wpctl`.

use std::process::Command;

use crate::Sound;

pub const SINK: &str = "@DEFAULT_AUDIO_SINK@";

/// `None` without PipeWire or an output.
pub fn read() -> Option<Sound> {
    let out = Command::new("wpctl")
        .args(["get-volume", SINK])
        .output()
        .ok()?;
    parse(&String::from_utf8_lossy(&out.stdout))
}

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
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sound(volume: f32, muted: bool) -> Option<Sound> {
        Some(Sound { volume, muted })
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
