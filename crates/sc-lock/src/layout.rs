//! Where the lock screen's parts go, in logical px. The clock, the name, the
//! field and the hints are fjord's lock's, measured from one anchor in
//! fjord's unit: the middle of a desktop, higher on a phone, which lists
//! its notifications under them. The PIN pad and a sensor under the glass are
//! ours.

use sc_layout::Rect;
use sc_panel::Sensor;

use crate::screen::{Face, Key};

/// fjord's sizes are Pango's points.
const PT: f32 = 4.0 / 3.0;
/// A line of Plex Mono, of its size.
const LINE: f32 = 1.3;

pub const CLOCK_SIZE: f32 = 48.0 * PT;
pub const TEXT_SIZE: f32 = 12.0 * PT;
pub const PLACEHOLDER_SIZE: f32 = 13.0 * PT;
pub const DIGIT_SIZE: f32 = 15.0 * PT;
const TEXT_LINE: f32 = TEXT_SIZE * LINE;

const CLOCK_BOTTOM: f32 = -38.0;
/// From the clock's top down to the anchor.
const HEAD: f32 = -CLOCK_BOTTOM + CLOCK_SIZE * LINE;
const WHO_TOP: f32 = 12.0;
const FIELD_TOP: f32 = 42.0;
const FIELD_W: f32 = 320.0;
const FIELD_H: f32 = 40.0;
pub const FIELD_BORDER: f32 = 1.0;
pub const RADIUS: f32 = 4.0;
const DOT: f32 = 7.0;
const DOT_PITCH: f32 = DOT + 5.0;
const FIELD_PAD: f32 = 14.0;
const HINT_TOP: f32 = 92.0;
const HINT_PITCH: f32 = 20.0;
const MARGIN: f32 = 18.0;
/// The battery's grid: three dots across, a status dot over three rows.
const BATTERY_W: f32 = 13.0;

const PAD_TOP: f32 = 124.0;
const KEY_H: f32 = 56.0;
const KEY_GAP: f32 = 8.0;
const PAD_H: f32 = 4.0 * KEY_H + 3.0 * KEY_GAP;

/// The fingerprint's widest ring, with its stroke, in its own unit.
const GLYPH_REACH: f32 = 30.0;
/// A phone without a sensor under the glass: from the foot of the screen up
/// to the fingerprint's middle and the hints under it.
const FOOT_GLYPH: f32 = 118.0;
const FOOT_HINT: f32 = 80.0;
/// Around a sensor a touch is the sensor's, not a tap.
const SENSOR_SLACK: f32 = 1.3;

const NOTES_W: f32 = 360.0;
pub const NOTE_PAD: f32 = 8.0;
const NOTE_H: f32 = 2.0 * NOTE_PAD + 3.0 * HINT_PITCH;
const NOTE_GAP: f32 = 6.0;

const KEYS: [[Key; 3]; 4] = [
    [Key::Digit(1), Key::Digit(2), Key::Digit(3)],
    [Key::Digit(4), Key::Digit(5), Key::Digit(6)],
    [Key::Digit(7), Key::Digit(8), Key::Digit(9)],
    [Key::Back, Key::Digit(0), Key::Submit],
];

/// The fingerprint: its middle, the unit its rings are in, and the sensor's
/// own circle when it is under the glass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glyph {
    pub x: f32,
    pub y: f32,
    pub unit: f32,
    pub ring: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub w: f32,
    pub h: f32,
    /// fjord's unit: 1 px up to a 1800 px screen, whole steps from there.
    pub s: f32,
    pub phone: bool,
    /// The clock's, the field's and the hints' middle.
    pub cx: f32,
    /// What they are measured down and up from.
    pub cy: f32,
    /// From the screen's edges to the battery and the layout's name.
    pub margin: f32,
    field_w: f32,
    /// The pad's top left, while it shows.
    pad: Option<(f32, f32)>,
    sensor: Option<Sensor>,
}

impl Layout {
    /// `pad`: the PIN pad shows. `corner`: the panel's corner radius.
    /// `sensor`: a fingerprint sensor under the glass.
    pub fn new(
        (w, h): (f32, f32),
        phone: bool,
        pad: bool,
        corner: f32,
        sensor: Option<Sensor>,
    ) -> Layout {
        let s = (h / 900.0).min(w / 360.0).floor().max(1.0);
        // Clear of a round corner: its arc is 0.3 of the radius in at 45°.
        let margin = (MARGIN * s).max(corner * 0.3 + 4.0 * s);
        let top = margin + HEAD * s;
        let mut layout = Layout {
            w,
            h,
            s,
            phone,
            cx: w / 2.0,
            cy: if phone {
                (h * 0.24).round().max(top)
            } else {
                (h / 2.0).round()
            },
            margin,
            field_w: (FIELD_W * s).min(w - 2.0 * margin),
            pad: None,
            sensor,
        };
        if pad {
            let lowest = h - margin - (PAD_TOP + PAD_H) * s;
            if lowest >= top {
                layout.cy = layout.cy.min(lowest);
                layout.pad = Some((layout.cx - layout.field_w / 2.0, layout.cy + PAD_TOP * s));
            } else {
                // A phone on its side: the pad beside the clock and the field.
                layout.field_w = (FIELD_W * s).min(w / 2.0 - 2.0 * margin);
                layout.cx = (w / 4.0).round();
                layout.cy = (h / 2.0).round().max(top);
                layout.pad = Some((
                    (w * 0.75 - layout.field_w / 2.0).round(),
                    ((h - PAD_H * s) / 2.0).round(),
                ));
            }
        }
        layout
    }

    /// The clock's line box sits on this.
    pub fn clock_bottom(&self) -> f32 {
        self.cy + CLOCK_BOTTOM * self.s
    }

    pub fn who_top(&self) -> f32 {
        self.cy + WHO_TOP * self.s
    }

    pub fn field(&self) -> Rect {
        Rect {
            x: self.cx - self.field_w / 2.0,
            y: self.cy + FIELD_TOP * self.s,
            w: self.field_w,
            h: FIELD_H * self.s,
        }
    }

    /// Where text starts in the field.
    pub fn field_left(&self) -> f32 {
        self.field().x + FIELD_PAD * self.s
    }

    /// The `i`th dot of the password, or none once the field is full.
    pub fn dot(&self, i: usize) -> Option<Rect> {
        let (field, s) = (self.field(), self.s);
        let room = ((field.w - 2.0 * FIELD_PAD * s) / (DOT_PITCH * s)) as usize;
        (i < room).then(|| Rect {
            x: self.field_left() + i as f32 * DOT_PITCH * s,
            y: field.y + (field.h - DOT * s) / 2.0,
            w: DOT * s,
            h: DOT * s,
        })
    }

    /// Under the glass the fingerprint is where the sensor is, whatever shows.
    pub fn glyph(&self, face: Face) -> Glyph {
        let s = self.s;
        match (self.sensor, face) {
            (Some(sensor), _) => Glyph {
                x: sensor.x,
                y: sensor.y,
                unit: sensor.radius / GLYPH_REACH,
                ring: Some(sensor.radius),
            },
            (None, Face::Cover) => Glyph {
                x: self.w / 2.0,
                y: self.h - FOOT_GLYPH * s,
                unit: s,
                ring: None,
            },
            // fjord's: in the field's place, a little under its middle.
            (None, _) => Glyph {
                x: self.cx,
                y: self.cy + (FIELD_TOP + FIELD_H / 2.0 + 4.0) * s,
                unit: s,
                ring: None,
            },
        }
    }

    /// The hints' middle and their first line's top; the next is
    /// [`Self::hint_pitch`] down. `glyph`: the fingerprint shows, and on a
    /// cover or under the glass the hints go with it.
    pub fn hints(&self, face: Face, glyph: bool) -> (f32, f32) {
        let s = self.s;
        let two = HINT_PITCH * s + TEXT_LINE * s;
        match (face, self.sensor.filter(|_| glyph)) {
            (Face::Field, _) | (Face::Glyph, None) => (self.cx, self.cy + HINT_TOP * s),
            (_, Some(sensor)) => {
                let under = sensor.y + sensor.radius + 10.0 * s;
                let over = sensor.y - sensor.radius - 10.0 * s - two;
                let fits = under + two <= self.h - self.margin;
                (sensor.x, if fits { under } else { over })
            }
            (Face::Cover, None) => (self.w / 2.0, self.h - FOOT_HINT * s),
        }
    }

    pub fn hint_pitch(&self) -> f32 {
        HINT_PITCH * self.s
    }

    /// The widest a line of text may be.
    pub fn text_width(&self) -> f32 {
        self.w - 2.0 * self.margin
    }

    /// The cover's notifications: under the name, down to the fingerprint's
    /// place, taken or not, so the list does not move when the sensor wakes.
    pub fn notes(&self) -> Rect {
        let s = self.s;
        let top = self.cy + FIELD_TOP * s;
        let floor = match self.sensor {
            Some(sensor) => (sensor.y - sensor.radius).min(self.hints(Face::Cover, true).1),
            None => self.h - (FOOT_GLYPH + GLYPH_REACH) * s,
        };
        let w = (NOTES_W * s).min(self.w - 2.0 * MARGIN * s);
        Rect {
            x: (self.w - w) / 2.0,
            y: top,
            w,
            h: (floor - 16.0 * s - top).max(0.0),
        }
    }

    /// Of `count` notifications, how many get a row, and how many are only
    /// counted in a last line.
    pub fn note_rows(&self, count: usize) -> (usize, usize) {
        let (h, s) = (self.notes().h, self.s);
        let fit = |h: f32| ((h + NOTE_GAP * s) / ((NOTE_H + NOTE_GAP) * s)).max(0.0) as usize;
        if count <= fit(h) {
            return (count, 0);
        }
        let rows = fit(h - TEXT_LINE * s);
        (rows, count - rows)
    }

    pub fn note(&self, row: usize) -> Rect {
        let (area, s) = (self.notes(), self.s);
        Rect {
            y: area.y + row as f32 * (NOTE_H + NOTE_GAP) * s,
            h: NOTE_H * s,
            ..area
        }
    }

    /// The pad's keys, while it shows.
    pub fn keys(&self) -> impl Iterator<Item = (Key, Rect)> + '_ {
        let s = self.s;
        let w = (self.field_w - 2.0 * KEY_GAP * s) / 3.0;
        self.pad.into_iter().flat_map(move |(x, y)| {
            KEYS.iter().enumerate().flat_map(move |(row, keys)| {
                keys.iter().enumerate().map(move |(column, &key)| {
                    let at = Rect {
                        x: x + column as f32 * (w + KEY_GAP * s),
                        y: y + row as f32 * (KEY_H + KEY_GAP) * s,
                        w,
                        h: KEY_H * s,
                    };
                    (key, at)
                })
            })
        })
    }

    /// The key under a finger: each has half the gap around it too.
    pub fn key_at(&self, (x, y): (f32, f32)) -> Option<Key> {
        let reach = KEY_GAP * self.s / 2.0;
        self.keys()
            .find(|(_, r)| {
                Rect {
                    x: r.x - reach,
                    y: r.y - reach,
                    w: r.w + 2.0 * reach,
                    h: r.h + 2.0 * reach,
                }
                .contains(x, y)
            })
            .map(|(key, _)| key)
    }

    /// A finger on the pad would be read as one on the sensor.
    pub fn pad_covers_sensor(&self) -> bool {
        let (Some((x, y)), Some(sensor)) = (self.pad, self.sensor) else {
            return false;
        };
        let pad = Rect {
            x,
            y,
            w: self.field_w,
            h: PAD_H * self.s,
        };
        let r = sensor.radius * SENSOR_SLACK;
        pad.intersects(&Rect {
            x: sensor.x - r,
            y: sensor.y - r,
            w: 2.0 * r,
            h: 2.0 * r,
        })
    }

    /// A touch here is a finger for the sensor under the glass.
    pub fn on_sensor(&self, (x, y): (f32, f32)) -> bool {
        self.sensor
            .is_some_and(|s| (x - s.x).hypot(y - s.y) <= s.radius * SENSOR_SLACK)
    }

    /// The battery's grid, top right: its top left corner.
    pub fn battery(&self) -> (f32, f32) {
        (self.w - self.margin - BATTERY_W * self.s, self.margin)
    }

    /// The keyboard layout's name, bottom left: its line's top left corner.
    pub fn chip(&self) -> (f32, f32) {
        (self.margin, self.h - self.margin - TEXT_LINE * self.s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESKTOP: (f32, f32) = (1920.0, 1080.0);
    /// The Pixel 9 Pro at 3×, and its sensor and corners there.
    const PHONE: (f32, f32) = (427.0, 952.0);
    const CORNER: f32 = 52.0;
    const SENSOR: Sensor = Sensor {
        x: 213.0,
        y: 694.0,
        radius: 39.0,
    };

    fn desktop() -> Layout {
        Layout::new(DESKTOP, false, false, 0.0, None)
    }

    fn phone(pad: bool) -> Layout {
        Layout::new(PHONE, true, pad, CORNER, Some(SENSOR))
    }

    fn bottom(r: Rect) -> f32 {
        r.y + r.h
    }

    #[test]
    fn a_desktop_has_fjords_measures_about_its_middle() {
        let l = desktop();
        assert_eq!((l.s, l.cx, l.cy, l.margin), (1.0, 960.0, 540.0, 18.0));
        assert_eq!(l.clock_bottom(), 502.0);
        assert_eq!(l.who_top(), 552.0);
        let field = Rect {
            x: 800.0,
            y: 582.0,
            w: 320.0,
            h: 40.0,
        };
        assert_eq!(l.field(), field);
        assert_eq!(l.hints(Face::Field, false), (960.0, 632.0));
        assert_eq!(l.hints(Face::Glyph, true), (960.0, 632.0));
        assert_eq!(l.hint_pitch(), 20.0);
        let glyph = l.glyph(Face::Glyph);
        assert_eq!((glyph.x, glyph.y, glyph.unit), (960.0, 606.0, 1.0));
        assert_eq!(glyph.ring, None);
        assert_eq!(l.battery(), (1889.0, 18.0));
        assert_eq!(l.chip().0, 18.0);
    }

    #[test]
    fn the_unit_grows_in_whole_steps_with_the_screen() {
        let size = |h| Layout::new((h * 16.0 / 9.0, h), false, false, 0.0, None).s;
        assert_eq!(size(768.0), 1.0);
        assert_eq!(size(1440.0), 1.0);
        assert_eq!(size(2160.0), 2.0);
        // A tall narrow screen is not a big one.
        assert_eq!(Layout::new((540.0, 1900.0), true, false, 0.0, None).s, 1.0);
        let big = Layout::new((3840.0, 2160.0), false, false, 0.0, None);
        assert_eq!((big.field().w, big.field().h), (640.0, 80.0));
    }

    #[test]
    fn the_field_holds_24_dots_and_no_more() {
        let l = desktop();
        let first = l.dot(0).unwrap();
        assert_eq!((first.x, first.y, first.w), (814.0, 598.5, 7.0));
        assert_eq!(l.dot(1).unwrap().x, 826.0);
        assert!(l.dot(23).is_some() && l.dot(24).is_none());
        let last = l.dot(23).unwrap();
        assert!(last.x + last.w <= right(l.field()) - 14.0);
    }

    fn right(r: Rect) -> f32 {
        r.x + r.w
    }

    #[test]
    fn a_phone_has_the_clock_high_and_its_notifications_down_to_the_sensor() {
        let l = phone(false);
        assert_eq!((l.s, l.cx, l.cy), (1.0, 213.5, 228.0));
        // Under the camera, which ends 50 px down.
        assert!(l.clock_bottom() - CLOCK_SIZE * LINE > 50.0);
        let notes = l.notes();
        assert_eq!(notes.y, l.field().y);
        assert!(bottom(notes) < SENSOR.y - SENSOR.radius);
        assert_eq!(l.note_rows(2), (2, 0));
        let (rows, more) = l.note_rows(9);
        assert_eq!((rows, more), (4, 5));
        assert!(bottom(l.note(rows - 1)) + TEXT_LINE <= bottom(notes));
        assert!(bottom(l.note(l.note_rows(4).0 - 1)) <= bottom(notes));
    }

    #[test]
    fn the_fingerprint_is_drawn_on_a_sensor_under_the_glass() {
        let l = phone(false);
        for face in [Face::Cover, Face::Glyph, Face::Field] {
            let glyph = l.glyph(face);
            assert_eq!((glyph.x, glyph.y), (SENSOR.x, SENSOR.y));
            assert_eq!(glyph.ring, Some(SENSOR.radius));
            assert!(GLYPH_REACH * glyph.unit <= SENSOR.radius);
        }
        // The hints go under it with it, and stay with the field otherwise.
        assert_eq!(l.hints(Face::Cover, true), (SENSOR.x, 743.0));
        assert_eq!(l.hints(Face::Cover, false), (213.5, 872.0));
        assert_eq!(l.hints(Face::Field, true), (213.5, 320.0));
        // Too near the foot, they go over it.
        let low = Sensor { y: 900.0, ..SENSOR };
        let l = Layout::new(PHONE, true, false, CORNER, Some(low));
        assert!(l.hints(Face::Cover, true).1 + 41.0 < low.y - low.radius);
        assert!(bottom(l.notes()) < l.hints(Face::Cover, true).1);
    }

    #[test]
    fn without_a_sensor_under_the_glass_a_cover_has_it_at_the_foot() {
        let l = Layout::new(PHONE, true, false, 0.0, None);
        let glyph = l.glyph(Face::Cover);
        assert_eq!((glyph.x, glyph.y, glyph.unit), (213.5, 834.0, 1.0));
        assert_eq!(l.hints(Face::Cover, true), (213.5, 872.0));
        assert!(bottom(l.notes()) < glyph.y - GLYPH_REACH);
    }

    #[test]
    fn the_pad_is_four_rows_of_three_under_the_hint_clear_of_the_sensor() {
        assert_eq!(phone(false).keys().count(), 0);
        assert_eq!(phone(false).key_at((213.0, 500.0)), None);
        let l = phone(true);
        let keys: Vec<_> = l.keys().collect();
        assert_eq!(keys.len(), 12);
        assert_eq!(keys[0].0, Key::Digit(1));
        assert_eq!(keys[9].0, Key::Back);
        assert_eq!(keys[10].0, Key::Digit(0));
        assert_eq!(keys[11].0, Key::Submit);
        let field = l.field();
        assert_eq!(keys[0].1.x, field.x);
        assert!((right(keys[2].1) - right(field)).abs() < 0.01);
        assert!(keys[0].1.y > l.hints(Face::Field, false).1 + TEXT_LINE);
        assert!(bottom(keys[11].1) < SENSOR.y - SENSOR.radius);
        assert!(!l.pad_covers_sensor());
    }

    #[test]
    fn a_finger_finds_its_key_and_the_gaps_belong_to_a_neighbour() {
        let l = phone(true);
        for (key, r) in l.keys() {
            assert_eq!(l.key_at((r.center_x(), r.center_y())), Some(key));
        }
        let five = l.keys().nth(4).unwrap().1;
        assert_eq!(l.key_at((five.x - 2.0, five.y - 2.0)), Some(Key::Digit(5)));
        assert_eq!(
            l.key_at((five.x - 6.0, five.center_y())),
            Some(Key::Digit(4))
        );
        assert_eq!(l.key_at((five.center_x(), l.field().y)), None);
    }

    #[test]
    fn a_short_screen_moves_up_for_the_pad_and_a_phone_on_its_side_puts_it_beside() {
        let short = Layout::new((1280.0, 720.0), false, true, 0.0, None);
        assert!(short.cy < 360.0);
        let last = short.keys().last().unwrap().1;
        assert_eq!(bottom(last), 720.0 - 18.0);
        assert!(short.clock_bottom() - CLOCK_SIZE * LINE >= 18.0);

        let side = Layout::new((952.0, 427.0), true, true, CORNER, None);
        assert!(side.cx < 476.0);
        let keys: Vec<_> = side.keys().collect();
        assert!(keys[0].1.x > right(side.field()));
        assert!(keys[0].1.y >= side.margin && bottom(keys[11].1) <= 427.0 - side.margin);
        assert!(side.clock_bottom() - CLOCK_SIZE * LINE >= side.margin);
        // Without the pad its clock still clears the top.
        let side = Layout::new((952.0, 427.0), true, false, CORNER, None);
        assert!(side.clock_bottom() - CLOCK_SIZE * LINE >= side.margin);
    }

    #[test]
    fn a_pad_over_the_sensor_is_known_and_a_touch_on_the_sensor_is_its_own() {
        let high = Sensor { y: 500.0, ..SENSOR };
        let l = Layout::new(PHONE, true, true, CORNER, Some(high));
        assert!(l.pad_covers_sensor());
        assert!(!Layout::new(PHONE, true, false, CORNER, Some(high)).pad_covers_sensor());
        let l = phone(false);
        assert!(l.on_sensor((213.0, 694.0)));
        assert!(l.on_sensor((213.0, 694.0 + 45.0)));
        assert!(!l.on_sensor((213.0, 694.0 + 60.0)));
        assert!(!desktop().on_sensor((213.0, 694.0)));
    }

    #[test]
    fn round_corners_push_the_battery_and_the_layout_in() {
        let l = phone(false);
        assert!(l.margin > 18.0);
        let (x, y) = l.battery();
        // The grid's outer corner, from the corner's centre.
        let (dx, dy) = (x + BATTERY_W - (PHONE.0 - CORNER), CORNER - y);
        assert!(dx.hypot(dy) < CORNER);
        assert_eq!(desktop().margin, 18.0);
    }
}
