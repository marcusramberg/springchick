//! Finding and opening blocks on a Rex server.

use std::time::{Duration, Instant};

use sc_rex::proto::Incoming;
use sc_rex::watch::BETWEEN;
use sc_rex::{Control, Data, Error, Link, verbs};
use serde_json::{Value, json};

pub const NAME: &str = "termxy";
pub const HANDSHAKE: Duration = Duration::from_secs(5);

pub fn control(server: &str, token: Option<&str>) -> Result<Control<Link>, Error> {
    let link = sc_rex::connect(server).map_err(Error::Io)?;
    link.set_timeout(Some(HANDSHAKE)).map_err(Error::Io)?;
    Control::open(link, NAME, token)
}

pub fn data(
    control: &mut Control<Link>,
    server: &str,
    session: &str,
    block: &str,
) -> Result<Data<Link>, Error> {
    let link = sc_rex::connect(server).map_err(Error::Io)?;
    link.set_timeout(Some(HANDSHAKE)).map_err(Error::Io)?;
    control.terminal(link, session, block)
}

/// Where a block is, and why it takes no calls when what made it is not there.
#[derive(Debug, PartialEq, Eq)]
pub struct Held {
    pub session: String,
    pub missing: Option<Missing>,
}

/// A block that nothing draws, in its server's words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing {
    pub label: String,
    pub why: String,
}

impl Missing {
    fn of(block: &Value) -> Option<Missing> {
        let out = &block["availability"];
        // Calls wait for one that is starting.
        if out.is_null() || out["state"] == "starting" {
            return None;
        }
        let words = out["message"].as_str().or_else(|| out["reason"].as_str());
        Some(Missing {
            label: block["label"].as_str().unwrap_or_default().to_owned(),
            why: words.unwrap_or_default().to_owned(),
        })
    }

    /// What its window shows, for a terminal that wide.
    pub fn text(&self, cols: u16) -> String {
        let clean = |text: &str| -> String { text.chars().filter(|c| !c.is_control()).collect() };
        let mut text = format!("\x1b[?25l\x1b]2;{}\x07", clean(&self.label));
        let lines = [
            "Nothing on its machine can show this window now:".to_owned(),
            clean(&self.why),
            "It comes back when its plugin does. Close it if you don't need it.".to_owned(),
        ];
        for line in lines {
            let mut room = 0;
            for word in line.split_whitespace() {
                let long = word.chars().count() + 1;
                if long > room {
                    text.push_str("\r\n");
                    room = usize::from(cols).saturating_sub(2).max(long);
                }
                text.push(' ');
                text.push_str(word);
                room -= long;
            }
            text.push_str("\r\n");
        }
        text
    }
}

/// The session that has `block`, on a connection that has asked for nothing
/// yet: it is let ask about every session first.
pub fn find(control: &mut Control<Link>, block: &str) -> Result<Option<Held>, Error> {
    let (all, _) = verbs::attach_all(control)?;
    for (session, _) in verbs::sessions(&all) {
        // A block that is moved is in its new session's view only after the
        // event that it was made there.
        match control.call("session.list_blocks", json!({"session_id": session})) {
            Ok((held, _)) => {
                if let Some(held) = held_in(&held, session, block) {
                    return Ok(Some(held));
                }
            }
            Err(Error::Rpc(_)) => {}
            Err(e) => return Err(e),
        }
    }
    let wait = |link: &Link, time| link.set_timeout(Some(time)).map_err(Error::Io);
    wait(control.get_ref(), BETWEEN)?;
    let until = Instant::now() + BETWEEN;
    let mut home = None;
    while home.is_none() && Instant::now() < until {
        if let Some(Incoming::Event { payload, .. }) = control.poll()? {
            home = made(&payload, block);
        }
    }
    wait(control.get_ref(), HANDSHAKE)?;
    Ok(home.map(|session| Held {
        session,
        missing: None,
    }))
}

fn held_in(held: &Value, session: &str, block: &str) -> Option<Held> {
    let mut blocks = held["blocks"].as_array().into_iter().flatten();
    let about = blocks.find(|b| b["block_id"] == block)?;
    Some(Held {
        session: session.to_owned(),
        missing: Missing::of(about),
    })
}

/// The session `event` says `block` was made in.
fn made(event: &Value, block: &str) -> Option<String> {
    let (there, told) = (&event["payload"], &event["payload"]["event"]);
    let made = told["type"] == "block_created" && told["payload"]["block_id"] == block;
    there["session_id"]
        .as_str()
        .filter(|_| made)
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn about(availability: Value) -> Value {
        json!({"blocks": [{"block_id": "block:1", "label": "maps", "availability": availability}]})
    }

    #[test]
    fn a_block_is_missing_only_when_its_server_says_that_nothing_answers_for_it() {
        let held = |about: Value| held_in(&about, "session:1", "block:1").unwrap().missing;
        assert_eq!(held(json!({"blocks": [{"block_id": "block:1"}]})), None);
        assert_eq!(
            held(about(json!({"state": "starting", "reason": "x"}))),
            None
        );
        for state in ["unavailable", "a new one"] {
            let out = json!({"state": state, "reason": "creator_missing"});
            assert_eq!(held(about(out)).unwrap().why, "creator_missing", "{state}");
        }
    }

    #[test]
    fn what_is_said_of_a_missing_block_fits_its_window_and_carries_no_control_character() {
        let missing = Missing {
            label: "a\x1b]2;b\x07".to_owned(),
            why: "it waits\x1b[31m for com.example.a.long.name.of.one".to_owned(),
        };
        for cols in [1, 20, 80] {
            let text = missing.text(cols);
            assert_eq!(text.matches('\x1b').count(), 2);
            let lines = text
                .split("\r\n")
                .skip(1)
                .filter(|l| l.trim().contains(' '));
            assert!(
                lines.map(|l| l.chars().count()).all(|n| n <= cols.into()),
                "{cols}: {text:?}"
            );
        }
    }
}
