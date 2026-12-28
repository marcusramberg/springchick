use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use webxy_vault::flow::Answer;
use webxy_vault::pwdxy::{Entry, Field, Fields};
use webxy_vault::secret::Secret;
use webxy_vault::site::suffix;
use webxy_vault::sync::Event;
use webxy_vault::wire::{Ask, Login};

/// No vault and no merge takes the core this long.
const HANGS: Duration = Duration::from_secs(5 * 60);

pub enum Op {
    Unlock(Secret),
    CheckPin(Secret),
    SetPin(Secret),
    Find(Ask),
    Finish(String, Option<String>),
    Logins(String),
    Login {
        origin: String,
        id: String,
    },
    Compare(Login),
    Save(Login, Option<String>),
    List,
    Look(String),
    Give {
        id: String,
        field: Field,
    },
    Add(Fields),
    Change {
        id: String,
        fields: Fields,
    },
    Remove(String),
    Generate,
    Drop,
    Forget,
    /// The vault as it is sent, to a file.
    Copy(PathBuf),
    /// Of a file into the vault, with its password where that is another.
    Merge(PathBuf, Option<Secret>),
    /// The server has the copy that was made last.
    Sent,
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
                "op": "find", "kind": ask.kind, "origin": ask.origin, "suffix": suffix(&ask.origin),
                "publicKey": ask.public_key,
            }),
            Op::Finish(credential, joins) => {
                json!({"op": "finish", "credential": credential, "joins": joins})
            }
            Op::Logins(origin) => {
                json!({"op": "logins", "origin": origin, "suffix": suffix(origin)})
            }
            Op::Login { origin, id } => json!({"op": "login", "origin": origin, "id": id}),
            Op::Compare(login) => json!({
                "op": "compare", "origin": login.origin, "suffix": suffix(&login.origin),
                "name": login.name, "password": login.password,
            }),
            Op::Save(login, id) => json!({
                "op": "save", "origin": login.origin, "suffix": suffix(&login.origin),
                "name": login.name, "password": login.password, "id": id.as_deref().unwrap_or_default(),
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
            Op::Copy(to) => json!({"op": "copy", "to": to}),
            Op::Merge(from, password) => json!({
                "op": "merge", "from": from,
                "password": password.as_ref().map(Secret::expose).unwrap_or_default(),
            }),
            Op::Sent => json!({"op": "sent"}),
        };
        format!("{said}\n")
    }

    fn answer(&self, line: &str) -> Option<Said> {
        match self {
            Op::Drop | Op::Forget | Op::Sent => None,
            Op::Copy(_) | Op::Merge(..) => Some(Said::Sync(read_sync(line))),
            _ => Some(Said::Flow(read(line))),
        }
    }
}

fn read_sync(line: &str) -> Event {
    let said: Value = serde_json::from_str(line).unwrap_or_default();
    let text = |name: &str| said[name].as_str().map(str::to_owned);
    if let Some(print) = text("copied") {
        return Event::Copied(print);
    }
    if let (Some(print), Some(more)) = (text("merged"), said["more"].as_bool()) {
        return Event::Merged { print, more };
    }
    for (name, event) in [
        ("other_key", Event::OtherKey),
        ("unrelated", Event::Unrelated),
        ("again", Event::Again),
        ("shut", Event::Shut),
    ] {
        if said[name] == true {
            return event;
        }
    }
    Event::Failed(text("error").unwrap_or_else(|| "something unexpected".into()))
}

fn part<T: DeserializeOwned>(from: &Value) -> Result<T, String> {
    serde_json::from_value(from.clone()).map_err(|_| "something unreadable".into())
}

fn answer(said: &Value) -> Result<Answer, String> {
    let text = |from: &Value, name: &str| from[name].as_str().unwrap_or_default().to_owned();
    if let Some(code) = said["refused"].as_i64() {
        return Ok(Answer::Refused(code));
    }
    if said["error"].is_string() {
        return Err(text(said, "error"));
    }
    if said["wrong"].is_string() {
        return Ok(Answer::Wrong);
    }
    if said["response"].is_object() {
        return Ok(Answer::Response(said["response"].clone()));
    }
    if said["accounts"].is_array() {
        return Ok(Answer::Found {
            site: text(said, "site"),
            name: text(said, "name"),
            accounts: part(&said["accounts"])?,
            joins: part(&said["joins"])?,
        });
    }
    let login = &said["login"];
    if let Some(password) = login["password"].as_str() {
        return Ok(Answer::Login {
            name: text(login, "name"),
            password: Secret::new(password),
        });
    }
    match said["known"].as_str() {
        Some("new") => {
            return Ok(Answer::New {
                joins: part(&said["entry"])?,
            })
        }
        Some("same") => return Ok(Answer::Same),
        Some("differs") => return Ok(Answer::Differs(part(&said["entry"])?)),
        _ => {}
    }
    if said["entry"].is_object() {
        return Ok(Answer::Looked(part::<Entry>(&said["entry"])?));
    }
    if said["entries"].is_array() {
        return Ok(Answer::Entries(part(&said["entries"])?));
    }
    if let Some(count) = said["matches"].as_u64() {
        return Ok(Answer::Matches(count as usize));
    }
    if let Some(given) = said["given"].as_str() {
        return Ok(Answer::Given {
            text: Secret::new(given),
            left: said["left"].as_u64().map(|left| left as u32),
        });
    }
    if let Some(made) = said["generated"].as_str() {
        return Ok(Answer::Generated(Secret::new(made)));
    }
    if said["done"] == true {
        return Ok(Answer::Done);
    }
    if said["saved"] == true {
        return Ok(Answer::Saved);
    }
    if said["ok"] == true {
        return Ok(Answer::Unlocked {
            pin: said["pin"] == true,
        });
    }
    match said["pin"].as_str() {
        Some("right") => Ok(Answer::PinRight),
        Some("wrong") => Ok(Answer::PinWrong),
        Some("none") => Ok(Answer::NoPin),
        Some("set") => Ok(Answer::PinSet),
        _ => Err("something unexpected".into()),
    }
}

pub fn read(line: &str) -> Answer {
    let said = serde_json::from_str(line).unwrap_or_default();
    answer(&said).unwrap_or_else(Answer::Error)
}

/// Answers come in the order of what was asked.
pub fn start(
    program: &Path,
    vault: &Path,
    send: impl Fn(Said) + Send + Sync + 'static,
) -> io::Result<Sender<Op>> {
    run(program, vault, HANGS, send)
}

fn run(
    program: &Path,
    vault: &Path,
    hangs: Duration,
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
    let (says, lines) = mpsc::channel();
    let send = Arc::new(send);
    let ended = Arc::clone(&send);
    thread::spawn(move || {
        for line in BufReader::new(from).lines().map_while(Result::ok) {
            let _ = says.send(line);
        }
        ended(Said::Ended);
    });
    thread::spawn(move || {
        for op in rx {
            let asked = to.write_all(op.line().as_bytes());
            let line = asked
                .and_then(|()| to.flush())
                .ok()
                .and_then(|()| lines.recv_timeout(hangs).ok());
            let Some(line) = line else {
                let _ = child.kill();
                break;
            };
            if let Some(said) = op.answer(&line) {
                send(said);
            }
        }
        drop(to);
        let _ = child.wait();
    });
    Ok(tx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use webxy_vault::wire::{Account, Kind};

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
    fn a_core_that_hangs_is_ended() {
        let (tx, rx) = mpsc::channel();
        let soon = Duration::from_millis(100);
        let ask = run(Path::new("sleep"), Path::new("60"), soon, move |answer| {
            let _ = tx.send(answer);
        });
        ask.unwrap().send(Op::Drop).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(Said::Ended));
    }

    #[test]
    fn what_the_core_says_of_a_copy_is_read_whole_or_it_failed() {
        for (said, event) in [
            (r#"{"copied":"p"}"#, Event::Copied("p".into())),
            (
                r#"{"merged":"p","more":true}"#,
                Event::Merged {
                    print: "p".into(),
                    more: true,
                },
            ),
            (r#"{"again":true}"#, Event::Again),
            (r#"{"other_key":true}"#, Event::OtherKey),
            (r#"{"unrelated":true}"#, Event::Unrelated),
            (r#"{"shut":true}"#, Event::Shut),
            (r#"{"error":"full"}"#, Event::Failed("full".into())),
        ] {
            assert_eq!(read_sync(said), event);
        }
        for odd in ["", "{}", r#"{"copied":1}"#, r#"{"merged":"p"}"#] {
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
            r#"{"entries":[{"id":"1"}]}"#,
            r#"{"known":"differs"}"#,
            r#"{"known":"new","entry":{"id":"1"}}"#,
            r#"{"accounts":[],"joins":"Bank"}"#,
        ] {
            assert!(matches!(read(odd), Answer::Error(_)), "{odd}");
        }
    }

    #[test]
    fn the_entry_that_is_written_to_is_told_with_the_host_that_it_is_for() {
        let entry = r#"{"id":"1","name":"fox","title":"Fox","host":"a.test"}"#;
        let fox = Account {
            id: "1".into(),
            name: "fox".into(),
            title: "Fox".into(),
            host: "a.test".into(),
        };
        let known = |known| read(&format!(r#"{{"known":"{known}","entry":{entry}}}"#));
        assert_eq!(known("differs"), Answer::Differs(fox.clone()));
        let joins = Some(fox.clone());
        assert_eq!(known("new"), Answer::New { joins });
        assert_eq!(read(r#"{"known":"new"}"#), Answer::New { joins: None });
        let found = format!(r#"{{"site":"b.a.test","name":"fox","accounts":[],"joins":{entry}}}"#);
        assert!(matches!(read(&found), Answer::Found { joins: Some(into), .. } if into == fox));
    }

    #[test]
    fn the_core_is_told_where_the_hosts_begin_that_anyone_may_have() {
        let origin = || "https://fox.github.io".to_owned();
        let login = || Login {
            origin: origin(),
            name: "fox".into(),
            password: Secret::new("pw"),
        };
        let ask = Ask {
            kind: Kind::Get,
            origin: origin(),
            public_key: json!({}),
        };
        for op in [
            Op::Find(ask),
            Op::Logins(origin()),
            Op::Compare(login()),
            Op::Save(login(), None),
        ] {
            let said: Value = serde_json::from_str(&op.line()).unwrap();
            assert_eq!(said["suffix"], "github.io", "{said}");
        }
    }
}
