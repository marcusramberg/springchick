//! What a Rex session draws over its workspace: the band across each remote
//! block, the dimmed last screen and the notice of a machine that is not
//! answering, and the toasts. Sizes are logical px; `scale` makes them
//! physical.

use sc_config::style::{radius, wash};
use sc_config::Theme;
use skia_safe::{paint::Style, Canvas, ClipOp, Font, Paint, RRect, Rect};

use crate::columns::tone_colour;
use crate::omnibar_draw::{measure, text};
use crate::rex::{Band, Notice, RexView};
use crate::skia_gl::argb;

const LINE: f32 = 20.0;
/// From a band's or a notice's edge to its text.
const PAD: f32 = 14.0;
/// The machine's square in a band, as its dot on the rail.
const SQUARE: f32 = sc_config::style::rail::DOT;
/// Narrower than this, a band is a column still opening: no room to read.
const BAND_MIN: f32 = 120.0;
/// Under the blocks' bands.
const PILL_TOP: f32 = crate::rex::BAND + 16.0;
const CARD: f32 = 420.0;
const TOAST_FOOT: f32 = 20.0;

pub(crate) fn draw(canvas: &Canvas, view: &RexView, font: &Font, theme: Theme, scale: f32) {
    let corner = radius::WINDOW * scale;
    for r in &view.stale {
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(argb((wash::STALE * 255.0) as u8, theme.background));
        canvas.draw_rrect(RRect::new_rect_xy(skia(*r), corner, corner), &paint);
    }
    for band in &view.bands {
        draw_band(canvas, band, font, theme, scale);
    }
    let centre = view.area.x + view.area.w / 2.0;
    match &view.notice {
        Some(Notice::Reconnecting { host, secs }) => {
            let parts = [
                (format!("reconnecting to {host}"), theme.warning),
                (format!(" · {secs}s · keys aren't sent"), theme.muted),
            ];
            let top = view.area.y + PILL_TOP * scale;
            pill(
                canvas,
                font,
                &parts,
                centre,
                top,
                radius::WINDOW,
                theme,
                scale,
            );
        }
        Some(Notice::Offline { host, since }) => {
            let middle = view.area.y + view.area.h / 2.0;
            card(canvas, font, host, since, (centre, middle), theme, scale);
        }
        None => {}
    }
    if let Some(toast) = &view.toast {
        let parts = [(toast.clone(), theme.muted)];
        let top = view.area.y + view.area.h - (TOAST_FOOT + LINE + 12.0) * scale;
        pill(canvas, font, &parts, centre, top, radius::KEY, theme, scale);
    }
}

fn skia(r: sc_layout::Rect) -> Rect {
    Rect::from_xywh(r.x, r.y, r.w, r.h)
}

fn solid(rgb: u32, alpha: f32) -> Paint {
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(argb((alpha * 255.0).round() as u8, rgb));
    paint
}

fn outline(canvas: &Canvas, r: Rect, corner: f32, theme: Theme, scale: f32) {
    let mut paint = solid(theme.foreground, wash::HAIRLINE);
    paint.set_style(Style::Stroke);
    paint.set_stroke_width(scale);
    let r = r.with_inset((scale / 2.0, scale / 2.0));
    canvas.draw_rrect(RRect::new_rect_xy(r, corner, corner), &paint);
}

/// The machine's square and name, the block's title, and at the right end
/// how the link is.
fn draw_band(canvas: &Canvas, band: &Band, font: &Font, theme: Theme, scale: f32) {
    let s = |v: f32| v * scale;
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
    let round = skia_safe::Point::new(corner, corner);
    let square = skia_safe::Point::new(0.0, 0.0);
    canvas.draw_rrect(
        RRect::new_rect_radii(ground, &[round, round, square, square]),
        &solid(theme.surface, 1.0),
    );
    canvas.restore();
    let rule = Rect::from_xywh(r.left, r.bottom - s(1.0), r.width(), s(1.0));
    canvas.draw_rect(rule, &solid(theme.dim, 0.5));
    if r.width() < s(BAND_MIN) {
        return;
    }

    let corner_ink = band
        .tone
        .map_or(theme.dim, |tone| tone_colour(tone, &theme));
    let corner_x = r.right - s(PAD) - measure(font, &band.corner);
    text(
        canvas,
        font,
        &band.corner,
        corner_x,
        r.top,
        r.height(),
        corner_ink,
    );

    canvas.save();
    canvas.clip_rect(
        Rect::from_ltrb(r.left, r.top, corner_x - s(12.0), r.bottom),
        None,
        Some(true),
    );
    let mut x = r.left + s(PAD);
    let mark = Rect::from_xywh(x, r.center_y() - s(SQUARE) / 2.0, s(SQUARE), s(SQUARE));
    canvas.draw_rrect(
        RRect::new_rect_xy(mark, scale, scale),
        &solid(theme.muted, 1.0),
    );
    x += s(SQUARE + 6.0);
    x = text(
        canvas,
        font,
        &band.host,
        x,
        r.top,
        r.height(),
        theme.foreground,
    ) + s(10.0);
    let title_ink = if band.focused {
        theme.accent
    } else {
        theme.muted
    };
    text(canvas, font, &band.title, x, r.top, r.height(), title_ink);
    canvas.restore();
}

/// One line on the ground, centred on `centre`, its parts each in a colour.
#[allow(clippy::too_many_arguments)]
fn pill(
    canvas: &Canvas,
    font: &Font,
    parts: &[(String, u32)],
    centre: f32,
    top: f32,
    corner: f32,
    theme: Theme,
    scale: f32,
) {
    let s = |v: f32| v * scale;
    let width: f32 = parts.iter().map(|(part, _)| measure(font, part)).sum();
    let r = Rect::from_xywh(
        (centre - width / 2.0 - s(12.0)).round(),
        top.round(),
        width + s(24.0),
        s(LINE + 8.0),
    );
    canvas.draw_rrect(
        RRect::new_rect_xy(r, s(corner), s(corner)),
        &solid(theme.background, 1.0),
    );
    outline(canvas, r, s(corner), theme, scale);
    let mut x = r.left + s(12.0);
    for (part, ink) in parts {
        x = text(canvas, font, part, x, r.top, r.height(), *ink);
    }
}

/// `words` broken into lines no wider than `width`.
fn wrap(font: &Font, words: &str, width: f32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in words.split_whitespace() {
        match lines.last_mut() {
            Some(line) if measure(font, &format!("{line} {word}")) <= width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_owned()),
        }
    }
    lines
}

/// Over a workspace whose machine has been away too long to wait for: what
/// happened, what is kept, and the way out.
fn card(
    canvas: &Canvas,
    font: &Font,
    host: &str,
    since: &str,
    (centre, middle): (f32, f32),
    theme: Theme,
    scale: f32,
) {
    let s = |v: f32| v * scale;
    let inner = s(CARD - 2.0 * PAD);
    let said = [
        format!(
            "Last heard from at {since}. The session is still on {host}, so nothing in it is \
             lost. This screen is what it showed then."
        ),
        "Trying again every few seconds. Keys you type here go nowhere.".to_owned(),
    ];
    let paragraphs: Vec<Vec<String>> = said.iter().map(|p| wrap(font, p, inner)).collect();
    let lines: usize = paragraphs.iter().map(Vec::len).sum();
    // The title, the paragraphs each with a gap under it, a rule, the hint.
    let height = s(PAD) * 2.0 + s(LINE) * (lines as f32 + 2.0) + s(8.0) * 3.0;
    let r = Rect::from_xywh(
        (centre - s(CARD) / 2.0).round(),
        (middle - height / 2.0).round(),
        s(CARD),
        height,
    );
    let corner = s(radius::WINDOW);
    canvas.draw_rrect(
        RRect::new_rect_xy(r, corner, corner),
        &solid(theme.surface, 1.0),
    );
    outline(canvas, r, corner, theme, scale);

    let left = r.left + s(PAD);
    let mut y = r.top + s(PAD);
    canvas.draw_circle(
        (left + s(SQUARE) / 2.0, y + s(LINE) / 2.0),
        s(SQUARE) / 2.0,
        &solid(theme.danger, 1.0),
    );
    let title = format!("{host} isn't answering");
    text(
        canvas,
        font,
        &title,
        left + s(SQUARE + 8.0),
        y,
        s(LINE),
        theme.foreground,
    );
    y += s(LINE + 8.0);
    for paragraph in &paragraphs {
        for line in paragraph {
            text(canvas, font, line, left, y, s(LINE), theme.muted);
            y += s(LINE);
        }
        y += s(8.0);
    }
    canvas.draw_rect(
        Rect::from_xywh(left, y - s(4.0), inner, s(1.0)),
        &solid(theme.foreground, wash::HAIRLINE),
    );
    let x = text(
        canvas,
        font,
        "detach session",
        left,
        y,
        s(LINE),
        theme.accent,
    );
    text(
        canvas,
        font,
        " in the omnibar leaves it running",
        x,
        y,
        s(LINE),
        theme.dim,
    );
}
