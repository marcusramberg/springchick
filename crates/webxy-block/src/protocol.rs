//! The lines a Rex server and a block plugin send each other: one compact
//! JSON object a line, each with a `type`. As seen from rex 1.0.2 (API
//! revision 47) and 1.1.0 (57); the server speaks first.

use std::path::PathBuf;

use serde_json::{json, Value};

use crate::page::Refusal;

pub const CREATOR: &str = "com.fjordxy.web";
pub const FLAVOR: &str = "page";
/// The newest API revision this was run against.
pub const API_REVISION: u64 = 47;

/// A line from the server.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Hello {
        api_revision: u64,
        state_dir: Option<PathBuf>,
        /// The plugin's `settings` in the server's init.lua, if it has any.
        settings: Option<Value>,
    },
    Create {
        id: Value,
        block: String,
        creator: String,
        flavor: String,
        options: Value,
    },
    Restore {
        id: Value,
        block: String,
        options: Value,
        /// Left out when the last snapshot wrote no files.
        dir: Option<PathBuf>,
    },
    Snapshot {
        id: Value,
        block: String,
        dir: Option<PathBuf>,
    },
    Close {
        id: Value,
        block: String,
    },
    Call {
        id: Value,
        block: String,
        method: String,
        args: Value,
    },
    Ping {
        id: Value,
    },
    /// Something of the session's that every block hears. Unanswered for
    /// five seconds, the server starts the whole plugin again.
    Event {
        block: String,
        seq: Value,
    },
    /// The server has one of this plugin's `block.action`s.
    Ack,
    /// Snapshots follow, then `shutdown`.
    Stopping,
    Shutdown,
    /// A type this does not know. With an `id` it waits for an answer.
    Unknown {
        kind: String,
        id: Option<Value>,
    },
}

/// A line read. `None` for what is not a JSON object with a `type`.
pub fn parse(line: &str) -> Option<Incoming> {
    let message: Value = serde_json::from_str(line).ok()?;
    let kind = message.get("type")?.as_str()?;
    let text = |name: &str| {
        message
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let member = |name: &str| message.get(name).cloned().unwrap_or(Value::Null);
    let path = |name: &str| message.get(name).and_then(Value::as_str).map(PathBuf::from);
    let id = member("id");
    let block = text("block_id");
    Some(match kind {
        "hello" => Incoming::Hello {
            api_revision: message
                .get("api_revision")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            state_dir: path("state_dir"),
            settings: message.get("settings").cloned(),
        },
        "block.create" => Incoming::Create {
            id,
            block,
            creator: text("creator"),
            flavor: text("flavor"),
            options: member("options"),
        },
        "block.restore" => Incoming::Restore {
            id,
            block,
            options: member("options"),
            dir: path("dir"),
        },
        "block.snapshot" => Incoming::Snapshot {
            id,
            block,
            dir: path("dir"),
        },
        "block.close" => Incoming::Close { id, block },
        "block.call" => Incoming::Call {
            id,
            block,
            method: text("method"),
            args: member("args"),
        },
        "ping" => Incoming::Ping { id },
        "block.event" => Incoming::Event {
            block,
            seq: member("seq"),
        },
        "ack" => Incoming::Ack,
        "stopping" => Incoming::Stopping,
        "shutdown" => Incoming::Shutdown,
        other => Incoming::Unknown {
            kind: other.to_owned(),
            id: message.get("id").filter(|id| !id.is_null()).cloned(),
        },
    })
}

pub fn reply(id: &Value, result: Value) -> Value {
    json!({"type": "reply", "id": id, "result": result})
}

pub fn refuse(id: &Value, refusal: &Refusal) -> Value {
    json!({"type": "reply", "id": id,
        "error": {"code": refusal.code, "message": refusal.message}})
}

pub fn ack(block: &str, seq: &Value) -> Value {
    json!({"type": "ack", "block_id": block, "seq": seq})
}

/// An event of a block's, for the session's clients. `seq` counts a block's
/// own actions, from one, since this plugin started.
pub fn event(block: &str, seq: u64, name: &str, payload: Value) -> Value {
    json!({"type": "block.action", "block_id": block, "seq": seq,
        "action": {"type": "event", "payload": {"name": name, "payload": payload}}})
}

/// The answer to `shutdown`, and with a reason the refusal to start at all.
pub fn bye(reason: Option<&str>) -> Value {
    match reason {
        Some(reason) => json!({"type": "bye", "reason": reason}),
        None => json!({"type": "bye"}),
    }
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": properties, "required": required,
        "additionalProperties": false})
}

/// What this plugin makes and what its blocks answer to.
pub fn welcome(server_revision: u64) -> Value {
    let url = |description: &str| json!({"type": "string", "description": description});
    let revision =
        json!({"type": "integer", "description": "Counts the page's changes; one more with each."});
    let title =
        json!({"type": "string", "description": "The page's title; empty while it has none."});
    let none = object(json!({}), &[]);
    let counted = object(json!({"revision": revision}), &["revision"]);
    let state = object(
        json!({
            "url": url("The page's address."),
            "title": title,
            "session": {"type": "string", "description":
                "The window's back/forward list as it serialised it, in base64; empty before a window has given one."},
            "revision": revision,
            "asked": {"type": "integer", "description":
                "The revision of the last navigate; 0 when there was none."},
        }),
        &["url", "title", "session", "revision", "asked"],
    );
    let reported = object(
        json!({
            "revision": revision,
            "stale": {"type": "boolean", "description":
                "The report was from before the last navigate and nothing was taken."},
            "url": url("With stale: the address the page was asked to go to, or has gone to since."),
        }),
        &["revision"],
    );
    let methods = json!({
        "state": {
            "description": "Return the page's address, title, back/forward list and revision.",
            "input_schema": none,
            "output_schema": state,
        },
        "report": {
            "description": "For the page's window: say what the page now is. Emits state_changed, unless nothing differs.",
            "input_schema": object(json!({
                "url": url("The address the window shows."),
                "title": title,
                "session": {"type": "string", "description":
                    "The window's back/forward list, in base64, at most 1 MiB. Left out, the stored one stays."},
                "base": {"type": "integer", "description":
                    "The revision the window last knew. From before the last navigate, the report is stale."},
            }), &["url"]),
            "output_schema": reported,
        },
        "navigate": {
            "description": "Ask the page to go to an address. Emits navigate_asked, which its window follows, and state_changed.",
            "input_schema": object(json!({
                "url": url("about:blank, or an address starting with http:// or https://."),
            }), &["url"]),
            "output_schema": counted,
        },
        "proxy": {
            "description": "How a window on the server's machine, or one that forwards the port, reaches the proxy that keeps the profile. Starts the proxy if it is not running. The token is the profile's secret, and is said only to what answers with the pin's certificate.",
            "input_schema": none,
            "output_schema": object(json!({
                "address": {"type": "string", "description": "Where the proxy listens, as 127.0.0.1:PORT."},
                "token": {"type": "string", "description": "The proxy's secret: 64 hex digits."},
                "pin": {"type": "string", "description": "The SHA-256 of the certificate the proxy itself answers with: 64 hex digits."},
                "ca_pem": {"type": "string", "description": "The authority the proxy answers for sites with, which the window's engine must trust."},
                "profile": {"type": "string", "description": "The profile whose cookies and storage the proxy keeps."},
            }), &["address", "token", "pin", "ca_pem", "profile"]),
        },
    });
    let events = json!({
        "state_changed": object(json!({
            "url": url("The page's address."),
            "title": title,
            "revision": revision,
        }), &["url", "title", "revision"]),
        "navigate_asked": object(json!({
            "url": url("The address the page is asked to go to."),
            "revision": revision,
        }), &["url", "revision"]),
    });
    json!({
        "type": "welcome",
        "api_revision": server_revision.min(API_REVISION),
        "version": env!("CARGO_PKG_VERSION"),
        "creators": [{
            "name": CREATOR,
            "title": "Web",
            "description": "Web pages, drawn by the client and kept by a proxy on this machine.",
            "flavors": [{
                "name": FLAVOR,
                "title": "Web page",
                "description": "One web page, with its address, title and back/forward list.",
                "options_schema": {"type": "object", "properties": {
                    "url": url("The address to open: about:blank, or one starting with http:// or https://. Left out, about:blank.")},
                    "additionalProperties": false},
                "ui": [CREATOR],
            }],
            "api": {"methods": methods, "events": events},
        }],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: &str = "block:01a29ee5-465e-7d5c-96c8-0eb6c5c6b718";
    const CALLER: &str = r#""caller":{"client_id":"client:01a29ee5-465c-7e95-bc08-d5e1df93ea80","principal":{"kind":"peer","transport":"unix","display":"uid 1000","remote_addr":"@","uid":1000,"gid":100,"pid":1085141}}"#;

    #[test]
    fn the_servers_hello_gives_its_revision_folder_and_settings() {
        let line = r#"{"type":"hello","api_revision":47,"rex_version":"1.0.2-snapshot.3291","name":"web","state_dir":"/srv/plugins/state/web","scratch_dir":"/srv/plugins/run/1/scratch/web","host_id":"52213e9e-5d4f-425c-81d4-329f58602ba7","sessions_saved":true,"settings":{"greeting":"hi"},"data_endpoint":"/run/rex/plugins/2444/1/1.sock"}"#;
        assert_eq!(
            parse(line),
            Some(Incoming::Hello {
                api_revision: 47,
                state_dir: Some(PathBuf::from("/srv/plugins/state/web")),
                settings: Some(json!({"greeting": "hi"})),
            })
        );
        // 1.1.0 without settings in init.lua leaves the member out.
        let bare = r#"{"type":"hello","api_revision":57,"rex_version":"1.1.0-preview.1","name":"web","state_dir":"/s","scratch_dir":"/r","host_id":"c770","sessions_saved":true,"data_endpoint":"/e.sock"}"#;
        assert_eq!(
            parse(bare),
            Some(Incoming::Hello {
                api_revision: 57,
                state_dir: Some(PathBuf::from("/s")),
                settings: None,
            })
        );
    }

    #[test]
    fn a_block_is_made_restored_snapshot_and_closed_by_id() {
        let create = format!(
            r#"{{"type":"block.create","id":1,"timeout_ms":30000,"session_id":"session:01a29ee5-4438-761b-82ae-910f8950bb4f","block_id":"{BLOCK}","creator":"com.fjordxy.web","flavor":"page","options":{{"url":"https://example.org/"}},{CALLER}}}"#
        );
        assert_eq!(
            parse(&create),
            Some(Incoming::Create {
                id: json!(1),
                block: BLOCK.into(),
                creator: "com.fjordxy.web".into(),
                flavor: "page".into(),
                options: json!({"url": "https://example.org/"}),
            })
        );
        let restore = format!(
            r#"{{"type":"block.restore","id":1,"timeout_ms":30000,"session_id":"session:01a2","block_id":"{BLOCK}","creator":"com.fjordxy.web","flavor":"page","options":{{"url":"https://example.org/"}},"dir":"/srv/scratch/web/restore-2610578040"}}"#
        );
        assert_eq!(
            parse(&restore),
            Some(Incoming::Restore {
                id: json!(1),
                block: BLOCK.into(),
                options: json!({"url": "https://example.org/"}),
                dir: Some(PathBuf::from("/srv/scratch/web/restore-2610578040")),
            })
        );
        let bare = format!(r#"{{"type":"block.restore","id":2,"block_id":"{BLOCK}"}}"#);
        assert_eq!(
            parse(&bare),
            Some(Incoming::Restore {
                id: json!(2),
                block: BLOCK.into(),
                options: Value::Null,
                dir: None,
            })
        );
        let snapshot = format!(
            r#"{{"type":"block.snapshot","id":4,"timeout_ms":10000,"block_id":"{BLOCK}","dir":"/srv/scratch/web/snapshot-1794706253"}}"#
        );
        assert_eq!(
            parse(&snapshot),
            Some(Incoming::Snapshot {
                id: json!(4),
                block: BLOCK.into(),
                dir: Some(PathBuf::from("/srv/scratch/web/snapshot-1794706253")),
            })
        );
        let close =
            format!(r#"{{"type":"block.close","id":9,"timeout_ms":10000,"block_id":"{BLOCK}"}}"#);
        assert_eq!(
            parse(&close),
            Some(Incoming::Close {
                id: json!(9),
                block: BLOCK.into()
            })
        );
    }

    #[test]
    fn a_call_carries_its_method_and_arguments() {
        let call = format!(
            r#"{{"type":"block.call","id":2,"block_id":"{BLOCK}","method":"navigate","args":{{"url":"https://rex.example/a"}},{CALLER}}}"#
        );
        assert_eq!(
            parse(&call),
            Some(Incoming::Call {
                id: json!(2),
                block: BLOCK.into(),
                method: "navigate".into(),
                args: json!({"url": "https://rex.example/a"}),
            })
        );
    }

    #[test]
    fn the_small_messages_are_told_apart() {
        assert_eq!(
            parse(r#"{"type":"ping","id":3,"timeout_ms":10000}"#),
            Some(Incoming::Ping { id: json!(3) })
        );
        let event = format!(
            r#"{{"type":"block.event","block_id":"{BLOCK}","seq":3,"event":{{"type":"focus","payload":{{"action":"in"}}}}}}"#
        );
        assert_eq!(
            parse(&event),
            Some(Incoming::Event {
                block: BLOCK.into(),
                seq: json!(3)
            })
        );
        let acked = format!(r#"{{"type":"ack","block_id":"{BLOCK}","seq":1}}"#);
        assert_eq!(parse(&acked), Some(Incoming::Ack));
        assert_eq!(parse(r#"{"type":"stopping"}"#), Some(Incoming::Stopping));
        assert_eq!(
            parse(r#"{"type":"shutdown","grace_ms":5000}"#),
            Some(Incoming::Shutdown)
        );
    }

    #[test]
    fn an_unknown_type_is_passed_over_and_says_whether_it_waits() {
        assert_eq!(
            parse(r#"{"type":"block.resize","block_id":"b","cols":80}"#),
            Some(Incoming::Unknown {
                kind: "block.resize".into(),
                id: None
            })
        );
        assert_eq!(
            parse(r#"{"type":"block.frobnicate","id":12}"#),
            Some(Incoming::Unknown {
                kind: "block.frobnicate".into(),
                id: Some(json!(12))
            })
        );
        for junk in [
            "",
            "not json",
            "[1,2]",
            "7",
            "{}",
            r#"{"type":7}"#,
            "{\"type\":",
        ] {
            assert_eq!(parse(junk), None, "{junk:?}");
        }
    }

    #[test]
    fn each_line_this_sends_is_one_compact_object_in_the_shape_the_server_took() {
        // Compared with the lines the spike sent, whatever order the names
        // come out in.
        let same = |sent: Value, taken: &str| {
            let line = sent.to_string();
            assert!(!line.contains('\n'), "{line}");
            assert_eq!(sent, serde_json::from_str::<Value>(taken).unwrap());
        };
        same(
            reply(&json!(1), json!({})),
            r#"{"id":1,"result":{},"type":"reply"}"#,
        );
        same(
            refuse(&json!(7), &Refusal::bad("url is required")),
            r#"{"error":{"code":"invalid_input","message":"url is required"},"id":7,"type":"reply"}"#,
        );
        same(
            ack(BLOCK, &json!(2)),
            r#"{"block_id":"block:01a29ee5-465e-7d5c-96c8-0eb6c5c6b718","seq":2,"type":"ack"}"#,
        );
        same(
            event(
                BLOCK,
                1,
                "state_changed",
                json!({"url": "https://rex.example/a", "title": "", "revision": 1}),
            ),
            r#"{"action":{"payload":{"name":"state_changed","payload":{"revision":1,"title":"","url":"https://rex.example/a"}},"type":"event"},"block_id":"block:01a29ee5-465e-7d5c-96c8-0eb6c5c6b718","seq":1,"type":"block.action"}"#,
        );
        same(bye(None), r#"{"type":"bye"}"#);
        same(
            bye(Some("listen is not an address")),
            r#"{"reason":"listen is not an address","type":"bye"}"#,
        );
        assert!(!welcome(47).to_string().contains('\n'));
    }

    #[test]
    fn the_welcome_answers_with_the_older_of_the_two_revisions() {
        assert_eq!(welcome(57)["api_revision"], 47);
        assert_eq!(welcome(47)["api_revision"], 47);
        assert_eq!(welcome(40)["api_revision"], 40);
        assert_eq!(welcome(47)["type"], "welcome");
        assert_eq!(welcome(47)["version"], env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn the_welcome_declares_one_creator_its_flavor_methods_and_events() {
        let welcome = welcome(47);
        let creators = welcome["creators"].as_array().unwrap();
        assert_eq!(creators.len(), 1);
        let creator = &creators[0];
        assert_eq!(creator["name"], "com.fjordxy.web");
        assert_eq!(creator["title"], "Web");
        let flavors = creator["flavors"].as_array().unwrap();
        assert_eq!(flavors.len(), 1);
        assert_eq!(flavors[0]["name"], "page");
        assert_eq!(flavors[0]["title"], "Web page");
        assert_eq!(flavors[0]["ui"], json!(["com.fjordxy.web"]));
        assert_eq!(
            flavors[0]["options_schema"]["properties"]["url"]["type"],
            "string"
        );
        assert!(flavors[0]["options_schema"].get("required").is_none());
        let methods = creator["api"]["methods"].as_object().unwrap();
        let mut names: Vec<&str> = methods.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, ["navigate", "proxy", "report", "state"]);
        for (name, method) in methods {
            assert!(method["description"].is_string(), "{name}");
            assert_eq!(method["input_schema"]["type"], "object", "{name}");
            assert_eq!(method["output_schema"]["type"], "object", "{name}");
        }
        assert_eq!(
            methods["report"]["input_schema"]["required"],
            json!(["url"])
        );
        assert_eq!(
            methods["navigate"]["input_schema"]["required"],
            json!(["url"])
        );
        assert_eq!(
            methods["state"]["output_schema"]["required"],
            json!(["url", "title", "session", "revision", "asked"])
        );
        assert_eq!(
            methods["proxy"]["output_schema"]["required"],
            json!(["address", "token", "pin", "ca_pem", "profile"])
        );
        let events = creator["api"]["events"].as_object().unwrap();
        let mut names: Vec<&str> = events.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, ["navigate_asked", "state_changed"]);
        assert!(events["state_changed"]["properties"]
            .get("session")
            .is_none());
    }
}
