//! Text: the three faces a drawer is set in, and runs for what they lack.

use std::cell::RefCell;
use std::collections::HashMap;

use sc_controls_shell::Measure;
use skia_safe::font_style::{Slant, Weight, Width};
use skia_safe::{Canvas, Color, Font, FontHinting, FontMgr, FontStyle, Paint, Typeface};

/// IBM Plex: Mono for the drawer's text, Sans for its title and headings.
#[derive(Clone)]
pub struct Fonts {
    pub mono: Typeface,
    pub sans: Typeface,
    pub sans_semibold: Typeface,
}

impl Fonts {
    /// Plex from the system's fonts, or the nearest thing it has.
    pub fn system() -> Self {
        let mgr = FontMgr::default();
        let find = |family: &str, generic: &str, style: FontStyle| {
            // fontconfig answers for any name, so the family is checked.
            mgr.match_family_style(family, style)
                .filter(|face| face.family_name() == family)
                .or_else(|| mgr.match_family_style(generic, style))
                .or_else(|| mgr.legacy_make_typeface(None, style))
                .expect("a font")
        };
        let semibold = FontStyle::new(Weight::SEMI_BOLD, Width::NORMAL, Slant::Upright);
        Fonts {
            mono: find("IBM Plex Mono", "monospace", FontStyle::normal()),
            sans: find("IBM Plex Sans", "sans-serif", FontStyle::normal()),
            sans_semibold: find("IBM Plex Sans", "sans-serif", semibold),
        }
    }
}

impl Measure for Fonts {
    fn mono(&self, text: &str, size: f32) -> f32 {
        width(&self.mono, size, text)
    }
}

/// Unhinted, with advances as the face has them: at these sizes a hinted
/// Plex Mono rounds its 7.5 px up to 8, and every line runs long.
fn font(face: &Typeface, size: f32) -> Font {
    let mut font = Font::from_typeface(face, size);
    font.set_subpixel(true);
    font.set_linear_metrics(true);
    font.set_hinting(FontHinting::None);
    font
}

/// `s` split where `face` runs out of glyphs: a network's name is other
/// people's text. Each run comes with a font that can draw it.
fn runs(face: &Typeface, size: f32, s: &str) -> Vec<(String, Font)> {
    thread_local! {
        static FOUND: RefCell<HashMap<char, Option<Typeface>>> = Default::default();
    }
    let mut out: Vec<(String, Option<Typeface>)> = Vec::new();
    for c in s.chars() {
        // Joiners and variation selectors draw as boxes unshaped.
        if matches!(c, '\u{200d}' | '\u{fe0e}' | '\u{fe0f}') {
            continue;
        }
        let other = if face.unichar_to_glyph(c as i32) != 0 {
            None
        } else {
            FOUND.with(|found| {
                found
                    .borrow_mut()
                    .entry(c)
                    .or_insert_with(|| {
                        // Plex Mono has no ↵; another mono keeps it in step.
                        let mgr = FontMgr::default();
                        ["monospace", "sans-serif"].iter().find_map(|family| {
                            mgr.match_family_style_character(
                                family,
                                FontStyle::normal(),
                                &[],
                                c as i32,
                            )
                            .filter(|face| face.unichar_to_glyph(c as i32) != 0)
                        })
                    })
                    .clone()
            })
        };
        let id = |t: &Option<Typeface>| t.as_ref().map(|t| t.unique_id());
        match out.last_mut() {
            Some((run, last)) if id(last) == id(&other) => run.push(c),
            _ => out.push((c.to_string(), other)),
        }
    }
    out.into_iter()
        .map(|(run, other)| (run, font(other.as_ref().unwrap_or(face), size)))
        .collect()
}

pub(crate) fn width(face: &Typeface, size: f32, s: &str) -> f32 {
    runs(face, size, s)
        .iter()
        .map(|(run, font)| font.measure_str(run, None).0)
        .sum()
}

#[derive(Clone, Copy)]
pub(crate) enum Align {
    /// From `x` rightwards.
    Start,
    /// Either side of `x`.
    Centre,
    /// Up to `x`.
    End,
}

/// How far under the top of a line box `line` tall its text's baseline
/// is, as CSS sets it.
pub(crate) fn baseline(face: &Typeface, size: f32, line: f32) -> f32 {
    // Metrics are negative above the baseline.
    let (_, metrics) = font(face, size).metrics();
    (line - (metrics.descent - metrics.ascent)) / 2.0 - metrics.ascent
}

/// One line of text, centred in a line box `line` tall whose top is `top`,
/// as CSS sets it. Returns its width.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw(
    canvas: &Canvas,
    face: &Typeface,
    size: f32,
    s: &str,
    (x, top): (f32, f32),
    line: f32,
    color: Color,
    align: Align,
) -> f32 {
    spaced(canvas, face, size, s, (x, top), line, color, align, 0.0)
}

/// [`draw`], with `spacing` after each character, the last too, as CSS's
/// `letter-spacing` has it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn spaced(
    canvas: &Canvas,
    face: &Typeface,
    size: f32,
    s: &str,
    (x, top): (f32, f32),
    line: f32,
    color: Color,
    align: Align,
    spacing: f32,
) -> f32 {
    let baseline = top + baseline(face, size, line);
    let runs = runs(face, size, s);
    let advance = |(run, font): &(String, Font)| {
        font.measure_str(run, None).0 + spacing * run.chars().count() as f32
    };
    let width: f32 = runs.iter().map(advance).sum();
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(color);
    let mut x = match align {
        Align::Start => x,
        Align::Centre => x - width / 2.0,
        Align::End => x - width,
    };
    for (run, font) in &runs {
        if spacing == 0.0 {
            canvas.draw_str(run, (x, baseline), font, &paint);
            x += font.measure_str(run, None).0;
            continue;
        }
        let mut buffer = [0; 4];
        for c in run.chars() {
            let c = c.encode_utf8(&mut buffer);
            canvas.draw_str(&*c, (x, baseline), font, &paint);
            x += font.measure_str(&*c, None).0 + spacing;
        }
    }
    width
}
