//! The socket springchick says on which blocks to show. Lines of JSON.

use std::io::{ErrorKind, Read, Write};
use std::os::fd::{FromRawFd, RawFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};

use serde_json::{Value, json};

use crate::event::Why;

const MAX_LINE: usize = 1024 * 1024;
/// The first descriptor systemd passes.
const LISTEN_FD: RawFd = 3;

#[derive(Clone, Debug, PartialEq)]
pub struct Wanted {
    pub block: String,
    pub session: String,
    pub server: String,
    pub visible: bool,
}

/// systemd's socket, or one of our own when started by hand.
pub fn listen() -> std::io::Result<UnixListener> {
    let passed = std::env::var("LISTEN_PID").is_ok_and(|p| p == std::process::id().to_string())
        && std::env::var("LISTEN_FDS").is_ok_and(|n| n == "1");
    let listener = if passed {
        // SAFETY: systemd opened it for this process, and nothing else takes it.
        #[allow(unsafe_code)]
        unsafe {
            UnixListener::from_raw_fd(LISTEN_FD)
        }
    } else {
        let dir = std::env::var_os("XDG_RUNTIME_DIR").ok_or(ErrorKind::NotFound)?;
        let dir = std::path::Path::new(&dir).join("springchick");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("term.sock");
        if UnixStream::connect(&path).is_ok() {
            return Err(std::io::Error::new(
                ErrorKind::AddrInUse,
                "another termxy is running",
            ));
        }
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        listener
    };
    listener.set_nonblocking(true)?;
    Ok(listener)
}

pub struct Shell {
    stream: UnixStream,
    read: Vec<u8>,
    unsent: Vec<u8>,
}

impl Shell {
    pub fn new(stream: UnixStream) -> std::io::Result<Shell> {
        stream.set_nonblocking(true)?;
        let mut shell = Shell {
            stream,
            read: Vec::new(),
            unsent: Vec::new(),
        };
        // The socket itself only shows who listens, which is systemd.
        shell.say(&json!({"event": "hello", "pid": std::process::id()}));
        Ok(shell)
    }

    /// The newest list among what came in, which makes any before it void.
    /// An error is the end of the connection.
    pub fn read(&mut self) -> std::io::Result<Option<Vec<Wanted>>> {
        let mut buffer = [0; 16 * 1024];
        let mut newest = None;
        loop {
            match self.stream.read(&mut buffer) {
                Ok(0) => {
                    return match newest {
                        Some(list) => Ok(Some(list)),
                        None => Err(ErrorKind::UnexpectedEof.into()),
                    };
                }
                Ok(n) => self.read.extend_from_slice(&buffer[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(newest),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
            while let Some(end) = self.read.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.read.drain(..=end).collect();
                newest = parse(&line).or(newest);
            }
            if self.read.len() > MAX_LINE {
                return Err(ErrorKind::InvalidData.into());
            }
        }
    }

    pub fn tell(&mut self, block: &str, why: &Why) {
        self.say(&event(block, why));
    }

    fn say(&mut self, line: &Value) {
        self.unsent.extend_from_slice(line.to_string().as_bytes());
        self.unsent.push(b'\n');
        self.flush();
    }

    /// What doesn't fit goes out with the next event or read.
    pub fn flush(&mut self) {
        while !self.unsent.is_empty() {
            match self.stream.write(&self.unsent) {
                Ok(n) => drop(self.unsent.drain(..n)),
                Err(_) => return,
            }
        }
    }
}

fn parse(line: &[u8]) -> Option<Vec<Wanted>> {
    let msg: Value = serde_json::from_slice(line).ok()?;
    if msg["call"] != "blocks" {
        return None;
    }
    let text = |v: &Value| v.as_str().map(str::to_owned);
    let list = msg["blocks"].as_array()?;
    Some(
        list.iter()
            .filter_map(|b| {
                Some(Wanted {
                    block: text(&b["id"])?,
                    session: text(&b["session"])?,
                    server: text(&b["server"])?,
                    visible: b["visible"].as_bool().unwrap_or(true),
                })
            })
            .collect(),
    )
}

fn event(block: &str, why: &Why) -> Value {
    match why {
        Why::Exited(code) => {
            json!({"event": "closed", "block": block, "why": "exited", "code": code})
        }
        Why::Asked => json!({"event": "closed", "block": block, "why": "asked"}),
        Why::Gone => json!({"event": "closed", "block": block, "why": "gone"}),
        Why::Snapshot(message) => {
            json!({"event": "failed", "block": block, "why": "snapshot", "message": message})
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_newest_list_counts() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let mut shell = Shell::new(ours).unwrap();
        assert_eq!(shell.read().unwrap(), None);
        theirs
            .write_all(
                br#"{"call":"blocks","blocks":[]}
nonsense
{"call":"blocks","blocks":[{"id":"block:1","session":"session:1","server":"/s","visible":false},{"id":"block:2"}]}
{"call":"blo"#,
            )
            .unwrap();
        let list = shell.read().unwrap().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(
            (list[0].block.as_str(), list[0].visible),
            ("block:1", false)
        );
        theirs.write_all(b"cks\",\"blocks\":[]}\n").unwrap();
        assert_eq!(shell.read().unwrap(), Some(vec![]));
        drop(theirs);
        assert!(shell.read().is_err());
    }

    #[test]
    fn events_say_why() {
        assert_eq!(
            event("b", &Why::Exited(3)).to_string(),
            r#"{"block":"b","code":3,"event":"closed","why":"exited"}"#
        );
        assert_eq!(event("b", &Why::Snapshot("x".into()))["event"], "failed");
    }
}
