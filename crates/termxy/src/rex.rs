//! Finding and opening blocks on a Rex server.

use std::time::Duration;

use sc_rex::{Control, Data, Error, Link};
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

pub fn block_payload(session: &str, block: &str, args: Value) -> Value {
    json!({"session_id": session, "block_id": block, "args": args})
}

/// The session that holds `block`, if any does.
pub fn holder(control: &mut Control<Link>, block: &str) -> Result<Option<String>, Error> {
    let (all, _) = control.call("session.attach_all", json!({"event_scope": "session"}))?;
    let sessions = all["sessions"].as_array().into_iter().flatten();
    for id in sessions.filter_map(|s| s["session_id"].as_str()) {
        match control.call("session.view", json!({"session_id": id})) {
            Ok((view, _)) if sc_rex::view::terminals(&view).iter().any(|b| b.id == block) => {
                return Ok(Some(id.to_owned()));
            }
            Ok(_) | Err(Error::Rpc(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}
