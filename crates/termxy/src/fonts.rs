//! Which font draws which character, and how big a cell is.

use std::collections::HashMap;

use skia_safe::font::Edging;
use skia_safe::{
    Data, Font, FontHinting, FontMgr, FontStyle, GlyphId, Point, Typeface, font_style::Slant,
    font_style::Weight, font_style::Width,
};

use crate::frame::Text;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub width: u32,
    pub height: u32,
    pub baseline: f32,
    /// From the baseline, down.
    pub underline: f32,
    pub strikethrough: f32,
    pub thickness: u32,
}

/// What draws one character: glyphs of one font, placed from the cell's left
/// and the baseline.
#[derive(Clone, Debug)]
pub struct Shaped {
    pub font: usize,
    pub glyphs: Vec<(GlyphId, Point)>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    text: String,
    bold: bool,
    italic: bool,
    columns: u8,
}

/// Icons for prompts and file lists, which no text font has.
const SYMBOLS: Option<&str> = option_env!("TERMXY_SYMBOLS");

pub struct Fonts {
    manager: FontMgr,
    symbols: Option<Typeface>,
    families: Vec<String>,
    size: f32,
    pub metrics: Metrics,
    pub fonts: Vec<Font>,
    /// Faces of the configured families that exist, by style.
    faces: [Vec<Typeface>; 4],
    /// Printable ASCII, by style: most of what is drawn.
    ascii: Vec<Option<Shaped>>,
    shaped: HashMap<Key, Option<Shaped>>,
}

const fn style(bold: bool, italic: bool) -> usize {
    bold as usize | (italic as usize) << 1
}

fn font_style(bold: bool, italic: bool) -> FontStyle {
    let weight = if bold { Weight::BOLD } else { Weight::NORMAL };
    let slant = if italic {
        Slant::Italic
    } else {
        Slant::Upright
    };
    FontStyle::new(weight, Width::NORMAL, slant)
}

impl Fonts {
    /// `size` in device pixels.
    pub fn new(families: &[String], size: f32) -> Fonts {
        let manager = FontMgr::default();
        let mut families = families.to_vec();
        families.push("monospace".to_owned());
        let faces = [(false, false), (true, false), (false, true), (true, true)].map(
            |(bold, italic)| -> Vec<Typeface> {
                families
                    .iter()
                    .filter_map(|f| manager.match_family_style(f, font_style(bold, italic)))
                    .collect()
            },
        );
        let symbols = SYMBOLS
            .and_then(|path| Data::from_filename(path))
            .and_then(|data| manager.new_from_data(data, None));
        let mut fonts = Fonts {
            manager,
            symbols,
            families,
            size,
            metrics: Metrics {
                width: 1,
                height: 1,
                baseline: 1.0,
                underline: 1.0,
                strikethrough: 0.0,
                thickness: 1,
            },
            fonts: Vec::new(),
            faces,
            ascii: Vec::new(),
            shaped: HashMap::new(),
        };
        if let Some(face) = fonts.faces[0].first().cloned() {
            fonts.metrics = measure(&make(face, size, false, false));
        }
        for index in 0..4 {
            for c in ' '..='~' {
                let (bold, italic) = (index & 1 != 0, index & 2 != 0);
                let shaped = fonts.shape(&c.to_string(), bold, italic, 1);
                fonts.ascii.push(shaped);
            }
        }
        fonts
    }

    pub fn get(&mut self, text: &Text, bold: bool, italic: bool, columns: u8) -> Option<&Shaped> {
        let mut buffer = [0; 4];
        let text: &str = match text {
            Text::None => return None,
            Text::Char(c @ ' '..='~') => {
                let at = style(bold, italic) * 95 + (*c as usize - 32);
                return self.ascii[at].as_ref();
            }
            Text::Char(c) => c.encode_utf8(&mut buffer),
            Text::Cluster(s) => s,
        };
        let key = Key {
            text: text.to_owned(),
            bold,
            italic,
            columns,
        };
        if !self.shaped.contains_key(&key) {
            // Untrusted output can make up clusters without end.
            if self.shaped.len() > 20_000 {
                self.shaped.clear();
            }
            let shaped = self.shape(text, bold, italic, columns);
            self.shaped.insert(key.clone(), shaped);
        }
        self.shaped[&key].as_ref()
    }

    fn shape(&mut self, text: &str, bold: bool, italic: bool, columns: u8) -> Option<Shaped> {
        let first = text.chars().next()?;
        let emoji = text.contains('\u{fe0f}')
            || (columns == 2 && matches!(first, '\u{1f000}'..='\u{1faff}'));
        let face = self.face(first, bold, italic, emoji)?;
        let (embolden, skew) = if emoji {
            (false, false)
        } else {
            let has = face.font_style();
            (
                bold && *has.weight() < 600,
                italic && has.slant() == Slant::Upright,
            )
        };
        let mut font = make(face, self.size, embolden, skew);
        let (mut glyphs, mut advance) = layout(&font, text);
        // Wider than its cells, as emoji often are, it is drawn smaller.
        let space = (self.metrics.width * u32::from(columns.max(1))) as f32;
        let primary = self.faces[style(bold, italic)]
            .first()
            .is_some_and(|f| f.unique_id() == font.typeface().unique_id());
        // Angle brackets, like the prompt's ❯, are narrow in a wide advance.
        let bracket = matches!(first, '\u{276c}'..='\u{2771}');
        if !primary && !bracket && advance > space * 1.02 {
            font.set_size(self.size * space / advance);
            (glyphs, advance) = layout(&font, text);
        }
        if !primary && (bracket || advance < space) {
            let shift = ((space - advance) / 2.0).round();
            glyphs.iter_mut().for_each(|(_, at)| at.x += shift);
        }
        let font = self.intern(font);
        Some(Shaped { font, glyphs })
    }

    fn intern(&mut self, font: Font) -> usize {
        match self.fonts.iter().position(|f| *f == font) {
            Some(at) => at,
            None => {
                self.fonts.push(font);
                self.fonts.len() - 1
            }
        }
    }

    fn face(&self, c: char, bold: bool, italic: bool, emoji: bool) -> Option<Typeface> {
        let has = |face: &Typeface| face.unichar_to_glyph(c as i32) != 0;
        let colored = || {
            self.manager
                .match_family_style("Noto Color Emoji", FontStyle::normal())
                .or_else(|| {
                    self.manager
                        .match_family_style("emoji", FontStyle::normal())
                })
                .filter(has)
        };
        if emoji && let Some(face) = colored() {
            return Some(face);
        }
        let faces = &self.faces[style(bold, italic)];
        if let Some(face) = faces.iter().find(|f| has(f)) {
            return Some(face.clone());
        }
        if let Some(face) = self.symbols.as_ref().filter(|f| has(f)) {
            return Some(face.clone());
        }
        let wanted = font_style(bold, italic);
        self.families
            .iter()
            .find_map(|family| {
                self.manager
                    .match_family_style_character(family, wanted, &[], c as i32)
                    .filter(has)
            })
            // Its box for a missing character.
            .or_else(|| faces.first().cloned())
    }
}

fn make(face: Typeface, size: f32, embolden: bool, skew: bool) -> Font {
    let mut font = Font::from_typeface(face, size);
    font.set_edging(Edging::AntiAlias);
    font.set_hinting(FontHinting::Slight);
    font.set_subpixel(false);
    font.set_embolden(embolden);
    if skew {
        font.set_skew_x(-0.2);
    }
    font
}

fn measure(font: &Font) -> Metrics {
    let (_, m) = font.metrics();
    let glyphs = font.str_to_glyphs_vec("0MWabcdefghijklm");
    let mut widths = vec![0.0; glyphs.len()];
    font.get_widths(&glyphs, &mut widths);
    let width = widths.iter().copied().fold(1.0, f32::max).round();
    let exact = m.descent - m.ascent + m.leading;
    let height = exact.round().max(1.0);
    let thickness = m.underline_thickness().unwrap_or(font.size() / 14.0);
    Metrics {
        width: width as u32,
        height: height as u32,
        baseline: (m.leading / 2.0 - m.ascent + (height - exact) / 2.0).round(),
        underline: m.underline_position().unwrap_or(m.descent / 2.0),
        strikethrough: m.strikeout_position().unwrap_or(m.x_height / -2.0),
        thickness: thickness.round().max(1.0) as u32,
    }
}

/// Glyphs and the total advance.
fn layout(font: &Font, text: &str) -> (Vec<(GlyphId, Point)>, f32) {
    let mut chars = text.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        let glyph = font.unichar_to_glyph(c as i32);
        let mut width = [0.0];
        font.get_widths(&[glyph], &mut width);
        return (vec![(glyph, Point::default())], width[0]);
    }
    shape_cluster(font, text).unwrap_or_else(|| {
        let first: String = text.chars().take(1).collect();
        layout(font, &first)
    })
}

// shortcut: copies the font's file for each new cluster. Clusters are few and
// their glyphs are kept; map the file instead if they show up in a profile.
fn shape_cluster(font: &Font, text: &str) -> Option<(Vec<(GlyphId, Point)>, f32)> {
    let (data, index) = font.typeface().to_font_bytes()?;
    let face = rustybuzz::Face::from_slice(&data, index)?;
    let mut buffer = rustybuzz::UnicodeBuffer::new();
    buffer.push_str(text);
    let out = rustybuzz::shape(&face, &[], buffer);
    let scale = font.size() / face.units_per_em() as f32;
    let mut x = 0.0;
    let mut glyphs = Vec::new();
    for (info, at) in out.glyph_infos().iter().zip(out.glyph_positions()) {
        let offset = Point::new(x + at.x_offset as f32 * scale, at.y_offset as f32 * -scale);
        glyphs.push((info.glyph_id as GlyphId, offset));
        x += at.x_advance as f32 * scale;
    }
    Some((glyphs, x))
}
