//! Notices: notifications from apps, and the things a session keeps for later
//! (screenshots, copies). The daemon owns them; shells are clients that draw
//! them. Clients speak JSON lines over [`socket_path`]: [`Op`]s in, [`Event`]s
//! out.

#![forbid(unsafe_code)]

use std::io::{self, IoSlice, IoSliceMut, Read, Seek, SeekFrom, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags,
};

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
    /// A screenshot's file, when it was saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// It has a thumbnail to fetch with [`Op::Get`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub thumb: bool,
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
    /// with `keep`, kept and read. The app shows what comes of it with
    /// `token`, an xdg-activation token of this press.
    Open {
        id: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        action: Option<String>,
        #[serde(default, skip_serializing_if = "is_false")]
        keep: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
    },
    Dismiss {
        ids: Vec<u32>,
    },
    Read {
        ids: Vec<u32>,
    },
    Clear,
    /// A new item, with its data in the fd that comes with this line: the
    /// `parts` one after another, then `thumb` bytes of PNG.
    Add {
        item: Box<Item>,
        #[serde(default)]
        parts: Vec<(String, u64)>,
        #[serde(default)]
        thumb: u64,
    },
    /// The client's own word: a notification no app owns.
    Say {
        item: Box<Item>,
    },
    /// An item's data, or its thumbnail: an [`Event::Data`] with an fd.
    Get {
        id: u32,
        #[serde(default, skip_serializing_if = "is_false")]
        thumb: bool,
    },
}

/// Copies past this many bytes, all types together, are not kept.
pub const MAX_DATA: u64 = 10 << 20;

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
    /// The answer to [`Op::Get`]: the parts are in the fd that comes with it.
    Data {
        id: u32,
        parts: Vec<(String, u64)>,
    },
}

/// `SC_NOTICES_SOCK`, else `$XDG_RUNTIME_DIR/sc-notices.sock` (or `/tmp`).
pub fn socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("SC_NOTICES_SOCK") {
        return p.into();
    }
    sc_env::runtime_dir_or_tmp(std::env::var_os).join("sc-notices.sock")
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

/// A subscribed connection to the daemon. Poll its fd, then take
/// [`Client::events`]. Nothing here waits: a shell's frame loop is no place to.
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

    /// What has arrived, without waiting. An error means connect again.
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

/// Each part's bytes, one after another, in a memfd.
pub fn pack(parts: &[&[u8]]) -> io::Result<OwnedFd> {
    let fd = rustix::fs::memfd_create("sc-notices", rustix::fs::MemfdFlags::CLOEXEC)?;
    let mut file = std::fs::File::from(fd);
    for p in parts {
        file.write_all(p)?;
    }
    Ok(file.into())
}

/// The parts back out of `fd`, `lens` long each, from its start.
pub fn unpack(fd: OwnedFd, lens: &[u64]) -> io::Result<Vec<Vec<u8>>> {
    let total: u64 = lens.iter().sum();
    let mut file = std::fs::File::from(fd);
    if total > MAX_DATA * 2 || file.metadata()?.len() < total {
        return Err(io::ErrorKind::InvalidData.into());
    }
    file.seek(SeekFrom::Start(0))?;
    lens.iter()
        .map(|&n| {
            let mut buf = vec![0; n as usize];
            file.read_exact(&mut buf)?;
            Ok(buf)
        })
        .collect()
}

/// One line, with `fd` riding along.
pub fn send_with_fd(stream: &UnixStream, bytes: &[u8], fd: BorrowedFd) -> io::Result<()> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut anc = SendAncillaryBuffer::new(&mut space);
    let fds = [fd];
    anc.push(SendAncillaryMessage::ScmRights(&fds));
    let sent = rustix::net::sendmsg(stream, &[IoSlice::new(bytes)], &mut anc, SendFlags::empty())?;
    if sent < bytes.len() {
        (&*stream).write_all(&bytes[sent..])?;
    }
    Ok(())
}

/// What is there to read, and the fds that came with it. `Ok(0)` is the
/// other end gone; `WouldBlock` with `nonblocking` is nothing yet.
pub fn recv_with_fds(
    stream: &UnixStream,
    buf: &mut [u8],
    fds: &mut Vec<OwnedFd>,
    nonblocking: bool,
) -> io::Result<usize> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(4))];
    let mut anc = RecvAncillaryBuffer::new(&mut space);
    let flags = if nonblocking {
        RecvFlags::DONTWAIT | RecvFlags::CMSG_CLOEXEC
    } else {
        RecvFlags::CMSG_CLOEXEC
    };
    let got = rustix::net::recvmsg(stream, &mut [IoSliceMut::new(buf)], &mut anc, flags)?;
    for msg in anc.drain() {
        if let RecvAncillaryMessage::ScmRights(rights) = msg {
            fds.extend(rights);
        }
    }
    Ok(got.bytes)
}

fn one_shot() -> io::Result<UnixStream> {
    let stream = UnixStream::connect(socket_path())?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    Ok(stream)
}

/// Adds `item` with its data, over a connection of its own. Blocks: call it
/// off the compositor's thread.
pub fn add(item: &Item, parts: &[(String, Vec<u8>)], thumb: Option<&[u8]>) -> io::Result<()> {
    let mut bytes: Vec<&[u8]> = parts.iter().map(|(_, b)| b.as_slice()).collect();
    bytes.extend(thumb);
    let fd = pack(&bytes)?;
    let op = Op::Add {
        item: Box::new(item.clone()),
        parts: parts
            .iter()
            .map(|(m, b)| (m.clone(), b.len() as u64))
            .collect(),
        thumb: thumb.map_or(0, |t| t.len() as u64),
    };
    send_with_fd(&one_shot()?, &line(&op), fd.as_fd())
}

/// An item's data by type, or its thumbnail as one PNG part. Blocks.
pub fn get(id: u32, thumb: bool) -> io::Result<Vec<(String, Vec<u8>)>> {
    let stream = one_shot()?;
    (&stream).write_all(&line(&Op::Get { id, thumb }))?;
    let (mut buf, mut fds) = (Vec::new(), Vec::new());
    let mut chunk = [0u8; 4096];
    while !buf.contains(&b'\n') {
        match recv_with_fds(&stream, &mut chunk, &mut fds, false)? {
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            n => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let line = take_lines(&mut buf).remove(0);
    let Ok(Event::Data { parts, .. }) = serde_json::from_slice(&line) else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    let Some(fd) = fds.into_iter().next() else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    let lens: Vec<u64> = parts.iter().map(|(_, n)| *n).collect();
    let data = unpack(fd, &lens)?;
    Ok(parts.into_iter().map(|(m, _)| m).zip(data).collect())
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
            token: None,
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

    #[test]
    fn parts_come_back_out_of_their_memfd() {
        let fd = pack(&[b"hello", b"", b"png"]).unwrap();
        let back = unpack(fd, &[5, 0, 3]).unwrap();
        assert_eq!(back, [b"hello".to_vec(), Vec::new(), b"png".to_vec()]);
    }

    #[test]
    fn an_fd_rides_along_with_its_line() {
        let (a, b) = UnixStream::pair().unwrap();
        let fd = pack(&[b"data"]).unwrap();
        send_with_fd(&a, b"line\n", fd.as_fd()).unwrap();
        let (mut buf, mut fds) = ([0u8; 16], Vec::new());
        let n = recv_with_fds(&b, &mut buf, &mut fds, false).unwrap();
        assert_eq!(&buf[..n], b"line\n");
        assert_eq!(unpack(fds.remove(0), &[4]).unwrap(), [b"data".to_vec()]);
    }
}
