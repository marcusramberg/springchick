//! A drawer in the terminal: the same model and the same keys, in a box.
//!
//! ```text
//! ┌─ Wi-Fi ────────────────────────────────┐
//! │ wlan0                             [on] │
//! │ known                                  │
//! │ >● fjordnett-5G                    92% │
//! │     connected · wpa3                   │
//! └────────────────────────────────────────┘
//!  j/k move  ↵ disconnect  s scan
//! ```

use std::io::{IsTerminal, Read, Write};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use rustix::termios::{tcgetattr, tcgetwinsize, tcsetattr, OptionalActions, Termios};
use sc_controls_model::{Model, Prompt, Row, Shape, ShellVerb, Tone};
use sc_controls_shell::{footer, Chart, Grade, Key, Qr, Shell};
use unicode_width::UnicodeWidthStr;

use crate::Fail;

/// Between the box's sides, as the drawer is about 40 characters of its
/// mono wide.
const WIDTH: usize = 40;
const NARROWEST: usize = 16;
/// Under a row's name: its small print, and its prompt.
const INDENT: &str = "    ";
/// The tool answers its first read in well under this.
const FIRST: Duration = Duration::from_secs(5);
/// How often to look at whether the terminal has changed size.
const TICK: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Style {
    #[default]
    Plain,
    Bold,
    Dim,
    Green,
    Blue,
    Yellow,
    Red,
    /// Black on white, whatever the terminal's colours: a code to scan.
    Code,
}

impl Style {
    fn sgr(self) -> &'static str {
        match self {
            Style::Plain => "",
            Style::Bold => "\x1b[1m",
            Style::Dim => "\x1b[2m",
            Style::Green => "\x1b[32m",
            Style::Blue => "\x1b[34m",
            Style::Yellow => "\x1b[33m",
            Style::Red => "\x1b[31m",
            Style::Code => "\x1b[30;107m",
        }
    }

    fn of(tone: Option<Tone>) -> Self {
        match tone {
            None => Style::Dim,
            Some(Tone::Progress) => Style::Blue,
            Some(Tone::Attention) => Style::Yellow,
            Some(Tone::Failed) => Style::Red,
            Some(Tone::Done) => Style::Green,
        }
    }
}

type Span = (String, Style);
type Line = Vec<Span>;

fn span(text: impl Into<String>, style: Style) -> Span {
    (text.into(), style)
}

fn width(line: &[Span]) -> usize {
    line.iter().map(|(text, _)| text.width()).sum()
}

/// What the terminal shows: its lines, and where the cursor is while
/// something is being typed.
#[derive(Debug, Default, PartialEq)]
struct Frame {
    lines: Vec<Line>,
    cursor: Option<(usize, usize)>,
}

impl Frame {
    /// As escape codes, drawn over the last frame.
    fn paint(&self) -> String {
        let mut out = String::from("\x1b[H");
        for line in &self.lines {
            for (text, style) in line {
                match style {
                    Style::Plain => out += text,
                    style => out += &format!("{}{text}\x1b[0m", style.sgr()),
                }
            }
            out += "\x1b[K\r\n";
        }
        out += "\x1b[J";
        match self.cursor {
            Some((row, column)) => out += &format!("\x1b[{};{}H\x1b[?25h", row + 1, column + 1),
            None => out += "\x1b[?25l",
        }
        out
    }

    #[cfg(test)]
    fn text(&self) -> Vec<String> {
        let plain = |line: &Line| line.iter().map(|(text, _)| text.as_str()).collect();
        self.lines.iter().map(plain).collect()
    }
}

/// `text`, or as much of it as fits `columns` before an ellipsis.
fn fit(text: &str, columns: usize) -> String {
    if text.width() <= columns {
        return text.to_string();
    }
    let mut cut = String::new();
    for c in text.chars() {
        if format!("{cut}{c}…").width() > columns {
            break;
        }
        cut.push(c);
    }
    format!("{}…", cut.trim_end())
}

/// `text` on lines of `columns`, broken at spaces where it can be.
fn wrap(text: &str, columns: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let joined = match line.is_empty() {
            true => word.to_string(),
            false => format!("{line} {word}"),
        };
        if joined.width() <= columns {
            line = joined;
            continue;
        }
        if !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        for c in word.chars() {
            if format!("{line}{c}").width() > columns && !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            line.push(c);
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// One line inside the box: `left` from its left side, `right` up to its
/// right.
fn boxed(left: Line, right: Line, inner: usize) -> Line {
    let gap = (inner - 2).saturating_sub(width(&left) + width(&right));
    let mut line = vec![span("│ ", Style::Plain)];
    line.extend(left);
    line.push(span(" ".repeat(gap), Style::Plain));
    line.extend(right);
    line.push(span(" │", Style::Plain));
    line
}

/// Whose a line of the list is, for keeping the right ones in view.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Heading,
    Row(usize),
    Prompt,
}

/// A code in half-height blocks, two of its squares to a character, with
/// white round it and what it is for under it.
fn code_lines(code: &Qr, inner: usize) -> Vec<Line> {
    const QUIET: usize = 2;
    let room = (inner - 2).saturating_sub(INDENT.len());
    let side = code.size + 2 * QUIET;
    if side > room {
        let note = "the terminal is too narrow for the code";
        let left = vec![
            span(INDENT, Style::Plain),
            span(fit(note, room), Style::Dim),
        ];
        return vec![boxed(left, Vec::new(), inner)];
    }
    // Outside the code, and so in the white round it, nothing is dark.
    let dark = |x: usize, y: usize| match (x.checked_sub(QUIET), y.checked_sub(QUIET)) {
        (Some(x), Some(y)) => code.dark(x, y),
        _ => false,
    };
    let mut lines = Vec::new();
    for y in (0..side).step_by(2) {
        let blocks = (0..side).map(|x| match (dark(x, y), dark(x, y + 1)) {
            (true, true) => '█',
            (true, false) => '▀',
            (false, true) => '▄',
            (false, false) => ' ',
        });
        let left = vec![
            span(INDENT, Style::Plain),
            span(blocks.collect::<String>(), Style::Code),
        ];
        lines.push(boxed(left, Vec::new(), inner));
    }
    let left = vec![
        span(INDENT, Style::Plain),
        span(fit("scan to log in on a phone", room), Style::Dim),
    ];
    lines.push(boxed(left, Vec::new(), inner));
    lines
}

/// A series as a line of blocks, an eighth of the row's height to each
/// step, blue where it was on its way up, over the times at its two ends.
fn chart_lines(series: &[sc_controls_model::Point], inner: usize) -> Vec<Line> {
    const BLOCKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let chart = Chart::new(series);
    let columns = (inner - 2).saturating_sub(INDENT.len());
    let readings = chart.points.len().saturating_sub(1) as f32;
    let mut runs: Line = Vec::new();
    for column in 0..columns {
        // The readings are evenly spaced, and so are the columns.
        let along = column as f32 / columns.saturating_sub(1).max(1) as f32;
        let Some((_, level, charging)) = chart.points.get((along * readings).round() as usize)
        else {
            break;
        };
        let block = BLOCKS[((level * 7.0).round() as usize).min(7)];
        let style = if *charging { Style::Blue } else { Style::Plain };
        match runs.last_mut() {
            Some((run, drawn)) if *drawn == style => run.push(block),
            _ => runs.push(span(block, style)),
        }
    }
    let mut blocks: Line = vec![span(INDENT, Style::Plain)];
    blocks.extend(runs);
    let since = vec![
        span(INDENT, Style::Plain),
        span(fit(&chart.since, columns.saturating_sub(4)), Style::Dim),
    ];
    vec![
        boxed(blocks, Vec::new(), inner),
        boxed(since, vec![span("now", Style::Dim)], inner),
    ]
}

/// How full a row's level is, as a line under its name: in the colour of
/// how much there is, with the rest of it faint. A slider's is plain, dim
/// while muted, and yellow past full.
fn meter_line(row: &Row, level: f32, inner: usize) -> Line {
    let over = level > 1.0;
    let level = level.clamp(0.0, 1.0);
    let columns = (inner - 2).saturating_sub(INDENT.len());
    // Never empty with something in it.
    let filled = (level * columns as f32).round() as usize;
    let filled = filled.max((level > 0.0) as usize).min(columns);
    // A slider is a setting, not a charge running down.
    let style = match Grade::of(level) {
        _ if over => Style::Yellow,
        _ if row.is_slider() && row.muted => Style::Dim,
        _ if row.is_slider() => Style::Plain,
        Grade::Low => Style::Red,
        Grade::Fair => Style::Yellow,
        Grade::Good => Style::Green,
    };
    let left = vec![
        span(INDENT, Style::Plain),
        span("━".repeat(filled), style),
        span("━".repeat(columns - filled), Style::Dim),
    ];
    boxed(left, Vec::new(), inner)
}

fn now() -> u64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs())
}

/// `flash` is what was just done to the row, said where it ends.
fn row_lines(row: &Row, selected: bool, flash: Option<&str>, inner: usize) -> Vec<Line> {
    // A series is a chart in the row's place.
    if !row.series.is_empty() {
        return chart_lines(&row.series, inner);
    }
    let room = inner - 2;
    // What the row ends in: the word for what was just done, its choice
    // between chevrons, its own key, or its trailing text.
    let end: Line = match (flash, &row.choice, &row.key, &row.trailing) {
        (Some(says), ..) => vec![span(says, Style::Green)],
        // Picked and not yet applied: waiting, in amber.
        (None, Some(choice), ..) if choice.pending() => vec![
            span("‹ ", Style::Yellow),
            span(choice.shown(), Style::Yellow),
            span(" ›", Style::Yellow),
        ],
        (None, Some(choice), ..) => vec![
            span("‹ ", Style::Dim),
            span(choice.shown(), Style::Plain),
            span(" ›", Style::Dim),
        ],
        (None, None, Some(key), _) => vec![span(format!("[{key}]"), Style::Dim)],
        (None, None, None, trailing) => {
            let age = row.since.map(|since| sc_controls_shell::ago(now(), since));
            let said: Vec<&str> = [age.as_deref(), trailing.as_deref()]
                .into_iter()
                .flatten()
                .collect();
            match said.is_empty() {
                true => Vec::new(),
                false => vec![span(said.join(" · "), Style::Dim)],
            }
        }
    };
    let name_room = room.saturating_sub(3 + width(&end) + 1);
    let name_style = if selected { Style::Bold } else { Style::Plain };
    let left = vec![
        span(if selected { ">" } else { " " }, Style::Bold),
        match row.marker {
            Some(m) => {
                let glyph = match (m.shape, m.hollow) {
                    (Shape::Round, false) => "●",
                    (Shape::Round, true) => "○",
                    (Shape::Square, false) => "■",
                    (Shape::Square, true) => "□",
                };
                span(
                    glyph,
                    if m.tone.is_some() {
                        Style::of(m.tone)
                    } else {
                        Style::Dim
                    },
                )
            }
            None => span(if row.mark { "●" } else { " " }, Style::Green),
        },
        span(" ", Style::Plain),
        span(fit(&row.name, name_room), name_style),
    ];
    let mut lines = vec![boxed(left, end, inner)];
    if let Some(level) = row.level {
        lines.push(meter_line(row, level, inner));
    }
    if let Some(sub) = &row.sub {
        let style = Style::of(row.tone);
        let sub = fit(sub, room.saturating_sub(INDENT.len()));
        let left = vec![span(INDENT, Style::Plain), span(sub, style)];
        lines.push(boxed(left, Vec::new(), inner));
    }
    if let Some(code) = row.qr.as_deref().and_then(Qr::new) {
        lines.extend(code_lines(&code, inner));
    }
    lines
}

/// The question, its field or its code, and what was wrong with the last
/// answer. Hands back which of its lines the field is and the column typing
/// has reached, for a prompt with a field.
fn prompt_lines(
    prompt: &Prompt,
    typed: usize,
    inner: usize,
) -> (Vec<Line>, Option<(usize, usize)>) {
    let room = (inner - 2).saturating_sub(INDENT.len());
    let indented = |text: String, style| {
        let left = vec![span(INDENT, Style::Plain), span(text, style)];
        boxed(left, Vec::new(), inner)
    };
    let mut lines: Vec<Line> = wrap(&prompt.label, room)
        .into_iter()
        .map(|line| indented(line, Style::Dim))
        .collect();
    let mut field = None;
    if prompt.kind.typed() {
        // Typed past the field's end, the last of it shows.
        let dots = typed.min(room.saturating_sub(3));
        let left = vec![
            span(INDENT, Style::Plain),
            span("› ", Style::Blue),
            span("•".repeat(dots), Style::Plain),
        ];
        field = Some((lines.len(), 2 + width(&left)));
        lines.push(boxed(left, Vec::new(), inner));
    } else if let Some(code) = &prompt.code {
        // The digits typed on the other device so far in full, the rest
        // dim.
        let typed = prompt.entered.unwrap_or(usize::MAX);
        let mut digits = 0;
        let mut left = vec![span(INDENT, Style::Plain)];
        for c in fit(code, room.saturating_sub(INDENT.len())).chars() {
            let digit = c.is_ascii_alphanumeric();
            digits += usize::from(digit);
            let style = match digit && digits > typed {
                true => Style::Dim,
                false => Style::Bold,
            };
            left.push(span(c.to_string(), style));
        }
        lines.push(boxed(left, Vec::new(), inner));
    }
    if let Some(error) = &prompt.error {
        lines.extend(
            wrap(error, room)
                .into_iter()
                .map(|line| indented(line, Style::Red)),
        );
    }
    (lines, field)
}

/// The drawer in a terminal of `columns` by `rows`. `top` is how far the
/// list is scrolled, kept from frame to frame. `link` is one the drawer
/// was asked to open: a terminal can only show it, whole, to be followed.
fn frame<I>(
    model: &Model<I>,
    shell: &Shell,
    link: Option<&str>,
    top: &mut usize,
    (columns, rows): (usize, usize),
) -> Frame {
    let (selected, typed) = (shell.selected(), shell.typed());
    let inner = WIDTH.min(columns.saturating_sub(2)).max(NARROWEST);
    let room = inner - 2;
    let rule = |count: usize| "─".repeat(count);

    // ---- what stays put above the list
    let title = fit(&model.title, inner.saturating_sub(4));
    let mut head: Vec<Line> = vec![vec![
        span("┌─ ", Style::Plain),
        span(title.clone(), Style::Bold),
        span(" ", Style::Plain),
        span(rule(inner.saturating_sub(3 + title.width())), Style::Plain),
        span("┐", Style::Plain),
    ]];
    if let Some(switch) = &model.switch {
        let state = if switch.on { "[on]" } else { "[off]" };
        let (state, note) = match &switch.blocked {
            Some(why) => (span(state, Style::Dim), format!(" blocked: {why}")),
            None => (span(state, Style::Plain), String::new()),
        };
        let label_room = room.saturating_sub(state.0.width() + 1);
        let label = fit(&switch.label, label_room);
        let note = fit(&note, label_room.saturating_sub(label.width()));
        let left = vec![span(label, Style::Plain), span(note, Style::Dim)];
        head.push(boxed(left, vec![state], inner));
    }

    // ---- the list
    let mut body: Vec<(Line, Part)> = Vec::new();
    let mut cursor = None;
    let mut asked = false;
    let mut ask = |body: &mut Vec<(Line, Part)>, prompt: &Prompt| {
        let (lines, field) = prompt_lines(prompt, typed, inner);
        if let Some((field, column)) = field {
            cursor = Some((body.len() + field, column));
        }
        body.extend(lines.into_iter().map(|line| (line, Part::Prompt)));
    };
    let mut index = 0;
    for section in &model.sections {
        if let Some(title) = &section.title {
            let count = section.count.as_deref().unwrap_or("");
            let left = vec![span(fit(title, room), Style::Dim)];
            let line = boxed(left, vec![span(count, Style::Dim)], inner);
            body.push((line, Part::Heading));
        }
        for row in &section.rows {
            let flash = shell.flash().filter(|(id, _)| *id == row.id);
            // In a terminal a link is shown, not opened.
            let flash = flash.map(|(_, says)| {
                if says == ShellVerb::Open.done() {
                    "below"
                } else {
                    says
                }
            });
            let lines = row_lines(row, selected == Some(row.id.as_str()), flash, inner);
            body.extend(lines.into_iter().map(|line| (line, Part::Row(index))));
            index += 1;
            if let Some(prompt) = model.prompt.as_ref().filter(|p| p.row == row.id) {
                ask(&mut body, prompt);
                asked = true;
            }
        }
    }
    // A question about a row that is not listed still has to be seen.
    if let Some(prompt) = model.prompt.as_ref().filter(|_| !asked) {
        ask(&mut body, prompt);
    }

    // ---- what stays put under it
    let status = model.status.as_ref();
    let mut said = status.map_or(Vec::new(), |s| wrap(&s.text, room));
    if said.is_empty() {
        said.push(String::new());
    }
    let tone = Style::of(status.and_then(|s| s.tone));
    let mut foot: Vec<Line> = said
        .into_iter()
        .map(|line| boxed(vec![span(line, tone)], Vec::new(), inner))
        .collect();
    foot.push(vec![span(format!("└{}┘", rule(inner)), Style::Plain)]);
    let mut keys: Line = Vec::new();
    for (key, label) in footer(model, selected) {
        let hint = format!("{key} {label}");
        if !keys.is_empty() && width(&keys) + 2 + hint.width() > inner + 2 {
            foot.push(std::mem::take(&mut keys));
        }
        let gap = if keys.is_empty() { " " } else { "  " };
        keys.push(span(format!("{gap}{key}"), Style::Plain));
        keys.push(span(format!(" {label}"), Style::Dim));
    }
    foot.push(keys);
    if let Some(link) = link {
        foot.push(vec![span(format!(" {link}"), Style::Plain)]);
    }

    // ---- the list's window: the prompt, or else the selection, stays in
    // it with a line to spare, and a cut edge fades
    let window = rows.saturating_sub(head.len() + foot.len()).max(1);
    let selection = selected.and_then(|id| model.rows().position(|r| r.id == id));
    let wanted = match model.prompt {
        Some(_) => Part::Prompt,
        None => Part::Row(selection.unwrap_or(0)),
    };
    let first = body.iter().position(|(_, part)| *part == wanted);
    let last = body.iter().rposition(|(_, part)| *part == wanted);
    let furthest = body.len().saturating_sub(window);
    if let (Some(first), Some(last)) = (first, last) {
        let mut keep = |first: usize, last: usize| {
            if first < *top + 1 {
                *top = first.saturating_sub(1);
            } else if last + 2 > *top + window {
                *top = last + 2 - window;
            }
        };
        // With the selection, when there is room, what the selection can't
        // move to on either side of it: a heading, rows only to be read.
        let read: Vec<bool> = model.rows().map(|row| row.verbs.is_empty()).collect();
        let quiet = |(_, part): &(Line, Part)| match part {
            Part::Row(index) => read[*index],
            Part::Heading => true,
            Part::Prompt => false,
        };
        if model.prompt.is_none() {
            let before = body[..first].iter().rposition(|line| !quiet(line));
            let after = body[last + 1..].iter().position(|line| !quiet(line));
            let after = after.map_or(body.len() - 1, |next| last + next);
            keep(before.map_or(0, |line| line + 1), after);
        }
        keep(first, last);
    }
    *top = (*top).min(furthest);
    let cut_above = *top > 0;
    let cut_below = *top + window < body.len();
    let shown = body.len().min(window);
    // The box's sides stay as they are.
    let faded = |mut line: Line| {
        let sides = line.len().saturating_sub(1);
        line[1.min(sides)..sides]
            .iter_mut()
            .for_each(|(_, style)| *style = Style::Dim);
        line
    };

    let mut lines = head;
    for (at, (line, _)) in body.into_iter().enumerate().skip(*top).take(window) {
        let edge = (cut_above && at == *top) || (cut_below && at + 1 == *top + shown);
        lines.push(if edge { faded(line) } else { line });
    }
    let cursor = cursor
        .filter(|(line, _)| (*top..*top + shown).contains(line))
        .map(|(line, column)| (lines.len() - shown + line - *top, column));
    lines.extend(foot);
    Frame { lines, cursor }
}

/// A key, or the terminal's way of saying stop.
#[derive(Debug, PartialEq, Eq)]
enum Typed {
    Key(Key),
    /// Ctrl-C, Ctrl-D, or the terminal gone.
    Quit,
}

/// The keys in `bytes`, which keeps what is not yet a whole one.
fn decode(bytes: &mut Vec<u8>) -> Vec<Typed> {
    let mut keys = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let rest = &bytes[at..];
        match rest[0] {
            0x1b => match rest.get(1) {
                // Escape by itself is the whole of what was read.
                None => {
                    keys.push(Typed::Key(Key::Escape));
                    at += 1;
                }
                Some(b'[' | b'O') => {
                    let Some(end) = rest[2..].iter().position(|b| (0x40..=0x7e).contains(b)) else {
                        break;
                    };
                    match rest[2 + end] {
                        b'A' if end == 0 => keys.push(Typed::Key(Key::Up)),
                        b'B' if end == 0 => keys.push(Typed::Key(Key::Down)),
                        _ => {}
                    }
                    at += 3 + end;
                }
                // Alt held: not a key the drawer has.
                Some(_) => at += 2,
            },
            b'\r' | b'\n' => {
                keys.push(Typed::Key(Key::Enter));
                at += 1;
            }
            0x7f | 0x08 => {
                keys.push(Typed::Key(Key::Backspace));
                at += 1;
            }
            0x03 | 0x04 => {
                keys.push(Typed::Quit);
                at += 1;
            }
            byte if byte < 0x20 => at += 1,
            // One character, however many bytes it is.
            lead => {
                let len = match lead {
                    _ if lead < 0x80 => 1,
                    _ if lead >> 5 == 0b110 => 2,
                    _ if lead >> 4 == 0b1110 => 3,
                    _ if lead >> 3 == 0b11110 => 4,
                    _ => 0,
                };
                // The rest of it is still arriving.
                if rest.len() < len {
                    break;
                }
                match std::str::from_utf8(&rest[..len]) {
                    Ok(text) if len > 0 => {
                        keys.extend(text.chars().map(|c| Typed::Key(Key::Char(c))));
                        at += len;
                    }
                    _ => at += 1,
                }
            }
        }
    }
    // What was typed may be a password.
    bytes[..at].fill(0);
    bytes.drain(..at);
    keys
}

/// The terminal in raw mode on its other screen, until dropped.
struct Screen(Termios);

impl Screen {
    fn enter() -> std::io::Result<Self> {
        let saved = tcgetattr(std::io::stdin())?;
        let mut raw = saved.clone();
        raw.make_raw();
        tcsetattr(std::io::stdin(), OptionalActions::Now, &raw)?;
        let mut out = std::io::stdout().lock();
        out.write_all(b"\x1b[?1049h\x1b[?25l")?;
        out.flush()?;
        Ok(Screen(saved))
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(b"\x1b[?25h\x1b[?1049l");
        let _ = out.flush();
        let _ = tcsetattr(std::io::stdin(), OptionalActions::Now, &self.0);
    }
}

/// For the escape code that hands the terminal something to copy.
fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for group in bytes.chunks(3) {
        let padded = [
            group[0],
            *group.get(1).unwrap_or(&0),
            *group.get(2).unwrap_or(&0),
        ];
        let bits = u32::from_be_bytes([0, padded[0], padded[1], padded[2]]);
        for digit in 0..4 {
            match digit <= group.len() {
                true => out.push(DIGITS[(bits >> (18 - 6 * digit)) as usize & 63] as char),
                false => out.push('='),
            }
        }
    }
    out
}

fn size() -> (usize, usize) {
    match tcgetwinsize(std::io::stdout()) {
        Ok(size) if size.ws_col > 0 && size.ws_row > 0 => {
            (size.ws_col as usize, size.ws_row as usize)
        }
        _ => (80, 24),
    }
}

enum Event {
    Tool(sc_controls_client::Event),
    Typed(Typed),
}

/// Runs a tool's drawer in the terminal until it is closed: one more
/// client on the socket at `path`. `name` is the tool's, for when there is
/// nothing to show.
pub(crate) fn run(name: &str, path: &Path) -> Result<(), Fail> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err(Fail::new(
            "the drawer needs a terminal; see --help for the rest",
        ));
    }
    let (events, inbox) = mpsc::channel();
    let news = events.clone();
    let tool = sc_controls_client::connect(path, move |event| {
        let _ = news.send(Event::Tool(event));
    })
    .map_err(|e| Fail::new(format!("{name} isn't running: {e}")))?;
    let nothing = || Fail::new(format!("{name}: nothing to control"));
    let mut model = match inbox.recv_timeout(FIRST) {
        Ok(Event::Tool(sc_controls_client::Event::Model(Some(model)))) => match &model.absent {
            Some(why) => return Err(Fail::new(format!("{name}: {why}"))),
            None => *model,
        },
        Ok(Event::Tool(sc_controls_client::Event::Gone(reason))) => {
            return Err(Fail::new(format!("{name}: {reason}")))
        }
        _ => return Err(nothing()),
    };

    let screen = Screen::enter().map_err(|e| Fail::new(format!("the terminal: {e}")))?;
    tool.visible(true);
    thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let (mut read, mut bytes) = ([0; 64], Vec::new());
        loop {
            let count = stdin.read(&mut read).unwrap_or(0);
            if count == 0 {
                let _ = events.send(Event::Typed(Typed::Quit));
                return;
            }
            bytes.extend_from_slice(&read[..count]);
            read.fill(0);
            for typed in decode(&mut bytes) {
                if events.send(Event::Typed(typed)).is_err() {
                    return;
                }
            }
        }
    });

    let mut shell = Shell::default();
    let mut top = 0;
    let mut drawn = String::new();
    let mut link: Option<String> = None;
    let mut ticked = Instant::now();
    let ended = loop {
        shell.sync(&model);
        shell.tick(ticked.elapsed().as_secs_f32());
        ticked = Instant::now();
        let frame = frame(&model, &shell, link.as_deref(), &mut top, size());
        let paint = frame.paint();
        if paint != drawn {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(paint.as_bytes()).and_then(|_| out.flush());
            drawn = paint;
        }
        match inbox.recv_timeout(TICK) {
            Ok(Event::Tool(sc_controls_client::Event::Model(Some(next)))) => {
                model = *next;
                // Nothing to show any more: an open drawer closes.
                if let Some(why) = &model.absent {
                    break Err(Fail::new(format!("{name}: {why}")));
                }
            }
            Ok(Event::Tool(sc_controls_client::Event::Model(None))) => break Err(nothing()),
            Ok(Event::Tool(sc_controls_client::Event::Gone(reason))) => {
                break Err(Fail::new(format!("{name}: {reason}")))
            }
            Ok(Event::Typed(Typed::Key(key))) => {
                let outcome = shell.key(&model, key);
                outcome.messages.into_iter().for_each(|m| tool.send(m));
                for action in outcome.shell {
                    match action.verb {
                        // The terminal's own clipboard, wherever it is.
                        ShellVerb::Copy => {
                            let mut out = std::io::stdout().lock();
                            let copy = format!("\x1b]52;c;{}\x07", base64(action.value.as_bytes()));
                            let _ = out.write_all(copy.as_bytes()).and_then(|_| out.flush());
                        }
                        ShellVerb::Open => link = Some(action.value),
                        // Only a shell knows where a block's window is.
                        ShellVerb::Focus => {}
                    }
                }
                if outcome.close {
                    break Ok(());
                }
            }
            Ok(Event::Typed(Typed::Quit)) | Err(RecvTimeoutError::Disconnected) => {
                shell.close(&model).into_iter().for_each(|m| tool.send(m));
                break Ok(());
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    };
    drop(screen);
    ended
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_controls_wifi::{AccessPoint, Event as News, Snapshot, Tool};

    fn ap(ssid: &str, strength: u8, rsn_flags: u32) -> AccessPoint {
        AccessPoint {
            ssid: ssid.into(),
            strength,
            flags: (rsn_flags != 0) as u32,
            wpa_flags: 0,
            rsn_flags,
        }
    }

    /// The spec's machine, at home.
    fn home() -> Snapshot {
        Snapshot {
            device: "wlan0".into(),
            enabled: true,
            hardware_enabled: true,
            hotspot: false,
            state: 100,
            connectivity: 4,
            active: Some(b"fjordnett-5G".to_vec()),
            access_points: vec![
                ap("fjordnett-5G", 92, 0x488),
                ap("fjordnett", 81, 0x188),
                ap("Kaffebrenneriet", 64, 0),
                ap("Telenor-7F21", 47, 0x188),
                ap("eduroam", 38, 0x288),
            ],
            saved: vec![b"fjordnett-5G".to_vec(), b"fjordnett".to_vec()],
        }
    }

    fn tool(snapshot: Snapshot) -> Tool {
        let mut tool = Tool::default();
        tool.snapshot(Some(snapshot), 0);
        tool
    }

    /// The frame after `keys`, in a terminal of `size`.
    fn drawn(tool: &Tool, keys: &[Key], size: (usize, usize)) -> Frame {
        let model = tool.model().unwrap();
        let mut shell = Shell::default();
        let mut top = 0;
        shell.sync(&model);
        frame(&model, &shell, None, &mut top, size);
        for key in keys {
            shell.key(&model, *key);
            frame(&model, &shell, None, &mut top, size);
        }
        frame(&model, &shell, None, &mut top, size)
    }

    const ROOMY: (usize, usize) = (80, 40);

    /// The frame as it stands, in a terminal of `size`.
    fn frame_of<I>(model: &Model<I>, shell: &Shell, size: (usize, usize)) -> Frame {
        frame(model, shell, None, &mut 0, size)
    }

    fn styles(frame: &Frame, line: usize) -> Vec<Style> {
        frame.lines[line].iter().map(|(_, style)| *style).collect()
    }

    #[test]
    fn at_home_it_is_the_drawer_in_a_box() {
        let frame = drawn(&tool(home()), &[], ROOMY);
        let expected = [
            "┌─ Wi-Fi ────────────────────────────────┐",
            "│ wlan0                             [on] │",
            "│ known                                  │",
            "│ >● fjordnett-5G                    92% │",
            "│     connected · wpa3                   │",
            "│    fjordnett                       81% │",
            "│     wpa2                               │",
            "│ nearby                               3 │",
            "│    Kaffebrenneriet                 64% │",
            "│     open                               │",
            "│    Telenor-7F21                    47% │",
            "│     wpa2                               │",
            "│    eduroam                         38% │",
            "│     enterprise · not supported yet     │",
            "│                                        │",
            "└────────────────────────────────────────┘",
            " j/k move  ↵ disconnect  d forget  s scan",
            " t on/off  esc close",
        ];
        assert_eq!(frame.text(), expected);
        assert_eq!(frame.cursor, None);
        // The connected row's dot is green, and the selected name stands out.
        assert_eq!(styles(&frame, 3)[2], Style::Green);
        assert_eq!(styles(&frame, 3)[4], Style::Bold);
        assert_eq!(styles(&frame, 5)[4], Style::Plain);
    }

    #[test]
    fn the_selection_moves_and_the_keys_follow_it() {
        let frame = drawn(
            &tool(home()),
            &[Key::Char('j'), Key::Down, Key::Down],
            ROOMY,
        );
        let text = frame.text();
        assert_eq!(text[3], "│  ● fjordnett-5G                    92% │");
        assert_eq!(text[10], "│ >  Telenor-7F21                    47% │");
        assert_eq!(text[16], " j/k move  ↵ connect  s scan  t on/off");
    }

    #[test]
    fn a_prompt_opens_under_its_row_with_the_cursor_in_it() {
        let mut expired = tool(Snapshot {
            state: 30,
            active: None,
            ..home()
        });
        let wanted = News::SecretsWanted {
            ssid: b"fjordnett-5G".to_vec(),
        };
        expired.event(wanted, 0);
        let keys: Vec<Key> = "hunter".chars().map(Key::Char).collect();
        let frame = drawn(&expired, &keys, ROOMY);
        let text = frame.text();
        let expected = [
            "│ >  fjordnett-5G                    92% │",
            "│     wpa3                               │",
            "│     fjordnett-5G's password has        │",
            "│     changed. Enter the new one.        │",
            "│     › ••••••                           │",
            "│    fjordnett                       81% │",
        ];
        assert_eq!(text[3..9], expected);
        assert_eq!(frame.cursor, Some((7, 14)));
        assert_eq!(text[17], "│ fjordnett-5G needs a new password      │");
        assert_eq!(styles(&frame, 17)[1], Style::Yellow);
        assert_eq!(text[19], " ↵ join  esc cancel");
        assert!(frame.paint().ends_with("\x1b[8;15H\x1b[?25h"));
        // Nothing typed shows as what it is.
        assert!(!frame.paint().contains("hunter"));
    }

    #[test]
    fn a_code_to_type_elsewhere_has_no_field_and_lights_what_was_typed() {
        use sc_controls_bluetooth::{Ask, Device, Event, Snapshot, Tool};
        let keyboard = Device {
            address: "D4:3F:EB:62:19:3A".into(),
            alias: "Keychron K8".into(),
            named: true,
            icon: Some("input-keyboard".into()),
            rssi: Some(-55),
            ..Device::default()
        };
        let mut tool = Tool::default();
        let snapshot = Snapshot {
            adapter: "hci0".into(),
            powered: true,
            devices: vec![keyboard],
            ..Snapshot::default()
        };
        tool.snapshot(Ok(snapshot), 0);
        tool.act(Some("D4:3F:EB:62:19:3A"), "pair", 0);
        let shown = Ask::Display {
            device: "D4:3F:EB:62:19:3A".into(),
            passkey: 291_604,
            entered: 2,
        };
        tool.event(Event::Asked(shown), 0);
        let (frame, _) = after(&tool.model(), &[Key::Char('1')]);
        let text = frame.text();
        assert_eq!(text[3], "│ >  Keychron K8                         │");
        assert_eq!(text[5], "│     Type this on Keychron K8, then     │");
        assert_eq!(text[7], "│     291 604                            │");
        // Two digits typed on the keyboard; the rest still to come.
        let styles = styles(&frame, 7);
        assert_eq!(styles.iter().filter(|s| **s == Style::Dim).count(), 4);
        assert_eq!(frame.cursor, None);
        assert_eq!(text.last().unwrap(), " esc cancel");
    }

    #[test]
    fn a_wrong_password_is_said_in_red_under_the_field() {
        let mut wrong = tool(home());
        wrong.act(Some("Telenor-7F21"), "connect", 0);
        let guess = sc_controls_model::SecretString::from("not-the-one".to_string());
        wrong.answer("Telenor-7F21", guess, 0);
        wrong.event(News::Failed { reason: 8 }, 0);
        let frame = drawn(&wrong, &[], ROOMY);
        let text = frame.text();
        assert_eq!(text[12], "│     Password for Telenor-7F21          │");
        assert_eq!(text[13], "│     ›                                  │");
        assert_eq!(text[14], "│     That password didn't work.         │");
        assert_eq!(styles(&frame, 14)[2], Style::Red);
        assert_eq!(text[17], "│ wrong password for Telenor-7F21        │");
        assert_eq!(styles(&frame, 17)[1], Style::Red);
    }

    #[test]
    fn off_and_blocked_there_is_only_the_switch() {
        let off = Snapshot {
            enabled: false,
            state: 20,
            active: None,
            access_points: Vec::new(),
            ..home()
        };
        let expected = [
            "┌─ Wi-Fi ────────────────────────────────┐",
            "│ wlan0                            [off] │",
            "│ Wi-Fi is off.                          │",
            "└────────────────────────────────────────┘",
            " t on/off  esc close",
        ];
        assert_eq!(drawn(&tool(off.clone()), &[], ROOMY).text(), expected);

        let blocked = Snapshot {
            hardware_enabled: false,
            ..off
        };
        let expected = [
            "┌─ Wi-Fi ────────────────────────────────┐",
            "│ wlan0 blocked: hardware switch   [off] │",
            "│ Wi-Fi is blocked by the hardware       │",
            "│ switch.                                │",
            "└────────────────────────────────────────┘",
            " t on/off  esc close",
        ];
        assert_eq!(drawn(&tool(blocked), &[], ROOMY).text(), expected);
    }

    #[test]
    fn in_a_short_terminal_only_the_rows_scroll() {
        let size = (80, 12);
        let top = drawn(&tool(home()), &[], size);
        let expected = [
            "┌─ Wi-Fi ────────────────────────────────┐",
            "│ wlan0                             [on] │",
            "│ known                                  │",
            "│ >● fjordnett-5G                    92% │",
            "│     connected · wpa3                   │",
            "│    fjordnett                       81% │",
            "│     wpa2                               │",
            "│ nearby                               3 │",
            "│                                        │",
            "└────────────────────────────────────────┘",
            " j/k move  ↵ disconnect  d forget  s scan",
            " t on/off  esc close",
        ];
        assert_eq!(top.text(), expected);
        // The edge that cuts the list fades, between the box's sides.
        assert_eq!(styles(&top, 7)[..3], [Style::Plain, Style::Dim, Style::Dim]);
        assert_eq!(styles(&top, 2)[1], Style::Dim);
        assert_eq!(styles(&top, 3)[4], Style::Bold);

        // j held down never takes the selection out of view.
        let mut keys = Vec::new();
        for id in [
            "fjordnett",
            "Kaffebrenneriet",
            "Telenor-7F21",
            // The last that anything can be done with: eduroam, under it,
            // is only to be read.
            "Telenor-7F21",
            "Telenor-7F21",
        ] {
            keys.push(Key::Char('j'));
            let frame = drawn(&tool(home()), &keys, size);
            let text = frame.text();
            assert_eq!(text.len(), 12);
            assert_eq!(text[..2], expected[..2]);
            // The keys take a line or two, and the list what they leave.
            let rule = text.iter().position(|line| line.starts_with('└'));
            assert!(matches!(rule, Some(9 | 10)), "{rule:?}");
            let at = text
                .iter()
                .position(|line| line.starts_with("│ >"))
                .unwrap();
            assert!(text[at].contains(id), "{id}: {}", text[at]);
            assert!(styles(&frame, at).contains(&Style::Bold));
        }
        // Which stays in view under the selection, as far down as it goes.
        let bottom = drawn(&tool(home()), &keys, size);
        assert_eq!(
            bottom.text()[4..8],
            [
                "│ >  Telenor-7F21                    47% │",
                "│     wpa2                               │",
                "│    eduroam                         38% │",
                "│     enterprise · not supported yet     │",
            ]
        );
        assert_eq!(
            bottom.text()[10..],
            [" j/k move  ↵ connect  s scan  t on/off", " esc close"]
        );
        assert_eq!(
            styles(&bottom, 2)[..3],
            [Style::Plain, Style::Dim, Style::Dim]
        );
        // And back up.
        let keys = [vec![Key::Down; 4], vec![Key::Up; 4]].concat();
        assert_eq!(drawn(&tool(home()), &keys, size).text(), expected);
    }

    #[test]
    fn a_narrow_terminal_gets_a_narrow_box_and_every_line_is_as_wide() {
        let mut crowded = home();
        crowded
            .access_points
            .push(ap("DIRECT-7a-HP LaserJet Pro MFP M28w", 70, 0x188));
        crowded.access_points.push(ap("喫茶店のワイファイ", 60, 0));
        let frame = drawn(&tool(crowded), &[], (32, 40));
        let text = frame.text();
        assert_eq!(text[0], "┌─ Wi-Fi ──────────────────────┐");
        assert!(text.contains(&"│    DIRECT-7a-HP LaserJe… 70% │".to_string()));
        assert!(text.contains(&"│     enterprise · not suppor… │".to_string()));
        let boxed = text.iter().filter(|line| line.starts_with(['│', '┌', '└']));
        for line in boxed {
            assert_eq!(line.width(), 32, "{line}");
        }
        assert!(text.iter().all(|line| line.width() <= 32));
    }

    #[test]
    fn keys_come_out_of_the_bytes_a_terminal_sends() {
        let keys = |bytes: &[u8]| {
            let mut bytes = bytes.to_vec();
            let keys = decode(&mut bytes);
            (keys, bytes)
        };
        let key = |key| Typed::Key(key);
        assert_eq!(
            keys(b"jk\r").0,
            [key(Key::Char('j')), key(Key::Char('k')), key(Key::Enter)]
        );
        assert_eq!(keys(b"\x1b").0, [key(Key::Escape)]);
        assert_eq!(
            keys(b"\x1b[A\x1b[B\x1bOA").0,
            [key(Key::Up), key(Key::Down), key(Key::Up)]
        );
        assert_eq!(
            keys(b"\x7f\x08").0,
            [key(Key::Backspace), key(Key::Backspace)]
        );
        assert_eq!(keys(b"\x03").0, [Typed::Quit]);
        assert_eq!(
            keys("æ→".as_bytes()).0,
            [key(Key::Char('æ')), key(Key::Char('→'))]
        );
        // Keys the drawer has no use for: other arrows, function keys, Alt, Tab.
        assert_eq!(
            keys(b"\x1b[C\x1b[1;5A\x1b[15~\x1bx\ta").0,
            [key(Key::Char('a'))]
        );
        // Half a character, or half a sequence, waits for the rest.
        let (first, mut rest) = keys(&"jø".as_bytes()[..2]);
        assert_eq!((first, rest.len()), (vec![key(Key::Char('j'))], 1));
        rest.push("ø".as_bytes()[1]);
        assert_eq!(decode(&mut rest), [key(Key::Char('ø'))]);
        assert_eq!(keys(b"\x1b[").1, b"\x1b[");
        // Bytes that are no character are dropped.
        assert_eq!(keys(b"\xffa").0, [key(Key::Char('a'))]);
    }

    /// A small tailnet, as the Tailscale tool has it.
    fn tailnet(
        change: impl FnOnce(&mut sc_controls_tailscale::Snapshot),
    ) -> sc_controls_tailscale::Tool {
        use sc_controls_tailscale::{Backend, Daemon, Path, Peer, Place, Snapshot};
        let peer = |id: &str, name: &str, online: bool| Peer {
            id: id.into(),
            name: name.into(),
            address: format!("{name}.tail3f2a.ts.net"),
            os: "linux".into(),
            online,
            path: Path::Direct,
            ip: Some("100.101.7.12".into()),
            ..Peer::default()
        };
        let mut snapshot = Snapshot {
            state: Backend::Running,
            want: true,
            name: "arne-fw13".into(),
            peers: vec![
                Peer {
                    exit: true,
                    ..peer("nFx1", "fox", true)
                },
                Peer {
                    exit: true,
                    ..peer("nNs4", "nas", false)
                },
                Peer {
                    exit: true,
                    place: Some(Place {
                        country: "Norway".into(),
                        code: "NO".into(),
                        city: "Oslo".into(),
                        priority: 90,
                    }),
                    ..peer("mv1", "no-osl-wg-003", true)
                },
            ],
            ..Snapshot::default()
        };
        change(&mut snapshot);
        let mut tool = sc_controls_tailscale::Tool::default();
        tool.snapshot(Daemon::Up(snapshot), 0);
        tool
    }

    fn after<I>(model: &Model<I>, keys: &[Key]) -> (Frame, Shell) {
        let mut shell = Shell::default();
        let mut top = 0;
        shell.sync(model);
        for key in keys {
            shell.key(model, *key);
        }
        (frame(model, &shell, None, &mut top, ROOMY), shell)
    }

    #[test]
    fn a_tailnet_has_rows_to_read_a_choice_and_the_word_for_what_was_copied() {
        let model = tailnet(|_| {}).model();
        let (frame, _) = after(&model, &[]);
        let expected = [
            "┌─ Tailscale ────────────────────────────┐",
            "│ arne-fw13                         [on] │",
            "│ exit node                              │",
            "│ >● none                                │",
            "│     traffic goes out directly          │",
            "│    fox                                 │",
            "│     linux · direct                     │",
            "│    nas                                 │",
            "│     offline                            │",
            "│ mullvad                      1 country │",
            "│    Norway                     ‹ best › │",
            "│     1 city                             │",
            "│ devices                            1/2 │",
            "│    fox                    100.101.7.12 │",
            "│     linux · direct                     │",
            "│    nas                    100.101.7.12 │",
            "│     offline                            │",
            "│                                        │",
            "└────────────────────────────────────────┘",
            " j/k move  ↵ use  t on/off  esc close",
        ];
        assert_eq!(frame.text(), expected);

        // Down from fox is Norway: nas is only there to be read.
        let (frame, shell) = after(&model, &[Key::Down, Key::Down]);
        assert_eq!(shell.selected(), Some("mv:NO"));
        assert_eq!(
            frame.text()[10],
            "│ >  Norway                     ‹ best › │"
        );
        let text = frame.text();
        assert_eq!(
            text[text.len() - 2..],
            [" j/k move  h/l change  ↵ use  t on/off", " esc close"]
        );

        // Enter on a device copies its address, and the row says so.
        let (frame, shell) = after(&model, &[Key::Down, Key::Down, Key::Down, Key::Enter]);
        assert_eq!(shell.selected(), Some("nFx1"));
        assert_eq!(
            frame.text()[13],
            "│ >  fox                          copied │"
        );
        assert_eq!(styles(&frame, 13)[6], Style::Green);
    }

    #[test]
    fn a_login_link_is_a_code_in_half_blocks_black_on_white() {
        let mut tool = tailnet(|snapshot| {
            snapshot.state = sc_controls_tailscale::Backend::NeedsLogin;
            snapshot.peers.clear();
        });
        tool.act(Some("login"), "login", 0);
        let url = "https://login.tailscale.com/a/7f3c19a2b4e8";
        tool.event(sc_controls_tailscale::Event::LoginUrl(url.into()), 0);
        let model = tool.model();
        let (frame, _) = after(&model, &[]);
        let text = frame.text();
        assert_eq!(text[2], "│ >  login.tailscale.com/a/7f3c19…       │");
        assert_eq!(text[3], "│     log in here or on another device   │");
        let code: Vec<usize> = (0..text.len())
            .filter(|line| styles(&frame, *line).contains(&Style::Code))
            .collect();
        // A code of 29 squares with two of white round it, two to a line.
        let size = Qr::new(url).unwrap().size;
        assert_eq!(code.len(), (size + 4).div_ceil(2));
        assert_eq!(code[0], 4);
        let blocks = &frame.lines[code[1]][2].0;
        assert_eq!(blocks.chars().count(), size + 4);
        // The finder square's top edge, inside the white.
        assert!(blocks.starts_with("  █▀▀▀▀▀█ "), "{blocks:?}");
        assert!(frame.lines[code[0]][2].0.trim().is_empty());
        assert_eq!(
            text[code[code.len() - 1] + 1],
            "│     scan to log in on a phone          │"
        );
        assert_eq!(
            text[text.len() - 2..],
            [" j/k move  ↵ open  y copy link  t on/off", " esc close"]
        );

        // Asked to open it, a terminal shows it whole under the keys.
        let mut shell = Shell::default();
        let out = shell.key(&model, Key::Enter);
        assert_eq!(out.shell[0].value, url);
        let frame = super::frame(&model, &shell, Some(url), &mut 0, ROOMY);
        assert_eq!(frame.text().last().unwrap(), &format!(" {url}"));
        assert!(frame.text()[2].ends_with("below │"));
    }

    /// The Battery spec's laptop, as its tool has it: on battery at
    /// `percent`, after a morning that went down, up at the wall, and down.
    fn laptop(percent: f64) -> sc_controls_battery::Tool {
        use sc_controls_battery::{Battery, Health, Profiles, Snapshot, DISCHARGING};
        use sc_controls_model::Point;
        let snapshot = Snapshot {
            battery: Some(Battery {
                percent,
                state: DISCHARGING,
                on_battery: true,
                to_empty: 11_400,
                health: Some(Health {
                    capacity: 91.0,
                    full: 51.9,
                    design: 57.0,
                }),
                ..Battery::default()
            }),
            profiles: Some(Profiles {
                active: "balanced".into(),
                offered: ["power-saver", "balanced", "performance"]
                    .map(String::from)
                    .into(),
                ..Profiles::default()
            }),
            history: vec![
                Point(1_797_070_000, 100.0, false),
                Point(1_797_070_900, 0.0, false),
                Point(1_797_071_800, 50.0, true),
                Point(1_797_072_700, 100.0, true),
                Point(1_797_073_600, percent as f32, false),
            ],
            ..Snapshot::default()
        };
        let mut tool = sc_controls_battery::Tool::default();
        tool.snapshot(Some(snapshot), 0);
        tool
    }

    /// A line in the box, with `left` and `right` at its two sides.
    fn line(left: &str, right: &str) -> String {
        let gap = 38 - left.width() - right.width();
        format!("│ {left}{}{right} │", " ".repeat(gap))
    }

    #[test]
    fn a_battery_is_a_meter_a_chart_and_profiles_with_a_key_each() {
        let model = laptop(64.0).model();
        let (frame, shell) = after(&model, &[]);
        let text = frame.text();
        assert_eq!(text[0], "┌─ Battery ──────────────────────────────┐");
        assert_eq!(text[1], line("   charge", "64%"));
        // The meter, as wide as the small print may run: the charge in
        // its colour and the rest faint.
        assert_eq!(text[2], line(&format!("    {}", "━".repeat(34)), ""));
        let meter = &frame.lines[2];
        assert_eq!(
            (meter[2].0.chars().count(), meter[3].0.chars().count()),
            (22, 12)
        );
        assert_eq!((meter[2].1, meter[3].1), (Style::Green, Style::Dim));
        assert_eq!(text[3], line("    3 h 10 min left", ""));

        // The chart, in the row's place: five readings across as many
        // columns as the meter, blue where it was charging.
        let chart = &frame.lines[4];
        let blocks: String = chart[2..chart.len() - 2]
            .iter()
            .map(|(run, _)| run.as_str())
            .collect();
        assert_eq!(blocks.chars().count(), 34);
        assert!(blocks.starts_with("█████▁▁▁▁"), "{blocks}");
        assert!(blocks.ends_with("████▅▅▅▅▅"), "{blocks}");
        let drawn: Vec<Style> = chart[2..chart.len() - 2].iter().map(|s| s.1).collect();
        assert_eq!(drawn, [Style::Plain, Style::Blue, Style::Plain]);
        assert!(text[5].starts_with("│     since "), "{}", text[5]);
        assert!(text[5].ends_with(" now │"), "{}", text[5]);
        assert_eq!(text[5].width(), 42);

        let rest = [
            line("profile", ""),
            line(">  power-saver", "[1]"),
            line("    slower and quieter, lasts longer", ""),
            line(" ● balanced", "[2]"),
            line("    the default", ""),
            line("   performance", "[3]"),
            line("    faster, louder", ""),
            line("   stay awake", "‹ off ›"),
            line("    sleeps as usual", ""),
            line("battery", ""),
            line("   health", "91%"),
            line("    51.9 of 57.0 Wh", ""),
            line("", ""),
            "└────────────────────────────────────────┘".to_string(),
            " j/k move  ↵ use  1–3 profile  esc close".to_string(),
        ];
        assert_eq!(text[6..], rest);
        // What is only read is passed by.
        assert_eq!(shell.selected(), Some("power-saver"));

        // A profile's key goes to it from anywhere.
        let (frame, shell) = after(&model, &[Key::Down, Key::Down, Key::Down, Key::Char('3')]);
        assert_eq!(shell.selected(), Some("performance"));
        assert_eq!(frame.text()[11], line(">  performance", "[3]"));
        let (frame, _) = after(&model, &[Key::Down, Key::Down, Key::Down]);
        let text = frame.text();
        assert_eq!(text[13], line(">  stay awake", "‹ off ›"));
        assert_eq!(
            text[text.len() - 2..],
            [" j/k move  h/l change  ↵ on/off", " 1–3 profile  esc close"]
        );
    }

    #[test]
    fn a_meter_is_red_when_nearly_empty_and_never_empty_with_charge_in_it() {
        let (frame, _) = after(&laptop(6.0).model(), &[]);
        let meter = &frame.lines[2];
        assert_eq!(
            (meter[2].0.chars().count(), meter[3].0.chars().count()),
            (2, 32)
        );
        assert_eq!(meter[2].1, Style::Red);
        let (frame, _) = after(&laptop(1.0).model(), &[]);
        assert_eq!(frame.lines[2][2].0.chars().count(), 1);
        let (frame, _) = after(&laptop(28.0).model(), &[]);
        assert_eq!(frame.lines[2][2].1, Style::Yellow);
        // A narrow terminal gets a narrow meter and chart, and every line
        // is as wide as the box.
        let model = laptop(64.0).model();
        let mut shell = Shell::default();
        shell.sync(&model);
        let narrow = frame_of(&model, &shell, (30, 40));
        for line in narrow.text().iter().filter(|l| l.starts_with('│')) {
            assert_eq!(line.width(), 30, "{line}");
        }
    }

    #[test]
    fn what_is_copied_goes_to_the_terminal_in_base64() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(
            base64(b"fox.tail3f2a.ts.net"),
            "Zm94LnRhaWwzZjJhLnRzLm5ldA=="
        );
    }
}
