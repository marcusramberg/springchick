//! Finding and opening blocks on a Rex server.

use std::time::{Duration, Instant};

use sc_rex::proto::Incoming;
use sc_rex::{Control, Data, Error, Link, verbs};
use serde_json::{Value, json};

pub const NAME: &str = "termxy";
pub const HANDSHAKE: Duration = Duration::from_secs(5);
/// How long a block no session has may still be on its way to one.
const BETWEEN: Duration = Duration::from_millis(50);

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

/// The session that has `block`, on a connection that has asked for nothing
/// yet: it is let ask about every session first.
pub fn find(control: &mut Control<Link>, block: &str) -> Result<Option<String>, Error> {
    let (all, _) = verbs::attach_all(control)?;
    for (session, _) in verbs::sessions(&all) {
        // A block that is moved is in its new session's view only after the
        // event that it was made there.
        match control.call("session.list_blocks", json!({"session_id": session})) {
            Ok((held, _)) if holds(&held, block) => return Ok(Some(session.to_owned())),
            Ok(_) | Err(Error::Rpc(_)) => {}
            Err(e) => return Err(e),
        }
    }
    // Rex takes a block that is moved out of one session, and says that it
    // closed there, before it is made in the other.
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
    Ok(home)
}

fn holds(held: &Value, block: &str) -> bool {
    let mut blocks = held["blocks"].as_array().into_iter().flatten();
    blocks.any(|b| b["block_id"] == block)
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
