//! The rail down the left of a wide output: the clock at the top, hours over
//! minutes, the status stacked up from the bottom. The workspace dots go
//! right under the clock (`style::rail`). Logical px on a scaled canvas.

use skia_safe::{Canvas, Color, Font, Paint, Rect};

use sc_config::style::{rail, wash};

use crate::dots;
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

/// The rail's contents, `w` × `h`. `clock` is `HH:MM`; `fade` the charging
/// dot's opacity.
#[allow(clippy::too_many_arguments)]
pub fn column(
    canvas: &Canvas,
    (w, h): (f32, f32),
    clock: &str,
    status: &Status,
    theme: &sc_config::Theme,
    font: &mut Font,
    fade: f32,
) {
    const STEP: f32 = 18.0;
    let mark = rgba(theme.muted, 1.0);
    let faint = rgba(theme.foreground, 0.35);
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
    let mut y = h - 16.0;
    if let Some((percent, _)) = status.battery {
        // 18 tall, its foot where the gauge's was.
        battery_dots(
            canvas,
            (x, y - 4.0),
            percent,
            status.charging(),
            fade,
            theme,
        );
        y -= 4.0 + 9.0 + 6.0 + STEP / 2.0;
    }
    if status.airplane {
        Symbol::Plane.draw(canvas, (x, y), 14.0, mark);
        return;
    }
    if let Some(strength) = status.wifi {
        Symbol::Wifi.draw(canvas, (x, y - 1.0), 16.0, faint);
        wifi_symbol(strength).draw(canvas, (x, y - 1.0), 16.0, mark);
        y -= STEP;
    }
    if let Some(quality) = status.cellular {
        cellular(canvas, (x - 7.0, y), signal_bars(quality), mark, faint);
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
