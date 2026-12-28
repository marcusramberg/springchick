//! The wire shapes. Pure: bytes and JSON in, bytes and JSON out.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};

/// The revision this crate was written against. No minimum is sent, so an
/// older server picks its own newest and translates.
pub const API_REVISION: u32 = 69;
pub const CONTROL: &str = "rex.control.v1";
pub const TERMINAL: &str = "rex.data.terminal.v1";

/// The first message on a control connection. Must stay under 512 bytes.
/// The server tells its other clients the `label`, of 64 bytes at most.
pub fn hello(
    name: &str,
    version: &str,
    reconnect_token: Option<&str>,
    label: Option<&str>,
) -> String {
    let mut msg = json!({
        "type": "hello",
        "api_revision": API_REVISION,
        "client": {"kind": "app", "platform": "linux", "name": name, "version": version},
    });
    if let Some(token) = reconnect_token {
        msg["reconnect_token"] = token.into();
    }
    if let Some(label) = label {
        msg["client"]["label"] = label.into();
    }
    msg.to_string()
}

pub fn request(id: &str, method: &str, payload: Value) -> String {
    json!({"type": "request", "id": id, "method": method, "payload": payload}).to_string()
}

/// The payload of a block's own method, such as [`terminal::TITLE`].
pub fn block(session: &str, block: &str, args: Value) -> Value {
    json!({"session_id": session, "block_id": block, "args": args})
}

/// The names of the creator of terminal blocks and of its block methods.
pub mod terminal {
    /// A terminal block's `creator_name`.
    pub const CREATOR: &str = "com.superlogical.terminal";
    /// What a block lists in its `ui` that a terminal renderer can draw.
    pub const UI: &str = "terminal";
    pub const RESIZE: &str = "com.superlogical.terminal.resize";
    pub const PROGRAM_STATUS: &str = "com.superlogical.terminal.program_status";
    pub const TITLE: &str = "com.superlogical.terminal.title";
    pub const WRITE: &str = "com.superlogical.terminal.write";
}

pub mod files {
    /// It copies files, and has no window.
    pub const FLAVOR: &str = "com.superlogical.fs.fs";
    pub const BROWSER: &str = "com.superlogical.fs.browser";
    pub const UPLOAD: &str = "com.superlogical.fs.upload_begin";
}

pub mod web {
    pub const CREATOR: &str = "org.fjordxy.web";
    pub const PAGE: &str = "org.fjordxy.web.page";
}

/// Declared by `share/wayland.lua`.
pub mod wayland {
    pub const CREATOR: &str = "org.fjordxy.wayland";
    pub const WINDOW: &str = "org.fjordxy.wayland.window";
    pub const ABOUT: &str = "org.fjordxy.wayland.about";
    pub const SHOW: &str = "org.fjordxy.wayland.show";
}

/// A failed call. Branch on `code`; `message` is for people and its wording
/// changes between releases.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: String,
    pub message: String,
    pub status: u64,
}

#[derive(Debug, PartialEq)]
pub enum Incoming {
    Welcome(Value),
    Response {
        id: String,
        /// The last event queued before the server started the request.
        /// Events at or below it are already in the result.
        seq: u64,
        result: Result<Value, RpcError>,
    },
    /// `payload` holds the event's own `type` and `payload`.
    Event {
        seq: u64,
        payload: Value,
    },
    /// A type this crate doesn't know. Newer servers add them; skip it.
    Unknown,
}

pub fn parse(text: &str) -> Result<Incoming, serde_json::Error> {
    let mut msg: Value = serde_json::from_str(text)?;
    let seq = msg["seq"].as_u64().unwrap_or(0);
    Ok(match msg["type"].as_str() {
        Some("welcome") => Incoming::Welcome(msg),
        Some("response") => Incoming::Response {
            id: msg["id"].as_str().unwrap_or_default().to_owned(),
            seq,
            result: match &msg["error"] {
                Value::Null => Ok(msg["payload"].take()),
                e => Err(RpcError {
                    code: e["code"].as_str().unwrap_or_default().to_owned(),
                    message: e["message"].as_str().unwrap_or_default().to_owned(),
                    status: e["status"].as_u64().unwrap_or(0),
                }),
            },
        },
        Some("event") => Incoming::Event {
            seq,
            payload: msg["payload"].take(),
        },
        _ => Incoming::Unknown,
    })
}

/// HELLO for a data connection. `None` when `ticket` isn't the 22 base64url
/// characters `data.connect` returns.
pub fn data_hello(ticket: &str) -> Option<[u8; 17]> {
    let ticket = URL_SAFE_NO_PAD.decode(ticket).ok()?;
    let mut msg = [0x01; 17];
    msg[1..].copy_from_slice(<&[u8; 16]>::try_from(&ticket[..]).ok()?);
    Some(msg)
}

/// RESUME: `received` is every stream byte used so far, across every
/// connection of the stream. It must be exact or the server ends the stream.
pub fn data_resume(token: &[u8; 16], received: u64) -> [u8; 25] {
    let mut msg = [0x02; 25];
    msg[1..17].copy_from_slice(token);
    msg[17..].copy_from_slice(&received.to_le_bytes());
    msg
}

#[derive(Debug, Clone, PartialEq)]
pub struct DataWelcome {
    /// For the next RESUME. Each WELCOME has a new one.
    pub token: [u8; 16],
    /// How long the server keeps a dropped stream.
    pub resume_ms: u32,
    /// Marks Rex's own messages in a terminal stream. See [`crate::term`].
    pub nonce: u64,
}

/// The server's answer to a HELLO or RESUME. `Err` is the REJECT reason, or 0
/// for a message that is neither.
pub fn data_welcome(msg: &[u8]) -> Result<DataWelcome, u8> {
    match msg {
        [0x81, rest @ ..] if rest.len() == 31 => Ok(DataWelcome {
            token: rest[..16].try_into().unwrap(),
            resume_ms: u32::from_le_bytes(rest[19..23].try_into().unwrap()),
            nonce: u64::from_le_bytes(rest[23..].try_into().unwrap()),
        }),
        [0x82, reason] => Err(*reason),
        _ => Err(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_carries_the_token_only_when_reconnecting() {
        let fresh: Value = serde_json::from_str(&hello("sc", "1", None, None)).unwrap();
        assert_eq!(fresh["type"], "hello");
        assert_eq!(fresh["api_revision"], 69);
        assert!(fresh.get("reconnect_token").is_none());
        let again: Value = serde_json::from_str(&hello("sc", "1", Some("t"), None)).unwrap();
        assert_eq!(again["reconnect_token"], "t");
    }

    #[test]
    fn a_hello_from_a_terminal_names_its_block_and_fits() {
        let block = "block:01a2ba4e-cf51-7b0c-992d-a9843335c63a";
        let from = hello("webxy", "10.20.30", None, Some(block));
        assert!(block.len() <= 64 && from.len() < 512);
        let from: Value = serde_json::from_str(&from).unwrap();
        assert_eq!(from["client"]["label"], block);
        assert_eq!(from["client"]["name"], "webxy");
    }

    #[test]
    fn a_block_method_s_arguments_go_under_args() {
        assert_eq!(
            block("session:s", "block:b", json!({"data": "ls\r"})),
            json!({"session_id": "session:s", "block_id": "block:b", "args": {"data": "ls\r"}})
        );
    }

    #[test]
    fn parses_each_kind_of_message() {
        let ok = r#"{"type":"response","id":"1","seq":4,"payload":{"a":1}}"#;
        assert_eq!(
            parse(ok).unwrap(),
            Incoming::Response {
                id: "1".into(),
                seq: 4,
                result: Ok(json!({"a": 1}))
            }
        );
        let failed = r#"{"type":"response","id":"2","seq":0,
            "error":{"code":"not_found","message":"block not found","status":404}}"#;
        let Incoming::Response { result: Err(e), .. } = parse(failed).unwrap() else {
            panic!("not an error response");
        };
        assert_eq!((e.code.as_str(), e.status), ("not_found", 404));
        let event = r#"{"type":"event","seq":2,"payload":{"type":"session_created","payload":{}}}"#;
        assert_eq!(
            parse(event).unwrap(),
            Incoming::Event {
                seq: 2,
                payload: json!({"type": "session_created", "payload": {}})
            }
        );
        assert_eq!(parse(r#"{"type":"later"}"#).unwrap(), Incoming::Unknown);
        assert!(parse("not json").is_err());
    }

    #[test]
    fn data_handshake_layouts() {
        // 16 bytes 0..=15 as base64url without padding.
        let hello = data_hello("AAECAwQFBgcICQoLDA0ODw").unwrap();
        assert_eq!(hello[0], 0x01);
        assert_eq!(hello[1..], (0..16).collect::<Vec<u8>>()[..]);
        assert_eq!(data_hello("AAEC"), None);
        assert_eq!(data_hello("not base64!"), None);

        let resume = data_resume(&[7; 16], 0x0102);
        assert_eq!(resume.len(), 25);
        assert_eq!(
            (resume[0], resume[1], resume[17], resume[18]),
            (0x02, 7, 0x02, 0x01)
        );

        let mut welcome = vec![0x81];
        welcome.extend([9; 16]);
        welcome.extend([0; 3]);
        welcome.extend(60_000u32.to_le_bytes());
        welcome.extend(42u64.to_le_bytes());
        assert_eq!(
            data_welcome(&welcome),
            Ok(DataWelcome {
                token: [9; 16],
                resume_ms: 60_000,
                nonce: 42
            })
        );
        assert_eq!(data_welcome(&[0x82, 0x03]), Err(3));
        assert_eq!(data_welcome(&welcome[..31]), Err(0));
    }
}
