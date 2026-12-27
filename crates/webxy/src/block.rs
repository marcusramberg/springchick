use std::ffi::OsString;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use webxy_state::{HEX64, NO_CERTIFICATE};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use webxy_way::Pin;

pub const REX_ENV: &str = "WEBXY_REX";
pub const REX: &str = "rex";
pub const SERVER_ENV: &str = "REX_SERVER";

pub const CREATOR: &str = "com.fjordxy.web";
pub const FLAVOR: &str = "com.fjordxy.web.page";
const ASKED: &str = "navigate_asked";
pub const BLANK: &str = "about:blank";
pub const SESSION_MOST: usize = 1024 * 1024;
/// Rex refuses a request over 1024 KiB.
pub const SESSION_SENT: usize = 900 * 1024;
pub const URL_MOST: usize = 8192;
pub const REPORT_EVERY: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Ids {
    pub block: String,
    pub session: String,
    pub server: Option<String>,
}

impl Ids {
    pub fn sound(&self) -> bool {
        let server = self.server.as_deref();
        id("block", &self.block).is_some()
            && id("session", &self.session).is_some()
            && server.is_none_or(|s| !s.is_empty() && !s.starts_with('-'))
    }

    pub fn stream(&self) -> (Option<String>, String) {
        (self.server.clone(), self.session.clone())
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

pub fn id(kind: &str, text: &str) -> Option<String> {
    let rest = text.strip_prefix(kind)?.strip_prefix(':')?;
    uuid(rest).then(|| text.to_owned())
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
    let call = ["block", "call", "-s", &ids.session, "-b", &ids.block];
    with(with(rex(program, ids), &call), &[method, "{}"])
}

/// A report can be longer than an argument may be, and other users can
/// read arguments with `ps`.
pub fn tells(program: &str, ids: &Ids, method: &str) -> Vec<String> {
    let call = ["block", "call", "-s", &ids.session, "-b", &ids.block];
    with(with(rex(program, ids), &call), &[method, "-"])
}

pub fn follows(program: &str, ids: &Ids) -> Vec<String> {
    with(rex(program, ids), &["events", "-s", &ids.session, "--json"])
}

pub fn forwards(program: &str, ids: &Ids, port: u16, on: Option<u16>) -> Vec<String> {
    let on = on.map(|port| format!("--port={port}"));
    let mut open = vec!["forward", "open", "--url-only"];
    open.extend(on.as_deref());
    open.extend(["--session", &ids.session]);
    with(
        with(rex(program, ids), &open),
        &[&format!("127.0.0.1:{port}")],
    )
}

pub fn copies(program: &str, ids: &Ids, from: &str, to: &str) -> Vec<String> {
    with(rex(program, ids), &["cp", from, &format!(":{to}")])
}

/// `rex api call` attaches to the session named in the arguments.
pub fn adds(program: &str, ids: &Ids, url: Option<&str>) -> Vec<String> {
    let options = url.map_or_else(|| json!({}), |url| json!({ "url": url }));
    let args = json!({
        "session_id": ids.session,
        "layout": { "block": { "flavor": FLAVOR, "label": "web", "options": options } },
    });
    let call = ["api", "call", "session.new_window", &args.to_string()];
    with(rex(program, ids), &call)
}

pub fn added(answer: &str) -> Result<String, String> {
    let value: Value = serde_json::from_str(answer.trim()).unwrap_or_default();
    let made = match value["block_ids"].as_array().map(Vec::as_slice) {
        Some([one]) => one.as_str().and_then(|made| id("block", made)),
        _ => None,
    };
    made.ok_or_else(|| "the session did not say which page it made".to_owned())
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
    made.and_then(|made| id("block", made))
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

/// The same rule as `socket_path` in `sc-ipc`.
pub fn springchick_socket(var: impl Fn(&str) -> Option<OsString>) -> PathBuf {
    let named = |name: &str| var(name).filter(|value| !value.is_empty());
    if let Some(path) = named("SPRINGCHICK_IPC_SOCK").or_else(|| named("SPRINGCHICK_DEBUG_SOCK")) {
        return path.into();
    }
    let runtime = named("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into());
    PathBuf::from(runtime).join("springchick-ipc.sock")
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
    Go { url: String, revision: Option<u64> },
    Closed,
}

pub fn event(line: &str, ids: &Ids) -> Option<(String, Event)> {
    let outer: Value = serde_json::from_str(line.trim()).ok()?;
    let inner = if outer["type"] == "session_event" {
        let session = &outer["payload"]["session_id"];
        if !session.is_null() && session != ids.session.as_str() {
            return None;
        }
        &outer["payload"]["event"]
    } else {
        &outer
    };
    let payload = &inner["payload"];
    let block = id("block", payload["block_id"].as_str()?)?;
    let event = match inner["type"].as_str()? {
        "block_closed" => Event::Closed,
        "block_event" if payload["creator_name"] == CREATOR && payload["name"] == ASKED => {
            let asked = &payload["payload"];
            Event::Go {
                url: asked["url"].as_str().and_then(page_url)?,
                revision: asked["revision"].as_u64(),
            }
        }
        _ => return None,
    };
    Some((block, event))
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Known(pub u64);

impl Known {
    fn learns(&mut self, revision: u64) -> bool {
        let news = revision > self.0;
        self.0 = self.0.max(revision);
        news
    }

    pub fn asked(&mut self, revision: Option<u64>) -> bool {
        revision.is_none_or(|revision| self.learns(revision))
    }

    pub fn answered(&mut self, answer: &str) -> Option<String> {
        let value = object(answer, "report").ok()?;
        let news = self.learns(value["revision"].as_u64()?);
        let stale = value["stale"] == true;
        (stale && news)
            .then(|| value["url"].as_str().and_then(page_url))
            .flatten()
    }

    pub fn caught_up(&mut self, page: &Page) -> Option<String> {
        let missed = page.asked > self.0;
        self.learns(page.revision.max(page.asked));
        missed.then(|| page.url.clone())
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

#[derive(Default)]
pub struct Reporting {
    shown: bool,
    failed: Option<String>,
    last: Option<Report>,
}

impl Reporting {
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

    pub fn settled(&mut self, uri: &str, title: &str, session: &str) -> Option<Report> {
        let url = reported_url(uri, self.failed.as_deref())?;
        if (url == BLANK && !self.shown) || url.len() > URL_MOST {
            return None;
        }
        self.shown = true;
        let report = Report {
            url,
            title: one_line(title),
            session: session.to_owned(),
        };
        if self.last.as_ref() == Some(&report) {
            return None;
        }
        self.last = Some(report.clone());
        Some(report)
    }
}

pub struct Pace<T> {
    every: Duration,
    sent: Option<Instant>,
    waiting: Option<T>,
    again: Option<Instant>,
    failed: u32,
}

impl<T> Pace<T> {
    pub fn new(every: Duration) -> Self {
        Pace {
            every,
            sent: None,
            waiting: None,
            again: None,
            failed: 0,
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
        self.waiting.take()
    }

    pub fn taken(&mut self) {
        self.failed = 0;
    }

    pub fn failed(&mut self, report: T, now: Instant) -> bool {
        if self.waiting.is_none() {
            self.waiting = Some(report);
            self.again = Some(now + backoff(self.failed));
        }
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
    const SESSION: &str = "session:7c9e6679-7425-40de-944b-e07fc1f90ae7";

    fn ids(server: Option<&str>) -> Ids {
        Ids {
            block: BLOCK.to_owned(),
            session: SESSION.to_owned(),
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
    fn an_id_is_its_kind_and_a_uuid() {
        assert_eq!(id("block", BLOCK).as_deref(), Some(BLOCK));
        assert_eq!(id("session", SESSION).as_deref(), Some(SESSION));
        assert_eq!(id("block", SESSION), None);
        assert_eq!(id("block", "block:c2a9f3"), None);
        assert_eq!(id("block", &BLOCK[6..]), None);
        assert_eq!(id("block", &format!("{BLOCK} -S evil")), None);
        assert_eq!(id("block", &BLOCK.replace('a', "g")), None);
        assert_eq!(
            id("block", "block:0f8fad5bd9cb-469f-a165-70867728950e-"),
            None
        );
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
    fn a_new_page_is_asked_of_the_session_as_a_window_of_its_own() {
        let server = "unix:///run/user/1000/rex/server.sock";
        let args = format!(
            "{{\"layout\":{{\"block\":{{\"flavor\":\"com.fjordxy.web.page\",\
             \"label\":\"web\",\"options\":{{}}}}}},\"session_id\":\"{SESSION}\"}}"
        );
        assert_eq!(
            adds("rex", &ids(Some(server)), None),
            [
                "rex",
                "-S",
                server,
                "--autostart=false",
                "api",
                "call",
                "session.new_window",
                &args
            ]
        );
        let local = adds("/opt/rex", &ids(None), None);
        assert_eq!(local[..2], ["/opt/rex", "--autostart=false"]);
        assert_eq!(local.len(), 6);
    }

    #[test]
    fn nothing_of_the_window_that_asks_for_a_new_page_goes_along() {
        for server in [None, Some("https://box:7443")] {
            let line = adds("rex", &ids(server), None);
            assert!(!line.iter().any(|part| part.contains(BLOCK)));
            let args: Value = serde_json::from_str(line.last().unwrap()).unwrap();
            assert_eq!(args["layout"]["block"]["options"], json!({}));
        }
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
    fn the_page_a_session_made_is_the_one_block_of_its_answer() {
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
    fn a_springchick_is_looked_for_where_its_clients_look() {
        let at = |set: &[(&str, &str)]| {
            springchick_socket(|name| {
                let found = set.iter().find(|(known, _)| *known == name);
                found.map(|(_, value)| OsString::from(value))
            })
        };
        let run = ("XDG_RUNTIME_DIR", "/run/user/1000");
        let there = PathBuf::from("/run/user/1000/springchick-ipc.sock");
        assert_eq!(at(&[run]), there);
        assert_eq!(
            at(&[run, ("SPRINGCHICK_IPC_SOCK", "/a/b.sock")]),
            PathBuf::from("/a/b.sock")
        );
        assert_eq!(
            at(&[run, ("SPRINGCHICK_DEBUG_SOCK", "/c.sock")]),
            PathBuf::from("/c.sock")
        );
        assert_eq!(at(&[run, ("SPRINGCHICK_IPC_SOCK", "")]), there);
        assert_eq!(at(&[]), PathBuf::from("/tmp/springchick-ipc.sock"));
    }

    #[test]
    fn a_method_without_arguments_is_called_on_the_block_of_the_session() {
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
                SESSION,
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
                SESSION,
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
                SESSION,
                "-b",
                BLOCK,
                "report",
                "-"
            ]
        );
    }

    #[test]
    fn the_sessions_events_are_followed_as_json() {
        assert_eq!(
            follows("rex", &ids(None)),
            [
                "rex",
                "--autostart=false",
                "events",
                "-s",
                SESSION,
                "--json"
            ]
        );
    }

    #[test]
    fn a_forward_goes_to_the_proxys_port_on_the_servers_loopback() {
        assert_eq!(
            forwards("rex", &ids(Some("https://box:7443")), 7298, None),
            [
                "rex",
                "-S",
                "https://box:7443",
                "--autostart=false",
                "forward",
                "open",
                "--url-only",
                "--session",
                SESSION,
                "127.0.0.1:7298"
            ]
        );
        let again = forwards("rex", &ids(None), 7298, Some(41000));
        assert_eq!(
            again[2..],
            [
                "forward",
                "open",
                "--url-only",
                "--port=41000",
                "--session",
                SESSION,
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

    fn asked(session: &str, block: &str, creator: &str, name: &str, url: &str) -> String {
        json!({"type": "session_event", "payload": {"session_id": session, "event": {
            "type": "block_event", "payload": {"block_id": block, "creator_name": creator,
                "name": name, "payload": {"url": url, "revision": 4}}}}})
        .to_string()
    }

    #[test]
    fn the_page_goes_where_its_block_was_asked_to() {
        let line = asked(
            SESSION,
            BLOCK,
            CREATOR,
            "navigate_asked",
            "https://example.com/",
        );
        let go = |url: &str| {
            let (url, revision) = (url.to_owned(), Some(4));
            Some((BLOCK.to_owned(), Event::Go { url, revision }))
        };
        assert_eq!(event(&line, &ids(None)), go("https://example.com/"));
        let blank = asked(SESSION, BLOCK, CREATOR, "navigate_asked", "about:blank");
        assert_eq!(event(&blank, &ids(None)), go(BLANK));
    }

    #[test]
    fn what_was_asked_in_another_session_or_by_another_kind_is_not_obeyed() {
        let other = "block:11111111-2222-3333-4444-555555555555";
        let elsewhere = "session:11111111-2222-3333-4444-555555555555";
        let url = "https://example.com/";
        let me = ids(None);
        let theirs = event(&asked(SESSION, other, CREATOR, "navigate_asked", url), &me);
        assert_eq!(theirs.map(|(block, _)| block).as_deref(), Some(other));
        assert_eq!(
            event(
                &asked(SESSION, "block:7", CREATOR, "navigate_asked", url),
                &me
            ),
            None
        );
        assert_eq!(
            event(
                &asked(elsewhere, BLOCK, CREATOR, "navigate_asked", url),
                &me
            ),
            None
        );
        assert_eq!(
            event(
                &asked(SESSION, BLOCK, "com.evil", "navigate_asked", url),
                &me
            ),
            None
        );
        assert_eq!(
            event(&asked(SESSION, BLOCK, CREATOR, "reported", url), &me),
            None
        );
        let file = asked(
            SESSION,
            BLOCK,
            CREATOR,
            "navigate_asked",
            "file:///etc/passwd",
        );
        assert_eq!(event(&file, &me), None);
        let script = asked(
            SESSION,
            BLOCK,
            CREATOR,
            "navigate_asked",
            "javascript:alert(1)",
        );
        assert_eq!(event(&script, &me), None);
    }

    #[test]
    fn a_blocks_state_changed_teaches_its_window_no_revision() {
        let changed = asked(
            SESSION,
            BLOCK,
            CREATOR,
            "state_changed",
            "https://example.com/",
        );
        assert_eq!(event(&changed, &ids(None)), None);
    }

    #[test]
    fn a_closed_block_is_named_whether_or_not_the_event_is_wrapped() {
        let closed = json!({"type": "session_event", "payload": {"session_id": SESSION, "event": {
            "type": "block_closed", "payload": {"block_id": BLOCK}}}})
        .to_string();
        let it = Some((BLOCK.to_owned(), Event::Closed));
        assert_eq!(event(&closed, &ids(None)), it);
        let bare = json!({"type": "block_closed", "payload": {"block_id": BLOCK}}).to_string();
        assert_eq!(event(&bare, &ids(None)), it);
    }

    #[test]
    fn a_line_that_is_no_event_means_nothing() {
        let me = ids(None);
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
            assert_eq!(event(line, &me), None, "{line}");
        }
        let unnamed = json!({"type": "block_event", "payload": {"block_id": BLOCK,
            "creator_name": CREATOR, "name": "navigate_asked", "payload": {}}});
        assert_eq!(event(&unnamed.to_string(), &me), None);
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

    #[test]
    fn the_empty_page_is_not_reported_over_the_blocks_page_as_the_window_starts() {
        let mut reporting = Reporting::default();
        assert_eq!(reporting.settled(BLANK, "", ""), None);
        assert_eq!(reporting.settled(BLANK, "", "QUJD"), None);
        let first = reporting.settled("https://example.com/a", "A", "QUJD");
        assert_eq!(first, Some(report("https://example.com/a", "A", "QUJD")));
        assert_eq!(
            reporting.settled(BLANK, "", "QUJE"),
            Some(report(BLANK, "", "QUJE"))
        );
    }

    #[test]
    fn a_page_is_reported_once_and_not_again_until_it_changes() {
        let mut reporting = Reporting::default();
        assert_eq!(reporting.settled(BLANK, "", ""), None);
        let there = reporting.settled("https://example.com/", "Example", "QQ==");
        assert!(there.is_some());
        assert_eq!(
            reporting.settled("https://example.com/", "Example", "QQ=="),
            None
        );
        let renamed = reporting.settled("https://example.com/", "Example (2)", "QQ==");
        assert_eq!(renamed.unwrap().title, "Example (2)");
        let titled = reporting.settled("https://example.com/", "two\nlines", "QQ==");
        assert_eq!(titled.unwrap().title, "two lines");
        let long = format!("https://example.com/{}", "a".repeat(URL_MOST));
        assert_eq!(reporting.settled(&long, "Long", "QQ=="), None);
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
            reporting.settled(BLANK, "Problem loading page", ""),
            Some(report(failing, "Problem loading page", ""))
        );
        reporting.began("https://up.example/");
        assert_eq!(
            reporting
                .settled("https://up.example/", "Up", "")
                .unwrap()
                .url,
            "https://up.example/"
        );
        assert_eq!(reporting.settled(BLANK, "", "").unwrap().url, BLANK);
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
        let mut known = Known(3);
        assert_eq!(known.answered(r#"{"revision":4}"#), None);
        assert_eq!(known, Known(4));
        assert_eq!(known.answered(stale).as_deref(), Some("https://b.example/"));
        assert_eq!(known, Known(6));
        assert_eq!(known.answered(stale), None);
        assert!(!known.asked(Some(6)));
        assert!(known.asked(Some(8)));
        assert_eq!(
            known.answered(r#"{"revision":8,"stale":true,"url":"https://c.example/"}"#),
            None
        );
        assert!(known.asked(None));
        assert_eq!(known, Known(8));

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

    #[test]
    fn a_window_goes_where_it_was_asked_to_while_it_heard_nothing() {
        let page = |revision, asked| Page {
            url: "https://b.example/".to_owned(),
            title: String::new(),
            session: String::new(),
            revision,
            asked,
        };
        let mut known = Known(4);
        assert_eq!(known.caught_up(&page(4, 4)), None);
        assert_eq!(known.caught_up(&page(5, 4)), None);
        assert_eq!(known, Known(5));
        let there = known.caught_up(&page(7, 6));
        assert_eq!(there.as_deref(), Some("https://b.example/"));
        assert_eq!(known, Known(7));
        assert_eq!(known.caught_up(&page(7, 6)), None);
        assert!(known.asked(Some(9)));
        assert_eq!(known.caught_up(&page(8, 8)), None);
        assert_eq!(known, Known(9));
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
        let mut odd = ids(None);
        odd.session = BLOCK.to_owned();
        assert!(!odd.sound());
        assert_eq!(ids(None).stream(), (None, SESSION.to_owned()));
    }

    #[test]
    fn a_server_that_is_gone_is_looked_for_less_and_less_often() {
        let waits: Vec<u64> = (0..8).map(|tries| backoff(tries).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(backoff(u32::MAX).as_secs(), 30);
    }
}
