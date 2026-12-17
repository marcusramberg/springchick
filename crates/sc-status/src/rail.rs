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

/// The icons with a drawer, which a phone has along its recents' toolbar:
/// all but the modem's and the assistant's.
pub const TOOLBAR_ICONS: [RailIcon; 7] = [
    RailIcon::Agents,
    RailIcon::Tailscale,
    RailIcon::Displays,
    RailIcon::Sound,
    RailIcon::Bluetooth,
    RailIcon::Wifi,
    RailIcon::Battery,
];
/// How much larger than on the rail the toolbar draws them.
pub const TOOLBAR_SCALE: f32 = 1.5;
/// The pad behind one, lit while its drawer is open.
pub const TOOLBAR_PAD: (f32, f32) = (52.0, 40.0);
const TOOLBAR_PAD_RADIUS: f32 = 4.0;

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

/// A phone's toolbar `w` × `h`: the icons with a drawer that the machine has
/// and `order` lists, each on its pad, `open`'s lit.
pub fn toolbar(
    canvas: &Canvas,
    size: (f32, f32),
    status: &Status,
    theme: &sc_config::Theme,
    secs: Option<f64>,
    order: Option<&[RailIcon]>,
    open: Option<RailIcon>,
) {
    let ink = Ink::new(theme);
    for pad in toolbar_slots(size, status, order) {
        if open == Some(pad.icon) {
            let lit = Rect::from_xywh(pad.x, pad.y, pad.w, pad.h);
            let paint = fill(rgba(theme.foreground, wash::HAIRLINE));
            canvas.draw_round_rect(lit, TOOLBAR_PAD_RADIUS, TOOLBAR_PAD_RADIUS, &paint);
        }
        let Some((w, h)) = self::size(pad.icon, status) else {
            continue;
        };
        canvas.save();
        canvas.translate((pad.x + pad.w / 2.0, pad.y + pad.h / 2.0));
        canvas.scale((TOOLBAR_SCALE, TOOLBAR_SCALE));
        let slot = Slot {
            icon: pad.icon,
            x: (-w / 2.0).round(),
            y: (-h / 2.0).round(),
            w,
            h,
        };
        icon(canvas, slot, status, &ink, theme, secs);
        canvas.restore();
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

/// The pads along a toolbar `w` × `h`, each in the middle of an equal share
/// of what is between the bar's paddings.
pub fn toolbar_slots((w, h): (f32, f32), status: &Status, order: Option<&[RailIcon]>) -> Vec<Slot> {
    let listed = |icon: &RailIcon| order.is_none_or(|order| order.contains(icon));
    let icons: Vec<RailIcon> = TOOLBAR_ICONS
        .into_iter()
        .filter(|icon| listed(icon) && size(*icon, status).is_some())
        .collect();
    let share = (w - 2.0 * rail::BAR_PAD) / icons.len().max(1) as f32;
    let (pw, ph) = (TOOLBAR_PAD.0.min(share), TOOLBAR_PAD.1.min(h));
    icons
        .into_iter()
        .enumerate()
        .map(|(i, icon)| Slot {
            icon,
            x: (rail::BAR_PAD + share * (i as f32 + 0.5) - pw / 2.0).round(),
            y: ((h - ph) / 2.0).round(),
            w: pw,
            h: ph,
        })
        .collect()
}

/// The toolbar icon whose share of the bar `x` is in.
pub fn toolbar_at(x: f32, slots: &[Slot], w: f32) -> Option<RailIcon> {
    let share = (w - 2.0 * rail::BAR_PAD) / slots.len().max(1) as f32;
    let within = |slot: &&Slot| (x - (slot.x + slot.w / 2.0)).abs() <= share / 2.0;
    slots.iter().find(within).map(|slot| slot.icon)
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
    fn the_toolbar_spreads_the_icons_with_a_drawer_evenly() {
        let mut status = phone();
        status.sound = Some(crate::Sound {
            volume: 0.5,
            muted: false,
            failed: false,
        });
        let slots = toolbar_slots((390.0, 56.0), &status, None);
        let icons: Vec<_> = slots.iter().map(|s| s.icon).collect();
        // No pad for the modem: it has no drawer.
        assert_eq!(
            icons,
            [
                RailIcon::Sound,
                RailIcon::Bluetooth,
                RailIcon::Wifi,
                RailIcon::Battery
            ]
        );
        let share = (390.0 - 2.0 * rail::BAR_PAD) / 4.0;
        let centre = |s: &Slot| s.x + s.w / 2.0;
        // To the whole px.
        assert!((centre(&slots[0]) - (rail::BAR_PAD + share / 2.0)).abs() <= 0.5);
        assert!((centre(&slots[3]) - (390.0 - rail::BAR_PAD - share / 2.0)).abs() <= 0.5);
        assert_eq!((slots[0].w, slots[0].h, slots[0].y), (52.0, 40.0, 8.0));
        assert_eq!(toolbar_at(20.0, &slots, 390.0), Some(RailIcon::Sound));
        assert_eq!(toolbar_at(195.5, &slots, 390.0), Some(RailIcon::Wifi));
        assert_eq!(toolbar_at(385.0, &slots, 390.0), None);
        assert_eq!(toolbar_at(5.0, &slots, 390.0), None);
    }

    #[test]
    fn the_toolbar_s_pads_narrow_to_share_a_crowded_bar() {
        let all = Status {
            tailscale: Some(crate::Tailscale::Off),
            displays: Some(crate::Displays::BUILT_IN),
            agents: Some(crate::Agents::default()),
            sound: Some(crate::Sound {
                volume: 0.5,
                muted: false,
                failed: false,
            }),
            ..phone()
        };
        let slots = toolbar_slots((390.0, 56.0), &all, None);
        assert_eq!(slots.len(), 7);
        assert!(slots.windows(2).all(|p| p[0].x + p[0].w <= p[1].x + 1.0));
        assert!(slots[0].w < 52.0);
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
