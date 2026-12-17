//! What a phone's recents say besides their cards and their toolbar: a line
//! under the rail's bar for the workspace in front, and, in the outline of
//! the empty workspace, the Rex sessions that run with no client here, to
//! attach by a tap. A wide output has the rail's dots and the omnibar for
//! both.

use std::time::Instant;

use sc_config::style::rail::BAR_PAD;
use sc_config::Theme;
use sc_layout::Rect;
use sc_rex::link::Tone;
use skia_safe::{paint::Style, Canvas, Font, Paint, PathEffect, RRect};

use crate::omnibar_draw::{measure, text};
use crate::skia_gl::argb;
use crate::state::State;
use crate::ui_state::UiState;

/// The heading's line, this far under the rail's bar, logical px.
const HEAD_TOP: f32 = 8.0;
const HEAD_LINE: f32 = 28.0;
const TEXT: f32 = 12.0;
/// The attach list in the empty workspace's outline: its padding, its
/// heading's line, a session's row, and the box around the rows.
const LIST_PAD: f32 = 12.0;
const ROW: f32 = 44.0;
const BOX_PAD: f32 = 4.0;
const BOX_RADIUS: f32 = 6.0;
/// The sessions listed; the omnibar's attach mode has them all.
const LISTED: usize = 4;

/// A session to attach, as its row says it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Detached {
    pub id: String,
    pub name: String,
    pub host: String,
    pub blocks: usize,
}

/// What the recents say this frame. Rects are physical px.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RecentsView {
    /// The heading's line, across the output.
    pub head: Rect,
    /// The workspace in front, counted from 1.
    pub number: usize,
    /// Its name; empty when it has none.
    pub name: String,
    /// Where it runs and how: `local`, or a session's machine and link.
    pub meta: String,
    pub tone: Option<Tone>,
    /// The empty workspace's outline while that is the one in front, and the
    /// sessions listed in it.
    pub list: Option<(Rect, Vec<Detached>)>,
    /// Fades with the deck's entrance, and out towards the overview.
    pub alpha: f32,
}

/// The attach heading's line and each listed session's row, in `outline`.
pub(crate) fn list_rows(outline: Rect, sessions: usize, scale: f32) -> (Rect, Vec<Rect>) {
    let s = |v: f32| v * scale;
    let line = |i: usize| Rect {
        x: outline.x + s(LIST_PAD),
        y: outline.y + s(LIST_PAD + HEAD_LINE + BOX_PAD) + s(ROW) * i as f32,
        w: outline.w - 2.0 * s(LIST_PAD),
        h: s(ROW),
    };
    let heading = Rect {
        y: outline.y + s(LIST_PAD),
        h: s(HEAD_LINE),
        ..line(0)
    };
    (heading, (0..sessions.min(LISTED)).map(line).collect())
}

/// The listed session whose row (`x`, `y`) is on.
pub(crate) fn list_row_at(
    outline: Rect,
    sessions: usize,
    scale: f32,
    x: f32,
    y: f32,
) -> Option<usize> {
    let (_, rows) = list_rows(outline, sessions, scale);
    rows.iter().position(|row| row.contains(x, y))
}

fn tone_rgb(tone: Option<Tone>, theme: &Theme) -> u32 {
    tone.map_or(theme.muted, |tone| crate::columns::tone_colour(tone, theme))
}

pub(crate) fn draw(canvas: &Canvas, view: &RecentsView, font: &Font, theme: Theme, scale: f32) {
    if view.alpha <= 0.0 {
        return;
    }
    let s = |v: f32| v * scale;
    let font = font.with_size(s(TEXT)).unwrap_or_else(|| font.clone());
    canvas.save_layer_alpha_f(None, view.alpha.min(1.0));
    let head = view.head;
    let mut x = head.x + s(BAR_PAD);
    x = text(
        canvas,
        &font,
        &format!("{:02}", view.number),
        x,
        head.y,
        head.h,
        theme.accent,
    );
    text(
        canvas,
        &font,
        &view.name,
        x + s(8.0),
        head.y,
        head.h,
        theme.foreground,
    );
    let meta_x = head.x + head.w - s(BAR_PAD) - measure(&font, &view.meta);
    let meta = tone_rgb(view.tone, &theme);
    text(canvas, &font, &view.meta, meta_x, head.y, head.h, meta);

    if let Some((outline, sessions)) = view.list.as_ref().filter(|(_, s)| !s.is_empty()) {
        let (heading, rows) = list_rows(*outline, sessions.len(), scale);
        text(
            canvas,
            &font,
            "attach…",
            heading.x,
            heading.y,
            heading.h,
            theme.muted,
        );
        if let (Some(first), Some(last)) = (rows.first(), rows.last()) {
            let around = skia_safe::Rect::from_ltrb(
                first.x,
                first.y - s(BOX_PAD),
                first.x + first.w,
                last.y + last.h + s(BOX_PAD),
            );
            let mut dashed = Paint::default();
            dashed.set_anti_alias(true);
            dashed.set_style(Style::Stroke);
            dashed.set_stroke_width(scale);
            dashed.set_color(argb(255, theme.dim));
            dashed.set_path_effect(PathEffect::dash(&[s(4.0), s(3.0)], 0.0));
            canvas.draw_rrect(
                RRect::new_rect_xy(around, s(BOX_RADIUS), s(BOX_RADIUS)),
                &dashed,
            );
        }
        for (row, session) in rows.iter().zip(sessions) {
            let blocks = sc_omnibar::plural(session.blocks, "block");
            let blocks_x = row.x + row.w - s(8.0) - measure(&font, &blocks);
            canvas.save();
            let room = skia_safe::Rect::from_ltrb(row.x, row.y, blocks_x - s(8.0), row.y + row.h);
            canvas.clip_rect(room, None, None);
            let x = text(
                canvas,
                &font,
                &session.name,
                row.x + s(8.0),
                row.y,
                row.h,
                theme.foreground,
            );
            text(
                canvas,
                &font,
                &session.host,
                x + s(10.0),
                row.y,
                row.h,
                theme.muted,
            );
            canvas.restore();
            text(canvas, &font, &blocks, blocks_x, row.y, row.h, theme.muted);
        }
    }
    canvas.restore();
}

impl State {
    /// The empty workspace's outline while it is the one in front of a
    /// phone's deck, physical px.
    fn recents_outline(&self) -> Option<Rect> {
        self.foot_rect()?;
        let UiState::Switcher { rows, row, .. } = &self.ui else {
            return None;
        };
        rows.get(*row).filter(|r| r.cards.is_empty())?;
        let (w, h) = self.output_size_f();
        let view = self.ui.deck_view(self.deck_mirror, self.card_radius)?;
        let (_, ghost) = view.ghosts((w, h)).into_iter().find(|(j, _)| j == row)?;
        let (gw, gh) = (w * ghost.scale, h * ghost.scale);
        Some(Rect {
            x: ghost.center_x - gw / 2.0,
            y: ghost.center_y - gh / 2.0,
            w: gw,
            h: gh,
        })
    }

    /// The sessions a phone's recents list to attach.
    fn recents_detached(&self) -> Vec<Detached> {
        let detached = self.rex_sessions().into_iter().filter(|s| !s.attached);
        let row = |s: sc_omnibar::Session| Detached {
            host: s.machine().to_string(),
            id: s.id,
            name: s.name,
            blocks: s.blocks,
        };
        detached.take(LISTED).map(row).collect()
    }

    /// What a phone's recents say this frame.
    pub(crate) fn recents_view(&self, now: Instant) -> Option<RecentsView> {
        let bar = self.rail_rect().filter(|_| self.foot_rect().is_some())?;
        let UiState::Switcher {
            row, zoom, enter, ..
        } = &self.ui
        else {
            return None;
        };
        let scale = self.dpi as f32;
        let (name, meta, tone) = match self.rex_heading(*row, now) {
            Some(heading) => heading,
            None => {
                let names = self.workspaces.names();
                let name = names.get(*row).cloned().unwrap_or_default();
                (name, "local".to_string(), None)
            }
        };
        let outline = self.recents_outline();
        Some(RecentsView {
            head: Rect {
                x: 0.0,
                y: bar.h + HEAD_TOP * scale,
                w: bar.w,
                h: HEAD_LINE * scale,
            },
            number: row + 1,
            name,
            meta,
            tone,
            list: outline.map(|outline| (outline, self.recents_detached())),
            alpha: (enter.value * (1.0 - zoom.value)).clamp(0.0, 1.0),
        })
    }

    /// The detached session whose row in the recents' list a press is on.
    pub(crate) fn recents_session_at(&self, x: f32, y: f32) -> Option<String> {
        let outline = self.recents_outline()?;
        let sessions = self.recents_detached();
        let at = list_row_at(outline, sessions.len(), self.dpi as f32, x, y)?;
        sessions.into_iter().nth(at).map(|s| s.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUTLINE: Rect = Rect {
        x: 300.0,
        y: 400.0,
        w: 720.0,
        h: 1560.0,
    };

    #[test]
    fn the_sessions_to_attach_are_rows_a_finger_picks_under_their_heading() {
        let (heading, rows) = list_rows(OUTLINE, 2, 3.0);
        assert_eq!((heading.x, heading.y), (336.0, 436.0));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].y, heading.y + heading.h + 12.0);
        assert_eq!((rows[0].h, rows[1].y - rows[0].y), (132.0, 132.0));
        assert_eq!(rows[0].w, 720.0 - 72.0);
        let at = |x, y| list_row_at(OUTLINE, 2, 3.0, x, y);
        assert_eq!(at(400.0, rows[0].y + 1.0), Some(0));
        assert_eq!(at(400.0, rows[1].y + 100.0), Some(1));
        assert_eq!(at(400.0, heading.y + 1.0), None);
        assert_eq!(at(400.0, rows[1].y + 133.0), None);
        assert_eq!(at(310.0, rows[0].y + 1.0), None);
    }

    #[test]
    fn no_more_sessions_are_listed_than_the_outline_holds() {
        let (_, rows) = list_rows(OUTLINE, 9, 3.0);
        assert_eq!(rows.len(), LISTED);
        let last = rows.last().unwrap();
        assert!(last.y + last.h < OUTLINE.y + OUTLINE.h / 2.0 - 0.115 * OUTLINE.w);
        assert_eq!(
            list_row_at(OUTLINE, 9, 3.0, 400.0, last.y + last.h + 1.0),
            None
        );
    }
}
