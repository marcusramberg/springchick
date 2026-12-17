//! The rail down the left of a wide output: the clock at the top, hours over
//! minutes, the status icons stacked up from the bottom. The workspace dots go
//! right under the clock (`style::rail`). Along the top of a phone it is a
//! bar: the clock at the left, the radios and the battery at the right.
//! Logical px on a scaled canvas.

use skia_safe::{Canvas, Color, Font, Rect};

use sc_config::style::{rail, wash};
use sc_config::RailIcon;
use sc_skia::{centred, fill, rgba};

use crate::dots;
use crate::icons::{self, Ink};
use crate::symbols::Symbol;
use crate::Status;

pub use crate::icons::signal_bars;

/// fjordxy's `fontSize`.
pub const CLOCK_SIZE: f32 = 13.0;
/// fjordxy's `gaugeHeight`.
pub const GAUGE: f32 = 10.0;

/// How long a connection in progress takes to fill its icon, seconds.
const STEP_SECS: f64 = 1.2;
/// From the rail's foot to the bottom icon's.
const FOOT: f32 = 11.0;
const ICON_GAP: f32 = 12.0;
/// Between the bar's hours and its minutes.
const CLOCK_GAP: f32 = 3.0;

/// What a phone's bar has room for, left to right. The rest of the rail's
/// icons are the recents toolbar's.
pub const BAR_ICONS: [RailIcon; 3] = [RailIcon::Cellular, RailIcon::Wifi, RailIcon::Battery];

/// The rail's contents, `w` × `h`: `clock` (`HH:MM`) at the top, the icons
/// the machine has closed up towards the foot, in `order` top to bottom
/// (`None`: all). `secs` moves the icons; `None` holds them still.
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
    for (i, part) in clock.split(':').take(2).enumerate() {
        centred(canvas, part, (x, rail::clock_y(i)), font, &fill(inks[i]));
    }
    let ink = Ink::new(theme);
    for slot in slots((w, h), status, order) {
        icon(canvas, slot, status, &ink, theme, secs);
    }
}

/// The rail as a bar `w` × `h`: `clock` at the left on one line, and at the
/// right those of [`BAR_ICONS`] the machine has and `order` lists.
#[allow(clippy::too_many_arguments)]
pub fn bar(
    canvas: &Canvas,
    (w, h): (f32, f32),
    clock: &str,
    status: &Status,
    theme: &sc_config::Theme,
    font: &mut Font,
    secs: Option<f64>,
    order: Option<&[RailIcon]>,
) {
    let inks = [rgba(theme.foreground, 1.0), rgba(theme.muted, 0.5)];
    font.set_size(CLOCK_SIZE);
    let baseline = h / 2.0 + font.metrics().1.cap_height / 2.0;
    let mut x = rail::BAR_PAD;
    for (part, ink) in clock.split(':').take(2).zip(inks) {
        canvas.draw_str(part, (x, baseline), font, &fill(ink));
        x += font.measure_str(part, None).0 + CLOCK_GAP;
    }
    let ink = Ink::new(theme);
    for slot in bar_slots((w, h), status, order) {
        icon(canvas, slot, status, &ink, theme, secs);
    }
}

/// One icon in its slot. `secs` moves it; `None` holds it still.
fn icon(
    canvas: &Canvas,
    slot: Slot,
    status: &Status,
    ink: &Ink,
    theme: &sc_config::Theme,
    secs: Option<f64>,
) {
    let fade = secs.map_or(1.0, dots::fade);
    let t = secs.map(|s| (s / STEP_SECS).fract() as f32);
    canvas.save();
    canvas.translate((slot.x, slot.y));
    match slot.icon {
        RailIcon::Battery => {
            if let Some((percent, _)) = status.battery {
                let centre = (slot.w / 2.0, slot.h / 2.0);
                battery_dots(canvas, centre, percent, status.charging(), fade, theme);
            }
        }
        RailIcon::Wifi => status
            .wifi
            .into_iter()
            .for_each(|s| icons::wifi(canvas, s, ink, t)),
        RailIcon::Cellular => status
            .cellular
            .into_iter()
            .for_each(|s| icons::cellular(canvas, s, ink, t)),
        RailIcon::Bluetooth => status
            .bluetooth
            .into_iter()
            .for_each(|s| icons::bluetooth(canvas, s, ink)),
        RailIcon::Sound => status
            .sound
            .into_iter()
            .for_each(|s| icons::sound(canvas, s, ink)),
        RailIcon::Displays => status
            .displays
            .into_iter()
            .for_each(|s| icons::displays(canvas, s, ink)),
        RailIcon::Tailscale => status
            .tailscale
            .into_iter()
            .for_each(|s| icons::tailscale(canvas, s, ink, t)),
        RailIcon::Agents => status
            .agents
            .into_iter()
            .for_each(|s| icons::agents(canvas, s, ink)),
        RailIcon::Assistant => {}
    }
    canvas.restore();
}

/// An icon's place on the rail.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slot {
    pub icon: RailIcon,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Where the icons sit on a rail `w` × `h`, from the foot up.
pub fn slots((w, h): (f32, f32), status: &Status, order: Option<&[RailIcon]>) -> Vec<Slot> {
    let mut slots = Vec::new();
    let mut foot = h - FOOT;
    for &icon in order.unwrap_or(&RailIcon::ALL).iter().rev() {
        let Some((iw, ih)) = size(icon, status) else {
            continue;
        };
        let top = foot - ih;
        slots.push(Slot {
            icon,
            x: (w / 2.0 - iw / 2.0).round(),
            y: top,
            w: iw,
            h: ih,
        });
        foot = top - ICON_GAP;
    }
    slots
}

/// Where the icons sit on a bar `w` × `h`, closed up to its right end.
pub fn bar_slots((w, h): (f32, f32), status: &Status, order: Option<&[RailIcon]>) -> Vec<Slot> {
    let listed = |icon: &RailIcon| order.is_none_or(|order| order.contains(icon));
    let mut slots = Vec::new();
    let mut right = w - rail::BAR_PAD;
    for &icon in BAR_ICONS.iter().rev().filter(|icon| listed(icon)) {
        let Some((iw, ih)) = size(icon, status) else {
            continue;
        };
        let left = right - iw;
        slots.push(Slot {
            icon,
            x: left,
            y: ((h - ih) / 2.0).round(),
            w: iw,
            h: ih,
        });
        right = left - ICON_GAP;
    }
    slots.reverse();
    slots
}

/// An icon's size, while the machine has what it shows.
pub fn size(icon: RailIcon, status: &Status) -> Option<(f32, f32)> {
    match icon {
        RailIcon::Battery => status.battery.map(|_| (13.0, 18.0)),
        RailIcon::Wifi => status.wifi.map(|_| icons::WIFI),
        RailIcon::Cellular => status.cellular.map(|_| icons::CELLULAR),
        RailIcon::Bluetooth => status.bluetooth.map(|_| icons::BLUETOOTH),
        RailIcon::Sound => status.sound.map(|_| icons::SOUND),
        RailIcon::Displays => status.displays.map(|_| icons::DISPLAYS),
        RailIcon::Tailscale => status.tailscale.map(|_| icons::TAILSCALE),
        RailIcon::Agents => status.agents.map(|_| icons::AGENTS),
        RailIcon::Assistant => None,
    }
}

/// Centred on (`x`, `y`); `fade` is the charging dot's opacity.
pub fn battery_dots(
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

/// sc-bar's four signal bars from `x`, centred on `y`, the first `lit` in `mark`.
pub fn cellular(canvas: &Canvas, (x, y): (f32, f32), lit: usize, mark: Color, faint: Color) {
    for i in 0..4 {
        let h = GAUGE - 2.0 * (3 - i) as f32;
        let bar = Rect::from_xywh(x + 4.0 * i as f32, y + GAUGE / 2.0 - h, 2.0, h);
        canvas.draw_rect(bar, &fill(if i < lit { mark } else { faint }));
    }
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

    fn phone() -> Status {
        Status {
            battery: Some((78.0, false)),
            wifi: Some(crate::Wifi::Off),
            cellular: Some(crate::Cellular::Searching),
            bluetooth: Some(crate::Bluetooth {
                radio: crate::Radio::Idle,
                status: None,
            }),
            ..Status::default()
        }
    }

    #[test]
    fn the_bar_closes_its_icons_up_to_the_right_end() {
        let slots = bar_slots((390.0, 36.0), &phone(), None);
        let icons: Vec<_> = slots.iter().map(|s| s.icon).collect();
        assert_eq!(icons, BAR_ICONS);
        let battery = slots[2];
        assert_eq!(battery.x + battery.w, 390.0 - rail::BAR_PAD);
        assert_eq!((battery.y, battery.h), (9.0, 18.0));
        assert_eq!(slots[1].x + slots[1].w + ICON_GAP, battery.x);
        assert_eq!(slots[0].x + slots[0].w + ICON_GAP, slots[1].x);
    }

    #[test]
    fn the_bar_leaves_out_what_the_machine_lacks_or_the_order_drops() {
        let desk = Status {
            wifi: Some(crate::Wifi::Searching),
            ..Status::default()
        };
        let icons = |status: &Status, order: Option<&[RailIcon]>| -> Vec<RailIcon> {
            let slots = bar_slots((390.0, 36.0), status, order);
            slots.iter().map(|s| s.icon).collect()
        };
        assert_eq!(icons(&desk, None), [RailIcon::Wifi]);
        let order = [RailIcon::Battery, RailIcon::Bluetooth];
        assert_eq!(icons(&phone(), Some(&order)), [RailIcon::Battery]);
    }
}
