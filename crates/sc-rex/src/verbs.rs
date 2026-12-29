//! What springchick asks of a server, on a blocking [`Control`]: the
//! payloads each call takes, and what its answer says.

use std::collections::HashMap;
use std::fmt;

use serde_json::{json, Value};

use crate::program::Program;
use crate::transport::Transport;
use crate::view::Kind;
use crate::wayland::Place;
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

/// Whether the server answered that the session has no such block, or is gone.
pub fn lacks(e: &Error) -> bool {
    gone(e) || matches!(e, Error::Rpc(e) if e.code == "not_found")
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

impl Unmade {
    /// For [`open_item`], whose server says of the path what is wrong with it.
    pub fn unopened(e: Error) -> Unmade {
        match e {
            Error::Rpc(e) if e.code == "method_not_found" => {
                Unmade::Refused("the Rex server is too old to open files · Rex 1.1 can".into())
            }
            Error::Rpc(e) if e.code != "session_not_found" => Unmade::Refused(e.message),
            e => e.into(),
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

/// Each session's id and label in a `session.list` or `session.attach_all`
/// answer.
pub fn sessions(list: &Value) -> impl Iterator<Item = (&str, &str)> {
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

pub fn place<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    block: &str,
) -> Result<Place, Error> {
    let ask = proto::block(session, block, json!({}));
    let (about, _) = control.call(proto::wayland::ABOUT, ask)?;
    Ok(Place::of(&about))
}

/// Says that the window that the block is of is open where this connection is
/// from, until it is lost: of one not attached to its session, a block does
/// not hear that.
pub fn show<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    block: &str,
) -> Result<(), Error> {
    control.call("session.attach", at(session))?;
    let ask = proto::block(session, block, json!({}));
    control.call(proto::wayland::SHOW, ask).map(|_| ())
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

/// Makes `block` in the session, in a window of its own, called `label` if
/// not by the server: its id. The connection must be able to act on the
/// session. Asked again with the same `key` within minutes, the server makes
/// no other and gives the first's id.
pub fn make_block<S: Transport>(
    control: &mut Control<S>,
    key: &str,
    session: &str,
    label: Option<&str>,
    block: &Value,
) -> Result<String, Error> {
    let mut ask = json!({
        "session_id": session,
        "layout": {"block": block},
        "idempotency_key": key,
    });
    if let Some(label) = label {
        ask["window_label"] = json!(label);
    }
    let (made, _) = control.call("session.new_window", ask)?;
    let id = block_ids(&made).into_iter().next();
    id.ok_or_else(|| protocol("the server made no block"))
}

/// [`make_block`] in the session of the block `beside`, for a connection that
/// may act on none yet.
pub fn make_block_beside<S: Transport>(
    control: &mut Control<S>,
    beside: &str,
    block: &Value,
) -> Result<String, Error> {
    let ask = json!({"queries": [beside], "kinds": ["session"]});
    let (found, _) = control.call("target.resolve", ask)?;
    let session = found["results"][0]["target"]["session_id"].as_str();
    let session = session.ok_or_else(|| protocol(&format!("it has no {beside}")))?;
    control.call("session.attach", at(session))?;
    let key = control.welcome["client"]["id"].to_string();
    make_block(control, &key, session, None, block)
}

/// Leaves the block's size to the clients that show it: what a connection
/// attached to the session makes is its own until then.
pub fn disown<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    block: &str,
) -> Result<(), Error> {
    let ask = json!({"session_id": session, "block_ids": [block]});
    control.call("session.disown_block", ask).map(|_| ())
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

/// What [`end_empty`] did with a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Emptied {
    Ended,
    /// It has a block.
    Kept,
    /// Nothing but a client that is at work in it keeps it.
    Held,
}

/// Ends the session if it has no block. A program that was detached runs on
/// in a block that is in no window.
pub fn end_empty<S: Transport>(control: &mut Control<S>, id: &str) -> Result<Emptied, Error> {
    let (mut list, _) = control.call("session.list_blocks", at(id))?;
    if close_left(control, id, list["blocks"].as_array().into_iter().flatten())? {
        list = control.call("session.list_blocks", at(id))?.0;
    }
    Ok(match list["blocks"].as_array() {
        Some(blocks) if blocks.is_empty() => {
            end(control, id)?;
            Emptied::Ended
        }
        Some(blocks) if blocks.iter().all(view::is_holder) => Emptied::Held,
        _ => Emptied::Kept,
    })
}

/// Closes the holders among `blocks` whose client is gone; whether there were
/// any. This connection has none in use as it asks: one that it owns is from
/// before it was lost and came back.
pub fn close_left<'a, S: Transport>(
    control: &mut Control<S>,
    session: &str,
    blocks: impl Iterator<Item = &'a Value>,
) -> Result<bool, Error> {
    let me = control.welcome["client"]["id"].clone();
    let left = |b: &&Value| view::is_holder(b) && (b["owner"].is_null() || b["owner"] == me);
    let mut closed = false;
    for id in blocks.filter(left).filter_map(|b| b["block_id"].as_str()) {
        control.call("session.attach", at(session))?;
        // Only one that nobody owns becomes ours.
        let ask = json!({"session_id": session, "block_id": id, "mode": "request"});
        let (owned, _) = control.call("session.own_block", ask)?;
        if me.is_string() && owned["blocks"][0]["owner"] == me {
            close_block(control, session, id)?;
            closed = true;
        }
    }
    Ok(closed)
}

/// What holds a window open while a block is moved into it: a block that
/// is no terminal, so nothing opens a window for it.
const PLACEHOLDER: &str = proto::files::FLAVOR;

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

pub fn swap_blocks<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    one: &str,
    other: &str,
) -> Result<(), Error> {
    let ask = json!({"session_id": session, "block_id": one, "other_block_id": other});
    control.call("session.swap_blocks", ask).map(|_| ())
}

/// Has two columns that change places do so on the server too, as far as they
/// share a window: a split of the two stays one, and a stack leaves it. The
/// order of the windows is [`order_windows`]'s.
pub fn trade_columns<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    columns: &[Vec<String>; 2],
) -> Result<(), Error> {
    if let [[one], [other]] = [&columns[0][..], &columns[1][..]] {
        let (shown, _) = view(control, session)?;
        let window = |block| view::window_of(&shown, block).map(|(window, _)| window);
        if window(one).is_some_and(|w| window(other) == Some(w)) {
            return swap_blocks(control, session, one, other);
        }
    }
    let mut columns = columns.iter();
    columns.try_for_each(|column| own_column(control, session, column))
}

/// Puts the stack `blocks` in a window of its own, unless it has one.
fn own_column<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    blocks: &[String],
) -> Result<(), Error> {
    let Some(first) = blocks.first() else {
        return Ok(());
    };
    let (shown, _) = view(control, session)?;
    let (_, held) = view::window_of(&shown, first).ok_or(protocol("not found"))?;
    if held <= blocks.len() {
        return Ok(());
    }
    own_window(control, session, first)?;
    for pair in blocks.windows(2) {
        stack_under(control, session, &pair[1], &pair[0])?;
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
    let made = in_new_window(control, session, |control, window, holder| {
        let ask = json!({"session_id": session, "block_id": block, "anchor_block_id": holder});
        control.call("session.move_block", ask)?;
        Ok(window.map(str::to_owned))
    })?;
    made.ok_or(protocol("no id for the new window"))
}

/// Has `put` put a block beside the one that holds a new window open, last in
/// the session's order: the window's id and that block's are given to it.
fn in_new_window<S: Transport, T>(
    control: &mut Control<S>,
    session: &str,
    put: impl FnOnce(&mut Control<S>, Option<&str>, &str) -> Result<T, Error>,
) -> Result<T, Error> {
    // One made by a client that is not attached has no owner, as if left.
    control.call("session.attach", at(session))?;
    let layout = json!({"block": {"flavor": PLACEHOLDER, "label": view::HOLDER}});
    let ask = json!({"session_id": session, "focus": false, "layout": layout});
    let (made, _) = control.call("session.new_window", ask)?;
    let holder = block_ids(&made).into_iter().next();
    let holder = holder.ok_or(protocol("no block in the new window"))?;
    let put = put(control, made["window_id"].as_str(), &holder);
    let closed = close_block(control, session, &holder);
    let put = put?;
    closed?;
    Ok(put)
}

/// Has the server open the file or directory at `path` on its machine, with
/// the block it chooses for a file and its file browser for a directory, in a
/// window of its own: the new block, and how it is shown. A `path` may start
/// with `~`.
pub fn open_item<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    path: &str,
) -> Result<(String, Kind), Error> {
    let opened = in_new_window(control, session, |control, _, holder| {
        let path = at_home(control, session, holder, path)?;
        let open = |control: &mut Control<S>, kind: &str| {
            let ask = json!({"session_id": session, "opener": holder, "direction": "horizontal",
                "items": [{"kind": kind, "path": path}]});
            let (opened, _) = control.call("session.open_items", ask)?;
            let block = opened["block_id"].as_str().map(str::to_owned);
            block.ok_or_else(|| protocol("no block id"))
        };
        match open(control, "file") {
            // Also what it says of one that is a directory.
            Err(Error::Rpc(e)) if e.code == "bad_request" => {
                let options = json!({"working_dir": path});
                let browser = json!({"flavor": proto::files::BROWSER, "options": options});
                match make_block(control, holder, session, None, &browser) {
                    Err(Error::Rpc(_)) => open(control, "directory").map_err(|_| Error::Rpc(e)),
                    made => made,
                }
            }
            opened => opened,
        }
    })?;
    let ask = json!({"session_id": session, "block_id": opened});
    let (about, _) = control.call("session.describe_block", ask)?;
    let Some(kind) = Kind::of(&about["block"]) else {
        close_block(control, session, &opened)?;
        let flavor = about["block"]["flavor"].as_str().unwrap_or_default();
        return Err(protocol(&format!("springchick can't show a {flavor}")));
    };
    Ok((opened, kind))
}

/// `path` with the server's home directory for its `~`, which only a block
/// that copies files, `files`, tells.
fn at_home<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    files: &str,
    path: &str,
) -> Result<String, Error> {
    let in_home = path.strip_prefix('~');
    let Some(rest) = in_home.filter(|rest| rest.is_empty() || rest.starts_with('/')) else {
        return Ok(path.to_owned());
    };
    let ask = json!({"ref": "upload:00000000-0000-4000-8000-000000000000", "path": "~",
        "roots": 1, "entries": 1, "size": 0});
    let ask = proto::block(session, files, ask);
    let (home, _) = control.call(proto::files::UPLOAD, ask)?;
    let home = home["path"].as_str().ok_or(protocol("no home directory"))?;
    Ok(format!("{home}{rest}"))
}

/// Moves the window holding `block` from `session` into `to`; one that
/// shares its window gets a window of its own first, and that one moves.
pub fn move_block<S: Transport>(
    control: &mut Control<S>,
    session: &str,
    block: &str,
    to: &str,
) -> Result<(), Error> {
    let (shown, _) = view(control, session)?;
    let (window, held) = view::window_of(&shown, block).ok_or(protocol("not found"))?;
    let window = match held {
        0 | 1 => window,
        _ => new_window_for(control, session, block)?,
    };
    let ask =
        json!({"session_id": session, "window_id": window, "to_session_id": to, "focus": true});
    control.call("session.transfer_window", ask).map(|_| ())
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
    fn a_block_beside_another_is_made_in_the_session_that_has_it() {
        let (mut control, calls) = server(|method, ask| match method {
            "target.resolve" if ask["queries"] == json!(["block:1"]) => {
                ok(json!({"results": [{"target": {"session_id": "session:a"}}]}))
            }
            "target.resolve" => ok(json!({"results": [{"status": "not_found"}]})),
            "session.new_window" => ok(json!({"block_ids": ["block:9"]})),
            _ => ok(json!({})),
        });
        let page = json!({"flavor": "page"});
        let made = make_block_beside(&mut control, "block:1", &page).unwrap();
        assert_eq!(made, "block:9");
        let asked = calls.lock().unwrap().clone();
        assert_eq!(asked[1], ("session.attach".into(), at("session:a")));
        assert_eq!(asked[2].1["session_id"], "session:a");
        assert_eq!(asked[2].1["layout"], json!({ "block": page }));
        let none = make_block_beside(&mut control, "block:2", &page).unwrap_err();
        assert_eq!(none.to_string(), "rex protocol: it has no block:2");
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
    fn a_stack_gets_a_window_of_its_own_only_where_it_shares_one() {
        let (mut control, calls) = server(|method, _| match method {
            "session.view" => shown(
                "session:a",
                vec![window("window:1", &["block:1", "block:2", "block:3"])],
            ),
            "session.new_window" => ok(json!({"window_id": "window:2", "block_ids": ["block:9"]})),
            _ => ok(json!({})),
        });
        let stack = ["block:2".to_owned(), "block:3".to_owned()];
        own_column(&mut control, "session:a", &stack).unwrap();
        let moved: Vec<Value> = {
            let calls = calls.lock().unwrap();
            let moved = calls.iter().filter(|(m, _)| m == "session.move_block");
            moved
                .map(|(_, ask)| json!([ask["block_id"], ask["anchor_block_id"]]))
                .collect()
        };
        assert_eq!(
            moved,
            [json!(["block:2", "block:9"]), json!(["block:3", "block:2"])]
        );
        calls.lock().unwrap().clear();
        let all = [
            "block:1".to_owned(),
            "block:2".to_owned(),
            "block:3".to_owned(),
        ];
        own_column(&mut control, "session:a", &all).unwrap();
        assert_eq!(methods(&calls), ["session.view"]);
    }

    #[test]
    fn two_columns_of_one_window_trade_places_in_it() {
        let (mut control, calls) = server(|method, _| match method {
            "session.view" => shown(
                "session:a",
                vec![
                    window("window:1", &["block:1", "block:2"]),
                    window("window:2", &["block:3"]),
                ],
            ),
            "session.new_window" => ok(json!({"window_id": "window:3", "block_ids": ["block:9"]})),
            _ => ok(json!({})),
        });
        let mut trade = |one: &str, other: &str| {
            let columns = [vec![one.to_owned()], vec![other.to_owned()]];
            trade_columns(&mut control, "session:a", &columns).unwrap();
            let asked = methods(&calls);
            calls.lock().unwrap().clear();
            asked
        };
        assert_eq!(
            trade("block:1", "block:2"),
            ["session.view", "session.swap_blocks"]
        );
        let apart = trade("block:2", "block:3");
        assert!(!apart.contains(&"session.swap_blocks".to_owned()));
        assert!(apart.contains(&"session.move_block".to_owned()));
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
        let made = make_block(&mut control, "1", "session:a", None, &json!({}));
        assert!(matches!(made, Err(Error::Protocol(_))));
    }

    #[test]
    fn a_block_is_made_in_a_window_of_its_own() {
        let (mut control, calls) = server(|_, _| ok(json!({"block_ids": ["block:1"]})));
        let block = json!({"flavor": "shell"});
        let made = make_block(&mut control, "1", "session:a", None, &block).unwrap();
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
    fn the_window_a_block_is_made_in_is_called_what_it_is_asked_to_be() {
        let (mut control, calls) = server(|_, _| ok(json!({"block_ids": ["block:1"]})));
        make_block(&mut control, "1", "session:a", Some("Maps"), &json!({})).unwrap();
        assert_eq!(calls.lock().unwrap()[0].1["window_label"], "Maps");
    }

    #[test]
    fn a_window_is_said_to_be_here_by_a_client_of_its_session() {
        let (mut control, calls) = server(|_, _| ok(json!({})));
        show(&mut control, "session:a", "block:w").unwrap();
        let asked = ["session.attach", "org.fjordxy.wayland.show"];
        assert_eq!(methods(&calls), asked);
        let block = json!({"session_id": "session:a", "block_id": "block:w", "args": {}});
        assert_eq!(calls.lock().unwrap()[1].1, block);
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

    /// A server whose session has `held`, and that closes and gives blocks as
    /// asked. It tells who owns a block if it `tells`.
    fn holding(held: Vec<Value>, tells: bool) -> (Control<impl Transport>, Calls) {
        let mut held = held;
        server(move |method, ask| {
            let at = held.iter().position(|b| b["block_id"] == ask["block_id"]);
            match (method, at) {
                ("session.list_blocks", _) => ok(json!({ "blocks": held })),
                ("session.own_block", Some(at)) => {
                    if held[at]["owner"].is_null() && tells {
                        held[at]["owner"] = "client:me".into();
                    }
                    ok(json!({"blocks": [held[at]]}))
                }
                ("block.close", Some(at)) => {
                    held.remove(at);
                    ok(json!({}))
                }
                _ => ok(json!({})),
            }
        })
    }

    fn holder(id: &str, owner: Option<&str>) -> Value {
        json!({"block_id": id, "flavor": PLACEHOLDER, "label": view::HOLDER, "owner": owner})
    }

    #[test]
    fn a_holder_is_closed_once_its_client_is_gone_and_no_other_block_is() {
        let copies = json!({"block_id": "copies", "flavor": PLACEHOLDER, "label": "rex cp"});
        let shell = json!({"block_id": "shell", "flavor": "a.x", "label": view::HOLDER});
        let held = vec![
            holder("left", None),
            holder(
                "ours, from before the connection was lost",
                Some("client:me"),
            ),
            holder("in use", Some("client:other")),
            copies,
            shell,
        ];
        let (mut control, _) = holding(held.clone(), true);
        assert!(close_left(&mut control, "session:a", held.iter()).unwrap());
        let (list, _) = control.call("session.list_blocks", json!({})).unwrap();
        let blocks = list["blocks"].as_array().unwrap().iter();
        let left: Vec<_> = blocks.map(|b| b["block_id"].as_str().unwrap()).collect();
        assert_eq!(left, ["in use", "copies", "shell"]);
    }

    #[test]
    fn a_holder_stays_on_a_server_that_does_not_tell_who_owns_a_block() {
        let held = vec![holder("block:hold", None)];
        let (mut control, calls) = holding(held.clone(), false);
        assert!(!close_left(&mut control, "session:a", held.iter()).unwrap());
        assert_eq!(methods(&calls), ["session.attach", "session.own_block"]);
    }

    #[test]
    fn a_session_with_nothing_but_a_holder_ends_when_the_holder_s_client_is_gone() {
        for (owner, emptied) in [(None, Emptied::Ended), (Some("client:1"), Emptied::Held)] {
            let (mut control, calls) = holding(vec![holder("block:hold", owner)], true);
            assert_eq!(end_empty(&mut control, "session:a").unwrap(), emptied);
            let ends = methods(&calls).iter().any(|m| m == "session.destroy");
            assert_eq!(ends, emptied == Emptied::Ended);
        }
    }

    #[test]
    fn a_session_is_ended_as_empty_only_when_it_has_no_block() {
        let (mut control, calls) = server(|method, ask| match method {
            "session.list_blocks" => match ask["session_id"].as_str().unwrap() {
                "session:shown" => ok(json!({"blocks": [{"placement": "placed"}]})),
                "session:runs-on" => ok(json!({"blocks": [{"placement": "detached"}]})),
                "session:empty" => ok(json!({"blocks": []})),
                _ => ok(json!({})),
            },
            _ => ok(json!({})),
        });
        for id in ["session:shown", "session:runs-on", "session:unsaid"] {
            assert_eq!(end_empty(&mut control, id).unwrap(), Emptied::Kept, "{id}");
        }
        assert_eq!(methods(&calls), ["session.list_blocks"; 3]);
        let ended = end_empty(&mut control, "session:empty").unwrap();
        assert_eq!(ended, Emptied::Ended);
        assert_eq!(methods(&calls).last().unwrap(), "session.destroy");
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
                "session.attach",
                "session.new_window",
                "session.move_block",
                "block.close",
                "session.move_window"
            ]
        );
        let calls = calls.lock().unwrap();
        let moved = json!({"session_id": "session:a", "block_id": "block:2",
            "anchor_block_id": "block:hold"});
        assert_eq!(calls[3].1, moved);
        assert_eq!(
            calls[4].1,
            json!({"session_id": "session:a", "block_id": "block:hold"})
        );
        let placed =
            json!({"session_id": "session:a", "window_id": "w9", "before_window_id": "w2"});
        assert_eq!(calls[5].1, placed);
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

    /// A server with a file, `/home/me/a b.csv`, a directory, `/srv`, and one
    /// that it has no file browser for, `/plain`, and what [`open_item`] gives
    /// for `path` there.
    fn open_there(path: &str) -> (Result<(String, Kind), Unmade>, Calls) {
        let (mut control, calls) = server(|method, ask| match method {
            "session.new_window" => match ask["layout"]["block"]["options"]["working_dir"].as_str()
            {
                None => ok(json!({"window_id": "w9", "block_ids": ["block:hold"]})),
                Some("/srv") => ok(json!({"window_id": "w10", "block_ids": ["block:b"]})),
                Some(_) => refuse("not_found"),
            },
            "com.superlogical.fs.upload_begin" => ok(json!({"path": "/home/me"})),
            "session.open_items" => {
                let item = &ask["items"][0];
                match (item["kind"].as_str(), item["path"].as_str()) {
                    (Some("file"), Some("/home/me/a b.csv")) => ok(json!({"block_id": "block:f"})),
                    (Some("directory"), Some("/plain")) => ok(json!({"block_id": "block:d"})),
                    (_, Some("/srv" | "/plain" | "/dev/null")) => refuse("bad_request"),
                    (_, Some("/old")) => refuse("method_not_found"),
                    _ => refuse("not_found"),
                }
            }
            "session.describe_block" => ok(json!({"block": {
                "block_id": ask["block_id"], "creator_name": "com.example", "ui": ["terminal"]}})),
            _ => ok(json!({})),
        });
        let opened = open_item(&mut control, "session:a", path);
        (opened.map_err(Unmade::unopened), calls)
    }

    #[test]
    fn a_file_opens_beside_a_block_that_holds_its_window_and_closes() {
        let (opened, calls) = open_there("/home/me/a b.csv");
        let screen = Kind::Screen("com.example".into());
        assert_eq!(opened, Ok(("block:f".to_owned(), screen)));
        let asked = [
            "session.attach",
            "session.new_window",
            "session.open_items",
            "block.close",
            "session.describe_block",
        ];
        assert_eq!(methods(&calls), asked);
        let calls = calls.lock().unwrap();
        let item = json!({"kind": "file", "path": "/home/me/a b.csv"});
        let open = json!({"session_id": "session:a", "opener": "block:hold",
            "direction": "horizontal", "items": [item]});
        assert_eq!(calls[2].1, open);
        assert_eq!(calls[3].1["block_id"], "block:hold");
    }

    #[test]
    fn a_path_from_home_is_from_the_server_s() {
        let (opened, _) = open_there("~/a b.csv");
        assert_eq!(opened.unwrap().0, "block:f");
        let (opened, calls) = open_there("~me/a b.csv");
        assert!(opened.is_err());
        assert_eq!(
            calls.lock().unwrap()[2].1["items"][0]["path"],
            "~me/a b.csv"
        );
    }

    #[test]
    fn a_directory_opens_in_the_file_browser_or_as_the_server_has_it_without_one() {
        let (opened, calls) = open_there("/srv");
        assert_eq!(opened.unwrap().0, "block:b");
        let asked = methods(&calls);
        assert!(asked.contains(&"block.close".to_owned()), "the holder goes");
        let browser = json!({"flavor": "com.superlogical.fs.browser",
            "options": {"working_dir": "/srv"}});
        assert_eq!(calls.lock().unwrap()[3].1["layout"]["block"], browser);
        assert_eq!(open_there("/plain").0.unwrap().0, "block:d");
    }

    #[test]
    fn a_path_that_does_not_open_leaves_no_window_and_a_server_too_old_is_said_to_be() {
        let said = |path| {
            let (opened, calls) = open_there(path);
            assert_eq!(methods(&calls).last().unwrap(), "block.close");
            opened.unwrap_err().to_string()
        };
        assert_eq!(said("/none"), "not_found");
        assert_eq!(said("/dev/null"), "bad_request");
        assert_eq!(
            said("/old"),
            "the Rex server is too old to open files · Rex 1.1 can"
        );
    }

    #[test]
    fn stacking_asks_the_server_for_a_vertical_split() {
        let (mut control, calls) = server(|_, _| ok(json!({})));
        stack_under(&mut control, "session:a", "block:2", "block:1").unwrap();
        let calls = calls.lock().unwrap();
        let stacked = json!({"session_id": "session:a", "block_id": "block:2",
            "anchor_block_id": "block:1", "direction": "vertical", "side": "after"});
        assert_eq!(calls[0], ("session.move_block".into(), stacked));
    }

    #[test]
    fn a_block_moves_with_its_window_and_the_session_it_left_is_left_alone() {
        let (mut control, calls) = server(|method, _| match method {
            "session.view" => shown("session:a", vec![window("w1", &["block:1"])]),
            _ => ok(json!({})),
        });
        move_block(&mut control, "session:a", "block:1", "session:b").unwrap();
        assert_eq!(methods(&calls), ["session.view", "session.transfer_window"]);
        let asked = json!({"session_id": "session:a", "window_id": "w1",
            "to_session_id": "session:b", "focus": true});
        assert_eq!(calls.lock().unwrap()[1].1, asked);
    }

    #[test]
    fn a_block_that_shares_its_window_moves_in_a_window_made_for_it() {
        let (mut control, calls) = server(|method, _| match method {
            "session.view" => shown("session:a", vec![window("w1", &["block:1", "block:2"])]),
            "session.new_window" => ok(json!({"window_id": "w9", "block_ids": ["block:hold"]})),
            _ => ok(json!({})),
        });
        move_block(&mut control, "session:a", "block:1", "session:b").unwrap();
        assert_eq!(
            methods(&calls),
            [
                "session.view",
                "session.attach",
                "session.new_window",
                "session.move_block",
                "block.close",
                "session.transfer_window"
            ]
        );
        let asked = json!({"session_id": "session:a", "window_id": "w9",
            "to_session_id": "session:b", "focus": true});
        assert_eq!(calls.lock().unwrap()[5].1, asked);
    }

    #[test]
    fn a_block_that_is_not_there_stays() {
        let (mut control, calls) =
            server(|_, _| shown("session:a", vec![window("w1", &["block:1", "block:2"])]));
        let went = move_block(&mut control, "session:a", "block:9", "session:b");
        assert!(matches!(went, Err(Error::Protocol(_))));
        assert_eq!(methods(&calls), ["session.view"]);
    }
}
