//! A block's stream of plain bytes, `rex.data.bytes.v1`: what a download
//! reads, and what a drop or an upload writes.

use serde_json::json;
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::protocol::CloseFrame;
use tungstenite::{Message, WebSocket};

use crate::io::{closed, data_handshake, would_block};
use crate::proto;
use crate::{Control, Error, Transport};

pub const SUBPROTOCOL: &str = "rex.data.bytes.v1";
/// The server closes a stream that gets a longer message, with 1009 (seen
/// with rex 1.1.0-preview.4).
pub const CHUNK: usize = 64 * 1024;

/// How a stream ended. Only [`Close::Ok`] means the other side is done with
/// all of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Close {
    Ok,
    Internal,
    Aborted,
    RefNotFound,
    BlockClosed,
    Policy,
    ResourceExhausted,
    /// Any other WebSocket status. 1005 is a close without one.
    Failed(u16),
}

impl Close {
    fn of(status: u16) -> Close {
        match status {
            1000 => Close::Ok,
            1001 => Close::Aborted,
            1008 => Close::RefNotFound,
            1011 => Close::Internal,
            4000 => Close::BlockClosed,
            // These two are in no document: seen with rex 1.1.0-preview.4.
            4006 => Close::Policy,
            4008 => Close::ResourceExhausted,
            other => Close::Failed(other),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Got {
    /// Never empty.
    Chunk(Vec<u8>),
    /// The other side sends no more. Whether all went well, the close says.
    End,
    Closed(Close),
}

/// Both directions at once, on one thread: on a non-blocking stream nothing
/// here waits, and `get_ref` has the descriptor to poll. Dropped before its
/// close, a stream is aborted.
pub struct Bytes<S: Transport> {
    ws: WebSocket<S>,
    /// Something of ours is not written yet.
    held: bool,
    ended: bool,
    aborted: bool,
    /// The other side has ended its output.
    whole: bool,
    /// The other side takes no more. Why is still to be read.
    broken: bool,
    close: Option<Close>,
}

impl<S: Transport> Control<S> {
    /// Opens `data_ref` of a block on `stream`, a second connection to the
    /// same server. The session must be attached with `session.attach`.
    pub fn bytes<D: Transport>(
        &mut self,
        stream: D,
        session_id: &str,
        block_id: &str,
        data_ref: &str,
    ) -> Result<Bytes<D>, Error> {
        let (ticket, _) = self.call(
            "data.connect",
            json!({
                "session_id": session_id,
                "block_id": block_id,
                "data_ref_id": data_ref,
                "subprotocol": SUBPROTOCOL,
            }),
        )?;
        Bytes::open(stream, ticket["ticket"].as_str().unwrap_or_default())
    }
}

impl<S: Transport> Bytes<S> {
    /// With a ticket from a block's own method, such as `download_begin`. For
    /// a blocking stream, which may be made non-blocking afterwards.
    pub fn open(stream: S, ticket: &str) -> Result<Self, Error> {
        let hello = proto::data_hello(ticket)
            .ok_or_else(|| Error::Protocol("no usable ticket for a data stream".into()))?;
        let (ws, _) = data_handshake(stream, SUBPROTOCOL, &hello)?;
        Ok(Bytes {
            ws,
            held: false,
            ended: false,
            aborted: false,
            whole: false,
            broken: false,
            close: None,
        })
    }

    pub fn get_ref(&self) -> &S {
        self.ws.get_ref()
    }

    /// What came next; `None` when a non-blocking stream has nothing whole.
    /// An `Err` is a stream that broke, which is no success either.
    pub fn recv(&mut self) -> Result<Option<Got>, Error> {
        if let Some(close) = self.close {
            return Ok(Some(Got::Closed(close)));
        }
        loop {
            let Some(message) = would_block(self.ws.read())? else {
                return Ok(None);
            };
            match message {
                // An empty message ends a side's output, either way (seen
                // with rex 1.1.0-preview.4).
                Message::Binary(chunk) if chunk.is_empty() => {
                    self.whole = true;
                    return Ok(Some(Got::End));
                }
                Message::Binary(chunk) => return Ok(Some(Got::Chunk(chunk.into()))),
                Message::Close(frame) => {
                    let status = match closed(frame) {
                        Error::Closed(status, _) => status,
                        _ => 1005,
                    };
                    let close = match Close::of(status) {
                        // The answer to an abort is 1000 too.
                        Close::Ok if self.aborted || !self.whole => Close::Aborted,
                        close => close,
                    };
                    self.close = Some(close);
                    // The answer to the close, or the server waits for it.
                    let _ = self.ws.flush();
                    return Ok(Some(Got::Closed(close)));
                }
                _ => {}
            }
        }
    }

    /// Sends one chunk, of at most [`CHUNK`]. `false` while some of it is
    /// held: [`Self::flush`] it, as the stream turns writable, before the
    /// next. A stream the other side has ended takes everything and sends
    /// nothing, and [`Self::recv`] says how it ended.
    pub fn send(&mut self, chunk: &[u8]) -> Result<bool, Error> {
        if chunk.is_empty() {
            return self.flush();
        }
        if chunk.len() > CHUNK {
            return Err(Error::Protocol(format!("a chunk over {CHUNK} bytes")));
        }
        if self.ended {
            return Err(Error::Protocol("a chunk after the end".into()));
        }
        self.put(Message::binary(chunk.to_vec()))
    }

    /// Ends this side's output: what was sent is all of it. While a chunk is
    /// held this is refused, as [`Self::send`] is.
    pub fn end(&mut self) -> Result<bool, Error> {
        if self.ended {
            return self.flush();
        }
        let sent = self.put(Message::binary(Vec::new()))?;
        self.ended = true;
        Ok(sent)
    }

    /// Gives the stream up: what was sent of it is not to be kept. The close
    /// that [`Self::recv`] then has is never [`Close::Ok`].
    pub fn abort(&mut self) -> Result<bool, Error> {
        self.ended = true;
        if self.close.is_some() || std::mem::replace(&mut self.aborted, true) {
            return self.flush();
        }
        // Any other status, or none, and the server waits a minute for the
        // stream to be resumed.
        let normal = CloseFrame {
            code: CloseCode::Normal,
            reason: "".into(),
        };
        let sent = self.ws.close(Some(normal));
        self.sent(sent)
    }

    /// Writes what is held. `false` while some still is.
    pub fn flush(&mut self) -> Result<bool, Error> {
        if !self.held {
            return Ok(true);
        }
        let sent = self.ws.flush();
        self.sent(sent)
    }

    fn put(&mut self, message: Message) -> Result<bool, Error> {
        if self.close.is_some() || self.broken {
            return Ok(true);
        }
        if !self.flush()? {
            return Err(Error::Protocol("the last chunk is still held".into()));
        }
        let sent = self.ws.send(message);
        self.sent(sent)
    }

    fn sent(&mut self, sent: tungstenite::Result<()>) -> Result<bool, Error> {
        use std::io::ErrorKind::{BrokenPipe, ConnectionReset};
        self.held = match would_block(sent) {
            Ok(done) => done.is_none(),
            Err(Error::Io(e)) if matches!(e.kind(), BrokenPipe | ConnectionReset) => {
                self.broken = true;
                false
            }
            Err(e) => return Err(e),
        };
        Ok(!self.held)
    }
}

impl<S: Transport> Drop for Bytes<S> {
    fn drop(&mut self) {
        if self.close.is_none() && !self.broken {
            let _ = self.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake;
    use std::os::unix::net::UnixStream;
    use std::thread::JoinHandle;

    const TICKET: &str = "AAECAwQFBgcICQoLDA0ODw";

    type Server = WebSocket<UnixStream>;

    fn open<T: Send + 'static>(
        server: impl FnOnce(Server) -> T + Send + 'static,
    ) -> (Bytes<UnixStream>, JoinHandle<T>) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let server = std::thread::spawn(move || {
            let (ws, hello) = fake::data(theirs, SUBPROTOCOL);
            assert_eq!(hello[..3], [0x01, 0x00, 0x01]);
            server(ws)
        });
        (Bytes::open(ours, TICKET).unwrap(), server)
    }

    fn close(ws: &mut Server, status: u16) {
        let frame = CloseFrame {
            code: status.into(),
            reason: "".into(),
        };
        ws.close(Some(frame)).unwrap();
        while ws.read().is_ok() {}
    }

    fn end(ws: &mut Server) {
        ws.send(Message::binary(Vec::new())).unwrap();
    }

    fn next(bytes: &mut Bytes<UnixStream>) -> Got {
        bytes.recv().unwrap().unwrap()
    }

    #[test]
    fn a_blocks_ref_is_opened_with_a_ticket_for_bytes() {
        let (mut control, _stream) = fake::connect_to(|msg| {
            assert_eq!(msg["method"], "data.connect");
            assert_eq!(msg["payload"]["data_ref_id"], "drop:1");
            assert_eq!(msg["payload"]["subprotocol"], SUBPROTOCOL);
            json!({"payload": {"ticket": TICKET}})
        });
        let (ours, theirs) = UnixStream::pair().unwrap();
        let server =
            std::thread::spawn(move || close(&mut fake::data(theirs, SUBPROTOCOL).0, 1008));
        let mut bytes = control
            .bytes(ours, "session:s", "block:b", "drop:1")
            .unwrap();
        assert_eq!(next(&mut bytes), Got::Closed(Close::RefNotFound));
        server.join().unwrap();
        let (ours, _theirs) = UnixStream::pair().unwrap();
        assert!(matches!(Bytes::open(ours, ""), Err(Error::Protocol(_))));
    }

    #[test]
    fn chunks_then_the_end_then_the_close_are_told_apart() {
        let (mut bytes, server) = open(|mut ws| {
            ws.send(Message::binary(b"one".to_vec())).unwrap();
            end(&mut ws);
            close(&mut ws, 1000);
        });
        assert_eq!(next(&mut bytes), Got::Chunk(b"one".to_vec()));
        assert_eq!(next(&mut bytes), Got::End);
        assert_eq!(next(&mut bytes), Got::Closed(Close::Ok));
        assert_eq!(next(&mut bytes), Got::Closed(Close::Ok));
        server.join().unwrap();
    }

    #[test]
    fn an_ok_close_before_the_end_is_not_ok() {
        let (mut bytes, server) = open(|mut ws| {
            ws.send(Message::binary(b"half".to_vec())).unwrap();
            close(&mut ws, 1000);
        });
        assert_eq!(next(&mut bytes), Got::Chunk(b"half".to_vec()));
        assert_eq!(next(&mut bytes), Got::Closed(Close::Aborted));
        server.join().unwrap();
    }

    #[test]
    fn a_connection_that_drops_after_the_end_is_an_error_and_not_a_close() {
        let (mut bytes, server) = open(|mut ws| end(&mut ws));
        server.join().unwrap();
        assert_eq!(next(&mut bytes), Got::End);
        assert!(matches!(bytes.recv(), Err(Error::Io(_))));
    }

    #[test]
    fn every_status_but_the_known_ones_is_a_failure() {
        let known = [
            (1000, Close::Ok),
            (1001, Close::Aborted),
            (1008, Close::RefNotFound),
            (1011, Close::Internal),
            (4000, Close::BlockClosed),
            (4006, Close::Policy),
            (4008, Close::ResourceExhausted),
            (1013, Close::Failed(1013)),
            (4999, Close::Failed(4999)),
        ];
        for (status, close) in known {
            assert_eq!(Close::of(status), close);
        }
        let (mut bytes, server) = open(|mut ws| {
            end(&mut ws);
            ws.close(None).unwrap();
            while ws.read().is_ok() {}
        });
        assert_eq!(next(&mut bytes), Got::End);
        assert_eq!(next(&mut bytes), Got::Closed(Close::Failed(1005)));
        server.join().unwrap();
    }

    #[test]
    fn what_is_sent_arrives_in_order_and_an_empty_chunk_does_not_end_it() {
        let (mut bytes, server) = open(|mut ws| {
            let mut got = Vec::new();
            loop {
                let chunk = ws.read().unwrap().into_data();
                got.push(chunk.len());
                if chunk.is_empty() {
                    end(&mut ws);
                    close(&mut ws, 1000);
                    return got;
                }
            }
        });
        for chunk in [&b"abc"[..], b"", &[7; CHUNK]] {
            assert!(bytes.send(chunk).unwrap());
        }
        assert!(bytes.send(&[7; CHUNK + 1]).is_err());
        assert!(bytes.end().unwrap() && bytes.end().unwrap());
        assert!(bytes.send(b"late").is_err());
        assert_eq!(next(&mut bytes), Got::End);
        assert_eq!(next(&mut bytes), Got::Closed(Close::Ok));
        assert_eq!(server.join().unwrap(), [3, CHUNK, 0]);
    }

    #[test]
    fn a_full_stream_holds_one_chunk_and_can_still_be_read() {
        let (go, gone) = std::sync::mpsc::channel::<()>();
        let (mut bytes, server) = open(move |mut ws| {
            ws.send(Message::binary(b"meanwhile".to_vec())).unwrap();
            gone.recv().unwrap();
            let mut total = 0;
            loop {
                let chunk = ws.read().unwrap().into_data();
                if chunk.is_empty() {
                    return total;
                }
                total += chunk.len();
            }
        });
        bytes.get_ref().set_nonblocking(true).unwrap();
        let mut sent = CHUNK;
        while bytes.send(&[1; CHUNK]).unwrap() {
            sent += CHUNK;
        }
        assert!(matches!(bytes.send(&[2; 1]), Err(Error::Protocol(_))));
        assert!(matches!(bytes.end(), Err(Error::Protocol(_))));
        assert!(!bytes.flush().unwrap());
        while bytes.recv().unwrap() != Some(Got::Chunk(b"meanwhile".to_vec())) {}
        assert_eq!(bytes.recv().unwrap(), None);
        go.send(()).unwrap();
        while !bytes.flush().unwrap() {}
        while !bytes.end().unwrap() {}
        assert_eq!(server.join().unwrap(), sent);
    }

    #[test]
    fn a_side_that_ends_while_it_is_written_to_says_why() {
        let (mut bytes, server) = open(|mut ws| {
            end(&mut ws);
            let frame = CloseFrame {
                code: 4006.into(),
                reason: "".into(),
            };
            ws.close(Some(frame)).unwrap();
        });
        server.join().unwrap();
        for _ in 0..3 {
            assert!(bytes.send(b"more").unwrap());
        }
        assert_eq!(next(&mut bytes), Got::End);
        assert_eq!(next(&mut bytes), Got::Closed(Close::Policy));
        assert!(bytes.send(b"more").unwrap());
    }

    #[test]
    fn an_abort_is_a_normal_close_without_an_end_and_is_never_ok() {
        let aborted = |mut ws: Server| {
            assert_eq!(ws.read().unwrap(), Message::binary(b"half".to_vec()));
            let Message::Close(Some(frame)) = ws.read().unwrap() else {
                panic!("not a close");
            };
            assert_eq!(u16::from(frame.code), 1000);
            let _ = ws.flush();
        };
        let (mut bytes, server) = open(aborted);
        bytes.send(b"half").unwrap();
        assert!(bytes.abort().unwrap());
        assert_eq!(next(&mut bytes), Got::Closed(Close::Aborted));
        server.join().unwrap();

        let (mut bytes, server) = open(aborted);
        bytes.send(b"half").unwrap();
        drop(bytes);
        server.join().unwrap();
    }
}
