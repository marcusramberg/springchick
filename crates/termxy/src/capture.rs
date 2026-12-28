//! Turns a terminal's render state into [`Frame`]s: the rows that changed
//! since the last one was taken.

use std::collections::HashMap;
use std::sync::Arc;

use libghostty_vt::kitty::graphics::{Image, ImageFormat};
use libghostty_vt::render::{
    CellIteration, CellIterator, Dirty, ImageIterator, ImageLayer, ImageProtocol, RowIterator,
};
use libghostty_vt::screen::CellWide;
use libghostty_vt::{Error, RenderState, Terminal};

use crate::frame::{Cell, Cursor, Flags, Frame, Layer, Pixels, Placement, Row, Scroll, Text};

pub struct Capture {
    state: RenderState<'static>,
    rows: RowIterator<'static>,
    cells: CellIterator<'static>,
    images: ImageIterator<'static>,
    placed: Option<u64>,
    /// The version of each image's pixels that was handed over.
    sent: HashMap<u32, u64>,
    pending: Option<Frame>,
    pixels: Vec<Arc<Pixels>>,
}

impl Capture {
    pub fn new() -> Result<Capture, Error> {
        Ok(Capture {
            state: RenderState::new()?,
            rows: RowIterator::new()?,
            cells: CellIterator::new()?,
            images: ImageIterator::new()?,
            placed: None,
            sent: HashMap::new(),
            pending: None,
            pixels: Vec::new(),
        })
    }

    /// What was captured since this was last called.
    pub fn take(&mut self) -> Option<(Frame, Vec<Arc<Pixels>>)> {
        let frame = self.pending.take()?;
        Some((frame, std::mem::take(&mut self.pixels)))
    }

    pub fn update(&mut self, terminal: &Terminal) -> Result<(), Error> {
        let snapshot = self.state.update(terminal)?;
        let dirty = snapshot.dirty()?;
        let (cols, rows) = (snapshot.cols()?, snapshot.rows()?);

        let mut changed = Vec::new();
        let mut iteration = self.rows.update(&snapshot)?;
        while let Some((y, row)) = iteration.next_dirty() {
            let mut cells = self.cells.update(row)?;
            let mut line: Row = Vec::with_capacity(cols.into());
            while let Some(cell) = cells.next() {
                line.push(read(cell)?);
            }
            changed.push((y, Arc::new(line)));
        }

        let cursor = snapshot.cursor()?;
        let colors = snapshot.colors()?;
        let scrollbar = terminal.scrollbar()?;

        let placed = snapshot.image_placements_generation()?;
        let images = if self.placed == Some(placed) {
            None
        } else {
            self.placed = Some(placed);
            let mut placements = Vec::new();
            let mut iteration = self.images.update(&snapshot)?;
            let graphics = terminal.kitty_graphics()?;
            while let Some(p) = iteration.next() {
                if !matches!(p.protocol(), Ok(ImageProtocol::Kitty)) {
                    continue;
                }
                let id = p.image_id()?;
                let generation = p.image_generation()?;
                if self.sent.get(&id) != Some(&generation)
                    && let Some(pixels) = graphics.image(id).and_then(|i| pixels(id, &i))
                {
                    self.pixels.retain(|p| p.image != id);
                    self.pixels.push(Arc::new(pixels));
                    self.sent.insert(id, generation);
                }
                placements.push(Placement {
                    image: id,
                    layer: match p.layer()? {
                        ImageLayer::BelowBackground => Layer::BelowBackground,
                        ImageLayer::BelowText => Layer::BelowText,
                        _ => Layer::AboveText,
                    },
                    z: p.z()?,
                    col: p.viewport_col()?,
                    row: p.viewport_row()?,
                    offset: (p.cell_offset_x()?, p.cell_offset_y()?),
                    size: (p.pixel_width()?, p.pixel_height()?),
                    source: (
                        p.source_x()?,
                        p.source_y()?,
                        p.source_width()?,
                        p.source_height()?,
                    ),
                });
            }
            // The window forgets the pixels of what it no longer shows.
            self.sent
                .retain(|id, _| placements.iter().any(|p| p.image == *id));
            Some(placements)
        };
        snapshot.clean()?;

        let frame = Frame {
            cols,
            rows,
            full: dirty == Dirty::Full,
            changed,
            cursor: cursor.viewport.filter(|_| cursor.visible).map(|at| Cursor {
                x: at.x.saturating_sub(at.at_wide_tail.into()),
                y: at.y,
                style: cursor.visual_style,
                blink: cursor.blinking,
                wide: at.at_wide_tail,
            }),
            background: colors.background,
            foreground: colors.foreground,
            cursor_color: colors.cursor,
            images,
            scroll: Scroll {
                total: scrollbar.total,
                offset: scrollbar.offset,
                len: scrollbar.len,
            },
        };
        self.pending = Some(match self.pending.take() {
            Some(older) => merge(older, frame),
            None => frame,
        });
        Ok(())
    }
}

pub fn merge(older: Frame, mut newer: Frame) -> Frame {
    if newer.images.is_none() {
        newer.images = older.images;
    }
    if !newer.full {
        newer.full = older.full;
        let kept = older
            .changed
            .into_iter()
            .filter(|(y, _)| newer.changed.binary_search_by_key(y, |(y, _)| *y).is_err())
            .collect::<Vec<_>>();
        newer.changed.extend(kept);
        newer.changed.sort_by_key(|(y, _)| *y);
    }
    newer
}

/// Kitty's Unicode placeholder: the cell shows a part of an image.
const IMAGE: char = '\u{10EEEE}';

fn read(cell: &CellIteration) -> Result<Cell, Error> {
    let raw = cell.raw_cell()?;
    let width = match raw.wide()? {
        CellWide::Wide => 2,
        CellWide::SpacerTail => 0,
        _ => 1,
    };
    let text = match cell.graphemes_len()? {
        0 => Text::None,
        _ if raw.codepoint()? == IMAGE => Text::None,
        1 => match raw.codepoint()? {
            ' ' | '\0' => Text::None,
            c => Text::Char(c),
        },
        _ => Text::Cluster(cell.graphemes()?.into_iter().collect::<String>().into()),
    };
    let mut out = Cell {
        text,
        bg: cell.bg_color()?,
        width,
        ..Cell::default()
    };
    out.flags.selected = cell.is_selected()?;
    out.flags.link = raw.has_hyperlink()?;
    if cell.has_styling()? {
        let style = cell.style()?;
        out.fg = cell.fg_color()?;
        out.underline = style.underline.into();
        out.underline_color = match style.underline_color {
            libghostty_vt::style::StyleColor::Rgb(rgb) => Some(rgb),
            _ => None,
        };
        out.flags = Flags {
            bold: style.bold,
            italic: style.italic,
            faint: style.faint,
            inverse: style.inverse,
            invisible: style.invisible,
            strikethrough: style.strikethrough,
            overline: style.overline,
            ..out.flags
        };
    }
    Ok(out)
}

fn pixels(id: u32, image: &Image) -> Option<Pixels> {
    let (width, height) = (image.width().ok()?, image.height().ok()?);
    let data = image.data().ok()??;
    let count = (width as usize).checked_mul(height as usize)?;
    let rgba = match image.format().ok()? {
        ImageFormat::Rgba => data.to_vec(),
        ImageFormat::Rgb => spread(data, 3, |p| [p[0], p[1], p[2], 255]),
        ImageFormat::GrayAlpha => spread(data, 2, |p| [p[0], p[0], p[0], p[1]]),
        ImageFormat::Gray => spread(data, 1, |p| [p[0], p[0], p[0], 255]),
        _ => return None,
    };
    (rgba.len() == count.checked_mul(4)?).then_some(Pixels {
        image: id,
        width,
        height,
        rgba,
    })
}

fn spread(data: &[u8], size: usize, pixel: impl Fn(&[u8]) -> [u8; 4]) -> Vec<u8> {
    data.chunks_exact(size).flat_map(pixel).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(frame: &Frame, y: u16) -> String {
        let (_, row) = frame.changed.iter().find(|(at, _)| *at == y).unwrap();
        row.iter()
            .filter(|c| c.width > 0)
            .map(|c| match &c.text {
                Text::None => " ".to_owned(),
                Text::Char(c) => c.to_string(),
                Text::Cluster(s) => s.to_string(),
            })
            .collect::<String>()
            .trim_end()
            .to_owned()
    }

    #[test]
    fn only_changed_rows_follow_the_first_frame() {
        let mut terminal = Terminal::new(20, 5).unwrap();
        let mut capture = Capture::new().unwrap();
        terminal.vt_write("one\r\n漢字\r\n".as_bytes());
        capture.update(&terminal).unwrap();
        let (frame, _) = capture.take().unwrap();
        assert!(frame.full);
        assert_eq!(frame.changed.len(), 5);
        assert_eq!(line(&frame, 1), "漢字");

        terminal.vt_write(b"three");
        capture.update(&terminal).unwrap();
        let (frame, _) = capture.take().unwrap();
        assert!(!frame.full);
        assert_eq!(line(&frame, 2), "three");
        assert!(frame.changed.len() < 5);
        assert!(capture.take().is_none());
    }

    #[test]
    fn a_cell_that_holds_a_place_for_an_image_has_no_text() {
        let mut terminal = Terminal::new(20, 5).unwrap();
        let mut capture = Capture::new().unwrap();
        terminal.vt_write("a\u{10EEEE}\u{305}\u{305}\u{10EEEE}b".as_bytes());
        capture.update(&terminal).unwrap();
        let (frame, _) = capture.take().unwrap();
        assert_eq!(line(&frame, 0), "a  b");
    }

    #[test]
    fn frames_not_taken_are_merged() {
        let mut terminal = Terminal::new(20, 5).unwrap();
        let mut capture = Capture::new().unwrap();
        terminal.vt_write(b"one\r\n");
        capture.update(&terminal).unwrap();
        terminal.vt_write(b"two");
        capture.update(&terminal).unwrap();
        let (frame, _) = capture.take().unwrap();
        assert!(frame.full);
        assert_eq!(frame.changed.len(), 5);
        assert_eq!(
            (line(&frame, 0), line(&frame, 1)),
            ("one".into(), "two".into())
        );
    }

    #[test]
    fn image_pixels_are_handed_over_once() {
        let mut terminal = Terminal::new(20, 5).unwrap();
        terminal.resize(20, 5, 10, 20).unwrap();
        let mut capture = Capture::new().unwrap();
        terminal.vt_write(b"\x1b_Ga=T,f=24,s=1,v=1;AAAA\x1b\\");
        capture.update(&terminal).unwrap();
        let (frame, pixels) = capture.take().unwrap();
        assert_eq!(frame.images.unwrap().len(), 1);
        assert_eq!(pixels[0].rgba, [0, 0, 0, 255]);
        terminal.vt_write(b"text");
        capture.update(&terminal).unwrap();
        let (frame, pixels) = capture.take().unwrap();
        assert!(frame.images.is_none() && pixels.is_empty());
    }
}
