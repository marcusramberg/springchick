//! The two connections, over any byte stream the caller opens.
//!
//! Nothing here spawns or polls: drive [`Control`] from an event loop and
//! sit a thread in [`Data::recv`], as `examples/evloop.rs` does.

use std::collections::VecDeque;
use std::fmt;
use std::time::Instant;

use serde_json::{json, Value};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::protocol::CloseFrame;
use tungstenite::{Message, WebSocket};

use crate::proto::{self, DataWelcome, Incoming, RpcError};
use crate::transport::Transport;
use crate::view;

#[derive(Debug)]
pub enum Error {
    /// The stream failed, or a read timeout the caller set ran out.
    Io(std::io::Error),
    /// The other side, or a caller's argument, broke the protocol.
    Protocol(String),
    /// The call reached the server and failed there.
    Rpc(RpcError),
    /// A data handshake was refused, with the REJECT reason.
    Rejected(u8),
    /// The server closed the connection, with the WebSocket status and reason.
    Closed(u16, String),
    /// The server does not let this caller in, and says why.
    Refused(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Io(e) => e.fmt(f),
            Error::Protocol(what) => write!(f, "rex protocol: {what}"),
            Error::Rpc(e) => write!(f, "{}: {}", e.code, e.message),
            Error::Rejected(reason) => write!(f, "data handshake rejected ({reason:#04x})"),
            Error::Closed(status, reason) => write!(f, "closed by server ({status} {reason})"),
            Error::Refused(why) => write!(f, "refused by server: {why}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<tungstenite::Error> for Error {
    fn from(e: tungstenite::Error) -> Self {
        match e {
            tungstenite::Error::Io(e) => Error::Io(e),
            e => Error::Protocol(e.to_string()),
        }
    }
}

fn closed(frame: Option<CloseFrame>) -> Error {
    match frame {
        Some(f) => Error::Closed(f.code.into(), f.reason.to_string()),
        None => Error::Closed(1005, String::new()),
    }
}

/// `None` when a non-blocking stream had nothing to give or no room to take.
fn would_block<T, E: Into<Error>>(result: Result<T, E>) -> Result<Option<T>, Error> {
    match result.map_err(Into::into) {
        Ok(value) => Ok(Some(value)),
        Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
        Err(e) => Err(e),
    }
}

fn websocket<S: Transport>(
    stream: S,
    path: &str,
    subprotocol: &'static str,
) -> Result<WebSocket<S>, Error> {
    let mut request = format!("ws://{}{path}", stream.host()).into_client_request()?;
    request.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_static(subprotocol),
    );
    let (ws, _) = tungstenite::client::client(request, stream).map_err(|e| match e {
        tungstenite::HandshakeError::Failure(tungstenite::Error::Http(response)) => {
            refused(response.status().as_u16(), response.body().as_deref())
                .unwrap_or_else(|| Error::Protocol(format!("HTTP {}", response.status())))
        }
        tungstenite::HandshakeError::Interrupted(_) => Error::Io(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "no answer to the handshake in time",
        )),
        tungstenite::HandshakeError::Failure(e) => e.into(),
    })?;
    Ok(ws)
}

/// A server that doesn't let a caller in answers 403 and `{"error": ...}`.
fn refused(status: u16, body: Option<&[u8]>) -> Option<Error> {
    let body: Value = serde_json::from_slice(body?).ok()?;
    let why = body["error"].as_str()?;
    (status == 403).then(|| Error::Refused(why.to_owned()))
}

/// The control connection: method calls out, events in.
pub struct Control<S> {
    ws: WebSocket<S>,
    next_id: u64,
    events: VecDeque<(u64, Value)>,
    heard: Instant,
    /// The server's welcome: `client.id`, `client.reconnect_token`,
    /// `api_revision`, `limits`, `features`.
    pub welcome: Value,
}

impl<S: Transport> Control<S> {
    /// `reconnect_token` continues the client of an earlier connection that
    /// dropped; `welcome["client"]["resumed"]` says whether the server agreed.
    pub fn open(stream: S, name: &str, reconnect_token: Option<&str>) -> Result<Self, Error> {
        let mut ws = websocket(stream, "/api/control", proto::CONTROL)?;
        let hello = proto::hello(name, env!("CARGO_PKG_VERSION"), reconnect_token);
        ws.send(Message::text(hello))?;
        let mut control = Control {
            ws,
            next_id: 0,
            events: VecDeque::new(),
            heard: Instant::now(),
            welcome: Value::Null,
        };
        match control.read()? {
            Incoming::Welcome(w) if w["protocol"] == proto::CONTROL => control.welcome = w,
            other => {
                return Err(Error::Protocol(format!(
                    "expected a welcome, got {other:?}"
                )))
            }
        }
        Ok(control)
    }

    fn read(&mut self) -> Result<Incoming, Error> {
        loop {
            let msg = self.ws.read()?;
            self.heard = Instant::now();
            match msg {
                Message::Text(text) => {
                    return proto::parse(&text).map_err(|e| Error::Protocol(e.to_string()))
                }
                Message::Close(frame) => return Err(closed(frame)),
                _ => {}
            }
        }
    }

    /// Asks the server for a pong, which [`Self::heard`] will show. A server
    /// that is gone doesn't close a connection; it only stops answering.
    pub fn ping(&mut self) -> Result<(), Error> {
        would_block(self.ws.send(Message::Ping(Vec::new().into())))?;
        Ok(())
    }

    /// When anything last came from the server, pongs included.
    pub fn heard(&self) -> Instant {
        self.heard
    }

    /// Send a call without waiting. Its answer comes out of [`Self::poll`]
    /// as the `Response` with the returned id.
    ///
    /// A block method's payload is [`proto::block`].
    pub fn send(&mut self, method: &str, payload: Value) -> Result<String, Error> {
        self.next_id += 1;
        let id = self.next_id.to_string();
        let request = proto::request(&id, method, payload);
        // An oversized request makes the server close the whole connection.
        let limit = self.welcome["limits"]["max_message_bytes"].as_u64();
        if request.len() as u64 > limit.unwrap_or(65536) {
            return Err(Error::Protocol(format!("{method} request too large")));
        }
        // A full non-blocking socket leaves the request buffered; `flush`
        // and `poll` finish writing it.
        would_block(self.ws.send(Message::text(request)))?;
        Ok(id)
    }

    /// Write what a full socket made [`Self::send`] hold back. `false` while
    /// some is still held.
    // shortcut: held bytes only move on the next poll or flush, upgrade to
    // watching for writability if large pastes stall.
    pub fn flush(&mut self) -> Result<bool, Error> {
        Ok(would_block(self.ws.flush())?.is_some())
    }

    /// The next `Response` or `Event`. On a non-blocking stream, `None` once
    /// nothing whole is left to read: call it until then each time the
    /// stream turns readable. On a blocking stream it waits.
    pub fn poll(&mut self) -> Result<Option<Incoming>, Error> {
        if let Some((seq, payload)) = self.events.pop_front() {
            return Ok(Some(Incoming::Event { seq, payload }));
        }
        self.flush()?;
        loop {
            match would_block(self.read())? {
                Some(msg @ (Incoming::Response { .. } | Incoming::Event { .. })) => {
                    return Ok(Some(msg))
                }
                Some(_) => {}
                None => return Ok(None),
            }
        }
    }

    /// [`Self::send`], then wait for the answer and its `seq`. For blocking
    /// streams only. Events that arrive meanwhile are kept for
    /// [`Self::poll`].
    pub fn call(&mut self, method: &str, payload: Value) -> Result<(Value, u64), Error> {
        let id = self.send(method, payload)?;
        loop {
            match self.read()? {
                Incoming::Response {
                    id: answered,
                    seq,
                    result,
                } if answered == id => return result.map(|v| (v, seq)).map_err(Error::Rpc),
                Incoming::Event { seq, payload } => self.events.push_back((seq, payload)),
                _ => {}
            }
        }
    }

    /// The first of `sessions` whose view has the terminal `block`. A session
    /// the server won't show is passed over.
    pub fn holder<I>(&mut self, sessions: I, block: &str) -> Result<Option<String>, Error>
    where
        I: IntoIterator,
        I::Item: AsRef<str>,
    {
        for id in sessions {
            let id = id.as_ref();
            match self.call("session.view", json!({"session_id": id})) {
                Ok((view, _)) if view::terminals(&view).iter().any(|b| b.id == block) => {
                    return Ok(Some(id.to_owned()));
                }
                Ok(_) | Err(Error::Rpc(_)) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }

    /// Drops the events [`Self::call`] kept, for a caller that only calls.
    pub fn forget_events(&mut self) {
        self.events.clear();
    }

    /// The stream this runs over, to change its mode or timeouts.
    pub fn get_ref(&self) -> &S {
        self.ws.get_ref()
    }

    /// Leave now. A connection that is only dropped is kept by the server
    /// as a client for a minute, in case it reconnects.
    pub fn close(mut self) {
        let _ = self.ws.close(None);
        let _ = self.ws.flush();
    }

    /// Open a terminal block's output on `stream`, a second connection to the
    /// same server. The session must be attached with `session.attach`.
    pub fn terminal<D: Transport>(
        &mut self,
        stream: D,
        session_id: &str,
        block_id: &str,
    ) -> Result<Data<D>, Error> {
        let (ticket, _) = self.call(
            "data.connect",
            json!({
                "session_id": session_id,
                "block_id": block_id,
                "data_ref_id": "terminal",
                "subprotocol": proto::TERMINAL,
            }),
        )?;
        let hello = proto::data_hello(ticket["ticket"].as_str().unwrap_or_default())
            .ok_or_else(|| Error::Protocol("data.connect returned no usable ticket".into()))?;
        let (ws, welcome) = data_handshake(stream, &hello)?;
        Ok(Data {
            ws: Some(ws),
            welcome,
            received: 0,
        })
    }
}

fn data_handshake<S: Transport>(
    stream: S,
    first: &[u8],
) -> Result<(WebSocket<S>, DataWelcome), Error> {
    let mut ws = websocket(stream, "/api/data", proto::TERMINAL)?;
    ws.send(Message::binary(first.to_vec()))?;
    loop {
        match ws.read()? {
            Message::Binary(answer) => {
                let welcome = proto::data_welcome(&answer).map_err(Error::Rejected)?;
                return Ok((ws, welcome));
            }
            Message::Close(frame) => return Err(closed(frame)),
            _ => {}
        }
    }
}

/// One block's output stream. Server to client only: type into a terminal
/// with `com.superlogical.terminal.write` on the control connection.
pub struct Data<S> {
    /// `None` between a failed resume and the next one.
    ws: Option<WebSocket<S>>,
    welcome: DataWelcome,
    received: u64,
}

impl<S: Transport> Data<S> {
    /// For [`crate::term::Splitter`]. A resume keeps it.
    pub fn nonce(&self) -> u64 {
        self.welcome.nonce
    }

    /// The next piece of the stream. `None` when the stream is over for good:
    /// it ended or its block closed. An `Err` leaves the stream waiting on
    /// the server for a [`Self::resume`].
    pub fn recv(&mut self) -> Result<Option<Vec<u8>>, Error> {
        let ws = self
            .ws
            .as_mut()
            .ok_or_else(|| Error::Io(std::io::ErrorKind::NotConnected.into()))?;
        loop {
            match ws.read()? {
                Message::Binary(bytes) => {
                    self.received += bytes.len() as u64;
                    return Ok(Some(bytes.into()));
                }
                Message::Close(frame) => {
                    return match closed(frame) {
                        Error::Closed(1000 | 4000, _) => Ok(None),
                        e => Err(e),
                    }
                }
                _ => {}
            }
        }
    }

    /// Continue the stream on a new connection after the old one dropped,
    /// from the first byte [`Self::recv`] hasn't returned. After
    /// `Err(Rejected)` the stream is gone: open a new one.
    pub fn resume(&mut self, stream: S) -> Result<(), Error> {
        // The server refuses a resume while the old connection is still up.
        self.ws = None;
        let resume = proto::data_resume(&self.welcome.token, self.received);
        let (ws, welcome) = data_handshake(stream, &resume)?;
        (self.ws, self.welcome) = (Some(ws), welcome);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;
    use tungstenite::handshake::server::{Request, Response};

    /// Welcomes, then sends an event and `answer`'s payload or error for every request.
    fn fake_server(stream: UnixStream, answer: fn(&Value) -> Value) {
        let mut ws = tungstenite::accept_hdr(stream, |_: &Request, mut response: Response| {
            response.headers_mut().insert(
                "Sec-WebSocket-Protocol",
                HeaderValue::from_static(proto::CONTROL),
            );
            Ok(response)
        })
        .unwrap();
        let mut seq = 0;
        while let Ok(msg) = ws.read() {
            let Message::Text(text) = msg else { continue };
            let msg: Value = serde_json::from_str(&text).unwrap();
            let replies = if msg["type"] == "hello" {
                vec![json!({
                    "type": "welcome",
                    "protocol": proto::CONTROL,
                    "limits": {"max_message_bytes": 65536},
                })]
            } else {
                seq += 1;
                let mut response = answer(&msg);
                response["type"] = "response".into();
                response["id"] = msg["id"].clone();
                response["seq"] = seq.into();
                vec![
                    json!({"type": "event", "seq": seq, "payload": {"type": "noise"}}),
                    response,
                ]
            };
            for reply in replies {
                ws.send(Message::text(reply.to_string())).unwrap();
            }
        }
    }

    fn connect_to(answer: fn(&Value) -> Value) -> (Control<UnixStream>, UnixStream) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        std::thread::spawn(move || fake_server(theirs, answer));
        let control = Control::open(ours.try_clone().unwrap(), "test", None).unwrap();
        (control, ours)
    }

    fn connect() -> (Control<UnixStream>, UnixStream) {
        connect_to(|msg| json!({"payload": {"echo": msg["method"]}}))
    }

    fn event(seq: u64) -> Incoming {
        Incoming::Event {
            seq,
            payload: json!({"type": "noise"}),
        }
    }

    #[test]
    fn answers_arrive_later_on_a_non_blocking_stream() {
        let (mut control, stream) = connect();
        stream.set_nonblocking(true).unwrap();
        assert_eq!(control.poll().unwrap(), None);

        let first = control.send("a.b", json!({})).unwrap();
        let second = control.send("c.d", json!({})).unwrap();
        assert_ne!(first, second);
        let mut got = Vec::new();
        while got.len() < 4 {
            match control.poll().unwrap() {
                Some(msg) => got.push(msg),
                None => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        let answer = |id: &str, method: &str| Incoming::Response {
            id: id.to_owned(),
            seq: if method == "a.b" { 1 } else { 2 },
            result: Ok(json!({"echo": method})),
        };
        assert_eq!(
            got,
            [
                event(1),
                answer(&first, "a.b"),
                event(2),
                answer(&second, "c.d")
            ]
        );
    }

    #[test]
    fn a_blocking_call_keeps_the_events_it_passed() {
        let (mut control, _stream) = connect();
        let (payload, seq) = control.call("a.b", json!({})).unwrap();
        assert_eq!((payload, seq), (json!({"echo": "a.b"}), 1));
        assert_eq!(control.poll().unwrap(), Some(event(1)));
    }

    #[test]
    fn the_holder_is_the_first_session_whose_view_has_the_block() {
        // Session `x` shows one terminal, `block:x`; `session:gone` is refused.
        let (mut control, _stream) = connect_to(|msg| {
            let id = msg["payload"]["session_id"].as_str().unwrap();
            if id == "session:gone" {
                return json!({"error": {"code": "session_not_found"}});
            }
            let block = json!({"block_id": id.replace("session", "block"),
                "creator_name": proto::terminal::CREATOR});
            json!({"payload": {"windows": [{"layers": [{"blocks": [block]}]}]}})
        });
        let sessions = ["session:a", "session:gone", "session:b"];
        let mut holder = |block| control.holder(sessions, block).unwrap();
        assert_eq!(holder("block:b").as_deref(), Some("session:b"));
        assert_eq!(holder("block:a").as_deref(), Some("session:a"));
        assert_eq!(holder("block:gone"), None);
    }

    #[test]
    fn a_403_with_rex_s_error_is_a_refusal() {
        let body = br#"{"error": "no account for alice@example.com"}"#;
        assert!(matches!(
            refused(403, Some(body)),
            Some(Error::Refused(why)) if why == "no account for alice@example.com"
        ));
        assert!(refused(404, Some(body)).is_none());
        assert!(refused(403, Some(b"Forbidden")).is_none());
        assert!(refused(403, None).is_none());
    }

    #[test]
    fn a_handshake_that_gets_no_answer_is_a_timeout() {
        let (ours, _theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let e = Control::open(ours, "test", None).err().unwrap();
        assert!(
            matches!(&e, Error::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock),
            "{e:?}"
        );
    }

    #[test]
    fn a_request_over_the_servers_limit_is_not_sent() {
        let (mut control, _stream) = connect();
        let big = json!({"data": "x".repeat(70_000)});
        assert!(matches!(control.send("a.b", big), Err(Error::Protocol(_))));
        assert!(control.call("a.b", json!({})).is_ok());
    }
}
