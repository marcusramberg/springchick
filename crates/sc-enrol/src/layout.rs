//! Where the app's parts go, in logical px: a header on top, the fingers
//! under it, and the sensor's mark where the sensor is, with its hints over
//! it. A window on a phone's whole panel is taken to lie on the panel.

use sc_fingerprint::mark::Mark;
use sc_layout::Rect;
use sc_panel::{Panel, Sensor};

use crate::screen::{Part, Target, View};

/// The lock screen's sizes: Pango's points.
const PT: f32 = 4.0 / 3.0;
/// A line of Plex Mono, of its size.
const LINE: f32 = 1.3;

pub const TEXT_SIZE: f32 = 12.0 * PT;
pub const TITLE_SIZE: f32 = 15.0 * PT;
pub const TEXT_LINE: f32 = TEXT_SIZE * LINE;
pub const RADIUS: f32 = 4.0;

const MARGIN: f32 = 18.0;
/// A finger's width, for everything that is tapped.
const TAP: f32 = 48.0;
const BUTTON_W: f32 = 96.0;
const GAP: f32 = 12.0;
/// The lines over the mark.
const HINTS: f32 = 2.0;
/// Without a sensor under the glass the mark is a picture of one.
const PICTURE: f32 = 56.0;
/// Around a sensor a touch is the sensor's, not a tap.
const SENSOR_SLACK: f32 = 1.3;
/// The ring that fills with the reads, in the radii of the sensor it is
/// around: wide of the finger that covers the sensor. Android's.
const GAUGE: f32 = 3.7;
/// A finger, in the radii of a sensor that is 6 mm: its width, how far its
/// end is from the middle of its pad and from that of its tip, and how far
/// to a side the middle of an edge is.
const FINGER_W: f32 = 2.6;
const FINGER_PAD: f32 = 1.9;
const FINGER_TIP: f32 = 1.1;
const FINGER_EDGE: f32 = 0.7;

/// Where the sensor is, to the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// Under the window, here.
    Glass(Sensor),
    /// Under the glass, but the window does not lie on the panel upright.
    Turned,
    /// Not under the glass, or nowhere known.
    Away,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub w: f32,
    pub h: f32,
    pub place: Place,
    margin: f32,
    top: f32,
}

impl Layout {
    /// `device`: the panel, as [`sc_panel::detect`] has it.
    pub fn new((w, h): (f32, f32), device: Option<&Panel>) -> Layout {
        let panel = device.and_then(|p| p.fit(w.round() as i32, h.round() as i32));
        let place = match (device.and_then(|p| p.fingerprint), &panel) {
            (None, _) => Place::Away,
            (Some(_), None) => Place::Turned,
            (Some(_), Some(panel)) => panel.fingerprint.map_or(Place::Away, Place::Glass),
        };
        let panel = panel.as_ref();
        // Clear of a round corner: its arc is 0.3 of the radius in at 45°.
        let margin = MARGIN.max(panel.map_or(0.0, |p| p.corner_radius) * 0.3 + 4.0);
        let cutouts = panel.map_or(&[][..], |p| &p.cutouts);
        // The camera's, at the top of a phone.
        let under = |top: f32, c: &Rect| {
            if c.y < h / 4.0 {
                top.max(c.y + c.h + GAP / 2.0)
            } else {
                top
            }
        };
        Layout {
            w,
            h,
            place,
            margin,
            top: cutouts.iter().fold(margin, under),
        }
    }

    fn header(&self) -> Rect {
        Rect {
            x: self.margin,
            y: self.top,
            w: self.w - 2.0 * self.margin,
            h: TAP,
        }
    }

    /// The title's left end and its middle.
    pub fn title(&self) -> (f32, f32) {
        let header = self.header();
        (header.x, header.center_y())
    }

    /// The title's room.
    pub fn title_w(&self) -> f32 {
        self.header().w - BUTTON_W - GAP
    }

    pub fn button(&self) -> Rect {
        let header = self.header();
        Rect {
            x: header.x + header.w - BUTTON_W,
            w: BUTTON_W,
            ..header
        }
    }

    /// Rows that fit over the hints, with the add button under them.
    fn rows(&self) -> usize {
        let room = self.hints().1 - GAP - (self.header().y + TAP + GAP);
        ((room / TAP).floor().max(1.0) as usize) - 1
    }

    /// A finger's row, where there is room for it.
    pub fn row(&self, i: usize) -> Option<Rect> {
        let header = self.header();
        (i < self.rows()).then_some(Rect {
            y: header.y + TAP + GAP + i as f32 * TAP,
            ..header
        })
    }

    /// The end of a row that removes its finger.
    pub fn remove(&self, i: usize) -> Option<Rect> {
        let row = self.row(i)?;
        Some(Rect {
            x: row.x + row.w - BUTTON_W,
            w: BUTTON_W,
            ..row
        })
    }

    /// The add button, under `rows` fingers.
    pub fn add(&self, rows: usize) -> Rect {
        let header = self.header();
        let rows = rows.min(self.rows());
        Rect {
            y: header.y + TAP + GAP + rows as f32 * TAP + if rows > 0 { GAP } else { 0.0 },
            ..header
        }
    }

    pub fn mark(&self) -> Mark {
        match self.place {
            Place::Glass(sensor) => Mark::over(sensor),
            Place::Turned | Place::Away => Mark::ringed(
                self.w / 2.0,
                (self.h * 0.7).min(self.h - self.margin - PICTURE),
                PICTURE,
            ),
        }
    }

    /// The radius of the ring around a sensor under the glass that an
    /// enrolment fills.
    pub fn gauge(&self) -> Option<f32> {
        let Place::Glass(s) = self.place else {
            return None;
        };
        let room = s.x.min(self.w - s.x).min(self.h - s.y) - self.margin;
        Some((GAUGE * s.radius).min(room))
    }

    /// The outline of a finger that rests `part` of itself on the sensor
    /// under the glass. It comes from below, and ends past the window.
    pub fn finger(&self, part: Part) -> Option<Rect> {
        let Place::Glass(s) = self.place else {
            return None;
        };
        let aside = match part {
            // Its left edge is on the sensor: the finger is to the right.
            Part::Left => FINGER_EDGE,
            Part::Right => -FINGER_EDGE,
            Part::Middle | Part::Around | Part::Tip => 0.0,
        };
        let end = match part {
            Part::Tip => FINGER_TIP,
            _ => FINGER_PAD,
        };
        let (w, y) = (FINGER_W * s.radius, s.y - end * s.radius);
        Some(Rect {
            x: s.x + aside * s.radius - w / 2.0,
            y,
            w,
            h: self.h + w - y,
        })
    }

    /// The hints' middle and their first line's top; the next is
    /// [`TEXT_LINE`] down. Over the widest ring there is.
    pub fn hints(&self) -> (f32, f32) {
        let mark = self.mark();
        let ring = self.gauge().or(mark.ring).unwrap_or_default();
        (self.w / 2.0, mark.y - ring - GAP - HINTS * TEXT_LINE)
    }

    /// The hints' room.
    pub fn hints_w(&self) -> f32 {
        self.w - 2.0 * self.margin
    }

    /// Whether a touch here is on the sensor.
    pub fn on_sensor(&self, x: f32, y: f32) -> bool {
        match self.place {
            Place::Glass(s) => (x - s.x).hypot(y - s.y) <= s.radius * SENSOR_SLACK,
            Place::Turned | Place::Away => false,
        }
    }

    /// What of `view` a tap here lands on.
    pub fn hit(&self, view: &View, x: f32, y: f32) -> Option<Target> {
        if view.button.is_some() && self.button().contains(x, y) {
            return Some(Target::Button);
        }
        if view.add && self.add(view.rows.len()).contains(x, y) {
            return Some(Target::Add);
        }
        (0..view.rows.len())
            .find(|i| self.remove(*i).is_some_and(|r| r.contains(x, y)))
            .map(Target::Remove)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::screen::{Event, Screen};
    use sc_fingerprint::enrol::Event as Reader;

    /// The Pixel 9 Pro, and its panel at 3×.
    pub fn caiman() -> Panel {
        sc_panel::lookup(["google,caiman"]).unwrap()
    }
    pub const PHONE: (f32, f32) = (427.0, 952.0);

    fn bottom(r: Rect) -> f32 {
        r.y + r.h
    }

    /// The home screen with `n` fingers enrolled.
    pub fn home(n: usize) -> View {
        let mut screen = Screen::new();
        let names = sc_fingerprint::enrol::FINGERS[..n].iter();
        let names = names.map(|f| f.to_string()).collect();
        screen.apply(Event::Sensor(Reader::Fingers(Ok(names))));
        screen.view(true)
    }

    #[test]
    fn on_the_phone_the_mark_is_on_the_sensor() {
        let l = Layout::new(PHONE, Some(&caiman()));
        let Place::Glass(sensor) = l.place else {
            panic!("{:?}", l.place);
        };
        assert!((sensor.x - 213.5).abs() < 1.0 && (sensor.y - 695.0).abs() < 1.0);
        let mark = l.mark();
        assert_eq!(
            (mark.x, mark.y, mark.ring),
            (sensor.x, sensor.y, Some(sensor.radius))
        );
        assert!(l.on_sensor(sensor.x, sensor.y + sensor.radius));
        assert!(!l.on_sensor(sensor.x, sensor.y - 2.0 * sensor.radius));
        // The ring to fill is in the window, and the hints end over it.
        let gauge = l.gauge().unwrap();
        assert!(sensor.x - gauge > 0.0 && sensor.x + gauge < PHONE.0);
        assert!(sensor.y + gauge < PHONE.1);
        let (x, top) = l.hints();
        assert_eq!(x, PHONE.0 / 2.0);
        assert!(top + HINTS * TEXT_LINE < sensor.y - gauge);
    }

    #[test]
    fn the_finger_shows_which_part_of_it_is_on_the_sensor() {
        let l = Layout::new(PHONE, Some(&caiman()));
        let Place::Glass(s) = l.place else {
            panic!("{:?}", l.place);
        };
        let finger = |part| l.finger(part).unwrap();
        let (middle, tip) = (finger(Part::Middle), finger(Part::Tip));
        assert_eq!(middle, finger(Part::Around));
        // The pad: the sensor is within the finger, clear of its end.
        assert_eq!(middle.center_x(), s.x);
        assert!(middle.x < s.x - s.radius && middle.y + middle.w / 2.0 < s.y);
        // The tip: the finger's end is at the sensor's.
        assert!(tip.y > middle.y && tip.y < s.y - s.radius);
        // An edge: the sensor reaches past that side of the finger.
        let (left, right) = (finger(Part::Left), finger(Part::Right));
        assert!(left.x > s.x - s.radius && left.x < s.x);
        assert!(right.x + right.w < s.x + s.radius && right.x + right.w > s.x);
        let gauge = l.gauge().unwrap();
        for part in [middle, tip, left, right] {
            // It comes in over the bottom of the window.
            assert!(bottom(part) - part.w / 2.0 >= PHONE.1);
            // The ring to fill is wide of it: a finger on the sensor hides none of it above.
            assert!(part.y > s.y - gauge);
            assert!(part.x > s.x - gauge && part.x + part.w < s.x + gauge);
        }
        let window = Layout::new((420.0, 640.0), None);
        assert_eq!((window.finger(Part::Tip), window.gauge()), (None, None));
    }

    #[test]
    fn the_header_clears_the_camera_and_the_corners() {
        let panel = caiman().fit(427, 952).unwrap();
        let l = Layout::new(PHONE, Some(&caiman()));
        let camera = panel.cutouts[0];
        assert!(l.title().1 - TAP / 2.0 >= camera.y + camera.h);
        assert!(l.button().x + l.button().w <= PHONE.0 - panel.corner_radius * 0.3);
        assert_eq!(l.title().0, l.row(0).unwrap().x);
    }

    #[test]
    fn turned_the_phone_shows_a_picture_of_the_sensor() {
        let l = Layout::new((952.0, 427.0), Some(&caiman()));
        assert_eq!(l.place, Place::Turned);
        assert!(!l.on_sensor(l.mark().x, l.mark().y));
        assert!(l.mark().y + PICTURE <= 427.0);
    }

    #[test]
    fn a_window_has_its_mark_in_the_lower_half() {
        let l = Layout::new((420.0, 640.0), None);
        assert_eq!(l.place, Place::Away);
        let mark = l.mark();
        assert_eq!((mark.x, mark.ring), (210.0, Some(PICTURE)));
        assert!(mark.y > 320.0 && mark.y + PICTURE < 640.0);
        assert_eq!(l.title(), (MARGIN, MARGIN + TAP / 2.0));
    }

    #[test]
    fn the_fingers_and_the_add_button_stay_over_the_hints() {
        for (size, device) in [(PHONE, Some(caiman())), ((420.0, 640.0), None)] {
            let l = Layout::new(size, device.as_ref());
            let hints = l.hints().1;
            for n in 0..=10 {
                let add = l.add(n);
                assert!(bottom(add) <= hints, "{n} at {size:?}");
                let rows = (0..n).filter_map(|i| l.row(i));
                assert!(rows.clone().all(|r| bottom(r) <= add.y));
                assert!(rows.count() >= n.min(4), "{n} at {size:?}");
            }
        }
    }

    #[test]
    fn a_tap_lands_on_what_shows_there() {
        let l = Layout::new(PHONE, Some(&caiman()));
        let view = home(2);
        let at = |r: Rect| (r.center_x(), r.center_y());
        let hit = |view: &View, (x, y): (f32, f32)| l.hit(view, x, y);
        assert_eq!(hit(&view, at(l.add(2))), Some(Target::Add));
        assert_eq!(
            hit(&view, at(l.remove(1).unwrap())),
            Some(Target::Remove(1))
        );
        // The name of a finger is not a button, nor is a row without one.
        let row = l.row(1).unwrap();
        assert_eq!(hit(&view, (row.x + 10.0, row.center_y())), None);
        assert_eq!(hit(&home(1), at(l.remove(3).unwrap())), None);
        // The header's button is one only where the view has it.
        assert_eq!(hit(&view, at(l.button())), None);
        let again = View {
            button: Some("Again"),
            ..view
        };
        assert_eq!(hit(&again, at(l.button())), Some(Target::Button));
    }
}
