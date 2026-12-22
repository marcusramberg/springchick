//! What webxy's processes say to each other, a line of JSON each.
//!
//! A `webxy` that is run asks the profile's host for a window over the
//! host's socket ([`Request`], [`Reply`]) and stays until that window has
//! closed. The host tells the process that draws the windows what to show
//! on its input ([`Told`]) and hears from its output what became of them
//! ([`Said`]).

use serde::{Deserialize, Serialize};

use crate::block::{self, Ids};

/// What a `webxy` that was run asks of the host: one window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// What the shell gave the launch to know its window by, or nothing.
    pub token: String,
    /// What was typed for the window to open on, when it is no block's.
    pub address: Option<String>,
    /// The block the window is the window of.
    pub block: Option<Ids>,
    /// A springchick answers where this `webxy` was run: it opens the
    /// window of a page the block's session gets, and the host does not.
    #[serde(default)]
    pub springchick: bool,
}

/// What the host answers, and later says of the window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    /// The window is there. `Closed` follows when it no longer is.
    Opened,
    /// The host is ending and opens nothing more: wait for it, then start
    /// another.
    Closing,
    Refused {
        why: String,
    },
    Closed,
}

/// A window, to the host and the process that draws it.
pub type Window = u64;

/// What the process that draws the windows is told.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Told {
    Open {
        id: Window,
        token: String,
        /// A block's page, or what was typed for a window that is no
        /// block's (an address, a search, or nothing).
        url: String,
        /// The engine's back and forward, in base64, or nothing.
        session: String,
        /// Whether the window reports where its page is.
        block: bool,
    },
    Go {
        id: Window,
        url: String,
    },
    Close {
        id: Window,
    },
    /// About the site storage, which is every window's: said under each
    /// address field, in windows opened later too.
    Storage {
        text: String,
    },
    /// About one window's session; empty when there is nothing to say.
    Server {
        id: Window,
        text: String,
    },
    /// Why something the window asked for did not happen.
    Notice {
        id: Window,
        text: String,
    },
}

/// What the process that draws the windows says. The engine's processes
/// write to the same output, so a line of the windows' is marked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Said {
    Report {
        id: Window,
        url: String,
        title: String,
        session: String,
    },
    /// Another window is asked for from this one: the empty page, and a
    /// block of the same session if this one is a block's.
    New { id: Window },
    /// The window is closed; nothing more comes of it.
    End { id: Window },
}

const MARK: &str = "webxy\t";

/// A message as it is written: one line, whatever is in it.
pub fn line<T: Serialize>(message: &T) -> String {
    let mut line = serde_json::to_string(message).unwrap_or_default();
    line.push('\n');
    line
}

fn read<'a, T: Deserialize<'a>>(line: &'a str) -> Option<T> {
    serde_json::from_str(line.trim_end_matches(['\r', '\n'])).ok()
}

/// A request as the host believes it: for a block with sound ids, or for
/// an address, not both.
pub fn request(line: &str) -> Option<Request> {
    let request: Request = read(line)?;
    let sound = match (&request.block, &request.address) {
        (Some(ids), None) => ids.sound(),
        (Some(_), Some(_)) => false,
        (None, _) => true,
    };
    sound.then_some(request)
}

pub fn reply(line: &str) -> Option<Reply> {
    read(line)
}

pub fn told(line: &str) -> Option<Told> {
    read(line)
}

pub fn said_line(said: &Said) -> String {
    format!("{MARK}{}", line(said))
}

/// Reads a line of the windows' output; what is not theirs, or not a
/// report a block could take, is nothing.
pub fn said(line: &str) -> Option<Said> {
    match read(line.strip_prefix(MARK)?)? {
        Said::Report {
            id,
            url,
            title,
            session,
        } => Some(Said::Report {
            id,
            url: block::page_url(&url)?,
            title: block::one_line(&title),
            session: if block::base64(&session) {
                session
            } else {
                String::new()
            },
        }),
        other => Some(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> Ids {
        Ids {
            block: "block:0f8fad5b-d9cb-469f-a165-70867728950e".to_owned(),
            session: "session:7c9e6679-7425-40de-944b-e07fc1f90ae7".to_owned(),
            server: Some("unix:///run/user/1000/rex/server.sock".to_owned()),
        }
    }

    fn one_line_of(text: &str) -> bool {
        text.ends_with('\n') && text.matches('\n').count() == 1
    }

    #[test]
    fn a_request_is_one_line_whatever_the_launch_token_holds() {
        let asked = Request {
            token: "tok\twith \"odd\"\nletters\u{1b} æ\\".to_owned(),
            address: Some("fjord weather\n".to_owned()),
            block: None,
            springchick: false,
        };
        let written = line(&asked);
        assert!(one_line_of(&written));
        assert_eq!(request(&written), Some(asked));

        let block = Request {
            token: String::new(),
            address: None,
            block: Some(ids()),
            springchick: true,
        };
        assert!(line(&block).contains("\"springchick\":true"));
        assert_eq!(request(&line(&block)), Some(block));
        // Left out, there is none: the host then opens what is asked for.
        let unsaid = r#"{"token":"","address":"example.com","block":null}"#;
        assert_eq!(request(unsaid).map(|r| r.springchick), Some(false));
        let bare = Request {
            token: String::new(),
            address: None,
            block: None,
            springchick: false,
        };
        assert_eq!(request(&line(&bare)), Some(bare));
    }

    #[test]
    fn a_request_that_could_not_be_webxys_is_not_believed() {
        assert_eq!(request(""), None);
        assert_eq!(request("open example.com\n"), None);
        assert_eq!(request("{}\n"), None);
        assert_eq!(request(r#"{"token":7,"address":null,"block":null}"#), None);

        let mut odd = ids();
        odd.block = "block:7 --server evil".to_owned();
        let asked = Request {
            token: String::new(),
            address: None,
            block: Some(odd),
            springchick: false,
        };
        assert_eq!(request(&line(&asked)), None);
        let both = Request {
            token: String::new(),
            address: Some("example.com".to_owned()),
            block: Some(ids()),
            springchick: false,
        };
        assert_eq!(request(&line(&both)), None);
    }

    #[test]
    fn every_answer_of_the_host_is_read_back_as_it_was_given() {
        let refused = Reply::Refused {
            why: "block:… did not answer state:\n\"no such block\"".to_owned(),
        };
        for answer in [Reply::Opened, Reply::Closing, refused, Reply::Closed] {
            let written = line(&answer);
            assert!(one_line_of(&written));
            assert_eq!(reply(&written), Some(answer));
        }
        assert_eq!(line(&Reply::Opened), "\"opened\"\n");
        assert_eq!(reply("opened"), None);
        assert_eq!(reply(""), None);
        assert_eq!(reply(r#"{"refused":{}}"#), None);
    }

    #[test]
    fn what_the_windows_are_told_is_read_back_as_it_was_told() {
        let all = [
            Told::Open {
                id: 1,
                token: "a\tb\nc".to_owned(),
                url: "https://example.com/a".to_owned(),
                session: "QUJD".to_owned(),
                block: true,
            },
            Told::Go {
                id: 2,
                url: "https://example.com/b".to_owned(),
            },
            Told::Close { id: 3 },
            Told::Storage {
                text: "Site storage is in use by fox-7.".to_owned(),
            },
            Told::Server {
                id: 4,
                text: String::new(),
            },
            Told::Notice {
                id: 5,
                text: "No new window: session:… made no new page:\n\"refused\"".to_owned(),
            },
        ];
        for one in all {
            let written = line(&one);
            assert!(one_line_of(&written));
            assert_eq!(told(&written), Some(one));
        }
        assert_eq!(told("A plain notice.\n"), None);
        assert_eq!(told(r#"{"dance":{"id":1}}"#), None);
    }

    #[test]
    fn what_the_windows_say_is_told_from_what_the_engine_writes() {
        let report = Said::Report {
            id: 2,
            url: "https://example.com/".to_owned(),
            title: "Ex\"ample".to_owned(),
            session: "QUJD".to_owned(),
        };
        let written = said_line(&report);
        assert!(one_line_of(&written) && written.starts_with("webxy\t"));
        assert_eq!(said(&written), Some(report));
        assert_eq!(
            said(&said_line(&Said::End { id: 9 })),
            Some(Said::End { id: 9 })
        );

        let new = said_line(&Said::New { id: 4 });
        assert_eq!(new, "webxy\t{\"new\":{\"id\":4}}\n");
        assert_eq!(said(&new), Some(Said::New { id: 4 }));
        assert_eq!(said("webxy\t{\"new\":{}}"), None);

        assert_eq!(said("** (WebKitWebProcess:7): WARNING **: x"), None);
        assert_eq!(said(r#"{"end":{"id":9}}"#), None);
        assert_eq!(said("webxy\tnot json"), None);
        let report = |url: &str, title: &str, session: &str| {
            said_line(&Said::Report {
                id: 1,
                url: url.to_owned(),
                title: title.to_owned(),
                session: session.to_owned(),
            })
        };
        assert_eq!(said(&report("file:///etc/passwd", "", "")), None);
        assert_eq!(
            said(&report("about:blank", "two\nlines", "no base64!")),
            Some(Said::Report {
                id: 1,
                url: "about:blank".to_owned(),
                title: "two lines".to_owned(),
                session: String::new(),
            })
        );
    }
}
