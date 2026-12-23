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

/// [`attach_all`], with what the sessions' blocks say of themselves too:
/// a block's ports change in a `block_event`.
pub fn watch_all<S: Transport>(control: &mut Control<S>) -> Result<(Value, u64), Error> {
    control.call("session.attach_all", json!({"event_scope": "all"}))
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

/// The TCP ports a terminal block's programs listen on: none when the server
/// would not say, and `None` when it did not say in time. An error is the
/// connection's: a call that only feeds "open as web" costs no more than its
/// own answer.
pub fn ports<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    block: &str,
) -> Result<Option<Vec<u16>>, Error> {
    let ask = json!({"session_id": session, "block_id": block, "args": {}});
    let method = format!("{}.ports", crate::proto::terminal::CREATOR);
    match control.call(&method, ask) {
        Ok((ports, _)) => Ok(Some(crate::ports::listening(&ports))),
        Err(Error::Rpc(_)) => Ok(Some(Vec::new())),
        Err(e) if e.is_late() => Ok(None),
        Err(e) => Err(e),
    }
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

/// Ends the session for every client.
pub fn end<S: Transport>(control: &mut Control<S>, id: &str) -> Result<(), Error> {
    control.call("session.attach", at(id))?;
    let ended = control.call("session.destroy", at(id));
    if ended.is_err() {
        let _ = control.call("session.detach", at(id));
    }
    ended.map(|_| ())
}

/// What holds a window open while a block is moved into it: a block that
/// is no terminal, so nothing opens a window for it.
const PLACEHOLDER: &str = "com.superlogical.fs.fs";

/// Stacks `block` directly under `above`: the lower part of a new split
/// in the vertical direction, in `above`'s place.
pub fn stack_under<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    block: &str,
    above: &str,
) -> Result<(), Error> {
    let ask = json!({"session_id": session, "block_id": block, "anchor_block_id": above,
        "direction": "vertical", "side": "after"});
    control.call("session.move_block", ask).map(|_| ())
}

/// Swaps the places of two blocks of `session`.
pub fn swap_blocks<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    block: &str,
    other: &str,
) -> Result<(), Error> {
    let ask = json!({"session_id": session, "block_id": block, "other_block_id": other});
    control.call("session.swap_blocks", ask).map(|_| ())
}

/// Puts the windows of `blocks` in their order among the session's windows,
/// each moved before the next from the back; others keep their places.
pub fn order_windows<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    blocks: &[String],
) -> Result<(), Error> {
    let (shown, _) = view(control, session)?;
    let Some(windows) = view::reordered(&shown, blocks) else {
        return Ok(());
    };
    for pair in windows.windows(2).rev() {
        let ask = json!({"session_id": session, "window_id": pair[0], "before_window_id": pair[1]});
        control.call("session.move_window", ask)?;
    }
    Ok(())
}

/// Takes `block` out of the splits it is in, into a window of its own
/// directly after the one it leaves. The server has no call for that: a
/// window is made around a placeholder, the block moved beside it, and the
/// placeholder closed. One alone in its window stays.
pub fn own_window<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    block: &str,
) -> Result<(), Error> {
    let (shown, _) = view(control, session)?;
    let (window, held) = view::window_of(&shown, block).ok_or(protocol("not found"))?;
    if held < 2 {
        return Ok(());
    }
    let next = view::window_after(&shown, &window);
    let made = new_window_for(control, session, block)?;
    if let Some(next) = next {
        let ask = json!({"session_id": session, "window_id": made, "before_window_id": next});
        control.call("session.move_window", ask)?;
    }
    Ok(())
}

/// Makes a window of `session` that holds `block` alone, last in its
/// order: the new window.
fn new_window_for<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    block: &str,
) -> Result<String, Error> {
    let layout = json!({"block": {"flavor": PLACEHOLDER}});
    let ask = json!({"session_id": session, "focus": false, "layout": layout});
    let (made, _) = control.call("session.new_window", ask)?;
    let holder = block_ids(&made).into_iter().next();
    let holder = holder.ok_or(protocol("no block in the new window"))?;
    let ask = json!({"session_id": session, "block_id": block, "anchor_block_id": holder});
    let moved = control.call("session.move_block", ask);
    // The placeholder goes whether the block came or not; alone, it takes
    // the window with it.
    let ask = json!({"session_id": session, "block_id": holder});
    let closed = control.call("block.close", ask);
    moved?;
    closed?;
    let made = made["window_id"].as_str().map(str::to_owned);
    made.ok_or(protocol("no id for the new window"))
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
/// session; one that shares its window gets a window of its own first, and
/// that one moves. A session left with no window ends. Fails only when the
/// block stayed in its session.
pub fn move_block<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    block: &str,
    to: Option<&str>,
) -> Result<Went, Error> {
    let (shown, _) = view(control, session)?;
    let (window, held) = view::window_of(&shown, block).ok_or(protocol("not found"))?;
    let window = match held {
        0 | 1 => window,
        _ => new_window_for(control, session, block)?,
    };
    let (to, made) = match to {
        Some(to) => (to.to_owned(), false),
        None => (create(control, None, None)?, true),
    };
    let ask =
        json!({"session_id": session, "window_id": window, "to_session_id": to, "focus": true});
    if let Err(e) = control.call("session.transfer_window", ask) {
        if made {
            let _ = end(control, &to);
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
        empty.then(|| end(control, session)).transpose()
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
fn holder<S: Transport>(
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
    fn a_ports_call_that_fails_leaves_the_connection_to_the_next() {
        let (mut control, _) = server(|_, ask| match ask["block_id"].as_str() {
            Some("block:1") => {
                ok(json!({"status": "ok", "ports": [{"port": 8000, "protocol": "tcp"}]}))
            }
            Some("block:2") => refuse("internal"),
            _ => ok(json!({"user": "me"})),
        });
        let mut ask = |block: &str| ports(&mut control, "session:a", block).unwrap();
        assert_eq!(ask("block:1"), Some(vec![8000]));
        assert_eq!(ask("block:2"), Some(Vec::new()));
        assert_eq!(whoami(&mut control).unwrap()["user"], "me");
    }

    #[test]
    fn a_late_ports_answer_is_unknown_and_skipped_by_the_next_call() {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (mut control, socket) = connect_to(move |msg| {
            if msg["method"] == "server.whoami" {
                return ok(json!({"user": "me"}));
            }
            let _ = wait.recv();
            ok(json!({"ports": [{"port": 8000, "protocol": "tcp"}]}))
        });
        let time = std::time::Duration::from_millis(50);
        socket.set_read_timeout(Some(time)).unwrap();
        let late = ports(&mut control, "session:a", "block:1").unwrap();
        assert_eq!(late, None);
        socket.set_read_timeout(None).unwrap();
        go.send(()).unwrap();
        assert_eq!(whoami(&mut control).unwrap()["user"], "me");
    }

    #[test]
    fn a_connection_that_went_during_a_ports_call_is_an_error() {
        let (mut control, socket) = connect_to(|_| ok(json!({})));
        socket.shutdown(std::net::Shutdown::Both).unwrap();
        let gone = ports(&mut control, "session:a", "block:1").unwrap_err();
        assert!(!gone.is_late());
        let kernel = Error::Io(std::io::ErrorKind::TimedOut.into());
        assert!(!kernel.is_late());
    }

    #[test]
    fn a_watch_asks_for_the_blocks_events_too() {
        let (mut control, calls) = server(|_, _| ok(json!({"sessions": []})));
        watch_all(&mut control).unwrap();
        let scope = json!({"event_scope": "all"});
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
    fn ending_attaches_first() {
        let (mut control, calls) = server(|_, _| ok(json!({})));
        end(&mut control, "session:a").unwrap();
        let calls = calls.lock().unwrap();
        let at = json!({"session_id": "session:a"});
        assert_eq!(calls[0], ("session.attach".into(), at.clone()));
        assert_eq!(calls[1], ("session.destroy".into(), at));
        assert_eq!(calls.len(), 2);
    }

    #[test]
    fn a_session_that_would_not_end_is_left_again() {
        let (mut control, calls) = server(|method, _| match method {
            "session.destroy" => refuse("conflict"),
            _ => ok(json!({})),
        });
        assert!(matches!(
            end(&mut control, "session:a"),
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
        let ended = end(&mut control, "session:a");
        assert!(ended.is_err_and(|e| gone(&e)));
        assert_eq!(methods(&calls), ["session.attach"]);
    }

    #[test]
    fn windows_moved_and_moved_back_are_in_order_on_the_server_each_time() {
        let order = Arc::new(Mutex::new(vec!["a", "b", "c"]));
        let kept = order.clone();
        let (mut control, calls) = server(move |method, ask| {
            let mut order = kept.lock().unwrap();
            if method == "session.move_window" {
                let at = |order: &[&str], key: &str| order.iter().position(|w| ask[key] == *w);
                let from = at(&order, "window_id").unwrap();
                let window = order.remove(from);
                let before = at(&order, "before_window_id").unwrap();
                order.insert(before, window);
                return ok(json!({}));
            }
            shown("session:a", order.iter().map(|w| window(w, &[w])).collect())
        });
        let mut put = |blocks: [&str; 3]| {
            order_windows(&mut control, "session:a", &blocks.map(String::from)).unwrap();
            assert_eq!(*order.lock().unwrap(), blocks);
        };
        put(["b", "c", "a"]);
        put(["a", "b", "c"]);
        let asked = calls.lock().unwrap().len();
        put(["a", "b", "c"]);
        assert_eq!(calls.lock().unwrap().len(), asked + 1, "only looked");
    }

    #[test]
    fn a_block_gets_a_window_of_its_own_after_the_one_it_leaves() {
        let (mut control, calls) = server(|method, _| match method {
            "session.view" => shown(
                "session:a",
                vec![
                    window("w1", &["block:1", "block:2"]),
                    window("w2", &["block:3"]),
                ],
            ),
            "session.new_window" => ok(json!({"window_id": "w9", "block_ids": ["block:hold"]})),
            _ => ok(json!({})),
        });
        own_window(&mut control, "session:a", "block:2").unwrap();
        assert_eq!(
            methods(&calls),
            [
                "session.view",
                "session.new_window",
                "session.move_block",
                "block.close",
                "session.move_window"
            ]
        );
        let calls = calls.lock().unwrap();
        let moved = json!({"session_id": "session:a", "block_id": "block:2",
            "anchor_block_id": "block:hold"});
        assert_eq!(calls[2].1, moved);
        assert_eq!(
            calls[3].1,
            json!({"session_id": "session:a", "block_id": "block:hold"})
        );
        let placed =
            json!({"session_id": "session:a", "window_id": "w9", "before_window_id": "w2"});
        assert_eq!(calls[4].1, placed);
    }

    #[test]
    fn a_block_alone_in_its_window_stays_and_a_refused_move_leaves_no_placeholder() {
        let (mut control, calls) = server(|method, _| match method {
            "session.view" => shown(
                "session:a",
                vec![
                    window("w1", &["block:1", "block:2"]),
                    window("w2", &["block:3"]),
                ],
            ),
            "session.new_window" => ok(json!({"window_id": "w9", "block_ids": ["block:hold"]})),
            "session.move_block" => refuse("conflict"),
            _ => ok(json!({})),
        });
        own_window(&mut control, "session:a", "block:3").unwrap();
        assert_eq!(methods(&calls), ["session.view"]);
        assert!(own_window(&mut control, "session:a", "block:1").is_err());
        assert_eq!(methods(&calls).last().unwrap(), "block.close");
    }

    #[test]
    fn stacking_and_swapping_ask_the_server_for_a_vertical_split_and_a_swap() {
        let (mut control, calls) = server(|_, _| ok(json!({})));
        stack_under(&mut control, "session:a", "block:2", "block:1").unwrap();
        swap_blocks(&mut control, "session:a", "block:2", "block:1").unwrap();
        let calls = calls.lock().unwrap();
        let stacked = json!({"session_id": "session:a", "block_id": "block:2",
            "anchor_block_id": "block:1", "direction": "vertical", "side": "after"});
        assert_eq!(calls[0], ("session.move_block".into(), stacked));
        let swapped =
            json!({"session_id": "session:a", "block_id": "block:2", "other_block_id": "block:1"});
        assert_eq!(calls[1], ("session.swap_blocks".into(), swapped));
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
    fn a_block_that_shares_its_window_moves_in_a_window_made_for_it() {
        let (mut control, calls) = server(|method, _| match method {
            "session.view" => shown("session:a", vec![window("w1", &["block:1", "block:2"])]),
            "session.new_window" => ok(json!({"window_id": "w9", "block_ids": ["block:hold"]})),
            _ => ok(json!({})),
        });
        let went = move_block(&mut control, "session:a", "block:1", Some("session:b")).unwrap();
        assert!(!went.ended, "the other block is still there");
        assert_eq!(
            methods(&calls),
            [
                "session.view",
                "session.new_window",
                "session.move_block",
                "block.close",
                "session.transfer_window",
                "session.view"
            ]
        );
        let asked = json!({"session_id": "session:a", "window_id": "w9",
            "to_session_id": "session:b", "focus": true});
        assert_eq!(calls.lock().unwrap()[4].1, asked);
    }

    #[test]
    fn a_block_that_is_not_there_stays() {
        let (mut control, calls) =
            server(|_, _| shown("session:a", vec![window("w1", &["block:1", "block:2"])]));
        let went = move_block(&mut control, "session:a", "block:9", None);
        assert!(matches!(went, Err(Error::Protocol(_))));
        assert_eq!(methods(&calls), ["session.view"]);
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
        let ended = json!({"session_id": "session:new"});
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
