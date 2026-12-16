//! The sensor's mark: fjord's fingerprint, in a ring where the sensor is
//! under the glass.

use sc_panel::Sensor;
use sc_skia::stroke;
use skia_safe::{paint, Canvas, Color, Rect};

/// The ridges: radius, and the degrees each runs from and to, clockwise from
/// three o'clock. fjord's.
const RIDGES: [(f32, f32, f32); 8] = [
    (4.0, 110.0, 430.0),
    (8.0, 130.0, 300.0),
    (8.0, 320.0, 410.0),
    (12.0, 150.0, 390.0),
    (16.0, 160.0, 250.0),
    (16.0, 270.0, 380.0),
    (20.0, 175.0, 365.0),
    (24.0, 195.0, 345.0),
];
/// A finger is narrower than it is long.
const SQUEEZE: f32 = 0.8;
const STROKE: f32 = 1.6;
/// The ridges reach 24 up from their middle and 6 down: this far down, they
/// are in the middle of a ring.
const DROP: f32 = 9.0;

/// The widest ridge, with its stroke, in the mark's unit.
pub const REACH: f32 = 30.0;

/// Its middle, the unit its ridges are in, and the ring around them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    pub x: f32,
    pub y: f32,
    pub unit: f32,
    pub ring: Option<f32>,
}

impl Mark {
    /// On a sensor under the glass: its circle, the ridges within.
    pub fn over(sensor: Sensor) -> Mark {
        Mark::ringed(sensor.x, sensor.y, sensor.radius)
    }

    /// The ridges within a ring of `radius`.
    pub fn ringed(x: f32, y: f32, radius: f32) -> Mark {
        Mark {
            x,
            y,
            unit: radius / REACH,
            ring: Some(radius),
        }
    }
}

/// The ridges in `ink`, and the ring as a `line` wide stroke of `ring`.
pub fn draw(canvas: &Canvas, mark: Mark, ink: Color, ring: Color, line: f32) {
    if let Some(radius) = mark.ring {
        canvas.draw_circle((mark.x, mark.y), radius, &stroke(ring, line));
    }
    // Alone, the ridges stand on their middle as fjord's do.
    let y = mark.y + mark.ring.map_or(0.0, |_| DROP * mark.unit);
    let mut ridge = stroke(ink, STROKE * mark.unit);
    ridge.set_stroke_cap(paint::Cap::Round);
    for (radius, from, to) in RIDGES {
        let (rx, ry) = (radius * mark.unit * SQUEEZE, radius * mark.unit);
        let oval = Rect::from_ltrb(mark.x - rx, y - ry, mark.x + rx, y + ry);
        canvas.draw_arc(oval, from, to - from, false, &ridge);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skia_safe::surfaces;

    #[test]
    fn the_ridges_stay_inside_their_ring() {
        let (size, radius) = (200, 60.0);
        let mut surface = surfaces::raster_n32_premul((size, size)).unwrap();
        let mark = Mark::over(Sensor {
            x: 100.0,
            y: 100.0,
            radius,
        });
        draw(
            surface.canvas(),
            mark,
            Color::WHITE,
            Color::TRANSPARENT,
            1.0,
        );
        let pixels = surface.peek_pixels().unwrap();
        let (mut inked, mut top, mut bottom) = (0, size, 0);
        for y in 0..size {
            for x in 0..size {
                if pixels.get_color((x, y)).a() == 0 {
                    continue;
                }
                inked += 1;
                (top, bottom) = (top.min(y), bottom.max(y));
                let (dx, dy) = (x as f32 - 100.0, y as f32 - 100.0);
                assert!(dx.hypot(dy) < radius, "ink at {x},{y}");
            }
        }
        assert!(inked > 0);
        // And in its middle, a pixel or two either way.
        assert!((top + bottom - 200).abs() <= 4, "{top}..{bottom}");
    }
}
