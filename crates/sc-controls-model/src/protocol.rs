//! What a tool and its clients say to each other, a line of JSON each way
//! over the tool's socket. A client calls, the tool replies, and to a
//! client that has subscribed the tool sends its whole model whenever it
//! changes:
//!
//! ```text
//! → {"id":1,"call":"describe"}
//! ← {"id":1,"ok":{"id":"org.springchick.wifi","v":1,"methods":{…}}}
//! → {"id":2,"call":"subscribe"}
//! ← {"id":2,"ok":null}
//! ← {"event":"model","model":{"title":"Wi-Fi",…}}
//! → {"id":3,"call":"act","args":{"row":"fjordnett","verb":"connect"}}
//! ← {"id":3,"ok":null}
//! → {"id":4,"call":"set","args":{"row":"volume","level":0.58}}
//! ← {"id":4,"ok":null}
//! ```

use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use zeroize::{Zeroize, Zeroizing};

use crate::Message;

/// The protocol's version, as `describe` gives it.
pub const VERSION: u32 = 1;

/// The longest line either side reads. A model is a screenful of rows; a
/// line past this is skipped.
pub const LINE: u64 = 1 << 20;

/// Why a call came to nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Error {
    pub code: Code,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    BadRequest,
    UnknownRow,
    MethodNotFound,
}

impl Error {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Error {
            code,
            message: message.into(),
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Error::new(Code::BadRequest, message)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// What a client asks of a tool.
#[derive(Debug)]
pub enum Call {
    /// The tool's id, the protocol's version and its methods' schemas.
    Describe,
    /// Send this client the model, now and whenever it changes.
    Subscribe,
    /// This client is showing the drawer, or no longer is.
    Visible { open: bool },
    /// The Rex sessions this client, a shell, has attached, for a tool that
    /// looks inside them. Each call replaces the last.
    Sessions(Vec<Session>),
    /// What was picked in the drawer.
    Message(Message),
}

/// A Rex session a shell has attached, and where it put it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// Rex's id for it: `session:…`.
    pub id: String,
    /// Its server: a Unix socket's path, or `https://` and a name on the
    /// tailnet.
    pub server: String,
    /// The machine it runs on, as the shell names it; `None` for this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Where the shell shows it: `ws 2`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    /// How the shell's link to it is doing.
    #[serde(default)]
    pub link: LinkState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkState {
    #[default]
    Up,
    Reconnecting,
    Offline,
}

#[derive(Deserialize)]
struct Head {
    id: Option<u64>,
    call: Option<String>,
}

#[derive(Deserialize)]
struct Args<T> {
    args: T,
}

#[derive(Deserialize)]
struct Act {
    row: Option<String>,
    verb: String,
}

#[derive(Deserialize)]
struct Answer {
    row: String,
    text: String,
}

#[derive(Deserialize)]
struct Row {
    row: String,
}

#[derive(Deserialize)]
struct Set {
    row: String,
    level: f32,
}

#[derive(Deserialize)]
struct Visible {
    open: bool,
}

#[derive(Deserialize)]
struct Sessions {
    sessions: Vec<Session>,
}

impl Call {
    /// A line a client wrote: its id and what it asks. The error is what to
    /// reply, under the line's id if it had one.
    pub fn parse(line: &str) -> Result<(u64, Call), (Option<u64>, Error)> {
        let head: Head = serde_json::from_str(line).map_err(|_| {
            (
                None,
                Error::bad_request("not a call: a line of JSON with an id"),
            )
        })?;
        let id = head
            .id
            .ok_or((None, Error::bad_request("a call needs an id")))?;
        let bad = |what: &str| (Some(id), Error::bad_request(what));
        let call = head.call.ok_or_else(|| bad("a call needs a method"))?;
        // Read from the line itself, so an answer's text is copied once.
        fn args<'a, T: Deserialize<'a>>(line: &'a str) -> Option<T> {
            serde_json::from_str::<Args<T>>(line).ok().map(|a| a.args)
        }
        let call = match call.as_str() {
            "describe" => Call::Describe,
            "subscribe" => Call::Subscribe,
            "visible" => {
                let Visible { open } = args(line).ok_or_else(|| bad("visible takes {open}"))?;
                Call::Visible { open }
            }
            "sessions" => {
                let Sessions { sessions } =
                    args(line).ok_or_else(|| bad("sessions takes {sessions}"))?;
                Call::Sessions(sessions)
            }
            "act" => {
                let Act { row, verb } = args(line).ok_or_else(|| bad("act takes {row, verb}"))?;
                Call::Message(Message::Act { row, verb })
            }
            "answer" => {
                let Answer { row, text } =
                    args(line).ok_or_else(|| bad("answer takes {row, text}"))?;
                Call::Message(Message::Answer {
                    row,
                    text: SecretString::from(text),
                })
            }
            "cancel" => {
                let Row { row } = args(line).ok_or_else(|| bad("cancel takes {row}"))?;
                Call::Message(Message::Cancel { row })
            }
            "set" => {
                let Set { row, level } = args(line).ok_or_else(|| bad("set takes {row, level}"))?;
                if !level.is_finite() {
                    return Err(bad("a level is a number from 0 to 1"));
                }
                Call::Message(Message::Set { row, level })
            }
            other => {
                let error = Error::new(Code::MethodNotFound, format!("no method {other:?}"));
                return Err((Some(id), error));
            }
        };
        Ok((id, call))
    }
}

/// A call's line, without its newline. An answer's holds the secret, so the
/// line wipes itself when dropped.
pub fn request(id: u64, call: &Call) -> Zeroizing<String> {
    let mut args = match call {
        Call::Describe => return Zeroizing::new(json!({"id": id, "call": "describe"}).to_string()),
        Call::Subscribe => {
            return Zeroizing::new(json!({"id": id, "call": "subscribe"}).to_string())
        }
        Call::Visible { open } => {
            let line = json!({"id": id, "call": "visible", "args": {"open": open}});
            return Zeroizing::new(line.to_string());
        }
        Call::Sessions(sessions) => {
            let line = json!({"id": id, "call": "sessions", "args": {"sessions": sessions}});
            return Zeroizing::new(line.to_string());
        }
        Call::Message(Message::Act { row, verb }) => {
            let line = json!({"id": id, "call": "act", "args": {"row": row, "verb": verb}});
            return Zeroizing::new(line.to_string());
        }
        Call::Message(Message::Cancel { row }) => {
            let line = json!({"id": id, "call": "cancel", "args": {"row": row}});
            return Zeroizing::new(line.to_string());
        }
        Call::Message(Message::Set { row, level }) => {
            let line = json!({"id": id, "call": "set", "args": {"row": row, "level": level}});
            return Zeroizing::new(line.to_string());
        }
        Call::Message(Message::Answer { row, text }) => {
            json!({"row": row, "text": text.expose_secret()})
        }
    };
    let line = json!({"id": id, "call": "answer", "args": &args}).to_string();
    if let Some(Value::String(text)) = args.get_mut("text") {
        text.zeroize();
    }
    Zeroizing::new(line)
}

/// What a tool writes: the answer to a call, or its model.
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Ok {
        id: u64,
        value: Value,
    },
    Error {
        id: Option<u64>,
        error: Error,
    },
    /// The whole model; `null` with nothing to control.
    Model(Value),
}

impl Reply {
    /// One line, without its newline.
    pub fn line(&self) -> String {
        match self {
            Reply::Ok { id, value } => json!({"id": id, "ok": value}),
            Reply::Error { id, error } => json!({"id": id, "error": error}),
            Reply::Model(model) => json!({"event": "model", "model": model}),
        }
        .to_string()
    }

    /// A line a tool wrote. `None` for one that says nothing a client
    /// knows of, such as an event from a newer tool.
    pub fn parse(line: &str) -> Option<Reply> {
        let mut value: Value = serde_json::from_str(line).ok()?;
        let object = value.as_object_mut()?;
        if object.get("event").and_then(Value::as_str) == Some("model") {
            return Some(Reply::Model(object.remove("model")?));
        }
        let id = object.get("id").and_then(Value::as_u64);
        if let Some(error) = object.remove("error") {
            let error = serde_json::from_value(error).ok()?;
            return Some(Reply::Error { id, error });
        }
        Some(Reply::Ok {
            id: id?,
            value: object.remove("ok")?,
        })
    }
}

/// What `describe` answers for a tool with the drawer's methods: its id,
/// the protocol's version, and each method's arguments and result as JSON
/// Schema.
pub fn describe(id: &str) -> Value {
    let object = |properties: Value, required: &[&str]| {
        json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        })
    };
    let nothing = || json!({"type": "null"});
    let none = || object(json!({}), &[]);
    let row = || json!({"type": "string", "description": "A row's id, from the model"});
    json!({
        "id": id,
        "v": VERSION,
        "methods": {
            "describe": {
                "description": "This: the tool's id, the protocol's version and its methods",
                "args": none(),
                "returns": {"type": "object"},
            },
            "subscribe": {
                "description": "Send this client a model event now and whenever the model changes",
                "args": none(),
                "returns": nothing(),
            },
            "visible": {
                "description": "This client is showing the drawer, or no longer is",
                "args": object(json!({"open": {"type": "boolean"}}), &["open"]),
                "returns": nothing(),
            },
            "sessions": {
                "description": "The Rex sessions this client, a shell, has attached. Each call replaces the last, and they are forgotten when the client goes",
                "args": object(
                    json!({"sessions": {"type": "array", "items": object(
                        json!({
                            "id": {"type": "string"},
                            "server": {"type": "string", "description": "A Unix socket's path, or https:// and a name"},
                            "host": {"type": ["string", "null"], "description": "The machine, as the shell names it; null for this one"},
                            "place": {"type": ["string", "null"], "description": "Where the shell shows it, such as ws 2"},
                            "link": {"enum": ["up", "reconnecting", "offline"]},
                        }),
                        &["id", "server"],
                    )}}),
                    &["sessions"],
                ),
                "returns": nothing(),
            },
            "act": {
                "description": "A key or click: one of the model's verbs, on a row for a verb whose scope is the row",
                "args": object(
                    json!({
                        "row": {"type": ["string", "null"]},
                        "verb": {"type": "string", "description": "A verb's id, from the model"},
                    }),
                    &["verb"],
                ),
                "returns": nothing(),
            },
            "answer": {
                "description": "The open prompt, submitted. The text is a secret",
                "args": object(json!({"row": row(), "text": {"type": "string"}}), &["row", "text"]),
                "returns": nothing(),
            },
            "cancel": {
                "description": "The open prompt or confirmation, dismissed",
                "args": object(json!({"row": row()}), &["row"]),
                "returns": nothing(),
            },
            "set": {
                "description": "A slider dragged: its row's level, from 0 to 1. Sent at most every 50 ms while it moves, and the latest wins",
                "args": object(
                    json!({"row": row(), "level": {"type": "number", "minimum": 0, "maximum": 1}}),
                    &["row", "level"],
                ),
                "returns": nothing(),
            },
        },
        "events": {
            "model": {
                "description": "The whole model, or null with nothing to control",
            },
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn act(row: Option<&str>, verb: &str) -> Call {
        Call::Message(Message::Act {
            row: row.map(Into::into),
            verb: verb.into(),
        })
    }

    /// A call's line, read back and written again.
    fn there_and_back(call: &Call) -> String {
        let line = request(7, call);
        let (id, back) = Call::parse(&line).unwrap();
        assert_eq!(id, 7);
        request(7, &back).to_string()
    }

    #[test]
    fn calls_are_lines_with_an_id_a_method_and_its_arguments() {
        assert_eq!(
            *request(1, &Call::Describe),
            r#"{"call":"describe","id":1}"#
        );
        assert_eq!(
            *request(2, &Call::Subscribe),
            r#"{"call":"subscribe","id":2}"#
        );
        assert_eq!(
            *request(3, &Call::Visible { open: true }),
            r#"{"args":{"open":true},"call":"visible","id":3}"#
        );
        assert_eq!(
            *request(4, &act(Some("fjordnett"), "connect")),
            r#"{"args":{"row":"fjordnett","verb":"connect"},"call":"act","id":4}"#
        );
        assert_eq!(
            *request(5, &act(None, "scan")),
            r#"{"args":{"row":null,"verb":"scan"},"call":"act","id":5}"#
        );
        let cancel = Call::Message(Message::Cancel {
            row: "fjordnett".into(),
        });
        let answer = Call::Message(Message::Answer {
            row: "fjordnett".into(),
            text: SecretString::from("a \"quoted\" one".to_string()),
        });
        for call in [
            Call::Describe,
            Call::Subscribe,
            Call::Visible { open: false },
            act(Some("fjordnett"), "connect"),
            act(None, "scan"),
            cancel,
        ] {
            assert_eq!(there_and_back(&call), *request(7, &call));
        }
        let line = request(9, &answer);
        match Call::parse(&line) {
            Ok((9, Call::Message(Message::Answer { row, text }))) => {
                assert_eq!(row, "fjordnett");
                assert_eq!(text.expose_secret(), "a \"quoted\" one");
            }
            other => panic!("{other:?}"),
        }
        // A secret is not shown for what it is.
        let shown = format!("{:?}", Call::parse(&line));
        assert!(!shown.contains("quoted"), "{shown}");
    }

    #[test]
    fn a_slider_dragged_is_a_set_with_its_row_and_level() {
        let set = Call::Message(Message::Set {
            row: "volume".into(),
            level: 0.5,
        });
        assert_eq!(
            *request(8, &set),
            r#"{"args":{"level":0.5,"row":"volume"},"call":"set","id":8}"#
        );
        assert_eq!(there_and_back(&set), *request(7, &set));
        let line = r#"{"id":1,"call":"set","args":{"row":"volume","level":1}}"#;
        let Ok((1, Call::Message(Message::Set { row, level }))) = Call::parse(line) else {
            panic!("{line} is a set");
        };
        assert_eq!((row.as_str(), level), ("volume", 1.0));
    }

    #[test]
    fn a_shell_says_which_sessions_it_has_attached() {
        let line = r#"{"id":1,"call":"sessions","args":{"sessions":[
            {"id":"session:a","server":"/run/user/1000/rex/server.sock","place":"ws 2"},
            {"id":"session:b","server":"https://fox.tail3f2a.ts.net","host":"fox","link":"reconnecting"}]}}"#;
        let Ok((1, Call::Sessions(sessions))) = Call::parse(line) else {
            panic!("{line} is a call");
        };
        assert_eq!(sessions[0].host, None);
        assert_eq!(sessions[0].link, LinkState::Up);
        assert_eq!(sessions[1].host.as_deref(), Some("fox"));
        assert_eq!(sessions[1].link, LinkState::Reconnecting);
        let call = Call::Sessions(sessions);
        assert_eq!(there_and_back(&call), *request(7, &call));
    }

    #[test]
    fn a_row_left_out_is_no_row() {
        let (_, call) = Call::parse(r#"{"id":1,"call":"act","args":{"verb":"scan"}}"#).unwrap();
        assert!(matches!(
            call,
            Call::Message(Message::Act { row: None, .. })
        ));
    }

    #[test]
    fn a_bad_call_says_what_was_wrong_with_it() {
        let code = |line: &str| match Call::parse(line) {
            Err((id, error)) => (id, error.code),
            Ok(_) => panic!("{line} is a call"),
        };
        assert_eq!(code("hello"), (None, Code::BadRequest));
        assert_eq!(code(r#"{"call":"describe"}"#), (None, Code::BadRequest));
        assert_eq!(code(r#"{"id":1}"#), (Some(1), Code::BadRequest));
        assert_eq!(
            code(r#"{"id":2,"call":"slide"}"#),
            (Some(2), Code::MethodNotFound)
        );
        assert_eq!(
            code(r#"{"id":6,"call":"set","args":{"row":"volume"}}"#),
            (Some(6), Code::BadRequest)
        );
        assert_eq!(
            code(r#"{"id":7,"call":"set","args":{"row":"volume","level":"loud"}}"#),
            (Some(7), Code::BadRequest)
        );
        assert_eq!(
            code(r#"{"id":3,"call":"act"}"#),
            (Some(3), Code::BadRequest)
        );
        assert_eq!(
            code(r#"{"id":4,"call":"act","args":{"row":3,"verb":"x"}}"#),
            (Some(4), Code::BadRequest)
        );
        assert_eq!(
            code(r#"{"id":5,"call":"visible","args":{}}"#),
            (Some(5), Code::BadRequest)
        );
    }

    #[test]
    fn replies_and_the_model_are_lines_too() {
        let ok = Reply::Ok {
            id: 4,
            value: Value::Null,
        };
        assert_eq!(ok.line(), r#"{"id":4,"ok":null}"#);
        let error = Reply::Error {
            id: Some(5),
            error: Error::new(Code::UnknownRow, "no row \"x\""),
        };
        assert_eq!(
            error.line(),
            r#"{"error":{"code":"unknown_row","message":"no row \"x\""},"id":5}"#
        );
        let model = Reply::Model(json!({"title": "Wi-Fi"}));
        assert_eq!(
            model.line(),
            r#"{"event":"model","model":{"title":"Wi-Fi"}}"#
        );
        let gone = Reply::Model(Value::Null);
        for reply in [ok, error, model, gone] {
            assert_eq!(Reply::parse(&reply.line()), Some(reply));
        }
        // What a client doesn't know of is not for it.
        assert_eq!(Reply::parse(r#"{"event":"lights"}"#), None);
        assert_eq!(Reply::parse("[]"), None);
        assert_eq!(Reply::parse("not json"), None);
    }

    #[test]
    fn describe_names_the_tool_the_version_and_every_method() {
        let described = describe("org.springchick.wifi");
        assert_eq!(described["id"], "org.springchick.wifi");
        assert_eq!(described["v"], VERSION);
        let methods = described["methods"].as_object().unwrap();
        let names: Vec<&str> = methods.keys().map(String::as_str).collect();
        assert_eq!(
            names,
            [
                "act",
                "answer",
                "cancel",
                "describe",
                "sessions",
                "set",
                "subscribe",
                "visible"
            ]
        );
        for (name, method) in methods {
            assert_eq!(method["args"]["type"], "object", "{name}");
            assert!(method["returns"].is_object(), "{name}");
        }
        assert_eq!(methods["act"]["args"]["required"], json!(["verb"]));
    }
}
