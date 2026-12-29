use std::time::{Duration, Instant};
use webxy_state::{HEX64, NO_CERTIFICATE};

pub use sc_rex::proto::web::{CREATOR, PAGE as FLAVOR};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use webxy_way::Pin;

pub const REX_ENV: &str = "WEBXY_REX";
pub const REX: &str = "rex";
pub const SERVER_ENV: &str = "REX_SERVER";

const ASKED: &str = "navigate_asked";
const CHANGED: &str = "state_changed";
pub const BLANK: &str = "about:blank";
pub const SESSION_MOST: usize = 1024 * 1024;
/// Rex refuses a request over 1024 KiB.
pub const SESSION_SENT: usize = 900 * 1024;
pub const URL_MOST: usize = 8192;
pub const REPORT_EVERY: Duration = Duration::from_millis(500);
pub const STILL: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ids {
    pub block: String,
    pub server: Option<String>,
}

impl Ids {
    pub fn sound(&self) -> bool {
        let server = self.server.as_deref();
        id(&self.block).is_some() && server.is_none_or(|s| !s.is_empty() && !s.starts_with('-'))
    }
}

fn uuid(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    let lengths = [8, 4, 4, 4, 12];
    parts.len() == lengths.len()
        && parts.iter().zip(lengths).all(|(part, length)| {
            part.len() == length && part.chars().all(|c| c.is_ascii_hexdigit())
        })
}

pub fn id(text: &str) -> Option<String> {
    uuid(text.strip_prefix("block:")?).then(|| text.to_owned())
}

pub fn page_url(text: &str) -> Option<String> {
    if text == BLANK {
        return Some(text.to_owned());
    }
    let lower = text.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))?;
    let plain = !text.contains(|c: char| c.is_whitespace() || c.is_control());
    (plain && !rest.is_empty() && !rest.starts_with('/')).then(|| text.to_owned())
}

pub fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

pub fn base64(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Direct,
    Forward,
}

pub fn route(server: Option<&str>) -> Route {
    match server {
        None => Route::Direct,
        Some(server) if server.starts_with("unix:") || server.starts_with('/') => Route::Direct,
        Some(_) => Route::Forward,
    }
}

fn rex(program: &str, ids: &Ids) -> Vec<String> {
    let mut out = vec![program.to_owned()];
    if let Some(server) = &ids.server {
        out.extend(["-S".to_owned(), server.clone()]);
    }
    out.push("--autostart=false".to_owned());
    out
}

fn with(mut command: Vec<String>, rest: &[&str]) -> Vec<String> {
    command.extend(rest.iter().map(|part| (*part).to_owned()));
    command
}

pub fn asks(program: &str, ids: &Ids, method: &str) -> Vec<String> {
    let call = ["block", "call", "-s", &ids.block, "-b", &ids.block];
    with(with(rex(program, ids), &call), &[method, "{}"])
}

/// A report can be longer than an argument may be, and other users can
/// read arguments with `ps`.
pub fn tells(program: &str, ids: &Ids, method: &str) -> Vec<String> {
    let call = ["block", "call", "-s", &ids.block, "-b", &ids.block];
    with(with(rex(program, ids), &call), &[method, "-"])
}

pub fn follows(program: &str, ids: &Ids) -> Vec<String> {
    with(rex(program, ids), &["events", "--all", "--json"])
}

pub fn sessions(program: &str, ids: &Ids) -> Vec<String> {
    with(rex(program, ids), &["ls", "--quiet", "--short=false"])
}

pub fn forwards(
    program: &str,
    ids: &Ids,
    session: &str,
    port: u16,
    on: Option<u16>,
) -> Vec<String> {
    let on = on.map(|port| format!("--port={port}"));
    let mut open = vec!["forward", "open", "--url-only"];
    open.extend(on.as_deref());
    open.extend(["--session", session]);
    with(
        with(rex(program, ids), &open),
        &[&format!("127.0.0.1:{port}")],
    )
}

pub fn copies(program: &str, ids: &Ids, from: &str, to: &str) -> Vec<String> {
    with(rex(program, ids), &["cp", from, &format!(":{to}")])
}

pub fn adds(program: &str, ids: &Ids, url: Option<&str>) -> Vec<String> {
    let options = url.map_or_else(|| json!({}), |url| json!({ "url": url }));
    let block = json!({ "flavor": FLAVOR, "label": "web", "options": options });
    let args = json!({ "layout": { "block": block } }).to_string();
    let call = ["api", "call", "-s", &ids.block, "session.new_window", &args];
    with(rex(program, ids), &call)
}

pub fn added(answer: &str) -> Result<String, String> {
    let value: Value = serde_json::from_str(answer.trim()).unwrap_or_default();
    let made = match value["block_ids"].as_array().map(Vec::as_slice) {
        Some([one]) => one.as_str().and_then(id),
        _ => None,
    };
    made.ok_or_else(|| "the server did not say which page it made".to_owned())
}

/// The command that has springchick make a page. It opens beside the window
/// of the block the command runs in, wherever that block's server is.
pub fn opens(url: Option<&str>) -> Vec<String> {
    ["springchick", "page", url.unwrap_or(BLANK)]
        .map(str::to_owned)
        .into()
}

pub fn opened(answer: &str) -> Result<String, String> {
    let made = answer.trim().strip_prefix("ok ");
    made.and_then(id)
        .ok_or_else(|| "springchick did not say which page it made".to_owned())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opener {
    Host,
    Shell,
}

pub fn opener(block: bool, springchick: bool) -> Opener {
    if block && springchick {
        Opener::Shell
    } else {
        Opener::Host
    }
}

pub fn loopback(address: &str) -> Option<u16> {
    let port = address
        .strip_prefix("127.0.0.1:")
        .or_else(|| address.strip_prefix("[::1]:"))?;
    let digits = !port.is_empty() && port.chars().all(|c| c.is_ascii_digit());
    port.parse().ok().filter(|port| digits && *port != 0)
}

pub fn forwarded(line: &str) -> Option<String> {
    let address = line.trim().strip_prefix("http://")?;
    let address = address.strip_suffix('/').unwrap_or(address);
    // The forward listens on 127.0.0.1 and is said to be at localhost.
    let address = match address.strip_prefix("localhost:") {
        Some(port) => format!("127.0.0.1:{port}"),
        None => address.to_owned(),
    };
    loopback(&address).map(|_| address)
}

fn object(answer: &str, method: &str) -> Result<Value, String> {
    match serde_json::from_str(answer.trim()) {
        Ok(value @ Value::Object(_)) => Ok(value),
        _ => Err(format!("the block's answer to {method} is not understood")),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub url: String,
    pub title: String,
    pub session: String,
    pub revision: u64,
    pub asked: u64,
}

impl Page {
    /// Whether a window has said where it is since the block was made or last
    /// asked to go somewhere.
    pub fn reported(&self) -> bool {
        self.revision > self.asked
    }
}

pub fn state(answer: &str) -> Result<Page, String> {
    let value = object(answer, "state")?;
    let url = value["url"]
        .as_str()
        .and_then(page_url)
        .ok_or("the block's page has no address a window can open")?;
    let session = value["session"].as_str().unwrap_or_default();
    let kept = session.len() <= SESSION_MOST && base64(session);
    Ok(Page {
        url,
        title: one_line(value["title"].as_str().unwrap_or_default()),
        session: if kept { session } else { "" }.to_owned(),
        revision: value["revision"].as_u64().unwrap_or_default(),
        asked: value["asked"].as_u64().unwrap_or_default(),
    })
}

#[derive(Clone, PartialEq, Eq)]
pub struct Reach {
    pub address: String,
    pub port: u16,
    pub state: String,
    pub pin: Pin,
    pub ca_pem: String,
    pub profile: String,
}

pub fn proxy(answer: &str) -> Result<Reach, String> {
    let value = object(answer, "proxy")?;
    let text = |name: &str| value[name].as_str().unwrap_or_default();
    let address = text("address");
    let port = loopback(address)
        .ok_or("the block's proxy is not at 127.0.0.1:PORT on its server's machine")?;
    let state = text("state");
    if !state.starts_with('/') || state.chars().any(char::is_control) {
        return Err(
            "the block's proxy gave no state folder: its webxy-block is older than this webxy"
                .to_owned(),
        );
    }
    let pin = Pin::parse(text("pin"))
        .filter(|_| webxy_state::hex64(text("pin")))
        .ok_or(format!(
            "the block's proxy gave no pin of {HEX64}: its webxy-block and webxy-proxy are older \
             than this webxy"
        ))?;
    let ca_pem = text("ca_pem");
    if !webxy_state::certificate(ca_pem) {
        return Err(format!("the block's proxy answer {NO_CERTIFICATE}"));
    }
    Ok(Reach {
        address: address.to_owned(),
        port,
        state: state.to_owned(),
        pin,
        ca_pem: ca_pem.to_owned(),
        profile: one_line(text("profile")),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Go {
        block: String,
        url: String,
        revision: Option<u64>,
    },
    Changed {
        block: String,
        url: String,
        revision: u64,
    },
    Look(Option<String>),
}

pub fn event(line: &str) -> Option<Event> {
    let outer: Value = serde_json::from_str(line.trim()).ok()?;
    let inner = if outer["type"] == "session_event" {
        &outer["payload"]["event"]
    } else {
        &outer
    };
    let payload = &inner["payload"];
    let block = || payload["block_id"].as_str().and_then(id);
    Some(match inner["type"].as_str()? {
        // Rex says no word of a move: the block closes in the one session and
        // is made in the other. A session whose end can be undone ends without
        // a word of its blocks.
        "block_closed" | "block_created" => Event::Look(Some(block()?)),
        "session_destroyed" => Event::Look(None),
        "block_event" if payload["creator_name"] == CREATOR && payload["name"] == ASKED => {
            let asked = &payload["payload"];
            Event::Go {
                block: block()?,
                url: asked["url"].as_str().and_then(page_url)?,
                revision: asked["revision"].as_u64(),
            }
        }
        "block_event" if payload["creator_name"] == CREATOR && payload["name"] == CHANGED => {
            let changed = &payload["payload"];
            Event::Changed {
                block: block()?,
                url: changed["url"].as_str().and_then(page_url)?,
                revision: changed["revision"].as_u64()?,
            }
        }
        _ => return None,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub url: String,
    pub title: String,
    pub session: String,
}

impl Report {
    pub fn json(&self, base: u64) -> String {
        let mut args = json!({ "url": self.url, "title": self.title, "base": base });
        if !self.session.is_empty() && self.session.len() <= SESSION_SENT {
            args["session"] = json!(self.session);
        }
        args.to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Heard {
    revision: u64,
    url: String,
    look: Instant,
}

/// What a window's host knows of the block: the revision its window is at, and
/// the newer one it has heard of.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Known {
    revision: u64,
    heard: Option<Heard>,
    looks: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Move {
    Go(String),
    Follow(Follow),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Follow {
    pub url: String,
    pub session: String,
    /// The block was also asked to go there: that loads the page it has, too.
    pub asked: bool,
}

impl Known {
    pub fn at(revision: u64) -> Self {
        Known {
            revision,
            ..Known::default()
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn learns(&mut self, revision: u64) -> bool {
        let news = revision > self.revision;
        self.revision = self.revision.max(revision);
        self.heard.take_if(|heard| heard.revision <= self.revision);
        news
    }

    pub fn asked(&mut self, revision: Option<u64>) -> bool {
        revision.is_none_or(|revision| self.learns(revision))
    }

    /// A title that never stands still does not put the look off.
    pub fn changed(&mut self, revision: u64, url: &str, now: Instant) {
        let newest = self.heard.as_ref().map_or(self.revision, |h| h.revision);
        if revision <= newest {
            return;
        }
        let look = match self.heard.take() {
            Some(heard) if heard.url == url => heard.look,
            _ => {
                self.looks = 0;
                now + STILL
            }
        };
        self.heard = Some(Heard {
            revision,
            url: url.to_owned(),
            look,
        });
    }

    pub fn looks(&mut self, reporting: bool, now: Instant) -> bool {
        let Some(heard) = self.heard.as_mut().filter(|h| !reporting && h.look <= now) else {
            return false;
        };
        heard.look = now + backoff(self.looks.saturating_add(2));
        self.looks = self.looks.saturating_add(1);
        true
    }

    pub fn answered(&mut self, answer: &str) -> Option<String> {
        let value = object(answer, "report").ok()?;
        let news = self.learns(value["revision"].as_u64()?);
        let stale = value["stale"] == true;
        (stale && news)
            .then(|| value["url"].as_str().and_then(page_url))
            .flatten()
    }

    pub fn looked(&mut self, page: &Page, reporting: bool, now: Instant) -> Option<Move> {
        let asked = page.asked > self.revision;
        if !asked {
            let moves = |heard: &Heard| heard.url != page.url && heard.look > now;
            if reporting || self.heard.as_ref().is_some_and(moves) {
                self.changed(page.revision, &page.url, now);
                return None;
            }
        }
        if !self.learns(page.revision.max(page.asked)) {
            return None;
        }
        Some(if page.reported() {
            Move::Follow(Follow {
                url: page.url.clone(),
                session: page.session.clone(),
                asked,
            })
        } else {
            Move::Go(page.url.clone())
        })
    }
}

pub fn reported_url(uri: &str, failed: Option<&str>) -> Option<String> {
    if uri != BLANK {
        if let Some(url) = page_url(uri) {
            return Some(url);
        }
    }
    failed
        .and_then(page_url)
        .or_else(|| (uri == BLANK).then(|| BLANK.to_owned()))
}

/// Whose report gave the block the address it has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum By {
    #[default]
    Nobody,
    This,
    Another,
}

/// What a window tells its block, and when it goes where its block is.
#[derive(Clone, Debug, Default)]
pub struct Reporting {
    shown: bool,
    failed: Option<String>,
    last: Option<Report>,
    block: String,
    by: By,
    used: bool,
    used_at: Option<String>,
    said: u64,
    waits: Option<Follow>,
}

impl Reporting {
    pub fn new(url: &str, reported: bool) -> Self {
        Reporting {
            block: url.to_owned(),
            by: if reported { By::Another } else { By::Nobody },
            ..Reporting::default()
        }
    }

    pub fn failed(&mut self, uri: &str) {
        self.failed = Some(uri.to_owned());
    }

    /// Showing the page that says a load failed is itself a load of the
    /// address that failed.
    pub fn began(&mut self, uri: &str) {
        if self.failed.as_deref() != Some(uri) {
            self.failed = None;
        }
    }

    pub fn used(&mut self, uri: &str) {
        if !self.used {
            self.used = true;
            self.used_at = reported_url(uri, self.failed.as_deref());
        }
    }

    pub fn follows(&self) -> bool {
        self.by == By::Another && !self.used
    }

    pub fn went(&mut self, url: &str) {
        self.sent(url, By::Nobody);
    }

    fn sent(&mut self, url: &str, by: By) {
        self.block = url.to_owned();
        self.by = by;
        self.used = false;
        self.used_at = None;
        self.last = None;
        self.waits = None;
    }

    /// `heard` is how many of the window's reports its host had when it said
    /// so. The host still gets one that is on its way, and that one is later
    /// than what it asks to follow.
    pub fn follow(
        &mut self,
        follow: Follow,
        heard: u64,
        uri: &str,
        loading: bool,
    ) -> Option<Follow> {
        let crossed = heard < self.said;
        if follow.asked {
            let by = if crossed { By::Nobody } else { By::Another };
            self.sent(&follow.url, by);
            return Some(follow);
        }
        if crossed {
            return None;
        }
        if loading && self.used {
            self.waits = Some(follow);
            return None;
        }
        let there = follow.url == self.block || follow.url == uri;
        if there {
            self.waits = None;
            self.block = follow.url;
            self.by = By::Another;
            return None;
        }
        self.sent(&follow.url, By::Another);
        Some(follow)
    }

    /// What waited for a load that ended with nothing to report.
    pub fn waited(&mut self, uri: &str) -> Option<Follow> {
        let follow = self.waits.take()?;
        self.follow(follow, self.said, uri, false)
    }

    fn may_say(&self, url: &str) -> bool {
        self.by != By::Another
            || (self.used && url != self.block && self.used_at.as_deref() != Some(url))
    }

    pub fn settled(&mut self, uri: &str, title: &str, session: &str) -> Option<(u64, Report)> {
        let url = reported_url(uri, self.failed.as_deref())?;
        if (url == BLANK && !self.shown) || url.len() > URL_MOST {
            return None;
        }
        self.shown = true;
        if !self.may_say(&url) {
            self.used_at.take_if(|at| *at != url);
            return None;
        }
        let report = Report {
            url,
            title: one_line(title),
            session: session.to_owned(),
        };
        if self.last.as_ref() == Some(&report) {
            return None;
        }
        self.block.clone_from(&report.url);
        self.by = By::This;
        self.used_at = None;
        self.waits = None;
        self.last = Some(report.clone());
        self.said += 1;
        Some((self.said, report))
    }
}

#[derive(Clone, Debug)]
pub struct Pace<T> {
    every: Duration,
    sent: Option<Instant>,
    waiting: Option<T>,
    again: Option<Instant>,
    failed: u32,
    away: bool,
}

impl<T> Pace<T> {
    pub fn new(every: Duration) -> Self {
        Pace {
            every,
            sent: None,
            waiting: None,
            again: None,
            failed: 0,
            away: false,
        }
    }

    pub fn offer(&mut self, report: T) {
        self.waiting = Some(report);
        self.again = None;
    }

    pub fn wait(&self, now: Instant) -> Option<Duration> {
        self.waiting.as_ref()?;
        let next = self.sent.map(|sent| sent + self.every).max(self.again);
        Some(next.map_or(Duration::ZERO, |next| next.saturating_duration_since(now)))
    }

    pub fn due(&mut self, now: Instant) -> Option<T> {
        if self.wait(now)? > Duration::ZERO {
            return None;
        }
        self.sent = Some(now);
        self.again = None;
        self.away = true;
        self.waiting.take()
    }

    pub fn reporting(&self) -> bool {
        self.away || self.waiting.is_some()
    }

    pub fn taken(&mut self) {
        self.failed = 0;
        self.away = false;
    }

    pub fn failed(&mut self, report: T, now: Instant) -> bool {
        if self.waiting.is_none() {
            self.waiting = Some(report);
            self.again = Some(now + backoff(self.failed));
        }
        self.away = false;
        self.failed = self.failed.saturating_add(1);
        self.failed == 1
    }

    pub fn last(&mut self) -> Option<T> {
        self.waiting.take()
    }
}

pub fn backoff(tries: u32) -> Duration {
    Duration::from_secs(1 << tries.min(5)).min(Duration::from_secs(30))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: &str = "block:0f8fad5b-d9cb-469f-a165-70867728950e";

    fn ids(server: Option<&str>) -> Ids {
        Ids {
            block: BLOCK.to_owned(),
            server: server.map(str::to_owned),
        }
    }

    fn report(url: &str, title: &str, session: &str) -> Report {
        Report {
            url: url.to_owned(),
            title: title.to_owned(),
            session: session.to_owned(),
        }
    }

    #[test]
    fn a_blocks_id_is_its_kind_and_a_uuid() {
        assert_eq!(id(BLOCK).as_deref(), Some(BLOCK));
        assert_eq!(id(&BLOCK.replace("block", "session")), None);
        assert_eq!(id("block:c2a9f3"), None);
        assert_eq!(id(&BLOCK[6..]), None);
        assert_eq!(id(&format!("{BLOCK} -S evil")), None);
        assert_eq!(id(&BLOCK.replace('a', "g")), None);
        assert_eq!(id("block:0f8fad5bd9cb-469f-a165-70867728950e-"), None);
    }

    #[test]
    fn a_page_is_at_the_empty_address_or_on_the_web() {
        assert_eq!(page_url("about:blank").as_deref(), Some("about:blank"));
        assert_eq!(
            page_url("HTTPS://Example.com/a?b#c").as_deref(),
            Some("HTTPS://Example.com/a?b#c")
        );
        assert!(page_url("http://localhost:8000").is_some());
        for bad in [
            "",
            "about:config",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "example.com",
            "http://",
            "http:///x",
            "https://a.example/ b",
            "https://a.example/\n",
        ] {
            assert_eq!(page_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_server_on_a_socket_or_unnamed_is_here_and_any_other_is_forwarded_to() {
        assert_eq!(route(None), Route::Direct);
        assert_eq!(
            route(Some("unix:///run/user/1000/rex/server.sock")),
            Route::Direct
        );
        assert_eq!(route(Some("/run/user/1000/rex/server.sock")), Route::Direct);
        assert_eq!(route(Some("https://box.example:7443")), Route::Forward);
        assert_eq!(route(Some("box")), Route::Forward);
        assert_eq!(route(Some("10.0.0.2:7443")), Route::Forward);
    }

    #[test]
    fn a_new_page_is_a_window_of_its_own_wherever_the_block_that_asks_is_now() {
        let server = "unix:///run/user/1000/rex/server.sock";
        assert_eq!(
            adds("rex", &ids(Some(server)), None),
            [
                "rex",
                "-S",
                server,
                "--autostart=false",
                "api",
                "call",
                "-s",
                BLOCK,
                "session.new_window",
                r#"{"layout":{"block":{"flavor":"org.fjordxy.web.page","label":"web","options":{}}}}"#
            ]
        );
        let local = adds("/opt/rex", &ids(None), None);
        assert_eq!(local[..2], ["/opt/rex", "--autostart=false"]);
        assert_eq!(local.len(), 8);
    }

    #[test]
    fn a_page_asked_for_by_a_link_is_made_at_its_address() {
        let line = adds("rex", &ids(None), Some("https://example.com/a"));
        let args: Value = serde_json::from_str(line.last().unwrap()).unwrap();
        assert_eq!(
            args["layout"]["block"]["options"],
            json!({"url": "https://example.com/a"})
        );
    }

    #[test]
    fn the_page_a_server_made_is_the_one_block_of_its_answer() {
        let other = "block:11111111-2222-3333-4444-555555555555";
        let answer = |blocks: &str| {
            format!("{{\"window_id\":\"window:x\",\"block_ids\":{blocks},\"revision\":7}}\n")
        };
        assert_eq!(
            added(&answer(&format!("[\"{other}\"]"))).as_deref(),
            Ok(other)
        );
        for bad in [
            answer("[]"),
            answer("null"),
            answer(&format!("[\"{other}\",\"{BLOCK}\"]")),
            answer("[\"block:7 --server evil\"]"),
            answer("[null]"),
            "created".to_owned(),
            String::new(),
        ] {
            assert!(added(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_springchick_is_asked_for_an_address_or_a_blank_page() {
        assert_eq!(
            opens(Some("https://example.com/a?b=c")),
            ["springchick", "page", "https://example.com/a?b=c"]
        );
        assert_eq!(opens(None), ["springchick", "page", "about:blank"]);
        assert_eq!(opened(&format!("ok {BLOCK}\n")), Ok(BLOCK.to_owned()));
        assert!(opened("ok\n").is_err());
    }

    #[test]
    fn the_host_opens_a_new_window_unless_a_springchick_shows_the_blocks_session() {
        assert_eq!(opener(false, false), Opener::Host);
        assert_eq!(opener(false, true), Opener::Host);
        assert_eq!(opener(true, false), Opener::Host);
        assert_eq!(opener(true, true), Opener::Shell);
    }

    #[test]
    fn a_method_without_arguments_is_called_on_the_block_wherever_it_is() {
        let server = "unix:///run/user/1000/rex/server.sock";
        assert_eq!(
            asks("rex", &ids(Some(server)), "state"),
            [
                "rex",
                "-S",
                server,
                "--autostart=false",
                "block",
                "call",
                "-s",
                BLOCK,
                "-b",
                BLOCK,
                "state",
                "{}"
            ]
        );
        assert_eq!(
            asks("/opt/rex", &ids(None), "proxy"),
            [
                "/opt/rex",
                "--autostart=false",
                "block",
                "call",
                "-s",
                BLOCK,
                "-b",
                BLOCK,
                "proxy",
                "{}"
            ]
        );
    }

    #[test]
    fn a_report_goes_to_the_commands_input_and_not_its_arguments() {
        let command = tells("rex", &ids(Some("https://box:7443")), "report");
        assert_eq!(
            command,
            [
                "rex",
                "-S",
                "https://box:7443",
                "--autostart=false",
                "block",
                "call",
                "-s",
                BLOCK,
                "-b",
                BLOCK,
                "report",
                "-"
            ]
        );
    }

    #[test]
    fn the_events_of_every_session_of_the_server_are_followed_as_json() {
        assert_eq!(
            follows("rex", &ids(None)),
            ["rex", "--autostart=false", "events", "--all", "--json"]
        );
        assert_eq!(
            sessions("rex", &ids(None)),
            ["rex", "--autostart=false", "ls", "--quiet", "--short=false"]
        );
    }

    #[test]
    fn a_forward_goes_to_the_proxys_port_on_the_servers_loopback() {
        assert_eq!(
            forwards("rex", &ids(Some("https://box:7443")), BLOCK, 7298, None),
            [
                "rex",
                "-S",
                "https://box:7443",
                "--autostart=false",
                "forward",
                "open",
                "--url-only",
                "--session",
                BLOCK,
                "127.0.0.1:7298"
            ]
        );
        let again = forwards("rex", &ids(None), "session:1", 7298, Some(41000));
        assert_eq!(
            again[2..],
            [
                "forward",
                "open",
                "--url-only",
                "--port=41000",
                "--session",
                "session:1",
                "127.0.0.1:7298"
            ]
        );
    }

    #[test]
    fn a_forward_says_where_it_listens_and_only_loopback_is_believed() {
        assert_eq!(
            forwarded("http://127.0.0.1:40123\n").as_deref(),
            Some("127.0.0.1:40123")
        );
        assert_eq!(
            forwarded("http://127.0.0.1:40123/").as_deref(),
            Some("127.0.0.1:40123")
        );
        assert_eq!(forwarded("http://[::1]:9/").as_deref(), Some("[::1]:9"));
        assert_eq!(
            forwarded("http://localhost:43515").as_deref(),
            Some("127.0.0.1:43515")
        );
        assert_eq!(forwarded("http://localhost.evil.example:80"), None);
        assert_eq!(forwarded("http://localhost:0"), None);
        assert_eq!(forwarded("http://evil.example:80/"), None);
        assert_eq!(forwarded("http://127.0.0.1:40123/path"), None);
        assert_eq!(forwarded("https://127.0.0.1:40123"), None);
        assert_eq!(forwarded("Error: no such session"), None);
    }

    #[test]
    fn only_a_port_on_loopback_is_a_proxys_address() {
        assert_eq!(loopback("127.0.0.1:7298"), Some(7298));
        assert_eq!(loopback("[::1]:7298"), Some(7298));
        for bad in [
            "127.0.0.1",
            "127.0.0.1:0",
            "127.0.0.1:99999",
            "127.0.0.1:+80",
            "127.0.0.1:80 ",
            "127.0.0.1:80@evil.example:80",
            "localhost:7298",
            "10.0.0.2:7298",
            "evil.example:7298",
            "::1:7298",
        ] {
            assert_eq!(loopback(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_blocks_page_is_read_from_its_state() {
        let page = state(
            r#"{"url":"https://example.com/a","title":"An\nexample","session":"QUJD","revision":7,"asked":5}"#,
        )
        .unwrap();
        assert_eq!(page.url, "https://example.com/a");
        assert_eq!(page.title, "An example");
        assert_eq!(page.session, "QUJD");
        assert_eq!((page.revision, page.asked), (7, 5));

        let empty = state(r#"{"url":"about:blank","title":"","session":"","revision":0}"#).unwrap();
        assert_eq!((empty.url.as_str(), empty.session.as_str()), (BLANK, ""));
        let bare = state(r#"{"url":"about:blank"}"#).unwrap();
        assert_eq!((bare.title.as_str(), bare.revision, bare.asked), ("", 0, 0));
    }

    #[test]
    fn a_state_that_is_no_page_is_refused_and_bad_history_is_left_out() {
        assert!(state("").is_err());
        assert!(state("Error: no such block").is_err());
        assert!(state("[]").is_err());
        assert!(state(r#"{"title":"x"}"#).is_err());
        assert!(state(r#"{"url":"file:///etc/passwd"}"#).is_err());
        assert!(state(r#"{"url":7}"#).is_err());

        let odd = state(r#"{"url":"about:blank","session":"not base64!"}"#).unwrap();
        assert_eq!(odd.session, "");
        let long = format!(
            r#"{{"url":"about:blank","session":"{}"}}"#,
            "A".repeat(SESSION_MOST + 4)
        );
        assert_eq!(state(&long).unwrap().session, "");
    }

    const PIN: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn proxy_answer(address: &str, state: &str, pem: &str) -> String {
        json!({"address": address, "state": state, "pin": PIN, "ca_pem": pem, "profile": "default"})
            .to_string()
    }

    #[test]
    fn the_proxy_is_believed_only_when_all_of_its_answer_is_a_proxys() {
        let state = "/home/a/.local/state/webxy";
        let pem = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";
        let reach = proxy(&proxy_answer("127.0.0.1:7298", state, pem)).unwrap();
        assert_eq!(reach.address, "127.0.0.1:7298");
        assert_eq!(reach.port, 7298);
        assert_eq!(reach.state, state);
        assert_eq!(reach.pin.hex(), PIN);
        assert_eq!(reach.ca_pem, pem);
        assert_eq!(reach.profile, "default");
        assert!(proxy(&proxy_answer("[::1]:7298", state, pem)).is_ok());

        assert!(proxy(&proxy_answer("evil.example:7298", state, pem)).is_err());
        assert!(proxy(&proxy_answer("0.0.0.0:7298", state, pem)).is_err());
        for state in ["", "webxy", "/home/a\n/webxy"] {
            let why = proxy(&proxy_answer("127.0.0.1:7298", state, pem)).err();
            assert!(why.unwrap().contains("older than this webxy"), "{state}");
        }
        assert!(proxy(&proxy_answer("127.0.0.1:7298", state, "no certificate")).is_err());
        let whole = proxy_answer("127.0.0.1:7298", state, pem);
        for pin in [format!("{PIN}\n"), PIN.to_uppercase(), PIN[1..].to_owned()] {
            let why = proxy(&whole.replace(PIN, &pin.replace('\n', "\\n")))
                .err()
                .unwrap();
            assert!(why.contains("no pin"), "{why}");
        }
        let unpinned = json!({"address": "127.0.0.1:7298", "state": state, "ca_pem": pem});
        assert!(proxy(&unpinned.to_string()).is_err());
        assert!(proxy(r#"{"address":"127.0.0.1:7298"}"#).is_err());
        assert!(proxy("Error: unknown method proxy").is_err());
        assert!(proxy("").is_err());
    }

    /// As `rex events --all --json` says it of a block in some session.
    fn said(name: &str, payload: Value) -> String {
        json!({"type": "session_event", "payload": {
            "session_id": "session:7c9e6679-7425-40de-944b-e07fc1f90ae7",
            "event": {"type": name, "payload": payload}}})
        .to_string()
    }

    fn asked(block: &str, creator: &str, name: &str, url: &str) -> String {
        let page = json!({"url": url, "revision": 4});
        said(
            "block_event",
            json!({"block_id": block, "creator_name": creator, "name": name, "payload": page}),
        )
    }

    #[test]
    fn the_page_goes_where_its_block_was_asked_to() {
        for url in ["https://example.com/", BLANK] {
            let go = Event::Go {
                block: BLOCK.to_owned(),
                url: url.to_owned(),
                revision: Some(4),
            };
            assert_eq!(event(&asked(BLOCK, CREATOR, ASKED, url)), Some(go));
        }
    }

    #[test]
    fn what_was_asked_by_another_kind_or_of_no_block_or_page_is_not_obeyed() {
        let url = "https://example.com/";
        assert_eq!(event(&asked("block:7", CREATOR, ASKED, url)), None);
        assert_eq!(event(&asked(BLOCK, "com.evil", ASKED, url)), None);
        assert_eq!(event(&asked(BLOCK, CREATOR, "reported", url)), None);
        for bad in ["file:///etc/passwd", "javascript:alert(1)"] {
            assert_eq!(event(&asked(BLOCK, CREATOR, ASKED, bad)), None);
        }
    }

    #[test]
    fn a_blocks_state_changed_says_which_revision_is_where() {
        let url = "https://example.com/";
        let news = Event::Changed {
            block: BLOCK.to_owned(),
            url: url.to_owned(),
            revision: 4,
        };
        assert_eq!(event(&asked(BLOCK, CREATOR, CHANGED, url)), Some(news));
        assert_eq!(event(&asked(BLOCK, "com.evil", CHANGED, url)), None);
        assert_eq!(event(&asked(BLOCK, CREATOR, CHANGED, "file:///x")), None);
    }

    #[test]
    fn a_block_that_closes_or_is_made_is_looked_at_and_every_block_when_a_session_ends() {
        let block = json!({"block_id": BLOCK, "reason": "request"});
        for name in ["block_closed", "block_created"] {
            let look = Some(Event::Look(Some(BLOCK.to_owned())));
            assert_eq!(event(&said(name, block.clone())), look);
            assert_eq!(event(&said(name, json!({"block_id": "block:7"}))), None);
        }
        let ended = json!({"type": "session_destroyed", "payload": {"session_id": "session:x"}});
        assert_eq!(event(&ended.to_string()), Some(Event::Look(None)));
    }

    #[test]
    fn a_line_that_is_no_event_means_nothing() {
        for line in [
            "",
            "Error: server disconnected",
            "{",
            "[]",
            "7",
            r#"{"type":"session_event"}"#,
            r#"{"type":"session_event","payload":{"event":"block_closed"}}"#,
            r#"{"type":"block_event","payload":{"block_id":7}}"#,
            r#"{"type":"session_created","payload":{"session_id":"x"}}"#,
        ] {
            assert_eq!(event(line), None, "{line}");
        }
        let nowhere = json!({"block_id": BLOCK, "creator_name": CREATOR, "name": ASKED,
            "payload": {}});
        assert_eq!(event(&said("block_event", nowhere)), None);
    }

    #[test]
    fn a_report_carries_history_only_when_the_block_can_take_it() {
        let small = report("https://example.com/", "Example", "QUJD");
        let value: Value = serde_json::from_str(&small.json(7)).unwrap();
        assert_eq!(
            value,
            json!({"url": "https://example.com/", "title": "Example", "session": "QUJD",
                "base": 7})
        );

        let fits = report("https://example.com/", "", &"A".repeat(SESSION_SENT));
        assert!(fits.json(0).len() > SESSION_SENT);
        let long = report("https://example.com/", "", &"A".repeat(SESSION_SENT + 4));
        let value: Value = serde_json::from_str(&long.json(0)).unwrap();
        assert_eq!(
            value,
            json!({"url": "https://example.com/", "title": "", "base": 0})
        );
        let none = report(BLANK, "", "");
        assert!(!none.json(0).contains("session"));
    }

    fn says(window: &mut Reporting, uri: &str, title: &str, session: &str) -> Option<Report> {
        window
            .settled(uri, title, session)
            .map(|(_, report)| report)
    }

    #[test]
    fn the_empty_page_is_not_reported_over_the_blocks_page_as_the_window_starts() {
        let mut reporting = Reporting::default();
        assert_eq!(says(&mut reporting, BLANK, "", ""), None);
        assert_eq!(says(&mut reporting, BLANK, "", "QUJD"), None);
        let first = says(&mut reporting, "https://example.com/a", "A", "QUJD");
        assert_eq!(first, Some(report("https://example.com/a", "A", "QUJD")));
        assert_eq!(
            says(&mut reporting, BLANK, "", "QUJE"),
            Some(report(BLANK, "", "QUJE"))
        );
    }

    #[test]
    fn a_page_is_reported_once_and_not_again_until_it_changes() {
        let mut reporting = Reporting::default();
        assert_eq!(says(&mut reporting, BLANK, "", ""), None);
        let there = says(&mut reporting, "https://example.com/", "Example", "QQ==");
        assert!(there.is_some());
        assert_eq!(
            says(&mut reporting, "https://example.com/", "Example", "QQ=="),
            None
        );
        let renamed = says(
            &mut reporting,
            "https://example.com/",
            "Example (2)",
            "QQ==",
        );
        assert_eq!(renamed.unwrap().title, "Example (2)");
        let titled = says(&mut reporting, "https://example.com/", "two\nlines", "QQ==");
        assert_eq!(titled.unwrap().title, "two lines");
        let long = format!("https://example.com/{}", "a".repeat(URL_MOST));
        assert_eq!(says(&mut reporting, &long, "Long", "QQ=="), None);
    }

    #[test]
    fn a_page_that_failed_is_reported_at_the_address_that_failed() {
        let failing = "https://down.example/";
        assert_eq!(
            reported_url(failing, Some(failing)).as_deref(),
            Some(failing)
        );
        assert_eq!(reported_url(BLANK, Some(failing)).as_deref(), Some(failing));
        assert_eq!(
            reported_url("data:text/html,x", Some(failing)).as_deref(),
            Some(failing)
        );
        assert_eq!(reported_url("data:text/html,x", None), None);
        assert_eq!(reported_url("webkit://gpu", None), None);
        assert_eq!(reported_url(BLANK, None).as_deref(), Some(BLANK));

        let mut reporting = Reporting::default();
        reporting.began(failing);
        reporting.failed(failing);
        reporting.began(failing);
        assert_eq!(
            says(&mut reporting, BLANK, "Problem loading page", ""),
            Some(report(failing, "Problem loading page", ""))
        );
        reporting.began("https://up.example/");
        assert_eq!(
            says(&mut reporting, "https://up.example/", "Up", "")
                .unwrap()
                .url,
            "https://up.example/"
        );
        assert_eq!(says(&mut reporting, BLANK, "", "").unwrap().url, BLANK);
    }

    #[test]
    fn reports_go_one_in_a_while_and_the_last_that_waits_wins() {
        let every = Duration::from_millis(500);
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut pace = Pace::new(every);
        assert_eq!(pace.wait(at(0)), None);
        assert_eq!(pace.due(at(0)), None);

        pace.offer(report("https://a.example/", "a", ""));
        assert_eq!(pace.wait(at(0)), Some(Duration::ZERO));
        assert_eq!(pace.due(at(0)).unwrap().title, "a");
        assert_eq!(pace.due(at(1)), None);

        pace.offer(report("https://b.example/", "b", ""));
        pace.offer(report("https://c.example/", "c", ""));
        assert_eq!(pace.wait(at(100)), Some(Duration::from_millis(400)));
        assert_eq!(pace.due(at(100)), None);
        assert_eq!(pace.due(at(499)), None);
        assert_eq!(pace.due(at(500)).unwrap().title, "c");
        assert_eq!(pace.due(at(2000)), None);

        pace.offer(report("https://d.example/", "d", ""));
        assert_eq!(pace.due(at(600)), None);
        assert_eq!(pace.last().unwrap().title, "d");
        assert_eq!(pace.last(), None);
    }

    #[test]
    fn a_report_that_failed_goes_again_later_and_later_until_a_newer_one_is_there() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut pace = Pace::new(Duration::from_millis(500));
        pace.offer("a");
        assert_eq!(pace.due(at(0)), Some("a"));
        pace.failed("a", at(100));
        assert_eq!(pace.wait(at(100)), Some(Duration::from_secs(1)));
        assert_eq!(pace.due(at(1000)), None);
        assert_eq!(pace.due(at(1100)), Some("a"));
        pace.failed("a", at(1200));
        assert_eq!(pace.due(at(3100)), None);

        pace.offer("b");
        assert_eq!(pace.due(at(3100)), Some("b"));
        pace.offer("c");
        pace.failed("b", at(3200));
        assert_eq!(pace.due(at(3600)), Some("c"));
        pace.taken();
        assert_eq!(pace.wait(at(9000)), None);

        pace.offer("d");
        assert_eq!(pace.due(at(9000)), Some("d"));
        pace.failed("d", at(9000));
        assert_eq!(pace.wait(at(9000)), Some(Duration::from_secs(1)));
        assert_eq!(pace.last(), Some("d"));
    }

    #[test]
    fn a_failed_report_is_said_once_until_a_report_is_taken() {
        let now = Instant::now();
        let mut pace = Pace::new(Duration::from_millis(500));
        assert!(pace.failed("a", now));
        assert!(!pace.failed("a", now));
        pace.offer("b");
        assert!(!pace.failed("a", now));
        pace.taken();
        assert!(pace.failed("b", now));
        assert!(!pace.failed("b", now));
    }

    #[test]
    fn a_report_from_before_a_navigate_says_where_the_window_should_have_gone() {
        let stale = r#"{"revision":6,"stale":true,"url":"https://b.example/"}"#;
        let mut known = Known::at(3);
        assert_eq!(known.answered(r#"{"revision":4}"#), None);
        assert_eq!(known, Known::at(4));
        assert_eq!(known.answered(stale).as_deref(), Some("https://b.example/"));
        assert_eq!(known, Known::at(6));
        assert_eq!(known.answered(stale), None);
        assert!(!known.asked(Some(6)));
        assert!(known.asked(Some(8)));
        assert_eq!(
            known.answered(r#"{"revision":8,"stale":true,"url":"https://c.example/"}"#),
            None
        );
        assert!(known.asked(None));
        assert_eq!(known, Known::at(8));

        for odd in [
            "",
            "ok",
            "{}",
            r#"{"revision":"9"}"#,
            r#"{"revision":9,"stale":true,"url":"file:///etc/passwd"}"#,
        ] {
            assert_eq!(known.answered(odd), None, "{odd}");
        }
    }

    fn page(name: &str, revision: u64, asked: u64) -> Page {
        Page {
            url: at(name),
            title: String::new(),
            session: "QUJD".to_owned(),
            revision,
            asked,
        }
    }

    fn at(name: &str) -> String {
        format!("https://{name}.example/")
    }

    fn to(name: &str, asked: bool) -> Follow {
        Follow {
            url: at(name),
            session: "QUJD".to_owned(),
            asked,
        }
    }

    #[test]
    fn a_newer_state_changed_leads_to_a_look_once_the_block_is_still() {
        let start = Instant::now();
        let ms = |ms: u64| start + Duration::from_millis(ms);
        let mut known = Known::at(3);
        known.changed(3, &at("a"), ms(0));
        assert!(!known.looks(false, ms(5000)));
        known.changed(4, &at("a"), ms(0));
        known.changed(5, &at("b"), ms(600));
        assert!(!known.looks(false, ms(1500)));
        assert!(known.looks(false, ms(1600)));
        assert!(!known.looks(false, ms(1700)));

        let there = known.looked(&page("b", 5, 0), false, ms(1700));
        assert_eq!(there, Some(Move::Follow(to("b", false))));
        assert_eq!(known.revision(), 5);
        assert_eq!(known.looked(&page("b", 5, 0), false, ms(1800)), None);
    }

    #[test]
    fn a_block_that_went_on_during_the_look_is_followed_to_where_it_stops() {
        let start = Instant::now();
        let ms = |ms: u64| start + Duration::from_millis(ms);
        let mut known = Known::at(3);
        known.changed(4, &at("a"), ms(0));
        assert!(known.looks(false, ms(1000)));
        known.changed(5, &at("b"), ms(1100));
        assert_eq!(known.looked(&page("a", 4, 0), false, ms(1200)), None);
        assert!(!known.looks(false, ms(2000)));
        assert!(known.looks(false, ms(2100)));
        let there = known.looked(&page("b", 5, 0), false, ms(2200));
        assert_eq!(there, Some(Move::Follow(to("b", false))));
    }

    #[test]
    fn a_title_that_never_stands_still_does_not_keep_a_window_from_following() {
        let start = Instant::now();
        let ms = |ms: u64| start + Duration::from_millis(ms);
        let mut known = Known::at(0);
        for tick in 1..=3 {
            known.changed(tick, &at("a"), ms(tick * 400));
        }
        assert!(known.looks(false, ms(1400)));
        known.changed(4, &at("a"), ms(1500));
        let there = known.looked(&page("a", 4, 0), false, ms(1600));
        assert_eq!(there, Some(Move::Follow(to("a", false))));
    }

    #[test]
    fn a_look_that_got_no_answer_is_tried_again() {
        let start = Instant::now();
        let secs = |secs: u64| start + Duration::from_secs(secs);
        let mut known = Known::at(0);
        known.changed(1, &at("a"), secs(0));
        assert!(known.looks(false, secs(1)));
        assert!(!known.looks(false, secs(4)));
        assert!(known.looks(false, secs(5)));
        assert!(!known.looks(false, secs(12)));
        assert!(known.looks(false, secs(13)));
    }

    #[test]
    fn ones_own_state_changed_leads_to_no_look_before_or_after_the_answer_to_the_report() {
        let now = Instant::now();
        let later = now + Duration::from_secs(60);
        let mut before = Known::at(3);
        before.changed(4, &at("a"), now);
        assert!(!before.looks(true, later));
        before.answered(r#"{"revision":4}"#);
        assert!(!before.looks(false, later));

        let mut after = Known::at(3);
        after.answered(r#"{"revision":4}"#);
        after.changed(4, &at("a"), now);
        assert!(!after.looks(false, later));

        let mut overtaken = Known::at(3);
        overtaken.changed(5, &at("b"), now);
        overtaken.answered(r#"{"revision":4}"#);
        assert!(overtaken.looks(false, later));
    }

    #[test]
    fn a_window_with_a_report_on_its_way_follows_no_look_and_looks_again_after_it() {
        let now = Instant::now();
        let later = now + Duration::from_secs(60);
        let mut known = Known::at(3);
        assert_eq!(known.looked(&page("b", 5, 0), true, now), None);
        assert_eq!(known.revision(), 3);
        known.answered(r#"{"revision":4}"#);
        assert!(known.looks(false, later));
        let mut covered = Known::at(3);
        assert_eq!(covered.looked(&page("b", 4, 0), true, now), None);
        covered.answered(r#"{"revision":5}"#);
        assert!(!covered.looks(false, later));
    }

    #[test]
    fn a_report_is_on_its_way_from_when_it_is_offered_until_it_is_taken() {
        let now = Instant::now();
        let mut pace = Pace::new(REPORT_EVERY);
        assert!(!pace.reporting());
        pace.offer("a");
        assert!(pace.reporting());
        let sent = pace.due(now).unwrap();
        assert!(pace.reporting());
        pace.failed(sent, now);
        assert!(pace.reporting());
        pace.due(now + Duration::from_secs(5)).unwrap();
        pace.taken();
        assert!(!pace.reporting());
    }

    #[test]
    fn after_a_gap_in_the_events_the_window_is_where_the_block_is() {
        let now = Instant::now();
        let after = |page: &Page| {
            let mut known = Known::at(4);
            let there = known.looked(page, false, now);
            assert_eq!(known, Known::at(page.revision.max(4)));
            assert_eq!(known.looked(page, false, now), None);
            there
        };
        assert_eq!(after(&page("a", 4, 4)), None);
        assert_eq!(after(&page("b", 5, 4)), Some(Move::Follow(to("b", false))));
        assert_eq!(after(&page("c", 6, 6)), Some(Move::Go(at("c"))));
        assert_eq!(after(&page("d", 7, 6)), Some(Move::Follow(to("d", true))));

        let mut reporting = Known::at(4);
        let there = reporting.looked(&page("c", 6, 6), true, now);
        assert_eq!(there, Some(Move::Go(at("c"))));
    }

    fn window_at(name: &str, reported: bool) -> Reporting {
        let mut window = Reporting::new(&at(name), reported);
        window.shown = true;
        window
    }

    #[test]
    fn a_window_that_followed_reports_nothing_until_it_is_used_and_then_again() {
        let mut window = window_at("a", false);
        assert!(says(&mut window, &at("a"), "A", "").is_some());
        assert_eq!(
            window.follow(to("b", false), 1, &at("a"), false),
            Some(to("b", false))
        );
        assert!(window.follows());
        assert_eq!(says(&mut window, &at("b"), "B", ""), None);
        assert_eq!(says(&mut window, &at("b-mobile"), "B", ""), None);

        window.used(&at("b-mobile"));
        assert!(!window.follows());
        assert_eq!(says(&mut window, &at("b-mobile"), "B (1)", ""), None);
        let next = says(&mut window, &at("c"), "C", "");
        assert_eq!(next, Some(report(&at("c"), "C", "")));
        let back = says(&mut window, &at("b-mobile"), "B", "");
        assert_eq!(back.unwrap().url, at("b-mobile"));
    }

    #[test]
    fn a_page_a_used_window_comes_back_to_is_reported_like_any_other() {
        let mut window = window_at("a", true);
        assert_eq!(says(&mut window, &at("b"), "B", ""), None);
        window.used(&at("b"));
        assert_eq!(says(&mut window, &at("a"), "A", ""), None);
        assert!(says(&mut window, &at("b"), "B", "").is_some());

        window.follow(to("c", false), 1, &at("b"), false);
        window.used(&at("c"));
        assert!(says(&mut window, &at("b"), "B", "").is_some());
    }

    #[test]
    fn a_title_or_history_is_told_only_by_the_window_whose_report_gave_the_address() {
        let mut one = window_at("a", false);
        let mut two = window_at("a", false);
        assert!(says(&mut one, &at("a"), "(1)", "").is_some());
        assert_eq!(two.follow(to("a", false), 0, &at("a"), false), None);
        two.used(&at("a"));
        assert_eq!(says(&mut two, &at("a"), "(2)", "QQ=="), None);
        assert!(says(&mut one, &at("a"), "(2)", "").is_some());
        assert!(says(&mut two, &at("b"), "B", "").is_some());
        assert_eq!(
            one.follow(to("a", false), 2, &at("a"), false),
            None,
            "a new title at the same address loads nothing"
        );
        assert_eq!(says(&mut one, &at("a"), "(3)", ""), None);
    }

    #[test]
    fn after_a_navigate_any_window_may_report_until_one_has() {
        for used in [false, true] {
            let mut window = window_at("a", true);
            if used {
                window.used(&at("a"));
            }
            window.went(&at("b"));
            assert!(says(&mut window, &at("b-mobile"), "B", "").is_some());

            window.went(&at("c"));
            window.follow(to("c", false), 1, &at("c"), true);
            assert_eq!(says(&mut window, &at("c-mobile"), "C", ""), None);
        }
        let mut fresh = window_at("a", false);
        assert!(says(&mut fresh, &at("a"), "A", "").is_some());
        let mut later = window_at("a", true);
        assert_eq!(says(&mut later, &at("a"), "A", ""), None);
    }

    #[test]
    fn a_load_the_user_started_ends_before_the_window_follows() {
        let mut window = window_at("a", true);
        window.used(&at("a"));
        assert_eq!(window.follow(to("b", false), 0, &at("c"), true), None);
        assert!(says(&mut window, &at("c"), "C", "").is_some());
        assert_eq!(window.waited(&at("c")), None);

        let mut stopped = window_at("a", true);
        stopped.used(&at("a"));
        assert_eq!(stopped.follow(to("b", false), 0, &at("a"), true), None);
        assert_eq!(says(&mut stopped, &at("a"), "A", ""), None);
        assert_eq!(stopped.waited(&at("a")), Some(to("b", false)));

        let mut idle = window_at("a", true);
        assert!(idle.follow(to("b", false), 0, &at("a"), true).is_some());
        let mut sent = window_at("a", true);
        sent.used(&at("a"));
        assert!(sent.follow(to("b", true), 0, &at("c"), true).is_some());
    }

    #[test]
    fn a_window_whose_landing_is_where_the_block_goes_next_loads_nothing() {
        let mut window = window_at("a", true);
        assert_eq!(says(&mut window, &at("a-mobile"), "A", ""), None);
        let same = window.follow(to("a", false), 0, &at("a-mobile"), false);
        assert_eq!(same, None);
        let there = window.follow(to("a-mobile", false), 0, &at("a-mobile"), false);
        assert_eq!(there, None);
    }

    /// Two windows of one block, each with its host and an engine that may
    /// land elsewhere than it was sent, and all that is on its way between them.
    mod every_order {
        use super::*;
        use std::collections::{HashSet, VecDeque};

        #[derive(Clone, Debug)]
        struct Side {
            lands: Option<&'static str>,
            known: Known,
            pace: Pace<(Report, u64)>,
            heard: u64,
            window: Reporting,
            uri: String,
            load: Option<String>,
            loads: u32,
            reports: VecDeque<(u64, Report)>,
            told: VecDeque<(Move, u64)>,
            events: VecDeque<(u64, String, bool)>,
            answers: VecDeque<String>,
            look: Option<Page>,
            loses: bool,
        }

        #[derive(Clone, Debug)]
        struct World {
            block: Page,
            sides: [Side; 2],
        }

        const ACTS: usize = 9;

        impl Side {
            fn new(lands: Option<&'static str>, now: Instant) -> Self {
                let mut pace = Pace::new(Duration::ZERO);
                pace.sent = Some(now);
                Side {
                    lands,
                    known: Known::at(1),
                    pace,
                    heard: 0,
                    window: window_at("start", true),
                    uri: at("start"),
                    load: None,
                    loads: 0,
                    reports: VecDeque::new(),
                    told: VecDeque::new(),
                    events: VecDeque::new(),
                    answers: VecDeque::new(),
                    look: None,
                    loses: false,
                }
            }

            /// Its events end once, and those on their way are lost.
            fn cut_off(self) -> Self {
                Side {
                    loses: true,
                    ..self
                }
            }

            fn browses(mut self, name: &str) -> Self {
                self.window.used(&self.uri);
                self.load = Some(at(name));
                self
            }

            fn go(&mut self, url: String) {
                self.told.push_back((Move::Go(url), self.heard));
            }

            fn obeys(&mut self, (told, heard): (Move, u64)) {
                let to = match told {
                    Move::Go(url) => {
                        self.window.went(&url);
                        Some(url)
                    }
                    Move::Follow(follow) => {
                        let uri = self.load.as_ref().unwrap_or(&self.uri);
                        let loading = self.load.is_some();
                        let to = self.window.follow(follow, heard, uri, loading);
                        to.map(|to| to.url)
                    }
                };
                self.sends(to);
            }

            fn sends(&mut self, to: Option<String>) {
                if to.is_some() {
                    self.loads += 1;
                    self.load = to;
                }
            }

            fn ends_load(&mut self, to: &str) {
                let to = to.replace("-wide", "").replace("-small", "");
                self.uri = match self.lands {
                    Some(kind) => to.replace(".example", &format!("-{kind}.example")),
                    None => to,
                };
                self.reports.extend(self.window.settled(&self.uri, "", ""));
                let waited = self.window.waited(&self.uri);
                self.sends(waited.map(|to| to.url));
            }
        }

        impl World {
            fn new(one: Side, two: Side) -> Self {
                World {
                    block: page("start", 1, 0),
                    sides: [one, two],
                }
            }

            fn says(&mut self, asked: bool) {
                let (revision, url) = (self.block.revision, self.block.url.clone());
                for side in &mut self.sides {
                    side.events.push_back((revision, url.clone(), asked));
                }
            }

            fn navigates(mut self, name: &str) -> Self {
                self.block.url = at(name);
                self.block.revision += 1;
                self.block.asked = self.block.revision;
                self.says(true);
                self.says(false);
                self
            }

            fn takes(&mut self, report: &Report, base: u64) -> String {
                if base < self.block.asked {
                    let (revision, url) = (self.block.revision, &self.block.url);
                    return json!({"revision": revision, "stale": true, "url": url}).to_string();
                }
                if self.block.url != report.url {
                    self.block.url.clone_from(&report.url);
                    self.block.revision += 1;
                    self.says(false);
                }
                json!({"revision": self.block.revision}).to_string()
            }

            fn act(&mut self, which: usize, act: usize, now: Instant) -> Option<()> {
                let block = self.block.clone();
                let side = &mut self.sides[which];
                match act {
                    0 => {
                        let (revision, url, asked) = side.events.pop_front()?;
                        if !asked {
                            side.known.changed(revision, &url, now);
                        } else if side.known.asked(Some(revision)) {
                            side.go(url);
                        }
                    }
                    1 => {
                        let answer = side.answers.pop_front()?;
                        side.pace.taken();
                        if let Some(url) = side.known.answered(&answer) {
                            side.go(url);
                        }
                    }
                    2 => {
                        if side.pace.away {
                            return None;
                        }
                        let (report, base) = side.pace.due(now)?;
                        let answer = self.takes(&report, base);
                        self.sides[which].answers.push_back(answer);
                    }
                    3 => {
                        let (number, report) = side.reports.pop_front()?;
                        side.heard = number;
                        side.pace.offer((report, side.known.revision()));
                    }
                    4 => {
                        let told = side.told.pop_front()?;
                        side.obeys(told);
                    }
                    5 => {
                        let due = side.known.heard.as_ref()?.look;
                        if side.look.is_some() || !side.known.looks(side.pace.reporting(), due) {
                            return None;
                        }
                        side.known.looks = 0;
                        side.known.heard.as_mut()?.look = now + STILL;
                        side.look = Some(block);
                    }
                    6 => {
                        let page = side.look.take()?;
                        let reporting = side.pace.reporting();
                        if let Some(told) = side.known.looked(&page, reporting, now) {
                            side.told.push_back((told, side.heard));
                        }
                    }
                    7 => {
                        let to = side.load.take()?;
                        side.ends_load(&to);
                    }
                    _ => {
                        if !std::mem::take(&mut side.loses) {
                            return None;
                        }
                        side.events.clear();
                        side.look = Some(block);
                    }
                }
                Some(())
            }
        }

        fn ends(start: World, now: Instant) -> Vec<World> {
            let (mut seen, mut open, mut ended) = (HashSet::new(), vec![start], Vec::new());
            while let Some(world) = open.pop() {
                if !seen.insert(format!("{world:?}")) {
                    continue;
                }
                let loads = world.sides.iter().map(|side| side.loads);
                assert!(loads.max() <= Some(4), "it goes on and on: {world:#?}");
                let mut last = true;
                for (which, act) in (0..2).flat_map(|w| (0..ACTS).map(move |act| (w, act))) {
                    let mut next = world.clone();
                    if next.act(which, act, now).is_some() {
                        last = false;
                        open.push(next);
                    }
                }
                if last {
                    ended.push(world);
                }
            }
            assert!(!ended.is_empty());
            ended
        }

        fn end_at_one_address(worlds: impl IntoIterator<Item = World>, now: Instant) {
            for world in worlds {
                for end in ends(world, now) {
                    let [one, two] = &end.sides;
                    let all = [&end.block.url, &one.uri, &two.uri];
                    assert!(all.iter().all(|url| *url == all[0]), "{end:#?}");
                }
            }
        }

        #[test]
        fn two_windows_that_report_at_the_same_time_end_at_the_same_address() {
            let now = Instant::now();
            let side = || Side::new(None, now);
            let worlds = [
                World::new(side().browses("a"), side().browses("b")),
                World::new(side().browses("a"), side()).navigates("b"),
                World::new(side().browses("a"), side().browses("b")).navigates("c"),
            ];
            end_at_one_address(worlds, now);
        }

        #[test]
        fn a_window_that_lost_events_ends_at_the_blocks_address() {
            let now = Instant::now();
            let side = || Side::new(None, now);
            let worlds = [
                World::new(side().cut_off(), side().browses("b")),
                World::new(side().cut_off(), side()).navigates("c"),
                World::new(side().cut_off(), side().browses("b")).navigates("c"),
                World::new(side().browses("a").cut_off(), side().browses("b")),
                World::new(side().browses("a").cut_off(), side().browses("b")).navigates("c"),
            ];
            end_at_one_address(worlds, now);
        }

        #[test]
        fn two_windows_whose_engines_redirect_differently_stop_after_one_round() {
            let now = Instant::now();
            let sides = || (Side::new(Some("wide"), now), Side::new(Some("small"), now));
            let (wide, small) = sides();
            for end in ends(World::new(wide.browses("a"), small), now) {
                assert_eq!(end.block.url, at("a-wide"));
                assert_eq!(end.sides[1].uri, at("a-small"));
                assert_eq!((end.sides[0].loads, end.sides[1].loads), (0, 1));
            }
            let (wide, small) = sides();
            for end in ends(World::new(wide, small).navigates("a"), now) {
                let [one, two] = &end.sides;
                assert_eq!((&one.uri, &two.uri), (&at("a-wide"), &at("a-small")));
                assert!(one.loads <= 2 && two.loads <= 2, "{end:#?}");
                assert!(end.block.revision <= 4, "{end:#?}");
            }
        }
    }

    #[test]
    fn ids_given_by_another_process_are_checked_before_they_reach_rex() {
        assert!(ids(None).sound());
        assert!(ids(Some("unix:///run/user/1000/rex/server.sock")).sound());
        assert!(!ids(Some("--config=/tmp/x")).sound());
        assert!(!ids(Some("")).sound());
        let mut odd = ids(None);
        odd.block = "block:7".to_owned();
        assert!(!odd.sound());
    }

    #[test]
    fn a_server_that_is_gone_is_looked_for_less_and_less_often() {
        let waits: Vec<u64> = (0..8).map(|tries| backoff(tries).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(backoff(u32::MAX).as_secs(), 30);
    }
}
