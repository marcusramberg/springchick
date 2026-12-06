//! The two connections, blocking, over any byte stream the caller opens.

use std::collections::VecDeque;
use std::fmt;
use std::io::{Read, Write};

use serde_json::{json, Value};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::protocol::CloseFrame;
use tungstenite::{Message, WebSocket};

use crate::proto::{self, DataWelcome, Incoming, RpcError};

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
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Io(e) => e.fmt(f),
            Error::Protocol(what) => write!(f, "rex protocol: {what}"),
            Error::Rpc(e) => write!(f, "{}: {}", e.code, e.message),
            Error::Rejected(reason) => write!(f, "data handshake rejected ({reason:#04x})"),
            Error::Closed(status, reason) => write!(f, "closed by server ({status} {reason})"),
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

// shortcut: the Host header is always localhost, which a Unix socket accepts;
// take the host from the caller when a TCP or TLS transport is added.
fn websocket<S: Read + Write>(
    stream: S,
    path: &str,
    subprotocol: &'static str,
) -> Result<WebSocket<S>, Error> {
    let mut request = format!("ws://localhost{path}").into_client_request()?;
    request.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_static(subprotocol),
    );
    let (ws, _) =
        tungstenite::client::client(request, stream).map_err(|e| Error::Protocol(e.to_string()))?;
    Ok(ws)
}

/// The control connection: method calls out, events in.
pub struct Control<S> {
    ws: WebSocket<S>,
    next_id: u64,
    events: VecDeque<(u64, Value)>,
    /// The server's welcome: `client.id`, `client.reconnect_token`,
    /// `api_revision`, `limits`, `features`.
    pub welcome: Value,
}

impl<S: Read + Write> Control<S> {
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
            match self.ws.read()? {
                Message::Text(text) => {
                    return proto::parse(&text).map_err(|e| Error::Protocol(e.to_string()))
                }
                Message::Close(frame) => return Err(closed(frame)),
                _ => {}
            }
        }
    }

    /// Call a method and wait for its answer, with the response's `seq`.
    /// Events that arrive meanwhile are kept for [`Self::next_event`].
    ///
    /// A block method takes `session_id`, `block_id` and its own arguments
    /// under `args`.
    pub fn call(&mut self, method: &str, payload: Value) -> Result<(Value, u64), Error> {
        self.next_id += 1;
        let id = self.next_id.to_string();
        let request = proto::request(&id, method, payload);
        // An oversized request makes the server close the whole connection.
        let limit = self.welcome["limits"]["max_message_bytes"].as_u64();
        if request.len() as u64 > limit.unwrap_or(65536) {
            return Err(Error::Protocol(format!("{method} request too large")));
        }
        self.ws.send(Message::text(request))?;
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

    /// The next event and its `seq`, waiting for one if none is queued.
    pub fn next_event(&mut self) -> Result<(u64, Value), Error> {
        loop {
            if let Some(event) = self.events.pop_front() {
                return Ok(event);
            }
            if let Incoming::Event { seq, payload } = self.read()? {
                self.events.push_back((seq, payload));
            }
        }
    }

    /// Open a terminal block's output on `stream`, a second connection to the
    /// same server. The session must be attached with `session.attach`.
    pub fn terminal<D: Read + Write>(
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

fn data_handshake<S: Read + Write>(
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

impl<S: Read + Write> Data<S> {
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
