//! How the bytes get to a server: its Unix socket on this machine, or TLS to
//! the address it has on a tailnet.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

/// A byte stream to a server, which knows the name to ask for.
pub trait Transport: Read + Write {
    /// For the `Host` header. Over a Unix socket any name works.
    fn host(&self) -> &str {
        "localhost"
    }
}

impl Transport for UnixStream {}

const CONNECT: Duration = Duration::from_secs(5);

enum Socket {
    Unix(UnixStream),
    Tcp(TcpStream),
}

/// A connection made by [`connect`].
pub struct Link {
    stream: Box<dyn ReadWrite>,
    host: String,
    /// A second handle on the socket under `stream`.
    socket: Socket,
}

trait ReadWrite: Read + Write + Send {}
impl<T: Read + Write + Send> ReadWrite for T {}

/// Connects to `endpoint`: `https://host` or `wss://host` for a server on a
/// tailnet, else a Unix socket's path, with or without `unix://`.
pub fn connect(endpoint: &str) -> io::Result<Link> {
    let remote = ["https://", "wss://"]
        .iter()
        .find_map(|scheme| endpoint.strip_prefix(scheme));
    let Some(host) = remote else {
        let unix = UnixStream::connect(endpoint.strip_prefix("unix://").unwrap_or(endpoint))?;
        return Ok(Link {
            socket: Socket::Unix(unix.try_clone()?),
            stream: Box::new(unix),
            host: "localhost".to_owned(),
        });
    };
    let host = host.trim_end_matches('/');
    let addr = (host, 443)
        .to_socket_addrs()?
        .next()
        .ok_or(io::ErrorKind::NotFound)?;
    let tcp = TcpStream::connect_timeout(&addr, CONNECT)?;
    tcp.set_nodelay(true)?;
    let name = ServerName::try_from(host.to_owned())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let tls = ClientConnection::new(tls_config(), name).map_err(io::Error::other)?;
    Ok(Link {
        socket: Socket::Tcp(tcp.try_clone()?),
        stream: Box::new(StreamOwned::new(tls, tcp)),
        host: host.to_owned(),
    })
}

/// The public web's roots: a tailnet server's certificate is an ordinary one
/// for its `ts.net` name.
fn tls_config() -> Arc<ClientConfig> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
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

/// Ends a [`Link`] from outside the thread that reads it.
pub struct Hangup(Socket);

impl Hangup {
    /// A read waiting on the link fails now, and every one after.
    pub fn hang_up(&self) {
        let _ = match &self.0 {
            Socket::Unix(s) => s.shutdown(Shutdown::Both),
            Socket::Tcp(s) => s.shutdown(Shutdown::Both),
        };
    }
}

impl Link {
    pub fn hangup(&self) -> io::Result<Hangup> {
        Ok(Hangup(match &self.socket {
            Socket::Unix(s) => Socket::Unix(s.try_clone()?),
            Socket::Tcp(s) => Socket::Tcp(s.try_clone()?),
        }))
    }

    /// For both reading and writing; `None` waits forever.
    pub fn set_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match &self.socket {
            Socket::Unix(s) => s
                .set_read_timeout(timeout)
                .and(s.set_write_timeout(timeout)),
            Socket::Tcp(s) => s
                .set_read_timeout(timeout)
                .and(s.set_write_timeout(timeout)),
        }
    }

    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        match &self.socket {
            Socket::Unix(s) => s.set_nonblocking(nonblocking),
            Socket::Tcp(s) => s.set_nonblocking(nonblocking),
        }
    }

    /// The socket, to watch for readability. TLS may hold more than the
    /// socket shows, so read until nothing is left each time it is readable.
    pub fn fd(&self) -> io::Result<OwnedFd> {
        Ok(match &self.socket {
            Socket::Unix(s) => s.try_clone()?.into(),
            Socket::Tcp(s) => s.try_clone()?.into(),
        })
    }
}

impl Read for Link {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buf)
    }
}

impl Write for Link {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

impl Transport for Link {
    fn host(&self) -> &str {
        &self.host
    }
}
