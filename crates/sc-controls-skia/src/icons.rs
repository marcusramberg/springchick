//! The rail icons, on a whole-px grid from their top left.

use sc_controls_agents as agents;
use sc_controls_battery as battery;
use sc_controls_bluetooth as bt;
use sc_controls_displays as displays;
use sc_controls_model::Tone;
use sc_controls_shell::{ninths, Grade};
use sc_controls_sound as sound;
use sc_controls_tailscale as ts;
use sc_controls_wifi::{Alert, Icon, State};
use skia_safe::{paint, Canvas, Color, Paint, PathBuilder, RRect, Rect};

use crate::Ink;

fn fill(color: Color) -> Paint {
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(color);
    paint
}

fn stroke(color: Color, width: f32) -> Paint {
    let mut paint = fill(color);
    paint.set_style(paint::Style::Stroke);
    paint.set_stroke_width(width);
    paint
}

/// How many of `n` steps a connection in progress shows at phase `t`
/// (0..1); all of them while motion is reduced.
fn steps(t: Option<f32>, n: usize) -> usize {
    t.map_or(n, |t| ((t * (n + 1) as f32) as usize).min(n))
}

pub const WIFI: (f32, f32) = (15.0, 13.0);

/// Three arcs fanning up from a status square at the hub, or a hotspot's
/// rings going out from its dot. `t` is the phase of a connection in
/// progress.
pub fn wifi(canvas: &Canvas, icon: &Icon, ink: &Ink, t: Option<f32>) {
    if icon.state == State::Hotspot {
        let centre = (7.5, 6.5);
        canvas.draw_circle(centre, 1.75, &fill(ink.lit));
        canvas.draw_circle(centre, 4.25, &stroke(ink.lit, 1.5));
        canvas.draw_circle(centre, 6.75, &stroke(ink.idle, 1.5));
        return;
    }
    const RADII: [f32; 3] = [5.5, 9.0, 12.5];
    let hub = (7.5, 13.0);
    let (lit, color, square) = match icon.state {
        State::Off | State::Hotspot => (0, ink.ghost, None),
        State::Searching => (0, ink.off, Some(ink.idle)),
        State::Connecting => (steps(t, 3), ink.blue, Some(ink.blue)),
        State::Connected => {
            let bars = match icon.strength.unwrap_or(0) {
                67.. => 3,
                34.. => 2,
                _ => 1,
            };
            let online = icon.online.unwrap_or(true);
            (
                bars,
                ink.lit,
                Some(if online { ink.lit } else { ink.amber }),
            )
        }
    };
    let square = match icon.status {
        Some(Alert::Attention) => Some(ink.amber),
        Some(Alert::Failed) => Some(ink.red),
        None => square,
    };
    let unlit = if icon.state == State::Off {
        ink.ghost
    } else {
        ink.off
    };
    for (i, r) in RADII.into_iter().enumerate() {
        let oval = Rect::from_ltrb(hub.0 - r, hub.1 - r, hub.0 + r, hub.1 + r);
        let paint = stroke(if i < lit { color } else { unlit }, 2.0);
        canvas.draw_arc(oval, 225.0, 90.0, false, &paint);
    }
    match square {
        Some(color) => {
            canvas.draw_rect(Rect::from_xywh(6.0, 10.0, 3.0, 3.0), &fill(color));
        }
        None => {
            canvas.draw_line((3.0, 1.5), (12.0, 12.0), &stroke(ink.slash, 1.5));
        }
    }
}

pub const TAILSCALE: (f32, f32) = (13.0, 13.0);

/// Tailscale's nine dots, with its T lit when it runs. The dot over the T
/// is the one that carries the state. `t` is the phase of its starting.
pub fn tailscale(canvas: &Canvas, icon: &ts::Icon, ink: &Ink, t: Option<f32>) {
    /// The T, in the order it lights up.
    const T: [usize; 4] = [3, 4, 5, 7];
    const STATUS: usize = 1;
    const RADIUS: f32 = 1.75;
    const PITCH: f32 = 4.75;
    let (lit, color, status) = match icon.state {
        ts::State::Off => (0, ink.ghost, None),
        // One dot at least, so that it never looks off.
        ts::State::Starting => (steps(t, T.len()).max(1), ink.blue, None),
        ts::State::NeedsLogin => (T.len(), ink.idle, Some(ink.amber)),
        ts::State::Running => (T.len(), ink.lit, icon.exit_node.then_some(ink.primary)),
    };
    let status = match icon.status {
        Some(ts::Alert::Attention) => Some(ink.amber),
        Some(ts::Alert::Failed) => Some(ink.red),
        None => status,
    };
    let unlit = if icon.state == ts::State::Off {
        ink.ghost
    } else {
        ink.faint
    };
    for dot in 0..9 {
        let color = match (status, T[..lit].contains(&dot)) {
            (Some(status), _) if dot == STATUS => status,
            (_, true) => color,
            (_, false) => unlit,
        };
        let centre = (
            RADIUS + (dot % 3) as f32 * PITCH,
            RADIUS + (dot / 3) as f32 * PITCH,
        );
        canvas.draw_circle(centre, RADIUS, &fill(color));
    }
}

pub const BATTERY: (f32, f32) = (13.0, 18.0);

/// The battery's grid of nine, a ninth of the charge to each and all in the
/// colour of how much is left, under the dot that carries the state. Either
/// side of that dot, one more while the computer is kept awake. `t` is the
/// phase of its charging.
pub fn battery(canvas: &Canvas, icon: &battery::Icon, ink: &Ink, t: Option<f32>) {
    /// The grid, in the order it fills: from the bottom, each row from its
    /// middle.
    const FILL: [usize; 9] = [7, 6, 8, 4, 3, 5, 1, 0, 2];
    const DOT: f32 = 3.0;
    const PITCH: f32 = 5.0;
    /// Charging, the dot fades to this and back.
    const FADED: f32 = 0.6;
    let dot = |column: usize, row: usize, color: Color| {
        let at = Rect::from_xywh(column as f32 * PITCH, row as f32 * PITCH, DOT, DOT);
        canvas.draw_rect(at, &fill(color));
    };
    let level = f32::from(icon.percent) / 100.0;
    let grid = match Grade::of(level) {
        Grade::Low => ink.red,
        Grade::Fair => ink.amber,
        Grade::Good => ink.positive,
    };
    let status = match (icon.state, icon.percent) {
        (battery::State::Charging, _) => {
            let faded = t.map_or(1.0, |t| {
                let down = (1.0 - (t * std::f32::consts::TAU).cos()) / 2.0;
                1.0 - (1.0 - FADED) * down
            });
            Some(ink.blue.with_a((faded * 255.0).round() as u8))
        }
        (battery::State::Plugged, _) => Some(ink.blue),
        (battery::State::Discharging, ..10) => Some(ink.red),
        (battery::State::Discharging, ..30) => Some(ink.amber),
        // Full and unplugged: the grid's own.
        (battery::State::Discharging, 100..) => Some(grid),
        (battery::State::Discharging, _) => None,
    };
    if let Some(status) = status {
        dot(1, 0, status);
    }
    if icon.awake {
        dot(0, 0, ink.primary);
        dot(2, 0, ink.primary);
    }
    let lit = &FILL[..ninths(level)];
    for cell in 0..9 {
        let color = if lit.contains(&cell) { grid } else { ink.off };
        dot(cell % 3, cell / 3 + 1, color);
    }
}

pub const BLUETOOTH: (f32, f32) = (11.0, 15.0);

/// The rune, slashed when off. It has no hub for a status spot, so the
/// status colours all of it: blue while connecting or pairing, amber while
/// something is asked or a battery is low, red when one failed.
pub fn bluetooth(canvas: &Canvas, icon: &bt::Icon, ink: &Ink) {
    let state = match icon.state {
        bt::State::Off => ink.ghost,
        bt::State::Idle => ink.idle,
        bt::State::Connected => ink.lit,
    };
    let color = match icon.status {
        Some(Tone::Progress) => ink.blue,
        Some(Tone::Attention) => ink.amber,
        Some(Tone::Failed) => ink.red,
        Some(Tone::Done) | None => state,
    };
    let mut rune = PathBuilder::new();
    rune.move_to((1.5, 4.5))
        .line_to((8.5, 10.5))
        .line_to((5.0, 14.0))
        .line_to((5.0, 1.0))
        .line_to((8.5, 4.5))
        .line_to((1.5, 10.5));
    let mut paint = stroke(color, 1.6);
    paint.set_stroke_join(paint::Join::Miter);
    paint.set_stroke_cap(paint::Cap::Square);
    canvas.draw_path(&rune.detach(), &paint);
    if icon.state == bt::State::Off {
        canvas.draw_line((1.0, 1.5), (10.0, 13.5), &stroke(ink.slash, 1.5));
    }
}

pub const AGENTS: (f32, f32) = (16.0, 17.0);

/// A robot's head, its antenna's tip the dot that carries the state: red
/// when an agent has failed, amber when one waits for you, blue while one
/// works.
pub fn agents(canvas: &Canvas, icon: &agents::Icon, ink: &Ink) {
    let tip = match icon.status {
        Some(Tone::Failed) => ink.red,
        Some(Tone::Attention) => ink.amber,
        Some(Tone::Progress) => ink.blue,
        Some(Tone::Done) | None => ink.lit,
    };
    canvas.draw_line((8.0, 3.5), (8.0, 6.0), &stroke(ink.lit, 1.6));
    let rrect = |x, y, w, h, r| RRect::new_rect_xy(Rect::from_xywh(x, y, w, h), r, r);
    canvas.draw_rrect(rrect(6.0, 0.0, 4.0, 4.0, 1.0), &fill(tip));
    canvas.draw_rrect(rrect(2.4, 6.9, 11.2, 8.2, 1.6), &stroke(ink.lit, 1.8));
    canvas.draw_rrect(rrect(4.6, 9.4, 2.2, 2.6, 0.6), &fill(ink.lit));
    canvas.draw_rrect(rrect(9.2, 9.4, 2.2, 2.6, 0.6), &fill(ink.lit));
}

pub const SOUND: (f32, f32) = (15.0, 13.0);

/// A speaker, the square at its back the spot that carries the state, and
/// two arcs for the level: none when silent, one below half. Muted, it is
/// ghosted with a slash. Past 100% the square is amber, and red when a
/// change came to nothing.
pub fn sound(canvas: &Canvas, icon: &sound::Icon, ink: &Ink) {
    let color = if icon.muted { ink.ghost } else { ink.lit };
    let percent = (icon.volume * 100.0).round();
    let lit = match () {
        _ if icon.muted || percent <= 0.0 => 0,
        _ if percent < 50.0 => 1,
        _ => 2,
    };
    let square = match icon.status {
        Some(Tone::Failed) => ink.red,
        Some(Tone::Attention) => ink.amber,
        _ => color,
    };
    canvas.draw_rect(Rect::from_xywh(0.0, 5.0, 3.0, 3.0), &fill(square));
    let mut cone = PathBuilder::new();
    cone.move_to((3.0, 5.0))
        .line_to((6.5, 2.0))
        .line_to((6.5, 11.0))
        .line_to((3.0, 8.0))
        .close();
    canvas.draw_path(&cone.detach(), &fill(color));
    let unlit = if icon.muted { ink.ghost } else { ink.off };
    for (i, r) in [3.5_f32, 7.0].into_iter().enumerate() {
        let oval = Rect::from_ltrb(6.5 - r, 6.5 - r, 6.5 + r, 6.5 + r);
        let paint = stroke(if i < lit { ink.lit } else { unlit }, 2.0);
        canvas.draw_arc(oval, -45.0, 90.0, false, &paint);
    }
    if icon.muted {
        canvas.draw_line((1.0, 1.0), (14.0, 12.0), &stroke(ink.slash, 1.5));
    }
}

pub const DISPLAYS: (f32, f32) = (15.0, 14.0);

/// A screen on its stand: idle with the built-in screen alone, lit while
/// an external one is on. The neck carries the state: amber while a switch
/// waits to be kept, red when one failed.
pub fn displays(canvas: &Canvas, icon: &displays::Icon, ink: &Ink) {
    let body = if icon.external { ink.lit } else { ink.idle };
    let neck = match icon.status {
        Some(Tone::Failed) => ink.red,
        Some(Tone::Attention) => ink.amber,
        _ => body,
    };
    let screen = RRect::new_rect_xy(Rect::from_xywh(0.75, 0.75, 13.5, 8.5), 1.0, 1.0);
    canvas.draw_rrect(screen, &stroke(body, 1.5));
    canvas.draw_rect(Rect::from_xywh(6.5, 10.0, 2.0, 2.0), &fill(neck));
    canvas.draw_rect(Rect::from_xywh(4.0, 12.0, 7.0, 1.5), &fill(body));
}

pub const APP: f32 = 14.0;

/// An agent's own icon, `APP` square, in one colour. Placeholders until
/// the tools' manifests bring masks of their own; an app with none is a
/// robot.
pub fn app(canvas: &Canvas, name: &str, color: Color) {
    let line = stroke(color, 1.5);
    let mut line = line;
    line.set_stroke_cap(paint::Cap::Round);
    line.set_stroke_join(paint::Join::Round);
    match name {
        "claude-code" => {
            for (a, b) in [
                ((7.0, 1.5), (7.0, 12.5)),
                ((1.5, 7.0), (12.5, 7.0)),
                ((3.1, 3.1), (10.9, 10.9)),
                ((10.9, 3.1), (3.1, 10.9)),
            ] {
                canvas.draw_line(a, b, &line);
            }
        }
        "codex" => {
            let mut hex = PathBuilder::new();
            hex.move_to((7.0, 1.5))
                .line_to((11.8, 4.25))
                .line_to((11.8, 9.75))
                .line_to((7.0, 12.5))
                .line_to((2.2, 9.75))
                .line_to((2.2, 4.25))
                .close();
            canvas.draw_path(&hex.detach(), &line);
            let mut prompt = PathBuilder::new();
            prompt
                .move_to((5.0, 6.0))
                .line_to((6.6, 7.2))
                .line_to((5.0, 8.4))
                .move_to((7.6, 8.6))
                .line_to((9.2, 8.6));
            canvas.draw_path(&prompt.detach(), &line);
        }
        _ => {
            let body = RRect::new_rect_xy(Rect::from_xywh(2.0, 4.5, 10.0, 8.0), 1.5, 1.5);
            canvas.draw_rrect(body, &line);
            canvas.draw_line((7.0, 1.5), (7.0, 4.5), &line);
        }
    }
}
