//! The socket springchick says on which blocks to show. Lines of JSON.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};

use sc_rex::term_sock::{Call, Closed, Event, Failed};

use crate::event::Why;
use crate::server::Route;

const MAX_LINE: usize = 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct Wanted {
    pub block: String,
    pub session: String,
    pub route: Route,
    pub visible: bool,
}

/// systemd's socket, or one of our own when started by hand.
pub fn listen() -> std::io::Result<UnixListener> {
    let listener = match listenfd::ListenFd::from_env().take_unix_listener(0)? {
        Some(listener) => listener,
        None => {
            let path = sc_rex::term_sock::socket().ok_or(ErrorKind::NotFound)?;
            std::fs::create_dir_all(path.parent().ok_or(ErrorKind::NotFound)?)?;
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
        }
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
        shell.say(&Event::Hello {
            pid: std::process::id(),
        });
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

    pub fn say(&mut self, event: &Event) {
        self.unsent.extend_from_slice(event.line().as_bytes());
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
    let Call::Blocks { blocks } = Call::parse(line)?;
    let wanted = blocks.into_iter().map(|b| Wanted {
        block: b.id,
        session: b.session,
        route: Route {
            endpoint: b.server,
            creator: b.creator,
        },
        visible: b.visible,
    });
    Some(wanted.collect())
}

fn event(block: &str, why: &Why) -> Event {
    let block = block.to_owned();
    let closed = |block, why, code| Event::Closed {
        block,
        why: Some(why),
        code,
    };
    match why {
        Why::Exited(code) => closed(block, Closed::Exited, Some(*code)),
        Why::Asked => closed(block, Closed::Asked, None),
        Why::Gone => closed(block, Closed::Gone, None),
        Why::Snapshot(message) => Event::Failed {
            block,
            why: Some(Failed::Snapshot),
            message: message.clone(),
        },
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
            event("b", &Why::Exited(3)).line(),
            r#"{"event":"closed","block":"b","why":"exited","code":3}"#
        );
        assert_eq!(
            event("b", &Why::Asked).line(),
            r#"{"event":"closed","block":"b","why":"asked"}"#
        );
        assert_eq!(
            event("b", &Why::Gone).line(),
            r#"{"event":"closed","block":"b","why":"gone"}"#
        );
        assert_eq!(
            event("b", &Why::Snapshot("x".into())).line(),
            r#"{"event":"failed","block":"b","why":"snapshot","message":"x"}"#
        );
    }
}
