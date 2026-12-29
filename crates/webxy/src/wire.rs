use serde::{Deserialize, Serialize};

use crate::block::{self, Follow, Ids};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub token: String,
    pub address: Option<String>,
    pub block: Option<Ids>,
    #[serde(default)]
    pub springchick: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Opened,
    Closing,
    Refused { why: String },
    Closed,
}

pub type Window = u64;

/// The host numbers its windows from 1, the drawing process its popups from here.
pub const POPUPS: Window = 1 << 32;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Told {
    Open {
        id: Window,
        token: String,
        url: String,
        session: String,
        block: bool,
        reported: bool,
    },
    Go {
        id: Window,
        url: String,
    },
    Follow {
        id: Window,
        to: Follow,
        /// The number of the last report heard from the window.
        heard: u64,
    },
    Close {
        id: Window,
    },
    Storage {
        text: String,
    },
    Server {
        id: Window,
        text: String,
    },
    Notice {
        id: Window,
        text: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Said {
    Report {
        id: Window,
        number: u64,
        url: String,
        title: String,
        session: String,
    },
    New {
        id: Window,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
    },
    Popup {
        id: Window,
        from: Window,
    },
    End {
        id: Window,
    },
}

const MARK: &str = "webxy\t";

pub fn line<T: Serialize>(message: &T) -> String {
    let mut line = serde_json::to_string(message).unwrap_or_default();
    line.push('\n');
    line
}

fn read<'a, T: Deserialize<'a>>(line: &'a str) -> Option<T> {
    serde_json::from_str(line.trim_end_matches(['\r', '\n'])).ok()
}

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

pub fn said(line: &str) -> Option<Said> {
    match read(line.strip_prefix(MARK)?)? {
        Said::Report {
            id,
            number,
            url,
            title,
            session,
        } => Some(Said::Report {
            id,
            number,
            url: block::page_url(&url)?,
            title: block::one_line(&title),
            session: if block::base64(&session) {
                session
            } else {
                String::new()
            },
        }),
        Said::New { id, url } => Some(Said::New {
            id,
            url: url.and_then(|url| block::page_url(&url)),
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
    fn a_webxy_from_before_that_names_its_blocks_session_is_understood() {
        let from_before = r#"{"token":"","address":null,"springchick":false,"block":{
            "block":"block:0f8fad5b-d9cb-469f-a165-70867728950e",
            "session":"session:7c9e6679-7425-40de-944b-e07fc1f90ae7",
            "server":"unix:///run/user/1000/rex/server.sock"}}"#;
        assert_eq!(request(from_before).unwrap().block, Some(ids()));
    }

    #[test]
    fn a_request_that_could_not_be_webxys_is_not_believed() {
        assert_eq!(request(""), None);
        assert_eq!(request("open example.com\n"), None);
        assert_eq!(request("{}\n"), None);
        assert_eq!(request(r#"{"token":7,"address":null,"block":null}"#), None);
    }

    #[test]
    fn a_request_is_for_a_block_with_sound_ids_or_for_an_address_and_never_both() {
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
                reported: true,
            },
            Told::Go {
                id: 2,
                url: "https://example.com/b".to_owned(),
            },
            Told::Follow {
                id: 2,
                to: Follow {
                    url: "https://example.com/c".to_owned(),
                    session: "QUJD".to_owned(),
                    asked: false,
                },
                heard: 7,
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
                text: "No new window: no page was made beside block:…:\n\"refused\"".to_owned(),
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
            number: 3,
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

        let new = said_line(&Said::New { id: 4, url: None });
        assert_eq!(new, "webxy\t{\"new\":{\"id\":4}}\n");
        assert_eq!(said(&new), Some(Said::New { id: 4, url: None }));
        let to = |url: &str| {
            let url = Some(url.to_owned());
            said(&said_line(&Said::New { id: 4, url }))
        };
        let there = Some("https://example.com/a".to_owned());
        assert_eq!(
            to("https://example.com/a"),
            Some(Said::New { id: 4, url: there })
        );
        assert_eq!(
            to("file:///etc/passwd"),
            Some(Said::New { id: 4, url: None })
        );
        assert_eq!(said("webxy\t{\"new\":{}}"), None);

        assert_eq!(said("** (WebKitWebProcess:7): WARNING **: x"), None);
        assert_eq!(said(r#"{"end":{"id":9}}"#), None);
        assert_eq!(said("webxy\tnot json"), None);
    }

    fn report_line(url: &str, title: &str, session: &str) -> String {
        said_line(&Said::Report {
            id: 1,
            number: 1,
            url: url.to_owned(),
            title: title.to_owned(),
            session: session.to_owned(),
        })
    }

    #[test]
    fn a_report_at_an_address_a_block_could_not_take_is_dropped() {
        assert_eq!(said(&report_line("file:///etc/passwd", "", "")), None);
    }

    #[test]
    fn a_reported_session_that_is_not_base64_is_blanked_and_a_title_is_made_one_line() {
        assert_eq!(
            said(&report_line("about:blank", "two\nlines", "no base64!")),
            Some(Said::Report {
                id: 1,
                number: 1,
                url: "about:blank".to_owned(),
                title: "two lines".to_owned(),
                session: String::new(),
            })
        );
    }
}
