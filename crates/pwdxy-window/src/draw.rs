use sc_controls_skia::parts::{self, wash};
use sc_controls_skia::{Fonts, Theme};
use sc_skia::{fill, rgba};
use skia_safe::{Canvas, Color, Rect};

use crate::layout::{Face, Ink, Picture, Piece};

/// As a terminal beside it is.
const SOLID: f32 = 0.95;
/// Small print on the selected row, so much of the way to plain ink.
const LIFTED: f32 = 0.3;

fn mixed(from: u32, to: u32, by: f32) -> u32 {
    let channel = |shift: u32| {
        let at = |rgb: u32| (rgb >> shift & 0xff) as f32;
        ((at(from) + (at(to) - at(from)) * by).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

pub fn draw(canvas: &Canvas, picture: &Picture, fonts: &Fonts, theme: &Theme, scale: f32) {
    canvas.reset_matrix();
    canvas.clear(rgba(theme.surface, if picture.phone { 1.0 } else { SOLID }));
    canvas.scale((scale, scale));
    let ink = |ink: Ink| -> Color {
        match ink {
            Ink::Fg => rgba(theme.fg, 1.0),
            Ink::Muted => rgba(theme.fg_muted, 1.0),
            Ink::Primary => rgba(theme.primary, 1.0),
            Ink::Red => rgba(theme.red, 1.0),
            Ink::Blue => rgba(theme.blue, 1.0),
            Ink::Hairline => rgba(theme.fg, wash::HAIRLINE),
            Ink::Off => rgba(theme.fg, wash::OFF),
            Ink::Picked => rgba(theme.primary, wash::IDLE),
        }
    };
    let selected = Theme {
        fg_muted: mixed(theme.fg_muted, theme.fg, LIFTED),
        ..*theme
    };
    let mut clipped = false;
    for piece in &picture.pieces {
        match piece {
            Piece::Text {
                face,
                says,
                at,
                ink: colour,
                align,
            } => {
                let (size, line) = face.metrics();
                let typeface = match face {
                    Face::Text | Face::Small => &fonts.mono,
                    Face::Section => &fonts.sans,
                    Face::Title => &fonts.sans_semibold,
                };
                parts::text(
                    canvas,
                    typeface,
                    size,
                    says,
                    *at,
                    line,
                    ink(*colour),
                    *align,
                );
            }
            Piece::Row(row) => {
                let theme = if row.selected { &selected } else { theme };
                parts::row(canvas, row, fonts, theme);
            }
            Piece::Fill(rect, colour) => {
                let rect = Rect::from_xywh(rect.x, rect.y, rect.w, rect.h);
                canvas.draw_rect(rect, &fill(ink(*colour)));
            }
            Piece::Field {
                rect,
                says,
                before,
                picked,
                kept,
            } => {
                let picked = picked
                    .as_ref()
                    .map(|ends| ends.each_ref().map(String::as_str));
                parts::field(
                    canvas,
                    *rect,
                    says,
                    before.as_deref(),
                    picked,
                    *kept,
                    fonts,
                    theme,
                );
            }
            Piece::Key(key, rect) => {
                parts::key_box(canvas, key, *rect, theme.fg, fonts, theme);
            }
            Piece::Sensor(rect, says) => parts::sensor(canvas, *rect, says, fonts, theme),
            Piece::Clip(rect) => {
                if std::mem::take(&mut clipped) {
                    canvas.restore();
                }
                if let Some(rect) = rect {
                    canvas.save();
                    let rect = Rect::from_xywh(rect.x, rect.y, rect.w, rect.h);
                    canvas.clip_rect(rect, None, true);
                    clipped = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_print_on_the_selected_row_is_lifted_towards_plain_ink() {
        assert_eq!(mixed(0x948c82, 0xede8de, LIFTED), 0xafa89e);
    }
}
