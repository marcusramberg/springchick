//! The drawer: a title, a switch, the rows, a status line and the keys.

use sc_controls_model::{Shape, Tone};
use sc_controls_shell::metrics::*;
use sc_controls_shell::{
    ChartBox, CodeLine, Grade, Hint, Item, Key, Layout, MeterBox, PadKey, PromptBox, QrBox, RowBox,
    SwitchRow,
};
use sc_fingerprint::mark::{self, Mark, REACH};
use sc_skia::{fill, rgba, stroke};
use skia_safe::gradient::{shaders, Colors, Gradient, Interpolation};
use skia_safe::{
    paint, BlendMode, BlurStyle, Canvas, Color, Color4f, MaskFilter, Paint, PathBuilder,
    PathEffect, RRect, Rect, TileMode,
};

use crate::text::{draw as text, width, Align};
use crate::theme::wash;
use crate::{Fonts, Theme};

const SHADOW_DY: f32 = 18.0;
const SHADOW_SIGMA: f32 = 20.0;
const SHADOW_ALPHA: f32 = 0.3;
/// The focus ring round the prompt's field, astride its edge.
const FOCUS: f32 = 2.0;
const CARET: f32 = 1.0;
/// The ridges reach further up from their middle than down.
const MARK_DROP: f32 = 0.15;

pub(crate) fn skia(r: sc_controls_shell::Rect) -> Rect {
    Rect::from_xywh(r.x, r.y, r.w, r.h)
}

pub(crate) fn rounded(r: Rect, radius: f32) -> RRect {
    RRect::new_rect_xy(r, radius, radius)
}

fn tone(tone: Option<Tone>, theme: &Theme) -> Color {
    let rgb = match tone {
        None => theme.fg_muted,
        Some(Tone::Progress) => theme.blue,
        Some(Tone::Attention) => theme.amber,
        Some(Tone::Failed) => theme.red,
        Some(Tone::Done) => theme.positive,
    };
    rgba(rgb, 1.0)
}

/// Starts a drawer's sheet, as far in as `entering` has it. [`leave`] ends it.
pub(crate) fn enter(
    canvas: &Canvas,
    (width, height): (f32, f32),
    theme: &Theme,
    scale: f32,
    (dx, alpha): (f32, f32),
) {
    canvas.save();
    canvas.scale((scale, scale));
    canvas.translate((dx, 0.0));
    if alpha < 1.0 {
        canvas.save_layer_alpha_f(None, alpha);
    }

    let hairline = rgba(theme.fg, wash::HAIRLINE);
    let frame = Rect::from_wh(width, height);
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
}

pub(crate) fn leave(canvas: &Canvas, (_, alpha): (f32, f32)) {
    if alpha < 1.0 {
        canvas.restore();
    }
    canvas.restore();
}

/// The keys and what they do, under a hairline at `rule`. Neither where
/// there are no keys to press.
pub(crate) fn keys(
    canvas: &Canvas,
    rule: f32,
    keys: &[Hint],
    width: f32,
    fonts: &Fonts,
    theme: &Theme,
) {
    if keys.is_empty() {
        return;
    }
    canvas.draw_rect(
        Rect::from_xywh(PAD, rule, width - 2.0 * PAD, 1.0),
        &fill(rgba(theme.fg, wash::HAIRLINE)),
    );
    for hint in keys {
        let at = (hint.x, hint.y);
        let w = text(
            canvas,
            &fonts.mono,
            SMALL,
            &hint.key,
            at,
            SMALL_LINE,
            rgba(theme.fg, 1.0),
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
            rgba(theme.fg_muted, 1.0),
            Align::Start,
        );
    }
}

/// Paints `layout` with its top left at the canvas's origin. `entering` is
/// the opening's offset and opacity, from [`sc_controls_shell::Shell::entering`].
pub fn drawer(
    canvas: &Canvas,
    layout: &Layout,
    fonts: &Fonts,
    theme: &Theme,
    scale: f32,
    entering: (f32, f32),
) {
    enter(
        canvas,
        (layout.width, layout.height),
        theme,
        scale,
        entering,
    );
    let fg = rgba(theme.fg, 1.0);
    let muted = rgba(theme.fg_muted, 1.0);
    let inner = layout.width - 2.0 * PAD;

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
            Item::Meter(meter) => (meter.rect.y, meter.rect.bottom()),
            Item::Chart(chart) => (chart.rect.y, chart.rect.bottom()),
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
            Item::Row(row) => self::row(canvas, row, fonts, theme),
            Item::Meter(meter) => draw_meter(canvas, meter, fonts, theme),
            Item::Chart(chart) => draw_chart(canvas, chart, fonts, theme),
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
    keys(
        canvas,
        layout.rule,
        &layout.keys,
        layout.width,
        fonts,
        theme,
    );
    leave(canvas, entering);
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

pub fn row(canvas: &Canvas, row: &RowBox, fonts: &Fonts, theme: &Theme) {
    let rect = skia(row.rect);
    let wash = match (row.selected, row.hover) {
        (true, _) => Some(wash::OFF),
        (false, true) => Some(wash::HOVER),
        (false, false) => None,
    };
    if let Some(alpha) = wash {
        canvas.draw_rrect(rounded(rect, RADIUS), &fill(rgba(theme.fg, alpha)));
    }
    let centre = (rect.left() + ROW_PAD_X + MARK / 2.0, rect.center_y());
    if let Some(marker) = row.marker {
        let color = match marker.tone {
            None => rgba(theme.fg, wash::IDLE),
            tone => self::tone(tone, theme),
        };
        let r = MARK_DOT / 2.0;
        let paint = if marker.hollow {
            stroke(color, MARK_RING)
        } else {
            fill(color)
        };
        let inset = if marker.hollow { MARK_RING / 2.0 } else { 0.0 };
        match marker.shape {
            Shape::Round => canvas.draw_circle(centre, r - inset, &paint),
            Shape::Square => canvas.draw_rect(
                Rect::from_xywh(centre.0 - r, centre.1 - r, MARK_DOT, MARK_DOT)
                    .with_inset((inset, inset)),
                &paint,
            ),
        };
    } else if row.mark {
        canvas.draw_circle(centre, MARK_DOT / 2.0, &fill(rgba(theme.positive, 1.0)));
    }

    let lines = LINE + if row.sub.is_some() { SMALL_LINE } else { 0.0 };
    let top = rect.top() + (rect.height() - lines) / 2.0;
    let x = rect.left() + ROW_PAD_X + MARK + ROW_GAP;
    let fg = rgba(theme.fg, 1.0);
    let muted = rgba(theme.fg_muted, 1.0);
    let named = match &row.icon {
        Some(icon) => {
            canvas.save();
            canvas.translate((x, top + (LINE - ICON) / 2.0));
            crate::icons::app(canvas, icon, muted);
            canvas.restore();
            x + ICON + ICON_GAP
        }
        None => x,
    };
    text(
        canvas,
        &fonts.mono,
        TEXT,
        &row.name,
        (named, top),
        LINE,
        fg,
        Align::Start,
    );
    // A choice picked and not yet applied is drawn as waiting.
    let amber = rgba(theme.amber, 1.0);
    if let Some(sub) = &row.sub {
        let color = match row.tone {
            _ if row.pending => amber,
            None => muted,
            tone => self::tone(tone, theme),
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
    // What the row ends in: a done word, its choice, its key or trailing text.
    let y = rect.center_y() - SMALL_LINE / 2.0;
    if let (None, None, Some((key, boxed))) = (row.flash, &row.choice, &row.key) {
        key_box(canvas, key, *boxed, theme.fg_muted, fonts, theme);
        return;
    }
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
    if let (None, None, Some(age)) = (row.flash, &row.choice, &row.age) {
        let right = rect.right() - ROW_PAD_X;
        let at = |line: f32| (right, top + line + (LINE - SMALL_LINE) / 2.0);
        text(
            canvas,
            &fonts.mono,
            SMALL,
            age,
            at(0.0),
            SMALL_LINE,
            muted,
            Align::End,
        );
        if let Some(trailing) = &row.trailing {
            let at = (right, top + LINE);
            text(
                canvas,
                &fonts.mono,
                SMALL,
                trailing,
                at,
                SMALL_LINE,
                muted,
                Align::End,
            );
        }
        return;
    }
    match (row.flash, &row.choice, &row.trailing) {
        (Some(says), ..) => end(says, rgba(theme.primary, 1.0), 0.0),
        (None, Some(shown), _) => {
            let (ink, chevrons) = if row.pending {
                (amber, amber)
            } else {
                (fg, muted)
            };
            end(CHEVRONS.1, chevrons, CHEVRON_PAD);
            end(shown, ink, 0.0);
            end(CHEVRONS.0, chevrons, CHEVRON_PAD);
        }
        (None, None, Some(trailing)) => end(trailing, muted, 0.0),
        (None, None, None) => {}
    }
}

/// The name of a key, in its box.
pub fn key_box(
    canvas: &Canvas,
    key: &str,
    rect: sc_controls_shell::Rect,
    ink: u32,
    fonts: &Fonts,
    theme: &Theme,
) {
    let rect = skia(rect);
    let line = stroke(rgba(theme.fg, wash::OFF), 1.0);
    canvas.draw_rrect(
        rounded(rect.with_inset((0.5, 0.5)), KEY_RADIUS - 0.5),
        &line,
    );
    text(
        canvas,
        &fonts.mono,
        KEY_TEXT,
        key,
        (rect.center_x(), rect.top() + 1.0),
        KEY_LINE,
        rgba(ink, 1.0),
        Align::Centre,
    );
}

fn draw_meter(canvas: &Canvas, meter: &MeterBox, fonts: &Fonts, theme: &Theme) {
    let rect = skia(meter.rect);
    let bar = skia(meter.bar);
    let muted = rgba(theme.fg_muted, 1.0);
    let top = rect.top() + ROW_PAD_Y;
    let wash = match (meter.selected, meter.hover) {
        (true, _) => Some(wash::OFF),
        (false, true) => Some(wash::HOVER),
        (false, false) => None,
    };
    if let Some(alpha) = wash {
        canvas.draw_rrect(rounded(rect, RADIUS), &fill(rgba(theme.fg, alpha)));
    }
    text(
        canvas,
        &fonts.mono,
        TEXT,
        &meter.name,
        (bar.left(), top),
        LINE,
        rgba(theme.fg, 1.0),
        Align::Start,
    );
    if let Some(trailing) = &meter.trailing {
        let at = (rect.right() - ROW_PAD_X, top);
        text(
            canvas,
            &fonts.mono,
            SMALL,
            trailing,
            at,
            SMALL_LINE,
            if meter.over {
                rgba(theme.amber, 1.0)
            } else {
                muted
            },
            Align::End,
        );
    }

    canvas.draw_rrect(rounded(bar, METER_RADIUS), &fill(rgba(theme.fg, wash::OFF)));
    let ink = match (meter.slider, meter.grade) {
        _ if meter.over => rgba(theme.amber, 1.0),
        (true, _) if meter.muted => rgba(theme.fg, wash::OFF),
        (true, _) => rgba(theme.fg, wash::LIT),
        (false, Grade::Low) => rgba(theme.red, 1.0),
        (false, Grade::Fair) => rgba(theme.amber, 1.0),
        (false, Grade::Good) => rgba(theme.positive, 1.0),
    };
    let filled = Rect::from_xywh(
        bar.left(),
        bar.top(),
        bar.width() * meter.level,
        bar.height(),
    );
    canvas.draw_rrect(rounded(filled, METER_RADIUS), &fill(ink));

    if let Some(sub) = &meter.sub {
        // Small print on a line as tall as the name's, on the baseline
        // the name's text would have there.
        let at = (
            bar.left(),
            bar.bottom() + METER_BOTTOM + (TEXT - SMALL) * 0.375,
        );
        text(
            canvas,
            &fonts.mono,
            SMALL,
            sub,
            at,
            LINE,
            tone(meter.tone.filter(|t| *t != Tone::Progress), theme),
            Align::Start,
        );
    }
}

fn draw_chart(canvas: &Canvas, chart: &ChartBox, fonts: &Fonts, theme: &Theme) {
    let plot = skia(chart.plot);
    let (w, h) = CHART;
    let points = &chart.chart.points;
    let at = |(along, up, _): &(f32, f32, bool)| (along * w, h - up * h);
    let ghost = rgba(theme.fg, wash::GHOST);
    let blue = rgba(theme.blue, 1.0);

    canvas.save();
    canvas.translate((plot.left(), plot.top()));
    canvas.scale((plot.width() / w, plot.width() / w));

    let mut guide = stroke(ghost, 1.0);
    guide.set_path_effect(PathEffect::dash(&[CHART_DASH.0, CHART_DASH.1], 0.0));
    canvas.draw_line((0.0, h / 2.0), (w, h / 2.0), &guide);
    for skip in &chart.chart.skips {
        let tick = stroke(rgba(theme.fg, wash::OFF), 1.0);
        canvas.draw_line((skip * w, 0.0), (skip * w, h), &tick);
    }

    if let Some((first, rest)) = points.split_first() {
        let mut line = PathBuilder::new();
        line.move_to(at(first));
        for point in rest {
            line.line_to(at(point));
        }
        let mut area = line.clone();
        area.line_to((w, h)).line_to((0.0, h)).close();
        canvas.draw_path(&area.detach(), &fill(ghost));
        let mut ink = stroke(rgba(theme.fg, wash::LIT), CHART_LINE);
        ink.set_stroke_join(paint::Join::Round);
        canvas.draw_path(&line.detach(), &ink);
    }
    // A stretch is charging when both its ends are.
    let mut charging = stroke(blue, CHART_LINE);
    charging.set_stroke_cap(paint::Cap::Round);
    for pair in points.windows(2) {
        if pair[0].2 && pair[1].2 {
            canvas.draw_line(at(&pair[0]), at(&pair[1]), &charging);
        }
    }
    if let Some(now) = points.last() {
        let color = if now.2 { blue } else { rgba(theme.fg, 1.0) };
        canvas.draw_circle(at(now), CHART_DOT, &fill(color));
    }
    canvas.restore();

    let muted = rgba(theme.fg_muted, 1.0);
    for (words, x, align) in [
        (chart.chart.since.as_str(), plot.left(), Align::Start),
        (AXIS_NOW, plot.right(), Align::End),
    ] {
        text(
            canvas,
            &fonts.mono,
            AXIS,
            words,
            (x, chart.axis),
            AXIS_LINE,
            muted,
            align,
        );
    }
}

/// A code for a phone: black on white in either theme, as a camera reads it.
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
    let rule = Rect::from_xywh(rect.left(), rect.top(), PROMPT_RULE, prompt.rule);
    canvas.draw_rect(rule, &fill(rgba(theme.blue, 1.0)));

    let left = rect.left() + PROMPT_RULE + PROMPT_PAD_X;
    let muted = rgba(theme.fg_muted, 1.0);
    let mut y = rect.top() + PROMPT_PAD_TOP;
    for line in &prompt.label {
        text(
            canvas,
            &fonts.mono,
            SMALL,
            line,
            (left, y),
            SMALL_LINE,
            muted,
            Align::Start,
        );
        y += SMALL_LINE;
    }
    if let Some(field) = prompt.field {
        let dots = "•".repeat(prompt.typed);
        self::field(canvas, field, &dots, Some(&dots), None, 0.0, fonts, theme);
        y = field.bottom();
    } else if let Some(code) = &prompt.code {
        draw_code(canvas, code, fonts, theme);
        y = code.y + CODE_LINE;
    } else if let Some((mark, says)) = &prompt.sensor {
        sensor(canvas, *mark, says, fonts, theme);
        y = mark.bottom();
    }

    let mut y = y + PROMPT_GAP;
    for line in &prompt.error {
        let red = rgba(theme.red, 1.0);
        text(
            canvas,
            &fonts.mono,
            SMALL,
            line,
            (left, y),
            SMALL_LINE,
            red,
            Align::Start,
        );
        y += SMALL_LINE;
    }
    for key in &prompt.pad {
        draw_pad_key(canvas, key, rect, fonts, theme);
    }
    for word in &prompt.words {
        let rect = skia(word.rect);
        text(
            canvas,
            &fonts.mono,
            TEXT,
            &word.label,
            (rect.left(), rect.center_y() - LINE / 2.0),
            LINE,
            rgba(theme.primary, 1.0),
            Align::Start,
        );
    }
}

/// The finger's mark in `rect`, and what to do beside it.
pub fn sensor(
    canvas: &Canvas,
    rect: sc_controls_shell::Rect,
    says: &str,
    fonts: &Fonts,
    theme: &Theme,
) {
    let rect = skia(rect);
    let ink = rgba(theme.primary, 1.0);
    let mark = Mark {
        x: rect.center_x(),
        y: rect.center_y() + MARK_DROP * rect.height(),
        unit: rect.height() / (2.0 * REACH),
        ring: None,
    };
    mark::draw(canvas, mark, ink, ink, 0.0);
    text(
        canvas,
        &fonts.mono,
        TEXT,
        says,
        (rect.right() + SENSOR_GAP, rect.center_y() - LINE / 2.0),
        LINE,
        rgba(theme.fg, 1.0),
        Align::Start,
    );
}

fn draw_pad_key(canvas: &Canvas, key: &PadKey, foot: Rect, fonts: &Fonts, theme: &Theme) {
    let rect = skia(key.rect);
    let (size, ink) = match key.key {
        Key::Char(_) => (PAD_DIGIT, theme.fg),
        Key::Escape => (TEXT, theme.fg),
        _ => (TEXT, theme.fg_muted),
    };
    if key.key == Key::Escape {
        let y = rect.top() - PAD_FOOT / 2.0;
        let line = Rect::from_xywh(foot.left(), y, foot.width(), 1.0);
        canvas.draw_rect(line, &fill(rgba(theme.fg, wash::HAIRLINE)));
    } else {
        let face = rgba(theme.fg, wash::PAD);
        canvas.draw_rrect(rounded(rect, PAD_RADIUS), &fill(face));
    }
    text(
        canvas,
        &fonts.mono,
        size,
        &key.label,
        (rect.center_x(), rect.center_y() - LINE / 2.0),
        LINE,
        rgba(ink, 1.0),
        Align::Centre,
    );
}

/// Where a field's text starts. Typed past the field's end, the caret stays in
/// sight. `run`: how wide what is left of the caret is.
pub fn field_start(field: sc_controls_shell::Rect, run: f32, kept: f32) -> f32 {
    let room = field.w - 2.0 * (1.0 + FIELD_PAD_X) - kept;
    field.x + 1.0 + FIELD_PAD_X - (run + CARET - room).max(0.0)
}

/// `before`: what is left of the caret, in the field that has the keys.
/// `picked`: what is left of the selection, and what is left of its end.
/// `kept`: free of text at its right end.
#[allow(clippy::too_many_arguments)]
pub fn field(
    canvas: &Canvas,
    field: sc_controls_shell::Rect,
    says: &str,
    before: Option<&str>,
    picked: Option<[&str; 2]>,
    kept: f32,
    fonts: &Fonts,
    theme: &Theme,
) {
    let run = before.map_or(0.0, |before| width(&fonts.mono, TEXT, before));
    let x = field_start(field, run, kept);
    let field = skia(field);
    canvas.draw_rrect(rounded(field, FIELD_RADIUS), &fill(rgba(theme.bg, 1.0)));
    let edge = match before {
        Some(_) => stroke(rgba(theme.primary, 1.0), FOCUS),
        None => stroke(rgba(theme.fg, wash::HAIRLINE), 1.0),
    };
    canvas.draw_rrect(rounded(field, FIELD_RADIUS), &edge);
    let mut inside = field.with_inset((1.0 + FIELD_PAD_X, 1.0));
    inside.right -= kept;
    canvas.save();
    canvas.clip_rect(inside, None, true);
    let top = field.top() + (field.height() - LINE) / 2.0;
    if let Some([from, to]) = picked.map(|ends| ends.map(|end| width(&fonts.mono, TEXT, end))) {
        let picked = Rect::from_xywh(x + from, top, to - from, LINE);
        canvas.draw_rect(picked, &fill(rgba(theme.primary, wash::IDLE)));
    }
    let fg = rgba(theme.fg, 1.0);
    text(
        canvas,
        &fonts.mono,
        TEXT,
        says,
        (x, top),
        LINE,
        fg,
        Align::Start,
    );
    if before.is_some() {
        let caret = Rect::from_xywh(x + run, field.center_y() - TEXT * 0.6, CARET, TEXT * 1.2);
        canvas.draw_rect(caret, &fill(fg));
    }
    canvas.restore();
}

/// A code, large; the digits typed so far on the other device in full ink.
fn draw_code(canvas: &Canvas, code: &CodeLine, fonts: &Fonts, theme: &Theme) {
    let (fg, faint) = (rgba(theme.fg, 1.0), rgba(theme.fg_faint, 1.0));
    let mut x = code.x;
    let mut digits = 0;
    let mut buf = [0; 4];
    for c in code.text.chars() {
        let glyph = c.encode_utf8(&mut buf);
        let color = match code.entered {
            Some(entered) if c.is_ascii_alphanumeric() => {
                digits += 1;
                if digits <= entered {
                    fg
                } else {
                    faint
                }
            }
            _ => fg,
        };
        text(
            canvas,
            &fonts.mono,
            CODE,
            glyph,
            (x, code.y),
            CODE_LINE,
            color,
            Align::Start,
        );
        x += width(&fonts.mono, CODE, glyph);
    }
}
