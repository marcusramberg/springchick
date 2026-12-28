//! What a page may ask the vault for, by the host it is on.

use std::net::IpAddr;
use std::sync::OnceLock;

use publicsuffix::{List, Psl};
use serde_json::Value;

use crate::names;
use crate::wire::{Ask, Kind};

fn host(origin: &str) -> &str {
    let at = names::host(origin);
    match at.rfind(':') {
        Some(colon) if !at.ends_with(']') => &at[..colon],
        _ => at,
    }
}

/// The end of the page's host that anyone may have a name under, as `co.uk`
/// and `github.io`. A number is all its own.
pub fn suffix(origin: &str) -> &str {
    static LIST: OnceLock<List> = OnceLock::new();
    let list = LIST.get_or_init(|| {
        include_str!("../../webxy-proxy/public_suffix_list.dat")
            .parse()
            .unwrap_or_default()
    });
    let host = host(origin);
    if host.starts_with('[') || host.parse::<IpAddr>().is_ok() {
        return host;
    }
    let suffix = list.suffix(host.as_bytes());
    let length = suffix.map_or(host.len(), |suffix| suffix.as_bytes().len());
    &host[host.len() - length..]
}

/// Whether the page may ask for the passkeys of the site it says: its own, or
/// one above it that is no public suffix.
pub fn may_ask(ask: &Ask) -> bool {
    let site = match ask.kind {
        Kind::Create => &ask.public_key["rp"]["id"],
        Kind::Get => &ask.public_key["rpId"],
    };
    let site = match site {
        Value::Null => return true,
        Value::String(site) => site.as_str(),
        _ => return false,
    };
    let host = host(&ask.origin);
    let above = host.strip_suffix(site).is_some_and(|h| h.ends_with('.'));
    site == host || (above && site.len() > suffix(&ask.origin).len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_suffix_is_what_the_public_list_says_of_the_host() {
        for (origin, want) in [
            ("https://login.shop.co.uk", "co.uk"),
            ("https://fox.github.io:8443", "github.io"),
            ("https://github.io", "github.io"),
            ("https://fox.lovable.app", "lovable.app"),
            ("https://xn--55qx5d.xn--55qx5d.cn", "xn--55qx5d.cn"),
            ("https://a.b.not-on-the-list", "not-on-the-list"),
            ("http://localhost:3000", "localhost"),
            ("http://10.0.0.1:80", "10.0.0.1"),
            ("http://[::1]:3000", "[::1]"),
            ("", ""),
        ] {
            assert_eq!(suffix(origin), want, "{origin}");
        }
    }

    #[test]
    fn a_page_may_ask_for_its_own_site_and_those_above_it_alone() {
        let may = |origin: &str, site: Value| {
            let ask = |kind, public_key| Ask {
                kind,
                origin: origin.into(),
                public_key,
            };
            let get = may_ask(&ask(Kind::Get, json!({ "rpId": site })));
            let create = may_ask(&ask(Kind::Create, json!({ "rp": { "id": site } })));
            assert_eq!(get, create);
            get
        };
        let login = "https://login.shop.test:8443";
        for site in [json!("login.shop.test"), json!("shop.test"), Value::Null] {
            assert!(may(login, site.clone()), "{site}");
        }
        for site in [
            "test",
            "",
            "op.test",
            ".shop.test",
            "SHOP.TEST",
            "a.login.shop.test",
            "bank.example",
            "shop.test#bank.example",
            "shop.test:8443",
        ] {
            assert!(!may(login, json!(site)), "{site}");
        }
        assert!(!may(login, json!(["shop.test"])));
        assert!(!may("https://fox.lovable.app", json!("lovable.app")));
        assert!(may("https://lovable.app", json!("lovable.app")));
        assert!(!may("http://10.0.0.1", json!("0.0.1")));
    }
}
