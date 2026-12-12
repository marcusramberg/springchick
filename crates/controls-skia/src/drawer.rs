//! The drawer: a title, a switch, the rows, a status line and the keys.

use controls_model::Tone;
use controls_shell::metrics::*;
use controls_shell::{Item, Layout, PromptBox, QrBox, RowBox, SwitchRow};
use skia_safe::gradient::{shaders, Colors, Gradient, Interpolation};
use skia_safe::{
    paint, BlendMode, BlurStyle, Canvas, Color, Color4f, MaskFilter, Paint, RRect, Rect, TileMode,
};

use crate::text::{draw as text, width, Align};
use crate::theme::{rgba, wash};
use crate::{Fonts, Theme};

/// The shadow under the drawer: its drop, blur and opacity.
const SHADOW_DY: f32 = 18.0;
const SHADOW_SIGMA: f32 = 20.0;
const SHADOW_ALPHA: f32 = 0.3;
/// The focus ring round the prompt's field, astride its edge.
const FOCUS: f32 = 2.0;
const CARET: f32 = 1.0;

fn fill(color: Color) -> Paint {
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(color);
    paint
}

fn stroke(color: Color, width: f32) -> Paint {
    let mut paint = fill(color);
    paint.set_style(paint::Style::Stroke);
    paint.set_stroke_width(width);
    paint
}

fn skia(r: controls_shell::Rect) -> Rect {
    Rect::from_xywh(r.x, r.y, r.w, r.h)
}

fn rounded(r: Rect, radius: f32) -> RRect {
    RRect::new_rect_xy(r, radius, radius)
}

fn tone(tone: Option<Tone>, theme: &Theme) -> Color {
    let rgb = match tone {
        None => theme.fg_muted,
        Some(Tone::Progress) => theme.blue,
        Some(Tone::Attention) => theme.amber,
        Some(Tone::Failed) => theme.red,
    };
    rgba(rgb, 1.0)
}

/// Paints `layout` with its top left at the canvas's origin. `entering` is
/// the opening's offset and opacity, from [`controls_shell::Shell::entering`].
pub fn drawer(
    canvas: &Canvas,
    layout: &Layout,
    fonts: &Fonts,
    theme: &Theme,
    scale: f32,
    entering: (f32, f32),
) {
    let (dx, alpha) = entering;
    canvas.save();
    canvas.scale((scale, scale));
    canvas.translate((dx, 0.0));
    if alpha < 1.0 {
        canvas.save_layer_alpha_f(None, alpha);
    }

    let fg = rgba(theme.fg, 1.0);
    let muted = rgba(theme.fg_muted, 1.0);
    let hairline = rgba(theme.fg, wash::HAIRLINE);
    let inner = layout.width - 2.0 * PAD;
    let frame = Rect::from_wh(layout.width, layout.height);

    // ---- the sheet: a shadow, a hairline round it, the surface
    let mut shadow = fill(Color::from_argb((SHADOW_ALPHA * 255.0) as u8, 0, 0, 0));
    shadow.set_mask_filter(MaskFilter::blur(BlurStyle::Normal, SHADOW_SIGMA, None));
    canvas.draw_rrect(
        rounded(frame.with_offset((0.0, SHADOW_DY)), RADIUS),
        &shadow,
    );
    canvas.draw_rrect(
        rounded(frame.with_outset((0.5, 0.5)), RADIUS + 0.5),
        &stroke(hairline, 1.0),
    );
    canvas.draw_rrect(rounded(frame, RADIUS), &fill(rgba(theme.surface, 1.0)));

    text(
        canvas,
        &fonts.sans_semibold,
        TITLE,
        &layout.title,
        (PAD + INSET, PAD + TITLE_TOP),
        TITLE_LINE,
        fg,
        Align::Start,
    );
    if let Some(switch) = &layout.switch {
        draw_switch(canvas, switch, fonts, theme);
    }

    // ---- the rows, through their window
    let list = skia(layout.list);
    let (up, down) = layout.fades();
    // A DstIn fade needs its own layer or it eats the sheet.
    if up || down {
        canvas.save_layer_alpha_f(list, 1.0);
    } else {
        canvas.save();
    }
    canvas.clip_rect(list, None, true);
    canvas.translate((0.0, layout.list.y - layout.scroll));
    for item in &layout.items {
        let (top, bottom) = match item {
            Item::Section { y, .. } => (*y, *y + SECTION_LINE),
            Item::Row(row) => (row.rect.y, row.rect.bottom()),
            Item::Prompt(prompt) => (prompt.rect.y, prompt.rect.bottom()),
            Item::Qr(code) => (code.rect.y, code.rect.bottom()),
        };
        if bottom < layout.scroll || top > layout.scroll + layout.list.h {
            continue;
        }
        match item {
            Item::Section { y, title, count } => {
                let at = (PAD + INSET, *y);
                text(
                    canvas,
                    &fonts.sans,
                    SECTION,
                    title,
                    at,
                    SECTION_LINE,
                    muted,
                    Align::Start,
                );
                if let Some(count) = count {
                    let at = (PAD + inner - INSET, *y);
                    text(
                        canvas,
                        &fonts.sans,
                        SECTION,
                        count,
                        at,
                        SECTION_LINE,
                        muted,
                        Align::End,
                    );
                }
            }
            Item::Row(row) => draw_row(canvas, row, fonts, theme),
            Item::Prompt(prompt) => draw_prompt(canvas, prompt, fonts, theme),
            Item::Qr(code) => draw_qr(canvas, code, fonts, theme),
        }
    }
    canvas.translate((0.0, layout.scroll - layout.list.y));
    for (cut, from, to) in [
        (up, list.top(), list.top() + FADE),
        (down, list.bottom(), list.bottom() - FADE),
    ] {
        if !cut {
            continue;
        }
        let mut mask = Paint::default();
        mask.set_blend_mode(BlendMode::DstIn);
        let stops = [
            Color4f::new(1.0, 1.0, 1.0, 0.0),
            Color4f::new(1.0, 1.0, 1.0, 1.0),
        ];
        mask.set_shader(shaders::linear_gradient(
            ((0.0, from), (0.0, to)),
            &Gradient::new(
                Colors::new_evenly_spaced(&stops, TileMode::Clamp, None),
                Interpolation::default(),
            ),
            None,
        ));
        let band = Rect::from_ltrb(list.left(), from.min(to), list.right(), from.max(to));
        canvas.draw_rect(band, &mask);
    }
    canvas.restore();

    // ---- what stays put under them
    for (i, line) in layout.status.lines.iter().enumerate() {
        let at = (PAD + STATUS_INSET, layout.status.y + i as f32 * SMALL_LINE);
        let color = tone(layout.status.tone, theme);
        text(
            canvas,
            &fonts.mono,
            SMALL,
            line,
            at,
            SMALL_LINE,
            color,
            Align::Start,
        );
    }
    canvas.draw_rect(
        Rect::from_xywh(PAD, layout.rule, inner, 1.0),
        &fill(hairline),
    );
    for hint in &layout.keys {
        let at = (hint.x, hint.y);
        let w = text(
            canvas,
            &fonts.mono,
            SMALL,
            &hint.key,
            at,
            SMALL_LINE,
            fg,
            Align::Start,
        );
        let label = format!(" {}", hint.label);
        let at = (hint.x + w, hint.y);
        text(
            canvas,
            &fonts.mono,
            SMALL,
            &label,
            at,
            SMALL_LINE,
            muted,
            Align::Start,
        );
    }

    if alpha < 1.0 {
        canvas.restore();
    }
    canvas.restore();
}

fn draw_switch(canvas: &Canvas, switch: &SwitchRow, fonts: &Fonts, theme: &Theme) {
    let rect = skia(switch.rect);
    if switch.hover {
        canvas.draw_rrect(rounded(rect, RADIUS), &fill(rgba(theme.fg, wash::HOVER)));
    }
    let top = rect.top() + (rect.height() - LINE) / 2.0;
    let at = (rect.left() + ROW_PAD_X, top);
    let fg = rgba(theme.fg, 1.0);
    text(
        canvas,
        &fonts.mono,
        TEXT,
        &switch.label,
        at,
        LINE,
        fg,
        Align::Start,
    );
    if let Some(blocked) = &switch.blocked {
        // Small print on the label's baseline, which sits this much lower
        // in its line than the small print's own would.
        let muted = rgba(theme.fg_muted, 1.0);
        let at = (switch.blocked_x, top + (TEXT - SMALL) * 0.375);
        text(
            canvas,
            &fonts.mono,
            SMALL,
            blocked,
            at,
            LINE,
            muted,
            Align::Start,
        );
    }

    let dim = if switch.blocked.is_some() {
        BLOCKED
    } else {
        1.0
    };
    let track = skia(switch.track);
    let (ground, knob) = match switch.on {
        true => (rgba(theme.primary, dim), rgba(theme.surface, dim)),
        false => (rgba(theme.fg, wash::OFF * dim), rgba(theme.fg_muted, dim)),
    };
    canvas.draw_rrect(rounded(track, RADIUS), &fill(ground));
    let travel = track.width() - 2.0 * KNOB_INSET - KNOB;
    let knob_at = Rect::from_xywh(
        track.left() + KNOB_INSET + travel * switch.knob,
        track.top() + KNOB_INSET,
        KNOB,
        KNOB,
    );
    canvas.draw_rrect(rounded(knob_at, KNOB_RADIUS), &fill(knob));
}

fn draw_row(canvas: &Canvas, row: &RowBox, fonts: &Fonts, theme: &Theme) {
    let rect = skia(row.rect);
    let wash = match (row.selected, row.hover) {
        (true, _) => Some(wash::OFF),
        (false, true) => Some(wash::HOVER),
        (false, false) => None,
    };
    if let Some(alpha) = wash {
        canvas.draw_rrect(rounded(rect, RADIUS), &fill(rgba(theme.fg, alpha)));
    }
    if row.mark {
        let centre = (rect.left() + ROW_PAD_X + MARK / 2.0, rect.center_y());
        canvas.draw_circle(centre, MARK_DOT / 2.0, &fill(rgba(theme.positive, 1.0)));
    }

    let lines = LINE + if row.sub.is_some() { SMALL_LINE } else { 0.0 };
    let top = rect.top() + (rect.height() - lines) / 2.0;
    let x = rect.left() + ROW_PAD_X + MARK + ROW_GAP;
    let fg = rgba(theme.fg, 1.0);
    let muted = rgba(theme.fg_muted, 1.0);
    text(
        canvas,
        &fonts.mono,
        TEXT,
        &row.name,
        (x, top),
        LINE,
        fg,
        Align::Start,
    );
    if let Some(sub) = &row.sub {
        let color = match row.tone {
            Some(Tone::Attention) => rgba(theme.amber, 1.0),
            Some(Tone::Failed) => rgba(theme.red, 1.0),
            _ => muted,
        };
        let at = (x, top + LINE);
        text(
            canvas,
            &fonts.mono,
            SMALL,
            sub,
            at,
            SMALL_LINE,
            color,
            Align::Start,
        );
    }
    // What the row ends in: the word for what was just done to it, its
    // choice between chevrons, or its trailing text.
    let y = rect.center_y() - SMALL_LINE / 2.0;
    let mut x = rect.right() - ROW_PAD_X;
    let mut end = |piece: &str, color, pad: f32| {
        x -= pad;
        let at = (x, y);
        x -= text(
            canvas,
            &fonts.mono,
            SMALL,
            piece,
            at,
            SMALL_LINE,
            color,
            Align::End,
        );
        x -= pad;
    };
    match (row.flash, &row.choice, &row.trailing) {
        (Some(says), ..) => end(says, rgba(theme.primary, 1.0), 0.0),
        (None, Some(shown), _) => {
            end(CHEVRONS.1, muted, CHEVRON_PAD);
            end(shown, fg, 0.0);
            end(CHEVRONS.0, muted, CHEVRON_PAD);
        }
        (None, None, Some(trailing)) => end(trailing, muted, 0.0),
        (None, None, None) => {}
    }
}

/// A code to point a phone at: black on white in either theme, since that
/// is what a camera reads.
fn draw_qr(canvas: &Canvas, code: &QrBox, fonts: &Fonts, theme: &Theme) {
    let rect = skia(code.rect);
    canvas.draw_rrect(rounded(rect, QR_RADIUS), &fill(Color::WHITE));
    let mut ink = fill(Color::BLACK);
    // Squares that meet must meet exactly.
    ink.set_anti_alias(false);
    let size = code.code.size;
    let cell = QR / size as f32;
    let (left, top) = (rect.left() + QR_PAD, rect.top() + QR_PAD);
    for y in 0..size {
        // A run of dark squares is one rectangle.
        let mut x = 0;
        while x < size {
            let from = x;
            while x < size && code.code.dark(x, y) {
                x += 1;
            }
            if x > from {
                let run = Rect::from_ltrb(
                    left + from as f32 * cell,
                    top + y as f32 * cell,
                    left + x as f32 * cell,
                    top + (y + 1) as f32 * cell,
                );
                canvas.draw_rect(run, &ink);
            }
            x += 1;
        }
    }
    let muted = rgba(theme.fg_muted, 1.0);
    let mut y = rect.bottom() - code.note.len() as f32 * SMALL_LINE;
    for line in &code.note {
        text(
            canvas,
            &fonts.mono,
            SMALL,
            line,
            (code.note_x, y),
            SMALL_LINE,
            muted,
            Align::Start,
        );
        y += SMALL_LINE;
    }
}

fn draw_prompt(canvas: &Canvas, prompt: &PromptBox, fonts: &Fonts, theme: &Theme) {
    let rect = skia(prompt.rect);
    let rule = Rect::from_xywh(rect.left(), rect.top(), PROMPT_RULE, rect.height());
    canvas.draw_rect(rule, &fill(rgba(theme.blue, 1.0)));

    let field = skia(prompt.field);
    let muted = rgba(theme.fg_muted, 1.0);
    let mut y = rect.top() + PROMPT_PAD_TOP;
    for line in &prompt.label {
        text(
            canvas,
            &fonts.mono,
            SMALL,
            line,
            (field.left(), y),
            SMALL_LINE,
            muted,
            Align::Start,
        );
        y += SMALL_LINE;
    }

    // The field has the keys for as long as it is there.
    canvas.draw_rrect(rounded(field, FIELD_RADIUS), &fill(rgba(theme.bg, 1.0)));
    canvas.draw_rrect(
        rounded(field, FIELD_RADIUS),
        &stroke(rgba(theme.primary, 1.0), FOCUS),
    );
    let dots = "•".repeat(prompt.typed);
    let room = field.width() - 2.0 * (1.0 + FIELD_PAD_X);
    let run = width(&fonts.mono, TEXT, &dots);
    canvas.save();
    canvas.clip_rect(field.with_inset((1.0 + FIELD_PAD_X, 1.0)), None, true);
    // Typed past the field's end, the caret stays in sight.
    let x = field.left() + 1.0 + FIELD_PAD_X - (run + CARET - room).max(0.0);
    let top = field.top() + (field.height() - LINE) / 2.0;
    let fg = rgba(theme.fg, 1.0);
    text(
        canvas,
        &fonts.mono,
        TEXT,
        &dots,
        (x, top),
        LINE,
        fg,
        Align::Start,
    );
    let caret = Rect::from_xywh(x + run, field.center_y() - TEXT * 0.6, CARET, TEXT * 1.2);
    canvas.draw_rect(caret, &fill(fg));
    canvas.restore();

    let mut y = field.bottom() + PROMPT_GAP;
    for line in &prompt.error {
        let red = rgba(theme.red, 1.0);
        text(
            canvas,
            &fonts.mono,
            SMALL,
            line,
            (field.left(), y),
            SMALL_LINE,
            red,
            Align::Start,
        );
        y += SMALL_LINE;
    }
}
