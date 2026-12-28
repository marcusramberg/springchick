use std::net::Ipv6Addr;

/// It would move or hide the words around it, on a screen or a terminal.
pub fn hides(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
}

pub fn visible(name: &str) -> String {
    name.chars().filter(|c| !hides(*c)).collect()
}

/// A password's character that cannot be shown is not left out unsaid.
pub fn seen(c: char) -> char {
    match hides(c) {
        true => '\u{fffd}',
        false => c,
    }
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

/// The host an entry's address leads to, with its port, and none where two
/// readers of it may differ: `https://a.test\@b.test` is a.test to a browser.
pub fn site_host(address: &str) -> Option<&str> {
    let web = |scheme: &str| matches!(scheme.to_ascii_lowercase().as_str(), "https" | "http");
    let rest = match address.split_once("://") {
        Some((scheme, rest)) => web(scheme).then_some(rest)?,
        None => address,
    };
    let at = rest.split(['/', '?', '#']).next()?;
    let (host, port) = match at.rfind(':') {
        Some(colon) if !at.ends_with(']') => (&at[..colon], Some(&at[colon + 1..])),
        _ => (at, None),
    };
    let number = host.strip_prefix('[').and_then(|h| h.strip_suffix(']'));
    let named = match number {
        Some(number) => number.parse::<Ipv6Addr>().is_ok(),
        None => host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b)),
    };
    let ported =
        |port: &str| port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok();
    (!host.is_empty() && named && port.is_none_or(ported)).then_some(at)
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
    fn an_address_says_where_it_leads_and_one_that_two_read_differently_does_not() {
        for (address, host) in [
            ("https://a.test/login?to=https://b.test", "a.test"),
            ("HTTP://a.test", "a.test"),
            ("a.test:8443", "a.test:8443"),
            ("https://xn--blbr-roah.test", "xn--blbr-roah.test"),
            ("http://10.0.0.1:80/", "10.0.0.1:80"),
            ("http://[::1]:3000/x", "[::1]:3000"),
            ("[::1]", "[::1]"),
        ] {
            assert_eq!(site_host(address), Some(host));
        }
        for address in [
            "",
            "https://",
            "https:///a.test",
            "https://bank.test@evil.test/#bank",
            "https://www.bank.test\\@evil.test",
            "https://evil.test:0.bank.test",
            "https://evil.test:99999",
            "https://a.te\tst",
            "https://a.test /",
            " https://a.test",
            "https://a%2etest",
            // Cyrillic, and not the bank.
            "https://b\u{430}nk.test",
            "https://[a.test]",
            "ftp://a.test",
            "cmd://ls",
        ] {
            assert_eq!(site_host(address), None, "{address}");
        }
    }

    #[test]
    fn a_long_host_still_shows_whose_it_is() {
        assert_eq!(short_host("a.test", 20), "a.test");
        let short = short_host("login.bank.example.com.evil.test", 12);
        assert_eq!(short, "…m.evil.test");
    }
}
