use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::thread;

use serde_json::{json, Value};
use webxy_vault::flow::Answer;
use webxy_vault::secret::Secret;
use webxy_vault::wire::{Account, Ask};

pub enum Op {
    Unlock(Secret),
    Find(Ask),
    Finish(String),
    Drop,
    Forget,
}

impl Op {
    fn line(&self) -> String {
        let said = match self {
            Op::Unlock(password) => json!({"op": "unlock", "password": password.expose()}),
            Op::Find(ask) => json!({
                "op": "find", "kind": ask.kind, "origin": ask.origin, "publicKey": ask.public_key,
            }),
            Op::Finish(credential) => json!({"op": "finish", "credential": credential}),
            Op::Drop => json!({"op": "drop"}),
            Op::Forget => json!({"op": "forget"}),
        };
        format!("{said}\n")
    }

    fn is_answered(&self) -> bool {
        !matches!(self, Op::Drop | Op::Forget)
    }
}

pub fn read(line: &str) -> Answer {
    let Ok(said) = serde_json::from_str::<Value>(line) else {
        return Answer::Error("something unreadable".into());
    };
    let text = |from: &Value, name: &str| from[name].as_str().unwrap_or_default().to_owned();
    if let Some(code) = said["refused"].as_i64() {
        return Answer::Refused(code);
    }
    if said["error"].is_string() {
        return Answer::Error(text(&said, "error"));
    }
    if said["wrong"].is_string() {
        return Answer::Wrong;
    }
    if said["response"].is_object() {
        return Answer::Response(said["response"].clone());
    }
    if let Some(accounts) = said["accounts"].as_array() {
        return Answer::Found {
            site: text(&said, "site"),
            name: text(&said, "name"),
            accounts: accounts
                .iter()
                .map(|a| Account {
                    id: text(a, "id"),
                    name: text(a, "name"),
                })
                .collect(),
        };
    }
    if said["ok"] == true {
        return Answer::Unlocked;
    }
    Answer::Error("something unexpected".into())
}

/// Answers come in the order of what was asked; `None` is the core's end.
pub fn start(
    program: &Path,
    vault: &Path,
    send: impl Fn(Option<Answer>) + Send + 'static,
) -> io::Result<Sender<Op>> {
    let mut child = Command::new(program)
        .arg(vault)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let (Some(mut to), Some(from)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(io::Error::other("no pipe to the core"));
    };
    let (tx, rx) = mpsc::channel::<Op>();
    thread::spawn(move || {
        let mut from = BufReader::new(from);
        for op in rx {
            let mut line = String::new();
            let said = to
                .write_all(op.line().as_bytes())
                .and_then(|()| to.flush())
                .and_then(|()| from.read_line(&mut line));
            if !matches!(said, Ok(1..)) {
                break;
            }
            if op.is_answered() {
                send(Some(read(&line)));
            }
        }
        drop(to);
        let _ = child.wait();
        send(None);
    });
    Ok(tx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_core_says_is_read_and_nothing_unknown_opens_the_vault() {
        assert_eq!(read(r#"{"ok":true}"#), Answer::Unlocked);
        assert_eq!(read(r#"{"wrong":"Invalid credentials"}"#), Answer::Wrong);
        assert_eq!(read(r#"{"refused":28}"#), Answer::Refused(28));
        for odd in ["", "{}", "[]", r#"{"ok":1}"#, r#"{"ok":"true"}"#] {
            assert!(matches!(read(odd), Answer::Error(_)), "{odd}");
        }
    }
}
