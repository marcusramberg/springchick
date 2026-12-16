//! What every crate that draws with Skia wants of it: the paints, a colour
//! at an alpha and the conversion from the layout's rects. Faces and glyph runs are `sc-fonts`'.
#![forbid(unsafe_code)]

use skia_safe::{paint, Color, Paint, Rect};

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
