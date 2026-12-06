//! Notices: notifications from apps, and the things a session keeps for later
//! (screenshots, copies). The daemon owns them; shells are clients that draw
//! them. Clients speak JSON lines over [`socket_path`]: [`Op`]s in, [`Event`]s
//! out.

#![forbid(unsafe_code)]

use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[cfg(feature = "daemon")]
pub mod bus;
#[cfg(feature = "daemon")]
pub mod core;
#[cfg(feature = "daemon")]
pub mod store;

pub const LOW: u8 = 0;
pub const NORMAL: u8 = 1;
pub const CRITICAL: u8 = 2;

/// The action an app runs when its notification itself is opened.
pub const DEFAULT_ACTION: &str = "default";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Notification,
    Screenshot,
    Clip,
}

impl Kind {
    pub fn word(self) -> &'static str {
        match self {
            Kind::Notification => "notification",
            Kind::Screenshot => "screenshot",
            Kind::Clip => "clip",
        }
    }

    pub fn from_word(word: &str) -> Option<Kind> {
        [Kind::Notification, Kind::Screenshot, Kind::Clip]
            .into_iter()
            .find(|k| k.word() == word)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    /// A notification's id on the bus too. Never reused.
    pub id: u32,
    pub kind: Kind,
    /// Who it's from, as people read it: what the ledger groups by.
    pub source: String,
    /// The app's desktop entry id, if it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// An icon name or path, for one without a desktop entry.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    /// Action keys, with their labels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<(String, String)>,
    /// [`LOW`], [`NORMAL`] or [`CRITICAL`].
    #[serde(default = "normal")]
    pub urgency: u8,
    /// Shown as a banner without staying.
    #[serde(default, skip_serializing_if = "is_false")]
    pub transient: bool,
    /// The sending process, to find the window it came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// Its parents, nearest first, read while it was still running: a
    /// `notify-send` is gone by the time anyone looks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parents: Vec<u32>,
    /// Unix seconds.
    pub at: u64,
    #[serde(default)]
    pub read: bool,
    /// Its app can still hear what becomes of it.
    #[serde(default)]
    pub live: bool,
    /// From before the daemon started: it can only be read and dismissed.
    #[serde(default)]
    pub earlier: bool,
}

fn normal() -> u8 {
    NORMAL
}

fn is_false(b: &bool) -> bool {
    !b
}

/// What a client asks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// A [`Event::Snapshot`] now, then every change.
    Subscribe,
    /// Run `action` (the default one if `None`), and it's done: gone, or
    /// with `keep`, kept and read.
    Open {
        id: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<String>,
        #[serde(default, skip_serializing_if = "is_false")]
        keep: bool,
    },
    Dismiss {
        ids: Vec<u32>,
    },
    Read {
        ids: Vec<u32>,
    },
    /// Everything goes.
    Clear,
}

/// What a subscribed client hears.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "ev", rename_all = "snake_case")]
pub enum Event {
    /// Every item, newest first.
    Snapshot {
        items: Vec<Item>,
    },
    /// New, or sent again by its app under the same id: a client may
    /// announce it.
    Added {
        item: Item,
    },
    /// Changed in place: read.
    Updated {
        item: Item,
    },
    Removed {
        ids: Vec<u32>,
    },
}

/// `SC_NOTICES_SOCK`, else `$XDG_RUNTIME_DIR/sc-notices.sock`.
pub fn socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("SC_NOTICES_SOCK") {
        return p.into();
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into());
    PathBuf::from(dir).join("sc-notices.sock")
}

/// One JSON line.
pub fn line<T: Serialize>(value: &T) -> Vec<u8> {
    let mut out = serde_json::to_vec(value).expect("plain data serializes");
    out.push(b'\n');
    out
}

/// Splits whole lines off the front of `buf`, leaving a partial one.
pub fn take_lines(buf: &mut Vec<u8>) -> Vec<Vec<u8>> {
    let mut lines = Vec::new();
    while let Some(end) = buf.iter().position(|&b| b == b'\n') {
        let mut rest = buf.split_off(end + 1);
        std::mem::swap(buf, &mut rest);
        rest.pop();
        lines.push(rest);
    }
    lines
}

/// A subscribed connection to the daemon. Poll its fd, then take [`events`].
/// Nothing here waits: a shell's frame loop is no place to, and a daemon
/// that can't take a line is as good as gone.
///
/// [`events`]: Client::events
pub struct Client {
    stream: UnixStream,
    buf: Vec<u8>,
}

impl Client {
    pub fn connect() -> io::Result<Client> {
        use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
        // Non-blocking from the start: a daemon that stopped accepting
        // refuses the connect instead of holding it.
        let fd = rustix::net::socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )?;
        rustix::net::connect(&fd, &SocketAddrUnix::new(socket_path())?)?;
        let mut client = Client {
            stream: UnixStream::from(fd),
            buf: Vec::new(),
        };
        client.send(&Op::Subscribe)?;
        Ok(client)
    }

    /// An error means the daemon went away, or isn't reading: connect again.
    pub fn send(&mut self, op: &Op) -> io::Result<()> {
        let bytes = line(op);
        let mut rest = &bytes[..];
        while !rest.is_empty() {
            match rustix::net::send(&self.stream, rest, rustix::net::SendFlags::NOSIGNAL) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => rest = &rest[n..],
                Err(rustix::io::Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    /// What has arrived, without waiting. An error means the daemon went
    /// away: connect again.
    pub fn events(&mut self) -> io::Result<Vec<Event>> {
        let mut chunk = [0u8; 16 * 1024];
        loop {
            match rustix::net::recv(&self.stream, &mut chunk, rustix::net::RecvFlags::DONTWAIT) {
                Ok((0, _)) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok((n, _)) => self.buf.extend_from_slice(&chunk[..n]),
                Err(rustix::io::Errno::AGAIN) => break,
                Err(rustix::io::Errno::INTR) => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(take_lines(&mut self.buf)
            .iter()
            .filter_map(|l| serde_json::from_slice(l).ok())
            .collect())
    }
}

impl AsFd for Client {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.stream.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ops_are_tagged_json() {
        let op = Op::Open {
            id: 4,
            action: None,
            keep: false,
        };
        assert_eq!(line(&op), b"{\"op\":\"open\",\"id\":4}\n");
        let back: Op = serde_json::from_str(r#"{"op":"dismiss","ids":[1,2]}"#).unwrap();
        assert_eq!(back, Op::Dismiss { ids: vec![1, 2] });
    }

    #[test]
    fn whole_lines_are_taken_and_the_rest_kept() {
        let mut buf = b"one\ntwo\nthr".to_vec();
        assert_eq!(take_lines(&mut buf), [b"one".to_vec(), b"two".to_vec()]);
        assert_eq!(buf, b"thr");
    }

    #[test]
    fn an_item_reads_back_with_defaults() {
        let item: Item = serde_json::from_str(
            r#"{"id":1,"kind":"notification","source":"Telegram","title":"Sigrid","at":5}"#,
        )
        .unwrap();
        assert_eq!(item.urgency, NORMAL);
        assert!(!item.read && !item.live && !item.earlier && item.actions.is_empty());
    }
}
