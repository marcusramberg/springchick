//! The band over a web block's window: back and forward, then the page's
//! title. Sizes are logical px; `scale` makes them physical.

use sc_config::style::radius;
use sc_config::Theme;
use sc_skia::{fill, rgba, skia, stroke};
use sc_web::band::{self, Button};
use skia_safe::{Canvas, ClipOp, Font, Point, RRect, Rect};

use crate::omnibar_draw::text;
use crate::web::BandView;

/// Half a chevron's height, and how far its point reaches.
const CHEVRON: (f32, f32) = (5.0, 3.0);

pub(crate) fn draw(canvas: &Canvas, band: &BandView, font: &Font, theme: Theme, scale: f32) {
    let r = skia(band.rect);
    let corner = radius::WINDOW * scale;
    // The window under it has round corners of its own: the ground runs on
    // behind them, so the two read as one block.
    canvas.save();
    let window = Rect::from_xywh(r.left, r.bottom, r.width(), corner * 4.0);
    canvas.clip_rrect(
        RRect::new_rect_xy(window, corner, corner),
        ClipOp::Difference,
        true,
    );
    let ground = Rect::from_ltrb(r.left, r.top, r.right, r.bottom + corner);
    let (round, square) = (Point::new(corner, corner), Point::new(0.0, 0.0));
    canvas.draw_rrect(
        RRect::new_rect_radii(ground, &[round, round, square, square]),
        &fill(rgba(theme.surface, 1.0)),
    );
    canvas.restore();
    let rule = Rect::from_xywh(r.left, r.bottom - scale, r.width(), scale);
    canvas.draw_rect(rule, &fill(rgba(theme.dim, 0.5)));

    let Some(layout) = band::layout(band.rect, scale) else {
        return;
    };
    let ink = if band.focused {
        theme.foreground
    } else {
        theme.muted
    };
    for (button, toward) in [(Button::Back, -1.0), (Button::Forward, 1.0)] {
        let at = layout.button(button);
        let (cx, cy) = (at.center_x(), at.center_y());
        let (half, reach) = (CHEVRON.0 * scale, CHEVRON.1 * scale * toward);
        let mut paint = stroke(rgba(ink, 1.0), 1.5 * scale);
        paint.set_stroke_cap(skia_safe::PaintCap::Round);
        canvas.draw_line((cx - reach, cy - half), (cx + reach, cy), &paint);
        canvas.draw_line((cx + reach, cy), (cx - reach, cy + half), &paint);
    }

    let title = skia(layout.title);
    canvas.save();
    canvas.clip_rect(title, None, Some(true));
    let title_ink = if band.focused {
        theme.accent
    } else {
        theme.muted
    };
    text(
        canvas,
        font,
        &band.title,
        title.left,
        r.top,
        r.height(),
        title_ink,
    );
    canvas.restore();
}
