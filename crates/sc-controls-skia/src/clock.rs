//! The clock's drawer: the time, this month's calendar, the time elsewhere
//! and the way out.

use sc_controls_shell::clock::metrics::*;
use sc_controls_shell::clock::Layout;
use sc_controls_shell::metrics::*;
use sc_skia::{fill, rgba};
use skia_safe::{Canvas, Rect};

use crate::drawer::{enter, keys, leave, rounded, skia};
use crate::text::{baseline, draw as text, spaced, Align};
use crate::theme::wash;
use crate::{Fonts, Theme};

/// Paints `layout` with its top left at the canvas's origin. `entering` is
/// the opening's offset and opacity, from
/// [`sc_controls_shell::clock::Clock::entering`].
pub fn clock(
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
    let faint = rgba(theme.fg_faint, 1.0);
    let (left, right) = (PAD + INSET, layout.width - PAD - INSET);

    // The seconds are muted, so the hour and minute read first.
    let mut x = left;
    for (digits, color) in [(&layout.time, fg), (&layout.seconds, muted)] {
        x += spaced(
            canvas,
            &fonts.mono,
            TIME,
            digits,
            (x, layout.time_y),
            TIME_LINE,
            color,
            Align::Start,
            TIME_SPACING,
        );
    }

    text(
        canvas,
        &fonts.sans_semibold,
        TITLE,
        &layout.month,
        (left, layout.month_y),
        MONTH_LINE,
        fg,
        Align::Start,
    );
    // Today's week, in small print on the month's baseline.
    let drop =
        baseline(&fonts.sans_semibold, TITLE, MONTH_LINE) - baseline(&fonts.mono, SMALL, NOTE_LINE);
    text(
        canvas,
        &fonts.mono,
        SMALL,
        &layout.week,
        (right, layout.month_y + drop),
        NOTE_LINE,
        muted,
        Align::End,
    );

    for (rect, name) in &layout.names {
        spaced(
            canvas,
            &fonts.sans,
            DAY_NAME,
            name,
            (rect.x + rect.w / 2.0, rect.y),
            rect.h,
            muted,
            Align::Centre,
            DAY_NAME_SPACING,
        );
    }
    for (rect, number) in &layout.numbers {
        text(
            canvas,
            &fonts.mono,
            SMALL,
            number,
            (rect.x + WEEK_INSET, rect.y),
            rect.h,
            faint,
            Align::Start,
        );
    }
    for day in &layout.days {
        let color = match (day.today, day.out) {
            (true, _) => {
                let cell = rounded(skia(day.rect), RADIUS);
                canvas.draw_rrect(cell, &fill(rgba(theme.primary, 1.0)));
                rgba(theme.surface, 1.0)
            }
            (false, true) => faint,
            (false, false) => fg,
        };
        text(
            canvas,
            &fonts.mono,
            TEXT,
            &day.day,
            (day.rect.x + day.rect.w / 2.0, day.rect.y),
            day.rect.h,
            color,
            Align::Centre,
        );
    }

    if let Some((y, says)) = layout.warning {
        text(
            canvas,
            &fonts.mono,
            SMALL,
            says,
            (left, y),
            NOTE_LINE,
            rgba(theme.amber, 1.0),
            Align::Start,
        );
    }
    if let Some(zones) = &layout.zones {
        let rule = Rect::from_xywh(PAD, zones.rule, layout.width - 2.0 * PAD, 1.0);
        canvas.draw_rect(rule, &fill(rgba(theme.fg, wash::SEAM)));
        for line in &zones.lines {
            text(
                canvas,
                &fonts.mono,
                ZONE,
                &line.name,
                (left, line.y),
                ZONE_LINE,
                fg,
                Align::Start,
            );
            // Small print in a line of its own height, from the same top.
            text(
                canvas,
                &fonts.mono,
                SMALL,
                &line.time,
                (right, line.y),
                NOTE_LINE,
                muted,
                Align::End,
            );
        }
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
