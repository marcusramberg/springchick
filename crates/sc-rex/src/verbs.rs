//! What springchick asks of a server, on a blocking [`Control`]: the
//! payloads each call takes, and what its answer says.

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::transport::Transport;
use crate::{view, Control, Error};

fn protocol(why: &str) -> Error {
    Error::Protocol(why.into())
}

fn at(session: &str) -> Value {
    json!({"session_id": session})
}

/// Whether the server answered that it has no such session.
pub fn gone(e: &Error) -> bool {
    matches!(e, Error::Rpc(e) if e.code == "session_not_found")
}

/// The labels in a `session.list` or `session.attach_all` answer, by
/// session id.
pub fn labels(list: &Value) -> HashMap<String, String> {
    sessions(list)
        .map(|(id, label)| (id.to_owned(), label.to_owned()))
        .collect()
}

fn sessions(list: &Value) -> impl Iterator<Item = (&str, &str)> {
    let sessions = list["sessions"].as_array().into_iter().flatten();
    sessions.filter_map(|s| Some((s["session_id"].as_str()?, s["label"].as_str()?)))
}

/// The new blocks' ids from a `session.new_window` answer.
pub fn block_ids(made: &Value) -> Vec<String> {
    let ids = made["block_ids"].as_array().into_iter().flatten();
    ids.filter_map(|b| b.as_str().map(str::to_owned)).collect()
}

/// Lets the connection ask about every session and sends it their events,
/// joining none. The sessions there, and the `seq` they were listed at.
pub fn attach_all<S: Transport>(control: &mut Control<S>) -> Result<(Value, u64), Error> {
    control.call("session.attach_all", json!({"event_scope": "session"}))
}

pub fn list<S: Transport>(control: &mut Control<S>) -> Result<(Value, u64), Error> {
    control.call("session.list", json!({}))
}

pub fn view<S: Transport>(control: &mut Control<S>, session: &str) -> Result<(Value, u64), Error> {
    control.call("session.view", at(session))
}

/// The clients attached to the session, for [`crate::link::others`].
pub fn clients<S: Transport>(
    control: &mut Control<S>,
    session: &str,
) -> Result<(Value, u64), Error> {
    control.call("session.list_clients", at(session))
}

/// How the server knows this connection.
pub fn whoami<S: Transport>(control: &mut Control<S>) -> Result<Value, Error> {
    let (me, _) = control.call("server.whoami", json!({}))?;
    Ok(me)
}

/// A new session, labelled `label` or by the server, with one window
/// holding `block` or with none. Its id.
pub fn create<S: Transport>(
    control: &mut Control<S>,
    label: Option<&str>,
    block: Option<Value>,
) -> Result<String, Error> {
    let mut ask = json!({});
    if let Some(block) = block {
        ask["initial_windows"] = json!([{"layout": {"block": block}}]);
    }
    if let Some(label) = label {
        ask["label"] = json!(label);
    }
    let (made, _) = control.call("session.create", ask)?;
    let id = made["session_id"].as_str();
    id.map(str::to_owned)
        .ok_or_else(|| protocol("no session id"))
}

/// A new window holding `block` in the session; the new blocks' ids. The
/// connection must be able to act on the session.
pub fn new_window<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    block: Value,
) -> Result<Vec<String>, Error> {
    let ask = json!({"session_id": session, "layout": {"block": block}});
    let (made, _) = control.call("session.new_window", ask)?;
    Ok(block_ids(&made))
}

/// Names the session; empty gives back the server's own label.
pub fn set_label<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    label: &str,
) -> Result<(), Error> {
    let ask = json!({"session_id": session, "label": label});
    control.call("session.set_label", ask).map(|_| ())
}

/// Ends the session for every client. With `undoable`, the server holds it
/// for the caller to bring back only when the caller is attached to it as a
/// client.
pub fn end<S: Transport>(control: &mut Control<S>, id: &str, undoable: bool) -> Result<(), Error> {
    control.call("session.attach", at(id))?;
    let ended = control.call(
        "session.destroy",
        json!({"session_id": id, "undoable": undoable}),
    );
    if ended.is_err() {
        let _ = control.call("session.detach", at(id));
    }
    ended.map(|_| ())
}

/// Brings back the session this connection's client ended last.
pub fn undo<S: Transport>(control: &mut Control<S>) -> Result<String, Error> {
    let (back, _) = control.call("client.undo_close", json!({}))?;
    let id = back["session_id"].as_str();
    id.map(str::to_owned)
        .ok_or_else(|| protocol("nothing came back"))
}

/// Where a block asked to move went.
#[derive(Debug)]
pub struct Went {
    pub to: String,
    /// The label of the session made for it.
    pub made: Option<String>,
    /// The session it left had no window left, and ended.
    pub ended: bool,
    /// Why the session it left could not be read, or ended when empty.
    pub left: Option<Error>,
}

/// Moves the window holding `block` from `session` into `to`, or into a new
/// session; a window that holds other blocks too stays. A session left with
/// no window ends. Fails only when the block stayed.
pub fn move_block<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    block: &str,
    to: Option<&str>,
) -> Result<Went, Error> {
    let (shown, _) = view(control, session)?;
    let (window, held) = view::window_of(&shown, block).ok_or(protocol("not found"))?;
    if held > 1 {
        return Err(protocol("its window holds other blocks"));
    }
    let (to, made) = match to {
        Some(to) => (to.to_owned(), false),
        None => (create(control, None, None)?, true),
    };
    let ask =
        json!({"session_id": session, "window_id": window, "to_session_id": to, "focus": true});
    if let Err(e) = control.call("session.transfer_window", ask) {
        if made {
            let _ = end(control, &to, false);
        }
        return Err(e);
    }
    // It moved: what fails from here is told, and a dead connection is the
    // caller's next call to find.
    let made = made.then(|| match list(control) {
        Ok((list, _)) => labels(&list).remove(&to).unwrap_or_default(),
        Err(_) => String::new(),
    });
    let emptied = view(control, session).and_then(|(left, _)| {
        let empty = view::is_empty(&left, session);
        empty.then(|| end(control, session, false)).transpose()
    });
    let (ended, left) = match emptied {
        Ok(ended) => (ended.is_some(), None),
        Err(e) => (false, Some(e)),
    };
    Ok(Went {
        to,
        made,
        ended,
        left,
    })
}

/// The first session in `list`, a `session.list` or `session.attach_all`
/// answer, whose view has the terminal `block`, and its label. A session
/// the server won't show is passed over.
pub fn holder<S: Transport>(
    control: &mut Control<S>,
    list: &Value,
    block: &str,
) -> Result<Option<(String, String)>, Error> {
    for (id, label) in sessions(list) {
        match view(control, id) {
            Ok((view, _)) if view::terminals(&view).iter().any(|b| b.id == block) => {
                return Ok(Some((id.to_owned(), label.to_owned())));
            }
            Ok(_) | Err(Error::Rpc(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

/// [`holder`]'s session, on a connection that has asked for nothing yet:
/// it is let ask about every session first.
pub fn find<S: Transport>(control: &mut Control<S>, block: &str) -> Result<Option<String>, Error> {
    let (all, _) = attach_all(control)?;
    Ok(holder(control, &all, block)?.map(|(session, _)| session))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::fake::connect_to;
    use crate::proto::terminal::CREATOR;

    type Calls = Arc<Mutex<Vec<(String, Value)>>>;

    /// A server that keeps what it was asked and answers with `answer`.
    fn server(
        mut answer: impl FnMut(&str, &Value) -> Value + Send + 'static,
    ) -> (Control<std::os::unix::net::UnixStream>, Calls) {
        let calls = Calls::default();
        let kept = calls.clone();
        let (control, _) = connect_to(move |msg| {
            let method = msg["method"].as_str().unwrap().to_owned();
            let reply = answer(&method, &msg["payload"]);
            kept.lock().unwrap().push((method, msg["payload"].clone()));
            reply
        });
        (control, calls)
    }

    fn methods(calls: &Calls) -> Vec<String> {
        let calls = calls.lock().unwrap();
        calls.iter().map(|(method, _)| method.clone()).collect()
    }

    fn ok(payload: Value) -> Value {
        json!({ "payload": payload })
    }

    fn refuse(code: &str) -> Value {
        json!({"error": {"code": code, "message": code}})
    }

    fn window(id: &str, blocks: &[&str]) -> Value {
        let blocks: Vec<Value> = blocks
            .iter()
            .map(|b| json!({"block_id": b, "creator_name": CREATOR}))
            .collect();
        json!({"window_id": id, "layers": [{"blocks": blocks}]})
    }

    fn shown(id: &str, windows: Vec<Value>) -> Value {
        ok(json!({"session_id": id, "revision": 3, "windows": windows}))
    }

    #[test]
    fn a_session_list_gives_each_session_s_label() {
        let list = json!({"sessions": [
            {"session_id": "session:a", "label": "work"},
            {"session_id": "session:b", "label": "quiet-meadow"},
            {"label": "no id"},
        ]});
        let labels = labels(&list);
        assert_eq!(labels.len(), 2);
        assert_eq!(labels["session:a"], "work");
        assert_eq!(labels["session:b"], "quiet-meadow");
    }

    #[test]
    fn a_new_window_answer_yields_its_blocks() {
        let made = json!({
            "window_id": "window:w1",
            "block_ids": ["block:b1", null, "block:b2"],
            "revision": 7,
        });
        assert_eq!(block_ids(&made), ["block:b1", "block:b2"]);
        assert!(block_ids(&json!({})).is_empty());
    }

    #[test]
    fn only_no_such_session_is_gone() {
        let rpc = |code: &str| {
            Error::Rpc(crate::proto::RpcError {
                code: code.into(),
                message: String::new(),
                status: 404,
            })
        };
        assert!(gone(&rpc("session_not_found")));
        assert!(!gone(&rpc("conflict")));
        assert!(!gone(&protocol("session_not_found")));
    }

    #[test]
    fn the_holder_is_the_first_listed_session_whose_view_has_the_block() {
        let (mut control, _) = server(|_, ask| {
            let id = ask["session_id"].as_str().unwrap();
            if id == "session:gone" {
                return refuse("session_not_found");
            }
            shown(id, vec![window("w", &[&id.replace("session", "block")])])
        });
        let list = json!({"sessions": [
            {"session_id": "session:a", "label": "one"},
            {"session_id": "session:gone", "label": "lost"},
            {"session_id": "session:b", "label": "two"},
        ]});
        let mut holder = |block| holder(&mut control, &list, block).unwrap();
        assert_eq!(holder("block:b"), Some(("session:b".into(), "two".into())));
        assert_eq!(holder("block:a"), Some(("session:a".into(), "one".into())));
        assert_eq!(holder("block:gone"), None);
    }

    #[test]
    fn a_fresh_connection_lists_the_sessions_as_it_joins_and_finds_the_holder() {
        let (mut control, calls) = server(|method, ask| match method {
            "session.attach_all" => ok(json!({"sessions": [
                {"session_id": "session:a", "label": "one"},
            ]})),
            _ => shown(
                ask["session_id"].as_str().unwrap(),
                vec![window("w", &["block:1"])],
            ),
        });
        assert_eq!(
            find(&mut control, "block:1").unwrap().as_deref(),
            Some("session:a")
        );
        assert_eq!(find(&mut control, "block:2").unwrap(), None);
        let scope = json!({"event_scope": "session"});
        assert_eq!(
            calls.lock().unwrap()[0],
            ("session.attach_all".into(), scope)
        );
    }

    #[test]
    fn a_session_is_made_with_a_label_and_a_block_only_when_given() {
        let (mut control, calls) = server(|_, _| ok(json!({"session_id": "session:new"})));
        assert_eq!(create(&mut control, None, None).unwrap(), "session:new");
        let block = json!({"flavor": "shell"});
        create(&mut control, Some("work"), Some(block.clone())).unwrap();
        let calls = calls.lock().unwrap();
        assert_eq!(calls[0], ("session.create".into(), json!({})));
        let asked = json!({"label": "work", "initial_windows": [{"layout": {"block": block}}]});
        assert_eq!(calls[1], ("session.create".into(), asked));
    }

    #[test]
    fn a_session_made_without_an_id_is_an_error() {
        let (mut control, _) = server(|_, _| ok(json!({})));
        assert!(matches!(
            create(&mut control, None, None),
            Err(Error::Protocol(_))
        ));
    }

    #[test]
    fn a_new_window_holds_the_block_asked_for() {
        let (mut control, calls) = server(|_, _| ok(json!({"block_ids": ["block:1"]})));
        let block = json!({"flavor": "shell"});
        let made = new_window(&mut control, "session:a", block.clone()).unwrap();
        assert_eq!(made, ["block:1"]);
        let asked = json!({"session_id": "session:a", "layout": {"block": block}});
        assert_eq!(
            calls.lock().unwrap()[0],
            ("session.new_window".into(), asked)
        );
    }

    #[test]
    fn ending_attaches_first_and_says_whether_it_can_come_back() {
        let (mut control, calls) = server(|_, _| ok(json!({})));
        end(&mut control, "session:a", true).unwrap();
        let calls = calls.lock().unwrap();
        let at = json!({"session_id": "session:a"});
        assert_eq!(calls[0], ("session.attach".into(), at));
        let asked = json!({"session_id": "session:a", "undoable": true});
        assert_eq!(calls[1], ("session.destroy".into(), asked));
        assert_eq!(calls.len(), 2);
    }

    #[test]
    fn a_session_that_would_not_end_is_left_again() {
        let (mut control, calls) = server(|method, _| match method {
            "session.destroy" => refuse("conflict"),
            _ => ok(json!({})),
        });
        assert!(matches!(
            end(&mut control, "session:a", false),
            Err(Error::Rpc(e)) if e.code == "conflict"
        ));
        assert_eq!(
            methods(&calls),
            ["session.attach", "session.destroy", "session.detach"]
        );
    }

    #[test]
    fn a_session_that_is_gone_is_not_attached_to_end() {
        let (mut control, calls) = server(|_, _| refuse("session_not_found"));
        let ended = end(&mut control, "session:a", false);
        assert!(ended.is_err_and(|e| gone(&e)));
        assert_eq!(methods(&calls), ["session.attach"]);
    }

    #[test]
    fn undo_gives_the_session_that_came_back() {
        let (mut control, _) = server(|_, _| ok(json!({"session_id": "session:a"})));
        assert_eq!(undo(&mut control).unwrap(), "session:a");
        let (mut control, _) = server(|_, _| ok(json!({})));
        assert!(matches!(undo(&mut control), Err(Error::Protocol(_))));
        let (mut control, _) = server(|_, _| refuse("not_found"));
        assert!(matches!(undo(&mut control), Err(Error::Rpc(_))));
    }

    #[test]
    fn a_block_moves_with_its_window_and_the_session_it_emptied_ends() {
        let mut views = 0;
        let (mut control, calls) = server(move |method, _| match method {
            "session.view" => {
                views += 1;
                let windows = match views {
                    1 => vec![window("w1", &["block:1"])],
                    _ => Vec::new(),
                };
                shown("session:a", windows)
            }
            _ => ok(json!({})),
        });
        let went = move_block(&mut control, "session:a", "block:1", Some("session:b")).unwrap();
        assert_eq!(went.to, "session:b");
        assert!(went.made.is_none() && went.ended && went.left.is_none());
        let asked = json!({"session_id": "session:a", "window_id": "w1",
            "to_session_id": "session:b", "focus": true});
        assert_eq!(
            calls.lock().unwrap()[1],
            ("session.transfer_window".into(), asked)
        );
        assert_eq!(
            methods(&calls),
            [
                "session.view",
                "session.transfer_window",
                "session.view",
                "session.attach",
                "session.destroy"
            ]
        );
    }

    #[test]
    fn a_block_moved_past_the_last_session_gets_a_new_one_and_its_label() {
        let (mut control, calls) = server(|method, _| match method {
            "session.view" => shown(
                "session:a",
                vec![window("w1", &["block:1"]), window("w2", &["block:2"])],
            ),
            "session.create" => ok(json!({"session_id": "session:new"})),
            "session.list" => ok(json!({"sessions": [
                {"session_id": "session:new", "label": "quiet-meadow"},
            ]})),
            _ => ok(json!({})),
        });
        let went = move_block(&mut control, "session:a", "block:2", None).unwrap();
        assert_eq!(went.to, "session:new");
        assert_eq!(went.made.as_deref(), Some("quiet-meadow"));
        assert!(!went.ended);
        assert_eq!(
            methods(&calls),
            [
                "session.view",
                "session.create",
                "session.transfer_window",
                "session.list",
                "session.view"
            ]
        );
    }

    #[test]
    fn a_block_that_shares_its_window_or_is_not_there_stays() {
        let (mut control, calls) =
            server(|_, _| shown("session:a", vec![window("w1", &["block:1", "block:2"])]));
        let stays = |went: Result<Went, Error>| matches!(went, Err(Error::Protocol(_)));
        assert!(stays(move_block(
            &mut control,
            "session:a",
            "block:1",
            None
        )));
        assert!(stays(move_block(
            &mut control,
            "session:a",
            "block:9",
            None
        )));
        assert_eq!(methods(&calls), ["session.view", "session.view"]);
    }

    #[test]
    fn a_session_made_for_a_block_that_would_not_move_is_ended_again() {
        let (mut control, calls) = server(|method, _| match method {
            "session.view" => shown("session:a", vec![window("w1", &["block:1"])]),
            "session.create" => ok(json!({"session_id": "session:new"})),
            "session.transfer_window" => refuse("conflict"),
            _ => ok(json!({})),
        });
        let went = move_block(&mut control, "session:a", "block:1", None);
        assert!(matches!(went, Err(Error::Rpc(e)) if e.code == "conflict"));
        let calls = calls.lock().unwrap();
        let ended = json!({"session_id": "session:new", "undoable": false});
        assert_eq!(calls.last().unwrap(), &("session.destroy".into(), ended));
    }

    #[test]
    fn a_session_left_that_cannot_be_read_is_told_and_the_block_still_went() {
        let mut views = 0;
        let (mut control, _) = server(move |method, _| match method {
            "session.view" => {
                views += 1;
                match views {
                    1 => shown("session:a", vec![window("w1", &["block:1"])]),
                    _ => refuse("conflict"),
                }
            }
            _ => ok(json!({})),
        });
        let went = move_block(&mut control, "session:a", "block:1", Some("session:b")).unwrap();
        assert!(!went.ended);
        assert!(matches!(went.left, Some(Error::Rpc(_))));
    }
}
