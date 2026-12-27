use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use rustix::process::{set_dumpable_behavior, DumpableBehavior};
use webxy_vault::pwdxy::{Opens, Said, Told};
use webxy_vault::wire::line;

const NOT_RUNNING: &str = "the vault is not running. Start webxy-vaultd and try again";
const TURNED_AWAY: &str =
    "the vault turned this program away. It answers only the pwdxy installed beside webxy-vaultd";
pub const GONE: &str = "the vault stopped. Start webxy-vaultd and try again";
const WELCOMES_WITHIN: Duration = Duration::from_secs(5);

/// Dropping it takes back what it asked for.
pub struct Agent {
    to: UnixStream,
    pub vault: String,
}

fn reach() -> Result<UnixStream, String> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or("$XDG_RUNTIME_DIR is not set")?;
    let socket = webxy_vault::socket(&PathBuf::from(runtime).join("webxy"));
    UnixStream::connect(socket).map_err(|_| NOT_RUNNING.into())
}

fn next(from: &mut BufReader<UnixStream>) -> Option<Told> {
    let mut line = String::new();
    from.read_line(&mut line).ok()?;
    serde_json::from_str(&line).ok()
}

fn welcomed(to: &UnixStream) -> Result<(BufReader<UnixStream>, String), String> {
    let from = to.try_clone().map_err(|e| e.to_string())?;
    let _ = from.set_read_timeout(Some(WELCOMES_WITHIN));
    let mut from = BufReader::new(from);
    match next(&mut from) {
        Some(Told::Welcome { vault }) => Ok((from, vault)),
        _ => Err(TURNED_AWAY.into()),
    }
}

/// No other program of the user can read this one's memory from here on.
pub fn shut_memory() -> Result<(), String> {
    set_dumpable_behavior(DumpableBehavior::NotDumpable)
        .map_err(|e| format!("this program's memory cannot be shut to others: {e}"))
}

/// Has the agent start the Passwords window.
pub fn open_window(asked: &Opens) -> Result<(), String> {
    let mut to = reach()?;
    let (mut from, _) = welcomed(&to)?;
    let _ = to.write_all(line(asked).as_bytes());
    match next(&mut from) {
        Some(Told::Done) => Ok(()),
        Some(Told::Failed { said }) => Err(said),
        _ => Err(GONE.into()),
    }
}

/// `each` gets what the agent says, and `None` once it is gone.
pub fn connect(each: impl FnMut(Option<Told>) + Send + 'static) -> Result<Agent, String> {
    over(reach()?, each)
}

/// As [`connect`], over a connection the agent made.
pub fn over(
    to: UnixStream,
    mut each: impl FnMut(Option<Told>) + Send + 'static,
) -> Result<Agent, String> {
    let (from, vault) = welcomed(&to)?;
    // Not before the welcome: the agent could not see which program this is.
    shut_memory()?;
    let _ = from.get_ref().set_read_timeout(None);
    std::thread::spawn(move || {
        for said in from.lines().map_while(Result::ok) {
            match serde_json::from_str(&said) {
                Ok(told) => each(Some(told)),
                Err(_) => break,
            }
        }
        each(None);
    });
    Ok(Agent { to, vault })
}

impl Agent {
    pub fn say(&self, said: &Said) {
        // Its reader hears that the agent is gone.
        let _ = (&self.to).write_all(line(said).as_bytes());
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.to.shutdown(std::net::Shutdown::Both);
    }
}
