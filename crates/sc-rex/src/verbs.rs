//! What springchick asks of a server, on a blocking [`Control`]: the
//! payloads each call takes, and what its answer says.

use std::collections::HashMap;
use std::fmt;

use serde_json::{json, Value};

use crate::program::Program;
use crate::transport::Transport;
use crate::{proto, view, Control, Error};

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

/// Why a session or a block that was asked for was not made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unmade {
    /// No server answered.
    Away,
    /// The server makes no such block.
    NoCreator,
    /// The server no longer has the session.
    Gone,
    /// For the reason the server gave.
    Refused(String),
}

impl From<Error> for Unmade {
    fn from(e: Error) -> Unmade {
        match e {
            Error::Rpc(e) if e.code == "not_found" => Unmade::NoCreator,
            Error::Rpc(e) if e.code == "session_not_found" => Unmade::Gone,
            Error::Rpc(e) => Unmade::Refused(e.message),
            Error::Protocol(why) | Error::Refused(why) => Unmade::Refused(why),
            Error::Io(_) | Error::Rejected(_) | Error::Closed(..) => Unmade::Away,
        }
    }
}

impl fmt::Display for Unmade {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Unmade::Away => "the Rex server is not answering",
            Unmade::NoCreator => "the Rex server's init.lua declares no plugin for it",
            Unmade::Gone => "the Rex server no longer holds the session",
            Unmade::Refused(why) => why,
        })
    }
}

/// The labels in a `session.list` or `session.attach_all` answer, by
/// session id.
pub fn labels(list: &Value) -> HashMap<String, String> {
    sessions(list)
        .map(|(id, label)| (id.to_owned(), label.to_owned()))
        .collect()
}

pub(crate) fn sessions(list: &Value) -> impl Iterator<Item = (&str, &str)> {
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

/// Scope `all` adds the `block_event`s, which tell a block's changed ports.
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

/// What the terminal `block` answers `method` with, `null` when it refuses;
/// `None` when the answer did not come in time.
fn ask_terminal<S: Transport>(
    control: &mut Control<S>,
    method: &str,
    session: &str,
    block: &str,
) -> Result<Option<Value>, Error> {
    match control.call(method, proto::block(session, block, json!({}))) {
        Ok((answer, _)) => Ok(Some(answer)),
        Err(Error::Rpc(_)) => Ok(Some(Value::Null)),
        Err(e) if e.is_late() => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn ports<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    block: &str,
) -> Result<Option<Vec<u16>>, Error> {
    let method = format!("{}.ports", proto::terminal::CREATOR);
    let answer = ask_terminal(control, &method, session, block)?;
    Ok(answer.map(|ports| crate::ports::listening(&ports)))
}

/// What the program in the terminal says of itself.
pub fn program<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    block: &str,
) -> Result<Option<Option<Program>>, Error> {
    let method = proto::terminal::PROGRAM_STATUS;
    let answer = ask_terminal(control, method, session, block)?;
    Ok(answer.map(|status| Program::in_status(&status)))
}

/// How the server knows this connection.
pub fn whoami<S: Transport>(control: &mut Control<S>) -> Result<Value, Error> {
    let (me, _) = control.call("server.whoami", json!({}))?;
    Ok(me)
}

/// Whether the server can make blocks of `flavor`.
pub fn makes<S: Transport>(control: &mut Control<S>, flavor: &str) -> Result<bool, Error> {
    let (list, _) = control.call("block_creator.list", json!({}))?;
    let creators = list["creators"].as_array().into_iter().flatten();
    let mut flavors = creators.flat_map(|c| c["flavors"].as_array().into_iter().flatten());
    Ok(flavors.any(|f| f["flavor"] == flavor))
}

/// A new session with no window, labelled `label` or by the server. Its id.
pub fn create<S: Transport>(
    control: &mut Control<S>,
    label: Option<&str>,
) -> Result<String, Error> {
    let ask = label.map_or(json!({}), |label| json!({ "label": label }));
    let (made, _) = control.call("session.create", ask)?;
    let id = made["session_id"].as_str();
    id.map(str::to_owned)
        .ok_or_else(|| protocol("no session id"))
}

/// Makes `block` in the session, in a window of its own: its id. The
/// connection must be able to act on the session. Asked again with the same
/// `key` within minutes, the server makes no other and gives the first's id.
pub fn make_block<S: Transport>(
    control: &mut Control<S>,
    key: &str,
    session: &str,
    block: &Value,
) -> Result<String, Error> {
    let ask = json!({
        "session_id": session,
        "layout": {"block": block},
        "idempotency_key": key,
    });
    let (made, _) = control.call("session.new_window", ask)?;
    let id = block_ids(&made).into_iter().next();
    id.ok_or_else(|| protocol("the server made no block"))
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

/// Names the block, which every client lists it by.
pub fn set_block_label<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    block: &str,
    label: &str,
) -> Result<(), Error> {
    let ask = json!({"session_id": session, "block_id": block, "label": label});
    control.call("session.set_block_label", ask).map(|_| ())
}

/// Closes the block; the last one of a window takes the window along.
pub fn close_block<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    block: &str,
) -> Result<(), Error> {
    let ask = json!({"session_id": session, "block_id": block});
    control.call("block.close", ask).map(|_| ())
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
    let closed = close_block(control, session, &holder);
    moved?;
    closed?;
    let made = made["window_id"].as_str().map(str::to_owned);
    made.ok_or(protocol("no id for the new window"))
}

/// What became of the session a block left.
#[derive(Debug)]
pub struct Went {
    /// It had no window left, and ended.
    pub ended: bool,
    /// Why it could not be read, or ended when empty.
    pub left: Option<Error>,
}

/// Moves the window holding `block` from `session` into `to`; one that
/// shares its window gets a window of its own first, and that one moves. A
/// session left with no window ends. Fails only when the block stayed in
/// its session.
pub fn move_block<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    block: &str,
    to: &str,
) -> Result<Went, Error> {
    let (shown, _) = view(control, session)?;
    let (window, held) = view::window_of(&shown, block).ok_or(protocol("not found"))?;
    let window = match held {
        0 | 1 => window,
        _ => new_window_for(control, session, block)?,
    };
    let ask =
        json!({"session_id": session, "window_id": window, "to_session_id": to, "focus": true});
    control.call("session.transfer_window", ask)?;
    // It moved: what fails from here is told, and a dead connection is the
    // caller's next call to find.
    let emptied = view(control, session).and_then(|(left, _)| {
        let empty = view::is_empty(&left, session);
        empty.then(|| end(control, session)).transpose()
    });
    let (ended, left) = match emptied {
        Ok(ended) => (ended.is_some(), None),
        Err(e) => (false, Some(e)),
    };
    Ok(Went { ended, left })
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
        ask("block:2");
        assert_eq!(whoami(&mut control).unwrap()["user"], "me");
    }

    #[test]
    fn a_refused_ports_call_reads_as_no_ports_and_not_as_unknown() {
        let (mut control, _) = server(|_, _| refuse("internal"));
        let answer = ports(&mut control, "session:a", "block:2").unwrap();
        assert_eq!(answer, Some(Vec::new()));
    }

    #[test]
    fn a_terminal_s_program_is_the_one_its_status_names() {
        let (mut control, calls) = server(|_, ask| match ask["block_id"].as_str() {
            Some("block:1") => ok(json!({"records": [{"app": "claude", "state": "working"}]})),
            _ => refuse("unsupported"),
        });
        let mut ask = |block: &str| program(&mut control, "session:a", block).unwrap();
        let claude = ask("block:1").flatten().unwrap();
        assert_eq!((claude.app.as_str(), claude.working), ("claude", true));
        assert_eq!(ask("block:2"), Some(None));
        let method = "com.superlogical.terminal.program_status";
        assert_eq!(methods(&calls), [method, method]);
    }

    #[test]
    fn a_block_is_named_and_closed_in_its_session() {
        let (mut control, calls) = server(|_, _| ok(json!({})));
        set_block_label(&mut control, "session:a", "block:1", "Maps").unwrap();
        close_block(&mut control, "session:a", "block:1").unwrap();
        let calls = calls.lock().unwrap();
        let named = json!({"session_id": "session:a", "block_id": "block:1", "label": "Maps"});
        assert_eq!(calls[0], ("session.set_block_label".into(), named));
        let closed = json!({"session_id": "session:a", "block_id": "block:1"});
        assert_eq!(calls[1], ("block.close".into(), closed));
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
    fn a_watch_attaches_with_event_scope_all_which_ports_changed_needs() {
        let (mut control, calls) = server(|_, _| ok(json!({"sessions": []})));
        watch_all(&mut control).unwrap();
        let scope = json!({"event_scope": "all"});
        assert_eq!(
            calls.lock().unwrap()[0],
            ("session.attach_all".into(), scope)
        );
    }

    #[test]
    fn a_session_is_made_empty_and_named_only_when_asked() {
        let (mut control, calls) = server(|_, _| ok(json!({"session_id": "session:new"})));
        assert_eq!(create(&mut control, None).unwrap(), "session:new");
        create(&mut control, Some("work")).unwrap();
        let calls = calls.lock().unwrap();
        assert_eq!(calls[0], ("session.create".into(), json!({})));
        let named = json!({"label": "work"});
        assert_eq!(calls[1], ("session.create".into(), named));
    }

    #[test]
    fn a_server_that_names_no_session_or_block_made_none() {
        let (mut control, _) = server(|_, _| ok(json!({})));
        let made = create(&mut control, None);
        assert!(matches!(made, Err(Error::Protocol(_))));
        let made = make_block(&mut control, "1", "session:a", &json!({}));
        assert!(matches!(made, Err(Error::Protocol(_))));
    }

    #[test]
    fn a_block_is_made_in_a_window_of_its_own() {
        let (mut control, calls) = server(|_, _| ok(json!({"block_ids": ["block:1"]})));
        let block = json!({"flavor": "shell"});
        let made = make_block(&mut control, "1", "session:a", &block).unwrap();
        assert_eq!(made, "block:1");
        let asked = json!({
            "session_id": "session:a",
            "layout": {"block": block},
            "idempotency_key": "1",
        });
        assert_eq!(
            calls.lock().unwrap()[0],
            ("session.new_window".into(), asked)
        );
    }

    #[test]
    fn what_was_not_made_says_why() {
        let rpc = |code: &str| {
            let refused = crate::proto::RpcError {
                code: code.into(),
                message: "the server's own words".into(),
                status: 404,
            };
            Unmade::from(Error::Rpc(refused)).to_string()
        };
        assert_eq!(
            rpc("not_found"),
            "the Rex server's init.lua declares no plugin for it"
        );
        assert_eq!(
            rpc("session_not_found"),
            "the Rex server no longer holds the session"
        );
        assert_eq!(rpc("conflict"), "the server's own words");
        let away = Error::Io(std::io::ErrorKind::TimedOut.into());
        assert_eq!(
            Unmade::from(away).to_string(),
            "the Rex server is not answering"
        );
    }

    #[test]
    fn a_server_makes_the_flavors_its_creators_list() {
        let (mut control, _) = server(|_, _| {
            ok(json!({"creators": [
                {"name": "a", "flavors": [{"name": "x", "flavor": "a.x"}]},
                {"name": "b", "flavors": null},
            ]}))
        });
        assert!(makes(&mut control, "a.x").unwrap());
        assert!(!makes(&mut control, "b.y").unwrap());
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
        let went = move_block(&mut control, "session:a", "block:1", "session:b").unwrap();
        assert!(went.ended && went.left.is_none());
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
    fn a_block_that_shares_its_window_moves_in_a_window_made_for_it() {
        let (mut control, calls) = server(|method, _| match method {
            "session.view" => shown("session:a", vec![window("w1", &["block:1", "block:2"])]),
            "session.new_window" => ok(json!({"window_id": "w9", "block_ids": ["block:hold"]})),
            _ => ok(json!({})),
        });
        let went = move_block(&mut control, "session:a", "block:1", "session:b").unwrap();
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
        let went = move_block(&mut control, "session:a", "block:9", "session:b");
        assert!(matches!(went, Err(Error::Protocol(_))));
        assert_eq!(methods(&calls), ["session.view"]);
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
        let went = move_block(&mut control, "session:a", "block:1", "session:b").unwrap();
        assert!(!went.ended);
        assert!(matches!(went.left, Some(Error::Rpc(_))));
    }
}
