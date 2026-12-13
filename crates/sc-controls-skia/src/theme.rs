//! The colours a drawer is drawn in, `0xRRGGBB`. Alpha stays with each use.

use skia_safe::Color;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    /// Under the drawer, and inside its text field.
    pub bg: u32,
    /// The drawer itself.
    pub surface: u32,
    pub border_strong: u32,
    pub fg: u32,
    pub fg_muted: u32,
    /// Fainter still: the days of the months either side of this one.
    pub fg_faint: u32,
    /// A switch that is on, and the field with the keys.
    pub primary: u32,
    /// The connected row's dot, and a meter with plenty in it.
    pub positive: u32,
    /// Needs you.
    pub amber: u32,
    /// In progress.
    pub blue: u32,
    /// Failed.
    pub red: u32,
}

impl Theme {
    pub const DARK: Theme = Theme {
        bg: 0x141210,
        surface: 0x1a1815,
        border_strong: 0x3a3630,
        fg: 0xede8de,
        fg_muted: 0x948c82,
        fg_faint: 0x4a4640,
        primary: 0x4a9f82,
        positive: 0x48a068,
        amber: 0xe07800,
        blue: 0x6aa3f0,
        red: 0xd95050,
    };

    pub const LIGHT: Theme = Theme {
        bg: 0xf7f4ee,
        surface: 0xfdfcf8,
        border_strong: 0xc4bfb3,
        fg: 0x1a1814,
        fg_muted: 0x6f675c,
        fg_faint: 0xbab5aa,
        primary: 0x2a5f4f,
        positive: 0x2f7d4c,
        amber: 0xb35800,
        blue: 0x2f6fc0,
        red: 0xb83c3c,
    };
}

/// `fg` at an alpha, by job.
pub(crate) mod wash {
    /// The drawer's outline and the rule over its keys.
    pub const HAIRLINE: f32 = 0.16;
    /// Under the pointer.
    pub const HOVER: f32 = 0.06;
    /// Lit ink.
    pub const LIT: f32 = 0.62;
    /// On, but idle.
    pub const IDLE: f32 = 0.35;
    /// An unlit arc, a switch that is off, the selected row, an empty
    /// meter, the box round a row's key.
    pub const OFF: f32 = 0.18;
    /// A dot of a grid that is on, and not part of its letter.
    pub const FAINT: f32 = 0.14;
    /// The rule over the clock's other zones.
    pub const SEAM: f32 = 0.12;
    /// Off altogether, and what lies under a chart's line.
    pub const GHOST: f32 = 0.1;
}

pub(crate) fn rgba(rgb: u32, alpha: f32) -> Color {
    Color::from(((alpha.clamp(0.0, 1.0) * 255.0).round() as u32) << 24 | rgb)
}

/// The status icons' one language: lit, idle and off ink, a slash where the
/// shape allows, and a colour for the one spot that carries the state.
pub struct Ink {
    pub lit: Color,
    pub idle: Color,
    pub off: Color,
    pub faint: Color,
    pub ghost: Color,
    pub slash: Color,
    /// The one spot, when what it says is good news.
    pub primary: Color,
    /// A battery's grid, with charge to spare.
    pub positive: Color,
    pub blue: Color,
    pub amber: Color,
    pub red: Color,
}

impl Ink {
    pub fn new(theme: &Theme) -> Self {
        let fg = |alpha| rgba(theme.fg, alpha);
        Ink {
            lit: fg(wash::LIT),
            idle: fg(wash::IDLE),
            off: fg(wash::OFF),
            faint: fg(wash::FAINT),
            ghost: fg(wash::GHOST),
            slash: rgba(theme.fg_muted, 1.0),
            primary: rgba(theme.primary, 1.0),
            positive: rgba(theme.positive, 1.0),
            blue: rgba(theme.blue, 1.0),
            amber: rgba(theme.amber, 1.0),
            red: rgba(theme.red, 1.0),
        }
    }
}
