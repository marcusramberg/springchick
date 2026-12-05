#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    pub score: f64,
    /// Char indices into the text.
    pub hits: Vec<usize>,
}

fn word_start(chars: &[char], i: usize) -> bool {
    i == 0 || matches!(chars[i - 1], ' ' | '-' | '_' | '.')
}

/// The query's letters in order, case-insensitive. Word starts and runs score
/// more and gaps cost a little, so "ff" ranks Firefox above a name that only
/// has two f's somewhere. `None` if a letter is missing.
pub fn matches(query: &str, text: &str) -> Option<Match> {
    let chars: Vec<char> = text.to_lowercase().chars().collect();
    let mut hits: Vec<usize> = Vec::new();
    let mut score = 0.0;
    let mut at = 0;
    for ch in query.to_lowercase().chars().filter(|c| *c != ' ') {
        let next = (at..chars.len()).find(|&j| chars[j] == ch)?;
        let start = (at..chars.len()).find(|&j| chars[j] == ch && word_start(&chars, j));
        let run = hits.last().is_some_and(|&h| next == h + 1);
        let i = match start {
            Some(s) if !run => s,
            _ => next,
        };
        score += 1.0;
        if word_start(&chars, i) {
            score += 4.0;
        }
        match hits.last() {
            Some(&h) if i == h + 1 => score += 3.0,
            Some(&h) => score -= ((i - h) as f64 * 0.2).min(3.0),
            None => {}
        }
        hits.push(i);
        at = i + 1;
    }
    let q: String = query.to_lowercase();
    if chars.iter().collect::<String>().starts_with(q.trim()) {
        score += 6.0;
    }
    Some(Match { score, hits })
}

/// [`matches`] with use counted in: `frecency` lifts the score on a log
/// scale, so a much-used app can't outrank a far better match.
pub fn scored(query: &str, name: &str, frecency: f64) -> Option<Match> {
    let mut m = matches(query, name)?;
    m.score += frecency.ln_1p();
    Some(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(q: &str, t: &str) -> f64 {
        matches(q, t).map(|m| m.score).unwrap_or(f64::MIN)
    }

    #[test]
    fn letters_in_order_match_and_report_where() {
        assert_eq!(matches("gh", "Ghostty").unwrap().hits, [0, 1]);
        assert_eq!(matches("pl", "Prism Launcher").unwrap().hits, [0, 6]);
        assert!(matches("hg", "Ghostty").is_none());
    }

    #[test]
    fn word_starts_and_prefixes_rank_higher() {
        assert!(score("ff", "Firefox") > score("ff", "fjordxy-pwa-spotify"));
        assert!(score("term", "terminal") > score("term", "a term"));
        assert!(score("km", "Kvantum Manager") > score("km", "bookmarks"));
    }
}
