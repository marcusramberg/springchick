//! Files dropped on a block, from another block or from the desktop. The two
//! blocks never talk to each other: the client asks the one what it gives,
//! tells the other what it got, and copies what that asks for.

use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use percent_encoding::{percent_decode_str, percent_encode, AsciiSet, NON_ALPHANUMERIC};
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use serde_json::{json, Value};

use crate::bytes::{Bytes, Close, Got, CHUNK};
use crate::proto::{self, Incoming};
use crate::{connect, Control, Error, Link};

/// How many items are on their way at a time. Each has connections of its own.
const AT_ONCE: usize = 8;
const ANSWER: Duration = Duration::from_secs(5);
/// A server that says nothing for this long, pinged, is gone.
const SILENCE: Duration = Duration::from_secs(20);
/// How soon a copy that waits hears that the others have failed.
const LOOK: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 200_000_000,
};

/// What a target may be told of an item. Its `path` has a rule of its own,
/// and its `ref` is the source's alone.
const TOLD: [&str; 5] = ["kind", "name", "mime", "size", "data"];
/// What a `file:` URI keeps as it is.
const PLAIN: AsciiSet = NON_ALPHANUMERIC
    .remove(b'/')
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// Something dragged.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    told: Value,
    path: Option<String>,
    /// Where the source block serves its content.
    data_ref: Option<String>,
}

fn is_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(|c: char| c == '/' || c.is_control())
}

impl Item {
    /// What a block's `drag` answered. An error is for the person.
    fn dragged(answer: &Value) -> Result<Vec<Item>, String> {
        let items = answer["items"].as_array().into_iter().flatten();
        items.map(Item::from_block).collect()
    }

    fn from_block(item: &Value) -> Result<Item, String> {
        let text = |key: &str| item[key].as_str().map(str::to_owned);
        if !item["name"].is_null() && !text("name").is_some_and(|name| is_name(&name)) {
            return Err("What was dragged has a name that no file can have".to_owned());
        }
        let known = TOLD.iter().filter(|key| !item[**key].is_null());
        Ok(Item {
            told: known.map(|key| (*key, item[*key].clone())).collect(),
            path: text("path"),
            data_ref: text("ref"),
        })
    }

    /// A file or folder of this machine. An error is for the person.
    pub fn from_desktop(path: &Path) -> Result<Item, String> {
        let shown = path.display();
        let named = path.file_name().and_then(|name| name.to_str());
        let (Some(name), Some(whole)) = (named.filter(|n| is_name(n)), path.to_str()) else {
            return Err(format!(
                "The name of {path:?} has characters that Rex can't take"
            ));
        };
        let about = fs::metadata(path).map_err(|e| format!("Can't read {shown}: {e}"))?;
        let told = match about.file_type() {
            kind if kind.is_dir() => json!({"kind": "directory", "name": name}),
            kind if kind.is_file() => json!({"kind": "file", "name": name, "size": about.len()}),
            _ => return Err(format!("{shown} is neither a file nor a folder")),
        };
        Ok(Item {
            told,
            path: Some(whole.to_owned()),
            data_ref: None,
        })
    }

    pub fn name(&self) -> &str {
        self.told["name"].as_str().unwrap_or("What was dragged")
    }

    /// As a drop's target hears of it. A path means something only on the
    /// machine that holds the item.
    fn told(&self, same_machine: bool) -> Value {
        let mut told = self.told.clone();
        if let (true, Some(path)) = (same_machine, &self.path) {
            told["path"] = path.as_str().into();
        }
        told
    }

    /// For an app on the machine that holds the item.
    pub fn uri(&self) -> Option<String> {
        let path = self.path.as_ref().filter(|path| path.starts_with('/'))?;
        Some(format!(
            "file://{}",
            percent_encode(path.as_bytes(), &PLAIN)
        ))
    }
}

/// What a block does with files, as its server describes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Takes {
    pub drag: bool,
    drop: Vec<String>,
    host_id: Option<String>,
    /// It runs on the server's own machine.
    pub at_server: bool,
}

impl Takes {
    pub fn of(about: &Value) -> Takes {
        let drop = about["drop"].as_array().into_iter().flatten();
        Takes {
            drag: about["drag"] == true,
            drop: drop.filter_map(|d| d.as_str().map(str::to_owned)).collect(),
            host_id: about["host_id"].as_str().map(str::to_owned),
            at_server: about["host"].is_null(),
        }
    }

    pub fn same_machine(&self, other: &Takes) -> bool {
        self.host_id.is_some() && self.host_id == other.host_id
    }

    pub fn accepts_files(&self) -> bool {
        self.drop.iter().any(|kind| kind == "file")
    }

    pub fn accepts(&self, items: &[Item]) -> bool {
        let takes = |what: &Value| self.drop.iter().any(|kind| what == kind);
        let mut told = items.iter().map(|item| &item.told);
        told.all(|told| takes(&told["kind"]) || takes(&told["mime"]))
    }
}

/// The arguments of a block's `drop`.
fn dropped(items: &[Item], at: (u16, u16), same_machine: bool) -> Value {
    let items: Vec<Value> = items.iter().map(|item| item.told(same_machine)).collect();
    json!({"at": {"x": at.0, "y": at.1}, "items": items})
}

/// What a drop's answer wants sent: each item with the target's ref for it.
fn wanted<'a>(answer: &Value, items: &'a [Item]) -> Result<Vec<(&'a Item, String)>, String> {
    let send = answer["send"].as_array().into_iter().flatten();
    send.map(|entry| {
        let at = entry["item"].as_u64().and_then(|n| usize::try_from(n).ok());
        let item = at.and_then(|at| items.get(at));
        let data_ref = entry["ref"].as_str().map(str::to_owned);
        item.zip(data_ref)
            .ok_or_else(|| "The drop was answered with items that weren't in it".to_owned())
    })
    .collect()
}

/// The files that an app's `text/uri-list` names, on the machine called
/// `host`. An error is for the person.
pub fn files(uri_list: &str, host: &str) -> Result<Vec<PathBuf>, String> {
    let lines = uri_list.lines().map(str::trim_end);
    let uris = lines.filter(|line| !line.is_empty() && !line.starts_with('#'));
    let path = |uri: &str| {
        let (on, path) = uri.strip_prefix("file://")?.split_once('/')?;
        let here = on.is_empty() || on == "localhost" || on.eq_ignore_ascii_case(host);
        let path = percent_decode_str(path).collect::<Vec<u8>>();
        let path = Path::new("/").join(std::ffi::OsStr::from_bytes(&path));
        here.then_some(path)
    };
    uris.map(|uri| path(uri).ok_or_else(|| "Only files on this machine can be dropped".to_owned()))
        .collect()
}

/// A block, and how it is reached.
#[derive(Clone, Debug)]
pub struct Place {
    pub endpoint: String,
    pub session: String,
    pub block: String,
    pub creator: String,
}

/// A block's server, on a connection of our own: a drop may take as long as
/// the copying does.
struct Side<'a> {
    place: &'a Place,
    control: Mutex<Control<Link>>,
}

impl<'a> Side<'a> {
    fn open(place: &'a Place, name: &str) -> Result<Side<'a>, Error> {
        let mut control = Control::open(link(place)?, name, None)?;
        control.call("session.attach", json!({"session_id": place.session}))?;
        Ok(Side {
            place,
            control: Mutex::new(control),
        })
    }

    fn stream(&self, data_ref: &str) -> Result<Stream, Error> {
        let Place { session, block, .. } = self.place;
        let mut control = self.control.lock().unwrap();
        let bytes = control.bytes(link(self.place)?, session, block, data_ref)?;
        bytes.get_ref().set_nonblocking(true)?;
        let fd = bytes.get_ref().fd()?;
        Ok(Stream { bytes, fd })
    }

    /// Waits for as long as the server is there.
    fn call(&self, method: &str, args: Value) -> Result<Value, Error> {
        let Place { session, block, .. } = self.place;
        let mut control = self.control.lock().unwrap();
        let method = format!("{}.{method}", self.place.creator);
        let asked = control.send(&method, proto::block(session, block, args))?;
        loop {
            match control.poll()? {
                Some(Incoming::Response { id, result, .. }) if id == asked => {
                    return result.map_err(Error::Rpc)
                }
                Some(_) => {}
                None => alive(&mut control)?,
            }
        }
    }

    /// Answers the server's pings, without which it ends the streams too.
    fn keep(&self) -> Result<(), Error> {
        let mut control = self.control.lock().unwrap();
        control.get_ref().set_nonblocking(true)?;
        while control.poll()?.is_some() {}
        alive(&mut control)?;
        Ok(control.get_ref().set_nonblocking(false)?)
    }

    fn leave(self) {
        self.control.into_inner().unwrap().close();
    }
}

fn alive(control: &mut Control<Link>) -> Result<(), Error> {
    if control.heard().elapsed() > SILENCE {
        return Err(io::Error::from(io::ErrorKind::TimedOut).into());
    }
    control.ping()
}

fn link(place: &Place) -> io::Result<Link> {
    let link = connect(&place.endpoint)?;
    link.set_timeout(Some(ANSWER))?;
    Ok(link)
}

struct Stream {
    bytes: Bytes<Link>,
    fd: OwnedFd,
}

/// Where one item goes.
struct Sink<'a> {
    to: Stream,
    closed: Option<Close>,
    /// Another item has failed, and the drop with it.
    stop: &'a AtomicBool,
}

impl Sink<'_> {
    /// Until something can be read, from `source` if there is one, or what is
    /// held can be written.
    fn wait(&mut self, source: Option<&Stream>, held: bool) -> Result<(), Error> {
        let mut own = PollFlags::IN;
        own.set(PollFlags::OUT, held);
        let mut fds = vec![PollFd::new(&self.to.fd, own)];
        fds.extend(source.map(|s| PollFd::new(&s.fd, PollFlags::IN)));
        poll(&mut fds, Some(&LOOK)).map_err(io::Error::from)?;
        if self.stop.load(Ordering::Relaxed) {
            return Err(io::Error::from(io::ErrorKind::ConnectionAborted).into());
        }
        while self.closed.is_none() {
            match self.to.bytes.recv()? {
                Some(Got::Closed(close)) => self.closed = Some(close),
                Some(_) => {}
                None => break,
            }
        }
        Ok(())
    }

    fn settle(&mut self, mut written: bool) -> Result<(), Error> {
        while !written {
            self.wait(None, true)?;
            written = self.to.bytes.flush()?;
        }
        Ok(())
    }

    /// Copies all that `source` has, unless the target has had enough.
    fn relay(&mut self, mut source: Stream) -> Result<(), Error> {
        while self.closed.is_none() {
            match source.bytes.recv()? {
                Some(Got::Chunk(chunk)) => self.write_all(&chunk)?,
                Some(Got::End) => {}
                Some(Got::Closed(Close::Ok)) => return Ok(()),
                Some(Got::Closed(_)) => return Err(io::Error::other("the source failed").into()),
                None => self.wait(Some(&source), false)?,
            }
        }
        Ok(())
    }

    fn end(mut self) -> Result<Close, Error> {
        let written = self.to.bytes.end()?;
        self.settle(written)?;
        loop {
            match self.closed {
                Some(close) => return Ok(close),
                None => self.wait(None, false)?,
            }
        }
    }
}

impl Write for Sink<'_> {
    fn write(&mut self, chunk: &[u8]) -> io::Result<usize> {
        let sent = &chunk[..chunk.len().min(CHUNK)];
        let written = self.to.bytes.send(sent).map_err(io::Error::other)?;
        self.settle(written).map_err(io::Error::other)?;
        Ok(sent.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn said(e: Error) -> String {
    match e {
        Error::Rpc(refusal) => refusal.message,
        e => e.to_string(),
    }
}

/// What a drag that starts at a cell carries. An error is for the person.
pub fn lift(name: &str, from: &Place, at: (u16, u16)) -> Result<Vec<Item>, String> {
    let from = Side::open(from, name).map_err(said)?;
    let answer = from.call("drag", json!({"at": {"x": at.0, "y": at.1}}));
    from.leave();
    Item::dragged(&answer.map_err(said)?)
}

/// Drops `items` on `to` and copies what it asks for, until all of it is
/// there. They come from `from`, or from the desktop. An error is for the
/// person.
pub fn deliver(
    name: &str,
    items: &[Item],
    from: Option<&Place>,
    to: &Place,
    at: (u16, u16),
    same_machine: bool,
) -> Result<(), String> {
    let to = Side::open(to, name).map_err(said)?;
    let answer = to.call("drop", dropped(items, at, same_machine));
    let answer = answer.map_err(said)?;
    let wanted = wanted(&answer, items)?;
    if !wanted.is_empty() {
        let from = from.map(|from| Side::open(from, name)).transpose();
        let from = from.map_err(said)?;
        send(wanted, from.as_ref(), &to)?;
        from.into_iter().for_each(Side::leave);
    }
    to.leave();
    Ok(())
}

/// Every stream has to end well: the last to end tells how the whole drop
/// went, and which that was, the client can't know.
fn send(wanted: Vec<(&Item, String)>, from: Option<&Side>, to: &Side) -> Result<(), String> {
    let copies = wanted.len().min(AT_ONCE);
    let left = Mutex::new(wanted.into_iter());
    let stop = AtomicBool::new(false);
    let failed: Mutex<Option<String>> = Mutex::new(None);
    let fail = |why: String, cut: bool| {
        let mut failed = failed.lock().unwrap();
        // The server cuts the others off with the one that failed, in any
        // order: they are heard out, for the one that says why.
        if failed.is_none() || !cut {
            *failed = Some(why);
        }
        stop.fetch_or(!cut, Ordering::Relaxed);
    };
    let main = std::thread::current();
    let work = || {
        while failed.lock().unwrap().is_none() {
            let Some((item, data_ref)) = left.lock().unwrap().next() else {
                break;
            };
            if let Err(why) = copy(item, &data_ref, from, to, &stop) {
                fail(format!("{} was not copied: {why}", item.name()), why == CUT);
            }
        }
        main.unpark();
    };
    std::thread::scope(|scope| {
        let copies: Vec<_> = (0..copies).map(|_| scope.spawn(work)).collect();
        while !copies.iter().all(|copy| copy.is_finished()) {
            std::thread::park_timeout(Duration::from_secs(1));
            if from
                .into_iter()
                .chain([to])
                .any(|side| side.keep().is_err())
            {
                fail("The connection to the server was lost".to_owned(), false);
            }
        }
    });
    failed.into_inner().unwrap().map_or(Ok(()), Err)
}

const CUT: &str = "it was cut off";

fn copy(
    item: &Item,
    data_ref: &str,
    from: Option<&Side>,
    to: &Side,
    stop: &AtomicBool,
) -> Result<(), &'static str> {
    let mut sink = Sink {
        to: to.stream(data_ref).map_err(|_| CUT)?,
        closed: None,
        stop,
    };
    let read = match (from, &item.data_ref, &item.path) {
        (Some(from), Some(data_ref), _) => from
            .stream(data_ref)
            .and_then(|source| sink.relay(source))
            .is_ok(),
        (None, _, Some(path)) => {
            let to = BufWriter::with_capacity(CHUNK, &mut sink);
            pack(Path::new(path), item.name(), to).is_ok()
        }
        _ => false,
    };
    // Dropped before its end, the stream tells the target to keep nothing.
    if !read && sink.closed.is_none() {
        let stopped = stop.load(Ordering::Relaxed);
        return Err(if stopped { CUT } else { "it can't be read" });
    }
    match sink.end().map_err(|_| CUT)? {
        Close::Ok => Ok(()),
        Close::Policy => Err("what it holds was not accepted there"),
        Close::ResourceExhausted => Err("the disk is full there"),
        Close::BlockClosed => Err("the window it was dropped on has closed"),
        Close::Internal => Err("it could not be saved there"),
        Close::Aborted | Close::RefNotFound | Close::Failed(_) => Err(CUT),
    }
}

/// Writes the tar that a drop takes for `path`: one entry, with all that is in
/// it. Links in a folder stay links, and what is no file is left out.
fn pack(path: &Path, name: &str, to: impl Write) -> io::Result<()> {
    let mut tar = tar::Builder::new(to);
    tar.follow_symlinks(false);
    let mut left = vec![(fs::canonicalize(path)?, PathBuf::from(name))];
    while let Some((path, name)) = left.pop() {
        let kind = fs::symlink_metadata(&path)?.file_type();
        if kind.is_dir() {
            tar.append_dir(&name, &path)?;
            for entry in fs::read_dir(&path)? {
                let entry = entry?;
                left.push((entry.path(), name.join(entry.file_name())));
            }
        } else if kind.is_symlink() {
            tar.append_path_with_name(&path, &name)?;
        } else if kind.is_file() {
            let file = File::open(&path)?;
            let about = file.metadata()?;
            let mut header = tar::Header::new_gnu();
            header.set_metadata(&about);
            let left = about.len();
            tar.append_data(&mut header, &name, Whole { file, left })?;
        }
    }
    tar.into_inner()?.flush()
}

/// As many bytes as a file's header in the tar promised, whatever happens to
/// the file meanwhile.
struct Whole {
    file: File,
    left: u64,
}

impl Read for Whole {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = (&mut self.file).take(self.left).read(buffer)?;
        if read == 0 && self.left > 0 && !buffer.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.left -= read as u64;
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::Arc;

    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use tungstenite::protocol::CloseFrame;
    use tungstenite::{Message, WebSocket};

    use super::*;
    use crate::fake;

    fn report() -> Value {
        json!({"kind": "file", "name": "report.pdf", "mime": "application/pdf", "size": 48211,
               "path": "/home/m/report.pdf", "ref": "drag:91AB", "later": 1})
    }

    fn items(items: Value) -> Result<Vec<Item>, String> {
        Item::dragged(&json!({"items": items}))
    }

    #[test]
    fn a_path_is_told_only_to_the_machine_that_holds_the_item_and_a_ref_to_none() {
        let dragged = items(json!([report()])).unwrap();
        let mut told = json!({"kind": "file", "name": "report.pdf", "mime": "application/pdf",
                              "size": 48211});
        let at = json!({"x": 3, "y": 4});
        assert_eq!(
            dropped(&dragged, (3, 4), false),
            json!({"at": at, "items": [told]})
        );
        told["path"] = "/home/m/report.pdf".into();
        assert_eq!(
            dropped(&dragged, (3, 4), true),
            json!({"at": at, "items": [told]})
        );
    }

    /// A server for one client: the control connection, then data streams.
    fn rex(
        dropped: impl Fn(&Value) -> Value + Send + 'static,
        stream: impl Fn(String, WebSocket<UnixStream>) + Send + Clone + 'static,
    ) -> (tempfile::TempDir, Place) {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = dir.path().join("s").to_str().unwrap().to_owned();
        let listener = UnixListener::bind(&endpoint).unwrap();
        let refs = Arc::new(Mutex::new(Vec::new()));
        std::thread::spawn(move || {
            let (control, _) = listener.accept().unwrap();
            let asked = refs.clone();
            std::thread::spawn(move || {
                fake::serve(control, |msg| {
                    Some(match msg["method"].as_str().unwrap() {
                        "org.x.drop" => dropped(&msg["payload"]["args"]),
                        "data.connect" => {
                            let mut refs = asked.lock().unwrap();
                            let data_ref = msg["payload"]["data_ref_id"].as_str().unwrap();
                            refs.push(data_ref.to_owned());
                            let ticket = URL_SAFE_NO_PAD.encode([refs.len() as u8 - 1; 16]);
                            json!({"payload": {"ticket": ticket}})
                        }
                        _ => json!({"payload": {}}),
                    })
                });
            });
            while let Ok((data, _)) = listener.accept() {
                let (refs, stream) = (refs.clone(), stream.clone());
                std::thread::spawn(move || {
                    let (ws, hello) = fake::data(data, crate::bytes::SUBPROTOCOL);
                    let data_ref = refs.lock().unwrap()[usize::from(hello[1])].clone();
                    stream(data_ref, ws);
                });
            }
        });
        let place = Place {
            endpoint,
            session: "s".into(),
            block: "b".into(),
            creator: "org.x".into(),
        };
        (dir, place)
    }

    fn close(mut ws: WebSocket<UnixStream>, code: u16) {
        let reason = "".into();
        let code = code.into();
        let _ = ws.close(Some(CloseFrame { code, reason }));
        while ws.read().is_ok() {}
    }

    /// Reads to the end; `None` for a stream that is given up.
    fn read(ws: &mut WebSocket<UnixStream>) -> Option<Vec<u8>> {
        let mut whole = Vec::new();
        loop {
            match ws.read().ok()? {
                Message::Binary(chunk) if chunk.is_empty() => return Some(whole),
                Message::Binary(chunk) => whole.extend_from_slice(&chunk),
                Message::Close(_) => return None,
                _ => {}
            }
        }
    }

    fn end(ws: &mut WebSocket<UnixStream>) {
        ws.send(Message::binary(Vec::new())).unwrap();
    }

    fn takes_all(args: &Value) -> Value {
        let count = args["items"].as_array().unwrap().len();
        let send = (0..count)
            .rev()
            .map(|n| json!({"item": n, "ref": n.to_string()}));
        json!({"payload": {"send": send.collect::<Vec<_>>()}})
    }

    /// Sends 300 kB of its ref's first byte, then closes with `code`.
    fn source(code: u16) -> (tempfile::TempDir, Place) {
        let sends = move |data_ref: String, mut ws: WebSocket<UnixStream>| {
            for _ in 0..5 {
                let chunk = vec![data_ref.as_bytes()[0]; 60_000];
                let _ = ws.send(Message::binary(chunk));
            }
            let _ = ws.send(Message::binary(Vec::new()));
            close(ws, code);
        };
        rex(|_| Value::Null, sends)
    }

    fn of_block(count: usize) -> Vec<Item> {
        let item =
            |n: usize| json!({"kind": "file", "name": format!("f{n}"), "ref": n.to_string()});
        items((0..count).map(item).collect()).unwrap()
    }

    #[test]
    fn every_item_is_copied_whole_to_the_ref_it_was_asked_for_at_and_few_at_a_time() {
        let (_a, from) = source(1000);
        let (tell, told) = std::sync::mpsc::channel();
        let now = Arc::new(Mutex::new((0, 0)));
        let most = now.clone();
        let (_b, to) = rex(takes_all, move |data_ref, mut ws| {
            {
                let mut now = now.lock().unwrap();
                now.0 += 1;
                now.1 = now.1.max(now.0);
            }
            end(&mut ws);
            let whole = read(&mut ws).unwrap();
            tell.send((data_ref, whole)).unwrap();
            now.lock().unwrap().0 -= 1;
            close(ws, 1000);
        });
        let done = deliver("test", &of_block(20), Some(&from), &to, (0, 0), false);
        assert_eq!(done, Ok(()));
        let mut got: Vec<_> = (0..20).map(|_| told.recv().unwrap()).collect();
        got.sort_by_key(|(data_ref, _)| data_ref.parse::<u8>().unwrap());
        for (n, (data_ref, whole)) in got.into_iter().enumerate() {
            assert_eq!(data_ref, n.to_string());
            assert!(whole == vec![data_ref.as_bytes()[0]; 300_000]);
        }
        assert!(most.lock().unwrap().1 <= AT_ONCE);
    }

    #[test]
    fn a_failed_drop_tells_which_item_failed_and_not_which_were_cut_off_with_it() {
        let (_a, from) = source(1000);
        let (_b, to) = rex(takes_all, |data_ref, mut ws| {
            end(&mut ws);
            read(&mut ws);
            // The server gives up the others with it, in any order.
            std::thread::sleep(Duration::from_millis(if data_ref == "1" { 60 } else { 0 }));
            close(ws, if data_ref == "1" { 4006 } else { 1001 });
        });
        let done = deliver("test", &of_block(3), Some(&from), &to, (0, 0), false);
        assert_eq!(
            done.unwrap_err(),
            "f1 was not copied: what it holds was not accepted there"
        );
    }

    #[test]
    fn a_source_that_fails_makes_the_target_keep_nothing() {
        let (_a, from) = source(1011);
        let (tell, told) = std::sync::mpsc::channel();
        let (_b, to) = rex(takes_all, move |_, mut ws| {
            end(&mut ws);
            tell.send(read(&mut ws)).unwrap();
        });
        let done = deliver("test", &of_block(1), Some(&from), &to, (0, 0), false);
        assert_eq!(done.unwrap_err(), "f0 was not copied: it can't be read");
        assert_eq!(told.recv().unwrap(), None);
    }

    #[test]
    fn a_target_that_wants_no_more_of_an_item_ends_its_source() {
        let endless = |_, mut ws: WebSocket<UnixStream>| {
            while ws.send(Message::binary(vec![0; 60_000])).is_ok() {}
        };
        let (_a, from) = rex(|_| Value::Null, endless);
        let (_b, to) = rex(takes_all, |_, mut ws| {
            end(&mut ws);
            close(ws, 1000);
        });
        let done = deliver("test", &of_block(1), Some(&from), &to, (0, 0), false);
        assert_eq!(done, Ok(()));
    }

    #[test]
    fn a_block_takes_what_its_server_says_it_does_and_one_without_a_host_id_shares_no_machine() {
        let takes = |about| Takes::of(&about);
        let shell = takes(json!({"drop": ["file", "text/plain"], "host_id": "a"}));
        let text = items(json!([{"kind": "data", "mime": "text/plain"}])).unwrap();
        let folder = items(json!([{"kind": "directory", "name": "d"}])).unwrap();
        assert!(shell.accepts_files() && shell.accepts(&of_block(2)) && shell.accepts(&text));
        assert!(!shell.accepts(&folder));
        let none = takes(json!({}));
        assert!(!none.drag && !none.accepts_files() && !none.accepts(&of_block(1)));
        assert!(shell.same_machine(&takes(json!({"host_id": "a", "drag": true}))));
        assert!(!shell.same_machine(&none) && !none.same_machine(&none));
    }

    #[test]
    fn a_refusal_is_told_in_its_own_words() {
        let refused = json!({"error": {"code": "refused", "message": "No room", "status": 403}});
        let (_a, to) = rex(move |_| refused.clone(), |_, _| {});
        let done = deliver("test", &of_block(1), None, &to, (0, 0), false);
        assert_eq!(done, Err("No room".to_owned()));
    }

    #[test]
    fn a_file_of_the_desktop_is_sent_as_a_tar() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a b.txt"), "hello").unwrap();
        let (tell, told) = std::sync::mpsc::channel();
        let (_a, to) = rex(takes_all, move |_, mut ws| {
            end(&mut ws);
            tell.send(read(&mut ws).unwrap()).unwrap();
            close(ws, 1000);
        });
        let item = Item::from_desktop(&dir.path().join("a b.txt")).unwrap();
        assert_eq!(deliver("test", &[item], None, &to, (0, 0), true), Ok(()));
        let entry = ("a b.txt".into(), tar::EntryType::Regular, "hello".into());
        assert_eq!(entries(&told.recv().unwrap()), [entry]);
    }

    #[test]
    fn nothing_under_the_pointer_is_no_item_and_no_error() {
        assert_eq!(Item::dragged(&json!({})), Ok(Vec::new()));
    }

    #[test]
    fn a_name_is_one_part_of_a_path_without_control_characters() {
        for bad in ["", ".", "..", "a/b", "../b", "/etc", "a\nb", "a\u{9b}b"] {
            assert!(items(json!([{"kind": "file", "name": bad}])).is_err());
        }
        assert!(items(json!([{"kind": "file", "name": 1}])).is_err());
        assert!(items(json!([{"kind": "data"}, {"kind": "file", "name": "..a b.æ"}])).is_ok());
    }

    #[test]
    fn a_target_gets_what_it_asks_for_and_only_what_was_dropped() {
        let two = items(json!([report(), {"kind": "directory", "name": "src"}])).unwrap();
        let asked = |send: Value| wanted(&json!({"send": send}), &two);
        assert_eq!(wanted(&json!({}), &two), Ok(Vec::new()));
        assert_eq!(
            asked(json!([{"item": 1, "ref": "drop:b"}, {"item": 0, "ref": "drop:a"}])),
            Ok(vec![(&two[1], "drop:b".into()), (&two[0], "drop:a".into())])
        );
        for bad in [
            json!({"item": 2, "ref": "r"}),
            json!({"item": 0}),
            json!({"ref": "r"}),
        ] {
            assert!(asked(json!([bad])).is_err());
        }
    }

    #[test]
    fn a_uri_list_names_files_of_this_machine_alone() {
        let list =
            "# from an app\r\nfile:///a/b%20%C3%A6.txt\r\nfile://localhost/c\r\nfile://Fox/d";
        assert_eq!(
            files(list, "fox"),
            Ok(["/a/b æ.txt", "/c", "/d"].map(PathBuf::from).to_vec())
        );
        for bad in ["https://a.example/b", "file://elsewhere/a", "file:/a", "/a"] {
            assert!(files(bad, "fox").is_err(), "{bad}");
        }
    }

    #[test]
    fn a_path_and_its_uri_name_the_same_file() {
        let path = "/a b/100%/æ#?\n.txt";
        let item = &items(json!([{"kind": "file", "name": "n", "path": path}])).unwrap()[0];
        let uri = item.uri().unwrap();
        assert_eq!(uri, "file:///a%20b/100%25/%C3%A6%23%3F%0A.txt");
        assert_eq!(files(&uri, ""), Ok(vec![path.into()]));
    }

    fn entries(tar: &[u8]) -> Vec<(String, tar::EntryType, String)> {
        let mut archive = tar::Archive::new(tar);
        let entries = archive.entries().unwrap().map(|entry| {
            let mut entry = entry.unwrap();
            let name = entry.path().unwrap().display().to_string();
            let mut holds = String::new();
            entry.read_to_string(&mut holds).unwrap();
            (name, entry.header().entry_type(), holds)
        });
        let mut entries: Vec<_> = entries.collect();
        entries[1..].sort_by(|a, b| a.0.cmp(&b.0));
        entries
    }

    #[test]
    fn a_file_or_a_folder_is_packed_as_one_entry_under_its_name() {
        use tar::EntryType as T;
        let dir = tempfile::tempdir().unwrap();
        let long = "n".repeat(200);
        fs::create_dir_all(dir.path().join("src/sub")).unwrap();
        fs::write(dir.path().join("src/sub").join(&long), "deep").unwrap();
        fs::write(dir.path().join("src/a"), "a").unwrap();
        std::os::unix::fs::symlink("/etc/passwd", dir.path().join("src/link")).unwrap();
        let _socket =
            std::os::unix::net::UnixListener::bind(dir.path().join("src/socket")).unwrap();
        std::os::unix::fs::symlink("src", dir.path().join("to-src")).unwrap();
        let packed = |path: &str, name: &str| {
            let mut tar = Vec::new();
            pack(&dir.path().join(path), name, &mut tar).unwrap();
            assert!(tar.ends_with(&[0; 1024]));
            entries(&tar)
        };
        let entry = |name: &str, kind, holds: &str| (name.to_owned(), kind, holds.to_owned());
        assert_eq!(packed("src/a", "b"), [entry("b", T::Regular, "a")]);
        assert_eq!(
            packed("to-src", "dst"),
            [
                entry("dst", T::Directory, ""),
                entry("dst/a", T::Regular, "a"),
                entry("dst/link", T::Symlink, ""),
                entry("dst/sub", T::Directory, ""),
                entry(&format!("dst/sub/{long}"), T::Regular, "deep"),
            ]
        );
    }

    #[test]
    fn a_file_that_shrinks_while_it_is_packed_is_an_error_and_one_that_grows_is_cut() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        fs::write(&path, "12345").unwrap();
        let read = |left| {
            let file = File::open(&path).unwrap();
            let mut read = String::new();
            let done = Whole { file, left }.read_to_string(&mut read);
            done.map(|_| read)
        };
        assert_eq!(read(3).unwrap(), "123");
        assert_eq!(read(6).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }
}
