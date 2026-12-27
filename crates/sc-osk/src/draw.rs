//! Flat dark keys, drawn with Skia straight into the shm buffer.

use skia_safe::{
    surfaces, AlphaType, Color, ColorType, Font, FontMgr, FontStyle, ImageInfo, Paint, RRect, Rect,
};

use crate::emoji::Picker;
use crate::grid::{Clip, Key, Page, Placed};
use crate::osk::{Latch, Osk, POPUP_CELL};
use sc_config::style::radius;
use sc_skia::{centred, rgba};

pub use sc_config::OskColors;

pub struct Fonts {
    text: Font,
    /// A colour emoji font; emoji show as boxes without one.
    emoji: Option<Font>,
    /// The same font for shaping: ZWJ sequences and flags are ligatures,
    /// which `draw_str` leaves as separate glyphs. Built on the first emoji
    /// drawn: `to_font_bytes` copies the whole colour font, tens of megabytes
    /// a keyboard that never opens the picker shouldn't hold.
    shaper: Option<rustybuzz::Face<'static>>,
    shaper_built: bool,
}

impl Fonts {
    fn build_shaper(&mut self) {
        if std::mem::replace(&mut self.shaper_built, true) {
            return;
        }
        self.shaper = self.emoji.as_ref().and_then(|f| {
            let (data, index) = f.typeface().to_font_bytes()?;
            // Read once for the process; the face borrows it.
            let data: &'static [u8] = Box::leak(data.into_boxed_slice());
            rustybuzz::Face::from_slice(data, index)
        });
    }
}

pub fn fonts() -> Fonts {
    let mgr = FontMgr::default();
    let typeface = sc_fonts::typeface(sc_fonts::INTER, "sans-serif").expect("a font");
    let mut text = Font::from_typeface(typeface, 16.0);
    text.set_subpixel(true);
    // By name first: skia's bundled fontconfig rejects newer configs' `emoji`
    // alias, and matching by character then finds DejaVu's few mono emoji.
    let emoji = ["Noto Color Emoji", "Twemoji", "emoji"]
        .iter()
        .find_map(|f| mgr.match_family_style(f, FontStyle::normal()))
        .or_else(|| mgr.match_family_style_character("", FontStyle::normal(), &[], '😀' as i32))
        .map(|t| Font::from_typeface(t, 16.0));
    Fonts {
        text,
        emoji,
        shaper: None,
        shaper_built: false,
    }
}

/// `text` shaped as one cluster, centred on `center`.
fn draw_shaped(
    canvas: &skia_safe::Canvas,
    text: &str,
    center: (f32, f32),
    font: &Font,
    face: &rustybuzz::Face,
    paint: &Paint,
) {
    let mut buffer = rustybuzz::UnicodeBuffer::new();
    buffer.push_str(text);
    let shaped = rustybuzz::shape(face, &[], buffer);
    let scale = font.size() / face.units_per_em() as f32;
    let (mut x, mut glyphs, mut positions) = (0.0, Vec::new(), Vec::new());
    for (info, p) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
        glyphs.push(info.glyph_id as u16);
        positions.push(skia_safe::Point::new(
            x + p.x_offset as f32 * scale,
            -p.y_offset as f32 * scale,
        ));
        x += p.x_advance as f32 * scale;
    }
    let cap = font.metrics().1.cap_height;
    canvas.draw_glyphs_at(
        &glyphs,
        positions.as_slice(),
        (center.0 - x / 2.0, center.1 + cap / 2.0),
        font,
        paint,
    );
}

/// `s` with its middle on `centre`, cut with an ellipsis to `max` wide.
fn word(
    canvas: &skia_safe::Canvas,
    s: &str,
    centre: (f32, f32),
    font: &Font,
    paint: &Paint,
    max: f32,
) {
    let (parts, width) = sc_fonts::fitted(font, s, max);
    let mut x = centre.0 - width / 2.0;
    let baseline = centre.1 + font.metrics().1.cap_height / 2.0;
    for (part, font) in &parts {
        canvas.draw_str(part, (x, baseline), font, paint);
        x += font.measure_str(part, None).0;
    }
}

/// `pixels`: ARGB8888 (little-endian BGRA), `w`×`h` buffer px at `scale`.
/// The keys start `x` logical px in.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    pixels: &mut [u8],
    w: i32,
    h: i32,
    scale: f32,
    x: f32,
    grid: &[Placed],
    osk: &Osk,
    picker: Option<&Picker>,
    strip: &[(String, sc_layout::Rect)],
    fonts: &mut Fonts,
    colors: &OskColors,
) {
    let (bg, char_key, function, pressed_fill, latched, ink, ink_on_latched, selected) = (
        rgba(colors.bg, 1.0),
        rgba(colors.key, 1.0),
        rgba(colors.function_key, 1.0),
        rgba(colors.pressed, 1.0),
        rgba(colors.latched, 1.0),
        rgba(colors.ink, 1.0),
        rgba(colors.ink_on_latched, 1.0),
        rgba(colors.selected, 1.0),
    );
    let info = ImageInfo::new((w, h), ColorType::BGRA8888, AlphaType::Premul, None);
    let Some(mut surface) = surfaces::wrap_pixels(&info, pixels, None, None) else {
        return;
    };
    let canvas = surface.canvas();
    canvas.clear(bg);
    canvas.scale((scale, scale));
    canvas.translate((x, 0.0));

    let pressed: Vec<Key> = osk.pressed().collect();
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    // The strip sits where the bar keys are, so they are not drawn under it.
    let bar_h = strip.first().map_or(0.0, |(_, r)| r.y + r.h);
    for p in grid.iter().filter(|p| p.rect.y >= bar_h) {
        let latch = match p.key {
            Key::Shift => osk.shift,
            Key::Mod(m) => osk.mod_latch(m),
            _ => Latch::Off,
        };
        let fill = if pressed.contains(&p.key) {
            pressed_fill
        } else if latch.on() {
            latched
        } else if matches!(p.key, Key::Char { .. } | Key::Text(_))
            || p.key == Key::Plain(crate::grid::code::SPACE)
        {
            char_key
        } else {
            function
        };
        let r = Rect::from_xywh(
            p.rect.x + 3.0,
            p.rect.y + 4.0,
            p.rect.w - 6.0,
            p.rect.h - 8.0,
        );
        let is_emoji = matches!(p.key, Key::Category(_));
        // Categories sit on the background, as on iOS, unless current.
        let current = picker.map(|pk| pk.current());
        let shown = match p.key {
            Key::Category(i) => current == Some(i as usize) || fill == pressed_fill,
            _ => true,
        };
        if shown {
            paint.set_color(fill);
            canvas.draw_rrect(RRect::new_rect_xy(r, radius::KEY, radius::KEY), &paint);
        }

        if icon(canvas, p.key, r, fill, ink) {
            continue;
        }
        let font = match (&mut fonts.emoji, is_emoji) {
            (Some(emoji), true) => emoji,
            _ => &mut fonts.text,
        };
        let single = is_emoji || p.label.chars().count() == 1;
        font.set_size(r.height() * if single { 0.5 } else { 0.32 });
        paint.set_color(if latch.on() { ink_on_latched } else { ink });
        // A variation selector (❤️) measures as width but draws nothing.
        let label = p.label.trim_end_matches('\u{fe0f}');
        let centre = (r.center_x(), r.center_y());
        if single {
            centred(canvas, label, centre, font, &paint);
        } else {
            let max = r.width() - 2.0 * radius::KEY;
            word(canvas, label, centre, font, &paint, max);
        }
        if latch == Latch::Locked {
            let bar = Rect::from_xywh(r.center_x() - 6.0, r.bottom() - 6.0, 12.0, 2.0);
            canvas.draw_rect(bar, &paint);
        }
    }

    for (i, (word, r)) in strip.iter().enumerate() {
        let r = sc_skia::skia(*r);
        if i > 0 {
            // Hairline separators, as iOS has.
            paint.set_color(function);
            canvas.draw_rect(
                Rect::from_xywh(r.left(), r.top() + r.height() * 0.2, 1.0, r.height() * 0.6),
                &paint,
            );
        }
        fonts.text.set_size(r.height() * 0.42);
        paint.set_color(ink);
        let centre = (r.center_x(), r.center_y());
        centred(canvas, word, centre, &fonts.text, &paint);
    }

    if picker.is_some() {
        fonts.build_shaper();
    }
    if let (Some(picker), Some(emoji)) = (picker, &mut fonts.emoji) {
        let a = picker.area();
        canvas.save();
        canvas.clip_rect(sc_skia::skia(a), None, true);
        for (cell, e) in picker.visible() {
            emoji.set_size(cell.h * 0.62);
            if let Some(face) = &fonts.shaper {
                let center = (cell.center_x(), cell.center_y());
                draw_shaped(canvas, e, center, emoji, face, &paint);
                continue;
            }
            let e = e.trim_end_matches('\u{fe0f}');
            centred(canvas, e, (cell.center_x(), cell.center_y()), emoji, &paint);
        }
        canvas.restore();
    }

    let Some(popup) = &osk.popup else { return };
    let Some(key) = grid.iter().find(|p| p.key == popup.key) else {
        return;
    };
    let h = key.rect.h - 8.0;
    let y = (key.rect.y - h - 4.0).max(0.0);
    let panel = Rect::from_xywh(popup.x0, y, popup.options.len() as f32 * POPUP_CELL, h);
    // Key-coloured like the keys under it; a shadow lifts it off them.
    paint.set_color(Color::from_argb(140, 0, 0, 0));
    canvas.draw_rrect(
        RRect::new_rect_xy(panel.with_offset((0.0, 2.0)), radius::PANEL, radius::PANEL),
        &paint,
    );
    paint.set_color(char_key);
    canvas.draw_rrect(
        RRect::new_rect_xy(panel, radius::PANEL, radius::PANEL),
        &paint,
    );
    let font = &mut fonts.text;
    font.set_size(h * 0.5);
    for (i, option) in popup.options.iter().enumerate() {
        let cell = Rect::from_xywh(popup.x0 + i as f32 * POPUP_CELL, y, POPUP_CELL, h);
        if i == popup.selected {
            paint.set_color(selected);
            canvas.draw_rrect(
                RRect::new_rect_xy(cell.with_inset((2.0, 2.0)), radius::KEY, radius::KEY),
                &paint,
            );
        }
        paint.set_color(ink);
        centred(
            canvas,
            option,
            (cell.center_x(), cell.center_y()),
            font,
            &paint,
        );
    }
}

/// Draws `key` as an icon, if it has one: narrower than the words.
fn icon(canvas: &skia_safe::Canvas, key: Key, r: Rect, fill: Color, ink: Color) -> bool {
    let s = r.width().min(r.height()) * 0.5;
    let (cx, cy) = (r.center_x(), r.center_y());
    let mut stroke = sc_skia::stroke(ink, (s * 0.09).max(1.2));
    stroke.set_stroke_cap(skia_safe::paint::Cap::Round);
    match key {
        // A plain smiley: the colour one shouts among grey keys.
        Key::Page(Page::Emoji) => {
            canvas.draw_circle((cx, cy), s * 0.45, &stroke);
            let mut dot = stroke.clone();
            dot.set_style(skia_safe::paint::Style::Fill);
            for side in [-1.0, 1.0] {
                canvas.draw_circle((cx + side * s * 0.16, cy - s * 0.1), s * 0.06, &dot);
            }
            let smile = Rect::from_xywh(cx - s * 0.24, cy - s * 0.12, s * 0.48, s * 0.4);
            canvas.draw_arc(smile, 20.0, 140.0, false, &stroke);
        }
        // A move cross: one arrow per direction the swipe steps.
        Key::Cursor => {
            let a = s * 0.5;
            let head = s * 0.16;
            canvas.draw_line((cx - a, cy), (cx + a, cy), &stroke);
            canvas.draw_line((cx, cy - a), (cx, cy + a), &stroke);
            for (dx, dy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                let tip = (cx + dx * a, cy + dy * a);
                let back = (tip.0 - dx * head, tip.1 - dy * head);
                canvas.draw_line(tip, (back.0 - dy * head, back.1 - dx * head), &stroke);
                canvas.draw_line(tip, (back.0 + dy * head, back.1 + dx * head), &stroke);
            }
        }
        // A globe: equator, one meridian, as the lang key everywhere else.
        Key::NextLayout => {
            let rr = s * 0.45;
            canvas.draw_circle((cx, cy), rr, &stroke);
            canvas.draw_line((cx - rr, cy), (cx + rr, cy), &stroke);
            canvas.draw_oval(
                Rect::from_xywh(cx - rr * 0.5, cy - rr, rr, rr * 2.0),
                &stroke,
            );
        }
        Key::Clip(Clip::Cut) => {
            for side in [-1.0, 1.0] {
                let ring = (cx + side * s * 0.24, cy + s * 0.3);
                canvas.draw_circle(ring, s * 0.15, &stroke);
                canvas.draw_line(
                    (ring.0 - side * s * 0.08, ring.1 - s * 0.13),
                    (cx - side * s * 0.26, cy - s * 0.48),
                    &stroke,
                );
            }
        }
        Key::Clip(Clip::Copy) => {
            let back = Rect::from_xywh(cx - s * 0.42, cy - s * 0.48, s * 0.6, s * 0.72);
            let front = back.with_offset((s * 0.24, s * 0.24));
            canvas.draw_rrect(RRect::new_rect_xy(back, s * 0.1, s * 0.1), &stroke);
            let cover = sc_skia::fill(fill);
            canvas.draw_rrect(RRect::new_rect_xy(front, s * 0.1, s * 0.1), &cover);
            canvas.draw_rrect(RRect::new_rect_xy(front, s * 0.1, s * 0.1), &stroke);
        }
        Key::Clip(Clip::Paste) => {
            let board = Rect::from_xywh(cx - s * 0.36, cy - s * 0.4, s * 0.72, s * 0.9);
            canvas.draw_rrect(RRect::new_rect_xy(board, s * 0.1, s * 0.1), &stroke);
            let tab = sc_skia::fill(ink);
            let clip = Rect::from_xywh(cx - s * 0.2, cy - s * 0.52, s * 0.4, s * 0.2);
            canvas.draw_rrect(RRect::new_rect_xy(clip, s * 0.06, s * 0.06), &tab);
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::{self, code, Bar, Labels};

    const SIZE: (i32, i32) = (400, 260);

    fn keys(layout_name: &str) -> Vec<Placed> {
        let labels = Labels {
            key: &|_, _| None,
            find: &|_| None,
            layout_name,
            layouts: 2,
        };
        let (w, h) = (SIZE.0 as f32, SIZE.1 as f32);
        grid::layout(Page::Letters, Bar::Default, false, w, h, &labels)
    }

    fn drawn(grid: &[Placed]) -> Vec<u8> {
        let mut pixels = vec![0; (SIZE.0 * SIZE.1 * 4) as usize];
        let (osk, colors) = (Osk::default(), OskColors::default());
        let fonts = &mut fonts();
        draw(
            &mut pixels,
            SIZE.0,
            SIZE.1,
            1.0,
            0.0,
            grid,
            &osk,
            None,
            &[],
            fonts,
            &colors,
        );
        pixels
    }

    #[test]
    fn a_layout_name_wider_than_the_space_bar_is_cut_to_stay_on_it() {
        let named = keys("English (US, intl., with AltGr dead keys)");
        let (long, bare) = (drawn(&named), drawn(&keys("")));
        let space = named
            .iter()
            .find(|p| p.key == Key::Plain(code::SPACE))
            .unwrap()
            .rect;
        let differ = |x: i32, y: i32| {
            let at = ((y * SIZE.0 + x) * 4) as usize;
            long[at..at + 4] != bare[at..at + 4]
        };
        let inked: Vec<(i32, i32)> = (0..SIZE.1)
            .flat_map(|y| (0..SIZE.0).map(move |x| (x, y)))
            .filter(|&(x, y)| differ(x, y))
            .collect();
        assert!(!inked.is_empty(), "the name is drawn");
        let (left, right) = (space.x + 3.0, space.x + space.w - 3.0);
        for (x, y) in inked {
            assert!(left <= x as f32 && (x as f32) < right, "ink at {x},{y}");
        }
    }
}
