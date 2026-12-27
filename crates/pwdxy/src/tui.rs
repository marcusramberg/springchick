use std::io::{IsTerminal, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use pwdxy::form::{Form, Key, Pressed, NAMES, PASSWORD};
use pwdxy::{agent, because, copied, deleted, list::List, list::Took};
use sc_controls_shell as shell;
use sc_terminal::{
    boxed, fit, read, size, span, width, wrap, Frame, Line, Screen, Style, Typed, NARROWEST, WIDTH,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use webxy_vault::names::{site_host, visible};
use webxy_vault::pwdxy::{Deed, Entry, Field, Said, Told, Want};
use webxy_vault::secret::Secret;

const TICK: Duration = Duration::from_millis(250);
const SUB: &str = "    ";
/// Where what a login has begins, past its name.
const LABEL: usize = 11;
const HIDDEN: &str = "••••••••••••";
const HIDDEN_CODE: &str = "••• •••";
const KEYS: [(&str, &str); 9] = [
    ("Enter", "copy"),
    ("s", "show"),
    ("u", "username"),
    ("c", "code"),
    ("/", "search"),
    ("e", "edit"),
    ("n", "new"),
    ("d", "delete"),
    ("q", "quit"),
];
const LOCKED_KEYS: [(&str, &str); 2] = [("Enter", "open"), ("q", "quit")];
const FORM_KEYS: [(&str, &str); 3] = [("Tab", "next"), ("^S", "save"), ("Esc", "leave it")];
const DELETE_KEYS: [(&str, &str); 2] = [("Enter", "delete"), ("Esc", "keep it")];

struct Asked {
    want: Want,
    /// The drawer asks: for the password, or else a finger.
    asking: Option<bool>,
}

enum Doing {
    Form(Box<Form>),
    Delete,
}

#[derive(Default)]
struct App {
    list: List,
    locked: bool,
    doing: Option<Doing>,
    asked: Option<Asked>,
    shown: Option<(String, Secret)>,
    said: Option<(String, Style)>,
}

#[derive(Debug, PartialEq)]
enum Do {
    Say(Said),
    Quit,
}

impl App {
    fn ask(&mut self, want: Want) -> Vec<Do> {
        // One at a time: the agent would refuse the second.
        if self.asked.is_some() {
            return Vec::new();
        }
        self.said = None;
        self.asked = Some(Asked {
            want: want.clone(),
            asking: None,
        });
        vec![Do::Say(Said::Want(want))]
    }

    fn deed(&mut self, deed: Deed) -> Vec<Do> {
        match self.list.selected().map(|entry| entry.id.clone()) {
            Some(entry) => self.ask(Want::To { entry, deed }),
            None => Vec::new(),
        }
    }

    fn key(&mut self, key: Key) -> Vec<Do> {
        if self.asked.is_some() && key == Key::Escape {
            return vec![Do::Say(Said::Cancel)];
        }
        if self.locked {
            return match key {
                Key::Enter => self.ask(Want::List),
                Key::Char('q') | Key::Escape => vec![Do::Quit],
                _ => Vec::new(),
            };
        }
        match &mut self.doing {
            Some(Doing::Form(form)) => {
                let pressed = form.key(key);
                return self.pressed(pressed);
            }
            Some(Doing::Delete) => {
                return match key {
                    Key::Enter => self.deed(Deed::Delete),
                    Key::Escape => {
                        self.doing = None;
                        Vec::new()
                    }
                    _ => Vec::new(),
                };
            }
            None => {}
        }
        match key.in_a_list().map_or(Took::No, |key| self.list.key(key)) {
            Took::Moved => self.shown = None,
            Took::Yes => {}
            Took::No => {
                return match key {
                    Key::Enter => self.deed(Deed::Copy(Field::Password)),
                    Key::Char('s') if self.shown.take().is_some() => Vec::new(),
                    Key::Char('s') => self.deed(Deed::Show(Field::Password)),
                    Key::Char('u') => self.deed(Deed::Copy(Field::Username)),
                    Key::Char('c') if self.list.selected().is_some_and(|e| e.code.is_some()) => {
                        self.deed(Deed::Copy(Field::Code))
                    }
                    Key::Char(c @ ('e' | 'n' | 'd')) if self.asked.is_none() => {
                        self.start(c);
                        Vec::new()
                    }
                    Key::Char('q') | Key::Escape => vec![Do::Quit],
                    _ => Vec::new(),
                };
            }
        }
        Vec::new()
    }

    fn start(&mut self, what: char) {
        let selected = self.list.selected().cloned();
        let doing = match (what, selected) {
            ('n', _) => Doing::Form(Box::default()),
            ('e', Some(entry)) => Doing::Form(Box::new(Form::of(entry, None))),
            (_, Some(_)) => Doing::Delete,
            (_, None) => return,
        };
        (self.shown, self.said) = (None, None);
        self.doing = Some(doing);
    }

    fn pressed(&mut self, pressed: Pressed) -> Vec<Do> {
        let Some(Doing::Form(form)) = &mut self.doing else {
            return Vec::new();
        };
        match pressed {
            Pressed::Typed => {}
            Pressed::Generate if !form.saving => {
                form.make_up();
            }
            Pressed::Save if form.is_unnamed() => {
                form.at = 0;
                self.said = Some(("a login needs a name".into(), Style::Red));
            }
            Pressed::Save if !form.saving => {
                if let Some(want) = form.want() {
                    form.saving = true;
                    return self.ask(want);
                }
                self.doing = None;
            }
            Pressed::Leave => (self.doing, self.said) = (None, None),
            Pressed::Generate | Pressed::Save => {}
        }
        Vec::new()
    }

    fn told(&mut self, told: Told) -> Vec<Do> {
        match told {
            Told::Asking { password } => {
                if let Some(asked) = &mut self.asked {
                    asked.asking = Some(password);
                }
                return Vec::new();
            }
            Told::Shut => {
                (self.shown, self.doing) = (None, None);
                self.list = List::default();
                self.locked = true;
                return Vec::new();
            }
            _ => {}
        }
        let Some(Asked { want, .. }) = self.asked.take() else {
            return Vec::new();
        };
        match (told, want) {
            (Told::Entries(entries), _) => {
                self.locked = false;
                self.list.set(entries);
            }
            (Told::Given { text, .. }, Want::To { entry, .. }) => self.shown = Some((entry, text)),
            (
                Told::Copied { .. },
                Want::To {
                    deed: Deed::Copy(field),
                    ..
                },
            ) => {
                self.said = Some((copied(field), Style::Green));
            }
            (Told::Done, want) => {
                self.doing = None;
                let out = self.ask(Want::List);
                let said = match want {
                    Want::Add(_) => "added",
                    Want::To {
                        deed: Deed::Delete, ..
                    } => "deleted",
                    _ => "saved",
                };
                self.said = Some((said.into(), Style::Green));
                return out;
            }
            (Told::Failed { said }, _) => {
                match &mut self.doing {
                    Some(Doing::Form(form)) => form.saving = false,
                    _ => self.doing = None,
                }
                self.said = Some((because(&said), Style::Red));
                self.locked |= self.list.is_empty();
            }
            _ => {}
        }
        Vec::new()
    }

    fn asking(&self, entry: &Entry, deed: &Deed) -> Option<&'static str> {
        let asked = self.asked.as_ref()?;
        let Want::To {
            entry: id,
            deed: asked_deed,
        } = &asked.want
        else {
            return None;
        };
        let same = match (asked_deed, deed) {
            (Deed::Copy(a) | Deed::Show(a), Deed::Copy(b) | Deed::Show(b)) => a == b,
            _ => false,
        };
        (*id == entry.id && same).then_some(asks(asked.asking?))
    }

    /// A login being changed, and where its caret is: a line and a column.
    fn form(&self, form: &Form, inner: usize) -> (Vec<Line>, (usize, usize)) {
        let room = (inner - 2).saturating_sub(SUB.len() + LABEL);
        let mut caret = (0, 0);
        let mut lines = Vec::new();
        for (at, name) in NAMES.into_iter().enumerate() {
            let (text, on) = (&form.texts[at], form.at == at);
            let end = match at {
                PASSWORD => vec![span("^G new", Style::Dim)],
                _ => Vec::new(),
            };
            let room = room.saturating_sub(width(&end) + 1);
            let is_password = at == PASSWORD;
            let typed = |text: &str| match is_password {
                true => "•".repeat(text.chars().count()),
                false => visible(text),
            };
            let (before, whole) = (typed(text.before()), typed(text.text()));
            let says = match (is_password, whole.is_empty()) {
                (true, _) if form.made_up => "made up".into(),
                (true, true) if form.of.is_some() && !on => "kept".into(),
                _ => whole,
            };
            let mut left = vec![
                span(SUB, Style::Plain),
                span(format!("{name:LABEL$}"), Style::Dim),
            ];
            if on {
                // What is left of the caret is where the typing is.
                let room = room.saturating_sub(3);
                let mut from = before.chars().count();
                let mut wide = 0;
                for c in before.chars().rev() {
                    wide += c.width().unwrap_or(0);
                    if wide > room {
                        break;
                    }
                    from -= 1;
                }
                let shown: String = says.chars().skip(from).collect();
                let before: String = before.chars().skip(from).collect();
                let caret_at = 2 + SUB.len() + LABEL + 2 + before.width();
                caret = (lines.len(), caret_at);
                left.push(span(format!("› {}", fit(&shown, room + 1)), Style::Blue));
            } else {
                left.push(span(fit(&says, room), Style::Plain));
            }
            lines.push(boxed(left, end, inner));
        }
        (lines, caret)
    }

    /// What the selected login has, under it.
    fn opened(&self, entry: &Entry, now: u64, inner: usize) -> Vec<Line> {
        let room = (inner - 2).saturating_sub(SUB.len() + LABEL);
        let line = |label: &str, (text, style): (&str, Style), end: Line| {
            let label = format!("{label:LABEL$}");
            let text = fit(text, room.saturating_sub(width(&end)));
            let left = vec![
                span(SUB, Style::Plain),
                span(label, Style::Dim),
                span(text, style),
            ];
            boxed(left, end, inner)
        };
        let mut lines = Vec::new();

        let shown = self.shown.as_ref().filter(|(id, _)| *id == entry.id);
        match (self.asking(entry, &Deed::Show(Field::Password)), shown) {
            (Some(asks), _) => lines.push(line("password", blue(asks), Vec::new())),
            // All of it, on as many lines as it takes.
            (None, Some((_, secret))) => {
                let chars: Vec<char> = secret.expose().chars().collect();
                for (at, piece) in chars.chunks(room.max(1)).enumerate() {
                    let label = if at == 0 { "password" } else { "" };
                    let piece: String = piece.iter().map(|c| seen(*c)).collect();
                    lines.push(line(label, plain(&piece), Vec::new()));
                }
            }
            (None, None) => lines.push(line("password", plain(HIDDEN), Vec::new())),
        }
        if !entry.name.is_empty() {
            let name = visible(&entry.name);
            lines.push(line("username", plain(&name), Vec::new()));
        }
        if let Some(left) = entry.code_left(now) {
            let code = self.asking(entry, &Deed::Copy(Field::Code));
            let left = vec![span(format!("{left} s"), Style::Dim)];
            lines.push(line("code", code.map_or(plain(HIDDEN_CODE), blue), left));
        }
        if !entry.site.is_empty() {
            let site = visible(site_host(&entry.site));
            lines.push(line("site", plain(&site), Vec::new()));
        }
        lines
    }

    fn row(&self, entry: &Entry, now: u64, inner: usize) -> Vec<Line> {
        let selected = self.list.is_selected(entry);
        let kinds = vec![span(entry.kinds(), Style::Dim)];
        let (mark, style) = match selected {
            true => (">  ", Style::Bold),
            false => ("   ", Style::Plain),
        };
        let room = (inner - 2).saturating_sub(mark.len() + width(&kinds) + 1);
        let title = fit(&visible(&entry.title), room);
        let left = vec![span(mark, Style::Bold), span(title, style)];
        let mut lines = vec![boxed(left, kinds, inner)];
        if !entry.name.is_empty() {
            let name = fit(&visible(&entry.name), inner - 2 - SUB.len());
            let left = vec![span(SUB, Style::Plain), span(name, Style::Dim)];
            lines.push(boxed(left, Vec::new(), inner));
        }
        match &self.doing {
            _ if !selected => {}
            Some(Doing::Form(form)) if form.of.is_some() => lines.extend(self.form(form, inner).0),
            Some(Doing::Delete) => {
                let asks = format!("Delete {}? {}", visible(&entry.title), deleted(entry));
                for line in wrap(&asks, inner - 2 - SUB.len()) {
                    let left = vec![span(SUB, Style::Plain), span(line, Style::Plain)];
                    lines.push(boxed(left, Vec::new(), inner));
                }
            }
            _ => lines.extend(self.opened(entry, now, inner)),
        }
        lines
    }

    /// The form that is open for this login, or for a new one.
    fn form_of(&self, entry: Option<&Entry>) -> Option<&Form> {
        let Some(Doing::Form(form)) = &self.doing else {
            return None;
        };
        let same = form.of.as_ref().map(|e| &e.id) == entry.map(|e| &e.id);
        same.then_some(form)
    }

    fn frame(&self, now: u64, top: &mut usize, (columns, rows): (usize, usize)) -> Frame {
        let inner = WIDTH.min(columns.saturating_sub(2)).max(NARROWEST);
        let title = "Passwords";
        let rule = "─".repeat(inner.saturating_sub(3 + title.width()));
        let mut lines: Vec<Line> = vec![vec![
            span("┌─ ", Style::Plain),
            span(title, Style::Bold),
            span(format!(" {rule}┐"), Style::Plain),
        ]];
        let mut cursor = None;
        let mut body: Vec<(Line, bool)> = Vec::new();
        if self.locked {
            let left = vec![span("locked", Style::Dim)];
            lines.push(boxed(left, Vec::new(), inner));
        } else if let Some(form) = self.form_of(None) {
            let left = vec![span("new login", Style::Dim)];
            lines.push(boxed(left, Vec::new(), inner));
            let (fields, (line, column)) = self.form(form, inner);
            cursor = Some((lines.len() + line, column));
            lines.extend(fields);
        } else {
            let search = match (self.list.is_searching(), self.list.search()) {
                (false, "") => vec![span("/ search", Style::Dim)],
                (_, text) => {
                    let room = inner.saturating_sub(5);
                    // The end of it is where the typing is.
                    let from = text.chars().count().saturating_sub(room);
                    let tail: String = text.chars().skip(from).collect();
                    vec![span("/ ", Style::Dim), span(tail, Style::Plain)]
                }
            };
            if self.list.is_searching() {
                cursor = Some((lines.len(), 2 + width(&search)));
            }
            lines.push(boxed(search, Vec::new(), inner));
            let count = self.list.found().count().to_string();
            let left = vec![span("logins", Style::Dim)];
            lines.push(boxed(left, vec![span(count, Style::Dim)], inner));
            for entry in self.list.found() {
                let selected = self.list.is_selected(entry);
                let row = self.row(entry, now, inner);
                body.extend(row.into_iter().map(|line| (line, selected)));
            }
            if body.is_empty() && self.asked.is_none() {
                let none = match self.list.is_empty() {
                    true => "there is no login in the vault",
                    false => "no login matches",
                };
                let left = vec![span(SUB, Style::Plain), span(none, Style::Dim)];
                body.push((boxed(left, Vec::new(), inner), false));
            }
        }

        let status = match &self.asked {
            Some(Asked {
                want: Want::List | Want::Add(_),
                asking: Some(password),
            }) => Some((asks(*password).to_owned(), Style::Blue)),
            Some(Asked {
                want:
                    Want::To {
                        deed: Deed::Change(_) | Deed::Delete,
                        ..
                    },
                asking: Some(password),
            }) => Some((asks(*password).to_owned(), Style::Blue)),
            _ => self.said.clone(),
        };
        let (text, style) = status.unwrap_or_default();
        let mut foot: Vec<Line> = wrap(&text, inner - 2)
            .into_iter()
            .map(|line| boxed(vec![span(line, style)], Vec::new(), inner))
            .collect();
        if foot.is_empty() {
            foot.push(boxed(Vec::new(), Vec::new(), inner));
        }
        foot.push(vec![span(format!("└{}┘", "─".repeat(inner)), Style::Plain)]);
        let keys = match &self.doing {
            _ if self.locked => &LOCKED_KEYS[..],
            Some(Doing::Form(_)) => &FORM_KEYS,
            Some(Doing::Delete) => &DELETE_KEYS,
            None => &KEYS,
        };
        let mut hints: Line = Vec::new();
        for (key, label) in keys {
            let wide = key.width() + 1 + label.width();
            if !hints.is_empty() && width(&hints) + 2 + wide > inner + 2 {
                foot.push(std::mem::take(&mut hints));
            }
            hints.push(span(format!("  {key}"), Style::Plain));
            hints.push(span(format!(" {label}"), Style::Dim));
        }
        foot.push(hints);

        // The selected login stays in view, its name first.
        let window = rows.saturating_sub(lines.len() + foot.len()).max(1);
        let first = body.iter().position(|(_, selected)| *selected);
        let last = body.iter().rposition(|(_, selected)| *selected);
        if let (Some(first), Some(last)) = (first, last) {
            *top = (*top).max((last + 1).saturating_sub(window)).min(first);
        }
        *top = (*top).min(body.len().saturating_sub(window));
        if let (Some(form), Some(first)) = (self.form_of(self.list.selected()), first) {
            let (_, (line, column)) = self.form(form, inner);
            let has_name = form.of.as_ref().is_some_and(|e| !e.name.is_empty());
            let line = first + 1 + usize::from(has_name) + line;
            // Low as the window may be, the field with the caret is in it.
            *top = (*top).max((line + 1).saturating_sub(window));
            cursor = Some((lines.len() + line - *top, column));
        }
        lines.extend(
            body.into_iter()
                .skip(*top)
                .take(window)
                .map(|(line, _)| line),
        );
        lines.extend(foot);
        Frame { lines, cursor }
    }
}

fn plain(text: &str) -> (&str, Style) {
    (text, Style::Plain)
}

fn blue(text: &str) -> (&str, Style) {
    (text, Style::Blue)
}

/// A password's character that cannot be shown is not left out unsaid.
fn seen(c: char) -> char {
    match visible(c.encode_utf8(&mut [0; 4])).is_empty() {
        true => '�',
        false => c,
    }
}

fn asks(password: bool) -> &'static str {
    match password {
        true => "In the Vault drawer",
        false => "Touch the sensor",
    }
}

fn key(typed: Typed) -> Option<Key> {
    Some(match typed {
        Typed::Key(key) => match key {
            shell::Key::Char(c) => Key::Char(c),
            shell::Key::Enter => Key::Enter,
            shell::Key::Escape => Key::Escape,
            shell::Key::Up => Key::Up,
            shell::Key::Down => Key::Down,
            shell::Key::Backspace => Key::Backspace,
        },
        Typed::Ctrl(c) => Key::Ctrl(c),
        Typed::Tab => Key::Tab,
        Typed::BackTab => Key::BackTab,
        Typed::Left => Key::Left,
        Typed::Right => Key::Right,
        Typed::Home => Key::Home,
        Typed::End => Key::End,
        Typed::Delete => Key::Delete,
        Typed::Quit => return None,
    })
}

enum Event {
    Agent(Option<Told>),
    Typed(Typed),
}

pub fn run() -> Result<(), String> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err("the logins need a terminal; see pwdxy --help for the rest".into());
    }
    let (events, inbox) = mpsc::channel();
    let news = events.clone();
    let agent = agent::connect(move |told| {
        let _ = news.send(Event::Agent(told));
    })?;
    let _screen = Screen::enter().map_err(|e| format!("the terminal: {e}"))?;
    std::thread::spawn(move || read(|typed| events.send(Event::Typed(typed)).is_ok()));

    let mut app = App::default();
    let mut todo = app.ask(Want::List);
    let mut top = 0;
    let mut drawn = String::new();
    loop {
        for one in std::mem::take(&mut todo) {
            match one {
                Do::Say(said) => agent.say(&said),
                Do::Quit => return Ok(()),
            }
        }
        let frame = app.frame(sc_env::unix_secs(), &mut top, size());
        let paint = frame.paint();
        if paint != drawn {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(paint.as_bytes()).and_then(|()| out.flush());
            drawn = paint;
        }
        match inbox.recv_timeout(TICK) {
            Ok(Event::Agent(Some(told))) => todo = app.told(told),
            Ok(Event::Agent(None)) => return Err(agent::GONE.into()),
            Ok(Event::Typed(typed)) => match key(typed) {
                Some(key) => todo = app.key(key),
                None => return Ok(()),
            },
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use webxy_vault::pwdxy::Fields;

    const ROOMY: (usize, usize) = (80, 40);

    fn entries() -> Vec<Entry> {
        let entry = |id: &str, title: &str, name: &str, passkey, code| Entry {
            id: id.into(),
            title: title.into(),
            name: name.into(),
            site: "https://git.havn.example/login".into(),
            passkey,
            code,
            ..Entry::default()
        };
        vec![
            entry("1", "Fjellbanken", "ada", None, Some(30)),
            entry("2", "Havn Forge", "ada", Some(1), Some(30)),
            entry("3", "Router", "admin", None, None),
        ]
    }

    fn open() -> App {
        let mut app = App::default();
        app.ask(Want::List);
        app.told(Told::Entries(entries()));
        app
    }

    fn text(app: &App) -> Vec<String> {
        app.frame(72, &mut 0, ROOMY).text()
    }

    fn wants(deed: Deed) -> Vec<Do> {
        let entry = "2".into();
        vec![Do::Say(Said::Want(Want::To { entry, deed }))]
    }

    #[test]
    fn it_is_the_drawing() {
        let mut app = open();
        app.key(Key::Char('j'));
        app.key(Key::Enter);
        app.told(Told::Asking { password: false });
        assert_eq!(
            text(&app),
            [
                "┌─ Passwords ────────────────────────────┐",
                "│ / search                               │",
                "│ logins                               3 │",
                "│    Fjellbanken                    code │",
                "│     ada                                │",
                "│ >  Havn Forge           passkey · code │",
                "│     ada                                │",
                "│     password   Touch the sensor        │",
                "│     username   ada                     │",
                "│     code       ••• •••            18 s │",
                "│     site       git.havn.example        │",
                "│    Router                              │",
                "│     admin                              │",
                "│                                        │",
                "└────────────────────────────────────────┘",
                "  Enter copy  s show  u username  c code",
                "  / search  e edit  n new  d delete",
                "  q quit",
            ]
        );
    }

    #[test]
    fn a_password_shows_until_another_login_is_selected_or_the_vault_locks() {
        let has = |app: &App| text(app).iter().any(|line| line.contains("swordfish"));
        for away in [
            |app: &mut App| drop(app.key(Key::Char('s'))),
            |app: &mut App| drop(app.key(Key::Char('j'))),
            |app: &mut App| drop(app.told(Told::Shut)),
        ] {
            let mut app = open();
            app.key(Key::Char('j'));
            assert_eq!(app.key(Key::Char('s')), wants(Deed::Show(Field::Password)));
            app.told(Told::Given {
                text: Secret::new("swordfish"),
                left: None,
            });
            assert!(has(&app));
            away(&mut app);
            assert!(!has(&app));
        }
    }

    #[test]
    fn a_long_password_shows_whole() {
        let mut app = open();
        app.key(Key::Char('s'));
        let long = "0123456789".repeat(7);
        app.told(Told::Given {
            text: Secret::new(&long),
            left: None,
        });
        let shown: String = text(&app)
            .iter()
            .skip_while(|line| !line.contains("password "))
            .take_while(|line| !line.contains("username "))
            .flat_map(|line| line.chars().filter(char::is_ascii_digit))
            .collect();
        assert_eq!(shown, long);
    }

    #[test]
    fn a_copy_says_when_the_clipboard_clears_and_a_refusal_says_why() {
        let mut app = open();
        app.key(Key::Char('j'));
        assert_eq!(app.key(Key::Char('c')), wants(Deed::Copy(Field::Code)));
        assert_eq!(app.key(Key::Char('u')), [], "one request at a time");
        app.told(Told::Copied { clears: Some(30) });
        let shown = text(&app).join("\n");
        assert!(shown.contains("code copied · the clipboard clears"));
        app.key(Key::Enter);
        assert_eq!(app.key(Key::Escape), [Do::Say(Said::Cancel)]);
        app.told(Told::Failed {
            said: "Cancelled in the Vault drawer.".into(),
        });
        assert!(text(&app)
            .join("\n")
            .contains("cancelled in the Vault drawer"));
    }

    #[test]
    fn a_locked_vault_shows_no_names_and_enter_asks_to_open_it() {
        let mut app = open();
        app.told(Told::Shut);
        let shown = text(&app).join("\n");
        assert!(shown.contains("locked") && !shown.contains("Havn"));
        assert_eq!(app.key(Key::Char('s')), []);
        assert_eq!(app.key(Key::Enter), [Do::Say(Said::Want(Want::List))]);
        app.told(Told::Asking { password: true });
        assert!(text(&app).join("\n").contains("In the Vault drawer"));
    }

    #[test]
    fn a_low_terminal_keeps_the_selected_login_in_view() {
        let mut app = open();
        let mut top = 0;
        app.key(Key::Char('k'));
        app.key(Key::Char('j'));
        app.key(Key::Char('j'));
        let frame = app.frame(72, &mut top, (20, 12));
        assert!(frame.lines.len() <= 13);
        assert!(frame.text().iter().any(|line| line.contains(">  Router")));
    }

    #[test]
    fn a_login_is_changed_in_place_and_its_password_is_never_read_for_it() {
        let mut app = open();
        app.key(Key::Char('j'));
        assert_eq!(app.key(Key::Char('e')), []);
        app.key(Key::BackTab);
        for c in ".nord".chars() {
            app.key(Key::Char(c));
        }
        assert_eq!(
            text(&app)[5..11],
            [
                "│ >  Havn Forge           passkey · code │",
                "│     ada                                │",
                "│     name       Havn Forge              │",
                "│     username   › ada.nord              │",
                "│     password   kept             ^G new │",
                "│     site       https://git.havn.exam…  │",
            ]
        );
        let frame = app.frame(72, &mut 0, ROOMY);
        assert_eq!(frame.cursor, Some((8, 27)), "after what was typed");
        let name = Some("ada.nord".into());
        let fields = Fields {
            name,
            ..Fields::default()
        };
        assert_eq!(app.key(Key::Ctrl('s')), wants(Deed::Change(fields)));
        app.told(Told::Asking { password: false });
        assert!(text(&app).join("\n").contains("Touch the sensor"));
        assert_eq!(app.told(Told::Done), [Do::Say(Said::Want(Want::List))]);
        app.told(Told::Entries(entries()));
        assert!(text(&app).join("\n").contains("│ saved"));
    }

    #[test]
    fn a_typed_password_shows_as_dots_and_one_can_be_made_up() {
        let mut app = open();
        app.key(Key::Char('n'));
        for key in [Key::Char('W'), Key::Tab, Key::Tab, Key::Char('x')] {
            app.key(key);
        }
        let shown = text(&app).join("\n");
        assert!(shown.contains("new login") && shown.contains("› •"));
        app.key(Key::Ctrl('g'));
        assert!(text(&app).join("\n").contains("made up"));
        let fields = Fields {
            title: Some("W".into()),
            generate: true,
            ..Fields::default()
        };
        let add = Do::Say(Said::Want(Want::Add(fields)));
        assert_eq!(app.key(Key::Ctrl('s')), [add]);
    }

    #[test]
    fn a_login_is_deleted_after_a_yes_and_a_refusal_says_why() {
        let mut app = open();
        app.key(Key::Char('j'));
        app.key(Key::Char('d'));
        assert_eq!(
            text(&app)[7..10],
            [
                "│     Delete Havn Forge? It goes to the  │",
                "│     vault’s recycle bin, with its      │",
                "│     passkey.                           │",
            ]
        );
        app.key(Key::Escape);
        assert_eq!(app.key(Key::Enter), wants(Deed::Copy(Field::Password)));
        app.told(Told::Copied { clears: None });
        app.key(Key::Char('d'));
        assert_eq!(app.key(Key::Enter), wants(Deed::Delete));
        app.told(Told::Failed {
            said: "The vault's recycle bin is off.".into(),
        });
        assert!(text(&app).join("\n").contains("recycle bin is off"));
    }
}
