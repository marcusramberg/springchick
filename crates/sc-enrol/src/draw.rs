//! The app in Skia: the lock screen's look, on the theme's ground.

use sc_config::style::wash;
use sc_config::Theme;
use sc_fingerprint::mark;
use sc_layout::Rect;
use sc_skia::{fill, rgba, skia, stroke};
use skia_safe::{paint, Canvas, Color, Font, Typeface};

use crate::layout::{Layout, RADIUS, TEXT_LINE, TEXT_SIZE, TITLE_SIZE};
use crate::screen::{Tone, View};

/// The ring's stroke where it tells something: lit, filling, turning.
const RING: f32 = 3.0;
/// The part of the ring that turns while something is awaited, in degrees,
/// and the turns it makes in a second.
const SWEEP: f32 = 70.0;
const TURNS: f32 = 0.6;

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
    /// What a press is on, to show it held.
    pub held: Option<Rect>,
    /// Seconds, for what turns.
    pub time: f32,
}

fn ink(theme: &Theme, tone: Tone) -> Color {
    let rgb = match tone {
        Tone::Dim => theme.muted,
        Tone::Plain => theme.foreground,
        Tone::Accent => theme.accent,
        Tone::Negative => theme.danger,
    };
    rgba(rgb, 1.0)
}

/// `s` from `x` (`centre`: around it), its middle at `y`, cut to fit `max`.
fn line(
    canvas: &Canvas,
    font: &Font,
    s: &str,
    (x, y): (f32, f32),
    centre: bool,
    ink: Color,
    max: f32,
) {
    let (parts, width) = sc_fonts::fitted(font, s, max);
    let mut at = if centre { x - width / 2.0 } else { x };
    let baseline = y + font.metrics().1.cap_height / 2.0;
    let paint = fill(ink);
    for (part, font) in &parts {
        canvas.draw_str(part, (at, baseline), font, &paint);
        at += font.measure_str(part, None).0;
    }
}

/// A button: resting glass, with its label in the middle.
fn button(canvas: &Canvas, font: &Font, scene: &Scene, at: Rect, label: &str, tone: Tone) {
    let theme = scene.theme;
    let alpha = if scene.held == Some(at) {
        wash::HELD
    } else {
        wash::FILL
    };
    let glass = fill(rgba(theme.foreground, alpha));
    canvas.draw_round_rect(skia(at), RADIUS, RADIUS, &glass);
    let middle = (at.center_x(), at.center_y());
    line(canvas, font, label, middle, true, ink(theme, tone), at.w);
}

fn sensor(canvas: &Canvas, scene: &Scene) {
    let (view, theme) = (scene.view, scene.theme);
    let mark = scene.layout.mark();
    let (ring, width) = if view.lit {
        (rgba(theme.foreground, 1.0), RING)
    } else {
        (rgba(theme.dim, 1.0), 1.0)
    };
    mark::draw(canvas, mark, ink(theme, view.mark), ring, width);
    let Some(radius) = mark.ring else {
        return;
    };
    let oval = skia_safe::Rect::from_ltrb(
        mark.x - radius,
        mark.y - radius,
        mark.x + radius,
        mark.y + radius,
    );
    let mut arc = stroke(rgba(theme.accent, 1.0), RING);
    arc.set_stroke_cap(paint::Cap::Round);
    if view.progress > 0.0 {
        // From twelve o'clock.
        canvas.draw_arc(oval, -90.0, 360.0 * view.progress, false, &arc);
    }
    if view.busy {
        arc.set_color(rgba(theme.muted, 1.0));
        let from = (scene.time * TURNS).fract() * 360.0;
        canvas.draw_arc(oval, from, SWEEP, false, &arc);
    }
}

/// Onto a canvas of the window's pixels, `scale` of them to a logical px.
pub fn draw(canvas: &Canvas, fonts: &Fonts, scene: &Scene, scale: f32) {
    let (view, l, theme) = (scene.view, scene.layout, scene.theme);
    canvas.clear(rgba(theme.background, 1.0));
    canvas.save();
    canvas.scale((scale, scale));
    let text = Fonts::sized(&fonts.regular, TEXT_SIZE);
    let title = Fonts::sized(&fonts.light, TITLE_SIZE);
    let plain = ink(theme, Tone::Plain);

    line(
        canvas,
        &title,
        &view.title,
        l.title(),
        false,
        plain,
        l.title_w(),
    );
    if let Some(label) = view.button {
        button(canvas, &text, scene, l.button(), label, Tone::Plain);
    }
    let rule = fill(rgba(theme.foreground, wash::HAIRLINE));
    for (i, row) in view.rows.iter().enumerate() {
        let (Some(at), Some(remove)) = (l.row(i), l.remove(i)) else {
            break;
        };
        let name = (at.x, at.center_y());
        line(
            canvas,
            &text,
            &row.label,
            name,
            false,
            plain,
            at.w - remove.w,
        );
        let end = (remove.x + remove.w, remove.center_y());
        let width = text.measure_str(row.remove, None).0;
        let from = (end.0 - width, end.1);
        line(
            canvas,
            &text,
            row.remove,
            from,
            false,
            ink(theme, row.tone),
            remove.w,
        );
        canvas.draw_rect(
            skia_safe::Rect::from_xywh(at.x, at.y + at.h - 1.0, at.w, 1.0),
            &rule,
        );
    }
    if view.add {
        let at = l.add(view.rows.len());
        button(canvas, &text, scene, at, "Add a finger", Tone::Plain);
    }
    let (x, top) = l.hints();
    for (i, (hint, tone)) in view.hints.iter().enumerate() {
        let middle = (x, top + (i as f32 + 0.5) * TEXT_LINE);
        line(
            canvas,
            &text,
            hint,
            middle,
            true,
            ink(theme, *tone),
            l.hints_w(),
        );
    }
    sensor(canvas, scene);
    canvas.restore();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::tests::{caiman, home, PHONE};
    use crate::screen::{Event, Screen, Target};
    use sc_fingerprint::enrol::Event as Reader;
    use skia_safe::{surfaces, AlphaType, ColorType, ImageInfo};

    const SCALE: f32 = 3.0;

    struct Pixels {
        pixels: Vec<u8>,
        w: i32,
        layout: Layout,
    }

    /// `view` on the phone; kept as `name` where `$SC_ENROL_SHOTS` says.
    fn shot(name: &str, view: &View, time: f32) -> Pixels {
        let layout = Layout::new(PHONE, Some(&caiman()));
        let (w, h) = ((PHONE.0 * SCALE) as i32, (PHONE.1 * SCALE) as i32);
        let info = ImageInfo::new((w, h), ColorType::BGRA8888, AlphaType::Premul, None);
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        {
            let mut surface =
                surfaces::wrap_pixels(&info, &mut pixels, (w * 4) as usize, None).unwrap();
            let scene = Scene {
                view,
                layout: &layout,
                theme: &Theme::default(),
                held: None,
                time,
            };
            draw(surface.canvas(), &Fonts::new(), &scene, SCALE);
        }
        if let Some(dir) = std::env::var_os("SC_ENROL_SHOTS") {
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
        Pixels { pixels, w, layout }
    }

    impl Pixels {
        /// `0xRRGGBB` at a logical point.
        fn at(&self, x: f32, y: f32) -> u32 {
            let (x, y) = ((x * SCALE) as i32, (y * SCALE) as i32);
            let i = ((y * self.w + x) * 4) as usize;
            let p = &self.pixels[i..i + 4];
            u32::from_be_bytes([0, p[2], p[1], p[0]])
        }

        /// How many of `r`'s points are not the ground.
        fn ink(&self, r: Rect) -> usize {
            let ground = Theme::default().background;
            let (mut y, mut found) = (r.y, 0);
            while y < r.y + r.h {
                let mut x = r.x;
                while x < r.x + r.w {
                    found += (self.at(x, y) != ground) as usize;
                    x += 0.5;
                }
                y += 0.5;
            }
            found
        }

        fn ring(&self) -> Rect {
            let mark = self.layout.mark();
            let r = mark.ring.unwrap() + 2.0;
            Rect {
                x: mark.x - r,
                y: mark.y - r,
                w: 2.0 * r,
                h: 2.0 * r,
            }
        }
    }

    /// The first finger, with what the sensor said so far.
    fn enrolling(said: &[Reader]) -> Screen {
        let mut screen = Screen::new();
        screen.apply(Event::Sensor(Reader::Fingers(Ok(Vec::new()))));
        screen.apply(Event::Tap(Target::Add));
        for event in said {
            screen.apply(Event::Sensor(event.clone()));
        }
        screen
    }

    #[test]
    fn home_shows_the_fingers_the_add_button_and_the_sensor() {
        let view = home(2);
        let shot = shot("home", &view, 0.0);
        let l = &shot.layout;
        for part in [l.row(0), l.row(1), l.remove(1), Some(l.add(2))] {
            assert!(shot.ink(part.unwrap()) > 0);
        }
        assert!(shot.ink(shot.ring()) > 0);
        // No third finger, and no button in the header.
        assert_eq!(shot.ink(l.button()), 0);
        let under = l.add(2);
        let free = Rect {
            y: under.y + under.h + 4.0,
            h: 40.0,
            ..under
        };
        assert_eq!(shot.ink(free), 0);
    }

    #[test]
    fn the_first_run_says_that_no_finger_is_enrolled() {
        let shot = shot("empty", &home(0), 0.0);
        let l = &shot.layout;
        let (_, top) = l.hints();
        let hint = Rect {
            x: 0.0,
            y: top,
            w: PHONE.0,
            h: TEXT_LINE,
        };
        assert!(shot.ink(hint) > 0);
        assert!(shot.ink(l.add(0)) > 0);
    }

    #[test]
    fn the_ring_turns_while_the_sensor_gets_ready() {
        let screen = enrolling(&[Reader::Started(12)]);
        let view = screen.view(true);
        let (early, late) = (
            shot("preparing", &view, 0.0),
            shot("preparing-later", &view, 0.4),
        );
        assert!(early.ink(early.layout.button()) > 0);
        assert_ne!(early.pixels, late.pixels);
        // Still, once a finger is asked for.
        let view = enrolling(&[Reader::Started(12), Reader::Ready]).view(true);
        assert_eq!(
            shot("press", &view, 0.0).pixels,
            shot("press", &view, 0.4).pixels
        );
    }

    #[test]
    fn the_ring_fills_with_the_reads() {
        let said = |reads: usize| {
            let mut said = vec![Reader::Started(12), Reader::Ready];
            said.extend(std::iter::repeat_n(Reader::Stage, reads));
            enrolling(&said).view(true)
        };
        let accent = |name: &str, reads: usize| {
            let shot = shot(name, &said(reads), 0.0);
            let ring = shot.ring();
            let (mut y, mut found) = (ring.y, 0);
            while y < ring.y + ring.h {
                let mut x = ring.x;
                while x < ring.x + ring.w {
                    found += (shot.at(x, y) == Theme::default().accent) as usize;
                    x += 0.5;
                }
                y += 0.5;
            }
            found
        };
        let (none, some, most) = (
            accent("read-0", 0),
            accent("read-4", 4),
            accent("read-11", 11),
        );
        assert!(none < some && some < most, "{none} {some} {most}");
    }

    #[test]
    fn a_finger_on_the_sensor_lights_the_ring() {
        let mut screen = enrolling(&[Reader::Started(12), Reader::Ready]);
        let off = shot("press", &screen.view(true), 0.0);
        screen.apply(Event::Touch(true));
        let on = shot("touching", &screen.view(true), 0.0);
        assert!(on.ink(on.ring()) > off.ink(off.ring()));
    }

    #[test]
    fn the_ends_have_a_way_back() {
        use sc_fingerprint::enrol::{Failure, Retry};
        for (name, said) in [
            ("unclear", Reader::Retry(Retry::OffCentre)),
            ("done", Reader::Done),
            ("failed", Reader::Failed(Failure::Full)),
        ] {
            let view = enrolling(&[Reader::Started(12), Reader::Ready, said]).view(true);
            let shot = shot(name, &view, 0.0);
            assert!(shot.ink(shot.layout.button()) > 0, "{name}");
        }
    }
}
