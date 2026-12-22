//! The profile's cookies, kept on the server.
//!
//! A cookie a site marks `HttpOnly` never reaches a client. The others are
//! what the page's own scripts may read, so a client gets those, and what
//! its scripts set comes back in its requests and is kept here.

use cookie::Cookie as RawCookie;
use cookie_store::CookieStore;
use url::Url;

pub struct Jar {
    store: CookieStore,
}

pub struct Outgoing {
    pub header: Option<String>,
    pub changed: bool,
}

pub struct Incoming {
    pub to_client: Vec<String>,
    pub changed: bool,
}

impl Default for Jar {
    fn default() -> Self {
        Self::new()
    }
}

impl Jar {
    pub fn new() -> Self {
        Self {
            store: CookieStore::new(),
        }
    }

    pub fn load(json: &[u8]) -> Option<Self> {
        cookie_store::serde::json::load_all(json)
            .ok()
            .map(|store| Self { store })
    }

    pub fn save(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let _ =
            cookie_store::serde::json::save_incl_expired_and_nonpersistent(&self.store, &mut out);
        out
    }

    pub fn len(&self) -> usize {
        self.store.iter_unexpired().count()
    }

    /// The `Cookie` header for a request to `url`, given the one the client
    /// sent. What the client sent is what its scripts hold: new names are
    /// kept, and a changed value wins unless the site hid that cookie.
    pub fn outgoing(&mut self, url: &Url, from_client: Option<&str>) -> Outgoing {
        let mut changed = false;
        for (name, value) in pairs(from_client.unwrap_or_default()) {
            let known = self
                .store
                .matches(url)
                .into_iter()
                .find(|c| c.name() == name)
                .map(|c| (c.http_only().unwrap_or(false), c.value() == value));
            match known {
                Some((true, _)) | Some((false, true)) => {}
                Some((false, false)) | None => {
                    let raw = RawCookie::new(name.to_owned(), value.to_owned());
                    changed |= self.store.insert_raw(&raw, url).is_ok();
                }
            }
        }
        let header = self
            .store
            .get_request_values(url)
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; ");
        Outgoing {
            header: (!header.is_empty()).then_some(header),
            changed,
        }
    }

    /// Keeps a response's cookies and says which `Set-Cookie` lines the
    /// client gets: the response's own that scripts may read, and the ones
    /// kept here that the client's request did not carry.
    pub fn incoming(
        &mut self,
        url: &Url,
        set_cookies: &[String],
        from_client: Option<&str>,
    ) -> Incoming {
        let mut to_client = Vec::new();
        let mut changed = false;
        let mut set_now = Vec::new();
        for line in set_cookies {
            let Ok(raw) = RawCookie::parse(line.clone()) else {
                continue;
            };
            if self.store.insert_raw(&raw, url).is_ok() {
                changed = true;
            }
            set_now.push(raw.name().to_owned());
            if !raw.http_only().unwrap_or(false) {
                to_client.push(line.clone());
            }
        }
        let held: Vec<&str> = pairs(from_client.unwrap_or_default())
            .map(|(name, _)| name)
            .collect();
        for cookie in self.store.matches(url) {
            if cookie.http_only().unwrap_or(false)
                || held.contains(&cookie.name())
                || set_now.iter().any(|n| n == cookie.name())
            {
                continue;
            }
            to_client.push(RawCookie::clone(cookie).to_string());
        }
        Incoming { to_client, changed }
    }
}

fn pairs(header: &str) -> impl Iterator<Item = (&str, &str)> {
    header.split(';').filter_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        let name = name.trim();
        (!name.is_empty()).then_some((name, value.trim()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    fn set(jar: &mut Jar, at: &str, lines: &[&str]) -> Incoming {
        let lines: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        jar.incoming(&url(at), &lines, None)
    }

    #[test]
    fn a_login_cookie_stays_on_the_server_and_goes_out_again() {
        let mut jar = Jar::new();
        let got = set(
            &mut jar,
            "https://example.com/login",
            &["sid=abc; Path=/; HttpOnly; Secure"],
        );
        assert!(got.changed);
        assert!(got.to_client.is_empty());
        let out = jar.outgoing(&url("https://example.com/inbox"), None);
        assert_eq!(out.header.as_deref(), Some("sid=abc"));
    }

    #[test]
    fn a_cookie_scripts_may_read_reaches_the_client() {
        let mut jar = Jar::new();
        let got = set(&mut jar, "https://example.com/", &["csrf=tok; Path=/"]);
        assert_eq!(got.to_client, ["csrf=tok; Path=/"]);
    }

    #[test]
    fn another_machine_is_given_the_readable_cookies_it_lacks() {
        let mut jar = Jar::new();
        set(
            &mut jar,
            "https://example.com/",
            &["csrf=tok; Path=/", "sid=abc; Path=/; HttpOnly"],
        );
        let got = jar.incoming(&url("https://example.com/page"), &[], None);
        assert_eq!(got.to_client.len(), 1);
        assert!(got.to_client[0].starts_with("csrf=tok"));
        assert!(!got.changed);
    }

    #[test]
    fn a_client_that_holds_a_cookie_is_not_sent_it_again() {
        let mut jar = Jar::new();
        set(&mut jar, "https://example.com/", &["csrf=tok; Path=/"]);
        let got = jar.incoming(&url("https://example.com/page"), &[], Some("csrf=tok"));
        assert!(got.to_client.is_empty());
    }

    #[test]
    fn a_cookie_a_script_set_is_kept_and_sent() {
        let mut jar = Jar::new();
        let out = jar.outgoing(&url("https://example.com/"), Some("theme=dark"));
        assert!(out.changed);
        assert_eq!(out.header.as_deref(), Some("theme=dark"));
        let again = jar.outgoing(&url("https://example.com/"), None);
        assert_eq!(again.header.as_deref(), Some("theme=dark"));
    }

    #[test]
    fn a_script_changes_a_readable_cookie_but_not_a_hidden_one() {
        let mut jar = Jar::new();
        set(
            &mut jar,
            "https://example.com/",
            &["theme=light; Path=/", "sid=abc; Path=/; HttpOnly"],
        );
        let out = jar.outgoing(&url("https://example.com/"), Some("theme=dark; sid=forged"));
        let header = out.header.unwrap();
        assert!(header.contains("theme=dark"));
        assert!(header.contains("sid=abc"));
        assert!(!header.contains("forged"));
    }

    #[test]
    fn cookies_stay_with_their_site() {
        let mut jar = Jar::new();
        set(&mut jar, "https://example.com/", &["sid=abc; HttpOnly"]);
        let out = jar.outgoing(&url("https://other.test/"), None);
        assert_eq!(out.header, None);
    }

    #[test]
    fn a_secure_cookie_is_not_sent_in_the_clear() {
        let mut jar = Jar::new();
        set(&mut jar, "https://example.com/", &["sid=abc; Secure"]);
        let out = jar.outgoing(&url("http://example.com/"), None);
        assert_eq!(out.header, None);
    }

    #[test]
    fn the_jar_survives_being_saved() {
        let mut jar = Jar::new();
        set(
            &mut jar,
            "https://example.com/",
            &["sid=abc; HttpOnly", "keep=1; Max-Age=3600"],
        );
        let mut back = Jar::load(&jar.save()).unwrap();
        assert_eq!(back.len(), 2);
        let out = back.outgoing(&url("https://example.com/"), None);
        let header = out.header.unwrap();
        assert!(header.contains("sid=abc") && header.contains("keep=1"));
    }

    #[test]
    fn a_cookie_the_site_clears_is_gone() {
        let mut jar = Jar::new();
        set(&mut jar, "https://example.com/", &["sid=abc; HttpOnly"]);
        set(
            &mut jar,
            "https://example.com/",
            &["sid=; Max-Age=0; HttpOnly"],
        );
        let out = jar.outgoing(&url("https://example.com/"), None);
        assert_eq!(out.header, None);
    }
}
