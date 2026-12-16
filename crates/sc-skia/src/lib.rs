//! What every crate that draws with Skia wants of it: the paints, a colour
//! at an alpha, the conversion from the layout's rects and a centred label.
//! Faces and glyph runs are `sc-fonts`'.
#![forbid(unsafe_code)]

use skia_safe::{paint, Canvas, Color, Font, Paint, Rect};

/// An anti-aliased fill.
pub fn fill(color: Color) -> Paint {
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(color);
    paint
}

/// An anti-aliased stroke, `width` wide.
pub fn stroke(color: Color, width: f32) -> Paint {
    let mut paint = fill(color);
    paint.set_style(paint::Style::Stroke);
    paint.set_stroke_width(width);
    paint
}

/// `rgb` (`0xRRGGBB`) at `alpha`, 0 to 1, rounded to the nearest of its 255 steps.
pub fn rgba(rgb: u32, alpha: f32) -> Color {
    let alpha = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    Color::from((alpha << 24) | (rgb & 0x00ff_ffff))
}

/// `r` as Skia has rects.
pub fn skia(r: sc_layout::Rect) -> Rect {
    Rect::from_xywh(r.x, r.y, r.w, r.h)
}

/// `s` with its middle on `centre`: by its width across, by the font's cap height down.
pub fn centred(canvas: &Canvas, s: &str, centre: (f32, f32), font: &Font, paint: &Paint) {
    let width = font.measure_str(s, Some(paint)).0;
    let cap = font.metrics().1.cap_height;
    canvas.draw_str(
        s,
        (centre.0 - width / 2.0, centre.1 + cap / 2.0),
        font,
        paint,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_is_anti_aliased_and_filled() {
        let paint = fill(Color::RED);
        assert!(paint.is_anti_alias());
        assert_eq!(paint.style(), paint::Style::Fill);
        assert_eq!(paint.color(), Color::RED);
    }

    #[test]
    fn stroke_is_a_fill_but_for_its_style_and_width() {
        let paint = stroke(Color::RED, 1.5);
        assert!(paint.is_anti_alias());
        assert_eq!(paint.style(), paint::Style::Stroke);
        assert_eq!(paint.stroke_width(), 1.5);
        assert_eq!(paint.color(), Color::RED);
    }

    #[test]
    fn rgba_keeps_the_channels_and_rounds_the_alpha() {
        assert_eq!(
            rgba(0x345678, 1.0),
            Color::from_argb(0xff, 0x34, 0x56, 0x78)
        );
        assert_eq!(rgba(0x345678, 0.0).a(), 0);
        // 127.5 and 45.9: truncated, they would be 127 and 45.
        assert_eq!(rgba(0, 0.5).a(), 128);
        assert_eq!(rgba(0, 0.18).a(), 46);
        assert_eq!(rgba(0, 0.35).a(), 89);
    }

    #[test]
    fn rgba_clamps_the_alpha_and_drops_bits_over_the_colour() {
        assert_eq!(rgba(0xffffff, 2.0).a(), 255);
        assert_eq!(rgba(0xffffff, -1.0).a(), 0);
        assert_eq!(rgba(0xffffff, f32::NAN).a(), 0);
        assert_eq!(rgba(0xff00_0000, 0.0), Color::from(0));
    }

    #[test]
    fn a_centred_capital_has_its_middle_on_the_point() {
        let face = sc_fonts::typeface(sc_fonts::INTER, "sans-serif").unwrap();
        let mut surface = skia_safe::surfaces::raster_n32_premul((64, 64)).unwrap();
        let font = Font::from_typeface(face, 32.0);
        centred(
            surface.canvas(),
            "H",
            (32.0, 32.0),
            &font,
            &fill(Color::WHITE),
        );
        let pixels = surface.peek_pixels().unwrap();
        let inked = |x: i32, y: i32| pixels.get_color((x, y)).a() > 127;
        let across: Vec<i32> = (0..64).filter(|&x| (0..64).any(|y| inked(x, y))).collect();
        let down: Vec<i32> = (0..64).filter(|&y| (0..64).any(|x| inked(x, y))).collect();
        let middle = |inked: &[i32]| (inked[0] + inked[inked.len() - 1] + 1) as f32 / 2.0;
        assert!((middle(&across) - 32.0).abs() <= 1.0, "{across:?}");
        assert!((middle(&down) - 32.0).abs() <= 1.0, "{down:?}");
    }

    #[test]
    fn rect_keeps_its_corner_and_size() {
        let r = skia(sc_layout::Rect {
            x: 1.0,
            y: 2.0,
            w: 30.0,
            h: 40.0,
        });
        assert_eq!((r.left, r.top, r.right, r.bottom), (1.0, 2.0, 31.0, 42.0));
    }
}
