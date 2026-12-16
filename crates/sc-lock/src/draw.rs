//! The lock screen in Skia, onto the pixels of a shm buffer: fjord's lock on
//! the theme's ground, flat and still.

use sc_config::style::wash;
use sc_config::Theme;
use sc_layout::Rect;
use sc_skia::{centred, fill, rgba, skia, stroke};
use skia_safe::{paint, surfaces, AlphaType, Canvas, Color, ColorType, Font, ImageInfo, Typeface};

use crate::layout::{
    Glyph, Layout, CLOCK_SIZE, DIGIT_SIZE, FIELD_BORDER, NOTE_PAD, PLACEHOLDER_SIZE, RADIUS,
    TEXT_SIZE,
};
use crate::notes::{ago, Note};
use crate::screen::{Face, Field, Key, Tone, View};

/// The fingerprint's ridges: radius, and the degrees each runs from and to,
/// clockwise from three o'clock. fjord's.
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
const RIDGE_SQUEEZE: f32 = 0.8;
const RIDGE_STROKE: f32 = 1.6;
/// The ridges reach 24 up from their middle and 6 down: this far down, they
/// are in the middle of a sensor's ring.
const RIDGE_DROP: f32 = 9.0;

pub struct Fonts {
    light: Typeface,
    regular: Typeface,
}

impl Fonts {
    pub fn new() -> Fonts {
        let face = |bytes| sc_fonts::typeface(bytes, "monospace").expect("a font");
        Fonts {
            light: face(sc_fonts::PLEX_MONO_LIGHT),
            regular: face(sc_fonts::PLEX_MONO),
        }
    }

    fn sized(face: &Typeface, size: f32) -> Font {
        let mut font = Font::from_typeface(face, size);
        font.set_subpixel(true);
        font
    }
}

/// Everything a frame shows.
pub struct Scene<'a> {
    pub view: &'a View,
    pub layout: &'a Layout,
    pub theme: &'a Theme,
    /// `HH:MM`.
    pub clock: &'a str,
    /// `user on host`.
    pub who: &'a str,
    /// The keyboard layout's name, where there is a keyboard.
    pub chip: Option<&'a str>,
    /// Percent, and whether it charges.
    pub battery: Option<(f32, bool)>,
    pub notes: &'a [Note],
    /// Unix seconds, for the notifications' ages.
    pub now: u64,
}

#[derive(Clone, Copy)]
enum Align {
    Left,
    Centre,
    Right,
}

/// `s` on one line whose box has its top at `top`, cut to `max` wide.
fn line(
    canvas: &Canvas,
    font: &Font,
    s: &str,
    (x, top): (f32, f32),
    align: Align,
    color: Color,
    max: f32,
) {
    let (parts, width) = sc_fonts::fitted(font, s, max);
    let mut at = match align {
        Align::Left => x,
        Align::Centre => x - width / 2.0,
        Align::Right => x - width,
    };
    let baseline = top - font.metrics().1.ascent;
    let paint = fill(color);
    for (part, font) in &parts {
        canvas.draw_str(part, (at, baseline), font, &paint);
        at += font.measure_str(part, None).0;
    }
}

fn ink(theme: &Theme, tone: Tone) -> Color {
    let rgb = match tone {
        Tone::Dim => theme.dim,
        Tone::Plain => theme.foreground,
        Tone::Accent => theme.accent,
        Tone::Info => theme.charging,
        Tone::Negative => theme.danger,
    };
    rgba(rgb, 1.0)
}

fn round_rect(canvas: &Canvas, at: Rect, radius: f32, color: Color) {
    canvas.draw_round_rect(skia(at), radius, radius, &fill(color));
}

fn field(canvas: &Canvas, fonts: &Fonts, scene: &Scene, field: &Field) {
    let (l, theme) = (scene.layout, scene.theme);
    let (at, s) = (l.field(), l.s);
    let border = FIELD_BORDER * s;
    round_rect(canvas, at, RADIUS * s, ink(theme, field.edge));
    let inner = Rect {
        x: at.x + border,
        y: at.y + border,
        w: at.w - 2.0 * border,
        h: at.h - 2.0 * border,
    };
    round_rect(canvas, inner, RADIUS * s - border, rgba(theme.surface, 1.0));
    if field.dots == 0 {
        let font = Fonts::sized(&fonts.regular, PLACEHOLDER_SIZE * s);
        let top = at.y + (at.h - font.spacing()) / 2.0;
        let max = at.w - 2.0 * (l.field_left() - at.x);
        let dim = rgba(theme.dim, 1.0);
        line(
            canvas,
            &font,
            field.placeholder,
            (l.field_left(), top),
            Align::Left,
            dim,
            max,
        );
    }
    let dot = fill(ink(theme, field.ink));
    for at in (0..field.dots).map_while(|i| l.dot(i)) {
        canvas.draw_rect(skia(at), &dot);
    }
}

fn fingerprint(canvas: &Canvas, glyph: Glyph, s: f32, color: Color, theme: &Theme) {
    if let Some(radius) = glyph.ring {
        let ring = stroke(rgba(theme.dim, 1.0), s);
        canvas.draw_circle((glyph.x, glyph.y), radius, &ring);
    }
    // Alone, the ridges stand on their middle as fjord's do.
    let y = glyph.y + glyph.ring.map_or(0.0, |_| RIDGE_DROP * glyph.unit);
    let mut ridge = stroke(color, RIDGE_STROKE * glyph.unit);
    ridge.set_stroke_cap(paint::Cap::Round);
    for (radius, from, to) in RIDGES {
        let (rx, ry) = (radius * glyph.unit * RIDGE_SQUEEZE, radius * glyph.unit);
        let oval = skia_safe::Rect::from_ltrb(glyph.x - rx, y - ry, glyph.x + rx, y + ry);
        canvas.draw_arc(oval, from, to - from, false, &ridge);
    }
}

fn notes(canvas: &Canvas, text: &Font, title: &Font, scene: &Scene) {
    let (l, theme) = (scene.layout, scene.theme);
    let s = l.s;
    let (rows, more) = l.note_rows(scene.notes.len());
    let (pad, pitch) = (NOTE_PAD * s, l.hint_pitch());
    let color = |rgb| rgba(rgb, 1.0);
    for (row, note) in scene.notes.iter().take(rows).enumerate() {
        let at = l.note(row);
        round_rect(canvas, at, RADIUS * s, color(theme.surface));
        let (left, right, top) = (at.x + pad, at.x + at.w - pad, at.y + pad);
        let max = at.w - 2.0 * pad;
        let age = ago(scene.now, note.at);
        let age_w = text.measure_str(&age, None).0;
        line(
            canvas,
            text,
            &age,
            (right, top),
            Align::Right,
            color(theme.dim),
            max,
        );
        line(
            canvas,
            text,
            &note.source,
            (left, top),
            Align::Left,
            color(theme.muted),
            max - age_w - pad,
        );
        line(
            canvas,
            title,
            &note.title,
            (left, top + pitch),
            Align::Left,
            color(theme.foreground),
            max,
        );
        line(
            canvas,
            text,
            &note.body,
            (left, top + 2.0 * pitch),
            Align::Left,
            color(theme.muted),
            max,
        );
    }
    if more > 0 {
        let at = l.note(rows);
        line(
            canvas,
            text,
            &format!("+{more} more"),
            (at.x + at.w / 2.0, at.y),
            Align::Centre,
            color(theme.dim),
            at.w,
        );
    }
}

fn keys(canvas: &Canvas, text: &Font, digit: &Font, scene: &Scene) {
    let (l, theme, view) = (scene.layout, scene.theme, scene.view);
    let typed = view.field.as_ref().is_some_and(|f| f.dots > 0);
    for (key, at) in l.keys() {
        round_rect(canvas, at, RADIUS * l.s, rgba(theme.surface, 1.0));
        if view.pressed == Some(key) {
            let lit = rgba(theme.foreground, wash::PRESSED);
            round_rect(canvas, at, RADIUS * l.s, lit);
        }
        let (label, font, rgb) = match key {
            Key::Digit(d) => (d.to_string(), digit, theme.foreground),
            Key::Back if typed => ("Delete".into(), text, theme.muted),
            Key::Back => ("Cancel".into(), text, theme.muted),
            Key::Submit if typed => ("OK".into(), text, theme.accent),
            Key::Submit => ("OK".into(), text, theme.dim),
        };
        let centre = (at.center_x(), at.center_y());
        centred(canvas, &label, centre, font, &fill(rgba(rgb, 1.0)));
    }
}

pub fn draw(canvas: &Canvas, fonts: &Fonts, scene: &Scene) {
    let (l, theme, view) = (scene.layout, scene.theme, scene.view);
    let s = l.s;
    canvas.clear(rgba(theme.background, 1.0));
    let text = Fonts::sized(&fonts.regular, TEXT_SIZE * s);
    let title = Fonts::sized(&fonts.regular, PLACEHOLDER_SIZE * s);
    let muted = rgba(theme.muted, 1.0);

    let clock = Fonts::sized(&fonts.light, CLOCK_SIZE * s);
    let width = clock.measure_str(scene.clock, None).0;
    let baseline = l.clock_bottom() - clock.metrics().1.descent;
    let fg = fill(rgba(theme.foreground, 1.0));
    canvas.draw_str(scene.clock, (l.cx - width / 2.0, baseline), &clock, &fg);
    line(
        canvas,
        &text,
        scene.who,
        (l.cx, l.who_top()),
        Align::Centre,
        muted,
        l.text_width(),
    );

    if view.face == Face::Cover {
        notes(canvas, &text, &title, scene);
    }
    if let Some(shown) = &view.field {
        field(canvas, fonts, scene, shown);
    }
    if let Some(tone) = view.glyph {
        fingerprint(canvas, l.glyph(view.face), s, ink(theme, tone), theme);
    }
    let (x, top) = l.hints(view.face, view.glyph.is_some());
    for (i, (hint, tone)) in view.hints.iter().enumerate() {
        let at = (x, top + i as f32 * l.hint_pitch());
        line(
            canvas,
            &text,
            hint,
            at,
            Align::Centre,
            ink(theme, *tone),
            l.text_width(),
        );
    }
    let digit = Fonts::sized(&fonts.regular, DIGIT_SIZE * s);
    keys(canvas, &text, &digit, scene);

    if let Some((percent, charging)) = scene.battery {
        canvas.save();
        canvas.translate(l.battery());
        canvas.scale((s, s));
        // The middle of its grid, which then starts at the origin.
        sc_status::rail::battery_dots(canvas, (6.5, 9.0), percent, charging, 1.0, theme);
        canvas.restore();
    }
    if let Some(name) = scene.chip {
        let chip = format!("layout {name}");
        line(
            canvas,
            &text,
            &chip,
            l.chip(),
            Align::Left,
            muted,
            l.text_width(),
        );
    }
}

/// `pixels`: ARGB8888 (little-endian BGRA), `w`×`h` buffer px at `scale`.
pub fn lock(pixels: &mut [u8], (w, h): (i32, i32), scale: f32, fonts: &Fonts, scene: &Scene) {
    let info = ImageInfo::new((w, h), ColorType::BGRA8888, AlphaType::Premul, None);
    let Some(mut surface) = surfaces::wrap_pixels(&info, pixels, None, None) else {
        return;
    };
    let canvas = surface.canvas();
    canvas.scale((scale, scale));
    draw(canvas, fonts, scene);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::{Event, Finger, Screen};
    use sc_panel::Sensor;

    const SENSOR: Sensor = Sensor {
        x: 213.0,
        y: 694.0,
        radius: 39.0,
    };

    struct Shot {
        size: (f32, f32),
        scale: f32,
        phone: bool,
        sensor: Option<Sensor>,
        screen: Screen,
        notes: Vec<Note>,
    }

    impl Shot {
        fn desktop() -> Shot {
            Shot {
                size: (1280.0, 800.0),
                scale: 1.0,
                phone: false,
                sensor: None,
                screen: Screen::default(),
                notes: Vec::new(),
            }
        }

        fn phone() -> Shot {
            let note = |id, source: &str, title: &str, body: &str| Note {
                id,
                source: source.into(),
                title: title.into(),
                body: body.into(),
                at: 1000 - 400 * id as u64,
            };
            Shot {
                size: (427.0, 952.0),
                scale: 2.0,
                phone: true,
                sensor: Some(SENSOR),
                notes: vec![
                    note(1, "Signal", "Trijal", "The panel entry is in, have a look"),
                    note(
                        2,
                        "Calendar",
                        "Standup in ten minutes, and a title too long for its row",
                        "Room 3",
                    ),
                ],
                ..Shot::desktop()
            }
        }

        fn with(mut self, events: &[Event]) -> Shot {
            for &event in events {
                self.screen.apply(event);
            }
            self
        }

        /// Draws it, and keeps a PNG in `$SC_LOCK_SHOTS` for whoever looks.
        fn take(&self, name: &str) -> Pixels {
            let theme = Theme::default();
            let corner = if self.phone { 52.0 } else { 0.0 };
            let layout = Layout::new(
                self.size,
                self.phone,
                self.screen.pad(),
                corner,
                self.sensor,
            );
            let view = self.screen.view(self.phone, self.sensor.is_some(), "us");
            let scene = Scene {
                view: &view,
                layout: &layout,
                theme: &theme,
                clock: "09:41",
                who: "marcus on caiman",
                chip: (!self.phone).then_some("us"),
                battery: Some((62.0, self.phone)),
                notes: &self.notes,
                now: 1000,
            };
            let (w, h) = (
                (self.size.0 * self.scale) as i32,
                (self.size.1 * self.scale) as i32,
            );
            let mut pixels = vec![0u8; (w * h * 4) as usize];
            lock(&mut pixels, (w, h), self.scale, &Fonts::new(), &scene);
            if let Some(dir) = std::env::var_os("SC_LOCK_SHOTS") {
                let info = ImageInfo::new((w, h), ColorType::BGRA8888, AlphaType::Premul, None);
                let image = skia_safe::images::raster_from_data(
                    &info,
                    skia_safe::Data::new_copy(&pixels),
                    (w * 4) as usize,
                )
                .unwrap();
                let png = image
                    .encode(None, skia_safe::EncodedImageFormat::PNG, None)
                    .unwrap();
                let path = std::path::Path::new(&dir).join(format!("{name}.png"));
                std::fs::write(path, png.as_bytes()).unwrap();
            }
            Pixels {
                pixels,
                w,
                scale: self.scale,
                layout,
            }
        }
    }

    struct Pixels {
        pixels: Vec<u8>,
        w: i32,
        scale: f32,
        layout: Layout,
    }

    impl Pixels {
        /// `0xRRGGBB` at a logical point.
        fn at(&self, x: f32, y: f32) -> u32 {
            let (x, y) = ((x * self.scale) as i32, (y * self.scale) as i32);
            let i = ((y * self.w + x) * 4) as usize;
            let p = &self.pixels[i..i + 4];
            u32::from_be_bytes([0, p[2], p[1], p[0]])
        }

        /// Whether anything but the ground is drawn in `r`.
        fn inked(&self, r: Rect) -> bool {
            let ground = Theme::default().background;
            let (mut y, mut found) = (r.y, false);
            while y < r.y + r.h {
                let mut x = r.x;
                while x < r.x + r.w {
                    found |= self.at(x, y) != ground;
                    x += 0.5;
                }
                y += 0.5;
            }
            found
        }
    }

    fn around(x: f32, y: f32, r: f32) -> Rect {
        Rect {
            x: x - r,
            y: y - r,
            w: 2.0 * r,
            h: 2.0 * r,
        }
    }

    #[test]
    fn a_desktop_shows_the_clock_the_field_and_a_dot_a_character() {
        let theme = Theme::default();
        let empty = Shot::desktop().take("desktop");
        let l = &empty.layout;
        let field = l.field();
        assert_eq!(empty.at(10.0, 400.0), theme.background);
        assert_eq!(empty.at(field.x + 20.0, field.y), theme.accent);
        assert_eq!(
            empty.at(field.x + field.w - 8.0, field.y + 20.0),
            theme.surface
        );
        let clock = Rect {
            x: l.cx - 60.0,
            y: l.clock_bottom() - 60.0,
            w: 120.0,
            h: 60.0,
        };
        assert!(empty.inked(clock));
        // The battery and the layout's name, in their corners.
        assert!(empty.inked(around(l.battery().0 + 6.0, l.battery().1 + 9.0, 6.0)));
        assert!(empty.inked(around(l.chip().0 + 20.0, l.chip().1 + 10.0, 8.0)));

        let typed = Shot::desktop()
            .with(&[Event::Char('a'), Event::Char('b')])
            .take("desktop-typed");
        let dot = typed.layout.dot(1).unwrap();
        assert_eq!(typed.at(dot.center_x(), dot.center_y()), theme.foreground);
        let third = typed.layout.dot(2).unwrap();
        assert_eq!(typed.at(third.center_x(), third.center_y()), theme.surface);

        let wrong = Shot::desktop()
            .with(&[Event::Char('a'), Event::Submit, Event::Auth(false)])
            .take("desktop-wrong");
        assert_eq!(wrong.at(field.x + 20.0, field.y), theme.danger);
        let checking = Shot::desktop()
            .with(&[Event::Char('a'), Event::Submit])
            .take("desktop-checking");
        assert_eq!(checking.at(field.x + 20.0, field.y), theme.charging);
    }

    #[test]
    fn a_reading_sensor_puts_the_fingerprint_where_the_field_was() {
        let theme = Theme::default();
        let shot = Shot::desktop()
            .with(&[Event::Finger(Finger::Reading)])
            .take("desktop-finger");
        let field = shot.layout.field();
        assert_eq!(shot.at(field.x + 20.0, field.y), theme.background);
        let glyph = shot.layout.glyph(Face::Glyph);
        assert!(shot.inked(around(glyph.x, glyph.y, 24.0)));
    }

    #[test]
    fn a_phone_lists_its_notifications_and_marks_the_sensor_under_the_glass() {
        let theme = Theme::default();
        let cover = Shot::phone().take("phone-cover");
        let l = &cover.layout;
        let first = l.note(0);
        assert_eq!(
            cover.at(first.x + 3.0, first.y + first.h / 2.0),
            theme.surface
        );
        assert!(cover.inked(l.note(1)));
        assert!(!cover.inked(l.note(2)));
        // Asleep, the sensor has no mark.
        assert!(!cover.inked(around(SENSOR.x, SENSOR.y, SENSOR.radius + 2.0)));

        let reading = Shot::phone()
            .with(&[Event::Finger(Finger::Reading)])
            .take("phone-cover-finger");
        assert!(reading.inked(around(SENSOR.x, SENSOR.y, 20.0)));
        assert!(reading.inked(around(SENSOR.x + SENSOR.radius, SENSOR.y, 1.0)));
        let missed = Shot::phone()
            .with(&[
                Event::Finger(Finger::Reading),
                Event::Finger(Finger::Missed),
            ])
            .take("phone-cover-missed");
        assert!(missed.inked(around(SENSOR.x, SENSOR.y, 20.0)));
    }

    #[test]
    fn the_pad_shows_its_keys_and_the_one_under_a_finger() {
        let theme = Theme::default();
        let pad = Shot::phone()
            .with(&[
                Event::Finger(Finger::Reading),
                Event::Reveal,
                Event::Down(Some(Key::Digit(2))),
                Event::Up,
                Event::Down(Some(Key::Digit(5))),
            ])
            .take("phone-pad");
        let keys: Vec<_> = pad.layout.keys().collect();
        let corner = |r: Rect| pad.at(r.x + 6.0, r.y + 6.0);
        assert_eq!(corner(keys[0].1), theme.surface);
        assert_ne!(corner(keys[4].1), theme.surface);
        assert!(pad.inked(around(keys[4].1.center_x(), keys[4].1.center_y(), 8.0)));
        let dot = pad.layout.dot(0).unwrap();
        assert_eq!(pad.at(dot.center_x(), dot.center_y()), theme.foreground);
        // The sensor still reads under the pad, and is still marked.
        assert!(pad.inked(around(SENSOR.x, SENSOR.y, 20.0)));

        let side = Shot {
            size: (952.0, 427.0),
            sensor: None,
            ..Shot::phone()
        }
        .with(&[Event::Reveal])
        .take("phone-side-pad");
        assert_eq!(side.layout.keys().count(), 12);
        let desk = Shot::desktop().with(&[Event::Reveal]).take("desktop-pad");
        assert_eq!(desk.layout.keys().count(), 12);
    }
}
