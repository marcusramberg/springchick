//! Finding the web address or the path under a character. Pure.

/// What may follow an address without being part of it.
const TRAILING: &[char] = &['.', ',', ';', ':', '!', '?', '\'', '"', '*', '_', '~'];

const FILE: &str = "file://";

/// The http(s) address in `text` that covers the character at `at`.
pub fn at(text: &str, at: usize) -> Option<&str> {
    let byte = text.char_indices().nth(at)?.0;
    let starts = ["https://", "http://"]
        .into_iter()
        .flat_map(|scheme| text.match_indices(scheme))
        .map(|(start, _)| start);
    starts
        .filter(|start| *start <= byte)
        .map(|start| &text[start..start + length(&text[start..])])
        .find(|url| {
            let start = url.as_ptr() as usize - text.as_ptr() as usize;
            byte < start + url.len() && allowed(url)
        })
}

/// The path in `text`, from the root or from home, that covers the character
/// at `at`, without the line that a compiler says after it.
pub fn path_at(text: &str, at: usize) -> Option<&str> {
    let byte = text.char_indices().nth(at)?.0;
    let slashes = text.match_indices('/').map(|(slash, _)| slash);
    let starts = slashes.map(|slash| slash - usize::from(text[..slash].ends_with('~')));
    let begins = |start: &usize| {
        let before = text[..*start].chars().next_back();
        before.is_none_or(|c| c.is_whitespace() || "'\"`([{<=:,".contains(c))
    };
    starts
        .filter(|start| *start <= byte && begins(start))
        .map(|start| (start, &text[start..start + length(&text[start..])]))
        .find(|(start, path)| byte < start + path.len())
        .map(|(_, path)| unnumbered(path))
        .filter(|path| path.len() > 1 && !path.starts_with("//"))
}

fn unnumbered(path: &str) -> &str {
    match path.rsplit_once(':') {
        Some((path, n)) if n.bytes().all(|b| b.is_ascii_digit()) => unnumbered(path),
        _ => path,
    }
}

/// The path that a link opens: one found by [`path_at`], or a `file:` link's,
/// unless that is of another machine than `machine`, where the link was shown.
pub fn path(uri: &str, machine: Option<&str>) -> Option<String> {
    if uri.starts_with(['/', '~']) {
        return Some(uri.to_owned());
    }
    let rest = uri.strip_prefix(FILE)?;
    let (host, path) = rest.split_at(rest.find('/')?);
    let here = host.is_empty() || host == "localhost" || machine.is_none_or(|m| m == host);
    let mut out = Vec::new();
    let mut bytes = path.bytes();
    while let Some(byte) = bytes.next() {
        out.push(match byte {
            b'%' => {
                let digits = [bytes.next()?, bytes.next()?];
                u8::from_str_radix(std::str::from_utf8(&digits).ok()?, 16).ok()?
            }
            byte => byte,
        });
    }
    String::from_utf8(out).ok().filter(|_| here)
}

/// Whether [`path`] is what opens `uri`, and no program.
pub fn is_path(uri: &str) -> bool {
    uri.starts_with(['/', '~']) || uri.starts_with(FILE)
}

/// Whether a click opens `uri`. A program that `takes` clicks gets those on
/// the paths it shows, and what only reads as a path is text to select: with
/// Ctrl `held` both open.
pub fn clicked(uri: &str, held: bool, takes: bool) -> bool {
    held || !is_path(uri) || !takes && uri.starts_with(FILE)
}

/// The links of programs' own that open something.
pub fn opens(uri: &str) -> bool {
    allowed(uri) || uri.starts_with(FILE)
}

/// Only web addresses are ever given to a program.
pub fn allowed(uri: &str) -> bool {
    let rest = uri
        .strip_prefix("https://")
        .or_else(|| uri.strip_prefix("http://"));
    rest.is_some_and(|r| !r.is_empty()) && !uri.contains(|c: char| c.is_control() || c == ' ')
}

fn length(text: &str) -> usize {
    let end = text
        .find(|c: char| {
            c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '"' | '`' | '|' | '\\')
        })
        .unwrap_or(text.len());
    let mut url = &text[..end];
    loop {
        let trimmed = url.trim_end_matches(TRAILING);
        // A bracket belongs to the address only if it was opened in it.
        let shorter = [('(', ')'), ('[', ']'), ('{', '}')]
            .into_iter()
            .find_map(|(open, close)| {
                let stray = trimmed.matches(close).count() > trimmed.matches(open).count();
                trimmed.strip_suffix(close).filter(|_| stray)
            })
            .unwrap_or(trimmed);
        if shorter.len() == url.len() {
            return url.len();
        }
        url = shorter;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_found_from_any_of_its_characters() {
        let text = "æ see https://a.example/x?y=1, and http://b.example.";
        assert_eq!(at(text, 6), Some("https://a.example/x?y=1"));
        assert_eq!(at(text, 28), Some("https://a.example/x?y=1"));
        assert_eq!(at(text, 29), None);
        assert_eq!(at(text, 40), Some("http://b.example"));
        assert_eq!(at(text, 2), None);
        assert_eq!(at(text, 500), None);
    }

    #[test]
    fn brackets_around_an_address_are_not_in_it() {
        assert_eq!(at("(https://a.example/b)", 3), Some("https://a.example/b"));
        assert_eq!(
            at("https://a.example/b_(c)", 3),
            Some("https://a.example/b_(c)")
        );
    }

    #[test]
    fn a_path_is_found_without_what_stands_around_it() {
        for (text, path) in [
            ("in /etc/hosts.", Some("/etc/hosts")),
            ("(~/a_b/c.rs:12:3): no", Some("~/a_b/c.rs")),
            ("--to=/srv/x, y", Some("/srv/x")),
            ("a // comment", None),
            ("src/lib.rs", None),
            ("https://a.example/x", None),
            (" / ", None),
        ] {
            let slash = text.find('/').unwrap();
            assert_eq!(path_at(text, slash), path, "{text}");
        }
        assert_eq!(path_at("in /etc/hosts now", 14), None);
    }

    #[test]
    fn a_file_link_opens_its_path_only_on_the_machine_it_names() {
        let open = |uri| path(uri, Some("fox"));
        assert_eq!(open("file://fox/a%20b").as_deref(), Some("/a b"));
        assert_eq!(open("file:///a").as_deref(), Some("/a"));
        assert_eq!(open("file://black/a"), None);
        assert!(is_path("file://black/a"), "no program gets it");
        assert_eq!(path("file://black/a", None).as_deref(), Some("/a"));
        assert_eq!(open("file://fox/a%2"), None);
        assert_eq!(open("https://fox/a"), None);
        assert_eq!(open("~/a").as_deref(), Some("~/a"));
    }

    #[test]
    fn a_path_opens_on_ctrl_and_a_file_link_unless_the_program_takes_the_click() {
        for (uri, held, takes, opens) in [
            ("/a", false, false, false),
            ("/a", true, true, true),
            ("file:///a", false, false, true),
            ("file:///a", false, true, false),
            ("file:///a", true, true, true),
            ("https://a.example", false, true, true),
        ] {
            assert_eq!(clicked(uri, held, takes), opens, "{uri} {held} {takes}");
        }
    }

    #[test]
    fn only_web_addresses_are_allowed() {
        assert!(allowed("https://a.example"));
        assert!(!allowed("file:///etc/passwd"));
        assert!(!allowed("javascript:alert(1)"));
        assert!(!allowed("https://"));
        assert!(!allowed("https://a.example/\x1b"));
    }
}
