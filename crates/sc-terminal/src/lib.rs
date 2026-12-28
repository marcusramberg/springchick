//! Drawing in a terminal, and its keys: what the drawers' TUI and pwdxy's share.

#![forbid(unsafe_code)]

use std::io::{Read, Write};

use rustix::termios::{tcgetattr, tcgetwinsize, tcsetattr, OptionalActions, Termios};
use sc_controls_model::Tone;
use sc_controls_shell::Key;
use unicode_width::UnicodeWidthStr;

/// Between the box's sides: the drawer is about 40 characters of its mono.
pub const WIDTH: usize = 40;
pub const NARROWEST: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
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

    pub fn of(tone: Option<Tone>) -> Self {
        match tone {
            None => Style::Dim,
            Some(Tone::Progress) => Style::Blue,
            Some(Tone::Attention) => Style::Yellow,
            Some(Tone::Failed) => Style::Red,
            Some(Tone::Done) => Style::Green,
        }
    }
}

pub type Span = (String, Style);
pub type Line = Vec<Span>;

pub fn span(text: impl Into<String>, style: Style) -> Span {
    (text.into(), style)
}

pub fn width(line: &[Span]) -> usize {
    line.iter().map(|(text, _)| text.width()).sum()
}

/// What the terminal shows: its lines, and where the cursor is while typing.
#[derive(Debug, Default, PartialEq)]
pub struct Frame {
    pub lines: Vec<Line>,
    pub cursor: Option<(usize, usize)>,
}

impl Frame {
    /// As escape codes, drawn over the last frame.
    pub fn paint(&self) -> String {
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

    /// Without its styles, for a test to read.
    pub fn text(&self) -> Vec<String> {
        let plain = |line: &Line| line.iter().map(|(text, _)| text.as_str()).collect();
        self.lines.iter().map(plain).collect()
    }
}

/// `text`, or as much of it as fits `columns` before an ellipsis.
pub fn fit(text: &str, columns: usize) -> String {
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
pub fn wrap(text: &str, columns: usize) -> Vec<String> {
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

/// One line inside the box, `left` and `right` at its two sides.
pub fn boxed(left: Line, right: Line, inner: usize) -> Line {
    let gap = (inner - 2).saturating_sub(width(&left) + width(&right));
    let mut line = vec![span("│ ", Style::Plain)];
    line.extend(left);
    line.push(span(" ".repeat(gap), Style::Plain));
    line.extend(right);
    line.push(span(" │", Style::Plain));
    line
}

/// A key, or the terminal's way of saying stop.
#[derive(Debug, PartialEq, Eq)]
pub enum Typed {
    Key(Key),
    /// With Ctrl held.
    Ctrl(char),
    Tab,
    BackTab,
    Left,
    Right,
    Home,
    End,
    Delete,
    /// Ctrl-C, Ctrl-D, or the terminal gone.
    Quit,
}

/// The keys in `bytes`, which keeps what is not yet a whole one.
pub fn decode(bytes: &mut Vec<u8>) -> Vec<Typed> {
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
                    keys.extend(match &rest[2..=2 + end] {
                        b"A" => Some(Typed::Key(Key::Up)),
                        b"B" => Some(Typed::Key(Key::Down)),
                        b"C" => Some(Typed::Right),
                        b"D" => Some(Typed::Left),
                        b"H" | b"1~" => Some(Typed::Home),
                        b"F" | b"4~" => Some(Typed::End),
                        b"3~" => Some(Typed::Delete),
                        b"Z" => Some(Typed::BackTab),
                        _ => None,
                    });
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
            b'\t' => {
                keys.push(Typed::Tab);
                at += 1;
            }
            byte @ 0x01..=0x1a => {
                keys.push(Typed::Ctrl((byte + 0x60).into()));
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
pub struct Screen(Termios);

impl Screen {
    pub fn enter() -> std::io::Result<Self> {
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

pub fn size() -> (usize, usize) {
    match tcgetwinsize(std::io::stdout()) {
        Ok(size) if size.ws_col > 0 && size.ws_row > 0 => {
            (size.ws_col as usize, size.ws_row as usize)
        }
        _ => (80, 24),
    }
}

/// Hands on each key until `each` says no or the terminal is gone.
pub fn read(mut each: impl FnMut(Typed) -> bool) {
    let mut stdin = std::io::stdin().lock();
    let (mut read, mut bytes) = ([0; 64], Vec::new());
    loop {
        let count = stdin.read(&mut read).unwrap_or(0);
        if count == 0 {
            each(Typed::Quit);
            return;
        }
        bytes.extend_from_slice(&read[..count]);
        read.fill(0);
        for typed in decode(&mut bytes) {
            if !each(typed) {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        // Keys nobody has a use for: arrows with Ctrl, function keys, Alt.
        assert_eq!(keys(b"\x1b[1;5A\x1b[15~\x1bxa").0, [key(Key::Char('a'))]);
        assert_eq!(
            keys(b"\t\x1b[Z\x13\x1b[D\x1b[C\x1b[3~\x1bOH\x1b[F").0,
            [
                Typed::Tab,
                Typed::BackTab,
                Typed::Ctrl('s'),
                Typed::Left,
                Typed::Right,
                Typed::Delete,
                Typed::Home,
                Typed::End
            ]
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
}
