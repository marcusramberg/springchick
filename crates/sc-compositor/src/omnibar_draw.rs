//! The omnibar's sheet: the bar, the list, and the ledger beside it. Sizes are
//! logical px; `scale` makes them physical.

use sc_config::style::wash;
use sc_config::Theme;
use skia_safe::{Canvas, Font, Paint, Rect};

use crate::omnibar::OmnibarView;
use crate::skia_gl::argb;

pub(crate) const TEXT: f32 = 13.0;
const LINE: f32 = 20.0;
const BAR: f32 = 32.0;
const PAD: f32 = 16.0;
const MARK: f32 = 24.0;
const LABEL_CHARS: f32 = 9.0;
const VERB: f32 = 20.0;
const VERB_LINE: f32 = 28.0;
const BODY: f32 = sc_omnibar::ROWS as f32 * LINE + 2.0 * 8.0 + 6.0 * 4.0;

pub(crate) fn draw(
    canvas: &Canvas,
    width: f32,
    view: &OmnibarView,
    font: &Font,
    theme: Theme,
    scale: f32,
) {
    let s = |v: f32| v * scale;
    canvas.save();
    canvas.translate((view.left, 0.0));
    canvas.clip_rect(Rect::from_wh(width - view.left, f32::MAX), None, Some(true));
    let width = width - view.left;
    let height = height(scale);
    let top = -(height + s(1.0)) * (1.0 - view.shown);

    // Everything beside the rail dims: the keys are the omnibar's now.
    let scrim = (wash::SCRIM * view.shown * 255.0).round() as u8;
    fill(
        canvas,
        Rect::from_xywh(0.0, 0.0, width, f32::MAX / 4.0),
        theme.background,
        scrim,
    );
    fill(
        canvas,
        Rect::from_xywh(0.0, top, width, height),
        theme.background,
        255,
    );
    // A hairline along its bottom; the one by the rail comes last.
    rule(
        canvas,
        Rect::from_xywh(0.0, top + height, width, s(1.0)),
        theme,
    );

    // ---- bar: session │ mode › field
    let mut x = s(12.0);
    let (here, of) = view.session;
    x = text(
        canvas,
        font,
        &format!("{here:02}"),
        x,
        top,
        s(BAR),
        theme.accent,
    );
    x = text(
        canvas,
        font,
        &format!("/{of:02}"),
        x,
        top,
        s(BAR),
        theme.dim,
    ) + s(12.0);
    rule(canvas, Rect::from_xywh(x, top, s(1.0), s(BAR)), theme);
    x += s(12.0);
    x = text(canvas, font, view.mode, x, top, s(BAR), theme.muted);
    x = text(canvas, font, " › ", x, top, s(BAR), theme.dim);
    if view.field.is_empty() {
        text(
            canvas,
            font,
            "apps, windows, workspaces, actions",
            x,
            top,
            s(BAR),
            theme.dim,
        );
    } else {
        text(canvas, font, &view.field, x, top, s(BAR), theme.foreground);
    }
    let caret_x = x + measure(font, &view.field[..view.caret.min(view.field.len())]);
    fill(
        canvas,
        Rect::from_xywh(caret_x, top + s(8.0), s(1.5), s(BAR - 16.0)),
        theme.accent,
        255,
    );
    rule(
        canvas,
        Rect::from_xywh(0.0, top + s(BAR), width, s(1.0)),
        theme,
    );

    // ---- list
    let body = top + s(BAR + 1.0);
    let list_w = list_width(width);
    rule(
        canvas,
        Rect::from_xywh(list_w, body, s(1.0), s(BODY)),
        theme,
    );
    let ch = measure(font, "0");
    let name_x = s(MARK) + LABEL_CHARS * ch + s(8.0);
    if view.rows.is_empty() {
        text(
            canvas,
            font,
            "no match",
            name_x,
            body + s(8.0),
            s(LINE),
            theme.dim,
        );
    }
    let tops = row_tops(view.rows.iter().map(|r| r.group.is_some()), scale);
    for (i, (row, top)) in view.rows.iter().zip(tops).enumerate() {
        let y = body + top;
        if i > 0 && row.group.is_some() {
            rule(
                canvas,
                Rect::from_xywh(0.0, y - s(4.0), list_w, s(1.0)),
                theme,
            );
        }
        if row.on {
            fill(
                canvas,
                Rect::from_xywh(0.0, y, list_w, s(LINE)),
                theme.surface,
                255,
            );
            text(canvas, font, "›", s(10.0), y, s(LINE), theme.accent);
        }
        if let Some(group) = row.group {
            text(canvas, font, group, s(MARK), y, s(LINE), theme.muted);
        }
        let meta_w = measure(font, &row.meta);
        let meta_x = list_w - s(PAD) - meta_w;
        let meta_ink = if row.on { theme.muted } else { theme.dim };
        text(canvas, font, &row.meta, meta_x, y, s(LINE), meta_ink);
        canvas.save();
        canvas.clip_rect(
            Rect::from_ltrb(name_x, y, meta_x - s(12.0), y + s(LINE)),
            None,
            Some(true),
        );
        text(
            canvas,
            font,
            &row.name,
            name_x,
            y,
            s(LINE),
            theme.foreground,
        );
        underline_hits(
            canvas,
            font,
            &row.name,
            &row.hits,
            name_x,
            y,
            s(LINE),
            s(1.0),
            theme.accent,
        );
        canvas.restore();
    }

    // ---- ledger: what Enter does
    let lx = list_w + s(PAD);
    let mut ly = body + s(12.0);
    canvas.save();
    canvas.clip_rect(
        Rect::from_ltrb(lx, body, width - s(PAD), body + s(BODY)),
        None,
        Some(true),
    );
    match &view.ledger {
        Some(l) => {
            text(canvas, font, &l.kind, lx, ly, s(LINE), theme.muted);
            ly += s(LINE + 4.0);
            let mut big = font.clone();
            big.set_size(s(VERB));
            let vx = text(canvas, &big, l.verb, lx, ly, s(VERB_LINE), theme.muted);
            text(
                canvas,
                &big,
                &format!(" {}", l.name),
                vx,
                ly,
                s(VERB_LINE),
                theme.foreground,
            );
            ly += s(VERB_LINE + 4.0);
            text(canvas, font, &l.effect, lx, ly, s(LINE), theme.foreground);
            ly += s(LINE + 12.0);
            let hx = text(canvas, font, "enter", lx, ly, s(LINE), theme.accent);
            let hx = text(
                canvas,
                font,
                &format!(" {}  ·  ", l.verb),
                hx,
                ly,
                s(LINE),
                theme.dim,
            );
            let hx = text(canvas, font, "esc", hx, ly, s(LINE), theme.accent);
            text(canvas, font, " close", hx, ly, s(LINE), theme.dim);
        }
        None => {
            text(canvas, font, "nothing to do", lx, ly, s(LINE), theme.muted);
            text(
                canvas,
                font,
                "Nothing has those letters in that order.",
                lx,
                ly + s(LINE + 4.0),
                s(LINE),
                theme.foreground,
            );
        }
    }
    canvas.restore();
    // Over the rows, so a highlight or a group's rule never breaks it.
    rule(
        canvas,
        Rect::from_xywh(0.0, top, s(1.0), height + s(1.0)),
        theme,
    );
    canvas.restore();
}

/// The sheet's height in physical px, fully down.
pub(crate) fn height(scale: f32) -> f32 {
    (BAR + 1.0 + BODY) * scale
}

/// The list's share of a sheet `width` wide; the ledger has the rest.
fn list_width(width: f32) -> f32 {
    (width * 5.0 / 11.0).round()
}

/// Each row's top below the bar; a new group opens with a ruled gap.
fn row_tops(first_of_group: impl Iterator<Item = bool>, scale: f32) -> Vec<f32> {
    let mut y = 8.0;
    first_of_group
        .enumerate()
        .map(|(i, first)| {
            if i > 0 && first {
                y += 8.0;
            }
            let top = y * scale;
            y += LINE;
            top
        })
        .collect()
}

/// The list row under a point on the sheet, `x` measured from its left edge.
pub(crate) fn row_at(
    first_of_group: impl Iterator<Item = bool>,
    x: f32,
    y: f32,
    width: f32,
    scale: f32,
) -> Option<usize> {
    let y = y - (BAR + 1.0) * scale;
    if x < 0.0 || x >= list_width(width) || y < 0.0 {
        return None;
    }
    row_tops(first_of_group, scale)
        .iter()
        .position(|&top| y >= top && y < top + LINE * scale)
}

fn measure(font: &Font, s: &str) -> f32 {
    sc_fonts::runs(font, s)
        .iter()
        .map(|(t, f)| f.measure_str(t, None).0)
        .sum()
}

/// Drawn on a line `line` tall whose top is `top`; returns the pen's new x.
fn text(canvas: &Canvas, font: &Font, s: &str, x: f32, top: f32, line: f32, rgb: u32) -> f32 {
    let (_, m) = font.metrics();
    let baseline = top + (line - (m.descent - m.ascent)) / 2.0 - m.ascent;
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(argb(255, rgb));
    let mut x = x;
    for (run, font) in sc_fonts::runs(font, s) {
        canvas.draw_str(&run, (x, baseline), &font, &paint);
        x += font.measure_str(&run, None).0;
    }
    x
}

#[allow(clippy::too_many_arguments)]
fn underline_hits(
    canvas: &Canvas,
    font: &Font,
    name: &str,
    hits: &[usize],
    x: f32,
    top: f32,
    line: f32,
    thick: f32,
    rgb: u32,
) {
    let (_, m) = font.metrics();
    let y = top + (line - (m.descent - m.ascent)) / 2.0 - m.ascent + thick * 2.5;
    for &i in hits {
        let before: String = name.chars().take(i).collect();
        let upto: String = name.chars().take(i + 1).collect();
        let x0 = x + measure(font, &before);
        let x1 = x + measure(font, &upto);
        fill(canvas, Rect::from_ltrb(x0, y, x1, y + thick), rgb, 255);
    }
}

fn fill(canvas: &Canvas, r: Rect, rgb: u32, alpha: u8) {
    let mut paint = Paint::default();
    paint.set_color(argb(alpha, rgb));
    canvas.draw_rect(r, &paint);
}

/// A hairline: `dim` halfway into the ground, as fjordxy's rule colour.
fn rule(canvas: &Canvas, r: Rect, theme: Theme) {
    fill(canvas, r, theme.dim, 128);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_lands_on_the_row_drawn_there() {
        let groups = || [true, false, true].into_iter();
        let body = BAR + 1.0;
        assert_eq!(row_at(groups(), 10.0, body + 9.0, 1100.0, 1.0), Some(0));
        assert_eq!(row_at(groups(), 10.0, body + 29.0, 1100.0, 1.0), Some(1));
        assert_eq!(row_at(groups(), 10.0, body + 50.0, 1100.0, 1.0), None);
        assert_eq!(row_at(groups(), 10.0, body + 57.0, 1100.0, 1.0), Some(2));
        assert_eq!(
            row_at(groups(), 2.0 * 9.0, 2.0 * (body + 57.0), 2200.0, 2.0),
            Some(2)
        );
        assert_eq!(row_at(groups(), 600.0, body + 9.0, 1100.0, 1.0), None);
        assert_eq!(row_at(groups(), 10.0, 10.0, 1100.0, 1.0), None);
    }
}
