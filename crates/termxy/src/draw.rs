//! Drawing a terminal's screen with Skia.

use std::collections::HashMap;
use std::sync::Arc;

use libghostty_vt::color::Rgb;
use libghostty_vt::terminal::CursorStyle;
use skia_safe::canvas::SrcRectConstraint;
use skia_safe::{
    AlphaType, BlendMode, Canvas, Color, ColorType, Data, FilterMode, GlyphId, Image, ImageInfo,
    MipmapMode, Paint, PaintStyle, Path, PathBuilder, PathEffect, Point, Rect, SamplingOptions,
    images,
};

use crate::config::Config;
use crate::fonts::Fonts;
use crate::frame::{Cell, Cursor, Flags, Frame, Layer, Line, Pixels, Placement, Row, Scroll, Text};
use crate::hints::{Shown, Span};
use crate::sprites::{self, Segment, Shape};

/// What a window shows: every frame so far, put together.
#[derive(Default)]
pub struct Screen {
    pub cols: u16,
    pub rows: u16,
    lines: Vec<Arc<Row>>,
    cursor: Option<Cursor>,
    background: Rgb,
    foreground: Rgb,
    cursor_color: Option<Rgb>,
    placements: Vec<Placement>,
    images: HashMap<u32, Image>,
    pub scroll: Scroll,
}

impl Screen {
    pub fn blank(config: &Config) -> Screen {
        Screen {
            background: of(config.background),
            foreground: of(config.foreground),
            ..Screen::default()
        }
    }

    pub fn apply(&mut self, frame: Frame) {
        if frame.full {
            self.lines.clear();
        }
        self.lines.resize_with(frame.rows.into(), Arc::default);
        for (y, row) in frame.changed {
            if let Some(line) = self.lines.get_mut(usize::from(y)) {
                *line = row;
            }
        }
        (self.cols, self.rows) = (frame.cols, frame.rows);
        self.cursor = frame.cursor;
        self.background = frame.background;
        self.foreground = frame.foreground;
        self.cursor_color = frame.cursor_color;
        self.scroll = frame.scroll;
        if let Some(mut placements) = frame.images {
            placements.sort_by_key(|p| p.z);
            self.images
                .retain(|id, _| placements.iter().any(|p| p.image == *id));
            self.placements = placements;
        }
    }

    /// Comes before the frame that shows it.
    pub fn add_image(&mut self, pixels: &Pixels) {
        let info = ImageInfo::new(
            (pixels.width as i32, pixels.height as i32),
            ColorType::RGBA8888,
            AlphaType::Unpremul,
            None,
        );
        let row = pixels.width as usize * 4;
        if let Some(image) = images::raster_from_data(&info, Data::new_copy(&pixels.rgba), row) {
            self.images.insert(pixels.image, image);
        }
    }

    pub fn blinks(&self) -> bool {
        self.cursor.is_some_and(|c| c.blink)
    }

    /// The cursor's cell, for an input method's popup.
    pub fn cursor_cell(&self) -> Option<(u16, u16)> {
        self.cursor.map(|c| (c.x, c.y))
    }
}

/// In device pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placing {
    pub width: i32,
    pub height: i32,
    pub left: u32,
    pub top: u32,
}

#[derive(Clone, Copy)]
pub struct Look<'a> {
    pub focused: bool,
    /// The dark half of a blink.
    pub cursor_hidden: bool,
    /// The server doesn't answer.
    pub away: bool,
    /// How visible the scrollbar is.
    pub scrollbar: f32,
    /// Programs' own links are underlined.
    pub links: bool,
    pub hints: Option<&'a Shown>,
}

const LABEL: Rgb = Rgb {
    r: 0xf0,
    g: 0xc6,
    b: 0x74,
};
const LABEL_TEXT: Rgb = Rgb {
    r: 0x1d,
    g: 0x1f,
    b: 0x21,
};

/// Text an input method is still composing.
pub type Preedit<'a> = Option<&'a str>;

pub fn draw(
    canvas: &Canvas,
    screen: &Screen,
    fonts: &mut Fonts,
    config: &Config,
    placing: Placing,
    look: Look,
    preedit: Preedit,
) {
    let mut painter = Painter {
        canvas,
        screen,
        fonts,
        config,
        placing,
        links: look.links || look.hints.is_some_and(|h| h.hints.pattern == 0),
    };
    let opacity = config.background_opacity.clamp(0.0, 1.0);
    let clear = color(screen.background).with_a((opacity * 255.0).round() as u8);
    canvas.clear(clear);
    painter.images(Layer::BelowBackground);
    for y in 0..screen.lines.len() {
        painter.backgrounds(y);
    }
    painter.images(Layer::BelowText);
    for y in 0..screen.lines.len() {
        painter.text(y, None);
    }
    painter.images(Layer::AboveText);
    if let Some(text) = preedit.filter(|t| !t.is_empty()) {
        painter.preedit(text);
    } else if !look.cursor_hidden {
        painter.cursor(look.focused);
    }
    if let Some(shown) = look.hints {
        painter.hints(shown);
    }
    painter.scrollbar(look.scrollbar);
    if look.away {
        let veil = Rect::from_iwh(placing.width, placing.height);
        canvas.draw_rect(veil, &fill(color(screen.background).with_a(130)));
    }
}

struct Painter<'a> {
    canvas: &'a Canvas,
    screen: &'a Screen,
    fonts: &'a mut Fonts,
    config: &'a Config,
    placing: Placing,
    links: bool,
}

/// Glyphs of one font and colour, drawn together.
#[derive(Default)]
struct Run {
    font: usize,
    color: Color,
    glyphs: Vec<GlyphId>,
    points: Vec<Point>,
}

fn color(rgb: Rgb) -> Color {
    Color::from_rgb(rgb.r, rgb.g, rgb.b)
}

fn fill(color: Color) -> Paint {
    let mut paint = Paint::default();
    paint.set_color(color);
    paint
}

fn of(c: crate::config::Color) -> Rgb {
    Rgb {
        r: c.r,
        g: c.g,
        b: c.b,
    }
}

impl Painter<'_> {
    fn x(&self, column: usize) -> f32 {
        self.placing.left as f32 + column as f32 * self.fonts.metrics.width as f32
    }

    fn y(&self, row: usize) -> f32 {
        self.placing.top as f32 + row as f32 * self.fonts.metrics.height as f32
    }

    fn cell_rect(&self, column: usize, row: usize, columns: usize) -> Rect {
        let m = self.fonts.metrics;
        Rect::from_xywh(
            self.x(column),
            self.y(row),
            (columns as u32 * m.width) as f32,
            m.height as f32,
        )
    }

    /// Text and background; no background is the window's own.
    fn colors(&self, cell: &Cell) -> (Rgb, Option<Rgb>) {
        let mut fg = cell.fg.unwrap_or(self.screen.foreground);
        let mut bg = cell.bg;
        if cell.flags.inverse {
            (fg, bg) = (bg.unwrap_or(self.screen.background), Some(fg));
        }
        if cell.flags.selected {
            let (config, own) = (self.config, bg.unwrap_or(self.screen.background));
            bg = Some(config.selection_background.map_or(fg, of));
            fg = match (config.selection_foreground, config.selection_background) {
                (Some(c), _) => of(c),
                (None, Some(_)) => fg,
                (None, None) => own,
            };
        }
        (fg, bg)
    }

    fn backgrounds(&self, y: usize) {
        let row = &self.screen.lines[y];
        let mut x = 0;
        while x < row.len() {
            let (_, bg) = self.colors(&row[x]);
            let start = x;
            x += 1;
            while x < row.len() && (row[x].width == 0 || self.colors(&row[x]).1 == bg) {
                x += 1;
            }
            if let Some(bg) = bg {
                self.canvas
                    .draw_rect(self.cell_rect(start, y, x - start), &fill(color(bg)));
            }
        }
    }

    /// One row, or with `only` one cell of it in another colour.
    fn text(&mut self, y: usize, only: Option<(usize, Rgb)>) {
        let screen = self.screen;
        let row = &screen.lines[y];
        let baseline = self.y(y) + self.fonts.metrics.baseline;
        let mut run = Run::default();
        for (x, cell) in row.iter().enumerate() {
            if cell.width == 0 || cell.flags.invisible || only.is_some_and(|(at, _)| at != x) {
                continue;
            }
            let fg = match only {
                Some((_, fg)) => fg,
                None => self.colors(cell).0,
            };
            let alpha = if cell.flags.faint { 128 } else { 255 };
            let ink = color(fg).with_a(alpha);
            self.lines(cell, x, y, ink);
            if let Text::Char(c) = cell.text
                && sprites::covers(c)
            {
                self.sprite(c, x, y, cell.width, ink);
                continue;
            }
            let left = self.x(x);
            let Some(shaped) =
                self.fonts
                    .get(&cell.text, cell.flags.bold, cell.flags.italic, cell.width)
            else {
                continue;
            };
            let joins = run.font == shaped.font && run.color == ink;
            if !joins && !run.glyphs.is_empty() {
                let (glyphs, font) = (shaped.clone(), shaped.font);
                self.flush(&mut run);
                (run.font, run.color) = (font, ink);
                push(&mut run, &glyphs.glyphs, left, baseline);
            } else {
                (run.font, run.color) = (shaped.font, ink);
                push(&mut run, &shaped.glyphs, left, baseline);
            }
        }
        self.flush(&mut run);
    }

    fn flush(&self, run: &mut Run) {
        if run.glyphs.is_empty() {
            return;
        }
        let mut paint = fill(run.color);
        paint.set_anti_alias(true);
        self.canvas.draw_glyphs_at(
            &run.glyphs,
            &run.points[..],
            Point::default(),
            &self.fonts.fonts[run.font],
            &paint,
        );
        run.glyphs.clear();
        run.points.clear();
    }

    fn lines(&self, cell: &Cell, x: usize, y: usize, ink: Color) {
        let m = self.fonts.metrics;
        let rect = self.cell_rect(x, y, cell.width.into());
        let thick = m.thickness as f32;
        let bar = |top: f32, paint: &Paint| {
            let bar = Rect::from_xywh(rect.left, top.round(), rect.width(), thick);
            self.canvas.draw_rect(bar, paint);
        };
        if cell.flags.strikethrough {
            bar(rect.top + m.baseline + m.strikethrough, &fill(ink));
        }
        if cell.flags.overline {
            bar(rect.top, &fill(ink));
        }
        let line = match cell.underline {
            Line::None if cell.flags.link && self.links => Line::Dotted,
            line => line,
        };
        let under = cell.underline_color.map_or(ink, color);
        // Kept inside the cell, whatever the font asks for.
        let height = match line {
            Line::Double | Line::Curly => 3.0 * thick,
            _ => thick,
        };
        let top = (rect.top + m.baseline + m.underline.max(1.0))
            .min(rect.bottom - height)
            .round();
        match line {
            Line::None => {}
            Line::Single => bar(top, &fill(under)),
            Line::Double => {
                bar(top, &fill(under));
                bar(top + 2.0 * thick, &fill(under));
            }
            Line::Dotted | Line::Dashed => {
                let dash = if line == Line::Dotted {
                    thick
                } else {
                    (m.width as f32 / 3.0).max(thick)
                };
                let mut paint = fill(under);
                paint.set_style(PaintStyle::Stroke);
                paint.set_stroke_width(thick);
                // In step with the window, so that it runs on between cells.
                paint.set_path_effect(PathEffect::dash(&[dash, dash], rect.left));
                let at = top + thick / 2.0;
                self.canvas
                    .draw_line((rect.left, at), (rect.right, at), &paint);
            }
            Line::Curly => {
                let mut path = PathBuilder::new();
                let (middle, half) = (top + 1.5 * thick, m.width as f32 / 2.0);
                path.move_to((rect.left, middle));
                for n in 0..u32::from(cell.width) * 2 {
                    let from = rect.left + n as f32 * half;
                    let bend = if n % 2 == 0 { -2.5 } else { 2.5 } * thick;
                    path.quad_to((from + half / 2.0, middle + bend), (from + half, middle));
                }
                let mut paint = fill(under);
                paint.set_anti_alias(true);
                paint.set_style(PaintStyle::Stroke);
                paint.set_stroke_width(thick);
                self.canvas.draw_path(&path.detach(), &paint);
            }
        }
    }

    fn sprite(&self, c: char, x: usize, y: usize, columns: u8, ink: Color) {
        let m = self.fonts.metrics;
        let width = m.width * u32::from(columns);
        let Some(shapes) = sprites::shapes(c, width, m.height, m.thickness) else {
            return;
        };
        let (left, top) = (self.x(x), self.y(y));
        self.canvas.save();
        self.canvas.translate((left, top));
        self.canvas
            .clip_rect(Rect::from_iwh(width as i32, m.height as i32), None, false);
        for shape in shapes {
            let mut paint = fill(ink);
            match shape {
                Shape::Rect { x, y, w, h, alpha } => {
                    paint.set_alpha_f(paint.alpha_f() * alpha);
                    self.canvas.draw_rect(Rect::from_xywh(x, y, w, h), &paint);
                }
                Shape::Polygon { points } => {
                    paint.set_anti_alias(true);
                    let mut path = PathBuilder::new();
                    for (n, at) in points.into_iter().enumerate() {
                        if n == 0 {
                            path.move_to(at);
                        } else {
                            path.line_to(at);
                        }
                    }
                    path.close();
                    self.canvas.draw_path(&path.detach(), &paint);
                }
                Shape::Stroke { path, width } => {
                    paint.set_anti_alias(true);
                    paint.set_style(PaintStyle::Stroke);
                    paint.set_stroke_width(width);
                    self.canvas.draw_path(&trace(&path), &paint);
                }
                Shape::Fill { path } => {
                    paint.set_anti_alias(true);
                    self.canvas.draw_path(&trace(&path), &paint);
                }
            }
        }
        self.canvas.restore();
    }

    fn cursor(&mut self, focused: bool) {
        let Some(cursor) = self.screen.cursor else {
            return;
        };
        let (x, y) = (usize::from(cursor.x), usize::from(cursor.y));
        let Some(cell) = self.screen.lines.get(y).and_then(|row| row.get(x)) else {
            return;
        };
        let columns = usize::from(cell.width.max(1 + u8::from(cursor.wide)));
        let rect = self.cell_rect(x, y, columns);
        let ink = self.screen.cursor_color.unwrap_or(self.screen.foreground);
        let paint = fill(color(ink));
        let thick = self.fonts.metrics.thickness as f32;
        match cursor.style {
            CursorStyle::Block if focused => {
                self.canvas.draw_rect(rect, &paint);
                let under = self.config.cursor_text.map_or(self.screen.background, of);
                self.text(y, Some((x, under)));
            }
            CursorStyle::Bar if focused => {
                let bar = Rect::from_xywh(rect.left, rect.top, thick.max(2.0), rect.height());
                self.canvas.draw_rect(bar, &paint);
            }
            CursorStyle::Underline if focused => {
                let thick = thick.max(2.0);
                let bar = Rect::from_xywh(rect.left, rect.bottom - thick, rect.width(), thick);
                self.canvas.draw_rect(bar, &paint);
            }
            _ => {
                let mut paint = paint;
                paint.set_style(PaintStyle::Stroke);
                paint.set_stroke_width(thick);
                let inset = thick / 2.0;
                self.canvas
                    .draw_rect(rect.with_inset((inset, inset)), &paint);
            }
        }
    }

    fn preedit(&mut self, text: &str) {
        let Some(cursor) = self.screen.cursor else {
            return;
        };
        let cells: Row = text
            .chars()
            .map(|c| Cell {
                text: Text::Char(c),
                underline: Line::Single,
                width: 1,
                ..Cell::default()
            })
            .collect();
        let columns = cells.len().min(self.screen.cols.into());
        // Moved left as far as it takes to fit.
        let x = usize::from(cursor.x).min(usize::from(self.screen.cols) - columns);
        let y = usize::from(cursor.y);
        self.canvas.draw_rect(
            self.cell_rect(x, y, columns),
            &fill(color(self.screen.background)),
        );
        self.over(x, y, cells);
    }

    /// Underlines what can be picked, with the rest of its label before it.
    fn hints(&mut self, shown: &Shown) {
        let left = |label: &str| label.strip_prefix(&shown.typed).map(str::to_owned);
        let marks = || {
            shown
                .marks
                .iter()
                .filter_map(|m| Some((m, left(&m.label)?)))
        };
        let ink = color(self.screen.foreground);
        let line = Cell {
            underline: Line::Single,
            width: 1,
            ..Cell::default()
        };
        for (mark, _) in marks() {
            for Span { x, y, width } in &mark.spans {
                for x in *x..x + width {
                    self.lines(&line, x.into(), (*y).into(), ink);
                }
            }
        }
        let yellow = self.config.palette[3].map_or(LABEL, of);
        for (mark, label) in marks() {
            let cells: Row = label
                .chars()
                .map(|c| Cell {
                    text: Text::Char(c),
                    fg: Some(LABEL_TEXT),
                    bg: Some(yellow),
                    flags: Flags {
                        bold: true,
                        ..Flags::default()
                    },
                    width: 1,
                    ..Cell::default()
                })
                .collect();
            let last = usize::from(self.screen.cols).saturating_sub(cells.len());
            let at = mark.spans[0];
            self.over(usize::from(at.x).min(last), at.y.into(), cells);
        }
    }

    /// Draws cells on top of the screen's own.
    fn over(&mut self, x: usize, y: usize, cells: Row) {
        let screen = Screen {
            cols: self.screen.cols,
            rows: 1,
            lines: vec![Arc::new(cells)],
            foreground: self.screen.foreground,
            background: self.screen.background,
            ..Screen::default()
        };
        let placing = Placing {
            left: self.x(x) as u32,
            top: self.y(y) as u32,
            ..self.placing
        };
        let mut painter = Painter {
            canvas: self.canvas,
            screen: &screen,
            fonts: self.fonts,
            config: self.config,
            placing,
            links: false,
        };
        painter.backgrounds(0);
        painter.text(0, None);
    }

    fn images(&self, layer: Layer) {
        let sampling = SamplingOptions::new(FilterMode::Linear, MipmapMode::Linear);
        for p in self.screen.placements.iter().filter(|p| p.layer == layer) {
            let Some(image) = self.screen.images.get(&p.image) else {
                continue;
            };
            let m = self.fonts.metrics;
            let left = self.placing.left as f32 + p.col as f32 * m.width as f32;
            let top = self.placing.top as f32 + p.row as f32 * m.height as f32;
            let to = Rect::from_xywh(
                left + p.offset.0 as f32,
                top + p.offset.1 as f32,
                p.size.0 as f32,
                p.size.1 as f32,
            );
            let (x, y, w, h) = p.source;
            let from = Rect::from_xywh(x as f32, y as f32, w as f32, h as f32);
            let mut paint = Paint::default();
            paint.set_blend_mode(BlendMode::SrcOver);
            self.canvas.draw_image_rect_with_sampling_options(
                image,
                Some((&from, SrcRectConstraint::Strict)),
                to,
                sampling,
                &paint,
            );
        }
    }

    fn scrollbar(&self, visible: f32) {
        let Scroll { total, offset, len } = self.screen.scroll;
        if visible <= 0.0 || total <= len {
            return;
        }
        let (width, height) = (self.placing.width as f32, self.placing.height as f32);
        let thick = (self.placing.left as f32 / 3.0).clamp(3.0, 12.0);
        let long = (height * len as f32 / total as f32).max(thick * 4.0);
        let top = (height - long) * offset as f32 / (total - len) as f32;
        let bar = Rect::from_xywh(width - thick - 2.0, top, thick, long);
        let mut paint = fill(color(self.screen.foreground).with_a((visible * 110.0) as u8));
        paint.set_anti_alias(true);
        self.canvas
            .draw_round_rect(bar, thick / 2.0, thick / 2.0, &paint);
    }
}

fn push(run: &mut Run, glyphs: &[(GlyphId, Point)], left: f32, baseline: f32) {
    for (glyph, at) in glyphs {
        run.glyphs.push(*glyph);
        run.points.push(Point::new(left + at.x, baseline + at.y));
    }
}

fn trace(segments: &[Segment]) -> Path {
    let mut path = PathBuilder::new();
    for segment in segments {
        match *segment {
            Segment::Move(x, y) => path.move_to((x, y)),
            Segment::Line(x, y) => path.line_to((x, y)),
            Segment::Cubic([a, b, c]) => path.cubic_to(a, b, c),
        };
    }
    path.detach()
}
