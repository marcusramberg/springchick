use skia_safe::{Font, FontMgr, FontStyle, Typeface};

/// `s` split where `font` runs out of glyphs: Plex Mono has no emoji and no CJK,
/// and notifications and window titles are other people's text. Each run comes with a font
/// that can draw it, at `font`'s size.
pub fn runs(font: &Font, s: &str) -> Vec<(String, Font)> {
    thread_local! {
        static FOUND: std::cell::RefCell<std::collections::HashMap<char, Option<Typeface>>> =
            Default::default();
    }
    let mut out: Vec<(String, Option<Typeface>)> = Vec::new();
    for c in s.chars() {
        // Joiners and variation selectors draw as boxes unshaped.
        if matches!(c, '\u{200d}' | '\u{fe0e}' | '\u{fe0f}') {
            continue;
        }
        let other = if font.unichar_to_glyph(c as i32) != 0 {
            None
        } else {
            FOUND.with(|found| {
                found
                    .borrow_mut()
                    .entry(c)
                    .or_insert_with(|| {
                        // The emoji font by name first: matched by character
                        // alone, fontconfig hands out DejaVu's few outline
                        // emoji. It answers for any character, so its glyph
                        // is checked.
                        let mgr = FontMgr::default();
                        ["Noto Color Emoji", "sans-serif"]
                            .iter()
                            .find_map(|family| {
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
            Some((run, face)) if id(face) == id(&other) => run.push(c),
            _ => out.push((c.to_string(), other)),
        }
    }
    out.into_iter()
        .map(|(run, face)| {
            let font = match face {
                Some(face) => Font::from_typeface(face, font.size()),
                None => font.clone(),
            };
            (run, font)
        })
        .collect()
}
