use super::*;

fn url(s: &str) -> Url {
    Url::parse(s).unwrap()
}

/// The address typed into a window: a navigation from nowhere.
fn typed() -> Fetch {
    navigation("none", true)
}

fn navigation(site: &str, get: bool) -> Fetch {
    Fetch {
        safe: get,
        get,
        mode: Some("navigate".to_owned()),
        site: Some(site.to_owned()),
        dest: Some("document".to_owned()),
        navigating: true,
    }
}

/// A page's script fetching.
fn script(site: &str) -> Fetch {
    Fetch {
        safe: true,
        get: true,
        mode: Some("cors".to_owned()),
        site: Some(site.to_owned()),
        dest: Some("empty".to_owned()),
        navigating: false,
    }
}

/// A window's engine, as much of one as these tests need: it keeps what it
/// is given by name and sends it all back, except that of the proxy's own
/// cookies it sends the kinds it is told to.
#[derive(Default)]
struct Engine {
    cookies: Vec<(String, String)>,
}

impl Engine {
    fn take(&mut self, lines: &[String]) {
        for text in lines {
            let raw = RawCookie::parse(text.clone()).unwrap();
            self.cookies.retain(|(name, _)| name != raw.name());
            if raw.max_age() != Some(cookie::time::Duration::ZERO) {
                self.cookies
                    .push((raw.name().to_owned(), raw.value().to_owned()));
            }
        }
    }

    fn script_sets(&mut self, name: &str, value: Option<&str>) {
        self.cookies.retain(|(n, _)| n != name);
        if let Some(value) = value {
            self.cookies.push((name.to_owned(), value.to_owned()));
        }
    }

    fn header(&self, kinds: &str) -> Option<String> {
        let parts: Vec<String> = self
            .cookies
            .iter()
            .filter(|(name, _)| match name.strip_prefix(SENTINEL) {
                Some(kind) => kinds.contains(kind),
                None => !kinds.is_empty(),
            })
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        (!parts.is_empty()).then(|| parts.join("; "))
    }
}

struct Round {
    upstream: Option<String>,
    to_client: Vec<String>,
    changed: bool,
}

/// One request and its response: what went on to the site, and what the
/// window was given. `kinds` is which of the proxy's cookies the engine
/// sends: "sln" on its own site, "ln" arriving by a link, "n" from inside
/// another site's page, "" without credentials.
fn round(
    jar: &mut Jar,
    engine: &mut Engine,
    window: &str,
    at: &str,
    fetch: &Fetch,
    kinds: &str,
    response: &[&str],
) -> Round {
    let now = Instant::now();
    let at = url(at);
    let out = jar.outgoing(window, &at, engine.header(kinds).as_deref(), fetch, now);
    assert!(out.bounce.is_none());
    let lines: Vec<String> = response.iter().map(|l| l.to_string()).collect();
    let got = jar.incoming(window, &at, &lines, &out.carry, now);
    engine.take(&got.to_client);
    Round {
        upstream: out.header,
        to_client: got.to_client,
        changed: out.changed || got.changed,
    }
}

/// A page of the site itself, asked from that site.
fn page(jar: &mut Jar, engine: &mut Engine, window: &str, at: &str, response: &[&str]) -> Round {
    round(
        jar,
        engine,
        window,
        at,
        &script("same-origin"),
        "sln",
        response,
    )
}

fn theirs(lines: &[String]) -> Vec<&str> {
    lines
        .iter()
        .map(String::as_str)
        .filter(|l| !l.starts_with(SENTINEL))
        .collect()
}

const SITE: &str = "https://example.com/";

#[test]
fn a_login_cookie_stays_on_the_server_and_goes_out_again() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    let got = round(
        &mut jar,
        &mut engine,
        "w",
        "https://example.com/login",
        &typed(),
        "sln",
        &["sid=abc; Path=/; HttpOnly; Secure"],
    );
    assert!(got.changed);
    assert!(theirs(&got.to_client).is_empty());
    let next = page(&mut jar, &mut engine, "w", "https://example.com/inbox", &[]);
    assert_eq!(next.upstream.as_deref(), Some("sid=abc"));
    assert!(!next.changed);
}

#[test]
fn another_windows_first_page_is_logged_in_and_given_what_scripts_may_read() {
    let (mut jar, mut one, mut two) = (Jar::new(), Engine::default(), Engine::default());
    page(
        &mut jar,
        &mut one,
        "w1",
        SITE,
        &["csrf=tok; Path=/", "sid=abc; Path=/; HttpOnly"],
    );
    let got = round(&mut jar, &mut two, "w2", SITE, &typed(), "sln", &[]);
    let sent = got.upstream.unwrap();
    assert!(
        sent.contains("sid=abc") && sent.contains("csrf=tok"),
        "{sent}"
    );
    assert_eq!(theirs(&got.to_client), ["csrf=tok; Path=/"]);
    // Once its engine sends it, it is not given again.
    let again = page(&mut jar, &mut two, "w2", SITE, &[]);
    assert!(theirs(&again.to_client).is_empty());
    assert!(!again.changed);
}

#[test]
fn a_request_the_engine_sent_without_credentials_carries_no_cookies() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    page(
        &mut jar,
        &mut engine,
        "w",
        "https://bank.example/",
        &[
            "sid=abc; Path=/; HttpOnly; SameSite=None; Secure",
            "seen=1; Path=/",
        ],
    );
    page(&mut jar, &mut engine, "w", "https://bank.example/", &[]);
    // fetch(url, {credentials: "omit"}) from another site's page, to an API
    // that answers Access-Control-Allow-Origin: *.
    let api = "https://bank.example/api/me";
    let got = round(
        &mut jar,
        &mut engine,
        "w",
        api,
        &script("cross-site"),
        "",
        &[],
    );
    assert_eq!(got.upstream, None);
    assert!(got.to_client.is_empty());
    assert!(!got.changed);
    // The same from a window that has never been to the bank.
    let mut fresh = Engine::default();
    let got = round(
        &mut jar,
        &mut fresh,
        "w2",
        api,
        &script("cross-site"),
        "",
        &[],
    );
    assert_eq!(got.upstream, None);
    assert!(theirs(&got.to_client).is_empty());
    // Nor does a frame in another site's page get any.
    let mut frame = navigation("cross-site", true);
    frame.dest = Some("iframe".to_owned());
    let got = round(&mut jar, &mut fresh, "w3", api, &frame, "", &[]);
    assert_eq!(got.upstream, None);
    assert_eq!(jar.len(), 2);
}

fn four_kinds(jar: &mut Jar, engine: &mut Engine, window: &str) {
    page(
        jar,
        engine,
        window,
        SITE,
        &[
            "a=1; Path=/; HttpOnly; Secure; SameSite=Strict",
            "b=2; Path=/; HttpOnly; Secure; SameSite=Lax",
            "c=3; Path=/; HttpOnly; Secure; SameSite=None",
            "d=4; Path=/; HttpOnly; Secure",
        ],
    );
    page(jar, engine, window, SITE, &[]);
}

fn names(header: Option<String>) -> String {
    let header = header.unwrap_or_default();
    let mut names: Vec<&str> = header
        .split("; ")
        .filter_map(|p| p.split_once('=').map(|(n, _)| n))
        .collect();
    names.sort();
    names.join("")
}

#[test]
fn a_request_carries_the_kinds_of_cookie_the_engine_sent_its_own_of() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    four_kinds(&mut jar, &mut engine, "w");
    let mut ask = |fetch: &Fetch, kinds: &str| {
        names(round(&mut jar, &mut engine, "w", SITE, fetch, kinds, &[]).upstream)
    };
    // On its own site: all of them.
    assert_eq!(ask(&script("same-origin"), "sln"), "abcd");
    // Arriving by a link from another site: not the strict one.
    assert_eq!(ask(&navigation("cross-site", true), "ln"), "bcd");
    // From inside another site's page (an image, a form posted, a fetch
    // with credentials): only SameSite=None. A cookie with no SameSite is
    // Lax, as it is to the engine.
    assert_eq!(ask(&script("cross-site"), "n"), "c");
    assert_eq!(ask(&navigation("cross-site", false), "n"), "c");
    assert_eq!(ask(&script("cross-site"), ""), "");
}

#[test]
fn a_windows_first_request_to_a_host_is_judged_by_what_the_engine_says_of_it() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    four_kinds(&mut jar, &mut engine, "w");
    let mut window = 0;
    let mut first = |fetch: &Fetch| {
        window += 1;
        let name = format!("fresh-{window}");
        names(
            round(
                &mut jar,
                &mut Engine::default(),
                &name,
                SITE,
                fetch,
                "",
                &[],
            )
            .upstream,
        )
    };
    assert_eq!(first(&typed()), "abcd");
    assert_eq!(first(&navigation("same-origin", false)), "abcd");
    assert_eq!(first(&navigation("cross-site", true)), "bcd");
    assert_eq!(first(&navigation("same-site", true)), "bcd");
    assert_eq!(first(&navigation("cross-site", false)), "c");
    assert_eq!(first(&script("same-origin")), "");
    assert_eq!(first(&script("cross-site")), "");
    assert_eq!(first(&Fetch::default()), "");
}

#[test]
fn the_proxys_own_cookies_are_planted_until_sent_back_and_go_no_further() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    let first = round(&mut jar, &mut engine, "w", SITE, &typed(), "sln", &[]);
    assert_eq!(first.to_client.len(), 3);
    assert!(first.to_client.iter().all(|l| l.starts_with(SENTINEL)
        && l.contains("; Path=/")
        && l.contains("; HttpOnly")
        && !l.contains("Domain")));
    assert!(first.to_client[0].contains("SameSite=Strict"));
    assert!(first.to_client[1].contains("SameSite=Lax"));
    assert!(first.to_client[2].ends_with("SameSite=None; Secure"));
    assert!(!first.changed);

    // Sent back, they are not planted again and not sent on.
    engine.script_sets("theme", Some("dark"));
    let second = page(&mut jar, &mut engine, "w", SITE, &[]);
    assert_eq!(second.upstream.as_deref(), Some("theme=dark"));
    assert!(second.to_client.is_empty());
    assert_eq!(jar.len(), 1);

    // A site cannot plant them, in the jar or in the window.
    let evil = page(
        &mut jar,
        &mut engine,
        "w",
        SITE,
        &["__webxy_s=1; Path=/", "__webxy_x=1"],
    );
    assert!(evil.to_client.is_empty());
    assert_eq!(jar.len(), 1);

    // In the clear there is no SameSite=None; Secure to plant.
    let plain = round(
        &mut jar,
        &mut Engine::default(),
        "w",
        "http://plain.example/",
        &typed(),
        "",
        &[],
    );
    assert_eq!(plain.to_client.len(), 2);
}

#[test]
fn a_navigation_that_says_nothing_of_itself_is_sent_round_once() {
    let mut jar = Jar::new();
    let now = Instant::now();
    let at = url("http://plain.example/page");
    let blind = Fetch {
        safe: true,
        get: true,
        navigating: true,
        ..Fetch::default()
    };
    let first = jar.outgoing("w", &at, None, &blind, now);
    let lines = first.bounce.unwrap();
    assert_eq!(lines.len(), 2);
    assert_eq!(first.header, None);
    // An engine that does not keep them is not sent round for ever.
    assert!(jar.outgoing("w", &at, None, &blind, now).bounce.is_none());
    // A script's request is never sent round.
    let mut quiet = blind.clone();
    quiet.navigating = false;
    assert!(jar.outgoing("w2", &at, None, &quiet, now).bounce.is_none());
    // Nor one that does say what it is.
    assert!(jar
        .outgoing("w3", &at, None, &typed(), now)
        .bounce
        .is_none());
}

#[test]
fn no_site_sets_a_cookie_for_a_whole_public_suffix() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    let got = page(
        &mut jar,
        &mut engine,
        "w",
        "https://evil.com/",
        &[
            "session=x; Domain=com; Path=/",
            "hidden=x; Domain=com; Path=/; HttpOnly",
        ],
    );
    assert!(theirs(&got.to_client).is_empty());
    assert!(!got.changed);
    page(
        &mut jar,
        &mut engine,
        "w",
        "https://evil.co.uk/",
        &["session=x; Domain=co.uk; Path=/"],
    );
    assert_eq!(jar.len(), 0);
    let bank = round(
        &mut jar,
        &mut engine,
        "w",
        "https://bank.com/",
        &typed(),
        "",
        &[],
    );
    assert_eq!(bank.upstream, None);
    // A site's own domain is not a public suffix.
    page(
        &mut jar,
        &mut engine,
        "w",
        "https://www.example.com/",
        &["wide=1; Domain=example.com; Path=/; HttpOnly"],
    );
    let other = round(
        &mut jar,
        &mut engine,
        "w",
        "https://app.example.com/",
        &typed(),
        "",
        &[],
    );
    assert_eq!(other.upstream.as_deref(), Some("wide=1"));
}

#[test]
fn a_saved_cookie_for_a_whole_public_suffix_is_dropped_on_load() {
    // As an earlier version, with no list, kept it.
    let mut old = CookieStore::new();
    let evil = url("https://evil.com/");
    old.parse("session=x; Domain=com; Path=/; HttpOnly", &evil)
        .unwrap();
    old.parse("mine=1; Path=/; HttpOnly", &evil).unwrap();
    let mut saved = Vec::new();
    cookie_store::serde::json::save_incl_expired_and_nonpersistent(&old, &mut saved).unwrap();

    let mut jar = Jar::load(&saved).unwrap();
    assert_eq!(jar.len(), 1);
    let bank = jar.outgoing(
        "w",
        &url("https://bank.com/"),
        None,
        &typed(),
        Instant::now(),
    );
    assert_eq!(bank.header, None);
    let own = jar.outgoing("w", &evil, None, &typed(), Instant::now());
    assert_eq!(own.header.as_deref(), Some("mine=1"));
    // And the loaded jar refuses new ones too.
    let line = ["again=x; Domain=com".to_owned()];
    let got = jar.incoming("w", &evil, &line, &Carry::default(), Instant::now());
    assert!(!got.changed);
    assert!(Jar::load(b"{ not a jar").is_err());
}

#[test]
fn a_cookie_a_script_deletes_is_gone() {
    let (mut jar, mut one, mut two) = (Jar::new(), Engine::default(), Engine::default());
    page(&mut jar, &mut one, "w1", SITE, &["theme=light; Path=/"]);
    let held = page(&mut jar, &mut one, "w1", SITE, &[]);
    assert_eq!(held.upstream.as_deref(), Some("theme=light"));

    one.script_sets("theme", None);
    let after = page(&mut jar, &mut one, "w1", SITE, &[]);
    assert_eq!(after.upstream, None);
    assert!(after.changed);
    assert!(after.to_client.is_empty(), "{:?}", after.to_client);
    assert_eq!(jar.len(), 0);

    let other = round(&mut jar, &mut two, "w2", SITE, &typed(), "sln", &[]);
    assert_eq!(other.upstream, None);
    assert!(theirs(&other.to_client).is_empty());
}

#[test]
fn a_cookie_is_not_taken_for_deleted_where_the_engine_would_not_send_it() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    page(
        &mut jar,
        &mut engine,
        "w",
        SITE,
        &["pref=1; Path=/; SameSite=Strict"],
    );
    page(&mut jar, &mut engine, "w", SITE, &[]);
    // Arriving from another site the engine keeps a strict cookie back.
    let pref = engine
        .cookies
        .iter()
        .position(|(n, _)| n == "pref")
        .unwrap();
    let kept = engine.cookies.remove(pref);
    let got = round(
        &mut jar,
        &mut engine,
        "w",
        SITE,
        &navigation("cross-site", true),
        "ln",
        &[],
    );
    assert_eq!(got.upstream, None);
    assert!(!got.changed);
    // Nor on a request without credentials.
    let got = round(
        &mut jar,
        &mut engine,
        "w",
        SITE,
        &script("cross-site"),
        "",
        &[],
    );
    assert!(!got.changed);
    assert_eq!(jar.len(), 1);
    engine.cookies.push(kept);
    let back = page(&mut jar, &mut engine, "w", SITE, &[]);
    assert_eq!(back.upstream.as_deref(), Some("pref=1"));
}

#[test]
fn a_script_change_on_a_deeper_path_changes_the_one_cookie_and_keeps_the_rest_of_it() {
    let (mut jar, mut one, mut two) = (Jar::new(), Engine::default(), Engine::default());
    let www = "https://www.example.com/";
    page(
        &mut jar,
        &mut one,
        "w1",
        www,
        &["theme=light; Domain=example.com; Path=/; Secure; Max-Age=3600"],
    );
    page(&mut jar, &mut one, "w1", www, &[]);

    one.script_sets("theme", Some("dark"));
    let deep = "https://www.example.com/deep/down/page";
    let got = page(&mut jar, &mut one, "w1", deep, &[]);
    assert_eq!(got.upstream.as_deref(), Some("theme=dark"));
    assert!(got.changed);
    assert!(got.to_client.is_empty(), "{:?}", got.to_client);
    assert_eq!(jar.len(), 1);
    let root = page(&mut jar, &mut one, "w1", www, &[]);
    assert_eq!(root.upstream.as_deref(), Some("theme=dark"));
    assert!(!root.changed);

    // Still the whole domain's, still secure, still ending when it did.
    let app = "https://app.example.com/";
    let other = round(&mut jar, &mut two, "w2", app, &typed(), "sln", &[]);
    assert_eq!(other.upstream.as_deref(), Some("theme=dark"));
    let given = theirs(&other.to_client);
    assert_eq!(given.len(), 1);
    let given = RawCookie::parse(given[0].to_owned()).unwrap();
    assert_eq!(given.name_value(), ("theme", "dark"));
    assert_eq!(given.domain(), Some("example.com"));
    assert_eq!(given.path(), Some("/"));
    assert_eq!(given.secure(), Some(true));
    let left = given.expires_datetime().unwrap() - cookie::time::OffsetDateTime::now_utc();
    assert!(left.whole_minutes() >= 58 && left.whole_minutes() <= 60);
    let clear = round(
        &mut jar,
        &mut two,
        "w2",
        "http://www.example.com/",
        &typed(),
        "",
        &[],
    );
    assert_eq!(clear.upstream, None);
}

#[test]
fn a_window_with_an_old_value_does_not_roll_back_a_new_one() {
    let (mut jar, mut one, mut two) = (Jar::new(), Engine::default(), Engine::default());
    page(&mut jar, &mut one, "w1", SITE, &["tok=1; Path=/"]);
    page(&mut jar, &mut two, "w2", SITE, &[]);
    page(&mut jar, &mut two, "w2", SITE, &[]);
    // The site gives the first window a new token.
    page(&mut jar, &mut one, "w1", SITE, &["tok=2; Path=/"]);

    let got = page(&mut jar, &mut two, "w2", SITE, &[]);
    assert_eq!(got.upstream.as_deref(), Some("tok=2"));
    assert!(!got.changed);
    assert_eq!(got.to_client, ["tok=2; Path=/"]);
    let next = page(&mut jar, &mut two, "w2", SITE, &[]);
    assert_eq!(next.upstream.as_deref(), Some("tok=2"));
    assert!(next.to_client.is_empty());
    let first = page(&mut jar, &mut one, "w1", SITE, &[]);
    assert_eq!(first.upstream.as_deref(), Some("tok=2"));
}

#[test]
fn a_window_does_not_bring_back_a_cookie_the_site_ended() {
    let (mut jar, mut one, mut two) = (Jar::new(), Engine::default(), Engine::default());
    page(
        &mut jar,
        &mut one,
        "w1",
        SITE,
        &["tok=1; Path=/; Max-Age=600"],
    );
    page(&mut jar, &mut two, "w2", SITE, &[]);
    page(&mut jar, &mut two, "w2", SITE, &[]);
    let ended = page(&mut jar, &mut one, "w1", SITE, &["tok=; Path=/; Max-Age=0"]);
    assert!(ended.changed);
    assert_eq!(jar.len(), 0);

    let got = page(&mut jar, &mut two, "w2", SITE, &[]);
    assert_eq!(got.upstream, None);
    assert!(!got.changed);
    assert_eq!(got.to_client, ["tok=; Path=/; Max-Age=0"]);
    assert_eq!(jar.len(), 0);
    assert_eq!(two.header("sln").unwrap().matches("tok").count(), 0);
    let next = page(&mut jar, &mut two, "w2", SITE, &[]);
    assert_eq!(next.upstream, None);
    assert!(next.to_client.is_empty());

    // A script that sets it anew afterwards is making a new cookie.
    two.script_sets("tok", Some("1"));
    let anew = page(&mut jar, &mut two, "w2", SITE, &[]);
    assert_eq!(anew.upstream.as_deref(), Some("tok=1"));
    assert!(anew.changed);
}

#[test]
fn a_cookie_a_script_makes_is_kept_sent_and_given_to_other_windows() {
    let (mut jar, mut one, mut two) = (Jar::new(), Engine::default(), Engine::default());
    page(&mut jar, &mut one, "w1", SITE, &[]);
    one.script_sets("theme", Some("dark"));
    let got = page(&mut jar, &mut one, "w1", "https://example.com/a/b", &[]);
    assert_eq!(got.upstream.as_deref(), Some("theme=dark"));
    assert!(got.changed);
    assert!(got.to_client.is_empty());
    // Where the script put it is not known, so its absence elsewhere says
    // nothing.
    one.script_sets("theme", None);
    let up = page(&mut jar, &mut one, "w1", SITE, &[]);
    assert!(!up.changed);
    assert_eq!(jar.len(), 1);
    // Under where it was seen, it does.
    let other = round(&mut jar, &mut two, "w2", SITE, &typed(), "sln", &[]);
    assert_eq!(other.upstream.as_deref(), Some("theme=dark"));
    // The end the script gave it is not known either: it is kept as long
    // as any cookie may be, and does not end with the browser session.
    let given = theirs(&other.to_client);
    assert!(given[0].starts_with("theme=dark; Path=/; Expires="));
    assert_eq!(given.len(), 1);
    assert!(!jar.end_session());
    assert_eq!(jar.len(), 1);
    let gone = page(&mut jar, &mut one, "w1", "https://example.com/a/c", &[]);
    assert!(gone.changed);
    assert_eq!(jar.len(), 0);
}

#[test]
fn nothing_a_client_sends_changes_or_stands_in_for_a_hidden_cookie() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    page(
        &mut jar,
        &mut engine,
        "w",
        SITE,
        &["theme=light; Path=/", "sid=abc; Path=/; HttpOnly"],
    );
    page(&mut jar, &mut engine, "w", SITE, &[]);
    engine.script_sets("theme", Some("dark"));
    engine.script_sets("sid", Some("forged"));
    let got = page(
        &mut jar,
        &mut engine,
        "w",
        "https://example.com/deep/er",
        &[],
    );
    let sent = got.upstream.unwrap();
    assert!(
        sent.contains("theme=dark") && sent.contains("sid=abc"),
        "{sent}"
    );
    assert!(!sent.contains("forged"));
    assert_eq!(sent.matches("sid=").count(), 1);
    assert_eq!(jar.len(), 2);

    // A cookie the site hides from now on is taken from the window.
    let hid = page(
        &mut jar,
        &mut engine,
        "w",
        SITE,
        &["theme=dark; Path=/; HttpOnly"],
    );
    assert_eq!(hid.to_client, ["theme=; Path=/; Max-Age=0"]);
    engine.script_sets("theme", Some("mine"));
    let after = page(&mut jar, &mut engine, "w", SITE, &[]);
    assert!(after.upstream.unwrap().contains("theme=dark"));
    assert!(!after.changed);
}

#[test]
fn a_cookie_the_engine_did_not_keep_is_not_taken_for_a_scripts_change() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    page(&mut jar, &mut engine, "w", SITE, &["csrf=old; Path=/"]);
    page(&mut jar, &mut engine, "w", SITE, &[]);
    // Another site's page fetches without credentials; the site answers
    // with a new token, which the engine drops with the rest.
    let now = Instant::now();
    let out = jar.outgoing("w", &url(SITE), None, &script("cross-site"), now);
    let line = ["csrf=new; Path=/".to_owned()];
    jar.incoming("w", &url(SITE), &line, &out.carry, now);

    let got = page(&mut jar, &mut engine, "w", SITE, &[]);
    assert_eq!(got.upstream.as_deref(), Some("csrf=new"));
    assert!(!got.changed);
    assert_eq!(got.to_client, ["csrf=new; Path=/"]);
    // Had it been deleted in the same way, the same.
    let out = jar.outgoing("w", &url(SITE), None, &script("cross-site"), now);
    let line = ["csrf=; Path=/; Max-Age=0".to_owned()];
    jar.incoming("w", &url(SITE), &line, &out.carry, now);
    let got = page(&mut jar, &mut engine, "w", SITE, &[]);
    assert_eq!(got.upstream, None);
    assert_eq!(got.to_client, ["csrf=; Path=/; Max-Age=0"]);
    assert_eq!(jar.len(), 0);
}

#[test]
fn an_engine_that_lost_its_cookies_starts_over_and_deletes_nothing() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    page(
        &mut jar,
        &mut engine,
        "w",
        SITE,
        &["theme=dark; Path=/", "sid=abc; Path=/; HttpOnly"],
    );
    page(&mut jar, &mut engine, "w", SITE, &[]);
    // The same window name, a new engine with nothing in it.
    let mut engine = Engine::default();
    let got = round(&mut jar, &mut engine, "w", SITE, &typed(), "sln", &[]);
    assert!(!got.changed);
    assert_eq!(names(got.upstream), "sidtheme");
    assert_eq!(got.to_client.len(), 4);
    let next = page(&mut jar, &mut engine, "w", SITE, &[]);
    assert!(!next.changed);
    assert_eq!(jar.len(), 2);
}

#[test]
fn after_a_restart_a_windows_old_values_do_not_win_and_nothing_is_deleted() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    page(
        &mut jar,
        &mut engine,
        "w",
        SITE,
        &["tok=1; Path=/", "b=1; Path=/"],
    );
    page(&mut jar, &mut engine, "w", SITE, &[]);
    let mut jar = Jar::load(&jar.save()).unwrap();
    // While the proxy was away another window got a new token, and this
    // one's script dropped a cookie; neither is known to the new view.
    let mut other = Engine::default();
    round(
        &mut jar,
        &mut other,
        "w0",
        SITE,
        &typed(),
        "sln",
        &["tok=2; Path=/"],
    );
    engine.script_sets("b", None);

    let got = page(&mut jar, &mut engine, "w", SITE, &[]);
    assert_eq!(got.upstream.as_deref(), Some("tok=2; b=1"));
    assert!(!got.changed);
    let mut given = theirs(&got.to_client);
    given.sort();
    assert_eq!(given, ["b=1; Path=/", "tok=2; Path=/"]);
    assert_eq!(got.to_client.len(), 5);
    let next = page(&mut jar, &mut engine, "w", SITE, &[]);
    let sent = next.upstream.unwrap();
    assert!(sent.contains("tok=2") && sent.contains("b=1"), "{sent}");
    assert_eq!(names(Some(sent)), "btok");
    assert!(next.to_client.is_empty());
}

#[test]
fn only_a_real_change_is_a_change_and_ended_cookies_are_dropped() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    let lines = ["sid=abc; Path=/; HttpOnly", "seen=1; Path=/"];
    assert!(page(&mut jar, &mut engine, "w", SITE, &lines).changed);
    assert!(!page(&mut jar, &mut engine, "w", SITE, &lines).changed);
    assert!(!page(&mut jar, &mut engine, "w", SITE, &[]).changed);
    assert!(
        page(
            &mut jar,
            &mut engine,
            "w",
            SITE,
            &["sid=abd; Path=/; HttpOnly"]
        )
        .changed
    );
    // Ending one the jar never had is no change.
    assert!(!page(&mut jar, &mut engine, "w", SITE, &["no=; Max-Age=0"]).changed);

    page(
        &mut jar,
        &mut engine,
        "w",
        SITE,
        &["sid=; Path=/; Max-Age=0"],
    );
    assert_eq!(jar.store.iter_any().count(), 2);
    jar.prune();
    assert_eq!(jar.store.iter_any().count(), 1);
    assert_eq!(jar.len(), 1);
}

#[test]
fn cookies_stay_with_their_site_and_secure_ones_out_of_the_clear() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    page(
        &mut jar,
        &mut engine,
        "w",
        SITE,
        &["sid=abc; HttpOnly; Secure"],
    );
    let mut first =
        |at: &str| round(&mut jar, &mut Engine::default(), "w", at, &typed(), "", &[]).upstream;
    assert_eq!(first("https://other.test/"), None);
    assert_eq!(first("https://sub.example.com/"), None);
    assert_eq!(first("http://example.com/"), None);
}

/// A page of the site in the clear, asked from that site.
fn clear(jar: &mut Jar, engine: &mut Engine, at: &str, response: &[&str]) -> Round {
    round(jar, engine, "w", at, &script("same-origin"), "sl", response)
}

#[test]
fn a_response_in_the_clear_leaves_a_secure_cookie_alone() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    page(
        &mut jar,
        &mut engine,
        "w",
        SITE,
        &["sid=abc; Path=/; Secure; HttpOnly"],
    );
    let mut plain = Engine::default();
    let at = "http://example.com/";
    // The same cookie, one for the whole domain, one on a deeper path,
    // one that ends it, and one from a subdomain.
    for line in [
        "sid=evil",
        "sid=evil; Path=/",
        "sid=evil; Domain=example.com",
        "sid=evil; Path=/deep",
        "sid=; Max-Age=0",
    ] {
        let got = clear(&mut jar, &mut plain, at, &[line]);
        assert!(!got.changed, "{line}");
        assert_eq!(theirs(&got.to_client), [] as [&str; 0], "{line}");
    }
    let sub = "http://www.example.com/";
    let got = clear(&mut jar, &mut plain, sub, &["sid=evil; Domain=example.com"]);
    assert!(!got.changed);
    assert_eq!(jar.len(), 1);
    let safe = page(&mut jar, &mut engine, "w", SITE, &[]);
    assert_eq!(safe.upstream.as_deref(), Some("sid=abc"));

    // Nor does it set a `Secure` cookie of its own.
    let got = clear(&mut jar, &mut plain, at, &["new=1; Secure"]);
    assert!(!got.changed);
    assert_eq!(jar.len(), 1);
}

#[test]
fn a_client_in_the_clear_does_not_stand_in_for_a_secure_cookie() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    page(
        &mut jar,
        &mut engine,
        "w",
        SITE,
        &["sid=abc; Path=/; Secure"],
    );
    // What a script on the plain page made, or anyone on the way put in.
    let mut plain = Engine::default();
    let at = "http://example.com/";
    clear(&mut jar, &mut plain, at, &[]);
    plain.script_sets("sid", Some("forged"));
    let got = clear(&mut jar, &mut plain, at, &[]);
    assert!(!got.changed);
    assert_eq!(got.upstream, None);
    assert_eq!(jar.len(), 1);
    let safe = page(&mut jar, &mut engine, "w", SITE, &[]);
    assert_eq!(safe.upstream.as_deref(), Some("sid=abc"));
}

#[test]
fn what_comes_in_the_clear_is_kept_where_no_secure_cookie_is_in_the_way() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    page(
        &mut jar,
        &mut engine,
        "w",
        SITE,
        &["sid=abc; Path=/account; Secure"],
    );
    let mut plain = Engine::default();
    let at = "http://example.com/";
    // Another name, and the same name where the kept one's path does not
    // reach.
    assert!(clear(&mut jar, &mut plain, at, &["theme=dark"]).changed);
    assert!(clear(&mut jar, &mut plain, at, &["sid=other; Path=/"]).changed);
    assert!(!clear(&mut jar, &mut plain, at, &["sid=x; Path=/account/in"]).changed);
    assert_eq!(jar.len(), 3);
    // Another site's cookie of that name is not in the way either.
    let mut other = Engine::default();
    assert!(clear(&mut jar, &mut other, "http://other.test/", &["sid=theirs"]).changed);
    // This machine itself is not the clear.
    let mut here = Engine::default();
    let local = "http://localhost:8000/";
    assert!(clear(&mut jar, &mut here, local, &["dev=1; Secure"]).changed);
    assert!(clear(&mut jar, &mut here, local, &["dev=2; Secure"]).changed);
}

#[test]
fn the_jar_survives_being_saved() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    page(
        &mut jar,
        &mut engine,
        "w",
        SITE,
        &["sid=abc; HttpOnly", "keep=1; Max-Age=3600; HttpOnly"],
    );
    let mut back = Jar::load(&jar.save()).unwrap();
    assert_eq!(back.len(), 2);
    let got = round(
        &mut back,
        &mut Engine::default(),
        "w2",
        SITE,
        &typed(),
        "",
        &[],
    );
    assert_eq!(names(got.upstream), "keepsid");
}

const TWO_KINDS: [&str; 2] = ["sid=abc; Path=/", "keep=1; Path=/; Max-Age=864000"];

/// One request some time after the others, without a response.
fn later(jar: &mut Jar, engine: &Engine, window: &str, now: Instant) -> Outgoing {
    let header = engine.header("sln");
    let fetch = script("same-origin");
    jar.outgoing(window, &url(SITE), header.as_deref(), &fetch, now)
}

#[test]
fn a_session_cookie_lasts_while_windows_ask_at_least_once_a_day() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    page(&mut jar, &mut engine, "w", SITE, &TWO_KINDS);
    let start = Instant::now();
    let most = SESSION_END - Duration::from_secs(60);
    for days in 1..4 {
        let out = later(&mut jar, &engine, "w", start + most * days);
        assert!(!out.changed);
        assert_eq!(names(out.header), "keepsid");
    }
    assert_eq!(Jar::load(&jar.save()).unwrap().len(), 2);
}

#[test]
fn a_silent_day_ends_the_session_cookies_and_no_others() {
    let (mut jar, mut engine) = (Jar::new(), Engine::default());
    page(&mut jar, &mut engine, "w", SITE, &TWO_KINDS);
    page(&mut jar, &mut engine, "w", SITE, &["hid=1; HttpOnly"]);
    let over = Instant::now() + SESSION_END;
    let out = jar.outgoing("new", &url(SITE), None, &typed(), over);
    assert!(out.changed);
    assert_eq!(out.header.as_deref(), Some("keep=1"));
    assert_eq!(jar.len(), 1);
    let again = jar.outgoing("new", &url(SITE), None, &typed(), over);
    assert!(!again.changed);

    // Where the first request is sent round, the change is told all the same.
    page(&mut jar, &mut engine, "w", SITE, &["sid=2"]);
    let blind = Fetch {
        safe: true,
        get: true,
        navigating: true,
        ..Fetch::default()
    };
    let plain = url("http://plain.example/");
    let out = jar.outgoing("x", &plain, None, &blind, over + SESSION_END);
    assert!(out.bounce.is_some() && out.changed);

    // A jar nothing has asked since it was loaded ends nothing by this.
    page(&mut jar, &mut engine, "w", SITE, &["sid=3"]);
    let mut loaded = Jar::load(&jar.save()).unwrap();
    assert!(!loaded.asked());
    assert!(!loaded.end_if_silent(over + SESSION_END * 9));
    assert_eq!(loaded.len(), 2);
}

/// The window still holds `sid` and asks: it is not sent on nor kept, and
/// the window is told to drop it.
fn stays_ended(jar: &mut Jar, engine: &mut Engine, now: Instant) {
    assert!(engine.header("sln").unwrap().contains("sid=abc"));
    let out = later(jar, engine, "w", now);
    assert_eq!(out.header.as_deref(), Some("keep=1"));
    let got = jar.incoming("w", &url(SITE), &[], &out.carry, now);
    assert!(got
        .to_client
        .contains(&"sid=; Path=/; Max-Age=0".to_owned()));
    engine.take(&got.to_client);
    let next = later(jar, engine, "w", now);
    assert_eq!(next.header.as_deref(), Some("keep=1"));
    assert!(!next.changed);
    assert_eq!(jar.len(), 1);

    // A script that sets it anew afterwards is making a new cookie.
    engine.script_sets("sid", Some("abc"));
    let anew = later(jar, engine, "w", now);
    assert!(anew.changed);
    assert_eq!(names(anew.header), "keepsid");
}

#[test]
fn a_window_does_not_bring_back_a_cookie_that_ended_with_the_session() {
    let over = Instant::now() + SESSION_END * 2;
    let fresh = || {
        let (mut jar, mut engine) = (Jar::new(), Engine::default());
        page(&mut jar, &mut engine, "w", SITE, &TWO_KINDS);
        page(&mut jar, &mut engine, "w", SITE, &[]);
        (jar, engine)
    };
    // The first to ask after the silence.
    let (mut jar, mut engine) = fresh();
    stays_ended(&mut jar, &mut engine, over);

    // Another window asked first, and what this one held was forgotten.
    let (mut jar, mut engine) = fresh();
    jar.outgoing("new", &url(SITE), None, &typed(), over);
    assert!(!jar.windows.contains_key("w"));
    stays_ended(&mut jar, &mut engine, over);

    // The session ended while no proxy ran.
    let (jar, mut engine) = fresh();
    let mut jar = Jar::load(&jar.save()).unwrap();
    assert!(jar.end_session());
    stays_ended(&mut jar, &mut engine, over);
}

#[test]
fn a_cookie_that_is_not_ascii_is_kept_and_sent_back_byte_for_byte() {
    use crate::wire;
    use hudsucker::hyper::header::HeaderValue;
    // UTF-8 whose last byte is 0xA0, and Latin-1.
    for value in ["voil\u{e0}".as_bytes(), b"bl\xe5b\xe6r\x85"] {
        let bytes = [b"city=", value].concat();
        let line = wire::read(&HeaderValue::from_bytes(&bytes).unwrap());
        let (mut jar, mut engine) = (Jar::new(), Engine::default());
        let got = page(&mut jar, &mut engine, "w", SITE, &[&line]);
        let given = wire::write(theirs(&got.to_client)[0]).unwrap();
        assert_eq!(given.as_bytes(), bytes);
        let sent = |got: Round| wire::write(&got.upstream.unwrap()).unwrap();
        let next = page(&mut jar, &mut engine, "w", SITE, &[]);
        assert!(!next.changed);
        assert_eq!(sent(next).as_bytes(), bytes);
        // And after a restart, to another window.
        let mut jar = Jar::load(&jar.save()).unwrap();
        let mut other = Engine::default();
        let got = round(&mut jar, &mut other, "w2", SITE, &typed(), "", &[]);
        assert_eq!(sent(got).as_bytes(), bytes);
    }
}

#[test]
fn a_window_that_has_long_asked_for_nothing_is_forgotten() {
    let mut jar = Jar::new();
    let start = Instant::now();
    let at = url(SITE);
    jar.outgoing("old", &at, None, &typed(), start);
    jar.outgoing("busy", &at, None, &typed(), start);
    jar.outgoing("busy", &at, None, &typed(), start + IDLE);
    jar.outgoing("new", &at, None, &typed(), start + IDLE + IDLE / 2);
    let mut left: Vec<&str> = jar.windows.keys().map(String::as_str).collect();
    left.sort();
    assert_eq!(left, ["busy", "new"]);
}

#[test]
fn folders_and_paths() {
    assert_eq!(folder("/"), "/");
    assert_eq!(folder("/page"), "/");
    assert_eq!(folder("/a/b/page"), "/a/b");
    assert_eq!(shared_folder("/a/b", "/a/c/d"), "/a");
    assert_eq!(shared_folder("/a/b", "/x"), "/");
    assert_eq!(shared_folder("/a/b", "/a/b/c"), "/a/b");
    assert!(path_matches("/", "/any"));
    assert!(path_matches("/a", "/a/b"));
    assert!(!path_matches("/a", "/ab"));
    assert!(domain_matches("example.com", false, "www.example.com"));
    assert!(!domain_matches("example.com", true, "www.example.com"));
    assert!(!domain_matches("ample.com", false, "example.com"));
}
