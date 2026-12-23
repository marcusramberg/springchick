use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use cookie::{Cookie as RawCookie, SameSite};
use cookie_store::{Cookie, CookieDomain, CookieExpiration, CookieStore};
use url::Url;

pub const SENTINEL: &str = "__webxy_";

/// The longest a browser keeps a cookie.
const SCRIPTED: cookie::time::Duration = cookie::time::Duration::days(400);

const IDLE: Duration = Duration::from_secs(24 * 60 * 60);

pub const SESSION_END: Duration = Duration::from_secs(24 * 60 * 60);

static SUFFIXES: OnceLock<publicsuffix::List> = OnceLock::new();

fn suffixes() -> publicsuffix::List {
    SUFFIXES
        .get_or_init(|| {
            include_str!("../public_suffix_list.dat")
                .parse()
                .unwrap_or_default()
        })
        .clone()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Classes {
    pub strict: bool,
    pub lax: bool,
    pub none: bool,
}

impl Classes {
    pub const ALL: Self = Self {
        strict: true,
        lax: true,
        none: true,
    };
    pub const NOTHING: Self = Self {
        strict: false,
        lax: false,
        none: false,
    };

    fn any(self) -> bool {
        self.strict || self.lax || self.none
    }

    fn allows(self, class: Class) -> bool {
        match class {
            Class::Strict => self.strict,
            Class::Lax => self.lax,
            Class::None => self.none,
        }
    }

    fn set(&mut self, kind: &str) {
        match kind {
            "s" => self.strict = true,
            "l" => self.lax = true,
            "n" => self.none = true,
            _ => {}
        }
    }

    fn has(self, kind: &str) -> bool {
        match kind {
            "s" => self.strict,
            "l" => self.lax,
            "n" => self.none,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Strict,
    Lax,
    None,
}

/// libsoup, under WebKitGTK, takes a cookie with no `SameSite` as `Lax`
/// and refuses `SameSite=None` without `Secure`.
fn class(cookie: &RawCookie<'_>) -> Class {
    match cookie.same_site() {
        Some(SameSite::Strict) => Class::Strict,
        Some(SameSite::None) if cookie.secure().unwrap_or(false) => Class::None,
        _ => Class::Lax,
    }
}

#[derive(Debug, Clone, Default)]
pub struct Fetch {
    pub safe: bool,
    pub get: bool,
    pub mode: Option<String>,
    pub site: Option<String>,
    pub dest: Option<String>,
    /// `Upgrade-Insecure-Requests`, which an engine adds when it navigates.
    pub navigating: bool,
}

impl Fetch {
    fn first_contact(&self) -> Classes {
        if self.mode.as_deref() != Some("navigate") || self.dest.as_deref() != Some("document") {
            return Classes::NOTHING;
        }
        match self.site.as_deref() {
            Some("none" | "same-origin") => Classes::ALL,
            Some("same-site" | "cross-site") => Classes {
                strict: false,
                lax: self.safe,
                none: true,
            },
            _ => Classes::NOTHING,
        }
    }

    /// A plain `http` page, or an engine without `Sec-Fetch-*`.
    fn blind_navigation(&self) -> bool {
        self.get
            && self.navigating
            && self.mode.is_none()
            && self.site.is_none()
            && self.dest.is_none()
    }
}

type Key = (String, String, String);

#[derive(Debug, Default)]
struct Entry {
    host_only: bool,
    held: Option<String>,
    sent: Vec<Option<String>>,
    under: Option<String>,
}

impl Entry {
    fn give(&mut self, value: Option<String>) {
        if self.sent.last() != Some(&value) {
            self.sent.push(value);
        }
        if self.sent.len() > 4 {
            self.sent.remove(0);
        }
    }

    fn was_given(&mut self, value: &str) -> bool {
        let at = self.sent.iter().position(|s| s.as_deref() == Some(value));
        if let Some(at) = at {
            self.sent.drain(..=at);
        }
        at.is_some()
    }
}

struct View {
    epoch: String,
    cookies: HashMap<Key, Entry>,
    hosts: HashMap<String, Classes>,
    bounced: HashSet<String>,
    seen: Instant,
}

impl View {
    fn new(now: Instant) -> Self {
        Self {
            epoch: epoch(),
            cookies: HashMap::new(),
            hosts: HashMap::new(),
            bounced: HashSet::new(),
            seen: now,
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct Carry {
    plant: Vec<&'static str>,
    /// An engine keeps a response's cookies only if it sent the request with
    /// credentials.
    credentialed: bool,
    expire: Vec<String>,
}

pub struct Outgoing {
    pub header: Option<String>,
    pub changed: bool,
    pub bounce: Option<Vec<String>>,
    pub carry: Carry,
}

pub struct Incoming {
    pub to_client: Vec<String>,
    pub changed: bool,
}

pub struct Jar {
    store: CookieStore,
    windows: HashMap<String, View>,
    asked: Option<Instant>,
    ended: HashMap<Key, Ended>,
}

struct Ended {
    host_only: bool,
    value: String,
}

impl Default for Jar {
    fn default() -> Self {
        Self::new()
    }
}

struct Known {
    key: Key,
    host_only: bool,
    http_only: bool,
    value: String,
    class: Class,
}

impl Known {
    fn of(cookie: &Cookie<'static>) -> Self {
        Self {
            key: key(cookie),
            host_only: matches!(cookie.domain, CookieDomain::HostOnly(_)),
            http_only: cookie.http_only().unwrap_or(false),
            value: cookie.value().to_owned(),
            class: class(cookie),
        }
    }
}

fn key(cookie: &Cookie<'static>) -> Key {
    (
        String::from(&cookie.domain),
        String::from(&cookie.path),
        cookie.name().to_owned(),
    )
}

fn live<'a>(store: &'a CookieStore, key: &Key) -> Option<&'a Cookie<'static>> {
    store
        .get_any(&key.0, &key.1, &key.2)
        .filter(|c| !c.is_expired())
}

fn state(cookie: &Cookie<'static>) -> impl PartialEq {
    (
        cookie.value().to_owned(),
        cookie.expires.clone(),
        cookie.http_only(),
        cookie.secure(),
        cookie.same_site(),
    )
}

fn path_matches(cookie_path: &str, request_path: &str) -> bool {
    request_path == cookie_path
        || (request_path.starts_with(cookie_path)
            && (cookie_path.ends_with('/') || request_path[cookie_path.len()..].starts_with('/')))
}

fn domain_matches(domain: &str, host_only: bool, host: &str) -> bool {
    host == domain
        || (!host_only
            && host.ends_with(domain)
            && host[..host.len() - domain.len()].ends_with('.'))
}

/// The rule `cookie_store` sends `Secure` cookies by.
fn trusted(url: &Url) -> bool {
    url.scheme() == "https"
        || match url.host() {
            Some(url::Host::Domain(name)) => name == "localhost",
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        }
}

/// RFC 6265bis, 5.7, steps 8 and 9; `cookie_store` has no such rule.
fn guarded(store: &CookieStore, name: &str, domain: &str, path: &str) -> bool {
    store.iter_unexpired().any(|kept| {
        let theirs = String::from(&kept.domain);
        kept.secure() == Some(true)
            && kept.name() == name
            && (domain_matches(&theirs, false, domain) || domain_matches(domain, false, &theirs))
            && path_matches(&String::from(&kept.path), path)
    })
}

fn folder(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(at) => path[..at].to_owned(),
    }
}

fn shared_folder(a: &str, b: &str) -> String {
    let mut out = String::new();
    for (x, y) in a.split('/').zip(b.split('/')).skip(1) {
        if x != y {
            break;
        }
        out.push('/');
        out.push_str(x);
    }
    if out.is_empty() {
        out.push('/');
    }
    out
}

fn line(cookie: &Cookie<'static>) -> String {
    let mut raw: RawCookie<'static> = RawCookie::clone(cookie);
    raw.set_path(String::from(&cookie.path));
    raw.set_max_age(None);
    match cookie.expires {
        CookieExpiration::AtUtc(at) => raw.set_expires(at),
        CookieExpiration::SessionEnd => raw.unset_expires(),
    }
    raw.to_string()
}

fn gone(key: &Key, host_only: bool) -> String {
    let (domain, path, name) = key;
    let domain = if host_only {
        String::new()
    } else {
        format!("; Domain={domain}")
    };
    format!("{name}=; Path={path}{domain}; Max-Age=0")
}

fn sentinel(kind: &str, epoch: &str) -> String {
    let rest = match kind {
        "s" => "SameSite=Strict",
        "l" => "SameSite=Lax",
        _ => "SameSite=None; Secure",
    };
    format!("{SENTINEL}{kind}={epoch}; Path=/; HttpOnly; {rest}")
}

fn epoch() -> String {
    crate::secret::random::<8>()
        .map(|bytes| crate::secret::hex(&bytes))
        .unwrap_or_else(|_| "0".to_owned())
}

fn set_value(store: &mut CookieStore, key: &Key, value: &str, url: &Url) -> bool {
    let Some(old) = live(store, key).cloned() else {
        return false;
    };
    let mut raw: RawCookie<'static> = RawCookie::clone(&old);
    raw.set_value(value.to_owned());
    let Ok(new) = Cookie::try_from_raw_cookie(&raw, url) else {
        return false;
    };
    let mut new = new.into_owned();
    new.path = old.path.clone();
    new.domain = old.domain.clone();
    new.expires = old.expires.clone();
    store.insert(new, url).is_ok()
}

impl Jar {
    pub fn new() -> Self {
        Self {
            store: CookieStore::new_with_public_suffix(Some(suffixes())),
            windows: HashMap::new(),
            asked: None,
            ended: HashMap::new(),
        }
    }

    pub fn load(json: &[u8]) -> Result<Self, String> {
        let store = cookie_store::serde::json::load_all(json).map_err(|e| e.to_string())?;
        let list = suffixes();
        let wide: Vec<Key> = store
            .iter_any()
            .filter(|c| {
                matches!(c.domain, CookieDomain::Suffix(_)) && c.domain.is_public_suffix(&list)
            })
            .map(key)
            .collect();
        let mut store = store.with_suffix_list(list);
        for (domain, path, name) in &wide {
            store.remove(domain, path, name);
        }
        Ok(Self {
            store,
            windows: HashMap::new(),
            asked: None,
            ended: HashMap::new(),
        })
    }

    pub fn asked(&self) -> bool {
        self.asked.is_some()
    }

    pub fn end_session(&mut self) -> bool {
        let over: Vec<(Key, Ended)> = self
            .store
            .iter_any()
            .filter(|c| c.expires == CookieExpiration::SessionEnd)
            .map(|c| {
                let ended = Ended {
                    host_only: matches!(c.domain, CookieDomain::HostOnly(_)),
                    value: c.value().to_owned(),
                };
                (key(c), ended)
            })
            .collect();
        for ((domain, path, name), _) in &over {
            self.store.remove(domain, path, name);
        }
        let any = !over.is_empty();
        self.ended.extend(over);
        any
    }

    pub fn end_if_silent(&mut self, now: Instant) -> bool {
        let silent = |last| now.saturating_duration_since(last) >= SESSION_END;
        self.asked.is_some_and(silent) && self.end_session()
    }

    pub fn prune(&mut self) {
        let old: Vec<Key> = self
            .store
            .iter_any()
            .filter(|c| c.is_expired())
            .map(key)
            .collect();
        for (domain, path, name) in &old {
            self.store.remove(domain, path, name);
        }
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

    fn view<'a>(
        windows: &'a mut HashMap<String, View>,
        window: &str,
        now: Instant,
    ) -> &'a mut View {
        if !windows.contains_key(window) {
            windows.retain(|_, v| now.saturating_duration_since(v.seen) < IDLE);
        }
        let view = windows
            .entry(window.to_owned())
            .or_insert_with(|| View::new(now));
        view.seen = now;
        view
    }

    pub fn outgoing(
        &mut self,
        window: &str,
        url: &Url,
        from_client: Option<&str>,
        fetch: &Fetch,
        now: Instant,
    ) -> Outgoing {
        let mut changed = self.end_if_silent(now);
        self.asked = Some(now);
        let Self {
            store,
            windows,
            ended,
            ..
        } = self;
        let view = Self::view(windows, window, now);
        let host = url.host_str().unwrap_or_default().to_owned();
        let path = url.path();

        let mut present = Classes::NOTHING;
        let mut in_sync = false;
        let mut theirs = Vec::new();
        for (name, value) in pairs(from_client.unwrap_or_default()) {
            match name.strip_prefix(SENTINEL) {
                Some(kind) => {
                    present.set(kind);
                    if value == view.epoch {
                        in_sync = true;
                        view.hosts.entry(host.clone()).or_default().set(kind);
                    }
                }
                None => theirs.push((name, value)),
            }
        }
        let mut confirmed = view.hosts.get(&host).copied().unwrap_or_default();
        let whole_window = fetch.first_contact() == Classes::ALL || fetch.blind_navigation();
        if !present.any() && confirmed.any() && whole_window {
            *view = View::new(now);
            confirmed = Classes::NOTHING;
        }
        let plant: Vec<&'static str> = ["s", "l", "n"]
            .into_iter()
            .filter(|kind| !confirmed.has(kind) && (*kind != "n" || url.scheme() == "https"))
            .collect();
        let classes = if present.any() {
            present
        } else if confirmed.any() {
            Classes::NOTHING
        } else {
            if fetch.blind_navigation() && view.bounced.insert(host.clone()) {
                let lines = plant.iter().map(|k| sentinel(k, &view.epoch)).collect();
                return Outgoing {
                    header: None,
                    changed,
                    bounce: Some(lines),
                    carry: Carry::default(),
                };
            }
            fetch.first_contact()
        };

        let mut known: Vec<Known> = store.matches(url).into_iter().map(Known::of).collect();
        known.sort_by_key(|k| std::cmp::Reverse(k.key.1.len()));
        let hidden = |name: &str| known.iter().any(|k| k.http_only && k.key.2 == name);
        let mut used = vec![false; known.len()];
        let mut touched: HashSet<Key> = HashSet::new();
        let mut expire = Vec::new();
        let mut out: Vec<(String, String)> = Vec::new();

        for (name, value) in theirs {
            if let Some(k) = known.iter().find(|k| k.http_only && k.key.2 == name) {
                if let Some(entry) = view.cookies.remove(&k.key) {
                    expire.push(gone(&k.key, entry.host_only));
                }
                continue;
            }
            let at = (0..known.len()).find(|&i| !used[i] && known[i].key.2 == name);
            if let Some(i) = at {
                used[i] = true;
                let k = &known[i];
                touched.insert(k.key.clone());
                let entry = view.cookies.entry(k.key.clone()).or_default();
                entry.host_only = k.host_only;
                if let Some(under) = &mut entry.under {
                    if !path_matches(under, path) {
                        *under = shared_folder(under, path);
                    }
                }
                let knows = entry.held.is_some() || !entry.sent.is_empty();
                let was_held = entry.held.as_deref() == Some(value);
                let was_sent = entry.was_given(value);
                entry.held = Some(value.to_owned());
                if value == k.value {
                    out.push((name.to_owned(), value.to_owned()));
                } else if in_sync && knows && !was_held && !was_sent {
                    if set_value(store, &k.key, value, url) {
                        changed = true;
                        entry.sent.clear();
                        out.push((name.to_owned(), value.to_owned()));
                    }
                } else {
                    out.push((name.to_owned(), k.value.clone()));
                }
                continue;
            }
            let left = ended.iter().find(|(key, was)| {
                !in_sync
                    && (present.any() || was.value == value)
                    && key.2 == name
                    && !touched.contains(*key)
                    && domain_matches(&key.0, was.host_only, &host)
                    && path_matches(&key.1, path)
            });
            if let Some((key, was)) = left {
                view.cookies.entry(key.clone()).or_insert_with(|| Entry {
                    host_only: was.host_only,
                    held: Some(value.to_owned()),
                    ..Entry::default()
                });
            }
            let lost = view
                .cookies
                .iter()
                .find(|(key, entry)| {
                    key.2 == name
                        && !touched.contains(*key)
                        && domain_matches(&key.0, entry.host_only, &host)
                        && path_matches(&key.1, path)
                        && live(store, key).is_none()
                })
                .map(|(key, _)| key.clone());
            if let Some(key) = lost {
                let entry = view.cookies.get_mut(&key).expect("just found");
                let was_sent = entry.was_given(value);
                if entry.held.as_deref() == Some(value) || was_sent || !in_sync {
                    expire.push(gone(&key, entry.host_only));
                    entry.held = Some(value.to_owned());
                    entry.give(None);
                    touched.insert(key);
                    continue;
                }
                view.cookies.remove(&key);
            }
            if !trusted(url) && guarded(store, name, &host, "/") {
                continue;
            }
            let raw = RawCookie::build((name.to_owned(), value.to_owned()))
                .path("/")
                .max_age(SCRIPTED)
                .build();
            if store.insert_raw(&raw, url).is_ok() {
                changed = true;
                let key = (host.clone(), "/".to_owned(), name.to_owned());
                touched.insert(key.clone());
                view.cookies.insert(
                    key,
                    Entry {
                        host_only: true,
                        held: Some(value.to_owned()),
                        sent: Vec::new(),
                        under: Some(folder(path)),
                    },
                );
                out.push((name.to_owned(), value.to_owned()));
            }
        }

        for (i, k) in known.iter().enumerate() {
            if used[i] {
                continue;
            }
            if k.http_only {
                if classes.allows(k.class) {
                    out.push((k.key.2.clone(), k.value.clone()));
                }
                continue;
            }
            if hidden(&k.key.2) {
                continue;
            }
            match view.cookies.get(&k.key) {
                Some(entry) if entry.held.is_some() => {
                    let would = match &entry.under {
                        Some(under) => present.strict && path_matches(under, path),
                        None => present.allows(k.class),
                    };
                    if in_sync && entry.sent.is_empty() && would {
                        store.remove(&k.key.0, &k.key.1, &k.key.2);
                        view.cookies.remove(&k.key);
                        changed = true;
                    }
                }
                _ => {
                    if classes.allows(k.class) {
                        out.push((k.key.2.clone(), k.value.clone()));
                    }
                }
            }
        }

        if in_sync && present.strict {
            view.cookies.retain(|key, entry| {
                touched.contains(key)
                    || live(store, key).is_some()
                    || !(domain_matches(&key.0, entry.host_only, &host)
                        && path_matches(&key.1, path))
            });
        }

        let header = out
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; ");
        Outgoing {
            header: (!header.is_empty()).then_some(header),
            changed,
            bounce: None,
            carry: Carry {
                plant,
                credentialed: classes.any(),
                expire,
            },
        }
    }

    pub fn incoming(
        &mut self,
        window: &str,
        url: &Url,
        set_cookies: &[String],
        carry: &Carry,
        now: Instant,
    ) -> Incoming {
        self.asked = Some(now);
        let Self { store, windows, .. } = self;
        let view = Self::view(windows, window, now);
        let mut to_client = Vec::new();
        let mut changed = false;
        let mut set_now: HashSet<Key> = HashSet::new();
        for text in set_cookies {
            let Ok(raw) = RawCookie::parse(text.clone()) else {
                continue;
            };
            if raw.name().starts_with(SENTINEL) {
                continue;
            }
            let Ok(cookie) = Cookie::try_from_raw_cookie(&raw, url) else {
                continue;
            };
            let cookie = cookie.into_owned();
            let key = key(&cookie);
            let secure = raw.secure().unwrap_or(false);
            if !trusted(url) && (secure || guarded(store, &key.2, &key.0, &key.1)) {
                continue;
            }
            let ends = cookie.is_expired();
            let host_only = matches!(cookie.domain, CookieDomain::HostOnly(_));
            let before = live(store, &key).map(state);
            match store.insert(cookie, url) {
                Ok(_) => {}
                Err(cookie_store::CookieError::Expired) => {}
                Err(_) => continue,
            }
            changed |= before != live(store, &key).map(state);
            set_now.insert(key.clone());
            if raw.http_only().unwrap_or(false) {
                if let Some(entry) = view.cookies.remove(&key) {
                    to_client.push(gone(&key, entry.host_only));
                }
                continue;
            }
            to_client.push(text.clone());
            let entry = view.cookies.entry(key).or_default();
            entry.host_only = host_only;
            entry.under = None;
            entry.give((!ends).then(|| raw.value().to_owned()));
        }
        for text in &carry.expire {
            if !set_now
                .iter()
                .any(|key| text.starts_with(&format!("{}=;", key.2)))
            {
                to_client.push(text.clone());
            }
        }
        if carry.credentialed {
            for cookie in store.matches(url) {
                let key = key(cookie);
                if cookie.http_only().unwrap_or(false) || set_now.contains(&key) {
                    continue;
                }
                let entry = view.cookies.entry(key).or_default();
                if entry.held.as_deref() == Some(cookie.value()) {
                    continue;
                }
                entry.host_only = matches!(cookie.domain, CookieDomain::HostOnly(_));
                entry.give(Some(cookie.value().to_owned()));
                to_client.push(line(cookie));
            }
        }
        for kind in &carry.plant {
            to_client.push(sentinel(kind, &view.epoch));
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
mod tests;
