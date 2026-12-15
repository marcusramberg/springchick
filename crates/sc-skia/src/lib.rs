//! What every crate that draws with Skia wants of it: the paints and the
//! conversion from the layout's rects. Faces and glyph runs are `sc-fonts`'.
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
