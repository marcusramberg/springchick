//! What a block's thread hands over to be drawn. Plain data.

use std::sync::Arc;

use libghostty_vt::color::Rgb;
use libghostty_vt::style::Underline;
use libghostty_vt::terminal::CursorStyle;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cell {
    /// Empty for a blank cell.
    pub text: Text,
    /// `None` is the terminal's own.
    pub fg: Option<Rgb>,
    pub bg: Option<Rgb>,
    pub flags: Flags,
    pub underline: Line,
    pub underline_color: Option<Rgb>,
    /// Columns taken: 0 for the second half of a wide character.
    pub width: u8,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Text {
    #[default]
    None,
    Char(char),
    Cluster(Box<str>),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    pub bold: bool,
    pub italic: bool,
    pub faint: bool,
    pub inverse: bool,
    pub invisible: bool,
    pub strikethrough: bool,
    pub overline: bool,
    pub selected: bool,
    pub link: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Line {
    #[default]
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

impl From<Underline> for Line {
    fn from(underline: Underline) -> Line {
        match underline {
            Underline::None => Line::None,
            Underline::Double => Line::Double,
            Underline::Curly => Line::Curly,
            Underline::Dotted => Line::Dotted,
            Underline::Dashed => Line::Dashed,
            _ => Line::Single,
        }
    }
}

pub type Row = Vec<Cell>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cursor {
    pub x: u16,
    pub y: u16,
    pub style: CursorStyle,
    pub blink: bool,
    pub wide: bool,
}

/// Rows that changed, and everything else whole.
#[derive(Clone, Debug)]
pub struct Frame {
    pub cols: u16,
    pub rows: u16,
    /// Every row is in `changed`, and those kept from before are void.
    pub full: bool,
    pub changed: Vec<(u16, Arc<Row>)>,
    pub cursor: Option<Cursor>,
    pub background: Rgb,
    pub foreground: Rgb,
    pub cursor_color: Option<Rgb>,
    /// `None` when they are as they were.
    pub images: Option<Vec<Placement>>,
    pub scroll: Scroll,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scroll {
    pub total: u64,
    pub offset: u64,
    pub len: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    BelowBackground,
    BelowText,
    AboveText,
}

/// In pixels where it isn't in cells, at the cell size the server was told.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub image: u32,
    pub layer: Layer,
    pub z: i32,
    pub col: i32,
    pub row: i32,
    pub offset: (u32, u32),
    pub size: (u32, u32),
    pub source: (u32, u32, u32, u32),
}

#[derive(Debug)]
pub struct Pixels {
    pub image: u32,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}
