use std::cell::RefCell;
use std::collections::HashMap;

use skia_safe::{Font, FontMgr, FontStyle, Typeface};

/// `s` split where `font` runs out of glyphs: Plex Mono has no emoji and no CJK,
/// and notifications and window titles are other people's text. Each run comes with a font
/// that can draw it, at `font`'s size.
pub fn runs(font: &Font, s: &str) -> Vec<(String, Font)> {
    // The emoji font by name first: matched by character alone, fontconfig
    // hands out DejaVu's few outline emoji.
    runs_with(font, s, &["Noto Color Emoji", "sans-serif"], |face| {
        Font::from_typeface(face, font.size())
    })
}

/// [`runs`] of `s` cut short with an ellipsis until they are no wider than
/// `max`, and their width.
// ponytail: one pass per character cut; fine for a line, not for a page.
pub fn fitted(font: &Font, s: &str, max: f32) -> (Vec<(String, Font)>, f32) {
    let measure = |parts: &[(String, Font)]| -> f32 {
        parts.iter().map(|(t, f)| f.measure_str(t, None).0).sum()
    };
    let mut s: String = s.chars().take(256).collect();
    let mut parts = runs(font, &s);
    let mut width = measure(&parts);
    while width > max && s.chars().count() > 1 {
        s = s.trim_end_matches('…').to_string();
        s.pop();
        s.push('…');
        parts = runs(font, &s);
        width = measure(&parts);
    }
    (parts, width)
}

/// [`runs`] with the `families` to look in for what `font` lacks, in turn,
/// and `other` to make the font of a face found there.
pub fn runs_with(
    font: &Font,
    s: &str,
    families: &'static [&'static str],
    other: impl Fn(Typeface) -> Font,
) -> Vec<(String, Font)> {
    type Found = HashMap<(&'static [&'static str], char), Option<Typeface>>;
    thread_local! {
        static FOUND: RefCell<Found> = Default::default();
    }
    let mut out: Vec<(String, Option<Typeface>)> = Vec::new();
    for c in s.chars() {
        // Joiners and variation selectors draw as boxes unshaped.
        if matches!(c, '\u{200d}' | '\u{fe0e}' | '\u{fe0f}') {
            continue;
        }
        let face = if font.unichar_to_glyph(c as i32) != 0 {
            None
        } else {
            FOUND.with(|found| {
                found
                    .borrow_mut()
                    .entry((families, c))
                    .or_insert_with(|| {
                        let mgr = FontMgr::default();
                        families.iter().find_map(|family| {
                            // A family answers for any character, so its glyph is checked.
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
            Some((run, last)) if id(last) == id(&face) => run.push(c),
            _ => out.push((c.to_string(), face)),
        }
    }
    out.into_iter()
        .map(|(run, face)| (run, face.map_or_else(|| font.clone(), &other)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inter() -> Font {
        Font::from_typeface(crate::typeface(crate::INTER, "sans-serif").unwrap(), 14.0)
    }

    #[test]
    fn text_the_font_has_is_one_run_in_it() {
        let font = inter();
        let runs = runs(&font, "08:48 Tue");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].0, "08:48 Tue");
        assert_eq!(runs[0].1, font);
    }

    #[test]
    fn a_line_too_wide_ends_in_an_ellipsis_and_fits() {
        let font = inter();
        let (whole, width) = fitted(&font, "Checking", 1000.0);
        assert_eq!(whole[0].0, "Checking");
        let (cut, narrower) = fitted(&font, "Checking", width / 2.0);
        assert!(cut[0].0.ends_with('…') && cut[0].0.starts_with("Ch"));
        assert!(narrower <= width / 2.0);
    }

    #[test]
    fn joiners_and_variation_selectors_are_left_out() {
        let runs = runs(&inter(), "a\u{200d}b\u{fe0e}c\u{fe0f}");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].0, "abc");
    }

    #[test]
    fn what_no_family_has_stays_in_the_run_and_the_font() {
        let font = inter();
        let none = |_| unreachable!("no family to find a face in");
        let runs = runs_with(&font, "a\u{1f600}b", &[], none);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].0, "a\u{1f600}b");
        assert_eq!(runs[0].1, font);
    }
}
