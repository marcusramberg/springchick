//! The omnibar's sheet: the bar, the list, and the ledger beside it. Sizes are
//! logical px; `scale` makes them physical.

use sc_config::style::wash;
use sc_config::Theme;
use sc_omnibar::{fraction, plural, Cell, Diagram, Form, Look};
use skia_safe::{paint::Style, Canvas, Data, Font, Image, Paint, PathEffect, RRect, Rect};

use crate::omnibar::OmnibarView;
use crate::skia_gl::argb;

pub(crate) const TEXT: f32 = 13.0;
/// A line of the ledger's text.
const LINE: f32 = 20.0;
const PAD: f32 = 16.0;
const MARK: f32 = 24.0;
const LABEL_CHARS: f32 = 9.0;

pub(crate) fn draw(canvas: &Canvas, view: &OmnibarView, font: &Font, theme: Theme, scale: f32) {
    let s = |v: f32| v * scale;
    let (form, area) = (view.form, view.area);
    let (bar, line) = (form.bar(), form.line());
    let body_h = form.height_in(area.h / scale) - bar - 1.0;
    canvas.save();
    canvas.translate((area.x, area.y));
    canvas.clip_rect(Rect::from_wh(area.w, area.h), None, Some(true));
    let width = area.w;
    if view.shown <= 0.0 {
        if let Some(b) = &view.banner {
            draw_banner(canvas, width, view, b, font, theme, scale);
        }
        canvas.restore();
        return;
    }
    let height = height(form, area, scale);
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

    // The bar: session │ mode › field … unread. A phone has no room for
    // the session, nor rows of workspaces to count.
    let mut x = match form {
        Form::Wide => {
            let cell = (top, bar);
            session(
                canvas,
                font,
                view.session,
                &view.name,
                s(12.0),
                cell,
                theme,
                scale,
            )
        }
        Form::Narrow => s(PAD),
    };
    x = text(canvas, font, view.mode, x, top, s(bar), theme.muted);
    unread(
        canvas,
        font,
        view.unread,
        (width, PAD),
        (top, bar),
        theme,
        scale,
    );
    x = text(canvas, font, " › ", x, top, s(bar), theme.dim);
    if view.field.is_empty() {
        text(canvas, font, view.placeholder, x, top, s(bar), theme.dim);
    } else {
        if view.selected {
            fill(
                canvas,
                Rect::from_xywh(
                    x,
                    top + s((bar - 20.0) / 2.0),
                    measure(font, &view.field),
                    s(20.0),
                ),
                theme.accent,
                64,
            );
        }
        text(canvas, font, &view.field, x, top, s(bar), theme.foreground);
    }
    let caret_x = x + measure(font, &view.field[..view.caret.min(view.field.len())]);
    fill(
        canvas,
        Rect::from_xywh(caret_x, top + s((bar - 16.0) / 2.0), s(1.5), s(16.0)),
        theme.accent,
        255,
    );
    rule(
        canvas,
        Rect::from_xywh(0.0, top + s(bar), width, s(1.0)),
        theme,
    );

    let body = top + s(bar + 1.0);
    let list_w = form.list_width(width);
    if form == Form::Wide {
        rule(
            canvas,
            Rect::from_xywh(list_w, body, s(1.0), s(body_h)),
            theme,
        );
    }
    let ch = measure(font, "0");
    let name_x = s(MARK) + LABEL_CHARS * ch + s(8.0);
    if view.rows.is_empty() {
        text(
            canvas,
            font,
            view.empty.0,
            name_x,
            body + s(8.0),
            s(LINE),
            theme.dim,
        );
    }
    let tops = form.row_tops(view.rows.iter().map(|r| r.group.is_some()), scale);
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
                Rect::from_xywh(0.0, y, list_w, s(line)),
                theme.surface,
                255,
            );
            text(canvas, font, "›", s(10.0), y, s(line), theme.accent);
        } else if row.unread {
            text(canvas, font, "•", s(10.0), y, s(line), theme.accent);
        }
        if let Some(group) = &row.group {
            canvas.save();
            canvas.clip_rect(
                Rect::from_ltrb(s(MARK), y, name_x - s(8.0), y + s(line)),
                None,
                Some(true),
            );
            text(canvas, font, group, s(MARK), y, s(line), theme.muted);
            canvas.restore();
        }
        let meta_w = measure(font, &row.meta);
        let meta_x = list_w - s(PAD) - meta_w;
        let meta_ink = if row.on { theme.muted } else { theme.dim };
        text(canvas, font, &row.meta, meta_x, y, s(line), meta_ink);
        canvas.save();
        canvas.clip_rect(
            Rect::from_ltrb(name_x, y, meta_x - s(12.0), y + s(line)),
            None,
            Some(true),
        );
        // A notice's text shares the row with its title.
        let half = s(line / 2.0);
        let (name_y, name_h) = match &row.sub {
            Some(sub) => {
                text(
                    canvas,
                    font,
                    sub,
                    name_x,
                    y + half - s(2.0),
                    half,
                    theme.muted,
                );
                (y + s(2.0), half)
            }
            None => (y, s(line)),
        };
        text(
            canvas,
            font,
            &row.name,
            name_x,
            name_y,
            name_h,
            theme.foreground,
        );
        underline_hits(
            canvas,
            font,
            &row.name,
            &row.hits,
            name_x,
            name_y,
            name_h,
            s(1.0),
            theme.accent,
        );
        canvas.restore();
    }

    if form == Form::Narrow {
        // No ledger: only what stops a tap, or asks for it twice.
        if let Some(note) = view.ledger.as_ref().and_then(|l| l.note.as_ref()) {
            let y = top + height - s(LINE + 8.0);
            let ink = if note.warn { theme.warning } else { theme.dim };
            fill(
                canvas,
                Rect::from_xywh(0.0, y, width, s(LINE + 8.0)),
                theme.background,
                255,
            );
            text(canvas, font, &note.text, s(MARK), y, s(LINE), ink);
        }
        canvas.restore();
        return;
    }

    // The ledger: what Enter does.
    let lx = list_w + s(PAD);
    let ly = body + s(12.0);
    canvas.save();
    canvas.clip_rect(
        Rect::from_ltrb(lx, body, width - s(PAD), body + s(body_h)),
        None,
        Some(true),
    );
    match &view.ledger {
        Some(l) => {
            let keys = body + s(body_h - 8.0 - LINE);
            let below = match &l.note {
                Some(note) => {
                    let y = keys - s(LINE + 4.0);
                    let ink = if note.warn { theme.warning } else { theme.dim };
                    text(canvas, font, &note.text, lx, y, s(LINE), ink);
                    y
                }
                None => keys,
            };
            let mut top = ly;
            if let Some(t) = &l.text {
                let right = width - s(PAD);
                text(canvas, font, &t.kind, lx, top, s(LINE), theme.dim);
                top += s(LINE);
                if !t.title.is_empty() {
                    for line in wrap(font, &t.title, right - lx).into_iter().take(2) {
                        text(canvas, font, &line, lx, top, s(LINE), theme.foreground);
                        top += s(LINE);
                    }
                }
                let room = ((below - top - s(6.0)) / s(LINE)).floor().max(0.0) as usize;
                let room = if l.diagram.is_some() || l.thumb.is_some() {
                    room.min(3)
                } else {
                    room
                };
                let lines = wrap(font, &t.body, right - lx);
                let cut = lines.len() > room;
                for (i, line) in lines.iter().take(room).enumerate() {
                    let line = if cut && i + 1 == room {
                        format!("{line}…")
                    } else {
                        line.clone()
                    };
                    text(canvas, font, &line, lx, top, s(LINE), theme.muted);
                    top += s(LINE);
                }
                top += s(8.0);
            }
            if let Some(png) = &l.thumb {
                let area = Rect::from_ltrb(lx, top, width - s(PAD), below - s(6.0));
                draw_thumb(canvas, png, area, &theme, scale);
            }
            if let Some(d) = &l.diagram {
                let area = Rect::from_ltrb(lx, top, width - s(PAD), below - s(6.0));
                draw_diagram(canvas, font, d, area, &theme, scale);
            }
            let mut hx = lx;
            for (n, (key, what)) in l.hints.iter().enumerate() {
                if n > 0 {
                    hx = text(canvas, font, "  ·  ", hx, keys, s(LINE), theme.dim);
                }
                hx = text(canvas, font, key, hx, keys, s(LINE), theme.accent);
                hx = text(
                    canvas,
                    font,
                    &format!(" {what}"),
                    hx,
                    keys,
                    s(LINE),
                    theme.dim,
                );
            }
        }
        None => {
            text(canvas, font, view.empty.1, lx, ly, s(LINE), theme.dim);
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

/// The session, a rule, and the pen after them.
/// The workspace's cell from `x`, ruled off: its name if it has one, its
/// number of how many. Returns where the mode goes.
#[allow(clippy::too_many_arguments)]
fn session(
    canvas: &Canvas,
    font: &Font,
    (here, of): (usize, usize),
    name: &str,
    x: f32,
    (top, bar): (f32, f32),
    theme: Theme,
    scale: f32,
) -> f32 {
    let s = |v: f32| v * scale;
    let mut x = x;
    let place = if name.is_empty() {
        x = text(
            canvas,
            font,
            &format!("{here:02}"),
            x,
            top,
            s(bar),
            theme.accent,
        );
        format!("/{of:02}")
    } else {
        x = text(canvas, font, name, x, top, s(bar), theme.accent);
        format!(" {here:02}/{of:02}")
    };
    x = text(canvas, font, &place, x, top, s(bar), theme.dim) + s(12.0);
    rule(canvas, Rect::from_xywh(x, top, s(1.0), s(bar)), theme);
    x + s(12.0)
}

/// `● 2` at the bar's right end, while anything is unread.
/// The unread count at the bar's right end, `pad` in; returns its left edge.
#[allow(clippy::too_many_arguments)]
fn unread(
    canvas: &Canvas,
    font: &Font,
    count: usize,
    (width, pad): (f32, f32),
    (top, bar): (f32, f32),
    theme: Theme,
    scale: f32,
) -> f32 {
    if count == 0 {
        return width - pad * scale;
    }
    let label = format!("● {count}");
    let x = width - pad * scale - measure(font, &label);
    text(canvas, font, &label, x, top, bar * scale, theme.accent);
    x
}

/// A new notice as the bar on its own, its time running out along the hairline.
fn draw_banner(
    canvas: &Canvas,
    width: f32,
    view: &OmnibarView,
    b: &crate::omnibar::BannerView,
    font: &Font,
    theme: Theme,
    scale: f32,
) {
    let s = |v: f32| v * scale;
    let bar = view.form.bar();
    fill(
        canvas,
        Rect::from_xywh(0.0, 0.0, width, s(bar)),
        theme.background,
        255,
    );
    rule(canvas, Rect::from_xywh(0.0, s(bar), width, s(1.0)), theme);
    fill(
        canvas,
        Rect::from_xywh(0.0, s(bar), width * b.left, s(1.0)),
        theme.accent,
        255,
    );
    if view.form == Form::Narrow {
        return draw_banner_lines(canvas, width, b, font, theme, scale);
    }
    rule(
        canvas,
        Rect::from_xywh(0.0, 0.0, s(1.0), s(bar + 1.0)),
        theme,
    );
    let cell = (0.0, bar);
    let mut x = session(
        canvas,
        font,
        view.session,
        &view.name,
        s(12.0),
        cell,
        theme,
        scale,
    );
    x = text(canvas, font, "notice", x, 0.0, s(bar), theme.muted);
    x = text(canvas, font, " › ", x, 0.0, s(bar), theme.dim);
    let keys = "super+n read · super+esc";
    let keys_x = width - s(PAD) - measure(font, keys);
    text(canvas, font, keys, keys_x, 0.0, s(bar), theme.dim);
    canvas.save();
    canvas.clip_rect(
        Rect::from_ltrb(x, 0.0, keys_x - s(16.0), s(bar)),
        None,
        Some(true),
    );
    x = text(canvas, font, &b.source, x, 0.0, s(bar), theme.accent) + s(10.0);
    x = text(canvas, font, &b.title, x, 0.0, s(bar), theme.foreground) + s(10.0);
    text(canvas, font, &b.body, x, 0.0, s(bar), theme.muted);
    canvas.restore();
}

/// A phone's banner: who and what over the rest of it. It has no room for
/// the session and no keys to name; a tap reads it.
fn draw_banner_lines(
    canvas: &Canvas,
    width: f32,
    b: &crate::omnibar::BannerView,
    font: &Font,
    theme: Theme,
    scale: f32,
) {
    let s = |v: f32| v * scale;
    let bar = Form::Narrow.bar();
    let line = if b.body.is_empty() { bar } else { bar / 2.0 };
    canvas.save();
    canvas.clip_rect(
        Rect::from_ltrb(s(PAD), 0.0, width - s(PAD), s(bar)),
        None,
        Some(true),
    );
    let top = if b.body.is_empty() { 0.0 } else { s(2.0) };
    let x = text(canvas, font, &b.source, s(PAD), top, s(line), theme.accent) + s(10.0);
    text(canvas, font, &b.title, x, top, s(line), theme.foreground);
    if !b.body.is_empty() {
        let top = s(line - 2.0);
        text(canvas, font, &b.body, s(PAD), top, s(line), theme.muted);
    }
    canvas.restore();
}

/// Words to lines no wider than `width`; a word wider than that is cut.
fn wrap(font: &Font, s: &str, width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for para in s.lines() {
        let mut line = String::new();
        for word in para.split_whitespace() {
            let next = if line.is_empty() {
                word.to_string()
            } else {
                format!("{line} {word}")
            };
            if line.is_empty() || measure(font, &next) <= width {
                line = next;
            } else {
                lines.push(std::mem::take(&mut line));
                line = word.to_string();
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }
    }
    lines
}

/// A kept thing's thumbnail, as large as fits but never upscaled.
fn draw_thumb(canvas: &Canvas, png: &[u8], area: Rect, theme: &Theme, scale: f32) {
    let Some(image) = Image::from_encoded(Data::new_copy(png)) else {
        return;
    };
    let (w, h) = (image.width() as f32, image.height() as f32);
    let k = (area.width() / w).min(area.height() / h).min(scale);
    if k <= 0.0 {
        return;
    }
    let r = Rect::from_xywh(area.left, area.top, w * k, h * k);
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    canvas.save();
    canvas.clip_rrect(
        RRect::new_rect_xy(r, 3.0 * scale, 3.0 * scale),
        None,
        Some(true),
    );
    canvas.draw_image_rect(&image, None, r, &paint);
    canvas.restore();
    paint.set_style(Style::Stroke);
    paint.set_stroke_width(scale);
    paint.set_color(argb(128, theme.dim));
    canvas.draw_rrect(
        RRect::new_rect_xy(
            r.with_inset((scale / 2.0, scale / 2.0)),
            3.0 * scale,
            3.0 * scale,
        ),
        &paint,
    );
}

/// The omnibar at rest along a phone's foot on Home: its bar with no field,
/// over the handle. `rect` is in physical px.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RestView {
    pub rect: sc_layout::Rect,
    /// The focused workspace, counted from 1, and how many there are.
    pub session: (usize, usize),
    pub mode: &'static str,
    pub placeholder: &'static str,
    pub unread: usize,
}

pub(crate) fn draw_rest(canvas: &Canvas, view: &RestView, font: &Font, theme: Theme, scale: f32) {
    use sc_config::style::foot;
    let s = |v: f32| v * scale;
    let r = view.rect;
    canvas.save();
    canvas.translate((r.x, r.y));
    canvas.clip_rect(Rect::from_wh(r.w, r.h), None, Some(true));
    fill(canvas, Rect::from_wh(r.w, r.h), theme.background, 255);
    rule(canvas, Rect::from_wh(r.w, s(foot::RULE)), theme);
    let cell = (s(foot::RULE), foot::BAR);
    let (top, bar) = (cell.0, s(cell.1));
    let end = unread(
        canvas,
        font,
        view.unread,
        (r.w, foot::PAD),
        cell,
        theme,
        scale,
    );
    let mut x = session(
        canvas,
        font,
        view.session,
        "",
        s(foot::PAD),
        cell,
        theme,
        scale,
    );
    x = text(canvas, font, view.mode, x, top, bar, theme.muted);
    x = text(canvas, font, " › ", x, top, bar, theme.dim);
    canvas.save();
    canvas.clip_rect(
        Rect::from_ltrb(x, top, end - s(12.0), top + bar),
        None,
        None,
    );
    text(canvas, font, view.placeholder, x, top, bar, theme.dim);
    canvas.restore();
    handle(canvas, r.w, top + bar, theme, scale);
    canvas.restore();
}

/// The handle in its strip, whose top is `top`, across a foot `width` wide.
pub(crate) fn handle(canvas: &Canvas, width: f32, top: f32, theme: Theme, scale: f32) {
    use sc_config::style::foot::{GRIP, HANDLE};
    let (w, h) = (GRIP.0 * scale, GRIP.1 * scale);
    let grip = Rect::from_xywh(
        ((width - w) / 2.0).round(),
        (top + (HANDLE * scale - h) / 2.0).round(),
        w,
        h,
    );
    canvas.draw_rect(
        grip,
        &sc_skia::fill(sc_skia::rgba(theme.foreground, wash::IDLE)),
    );
}

/// The bar alone, which is what a banner is, in physical px.
pub(crate) fn bar_height(form: Form, scale: f32) -> f32 {
    (form.bar() + 1.0) * scale
}

/// The sheet's height in physical px, fully down in `area`.
pub(crate) fn height(form: Form, area: sc_layout::Rect, scale: f32) -> f32 {
    form.height_in(area.h / scale) * scale
}

const CAPTION: f32 = 20.0;
const GAP: f32 = 3.0;
const TALL: f32 = 84.0;
const SHORT: f32 = 30.0;
/// A cell's text line, inset this far from its edges.
const CELL_LINE: f32 = 18.0;
const INSET: f32 = 8.0;

fn draw_diagram(canvas: &Canvas, font: &Font, d: &Diagram, area: Rect, theme: &Theme, scale: f32) {
    let s = |v: f32| v * scale;
    let (left, right) = match d {
        Diagram::Strip {
            workspace,
            label,
            cells,
        } => (
            if *label == (workspace + 1).to_string() {
                format!("workspace {label}")
            } else {
                label.clone()
            },
            plural(cells.len(), "column"),
        ),
        Diagram::Stack(rows) => (
            if rows.iter().any(|r| r.renamed) {
                "the stack, renamed"
            } else {
                "the stack"
            }
            .to_string(),
            plural(rows.len(), "workspace"),
        ),
    };
    text(
        canvas,
        font,
        &left,
        area.left,
        area.top,
        s(CAPTION),
        theme.dim,
    );
    let rw = measure(font, &right);
    text(
        canvas,
        font,
        &right,
        area.right - rw,
        area.top,
        s(CAPTION),
        theme.dim,
    );
    let top = area.top + s(CAPTION + 4.0);
    match d {
        Diagram::Strip { cells, .. } => {
            let h = s(TALL).min(area.bottom - top);
            for (cell, r) in cells
                .iter()
                .zip(spread(cells, area.left, area.right, scale))
            {
                let r = Rect::from_xywh(r.0, top, r.1, h);
                draw_cell(canvas, cell, r, theme, scale);
                let width = match cell.from {
                    Some(from) => format!("{} → {}", fraction(from), fraction(cell.width)),
                    None => fraction(cell.width),
                };
                let colour = cell_colour(cell, theme);
                label(canvas, font, &cell.title, r, s(INSET), colour, scale);
                label(
                    canvas,
                    font,
                    &width,
                    r,
                    s(INSET + CELL_LINE),
                    theme.muted,
                    scale,
                );
            }
        }
        Diagram::Stack(rows) => {
            let n = rows.len().max(1) as f32;
            let pitch = s(SHORT + 4.0).min((area.bottom - top) / n);
            let h = pitch - s(4.0).min(pitch / 4.0);
            let widest = rows
                .iter()
                .map(|r| measure(font, &r.label))
                .fold(2.0 * measure(font, "0"), f32::max);
            let name_w = widest.min(LABEL_CHARS * measure(font, "0"));
            let cols_x = area.left + name_w + s(8.0);
            for (i, row) in rows.iter().enumerate() {
                let y = top + i as f32 * pitch;
                let name_ink = if row.renamed {
                    theme.accent
                } else if row.selected {
                    theme.foreground
                } else if row.current {
                    theme.muted
                } else {
                    theme.dim
                };
                canvas.save();
                canvas.clip_rect(Rect::from_xywh(area.left, y, name_w, h), None, Some(true));
                text(canvas, font, &row.label, area.left, y, h, name_ink);
                canvas.restore();
                for (cell, r) in row
                    .cells
                    .iter()
                    .zip(spread(&row.cells, cols_x, area.right, scale))
                {
                    let r = Rect::from_xywh(r.0, y, r.1, h);
                    draw_cell(canvas, cell, r, theme, scale);
                    if h >= s(CELL_LINE) {
                        let dy = (h - s(CELL_LINE)) / 2.0;
                        label(
                            canvas,
                            font,
                            &cell.title,
                            r,
                            dy,
                            cell_colour(cell, theme),
                            scale,
                        );
                    }
                }
            }
        }
    }
}

/// Each column's `(x, width)`, squeezed when the row is wider than the output.
fn spread(cells: &[Cell], left: f32, right: f32, scale: f32) -> Vec<(f32, f32)> {
    let gaps = GAP * scale * cells.len().saturating_sub(1) as f32;
    let total: f32 = cells.iter().map(|c| c.width).sum();
    let per = (right - left - gaps).max(0.0) / total.max(1.0);
    let mut x = left;
    cells
        .iter()
        .map(|c| {
            let w = c.width * per;
            let at = (x, w);
            x += w + GAP * scale;
            at
        })
        .collect()
}

fn cell_colour(cell: &Cell, theme: &Theme) -> u32 {
    match cell.look {
        Look::Lit | Look::New => theme.foreground,
        Look::Here => theme.muted,
        Look::Plain => theme.dim,
    }
}

fn draw_cell(canvas: &Canvas, cell: &Cell, r: Rect, theme: &Theme, scale: f32) {
    let rr = RRect::new_rect_xy(r, 3.0 * scale, 3.0 * scale);
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(argb(255, theme.surface));
    canvas.draw_rrect(rr, &paint);
    let lit = matches!(cell.look, Look::Lit | Look::New);
    if lit {
        paint.set_color(argb(41, theme.accent));
        canvas.draw_rrect(rr, &paint);
    }
    let (rgb, alpha) = match cell.look {
        Look::Lit | Look::New => (theme.accent, 255),
        Look::Here => (theme.muted, 255),
        Look::Plain => (theme.dim, 128),
    };
    paint.set_style(Style::Stroke);
    paint.set_stroke_width(scale);
    paint.set_color(argb(alpha, rgb));
    if cell.look == Look::New {
        paint.set_path_effect(PathEffect::dash(&[4.0 * scale, 3.0 * scale], 0.0));
    }
    canvas.draw_rrect(rr.with_inset((scale / 2.0, scale / 2.0)), &paint);
}

/// One line of small text inside a cell, clipped to it.
fn label(canvas: &Canvas, font: &Font, s: &str, r: Rect, dy: f32, rgb: u32, scale: f32) {
    let pad = INSET * scale;
    if r.width() <= 2.0 * pad {
        return;
    }
    canvas.save();
    canvas.clip_rect(r.with_inset((pad, 0.0)), None, Some(true));
    text(
        canvas,
        font,
        s,
        r.left + pad,
        r.top + dy,
        CELL_LINE * scale,
        rgb,
    );
    canvas.restore();
}

pub(crate) fn measure(font: &Font, s: &str) -> f32 {
    sc_fonts::runs(font, s)
        .iter()
        .map(|(t, f)| f.measure_str(t, None).0)
        .sum()
}

/// Drawn on a line `line` tall whose top is `top`; returns the pen's new x.
pub(crate) fn text(
    canvas: &Canvas,
    font: &Font,
    s: &str,
    x: f32,
    top: f32,
    line: f32,
    rgb: u32,
) -> f32 {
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
