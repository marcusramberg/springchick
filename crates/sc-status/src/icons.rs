//! The rail's status icons, on a whole-px grid from their top left. One
//! language for all: lit at `wash::LIT`, on but idle at 35%, off a 10%
//! ghost, slashed where the shape allows. Each has one spot for its state:
//! blue in progress, amber needs you, red failed.

use skia_safe::{paint, Canvas, Color, Paint, Path, Rect};

use sc_config::style::wash;
use sc_skia::{fill, rgba, stroke};

use crate::{Agents, Alert, Antenna, Bluetooth, Cellular, Displays, Radio, Sound, Tailscale, Wifi};

pub struct Ink {
    pub lit: Color,
    pub idle: Color,
    pub ghost: Color,
    /// An unlit arc or dot.
    pub off: Color,
    pub slash: Color,
    pub blue: Color,
    pub amber: Color,
    pub red: Color,
    pub accent: Color,
}

impl Ink {
    pub fn new(theme: &sc_config::Theme) -> Self {
        let fg = |alpha| rgba(theme.foreground, alpha);
        Ink {
            lit: fg(wash::LIT),
            idle: fg(wash::IDLE),
            ghost: fg(0.1),
            off: fg(wash::FILL),
            slash: rgba(theme.muted, 1.0),
            blue: rgba(theme.charging, 1.0),
            amber: rgba(theme.warning, 1.0),
            red: rgba(theme.badge, 1.0),
            accent: rgba(theme.accent, 1.0),
        }
    }
}

fn square(canvas: &Canvas, (x, y): (f32, f32), size: f32, color: Color) {
    canvas.draw_rect(Rect::from_xywh(x, y, size, size), &fill(color));
}

fn line(canvas: &Canvas, from: (f32, f32), to: (f32, f32), color: Color, width: f32) {
    canvas.draw_line(from, to, &stroke(color, width));
}

/// `start` and `sweep` in degrees, `start` clockwise from +x.
fn arc(canvas: &Canvas, (cx, cy): (f32, f32), r: f32, start: f32, sweep: f32, paint: &Paint) {
    let oval = Rect::from_ltrb(cx - r, cy - r, cx + r, cy + r);
    canvas.draw_arc(oval, start, sweep, false, paint);
}

/// Steps of `n` shown at phase `t` (0..1); all of them with motion reduced.
fn steps(t: Option<f32>, n: usize) -> usize {
    t.map_or(n, |t| ((t * (n + 1) as f32) as usize).min(n))
}

pub const WIFI: (f32, f32) = (15.0, 13.0);

/// Three arcs fanning up from a status square at the hub.
pub fn wifi(canvas: &Canvas, wifi: Wifi, ink: &Ink, t: Option<f32>) {
    const RADII: [f32; 3] = [5.5, 9.0, 12.5];
    let hub = (7.5, 13.0);
    let (lit, color, status) = match wifi {
        Wifi::Off => (0, ink.ghost, None),
        Wifi::Searching => (0, ink.off, Some(ink.idle)),
        Wifi::Connecting => (steps(t, 3), ink.blue, Some(ink.blue)),
        Wifi::Connected { strength, online } => {
            let bars = match strength {
                67.. => 3,
                34.. => 2,
                _ => 1,
            };
            (
                bars,
                ink.lit,
                Some(if online { ink.lit } else { ink.amber }),
            )
        }
    };
    let unlit = if wifi == Wifi::Off {
        ink.ghost
    } else {
        ink.off
    };
    for (i, r) in RADII.into_iter().enumerate() {
        let paint = stroke(if i < lit { color } else { unlit }, 2.0);
        arc(canvas, hub, r, 225.0, 90.0, &paint);
    }
    match status {
        Some(color) => square(canvas, (6.0, 10.0), 3.0, color),
        None => line(canvas, (3.0, 1.5), (12.0, 12.0), ink.slash, 1.5),
    }
}

pub const CELLULAR: (f32, f32) = (15.0, 13.0);

/// Bars lit at a modem quality of 0..100, by Phosh's thresholds.
pub fn signal_bars(quality: u8) -> usize {
    [5, 30, 55, 80].iter().filter(|&&t| quality > t).count()
}

/// Four bars stepping up to the right, slashed with no network or when off.
pub fn cellular(canvas: &Canvas, cellular: Cellular, ink: &Ink, t: Option<f32>) {
    const BAR: f32 = 3.0;
    let (lit, color) = match cellular {
        Cellular::Off | Cellular::NoService => (0, ink.lit),
        Cellular::Searching => (steps(t, 4), ink.blue),
        Cellular::Registered { quality } => (signal_bars(quality), ink.lit),
    };
    let unlit = if cellular == Cellular::Off {
        ink.ghost
    } else {
        ink.off
    };
    for i in 0..4 {
        let h = 4.0 + BAR * i as f32;
        let bar = Rect::from_xywh((BAR + 1.0) * i as f32, CELLULAR.1 - h, BAR, h);
        canvas.draw_rect(bar, &fill(if i < lit { color } else { unlit }));
    }
    if matches!(cellular, Cellular::Off | Cellular::NoService) {
        line(canvas, (1.5, 1.5), (13.5, 12.0), ink.slash, 1.5);
    }
}

pub const BLUETOOTH: (f32, f32) = (11.0, 15.0);

/// The rune, slashed when off. Its status colours all of it.
pub fn bluetooth(canvas: &Canvas, state: Bluetooth, ink: &Ink) {
    let color = match (state.status, state.radio) {
        (Some(Alert::Failed), _) => ink.red,
        (Some(Alert::Attention), _) => ink.amber,
        (Some(Alert::Progress), _) => ink.blue,
        (None, Radio::Off) => ink.ghost,
        (None, Radio::Idle) => ink.idle,
        (None, Radio::Connected) => ink.lit,
    };
    if let Some(path) = Path::from_svg("M1.5 4.5 L8.5 10.5 L5 14 V1 L8.5 4.5 L1.5 10.5") {
        let mut paint = stroke(color, 1.6);
        paint.set_stroke_join(paint::Join::Miter);
        paint.set_stroke_cap(paint::Cap::Square);
        canvas.draw_path(&path, &paint);
    }
    if state.radio == Radio::Off {
        line(canvas, (1.0, 1.5), (10.0, 13.5), ink.slash, 1.5);
    }
}

pub const SOUND: (f32, f32) = (15.0, 13.0);

/// A speaker with a status square at its back, and two arcs for the level:
/// none when silent, one below half. Past 100% the square is amber, and
/// red when a change came to nothing.
pub fn sound(canvas: &Canvas, sound: Sound, ink: &Ink) {
    let color = if sound.muted { ink.ghost } else { ink.lit };
    let percent = (sound.volume * 100.0).round();
    let lit = match () {
        _ if sound.muted || percent <= 0.0 => 0,
        _ if percent < 50.0 => 1,
        _ => 2,
    };
    let spot = match () {
        _ if sound.failed => ink.red,
        _ if percent > 100.0 => ink.amber,
        _ => color,
    };
    square(canvas, (0.0, 5.0), 3.0, spot);
    if let Some(cone) = Path::from_svg("M3 5 L6.5 2 V11 L3 8 Z") {
        canvas.draw_path(&cone, &fill(color));
    }
    let unlit = if sound.muted { ink.ghost } else { ink.off };
    for (i, r) in [3.5, 7.0].into_iter().enumerate() {
        let paint = stroke(if i < lit { ink.lit } else { unlit }, 2.0);
        arc(canvas, (6.5, 6.5), r, -45.0, 90.0, &paint);
    }
    if sound.muted {
        line(canvas, (1.0, 1.0), (14.0, 12.0), ink.slash, 1.5);
    }
}

pub const DISPLAYS: (f32, f32) = (15.0, 14.0);

/// A monitor on its stand: idle with the built-in panel alone. The neck
/// carries the state: amber while a switch waits to be kept, red when one
/// failed.
pub fn displays(canvas: &Canvas, displays: Displays, ink: &Ink) {
    let color = if displays.external { ink.lit } else { ink.idle };
    let neck = match displays.alert {
        Some(crate::Alert::Failed) => ink.red,
        Some(crate::Alert::Attention) => ink.amber,
        Some(crate::Alert::Progress) | None => color,
    };
    let screen = Rect::from_xywh(0.75, 0.75, 13.5, 8.5);
    canvas.draw_round_rect(screen, 1.0, 1.0, &stroke(color, 1.5));
    canvas.draw_rect(Rect::from_xywh(6.5, 10.0, 2.0, 2.0), &fill(neck));
    canvas.draw_rect(Rect::from_xywh(4.0, 12.0, 7.0, 1.5), &fill(color));
}

pub const SWITCHES: (f32, f32) = (15.0, 13.0);

/// Two sliders, their knobs at opposite ends. It has no states.
pub fn switches(canvas: &Canvas, ink: &Ink) {
    for (y, knob) in [(3.0, 9.0), (10.0, 2.0)] {
        line(canvas, (0.0, y), (15.0, y), ink.lit, 1.5);
        let knob = Rect::from_xywh(knob, y - 2.5, 4.0, 5.0);
        canvas.draw_round_rect(knob, 1.0, 1.0, &fill(ink.lit));
    }
}

pub const TAILSCALE: (f32, f32) = (13.0, 13.0);

pub const AGENTS: (f32, f32) = (16.0, 17.0);

/// A robot's head; its antenna's tip carries the state. With no agent
/// listed it is a ghost.
pub fn agents(canvas: &Canvas, state: Agents, ink: &Ink) {
    let body = if state.lit { ink.lit } else { ink.ghost };
    let tip = match state.antenna {
        Some(Antenna::Failed) => ink.red,
        Some(Antenna::NeedsYou) => ink.amber,
        Some(Antenna::Working) => ink.blue,
        None => body,
    };
    let rounded = |x, y, w, h, r| skia_safe::RRect::new_rect_xy(Rect::from_xywh(x, y, w, h), r, r);
    line(canvas, (8.0, 3.5), (8.0, 6.0), body, 1.6);
    canvas.draw_rrect(rounded(6.0, 0.0, 4.0, 4.0, 1.0), &fill(tip));
    canvas.draw_rrect(rounded(2.4, 6.9, 11.2, 8.2, 1.6), &stroke(body, 1.8));
    canvas.draw_rrect(rounded(4.6, 9.4, 2.2, 2.6, 0.6), &fill(body));
    canvas.draw_rrect(rounded(9.2, 9.4, 2.2, 2.6, 0.6), &fill(body));
}

/// Tailscale's nine dots with the T lit; the top centre dot is the status.
pub fn tailscale(canvas: &Canvas, state: Tailscale, ink: &Ink, t: Option<f32>) {
    const T: [usize; 4] = [3, 4, 5, 7];
    let faint = Color::from_argb((0.14 * 255.0) as u8, ink.lit.r(), ink.lit.g(), ink.lit.b());
    let (lit, color, status) = match state {
        Tailscale::Off => (&T[..0], ink.ghost, None),
        Tailscale::Starting => (&T[..steps(t, 4)], ink.blue, None),
        Tailscale::NeedsLogin => (&T[..], ink.idle, Some(ink.amber)),
        Tailscale::Running { exit_node } => (&T[..], ink.lit, exit_node.then_some(ink.accent)),
    };
    for i in 0..9 {
        let at = (1.75 + (i % 3) as f32 * 4.75, 1.75 + (i / 3) as f32 * 4.75);
        let dot = match status {
            Some(status) if i == 1 => status,
            _ if state == Tailscale::Off => ink.ghost,
            _ if lit.contains(&i) => color,
            _ => faint,
        };
        canvas.draw_circle(at, 1.75, &fill(dot));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_modem_s_quality_lights_none_to_four_bars() {
        assert_eq!(
            [0, 5, 6, 30, 31, 56, 81, 100].map(signal_bars),
            [0, 0, 1, 1, 2, 3, 4, 4]
        );
    }
}
