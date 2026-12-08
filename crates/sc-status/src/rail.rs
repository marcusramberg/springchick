//! The rail down the left of a wide output: the clock at the top, hours over
//! minutes, the status icons stacked up from the bottom. The workspace dots go
//! right under the clock (`style::rail`). Logical px on a scaled canvas.

use skia_safe::{Canvas, Color, Font, Paint, Rect};

use sc_config::style::{rail, wash};
use sc_config::RailIcon;

use crate::dots;
use crate::icons::{self, Ink};
use crate::symbols::Symbol;
use crate::Status;

/// fjordxy's `fontSize`.
pub const CLOCK_SIZE: f32 = 13.0;
/// fjordxy's `gaugeHeight`.
pub const GAUGE: f32 = 10.0;

pub fn rgba(rgb: u32, alpha: f32) -> Color {
    Color::from(((alpha.clamp(0.0, 1.0) * 255.0) as u32) << 24 | rgb)
}

fn fill(color: Color) -> Paint {
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(color);
    paint
}

/// How long a connection in progress takes to fill its icon, seconds.
const STEP_SECS: f64 = 1.2;
/// From the rail's foot to the bottom icon's.
const FOOT: f32 = 11.0;
/// Between one icon's visible edge and the next.
const ICON_GAP: f32 = 12.0;

/// The rail's contents, `w` × `h`. Two magnets: the clock sticks to the
/// top, the icons to the foot, `order` top to bottom. Unset, an icon shows
/// only while it has news ([`news`]). Only what the machine has shows,
/// closed up towards the foot. `clock` is
/// `HH:MM`; `secs` the time the icons move by, `None` to hold them still.
#[allow(clippy::too_many_arguments)]
pub fn column(
    canvas: &Canvas,
    (w, h): (f32, f32),
    clock: &str,
    status: &Status,
    theme: &sc_config::Theme,
    font: &mut Font,
    secs: Option<f64>,
    order: Option<&[RailIcon]>,
) {
    let x = w / 2.0;
    // The minutes in `muted` at half, as fjordxy's rail has them.
    let inks = [rgba(theme.foreground, 1.0), rgba(theme.muted, 0.5)];
    font.set_size(CLOCK_SIZE);
    let cap = font.metrics().1.cap_height;
    for (i, part) in clock.split(':').take(2).enumerate() {
        let width = font.measure_str(part, None).0;
        let at = (x - width / 2.0, rail::clock_y(i) + cap / 2.0);
        canvas.draw_str(part, at, font, &fill(inks[i]));
    }
    let ink = Ink::new(theme);
    let fade = secs.map_or(1.0, dots::fade);
    let t = secs.map(|s| (s / STEP_SECS).fract() as f32);
    let mut foot = h - FOOT;
    let shown = |&&icon: &&RailIcon| order.is_some() || news(icon, status);
    for &icon in order.unwrap_or(&RailIcon::ALL).iter().rev().filter(shown) {
        let Some((iw, ih)) = size(icon, status) else {
            continue;
        };
        let top = foot - ih;
        canvas.save();
        canvas.translate(((x - iw / 2.0).round(), top));
        match icon {
            RailIcon::Battery => {
                if let Some((percent, _)) = status.battery {
                    let (cx, cy) = (iw / 2.0, ih / 2.0);
                    battery_dots(canvas, (cx, cy), percent, status.charging(), fade, theme);
                }
            }
            RailIcon::Wifi => status
                .wifi
                .into_iter()
                .for_each(|s| icons::wifi(canvas, s, &ink, t)),
            RailIcon::Cellular => {
                if let Some(quality) = status.cellular {
                    cellular(
                        canvas,
                        (0.0, GAUGE / 2.0),
                        signal_bars(quality),
                        ink.lit,
                        ink.idle,
                    );
                }
            }
            RailIcon::Bluetooth => status
                .bluetooth
                .into_iter()
                .for_each(|s| icons::bluetooth(canvas, s, &ink)),
            RailIcon::Sound => status
                .sound
                .into_iter()
                .for_each(|s| icons::sound(canvas, s, &ink)),
            RailIcon::Displays => status
                .displays
                .into_iter()
                .for_each(|s| icons::displays(canvas, s, &ink)),
            RailIcon::Tailscale => status
                .tailscale
                .into_iter()
                .for_each(|s| icons::tailscale(canvas, s, &ink, t)),
            RailIcon::Assistant => {}
        }
        canvas.restore();
        foot = top - ICON_GAP;
    }
}

/// Whether an icon's state is worth a glance: the battery always, the rest
/// only when they're not as usual.
pub fn news(icon: RailIcon, status: &Status) -> bool {
    use crate::{Bluetooth, Displays, Tailscale, Wifi};
    match icon {
        RailIcon::Battery => true,
        RailIcon::Wifi => match status.wifi {
            Some(Wifi::Connected { strength, online }) => !online || strength < 34,
            Some(Wifi::Connecting) => true,
            _ => status.offline,
        },
        RailIcon::Cellular => status.cellular.is_some_and(|q| signal_bars(q) <= 1),
        RailIcon::Bluetooth => status.bluetooth == Some(Bluetooth::Connected),
        RailIcon::Sound => status
            .sound
            .is_some_and(|s| s.muted || (s.volume * 100.0).round() <= 0.0),
        RailIcon::Displays => status.displays == Some(Displays::External),
        RailIcon::Tailscale => matches!(
            status.tailscale,
            Some(
                Tailscale::Starting
                    | Tailscale::NeedsLogin
                    | Tailscale::Running { exit_node: true }
            )
        ),
        RailIcon::Assistant => false,
    }
}

/// An icon's size, while the machine has what it shows.
pub fn size(icon: RailIcon, status: &Status) -> Option<(f32, f32)> {
    match icon {
        RailIcon::Battery => status.battery.map(|_| (13.0, 18.0)),
        RailIcon::Wifi => status.wifi.map(|_| icons::WIFI),
        RailIcon::Cellular => status.cellular.map(|_| (14.0, GAUGE)),
        RailIcon::Bluetooth => status.bluetooth.map(|_| icons::BLUETOOTH),
        RailIcon::Sound => status.sound.map(|_| icons::SOUND),
        RailIcon::Displays => status.displays.map(|_| icons::DISPLAYS),
        RailIcon::Tailscale => status.tailscale.map(|_| icons::TAILSCALE),
        RailIcon::Assistant => None,
    }
}

/// The battery as dots, centred on (`x`, `y`): a status dot over a 3×3
/// grid, a ninth of the charge to a grid dot. `fade` is the charging dot's
/// opacity.
fn battery_dots(
    canvas: &Canvas,
    (x, y): (f32, f32),
    percent: f32,
    charging: bool,
    fade: f32,
    theme: &sc_config::Theme,
) {
    const DOT: f32 = 3.0;
    const PITCH: f32 = DOT + 2.0;
    // Whole px, so the dots stay sharp.
    let left = (x - (2.0 * PITCH + DOT) / 2.0).round();
    let top = (y - (3.0 * PITCH + DOT) / 2.0).round();
    let dot = |col: f32, row: f32, color: Color| {
        let at = Rect::from_xywh(left + col * PITCH, top + row * PITCH, DOT, DOT);
        canvas.draw_rect(at, &fill(color));
    };
    let lit = dots::lit(percent);
    let level = rgba(
        match dots::tone(lit) {
            dots::Tone::Good => theme.positive,
            dots::Tone::Low => theme.warning,
            dots::Tone::Critical => theme.badge,
        },
        1.0,
    );
    let status = match dots::status(percent, charging) {
        dots::Status::Charging => Some(rgba(theme.charging, fade)),
        dots::Status::Critical => Some(rgba(theme.badge, 1.0)),
        dots::Status::Low => Some(rgba(theme.warning, 1.0)),
        dots::Status::Full => Some(level),
        dots::Status::Off => None,
    };
    if let Some(color) = status {
        dot(1.0, 0.0, color);
    }
    let off = rgba(theme.foreground, wash::FILL);
    for cell in 0..9 {
        let on = dots::FILL[..lit].contains(&cell);
        let (col, row) = ((cell % 3) as f32, (cell / 3 + 1) as f32);
        dot(col, row, if on { level } else { off });
    }
}

/// Four signal bars from `x`, centred on `y`, the first `lit` in `mark`.
pub fn cellular(canvas: &Canvas, (x, y): (f32, f32), lit: usize, mark: Color, faint: Color) {
    for i in 0..4 {
        let h = GAUGE - 2.0 * (3 - i) as f32;
        let bar = Rect::from_xywh(x + 4.0 * i as f32, y + GAUGE / 2.0 - h, 2.0, h);
        canvas.draw_rect(bar, &fill(if i < lit { mark } else { faint }));
    }
}

/// Bars lit at a modem quality of 0..100, by Phosh's thresholds.
pub fn signal_bars(quality: u8) -> usize {
    [5, 30, 55, 80].iter().filter(|&&t| quality > t).count()
}

/// The bands lit at a strength of 0..100.
pub fn wifi_symbol(strength: u8) -> Symbol {
    match strength {
        67.. => Symbol::Wifi,
        34.. => Symbol::WifiHigh,
        _ => Symbol::WifiLow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Bluetooth, Displays, Sound, Tailscale, Wifi};

    #[test]
    fn a_quiet_machine_shows_only_its_battery() {
        let quiet = Status {
            battery: Some((64.0, false)),
            wifi: Some(Wifi::Connected {
                strength: 80,
                online: true,
            }),
            bluetooth: Some(Bluetooth::Idle),
            sound: Some(Sound {
                volume: 0.4,
                muted: false,
            }),
            displays: Some(Displays::BuiltIn),
            tailscale: Some(Tailscale::Running { exit_node: false }),
            ..Status::default()
        };
        let shown = |s: &Status| {
            RailIcon::ALL
                .into_iter()
                .filter(|&i| news(i, s))
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(&quiet), [RailIcon::Battery]);
        let busy = Status {
            wifi: Some(Wifi::Connected {
                strength: 80,
                online: false,
            }),
            bluetooth: Some(Bluetooth::Connected),
            sound: Some(Sound {
                volume: 0.4,
                muted: true,
            }),
            displays: Some(Displays::External),
            tailscale: Some(Tailscale::NeedsLogin),
            ..quiet.clone()
        };
        assert_eq!(shown(&busy).len(), 6);
        let ethernet = Status {
            wifi: Some(Wifi::Searching),
            ..quiet
        };
        assert!(!news(RailIcon::Wifi, &ethernet));
        assert!(news(
            RailIcon::Wifi,
            &Status {
                offline: true,
                ..ethernet
            }
        ));
    }

    #[test]
    fn wifi_lights_one_to_three_bands() {
        let bands = |s| match wifi_symbol(s) {
            Symbol::WifiLow => 1,
            Symbol::WifiHigh => 2,
            Symbol::Wifi => 3,
            _ => 0,
        };
        assert_eq!([0, 33, 34, 66, 67, 100].map(bands), [1, 1, 2, 2, 3, 3]);
    }
}
