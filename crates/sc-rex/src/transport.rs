//! How the bytes get to a server: its Unix socket on this machine, or TLS to
//! the name and port it has on a tailnet.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

/// A byte stream to a server, which knows the name to ask for.
pub trait Transport: Read + Write {
    /// For the `Host` header: the name, and the port unless it is 443. Over
    /// a Unix socket any name works.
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

/// The port an `https://` endpoint means when it names none.
const HTTPS: u16 = 443;

#[derive(Debug, PartialEq)]
enum Address<'a> {
    Unix(&'a str),
    Tls { name: String, port: u16 },
}

fn parse(endpoint: &str) -> io::Result<Address<'_>> {
    let remote = ["https://", "wss://"]
        .iter()
        .find_map(|scheme| endpoint.strip_prefix(scheme));
    let Some(authority) = remote else {
        return Ok(Address::Unix(
            endpoint.strip_prefix("unix://").unwrap_or(endpoint),
        ));
    };
    let authority = authority.trim_end_matches('/');
    let (name, port) = match authority.rsplit_once(':') {
        Some((name, port)) => (name, port.parse().ok().filter(|&p| p != 0)),
        None => (authority, Some(HTTPS)),
    };
    match port {
        Some(port) if !name.is_empty() && !name.contains(['/', ':', '@']) => Ok(Address::Tls {
            name: name.to_lowercase(),
            port,
        }),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("not a Rex endpoint: {endpoint}"),
        )),
    }
}

/// The name and port of an `https://` or `wss://` endpoint; `None` for a
/// Unix socket or what is no endpoint.
pub fn remote(endpoint: &str) -> Option<(String, u16)> {
    match parse(endpoint) {
        Ok(Address::Tls { name, port }) => Some((name, port)),
        _ => None,
    }
}

/// The endpoint of a server at `name` and `port`, spelled one way only, so
/// that it can key what is known of the server.
pub fn https(name: &str, port: u16) -> String {
    let name = name.trim_end_matches('.').to_lowercase();
    match port {
        HTTPS => format!("https://{name}"),
        port => format!("https://{name}:{port}"),
    }
}

/// Connects to `endpoint`: `https://host` or `https://host:port` (or
/// `wss://`) for a server on a tailnet, port 443 unless it says, else a Unix
/// socket's path, with or without `unix://`.
pub fn connect(endpoint: &str) -> io::Result<Link> {
    let (name, port) = match parse(endpoint)? {
        Address::Unix(path) => {
            let unix = UnixStream::connect(path)?;
            return Ok(Link {
                socket: Socket::Unix(unix.try_clone()?),
                stream: Box::new(unix),
                host: "localhost".to_owned(),
            });
        }
        Address::Tls { name, port } => (name, port),
    };
    let tcp = dial((name.as_str(), port).to_socket_addrs()?)?;
    tcp.set_nodelay(true)?;
    let host = match port {
        HTTPS => name.clone(),
        port => format!("{name}:{port}"),
    };
    let name =
        ServerName::try_from(name).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let tls = ClientConnection::new(tls_config(), name).map_err(io::Error::other)?;
    Ok(Link {
        socket: Socket::Tcp(tcp.try_clone()?),
        stream: Box::new(StreamOwned::new(tls, tcp)),
        host,
    })
}

/// A connection to the first of `addresses` that takes one.
fn dial(addresses: impl Iterator<Item = SocketAddr>) -> io::Result<TcpStream> {
    let mut failed = io::ErrorKind::NotFound.into();
    for address in addresses {
        match TcpStream::connect_timeout(&address, CONNECT) {
            Ok(tcp) => return Ok(tcp),
            Err(e) => failed = e,
        }
    }
    Err(failed)
}

/// The public web's roots: a tailnet server's certificate is an ordinary one
/// for its `ts.net` name. A name of one's own has its authority in the file
/// that `SSL_CERT_FILE` names, where `rex` looks too.
fn roots(own: Option<&Path>) -> RootCertStore {
    let mut roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let own = own.and_then(|file| CertificateDer::pem_file_iter(file).ok());
    roots.add_parsable_certificates(own.into_iter().flatten().flatten());
    roots
}

fn tls_config() -> Arc<ClientConfig> {
    static CONFIG: OnceLock<Arc<ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let own = std::env::var_os("SSL_CERT_FILE");
            let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
            let config = ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .expect("aws-lc-rs supports the default TLS versions")
                .with_root_certificates(roots(own.as_deref().map(Path::new)))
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

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;

    const AUTHORITY: &str = "\
-----BEGIN CERTIFICATE-----
MIIBejCCAR+gAwIBAgIUPABjrrhNLHUXYxtujr3q+IbxFkgwCgYIKoZIzj0EAwIw
ETEPMA0GA1UEAwwGYSB0ZXN0MCAXDTI2MTIyODAxNTcxMFoYDzIxMjYxMjA0MDE1
NzEwWjARMQ8wDQYDVQQDDAZhIHRlc3QwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNC
AAQfcfHTpsPXBzc7LCLo0Gx3KUvt5S3kdVrBlikdvD0S4L9Qm9TdaRDW4uYfUaav
UUZ5WeK3/+XDITymj3dQA3jdo1MwUTAdBgNVHQ4EFgQU/v1C1ZMeqRP+1tpfACFg
4jFCGoQwHwYDVR0jBBgwFoAU/v1C1ZMeqRP+1tpfACFg4jFCGoQwDwYDVR0TAQH/
BAUwAwEB/zAKBggqhkjOPQQDAgNJADBGAiEA4YxF8fT/Q9j9QYe+L9zsI80yHTox
leaVzS0bzPxjECQCIQDPwNFiGdTNFLRWanCqAWBzrpvQZKJYbFmGP6nLMIvAvg==
-----END CERTIFICATE-----
";

    #[test]
    fn an_authority_in_the_given_file_is_trusted_beside_the_public_web_s() {
        let dir = std::env::temp_dir().join(format!("sc-rex-roots-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let trusted = |name: &str, holds: &str| {
            let file = dir.join(name);
            std::fs::write(&file, holds).unwrap();
            roots(Some(&file)).len()
        };
        let public = roots(None).len();
        assert_eq!(trusted("own.pem", AUTHORITY), public + 1);
        assert_eq!(trusted("no.pem", "no certificate"), public);
        assert_eq!(roots(Some(&dir.join("none"))).len(), public);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_name_s_next_address_is_tried_when_the_first_refuses() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let there = listener.local_addr().unwrap();
        let refuses = SocketAddr::from(([127, 0, 0, 1], 1));
        let reached = dial([refuses, there].into_iter()).unwrap();
        assert_eq!(reached.peer_addr().unwrap(), there);
        let refused = dial([refuses].into_iter()).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::ConnectionRefused);
        let nowhere = dial(std::iter::empty()).unwrap_err();
        assert_eq!(nowhere.kind(), io::ErrorKind::NotFound);
    }

    fn tls(name: &str, port: u16) -> Address<'static> {
        Address::Tls {
            name: name.to_owned(),
            port,
        }
    }

    #[test]
    fn an_endpoint_names_a_port_or_means_443() {
        assert_eq!(
            parse("https://rex.x.ts.net").unwrap(),
            tls("rex.x.ts.net", 443)
        );
        assert_eq!(
            parse("https://Fox.x.ts.net:7297/").unwrap(),
            tls("fox.x.ts.net", 7297)
        );
        assert_eq!(
            parse("wss://fox.x.ts.net:7297").unwrap(),
            tls("fox.x.ts.net", 7297)
        );
        assert_eq!(parse("https://fox:443//").unwrap(), tls("fox", 443));
    }

    #[test]
    fn anything_else_is_a_socket_path() {
        assert_eq!(
            parse("/run/user/1000/rex/server.sock").unwrap(),
            Address::Unix("/run/user/1000/rex/server.sock")
        );
        assert_eq!(
            parse("unix:///run/rex.sock").unwrap(),
            Address::Unix("/run/rex.sock")
        );
    }

    #[test]
    fn a_broken_endpoint_is_refused_before_dialling() {
        for bad in [
            "https://",
            "https://:7297",
            "https://fox:0",
            "https://fox:http",
            "https://fox:99999",
            "https://fox/api",
            "https://me@fox",
            "https://fox:1:2",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
            assert_eq!(remote(bad), None);
        }
    }

    #[test]
    fn an_endpoint_is_spelled_one_way() {
        assert_eq!(https("Fox.x.ts.net.", 7297), "https://fox.x.ts.net:7297");
        assert_eq!(https("rex.x.ts.net", 443), "https://rex.x.ts.net");
        let (name, port) = remote("wss://FOX.x.ts.net:7297/").unwrap();
        assert_eq!(https(&name, port), "https://fox.x.ts.net:7297");
        assert_eq!(remote("/run/rex.sock"), None);
    }
}
