//! What springchick and termxy say to each other on `term.sock`: lines of
//! JSON, a [`Call`] one way and an [`Event`] the other. Pure.

use std::path::PathBuf;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Where termxy listens.
pub fn socket() -> Option<PathBuf> {
    Some(sc_env::runtime_dir(std::env::var_os)?.join("springchick/term.sock"))
}

/// The link that a placeholder has for its offer to open the app again
/// (`share/wayland.lua`).
pub const REOPEN: &str = "springchick:reopen";

/// What springchick tells termxy.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "call", rename_all = "lowercase")]
pub enum Call {
    /// Every block to show. One that can't be read is left out.
    Blocks {
        #[serde(deserialize_with = "readable")]
        blocks: Vec<Block>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub id: String,
    pub session: String,
    pub server: String,
    /// Whose methods it answers ([`crate::view::Kind::creator`]).
    #[serde(default = "terminal")]
    pub creator: String,
    #[serde(default = "yes", deserialize_with = "bool_or_yes")]
    pub visible: bool,
}

/// What termxy tells springchick.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum Event {
    Hello {
        pid: u32,
    },
    /// It closed a block's window on purpose.
    Closed {
        #[serde(default)]
        block: String,
        #[serde(
            default,
            deserialize_with = "known",
            skip_serializing_if = "Option::is_none"
        )]
        why: Option<Closed>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<i64>,
    },
    /// The person pressed the offer to open the block's app again.
    Reopen {
        block: String,
    },
    /// The person pressed a path in the block, on the block's machine.
    Open {
        block: String,
        path: String,
    },
    /// It can't show a block.
    Failed {
        #[serde(default)]
        block: String,
        #[serde(
            default,
            deserialize_with = "known",
            skip_serializing_if = "Option::is_none"
        )]
        why: Option<Failed>,
        #[serde(default)]
        message: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Closed {
    Exited,
    Asked,
    Gone,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Failed {
    Snapshot,
}

impl Call {
    pub fn parse(line: &[u8]) -> Option<Call> {
        serde_json::from_slice(line).ok()
    }

    /// Without the newline that ends it.
    pub fn line(&self) -> String {
        serde_json::to_string(self).expect("a call is plain JSON")
    }
}

impl Event {
    pub fn parse(line: &[u8]) -> Option<Event> {
        serde_json::from_slice(line).ok()
    }

    /// Without the newline that ends it.
    pub fn line(&self) -> String {
        serde_json::to_string(self).expect("an event is plain JSON")
    }
}

fn yes() -> bool {
    true
}

fn terminal() -> String {
    crate::proto::terminal::CREATOR.to_owned()
}

fn bool_or_yes<'de, D: Deserializer<'de>>(from: D) -> Result<bool, D::Error> {
    Ok(Value::deserialize(from)?.as_bool().unwrap_or(true))
}

fn known<'de, D: Deserializer<'de>, T: DeserializeOwned>(from: D) -> Result<Option<T>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(from)?).ok())
}

fn readable<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<Block>, D::Error> {
    let list = Vec::<Value>::deserialize(from)?;
    Ok(list
        .into_iter()
        .filter_map(|block| serde_json::from_value(block).ok())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(id: &str, visible: bool) -> Block {
        Block {
            id: id.to_owned(),
            session: "session:1".to_owned(),
            server: "/s".to_owned(),
            creator: "c".to_owned(),
            visible,
        }
    }

    fn both_ways_call(call: Call, line: &str) {
        assert_eq!(call.line(), line);
        assert_eq!(Call::parse(line.as_bytes()), Some(call));
    }

    fn both_ways_event(event: Event, line: &str) {
        assert_eq!(event.line(), line);
        assert_eq!(Event::parse(line.as_bytes()), Some(event));
    }

    #[test]
    fn a_list_of_blocks_is_one_line() {
        both_ways_call(
            Call::Blocks { blocks: vec![] },
            r#"{"call":"blocks","blocks":[]}"#,
        );
        both_ways_call(
            Call::Blocks {
                blocks: vec![block("block:1", true), block("block:2", false)],
            },
            concat!(
                r#"{"call":"blocks","blocks":["#,
                r#"{"id":"block:1","session":"session:1","server":"/s","creator":"c","visible":true},"#,
                r#"{"id":"block:2","session":"session:1","server":"/s","creator":"c","visible":false}]}"#
            ),
        );
    }

    #[test]
    fn a_block_that_cannot_be_read_is_left_out() {
        let line = concat!(
            r#"{"call":"blocks","new":1,"blocks":[{"id":"block:1"},7,"#,
            r#"{"id":"block:2","session":"session:1","server":"/s","creator":"c","visible":"?","new":1},"#,
            r#"{"id":3,"session":"session:1","server":"/s"}]}"#
        );
        assert_eq!(
            Call::parse(line.as_bytes()),
            Some(Call::Blocks {
                blocks: vec![block("block:2", true)]
            })
        );
    }

    #[test]
    fn a_block_of_no_creator_is_a_terminal() {
        let line = r#"{"call":"blocks","blocks":[{"id":"b","session":"s","server":"/s"}]}"#;
        let Some(Call::Blocks { blocks }) = Call::parse(line.as_bytes()) else {
            panic!("no list");
        };
        assert_eq!(blocks[0].creator, "com.superlogical.terminal");
    }

    #[test]
    fn what_is_no_list_is_no_call() {
        for line in [
            "nonsense",
            r#"{"blocks":[]}"#,
            r#"{"call":"other","blocks":[]}"#,
            r#"{"call":"blocks"}"#,
            r#"{"call":"blocks","blocks":{}}"#,
        ] {
            assert_eq!(Call::parse(line.as_bytes()), None, "{line}");
        }
    }

    #[test]
    fn events_are_one_line_each() {
        both_ways_event(Event::Hello { pid: 42 }, r#"{"event":"hello","pid":42}"#);
        both_ways_event(
            Event::Reopen {
                block: "b".to_owned(),
            },
            r#"{"event":"reopen","block":"b"}"#,
        );
        both_ways_event(
            Event::Closed {
                block: "b".to_owned(),
                why: Some(Closed::Exited),
                code: Some(3),
            },
            r#"{"event":"closed","block":"b","why":"exited","code":3}"#,
        );
        both_ways_event(
            Event::Closed {
                block: "b".to_owned(),
                why: Some(Closed::Asked),
                code: None,
            },
            r#"{"event":"closed","block":"b","why":"asked"}"#,
        );
        both_ways_event(
            Event::Closed {
                block: "b".to_owned(),
                why: Some(Closed::Gone),
                code: None,
            },
            r#"{"event":"closed","block":"b","why":"gone"}"#,
        );
        both_ways_event(
            Event::Failed {
                block: "b".to_owned(),
                why: Some(Failed::Snapshot),
                message: "x".to_owned(),
            },
            r#"{"event":"failed","block":"b","why":"snapshot","message":"x"}"#,
        );
    }

    #[test]
    fn an_event_is_read_without_what_the_reader_does_not_need() {
        assert_eq!(
            Event::parse(br#"{"event":"closed","block":"b","new":1}"#),
            Some(Event::Closed {
                block: "b".to_owned(),
                why: None,
                code: None,
            })
        );
        assert_eq!(
            Event::parse(br#"{"event":"failed","block":"b","why":"snapshot"}"#),
            Some(Event::Failed {
                block: "b".to_owned(),
                why: Some(Failed::Snapshot),
                message: String::new(),
            })
        );
        assert_eq!(
            Event::parse(br#"{"event":"closed","block":"b","why":"new"}"#),
            Some(Event::Closed {
                block: "b".to_owned(),
                why: None,
                code: None,
            })
        );
        assert_eq!(Event::parse(br#"{"event":"other"}"#), None);
        assert_eq!(Event::parse(br#"{"pid":42}"#), None);
    }
}
