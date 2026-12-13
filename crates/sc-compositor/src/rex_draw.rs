//! What a Rex session draws over its workspace: the dimmed last screen and the notice of a machine that is not
//! answering, and the toasts. Sizes are logical px; `scale` makes them
//! physical.

use sc_config::style::{radius, wash};
use sc_config::Theme;
use skia_safe::{Canvas, Font, Paint, RRect, Rect};

use crate::omnibar_draw::{measure, text};
use crate::rex::{Notice, RexView};
use crate::skia_gl::{argb, fill, stroke, washed};

const LINE: f32 = 20.0;
/// From a notice's edge to its text.
const PAD: f32 = 14.0;
/// The machine's mark in a notice, as its dot on the rail.
const SQUARE: f32 = sc_config::style::rail::DOT;
const PILL_TOP: f32 = 16.0;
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

fn outline(canvas: &Canvas, r: Rect, corner: f32, theme: Theme, scale: f32) {
    let paint = stroke(washed(theme.foreground, wash::HAIRLINE), scale);
    let r = r.with_inset((scale / 2.0, scale / 2.0));
    canvas.draw_rrect(RRect::new_rect_xy(r, corner, corner), &paint);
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
        &fill(washed(theme.background, 1.0)),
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
        &fill(washed(theme.surface, 1.0)),
    );
    outline(canvas, r, corner, theme, scale);

    let left = r.left + s(PAD);
    let mut y = r.top + s(PAD);
    canvas.draw_circle(
        (left + s(SQUARE) / 2.0, y + s(LINE) / 2.0),
        s(SQUARE) / 2.0,
        &fill(washed(theme.danger, 1.0)),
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
        &fill(washed(theme.foreground, wash::HAIRLINE)),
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
