//! One block's page: what it shows and what may change it. Nothing here
//! touches a file or a pipe.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The page a block shows when it was given none.
pub const BLANK: &str = "about:blank";
/// The longest address, in bytes.
pub const URL_MAX: usize = 8192;
/// The longest back/forward list a window may leave here, in bytes.
pub const SESSION_MAX: usize = 1 << 20;
/// A longer title is cut to this many bytes.
pub const TITLE_MAX: usize = 1024;

/// What a plugin says for a client to be told `bad_request`. A plugin's own
/// `bad_request` reaches the client as `internal` (rex 1.0.2); `not_found`,
/// `conflict` and `internal` pass as they are.
pub const BAD: &str = "invalid_input";

/// A request this plugin turns down, in the codes a Rex server passes on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub code: &'static str,
    pub message: String,
}

impl Refusal {
    pub fn bad(message: impl Into<String>) -> Self {
        Refusal {
            code: BAD,
            message: message.into(),
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Refusal {
            code: "not_found",
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Refusal {
            code: "internal",
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    pub url: String,
    #[serde(default)]
    pub title: String,
    /// WebKit's back/forward list as the window serialised it, in base64.
    /// Opaque here.
    #[serde(default)]
    pub session: String,
    #[serde(default)]
    pub revision: u64,
    /// The revision of the last `navigate`, 0 when there was none. A report
    /// made from before it does not know where the page was asked to go.
    #[serde(default)]
    pub asked: u64,
}

/// What a block tells the session's clients.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The page is now this. Never carries the session.
    StateChanged {
        url: String,
        title: String,
        revision: u64,
    },
    /// Someone asked the page to go somewhere; its window should.
    NavigateAsked { url: String, revision: u64 },
}

impl Event {
    pub fn name(&self) -> &'static str {
        match self {
            Event::StateChanged { .. } => "state_changed",
            Event::NavigateAsked { .. } => "navigate_asked",
        }
    }

    pub fn payload(&self) -> Value {
        match self {
            Event::StateChanged {
                url,
                title,
                revision,
            } => json!({"url": url, "title": title, "revision": revision}),
            Event::NavigateAsked { url, revision } => json!({"url": url, "revision": revision}),
        }
    }
}

/// What a call did: its answer, what to tell the session, and whether the
/// page is to be written down again.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub result: Value,
    pub events: Vec<Event>,
    pub changed: bool,
}

/// An address a page may be sent to: `about:blank`, or one of `http://` or
/// `https://`.
pub fn address(value: Option<&Value>) -> Result<String, Refusal> {
    let Some(value) = value else {
        return Err(Refusal::bad("url is required"));
    };
    let Some(url) = value.as_str() else {
        return Err(Refusal::bad("url must be a string"));
    };
    if url.len() > URL_MAX {
        return Err(Refusal::bad(format!(
            "url is {} bytes, more than {URL_MAX}",
            url.len()
        )));
    }
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"));
    let whole = rest.is_some_and(|rest| !rest.is_empty())
        && !url.bytes().any(|b| b.is_ascii_control() || b == b' ');
    if url == BLANK || whole {
        Ok(url.to_owned())
    } else {
        Err(Refusal::bad(
            "url must be about:blank or start with http:// or https://",
        ))
    }
}

/// A member that may be left out, and is text when it is not.
fn text<'a>(args: &'a Value, name: &str) -> Result<Option<&'a str>, Refusal> {
    match args.get(name) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(_) => Err(Refusal::bad(format!("{name} must be a string"))),
    }
}

/// Base64 as the window writes it: the standard alphabet, in fours, with
/// `=` only as the last one or two. Empty is none. The blob is not decoded:
/// it may be a megabyte, and only the window reads it.
fn session_ok(session: &str) -> bool {
    let bytes = session.as_bytes();
    let padding = bytes
        .iter()
        .rev()
        .take(2)
        .take_while(|&&b| b == b'=')
        .count();
    bytes.len().is_multiple_of(4)
        && bytes[..bytes.len() - padding]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
}

fn cut(title: &str) -> &str {
    let mut end = title.len().min(TITLE_MAX);
    while !title.is_char_boundary(end) {
        end -= 1;
    }
    &title[..end]
}

impl Page {
    /// The page of a new block. The server does not hold the options to
    /// their schema, so this does.
    pub fn create(options: &Value) -> Result<Page, Refusal> {
        let url = match options {
            Value::Null => BLANK.to_owned(),
            Value::Object(members) => {
                if let Some(other) = members.keys().find(|name| *name != "url") {
                    return Err(Refusal::bad(format!(
                        "unknown option {other}: a web page takes url only"
                    )));
                }
                match members.get("url") {
                    None => BLANK.to_owned(),
                    given => address(given)?,
                }
            }
            _ => return Err(Refusal::bad("the options must be an object")),
        };
        Ok(Page {
            url,
            title: String::new(),
            session: String::new(),
            revision: 0,
            asked: 0,
        })
    }

    pub fn state(&self) -> Value {
        json!({
            "url": self.url,
            "title": self.title,
            "session": self.session,
            "revision": self.revision,
            "asked": self.asked,
        })
    }

    fn changed(&self) -> Event {
        Event::StateChanged {
            url: self.url.clone(),
            title: self.title.clone(),
            revision: self.revision,
        }
    }

    /// The window says what the page now is. A title left out stays while
    /// the address does, and is forgotten with it; a session left out stays.
    /// `base` is the revision the window last knew: a report from before the
    /// last `navigate` is stale, takes nothing and is told the address.
    pub fn report(&mut self, args: &Value) -> Result<Outcome, Refusal> {
        // What is stored here is what another window opens, so it is held to
        // the same rule as what is asked for.
        let url = address(args.get("url"))?;
        let base = match args.get("base") {
            None => None,
            Some(base) => Some(
                base.as_u64()
                    .ok_or_else(|| Refusal::bad("base must be a revision"))?,
            ),
        };
        let title = match text(args, "title")? {
            Some(title) => cut(title),
            None if url == self.url => self.title.as_str(),
            None => "",
        };
        let session = text(args, "session")?.unwrap_or(&self.session);
        if session.len() > SESSION_MAX {
            return Err(Refusal::bad(format!(
                "session is {} bytes, more than {SESSION_MAX}",
                session.len()
            )));
        }
        if !session_ok(session) {
            return Err(Refusal::bad("session must be base64"));
        }
        if base.is_some_and(|base| base < self.asked) {
            return Ok(Outcome {
                result: json!({"revision": self.revision, "stale": true, "url": self.url}),
                events: Vec::new(),
                changed: false,
            });
        }
        if url == self.url && title == self.title && session == self.session {
            return Ok(Outcome {
                result: json!({"revision": self.revision}),
                events: Vec::new(),
                changed: false,
            });
        }
        let (title, session) = (title.to_owned(), session.to_owned());
        self.url = url;
        self.title = title;
        self.session = session;
        self.revision += 1;
        Ok(Outcome {
            result: json!({"revision": self.revision}),
            events: vec![self.changed()],
            changed: true,
        })
    }

    /// Someone asks the page to go somewhere. Asking for the address it has
    /// counts too: the window is told again.
    pub fn navigate(&mut self, args: &Value) -> Result<Outcome, Refusal> {
        self.url = address(args.get("url"))?;
        self.title.clear();
        self.revision += 1;
        self.asked = self.revision;
        let asked = Event::NavigateAsked {
            url: self.url.clone(),
            revision: self.revision,
        };
        Ok(Outcome {
            result: json!({"revision": self.revision}),
            events: vec![asked, self.changed()],
            changed: true,
        })
    }

    /// A method of the block, but for `proxy`, which is not the page's.
    pub fn call(&mut self, method: &str, args: &Value) -> Result<Outcome, Refusal> {
        match method {
            "state" => Ok(Outcome {
                result: self.state(),
                events: Vec::new(),
                changed: false,
            }),
            "report" => self.report(args),
            "navigate" => self.navigate(args),
            other => Err(Refusal::not_found(format!(
                "a web page has no method {other}"
            ))),
        }
    }

    /// The page as it is written down, in a snapshot and in the state folder.
    pub fn kept(&self) -> String {
        self.state().to_string()
    }

    /// A page read back. One that could not have been written is not one.
    pub fn from_kept(text: &str) -> Option<Page> {
        let page: Page = serde_json::from_str(text).ok()?;
        let sane = page.url.len() <= URL_MAX
            && page.session.len() <= SESSION_MAX
            && session_ok(&page.session);
        sane.then_some(page)
    }
}

/// The page a block returns as: the newer of what the server's snapshot
/// holds and what this plugin last wrote itself, which is ahead after a
/// crash. Without either, the page it was made with.
pub fn restored(snapshot: Option<Page>, written: Option<Page>, options: &Value) -> Page {
    let kept = match (snapshot, written) {
        (Some(snapshot), Some(written)) if written.revision >= snapshot.revision => Some(written),
        (Some(snapshot), _) => Some(snapshot),
        (None, written) => written,
    };
    kept.or_else(|| Page::create(options).ok())
        .unwrap_or_else(|| Page::create(&Value::Null).expect("a blank page"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(url: &str) -> Page {
        Page::create(&json!({"url": url})).unwrap()
    }

    #[test]
    fn a_block_made_without_an_address_is_blank() {
        for options in [json!({}), Value::Null] {
            let page = Page::create(&options).unwrap();
            assert_eq!(
                page.state(),
                json!({"url": "about:blank", "title": "", "session": "", "revision": 0, "asked": 0})
            );
        }
        assert_eq!(page("https://example.org/").url, "https://example.org/");
        assert_eq!(page("http://localhost:8000").url, "http://localhost:8000");
        assert_eq!(page("about:blank").url, "about:blank");
    }

    #[test]
    fn options_that_are_not_a_web_address_are_refused_in_words() {
        let refused = |options: Value| {
            let refusal = Page::create(&options).unwrap_err();
            assert_eq!(refusal.code, BAD);
            refusal.message
        };
        assert_eq!(refused(json!({"url": 7})), "url must be a string");
        assert_eq!(refused(json!({"url": null})), "url must be a string");
        for url in [
            "",
            "example.org",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "about:config",
            "https://",
            "HTTPS://example.org/",
            "https://example.org/a b",
            "https://example.org/\n",
        ] {
            assert_eq!(
                refused(json!({"url": url})),
                "url must be about:blank or start with http:// or https://",
                "{url:?}"
            );
        }
        assert_eq!(
            refused(json!({"address": "https://example.org/"})),
            "unknown option address: a web page takes url only"
        );
        assert_eq!(refused(json!("x")), "the options must be an object");
    }

    #[test]
    fn an_address_may_be_8192_bytes_and_no_more() {
        let most = format!("https://{}", "a".repeat(URL_MAX - 8));
        assert_eq!(most.len(), URL_MAX);
        assert!(Page::create(&json!({"url": most})).is_ok());
        let over = format!("{most}a");
        let refusal = Page::create(&json!({"url": over})).unwrap_err();
        assert_eq!(refusal.message, "url is 8193 bytes, more than 8192");
        let mut page = page("about:blank");
        assert!(page.navigate(&json!({"url": over})).is_err());
        assert!(page.report(&json!({"url": over})).is_err());
        assert_eq!(page.revision, 0);
    }

    #[test]
    fn a_report_is_stored_and_told_without_its_session() {
        let mut page = page("about:blank");
        let outcome = page
            .report(&json!({"url": "https://example.org/", "title": "Example", "session": "AAEC"}))
            .unwrap();
        assert_eq!(outcome.result, json!({"revision": 1}));
        assert!(outcome.changed);
        assert_eq!(
            outcome.events,
            [Event::StateChanged {
                url: "https://example.org/".into(),
                title: "Example".into(),
                revision: 1
            }]
        );
        assert_eq!(outcome.events[0].name(), "state_changed");
        assert_eq!(
            outcome.events[0].payload(),
            json!({"url": "https://example.org/", "title": "Example", "revision": 1})
        );
        assert_eq!(
            page.state(),
            json!({"url": "https://example.org/", "title": "Example", "session": "AAEC", "revision": 1, "asked": 0})
        );
    }

    #[test]
    fn a_report_of_what_is_stored_changes_and_tells_nothing() {
        let mut page = page("about:blank");
        let said = json!({"url": "https://example.org/", "title": "Example", "session": "AAEC"});
        page.report(&said).unwrap();
        for again in [said, json!({"url": "https://example.org/"})] {
            let outcome = page.report(&again).unwrap();
            assert_eq!(outcome.result, json!({"revision": 1}));
            assert!(outcome.events.is_empty());
            assert!(!outcome.changed);
        }
        assert_eq!(page.revision, 1);
    }

    #[test]
    fn each_part_of_a_report_counts_as_a_change() {
        let mut page = page("https://example.org/");
        let at = "https://example.org/";
        page.report(&json!({"url": at, "title": "One"})).unwrap();
        assert_eq!((page.revision, page.title.as_str()), (1, "One"));
        page.report(&json!({"url": at, "session": "AAEC"})).unwrap();
        assert_eq!((page.revision, page.title.as_str()), (2, "One"));
        assert_eq!(page.session, "AAEC");
        page.report(&json!({"url": at, "title": ""})).unwrap();
        assert_eq!((page.revision, page.title.as_str()), (3, ""));
        assert_eq!(page.session, "AAEC");
    }

    #[test]
    fn a_title_left_out_goes_with_the_address_it_was_of() {
        let mut page = page("https://example.org/");
        page.report(&json!({"url": "https://example.org/", "title": "One", "session": "AAEC"}))
            .unwrap();
        page.report(&json!({"url": "https://example.org/two"}))
            .unwrap();
        assert_eq!(page.title, "");
        assert_eq!(page.session, "AAEC");
        assert_eq!(page.revision, 2);
    }

    #[test]
    fn a_report_is_held_to_the_addresses_that_may_be_asked_for() {
        let mut page = page("https://example.org/");
        let before = page.clone();
        for url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,hello",
        ] {
            let refusal = page
                .report(&json!({"url": url, "title": "x", "session": "AAEC"}))
                .unwrap_err();
            assert_eq!(refusal.code, BAD, "{url}");
            assert_eq!(
                refusal.message,
                "url must be about:blank or start with http:// or https://"
            );
            // A refusal carries no events, and nothing moved.
            assert_eq!(page, before);
        }
        for url in ["about:blank", "https://example.org/two"] {
            assert!(page.report(&json!({"url": url})).unwrap().changed);
        }
    }

    #[test]
    fn a_session_is_well_formed_base64_of_the_standard_alphabet() {
        // "", "f", "fo", "foo", "foobar" and three bytes of high bits.
        for good in ["", "Zg==", "Zm8=", "Zm9v", "Zm9vYmFy", "+/+/"] {
            assert!(session_ok(good), "{good:?}");
        }
        for bad in [
            "Z", "Zg", "Zm8", "Zm9vY", "Zg=", "Z===", "====", "=Zm9", "Zg==Zm9v", "Zm=v", "-_-_",
            "+/-_", "Zm9\n",
        ] {
            assert!(!session_ok(bad), "{bad:?}");
            let mut page = page("about:blank");
            let refusal = page
                .report(&json!({"url": "https://a/", "session": bad}))
                .unwrap_err();
            assert_eq!(refusal.message, "session must be base64");
            assert_eq!(page.revision, 0);
        }
    }

    #[test]
    fn a_report_that_is_not_text_or_too_large_is_refused_whole() {
        let mut page = page("about:blank");
        let refused = |page: &mut Page, args: Value| {
            let refusal = page.report(&args).unwrap_err();
            assert_eq!(refusal.code, BAD);
            refusal.message
        };
        assert_eq!(refused(&mut page, json!({})), "url is required");
        assert_eq!(
            refused(&mut page, json!({"url": 1})),
            "url must be a string"
        );
        assert_eq!(
            refused(&mut page, json!({"url": "about:blank", "title": 1})),
            "title must be a string"
        );
        assert_eq!(
            refused(&mut page, json!({"url": "about:blank", "session": null})),
            "session must be a string"
        );
        assert_eq!(
            refused(
                &mut page,
                json!({"url": "https://a/", "session": "not base64!"})
            ),
            "session must be base64"
        );
        let over = "A".repeat(SESSION_MAX + 1);
        assert_eq!(
            refused(&mut page, json!({"url": "https://a/", "session": over})),
            "session is 1048577 bytes, more than 1048576"
        );
        assert_eq!(page, Page::create(&Value::Null).unwrap());
        let most = "A".repeat(SESSION_MAX);
        assert!(page
            .report(&json!({"url": "https://a/", "session": most}))
            .is_ok());
    }

    #[test]
    fn a_long_title_is_cut_between_characters() {
        let mut page = page("about:blank");
        let title = "å".repeat(TITLE_MAX);
        page.report(&json!({"url": "about:blank", "title": title}))
            .unwrap();
        assert_eq!(page.title, "å".repeat(TITLE_MAX / 2));
        let odd = format!("a{}", "å".repeat(TITLE_MAX));
        page.report(&json!({"url": "about:blank", "title": odd}))
            .unwrap();
        assert_eq!(page.title.len(), TITLE_MAX - 1);
    }

    #[test]
    fn navigating_stores_the_address_forgets_the_title_and_keeps_the_session() {
        let mut page = page("https://example.org/");
        page.report(&json!({"url": "https://example.org/", "title": "One", "session": "AAEC"}))
            .unwrap();
        let outcome = page
            .navigate(&json!({"url": "https://rex.example/a"}))
            .unwrap();
        assert_eq!(outcome.result, json!({"revision": 2}));
        assert!(outcome.changed);
        assert_eq!(
            outcome.events,
            [
                Event::NavigateAsked {
                    url: "https://rex.example/a".into(),
                    revision: 2
                },
                Event::StateChanged {
                    url: "https://rex.example/a".into(),
                    title: String::new(),
                    revision: 2
                },
            ]
        );
        assert_eq!(outcome.events[0].name(), "navigate_asked");
        assert_eq!(
            outcome.events[0].payload(),
            json!({"url": "https://rex.example/a", "revision": 2})
        );
        assert_eq!(
            page.state(),
            json!({"url": "https://rex.example/a", "title": "", "session": "AAEC", "revision": 2, "asked": 2})
        );
    }

    #[test]
    fn a_report_from_before_the_last_navigate_takes_nothing_and_is_told_the_address() {
        let mut page = page("about:blank");
        page.report(&json!({"url": "https://old.example/", "title": "Old", "session": "AAEC"}))
            .unwrap();
        page.navigate(&json!({"url": "https://asked.example/"}))
            .unwrap();
        let before = page.clone();
        let late =
            json!({"url": "https://old.example/", "title": "Old", "session": "AAED", "base": 1});
        let outcome = page.report(&late).unwrap();
        assert_eq!(
            outcome.result,
            json!({"revision": 2, "stale": true, "url": "https://asked.example/"})
        );
        assert!(outcome.events.is_empty());
        assert!(!outcome.changed);
        assert_eq!(page, before);
    }

    #[test]
    fn a_report_that_knows_of_the_last_navigate_or_says_no_base_is_taken() {
        // None is an older window or a call by hand; a base past the
        // revision is no error.
        for base in [Some(1), Some(2), Some(9), None] {
            let mut page = page("about:blank");
            page.navigate(&json!({"url": "https://asked.example/"}))
                .unwrap();
            let mut said = json!({"url": "https://there.example/"});
            if let Some(base) = base {
                said["base"] = json!(base);
            }
            let outcome = page.report(&said).unwrap();
            assert_eq!(outcome.result, json!({"revision": 2}), "{base:?}");
            assert!(outcome.changed);
            assert_eq!(page.url, "https://there.example/");
            assert_eq!(page.asked, 1);
        }
    }

    #[test]
    fn a_base_that_is_not_a_revision_is_refused() {
        let mut page = page("about:blank");
        for base in [json!("1"), json!(-1), json!(1.5), json!(1.0), json!(null)] {
            let refusal = page
                .report(&json!({"url": "https://a/", "base": base}))
                .unwrap_err();
            assert_eq!(refusal.code, BAD);
            assert_eq!(refusal.message, "base must be a revision", "{base}");
        }
        assert_eq!(page.revision, 0);
    }

    #[test]
    fn the_last_navigate_is_in_state_and_kept_and_an_old_page_has_none() {
        let mut page = page("about:blank");
        page.navigate(&json!({"url": "https://a/"})).unwrap();
        page.report(&json!({"url": "https://b/"})).unwrap();
        assert_eq!(page.state()["asked"], 1);
        assert_eq!(page.state()["revision"], 2);
        assert_eq!(Page::from_kept(&page.kept()), Some(page));
        let old = Page::from_kept(r#"{"url":"https://a/","revision":4}"#).unwrap();
        assert_eq!((old.asked, old.revision), (0, 4));
    }

    #[test]
    fn navigating_to_the_same_address_asks_again() {
        let mut page = page("https://example.org/");
        let outcome = page
            .navigate(&json!({"url": "https://example.org/"}))
            .unwrap();
        assert_eq!(outcome.events.len(), 2);
        assert_eq!(page.revision, 1);
    }

    #[test]
    fn navigating_somewhere_that_is_not_the_web_changes_nothing() {
        let mut page = page("https://example.org/");
        for args in [json!({}), json!({"url": 3}), json!({"url": "ftp://x/"})] {
            assert_eq!(page.navigate(&args).unwrap_err().code, BAD);
        }
        assert_eq!(
            page,
            Page::create(&json!({"url": "https://example.org/"})).unwrap()
        );
    }

    #[test]
    fn a_call_goes_by_its_method_and_an_unknown_one_is_not_found() {
        let mut page = page("https://example.org/");
        let state = page.call("state", &json!({})).unwrap();
        assert_eq!(state.result, page.state());
        assert!(!state.changed && state.events.is_empty());
        assert!(
            page.call("report", &json!({"url": "https://a/"}))
                .unwrap()
                .changed
        );
        assert!(
            page.call("navigate", &json!({"url": "https://b/"}))
                .unwrap()
                .changed
        );
        let refusal = page.call("back", &json!({})).unwrap_err();
        assert_eq!(refusal.code, "not_found");
        assert_eq!(refusal.message, "a web page has no method back");
    }

    #[test]
    fn a_page_written_down_is_read_back_the_same() {
        let mut page = page("https://example.org/");
        page.report(
            &json!({"url": "https://example.org/", "title": "One \"two\"", "session": "AAEC+/=="}),
        )
        .unwrap();
        assert_eq!(Page::from_kept(&page.kept()), Some(page));
        assert_eq!(
            Page::from_kept(r#"{"url":"https://a/"}"#).unwrap().state(),
            json!({"url": "https://a/", "title": "", "session": "", "revision": 0, "asked": 0})
        );
        assert_eq!(Page::from_kept(""), None);
        assert_eq!(Page::from_kept("{}"), None);
        assert_eq!(
            Page::from_kept(r#"{"url":"https://a/","session":"?"}"#),
            None
        );
        // The spike's snapshots had other members; they are passed over.
        assert!(Page::from_kept(r#"{"url":"https://a/","back":[],"forward":[]}"#).is_some());
    }

    #[test]
    fn a_block_returns_as_the_newer_of_its_snapshot_and_what_was_last_written() {
        let at = |revision: u64| Page {
            url: format!("https://example.org/{revision}"),
            title: String::new(),
            session: String::new(),
            revision,
            asked: 0,
        };
        let options = json!({"url": "https://made.example/"});
        assert_eq!(restored(Some(at(2)), Some(at(5)), &options), at(5));
        assert_eq!(restored(Some(at(5)), Some(at(2)), &options), at(5));
        assert_eq!(restored(Some(at(3)), None, &options), at(3));
        assert_eq!(restored(None, Some(at(4)), &options), at(4));
        assert_eq!(restored(None, None, &options).url, "https://made.example/");
        assert_eq!(restored(None, None, &json!({"url": 9})).url, "about:blank");
    }
}
