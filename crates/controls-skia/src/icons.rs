//! The rail icons, on a whole-px grid from their top left.

use controls_tailscale as ts;
use controls_wifi::{Alert, Icon, State};
use skia_safe::{paint, Canvas, Color, Paint, Rect};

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
