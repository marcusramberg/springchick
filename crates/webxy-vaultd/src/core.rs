use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;

use serde_json::{json, Value};
use webxy_vault::flow::Answer;
use webxy_vault::secret::Secret;
use webxy_vault::sync::Event;
use webxy_vault::wire::{Account, Ask, Login};

pub enum Op {
    Unlock(Secret),
    CheckPin(Secret),
    SetPin(Secret),
    Find(Ask),
    Finish(String),
    Logins(String),
    Login {
        origin: String,
        id: String,
    },
    Compare(Login),
    Save(Login, Option<String>),
    Drop,
    Forget,
    /// The vault as it is sent, to a file.
    Copy(PathBuf),
    /// Of a file into the vault, with its password where that is another.
    Merge(PathBuf, Option<Secret>),
}

#[derive(Debug, PartialEq)]
pub enum Said {
    Flow(Answer),
    Sync(Event),
    Ended,
}

impl Op {
    fn line(&self) -> String {
        let said = match self {
            Op::Unlock(password) => json!({"op": "unlock", "password": password.expose()}),
            Op::CheckPin(pin) => json!({"op": "pin", "pin": pin.expose()}),
            Op::SetPin(pin) => json!({"op": "set_pin", "pin": pin.expose()}),
            Op::Find(ask) => json!({
                "op": "find", "kind": ask.kind, "origin": ask.origin, "publicKey": ask.public_key,
            }),
            Op::Finish(credential) => json!({"op": "finish", "credential": credential}),
            Op::Logins(origin) => json!({"op": "logins", "origin": origin}),
            Op::Login { origin, id } => json!({"op": "login", "origin": origin, "id": id}),
            Op::Compare(login) => json!({
                "op": "compare", "origin": login.origin, "name": login.name, "password": login.password,
            }),
            Op::Save(login, id) => json!({
                "op": "save", "origin": login.origin, "name": login.name, "password": login.password,
                "id": id.as_deref().unwrap_or_default(),
            }),
            Op::Drop => json!({"op": "drop"}),
            Op::Forget => json!({"op": "forget"}),
            Op::Copy(to) => json!({"op": "copy", "to": to}),
            Op::Merge(from, password) => json!({
                "op": "merge", "from": from,
                "password": password.as_ref().map(Secret::expose).unwrap_or_default(),
            }),
        };
        format!("{said}\n")
    }

    fn answer(&self, line: &str) -> Option<Said> {
        match self {
            Op::Drop | Op::Forget => None,
            Op::Copy(_) | Op::Merge(..) => Some(Said::Sync(read_sync(line))),
            _ => Some(Said::Flow(read(line))),
        }
    }
}

fn read_sync(line: &str) -> Event {
    let said: Value = serde_json::from_str(line).unwrap_or_default();
    let text = |name: &str| said[name].as_str().map(str::to_owned);
    if let (Some(print), Some(vault)) = (text("copied"), text("vault")) {
        return Event::Copied { print, vault };
    }
    if let (Some(print), Some(vault), Some(more)) =
        (text("merged"), text("vault"), said["more"].as_bool())
    {
        return Event::Merged { print, vault, more };
    }
    for (name, event) in [
        ("other_key", Event::OtherKey),
        ("unrelated", Event::Unrelated),
        ("shut", Event::Shut),
    ] {
        if said[name] == true {
            return event;
        }
    }
    Event::Failed(text("error").unwrap_or_else(|| "something unexpected".into()))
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
                    title: text(a, "title"),
                })
                .collect(),
        };
    }
    let login = &said["login"];
    if let Some(password) = login["password"].as_str() {
        return Answer::Login {
            name: text(login, "name"),
            password: Secret::new(password),
        };
    }
    match said["known"].as_str() {
        Some("new") => return Answer::New,
        Some("same") => return Answer::Same,
        Some("differs") => {
            return Answer::Differs(Account {
                id: text(&said, "id"),
                name: text(&said, "name"),
                title: String::new(),
            })
        }
        _ => {}
    }
    if said["saved"] == true {
        return Answer::Saved;
    }
    if said["ok"] == true {
        return Answer::Unlocked {
            pin: said["pin"] == true,
        };
    }
    match said["pin"].as_str() {
        Some("right") => return Answer::PinRight,
        Some("wrong") => return Answer::PinWrong,
        Some("none") => return Answer::NoPin,
        Some("set") => return Answer::PinSet,
        _ => {}
    }
    Answer::Error("something unexpected".into())
}

/// Answers come in the order of what was asked.
pub fn start(
    program: &Path,
    vault: &Path,
    send: impl Fn(Said) + Send + Sync + 'static,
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
    let send = Arc::new(send);
    let ended = Arc::clone(&send);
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
            if let Some(said) = op.answer(&line) {
                send(said);
            }
        }
    });
    thread::spawn(move || {
        let _ = child.wait();
        ended(Said::Ended);
    });
    Ok(tx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_core_that_ends_is_missed_before_anything_is_asked_of_it() {
        let (tx, rx) = mpsc::channel();
        let ask = start(Path::new("true"), Path::new("/"), move |answer| {
            let _ = tx.send(answer);
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(Said::Ended));
        drop(ask);
    }

    #[test]
    fn what_the_core_says_of_a_copy_is_read_whole_or_it_failed() {
        let vault = || "v".to_owned();
        for (said, event) in [
            (
                r#"{"copied":"p","vault":"v"}"#,
                Event::Copied {
                    print: "p".into(),
                    vault: vault(),
                },
            ),
            (
                r#"{"merged":"p","vault":"v","more":true}"#,
                Event::Merged {
                    print: "p".into(),
                    vault: vault(),
                    more: true,
                },
            ),
            (r#"{"other_key":true}"#, Event::OtherKey),
            (r#"{"unrelated":true}"#, Event::Unrelated),
            (r#"{"shut":true}"#, Event::Shut),
            (r#"{"error":"full"}"#, Event::Failed("full".into())),
        ] {
            assert_eq!(read_sync(said), event);
        }
        for odd in [
            "",
            "{}",
            r#"{"copied":"p"}"#,
            r#"{"merged":"p","vault":"v"}"#,
        ] {
            assert!(matches!(read_sync(odd), Event::Failed(_)), "{odd}");
        }
    }

    #[test]
    fn what_the_core_says_is_read_and_nothing_unknown_opens_the_vault() {
        for (said, pin) in [
            (r#"{"ok":true}"#, false),
            (r#"{"ok":true,"pin":true}"#, true),
        ] {
            assert_eq!(read(said), Answer::Unlocked { pin });
        }
        assert_eq!(read(r#"{"pin":"right"}"#), Answer::PinRight);
        assert_eq!(read(r#"{"pin":"wrong"}"#), Answer::PinWrong);
        assert_eq!(read(r#"{"wrong":"Invalid credentials"}"#), Answer::Wrong);
        assert_eq!(read(r#"{"refused":28}"#), Answer::Refused(28));
        for odd in [
            "",
            "{}",
            "[]",
            r#"{"ok":1}"#,
            r#"{"ok":"true"}"#,
            r#"{"pin":true}"#,
        ] {
            assert!(matches!(read(odd), Answer::Error(_)), "{odd}");
        }
    }
}
