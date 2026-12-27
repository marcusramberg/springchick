/// Without what would move or hide the words around it, on a screen or a terminal.
pub fn visible(name: &str) -> String {
    let hides = |c: char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
    };
    name.chars().filter(|c| !hides(*c)).collect()
}

/// A site chose this name: it may not rewrite the question it is in.
pub fn plain(name: &str) -> String {
    const LONGEST: usize = 48;
    let mut kept: String = visible(name).chars().take(LONGEST + 1).collect();
    if kept.chars().count() > LONGEST {
        kept.pop();
        kept.push('…');
    }
    kept
}

pub fn host(origin: &str) -> &str {
    origin.split_once("://").map_or(origin, |(_, host)| host)
}

/// The host an entry's address leads to, whatever else is written in it.
pub fn site_host(address: &str) -> &str {
    let rest = host(address);
    let host = rest.split(['/', '\\', '?', '#']).next().unwrap_or(rest);
    host.rsplit_once('@').map_or(host, |(_, host)| host)
}

/// A host in little room keeps its end, which says whose it is.
pub fn short_host(host: &str, longest: usize) -> String {
    let count = host.chars().count();
    if count <= longest {
        return host.to_owned();
    }
    let kept = host.chars().skip(count + 1 - longest);
    std::iter::once('…').chain(kept).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_a_site_chose_cannot_rewrite_the_question() {
        assert_eq!(plain("fox"), "fox");
        assert_eq!(plain("fox\n\u{202e}moc.knab\u{200b}"), "foxmoc.knab");
        assert_eq!(plain(&"x".repeat(500)).chars().count(), 49);
    }

    #[test]
    fn an_address_dressed_up_as_another_still_says_where_it_leads() {
        assert_eq!(site_host("https://a.test/login"), "a.test");
        assert_eq!(
            site_host("https://bank.example@evil.test/#bank"),
            "evil.test"
        );
        assert_eq!(site_host("a.test:8443"), "a.test:8443");
    }

    #[test]
    fn a_long_host_still_shows_whose_it_is() {
        assert_eq!(short_host("a.test", 20), "a.test");
        let short = short_host("login.bank.example.com.evil.test", 12);
        assert_eq!(short, "…m.evil.test");
    }
}
