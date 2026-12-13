//! Just enough of a Rex client: a server's control connection, its calls
//! and its events. From the protocol document every server serves at
//! `/llms.txt`.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, StreamOwned};
use serde_json::{json, Value};
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::{Message, WebSocket};

const PROTOCOL: &str = "rex.control.v1";
/// The revision this was written against. An older server translates.
const API_REVISION: u32 = 31;
const CONNECT: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// Nothing came for as long as the read waits.
    Quiet,
    /// A call the server answered with an error, by its code.
    Rpc(String),
    Protocol(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Quiet => f.write_str("no word from the server"),
            Error::Rpc(code) => write!(f, "refused: {code}"),
            Error::Protocol(what) => f.write_str(what),
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<tungstenite::Error> for Error {
    fn from(e: tungstenite::Error) -> Self {
        match e {
            tungstenite::Error::Io(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Error::Quiet
            }
            tungstenite::Error::Io(e) => Error::Io(e),
            e => Error::Protocol(e.to_string()),
        }
    }
}

pub enum Stream {
    Unix(UnixStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Unix(s) => s.read(buf),
            Stream::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Unix(s) => s.write(buf),
            Stream::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Unix(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

/// Ends a connection from another thread: a read waiting on it fails.
pub enum Hangup {
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl Hangup {
    pub fn hang_up(&self) {
        let _ = match self {
            Hangup::Unix(s) => s.shutdown(Shutdown::Both),
            Hangup::Tcp(s) => s.shutdown(Shutdown::Both),
        };
    }
}

/// `https://name[:port]` or `wss://…` for a server on a tailnet, else a
/// Unix socket's path, with or without `unix://`.
fn connect(endpoint: &str, wait: Duration) -> io::Result<(Stream, String, Hangup)> {
    let remote = ["https://", "wss://"]
        .iter()
        .find_map(|scheme| endpoint.strip_prefix(scheme));
    let Some(authority) = remote else {
        let unix = UnixStream::connect(endpoint.strip_prefix("unix://").unwrap_or(endpoint))?;
        unix.set_read_timeout(Some(wait))?;
        let hangup = Hangup::Unix(unix.try_clone()?);
        return Ok((Stream::Unix(unix), "localhost".into(), hangup));
    };
    let authority = authority.trim_end_matches('/');
    let (name, port) = match authority.rsplit_once(':') {
        Some((name, port)) => (name, port.parse().unwrap_or(443)),
        None => (authority, 443),
    };
    let addr = (name, port)
        .to_socket_addrs()?
        .next()
        .ok_or(io::ErrorKind::NotFound)?;
    let tcp = TcpStream::connect_timeout(&addr, CONNECT)?;
    tcp.set_nodelay(true)?;
    tcp.set_read_timeout(Some(wait))?;
    let host = if port == 443 {
        name.to_string()
    } else {
        format!("{name}:{port}")
    };
    let server = ServerName::try_from(name.to_string())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let tls = ClientConnection::new(tls(), server).map_err(io::Error::other)?;
    let hangup = Hangup::Tcp(tcp.try_clone()?);
    Ok((
        Stream::Tls(Box::new(StreamOwned::new(tls, tcp))),
        host,
        hangup,
    ))
}

/// The public web's roots: a tailnet server's certificate is an ordinary
/// one for its `ts.net` name.
fn tls() -> Arc<ClientConfig> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots =
                rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
            let config = ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .expect("aws-lc-rs supports the default TLS versions")
                .with_root_certificates(roots)
                .with_no_client_auth();
            Arc::new(config)
        })
        .clone()
}

/// A server's control connection: calls out, events in.
pub struct Control {
    ws: WebSocket<Stream>,
    next: u64,
    /// Events that came while a call waited for its answer.
    events: VecDeque<(u64, Value)>,
}

impl Control {
    /// Connects and says hello. A read waits `wait` before it fails with
    /// [`Error::Quiet`].
    pub fn open(endpoint: &str, wait: Duration) -> Result<(Control, Hangup), Error> {
        let (stream, host, hangup) = connect(endpoint, wait)?;
        let mut request = format!("ws://{host}/api/control").into_client_request()?;
        let headers = request.headers_mut();
        headers.insert("Sec-WebSocket-Protocol", HeaderValue::from_static(PROTOCOL));
        let (mut ws, _) = tungstenite::client::client(request, stream).map_err(|e| match e {
            tungstenite::HandshakeError::Failure(e) => Error::from(e),
            tungstenite::HandshakeError::Interrupted(_) => Error::Quiet,
        })?;
        let hello = json!({
            "type": "hello",
            "api_revision": API_REVISION,
            "client": {
                "kind": "app",
                "platform": "linux",
                "name": "sc-controls-agents",
                "version": env!("CARGO_PKG_VERSION"),
            },
        });
        ws.send(Message::text(hello.to_string()))?;
        let mut control = Control {
            ws,
            next: 0,
            events: VecDeque::new(),
        };
        let welcome = control.read()?;
        if welcome["type"] != "welcome" {
            return Err(Error::Protocol("no welcome from the server".into()));
        }
        Ok((control, hangup))
    }

    fn read(&mut self) -> Result<Value, Error> {
        loop {
            match self.ws.read()? {
                Message::Text(text) => {
                    return serde_json::from_str(&text).map_err(|e| Error::Protocol(e.to_string()))
                }
                Message::Close(_) => return Err(Error::Protocol("closed by the server".into())),
                _ => {}
            }
        }
    }

    /// Calls `method` and waits for its answer and its `seq`: the events up
    /// to it are already in the answer. Events that come meanwhile are kept
    /// for [`Control::event`].
    pub fn call(&mut self, method: &str, payload: Value) -> Result<(Value, u64), Error> {
        self.next += 1;
        let id = self.next.to_string();
        let request = json!({"type": "request", "id": id, "method": method, "payload": payload});
        self.ws.send(Message::text(request.to_string()))?;
        loop {
            let mut msg = match self.read() {
                // A call is answered, however long the wait.
                Err(Error::Quiet) => continue,
                other => other?,
            };
            let seq = msg["seq"].as_u64().unwrap_or(0);
            match msg["type"].as_str() {
                Some("response") if msg["id"] == id.as_str() => {
                    return match msg["error"].take() {
                        Value::Null => Ok((msg["payload"].take(), seq)),
                        e => Err(Error::Rpc(e["code"].as_str().unwrap_or("error").into())),
                    };
                }
                Some("event") => self.events.push_back((seq, msg["payload"].take())),
                _ => {}
            }
        }
    }

    /// A block's own method: `com.superlogical.terminal.title` and such.
    pub fn block(
        &mut self,
        session: &str,
        block: &str,
        method: &str,
    ) -> Result<(Value, u64), Error> {
        let payload = json!({"session_id": session, "block_id": block, "args": {}});
        self.call(method, payload)
    }

    /// The next event, and its `seq`: `{type, payload}`. Waits as long as a
    /// read does.
    pub fn event(&mut self) -> Result<(u64, Value), Error> {
        if let Some(event) = self.events.pop_front() {
            return Ok(event);
        }
        loop {
            let mut msg = self.read()?;
            if msg["type"] == "event" {
                let seq = msg["seq"].as_u64().unwrap_or(0);
                return Ok((seq, msg["payload"].take()));
            }
        }
    }

    /// Asks for a pong. A server that has gone away doesn't close a
    /// connection; it only stops answering.
    pub fn ping(&mut self) -> Result<(), Error> {
        self.ws.send(Message::Ping(Vec::new().into()))?;
        Ok(())
    }
}
