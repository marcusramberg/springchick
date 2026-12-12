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
use std::time::Duration;

use controls_model::{Model, Prompt, Row, Tone};
use controls_shell::{footer, Key, Shell};
use rustix::termios::{tcgetattr, tcgetwinsize, tcsetattr, OptionalActions, Termios};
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
        }
    }

    fn of(tone: Option<Tone>) -> Self {
        match tone {
            None => Style::Dim,
            Some(Tone::Progress) => Style::Blue,
            Some(Tone::Attention) => Style::Yellow,
            Some(Tone::Failed) => Style::Red,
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

fn row_lines(row: &Row, selected: bool, inner: usize) -> Vec<Line> {
    let room = inner - 2;
    let trailing = row.trailing.as_deref().unwrap_or("");
    let name_room = room.saturating_sub(3 + trailing.width() + 1);
    let name_style = if selected { Style::Bold } else { Style::Plain };
    let left = vec![
        span(if selected { ">" } else { " " }, Style::Bold),
        span(if row.mark { "●" } else { " " }, Style::Green),
        span(" ", Style::Plain),
        span(fit(&row.name, name_room), name_style),
    ];
    let mut lines = vec![boxed(left, vec![span(trailing, Style::Dim)], inner)];
    if let Some(sub) = &row.sub {
        let style = match row.tone {
            Some(Tone::Attention) => Style::Yellow,
            _ => Style::Dim,
        };
        let sub = fit(sub, room.saturating_sub(INDENT.len()));
        let left = vec![span(INDENT, Style::Plain), span(sub, style)];
        lines.push(boxed(left, Vec::new(), inner));
    }
    lines
}

/// The question, its field and what was wrong with the last answer. Hands
/// back which of its lines the field is, and the column typing has reached.
fn prompt_lines(prompt: &Prompt, typed: usize, inner: usize) -> (Vec<Line>, usize, usize) {
    let room = (inner - 2).saturating_sub(INDENT.len());
    let indented = |text: String, style| {
        let left = vec![span(INDENT, Style::Plain), span(text, style)];
        boxed(left, Vec::new(), inner)
    };
    let mut lines: Vec<Line> = wrap(&prompt.label, room)
        .into_iter()
        .map(|line| indented(line, Style::Dim))
        .collect();
    let field = lines.len();
    // Typed past the field's end, the last of it shows.
    let dots = typed.min(room.saturating_sub(3));
    let left = vec![
        span(INDENT, Style::Plain),
        span("› ", Style::Blue),
        span("•".repeat(dots), Style::Plain),
    ];
    let column = 2 + width(&left);
    lines.push(boxed(left, Vec::new(), inner));
    if let Some(error) = &prompt.error {
        lines.extend(
            wrap(error, room)
                .into_iter()
                .map(|line| indented(line, Style::Red)),
        );
    }
    (lines, field, column)
}

/// The drawer in a terminal of `columns` by `rows`. `top` is how far the
/// list is scrolled, kept from frame to frame.
fn frame<I>(
    model: &Model<I>,
    selected: Option<&str>,
    typed: usize,
    top: &mut usize,
    (columns, rows): (usize, usize),
) -> Frame {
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
        let (lines, field, column) = prompt_lines(prompt, typed, inner);
        cursor = Some((body.len() + field, column));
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
            let lines = row_lines(row, selected == Some(row.id.as_str()), inner);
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
        if first < *top + 1 {
            *top = first.saturating_sub(1);
        } else if last + 2 > *top + window {
            *top = last + 2 - window;
        }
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

fn size() -> (usize, usize) {
    match tcgetwinsize(std::io::stdout()) {
        Ok(size) if size.ws_col > 0 && size.ws_row > 0 => {
            (size.ws_col as usize, size.ws_row as usize)
        }
        _ => (80, 24),
    }
}

enum Event {
    Tool(controls_client::Event),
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
    let tool = controls_client::connect(path, move |event| {
        let _ = news.send(Event::Tool(event));
    })
    .map_err(|e| Fail::new(format!("{name} isn't running: {e}")))?;
    let nothing = || Fail::new(format!("{name}: nothing to control"));
    let mut model = match inbox.recv_timeout(FIRST) {
        Ok(Event::Tool(controls_client::Event::Model(Some(model)))) => *model,
        Ok(Event::Tool(controls_client::Event::Gone(reason))) => {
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
    let ended = loop {
        shell.sync(&model);
        let frame = frame(&model, shell.selected(), shell.typed(), &mut top, size());
        let paint = frame.paint();
        if paint != drawn {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(paint.as_bytes()).and_then(|_| out.flush());
            drawn = paint;
        }
        match inbox.recv_timeout(TICK) {
            Ok(Event::Tool(controls_client::Event::Model(Some(next)))) => model = *next,
            // Nothing to control any more: an open drawer closes.
            Ok(Event::Tool(controls_client::Event::Model(None))) => break Err(nothing()),
            Ok(Event::Tool(controls_client::Event::Gone(reason))) => {
                break Err(Fail::new(format!("{name}: {reason}")))
            }
            Ok(Event::Typed(Typed::Key(key))) => {
                let outcome = shell.key(&model, key);
                outcome.messages.into_iter().for_each(|m| tool.send(m));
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
    use controls_wifi::{AccessPoint, Event as News, Snapshot, Tool};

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
        frame(&model, shell.selected(), shell.typed(), &mut top, size);
        for key in keys {
            shell.key(&model, *key);
            frame(&model, shell.selected(), shell.typed(), &mut top, size);
        }
        frame(&model, shell.selected(), shell.typed(), &mut top, size)
    }

    const ROOMY: (usize, usize) = (80, 40);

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
    fn a_wrong_password_is_said_in_red_under_the_field() {
        let mut wrong = tool(home());
        wrong.act(Some("Telenor-7F21"), "connect", 0);
        let guess = controls_model::SecretString::from("not-the-one".to_string());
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
            "eduroam",
            "eduroam",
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
        let bottom = drawn(&tool(home()), &keys, size);
        assert_eq!(
            bottom.text()[8],
            "│     enterprise · not supported yet     │"
        );
        assert_eq!(bottom.text()[11], " j/k move  s scan  t on/off  esc close");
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
}
