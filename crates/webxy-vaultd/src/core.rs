use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;

use serde_json::{json, Value};
use webxy_vault::flow::Answer;
use webxy_vault::pwdxy::{Entry, Field, Fields};
use webxy_vault::secret::Secret;
use webxy_vault::wire::{Account, Ask, Login};

pub enum Op {
    Unlock(Secret),
    CheckPin(Secret),
    SetPin(Secret),
    Find(Ask),
    Finish(String),
    Logins(String),
    Login { origin: String, id: String },
    Compare(Login),
    Save(Login, Option<String>),
    List,
    Look(String),
    Give { id: String, field: Field },
    Add(Fields),
    Change { id: String, fields: Fields },
    Remove(String),
    Generate,
    Drop,
    Forget,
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
            Op::List => json!({"op": "list"}),
            Op::Look(entry) => json!({"op": "look", "entry": entry}),
            Op::Give { id, field } => json!({"op": "give", "id": id, "field": field}),
            Op::Add(fields) => json!({"op": "add", "fields": fields}),
            Op::Change { id, fields } => json!({"op": "change", "id": id, "fields": fields}),
            Op::Remove(id) => json!({"op": "remove", "id": id}),
            Op::Generate => json!({"op": "generate"}),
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
                    title: text(a, "title"),
                })
                .collect(),
            joins: said["joins"].as_str().map(str::to_owned),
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
        Some("new") => {
            return Answer::New {
                joins: said["joins"] == true,
            }
        }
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
    let entry = |from: &Value| serde_json::from_value::<Entry>(from.clone()).ok();
    if let Some(entry) = entry(&said["entry"]) {
        return Answer::Looked(entry);
    }
    if let Some(entries) = said["entries"].as_array() {
        return match entries.iter().map(entry).collect() {
            Some(entries) => Answer::Entries(entries),
            None => Answer::Error("a login that is unreadable".into()),
        };
    }
    if let Some(count) = said["matches"].as_u64() {
        return Answer::Matches(count as usize);
    }
    if let Some(given) = said["given"].as_str() {
        return Answer::Given {
            text: Secret::new(given),
            left: said["left"].as_u64().map(|left| left as u32),
        };
    }
    if let Some(made) = said["generated"].as_str() {
        return Answer::Generated(Secret::new(made));
    }
    if said["done"] == true {
        return Answer::Done;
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

/// Answers come in the order of what was asked; `None` is the core's end.
pub fn start(
    program: &Path,
    vault: &Path,
    send: impl Fn(Option<Answer>) + Send + Sync + 'static,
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
            if op.is_answered() {
                send(Some(read(&line)));
            }
        }
    });
    thread::spawn(move || {
        let _ = child.wait();
        ended(None);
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
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(None));
        drop(ask);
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
        assert_eq!(read(r#"{"matches":2}"#), Answer::Matches(2));
        assert_eq!(read(r#"{"done":true}"#), Answer::Done);
        let entry = r#"{"id":"1","title":"a","name":"b","site":"c","code":30,"changed":7}"#;
        let one: Entry = serde_json::from_str(entry).unwrap();
        assert_eq!(
            read(&format!(r#"{{"entries":[{entry}]}}"#)),
            Answer::Entries(vec![one])
        );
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
