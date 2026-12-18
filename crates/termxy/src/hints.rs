//! Picking links and other text on the screen from the keyboard, as foot does.
//! Settings are written as in foot's own file. Pure, but for reading them.

use std::collections::HashMap;
use std::path::Path;

use regex::Regex;
use xkbcommon::xkb;

use crate::config::{self, Action, Keybind, Mods};
use crate::keys;

const LETTERS: &str = "sadfjklewcmpgh";
/// foot's pattern, for web addresses only.
const ADDRESS: &str = r#"(https?://([0-9a-zA-Z:/?#@!$&*+,;=.~_%^\-]+|\([]\["0-9a-zA-Z:/?#@!$&'*+,;=.~_%^\-]*\)|\[[\(\)"0-9a-zA-Z:/?#@!$&'*+,;=.~_%^\-]*\]|"[]\[\(\)0-9a-zA-Z:/?#@!$&'*+,;=.~_%^\-]*"|'[]\[\(\)0-9a-zA-Z:/?#@!$&*+,;=.~_%^\-]*')+([0-9a-zA-Z/#@$&*+=~_%^\-]|\([]\["0-9a-zA-Z:/?#@!$&'*+,;=.~_%^\-]*\)|\[[\(\)"0-9a-zA-Z:/?#@!$&'*+,;=.~_%^\-]*\]|"[]\[\(\)0-9a-zA-Z:/?#@!$&'*+,;=.~_%^\-]*"|'[]\[\(\)0-9a-zA-Z:/?#@!$&*+,;=.~_%^\-]*'))"#;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Then {
    Launch,
    /// Labels stay up after each pick.
    LaunchMany,
    Copy,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hints {
    /// Which of the patterns. The first is for links.
    pub pattern: usize,
    pub then: Then,
}

struct Pattern {
    name: String,
    regex: Regex,
    launch: Vec<String>,
}

pub struct Settings {
    letters: Vec<char>,
    /// Programs' own links are underlined without being asked for.
    pub underline: bool,
    patterns: Vec<Pattern>,
}

/// Adds its key bindings to `binds`, where the last one for a key counts.
pub fn load(binds: &mut Vec<Keybind>) -> Settings {
    let path = config::home().join("termxy/hints.ini");
    let text = read(&path);
    let (settings, problems) = parse(&text, binds);
    for problem in problems {
        eprintln!("termxy: {}: {problem}", path.display());
    }
    settings
}

fn read(path: &Path) -> String {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                eprintln!("termxy: {}: {e}", path.display());
            }
            String::new()
        }
    }
}

fn parse(text: &str, binds: &mut Vec<Keybind>) -> (Settings, Vec<String>) {
    let mut problems = Vec::new();
    let mut settings = Settings {
        letters: LETTERS.chars().collect(),
        underline: true,
        patterns: Vec::new(),
    };
    // Names, patterns and commands. Links come first.
    let mut found = vec![(
        String::new(),
        ADDRESS.to_owned(),
        vec!["xdg-open".to_owned(), "${url}".to_owned()],
    )];
    let mut bound: Vec<(String, String)> = Vec::new();
    let mut section = String::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.to_owned();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        let name = match section.as_str() {
            "url" => "",
            "key-bindings" => {
                bound.push((key.to_owned(), value.to_owned()));
                continue;
            }
            other => match other.strip_prefix("regex:") {
                Some(name) if !name.is_empty() => name,
                _ => continue,
            },
        };
        match key {
            "label-letters" if name.is_empty() => {
                let mut letters: Vec<char> = Vec::new();
                for c in value.chars().flat_map(char::to_lowercase) {
                    if !letters.contains(&c) && !c.is_whitespace() {
                        letters.push(c);
                    }
                }
                if letters.len() < 2 {
                    problems.push("label-letters needs two letters or more".to_owned());
                } else {
                    settings.letters = letters;
                }
            }
            "osc8-underline" if name.is_empty() => settings.underline = value != "url-mode",
            "regex" | "launch" => {
                let at = found.iter().position(|(n, ..)| n == name);
                let at = at.unwrap_or_else(|| {
                    found.push((name.to_owned(), String::new(), Vec::new()));
                    found.len() - 1
                });
                if key == "regex" {
                    found[at].1 = value.to_owned();
                } else {
                    found[at].2 = words(value);
                }
            }
            _ => {}
        }
    }

    let address = Regex::new(ADDRESS).expect("the built-in pattern");
    for (name, regex, launch) in found {
        let regex = match Regex::new(&regex) {
            Ok(_) if regex.is_empty() => Err("no regex".to_owned()),
            Ok(regex) => Ok(regex),
            Err(e) => Err(e.to_string()),
        };
        let regex = match regex {
            Ok(regex) => regex,
            Err(e) => {
                let section = if name.is_empty() { "url" } else { &name };
                problems.push(format!("[{section}]: {e}"));
                // Links are always the first.
                if !name.is_empty() {
                    continue;
                }
                address.clone()
            }
        };
        settings.patterns.push(Pattern {
            name,
            regex,
            launch,
        });
    }

    // Weaker than what the ghostty config says.
    if !bound.iter().any(|(key, _)| key == "show-urls-launch") {
        let default = bind("Control+Shift+o", 0, Then::Launch);
        binds.splice(0..0, default);
    }
    for (key, value) in bound {
        let (then, named) = match key.as_str() {
            "show-urls-launch" => (Then::Launch, false),
            "show-urls-persistent" => (Then::LaunchMany, false),
            "show-urls-copy" => (Then::Copy, false),
            "regex-launch" => (Then::Launch, true),
            "regex-copy" => (Then::Copy, true),
            _ => continue,
        };
        let (pattern, combos) = if named {
            let split = value.strip_prefix('[').and_then(|v| v.split_once(']'));
            let Some((name, combos)) = split else {
                problems.push(format!("{key}: expected [NAME] KEYS"));
                continue;
            };
            let at = settings
                .patterns
                .iter()
                .position(|p| p.name == name && !name.is_empty());
            let Some(at) = at else {
                problems.push(format!("{key}: no usable [regex:{name}]"));
                continue;
            };
            (at, combos)
        } else {
            (0, value.as_str())
        };
        if then != Then::Copy && settings.patterns[pattern].launch.is_empty() {
            problems.push(format!("{key}={value}: there is no launch to run"));
            continue;
        }
        for combo in combos.split_whitespace().filter(|c| *c != "none") {
            match bind(combo, pattern, then) {
                Some(bind) => binds.push(bind),
                None => problems.push(format!("{key}: unknown key {combo}")),
            }
        }
    }
    (settings, problems)
}

/// A key spelled as foot does, such as `Control+Shift+o`.
fn bind(combo: &str, pattern: usize, then: Then) -> Option<Keybind> {
    let (held, key) = combo.rsplit_once('+').unwrap_or(("", combo));
    let mut mods = Mods::default();
    for held in held.split('+').filter(|m| !m.is_empty()) {
        match held.to_ascii_lowercase().as_str() {
            "control" | "ctrl" => mods.ctrl = true,
            "shift" => mods.shift = true,
            "alt" | "mod1" => mods.alt = true,
            "super" | "logo" | "mod4" => mods.logo = true,
            _ => return None,
        }
    }
    let sym = match xkb::keysym_from_name(key, xkb::KEYSYM_NO_FLAGS).raw() {
        0 => xkb::keysym_from_name(key, xkb::KEYSYM_CASE_INSENSITIVE),
        sym => sym.into(),
    };
    let typed = char::from_u32(xkb::keysym_to_utf32(sym)).filter(|c| !c.is_control());
    let key = match typed {
        Some(c) => c.to_lowercase().to_string(),
        None => match keys::name(0, sym.raw(), None) {
            "unidentified" => return None,
            name => name.to_owned(),
        },
    };
    Some(Keybind {
        mods,
        key,
        action: Action::Hints(Hints { pattern, then }),
    })
}

/// Splits a command as a shell would. Nothing in it is expanded.
fn words(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None | Some('"'), '\\') => word.get_or_insert_default().extend(chars.next()),
            (None, c) if c.is_whitespace() => out.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    out
}

impl Settings {
    /// The command for `text`, which stays inside the words that hold it.
    pub fn command(&self, pattern: usize, text: &str) -> Vec<String> {
        let launch = &self.patterns[pattern].launch;
        let fill = |word: &String| word.replace("${match}", "${url}").replace("${url}", text);
        launch.iter().map(fill).collect()
    }
}

/// A character on the screen.
#[derive(Clone, Debug)]
pub struct Place {
    /// Where its text starts in the paragraph's.
    pub start: usize,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub link: Option<String>,
}

/// Rows that a line was wrapped over.
#[derive(Clone, Debug, Default)]
pub struct Paragraph {
    pub text: String,
    pub places: Vec<Place>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub x: u16,
    pub y: u16,
    pub width: u16,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub text: String,
    pub spans: Vec<Span>,
    pub label: String,
}

/// What can be picked on a window's screen.
#[derive(Clone, Debug)]
pub struct Shown {
    pub hints: Hints,
    pub marks: Vec<Mark>,
    pub typed: String,
}

impl Shown {
    pub fn find(settings: &Settings, hints: Hints, paragraphs: &[Paragraph]) -> Shown {
        let mut marks = Vec::new();
        for paragraph in paragraphs {
            let links = if hints.pattern == 0 {
                links(paragraph)
            } else {
                Vec::new()
            };
            let mut here = matches(&settings.patterns[hints.pattern].regex, paragraph);
            here.retain(|m| !links.iter().any(|l| overlap(&l.spans, &m.spans)));
            here.extend(links);
            here.sort_by_key(|m| (m.spans[0].y, m.spans[0].x));
            marks.append(&mut here);
        }
        // The shortest go to the newest, which are at the bottom.
        let mut given: HashMap<String, usize> = HashMap::new();
        for mark in marks.iter().rev() {
            let next = given.len();
            given.entry(mark.text.clone()).or_insert(next);
        }
        let labels = labels(&settings.letters, given.len());
        for mark in &mut marks {
            mark.label.clone_from(&labels[given[&mark.text]]);
        }
        Shown {
            hints,
            marks,
            typed: String::new(),
        }
    }

    /// Adds to the label typed so far, if any goes on like that. What is
    /// returned was picked.
    pub fn press(&mut self, c: char) -> Option<String> {
        let mut next = self.typed.clone();
        next.extend(c.to_lowercase());
        let mark = self.marks.iter().find(|m| m.label.starts_with(&next))?;
        if mark.label == next {
            self.typed.clear();
            return Some(mark.text.clone());
        }
        self.typed = next;
        None
    }
}

fn spans(places: &[Place]) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    for p in places {
        match out.last_mut() {
            Some(s) if s.y == p.y => s.width = p.x + p.width - s.x,
            _ => out.push(Span {
                x: p.x,
                y: p.y,
                width: p.width,
            }),
        }
    }
    out
}

fn overlap(a: &[Span], b: &[Span]) -> bool {
    a.iter().any(|a| {
        b.iter()
            .any(|b| a.y == b.y && a.x < b.x + b.width && b.x < a.x + a.width)
    })
}

fn mark(text: &str, places: &[Place]) -> Mark {
    Mark {
        text: text.to_owned(),
        spans: spans(places),
        label: String::new(),
    }
}

/// The links programs made themselves.
fn links(paragraph: &Paragraph) -> Vec<Mark> {
    paragraph
        .places
        .chunk_by(|a, b| a.link == b.link)
        .filter_map(|run| Some(mark(run[0].link.as_ref()?, run)))
        .collect()
}

fn matches(regex: &Regex, paragraph: &Paragraph) -> Vec<Mark> {
    let found = regex.captures_iter(&paragraph.text).filter_map(|c| {
        // As in foot, the first group is what counts.
        let m = c.get(1).or_else(|| c.get(0))?;
        let at = |byte| paragraph.places.partition_point(|p| p.start < byte);
        let places = &paragraph.places[at(m.start())..at(m.end())];
        (!places.is_empty()).then(|| mark(m.as_str(), places))
    });
    found.collect()
}

/// `count` labels, none of which starts with another, the shortest first.
fn labels(letters: &[char], count: usize) -> Vec<String> {
    let mut out: Vec<String> = letters.iter().map(char::to_string).collect();
    let mut used = 0;
    while out.len() - used < count {
        let start = out[used].clone();
        used += 1;
        out.extend(letters.iter().map(|c| format!("{start}{c}")));
    }
    out.drain(..used);
    out.truncate(count);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MARCUS: &str = r#"
[url]
launch=xdg-open ${url}
label-letters=sadfjklewcmpgh
osc8-underline=url-mode
regex=(((https?://|mailto:|ftp://|file:|gs://|ssh:|ssh://|git://|tel:|magnet:|ipfs://|ipns://|gemini://|gopher://|news:)|www\.)([0-9a-zA-Z:/?#@!$&*+,;=.~_%^\-]+|\([]\["0-9a-zA-Z:/?#@!$&'*+,;=.~_%^\-]*\)|\[[\(\)"0-9a-zA-Z:/?#@!$&'*+,;=.~_%^\-]*\]|"[]\[\(\)0-9a-zA-Z:/?#@!$&'*+,;=.~_%^\-]*"|'[]\[\(\)0-9a-zA-Z:/?#@!$&*+,;=.~_%^\-]*')+([0-9a-zA-Z/#@$&*+=~_%^\-]|\([]\["0-9a-zA-Z:/?#@!$&'*+,;=.~_%^\-]*\)|\[[\(\)"0-9a-zA-Z:/?#@!$&'*+,;=.~_%^\-]*\]|"[]\[\(\)0-9a-zA-Z:/?#@!$&'*+,;=.~_%^\-]*"|'[]\[\(\)0-9a-zA-Z:/?#@!$&*+,;=.~_%^\-]*'))

[regex:nix-fail]
regex=(/nix/store/[0-9a-z]{32}-[^/]+\.drv)
launch=foot nix log ${match}

[regex:git-hashes]
regex=([a-fA-F0-9]{7,40})

[regex:sha256]
regex=(sha256\-[-A-Za-z0-9+/]*={0,3})

[regex:path]
regex=([\/.~]?(([^ ~'"`\\?*|;<>&┐─┘└┌│]{3,}\/[^ ~'"`\\?*|;<>&┐─┘└┌│]*(:\d+(:\d+)?)?)|([^ ~'"`\\?*|;<>&┐─┘└┌│]{3,}\.\w{2,}(:\d+(:\d+)?)?)))

[key-bindings]
regex-launch=[nix-fail] Control+Shift+n
regex-copy=[git-hashes] Control+Shift+g
regex-copy=[path] Mod4+slash
show-urls-copy=Control+Shift+Return
"#;

    fn paragraph(text: &str, cols: u16) -> Paragraph {
        let places = text
            .char_indices()
            .enumerate()
            .map(|(n, (start, _))| Place {
                start,
                x: n as u16 % cols,
                y: n as u16 / cols,
                width: 1,
                link: None,
            });
        Paragraph {
            text: text.to_owned(),
            places: places.collect(),
        }
    }

    fn found(settings: &Settings, name: &str, text: &str) -> Vec<String> {
        let pattern = settings.patterns.iter().position(|p| p.name == name);
        let hints = Hints {
            pattern: pattern.unwrap(),
            then: Then::Copy,
        };
        let shown = Shown::find(settings, hints, &[paragraph(text, 200)]);
        shown.marks.into_iter().map(|m| m.text).collect()
    }

    #[test]
    fn a_foot_config_works_as_it_is() {
        let mut binds = Vec::new();
        let (settings, problems) = parse(MARCUS, &mut binds);
        assert_eq!(problems, [""; 0]);
        assert!(!settings.underline);
        assert_eq!(
            found(
                &settings,
                "",
                "see (https://a.example/b_(c)?d=1), www.b.example. mailto:x@y.z"
            ),
            [
                "https://a.example/b_(c)?d=1",
                "www.b.example",
                "mailto:x@y.z"
            ]
        );
        let drv = "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-foo-1.0.drv";
        assert_eq!(
            found(&settings, "nix-fail", &format!("error: '{drv}' failed")),
            [drv]
        );
        assert_eq!(
            found(&settings, "git-hashes", "eea6589 build: 12345"),
            ["eea6589"]
        );
        assert_eq!(
            found(&settings, "sha256", "got: sha256-Kon6K/vp+bE="),
            ["sha256-Kon6K/vp+bE="]
        );
        assert_eq!(
            found(&settings, "path", "│ src/main.rs:10:5 and Cargo.toml"),
            ["src/main.rs:10:5", "Cargo.toml"]
        );
        assert_eq!(
            settings.command(1, "/a b;c"),
            ["foot", "nix", "log", "/a b;c"]
        );
    }

    #[test]
    fn keys_are_bound_as_in_foot() {
        let mut binds = Vec::new();
        parse(MARCUS, &mut binds);
        let keys: Vec<_> = binds.iter().map(|b| b.key.as_str()).collect();
        assert_eq!(keys, ["o", "n", "g", "/", "enter"]);
        assert!(binds[3].mods.logo && !binds[3].mods.ctrl);
        let then = |n: usize| match binds[n].action {
            Action::Hints(Hints { pattern, then }) => (pattern, then),
            _ => panic!(),
        };
        assert_eq!(then(0), (0, Then::Launch));
        assert_eq!(then(1), (1, Then::Launch));
        assert_eq!(then(2), (2, Then::Copy));

        let mut binds = Vec::new();
        parse("[key-bindings]\nshow-urls-launch=none\n", &mut binds);
        assert!(binds.is_empty());
    }

    #[test]
    fn mistakes_are_told_of_and_skipped() {
        let text = "[url]\nregex=(\n[regex:a]\nregex=[\n[regex:b]\nregex=(b)\n[key-bindings]\n\
                    regex-copy=[a] F1\nregex-launch=[b] F2\nregex-copy=[b] Nokey F3\n";
        let mut binds = Vec::new();
        let (settings, problems) = parse(text, &mut binds);
        assert_eq!(problems.len(), 5, "{problems:?}");
        assert_eq!(
            found(&settings, "", "http://a.example"),
            ["http://a.example"]
        );
        assert_eq!(binds.last().unwrap().key, "f3");
        assert_eq!(binds.len(), 2);
    }

    #[test]
    fn a_wrapped_match_is_marked_on_each_row() {
        let (settings, _) = parse("", &mut Vec::new());
        let hints = Hints {
            pattern: 0,
            then: Then::Launch,
        };
        let text = "æ http://a.example/long x";
        let shown = Shown::find(&settings, hints, &[paragraph(text, 10)]);
        let span = |x, y, width| Span { x, y, width };
        assert_eq!(
            shown.marks[0].spans,
            [span(2, 0, 8), span(0, 1, 10), span(0, 2, 3)]
        );
    }

    #[test]
    fn a_programs_own_link_comes_before_its_text() {
        let (settings, _) = parse("", &mut Vec::new());
        let mut line = paragraph("http://shown.example x", 80);
        for place in &mut line.places[..20] {
            place.link = Some("https://real.example".to_owned());
        }
        let hints = Hints {
            pattern: 0,
            then: Then::Launch,
        };
        let shown = Shown::find(&settings, hints, &[line]);
        assert_eq!(shown.marks.len(), 1);
        assert_eq!(shown.marks[0].text, "https://real.example");
    }

    #[test]
    fn labels_never_start_with_one_another() {
        for count in [0, 1, 2, 3, 4, 5, 20, 100] {
            let labels = labels(&['a', 'b', 'c'], count);
            assert_eq!(labels.len(), count);
            for (n, a) in labels.iter().enumerate() {
                assert!(
                    labels
                        .iter()
                        .enumerate()
                        .all(|(m, b)| n == m || !b.starts_with(a.as_str()))
                );
            }
        }
    }

    #[test]
    fn labels_are_typed() {
        let text = "[url]\nlabel-letters=ab\n[regex:n]\nregex=\\d\n";
        let (settings, _) = parse(text, &mut Vec::new());
        let hints = Hints {
            pattern: 1,
            then: Then::Copy,
        };
        let mut shown = Shown::find(&settings, hints, &[paragraph("1 2 3 1", 80)]);
        let labels: Vec<_> = shown.marks.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, ["b", "ab", "aa", "b"]);
        assert_eq!(shown.press('x'), None);
        assert_eq!(shown.press('A'), None);
        assert_eq!(shown.typed, "a");
        assert_eq!(shown.press('b').as_deref(), Some("2"));
        assert_eq!(shown.press('b').as_deref(), Some("1"));
    }

    #[test]
    fn commands_are_split_as_in_a_shell() {
        assert_eq!(
            words(r#"a 'b c' "d \" e"  f\ g '' "#),
            ["a", "b c", "d \" e", "f g", ""]
        );
    }
}
