//! Finding the web address under a character. Pure.

/// What may follow an address without being part of it.
const TRAILING: &[char] = &['.', ',', ';', ':', '!', '?', '\'', '"', '*', '_', '~'];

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

/// Only web addresses are ever opened.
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
    fn only_web_addresses_are_allowed() {
        assert!(allowed("https://a.example"));
        assert!(!allowed("file:///etc/passwd"));
        assert!(!allowed("javascript:alert(1)"));
        assert!(!allowed("https://"));
        assert!(!allowed("https://a.example/\x1b"));
    }
}
