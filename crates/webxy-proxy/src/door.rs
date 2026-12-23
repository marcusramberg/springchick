//! The proxy's own door: where it listens. It answers there with TLS under
//! a certificate of its own, which signs nothing and answers for no site,
//! and a connection says who it is and the token before anything else. A
//! window knows the certificate by its pin, from where it has the token,
//! and says the token to nothing else (`webxy-way`).
//!
//! hudsucker listens on TCP alone, so it is given a port on loopback that
//! only this door is believed on: each connection that greeted is carried
//! there, and the request's gate asks here who a connection is.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::time::timeout;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;
use webxy_way::server::{self, Identity};
use webxy_way::Pin;

use crate::lock;
use crate::store::{exclusive, write_private};

const CERT: &str = "tls.pem";
const KEY: &str = "tls.key";
/// The certificate's SHA-256, for a window on another machine to be given
/// with the token.
pub const PIN: &str = "pin";

/// How long a connection may take over the handshake, and over saying who
/// it is.
const GREETS: Duration = Duration::from_secs(10);

pub struct Door {
    pub config: Arc<ServerConfig>,
    pub pin: Pin,
}

fn public(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let new = path.with_extension("new");
    write_private(&new, bytes)?;
    fs::set_permissions(&new, fs::Permissions::from_mode(0o644))?;
    fs::rename(&new, path)
}

/// The door's certificate in `dir`, made there if it is not whole, as the
/// authority is (`ca.rs`): under a lock, and the certificate last. Its pin
/// is written beside it.
pub fn load_or_make(dir: &Path) -> io::Result<Door> {
    let (cert_path, key_path) = (dir.join(CERT), dir.join(KEY));
    let _one_at_a_time = exclusive(&dir.join("tls.lock"))?;
    if !cert_path.exists() || !key_path.exists() {
        let made = server::make().map_err(io::Error::other)?;
        match fs::remove_file(&cert_path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
        let new_key = dir.join("tls.key.new");
        write_private(&new_key, made.key_pem.as_bytes())?;
        fs::rename(&new_key, &key_path)?;
        public(&cert_path, made.cert_pem.as_bytes())?;
        fs::File::open(dir)?.sync_all()?;
    }
    let identity = Identity {
        cert_pem: fs::read_to_string(&cert_path)?,
        key_pem: fs::read_to_string(&key_path)?,
    };
    let config = server::config(&identity).map_err(io::Error::other)?;
    let pin = server::pin(&identity).map_err(io::Error::other)?;
    let (pin_path, text) = (dir.join(PIN), format!("{}\n", pin.hex()));
    if fs::read_to_string(&pin_path).ok().as_deref() != Some(text.as_str()) {
        public(&pin_path, text.as_bytes())?;
    }
    Ok(Door { config, pin })
}

/// Who greeted on each connection the door carries inward, by the address
/// that connection comes from.
#[derive(Clone, Default)]
pub struct Met(Arc<Mutex<HashMap<SocketAddr, String>>>);

impl Met {
    /// The window of the connection from `from`, if the door opened it.
    pub fn window(&self, from: SocketAddr) -> Option<String> {
        lock(&self.0).get(&from).cloned()
    }
}

/// A connection the door carries, for as long as it does.
struct Carried {
    met: Met,
    from: SocketAddr,
}

impl Drop for Carried {
    fn drop(&mut self) {
        lock(&self.met.0).remove(&self.from);
    }
}

/// What a connection is told that did not say the token.
fn refusal() -> Vec<u8> {
    let body = "not the token\n";
    format!(
        "HTTP/1.1 407 Proxy Authentication Required\r\n\
         Content-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// Answers on `listener` until `stop`, carrying each connection that says
/// the token to `inner`.
pub async fn answer(
    listener: TcpListener,
    inner: SocketAddr,
    door: Arc<ServerConfig>,
    token: String,
    met: Met,
    mut stop: watch::Receiver<bool>,
) {
    let acceptor = TlsAcceptor::from(door);
    let token: Arc<str> = token.into();
    loop {
        let tcp = tokio::select! {
            got = listener.accept() => match got {
                Ok((tcp, _)) => tcp,
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            },
            _ = stop.changed() => return,
        };
        let (acceptor, token, met) = (acceptor.clone(), Arc::clone(&token), met.clone());
        tokio::spawn(async move {
            let _ = tcp.set_nodelay(true);
            // What only looks whether something listens ends here, unsaid.
            let Ok(Ok(mut tls)) = timeout(GREETS, acceptor.accept(tcp)).await else {
                return;
            };
            let line = timeout(GREETS, server::greeting_of(&mut tls)).await;
            let window = line.ok().flatten();
            let window = window.and_then(|line| webxy_way::greeted(&line, &token));
            let Some(window) = window else {
                let _ = tls.write_all(&refusal()).await;
                let _ = tls.shutdown().await;
                return;
            };
            let Ok(mut inward) = TcpStream::connect(inner).await else {
                return;
            };
            let Ok(from) = inward.local_addr() else {
                return;
            };
            let _ = inward.set_nodelay(true);
            // Before a byte goes inward, and gone before the port is free.
            lock(&met.0).insert(from, window);
            let _carried = Carried { met, from };
            let _ = tokio::io::copy_bidirectional(&mut tls, &mut inward).await;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_door_is_made_once_and_its_pin_is_written_beside_it() {
        let dir = std::env::temp_dir().join(format!("webxy-proxy-door-{}", std::process::id()));
        crate::store::private_dir(&dir).unwrap();
        let first = load_or_make(&dir).unwrap();
        let second = load_or_make(&dir).unwrap();
        assert_eq!(first.pin, second.pin);
        let kept = fs::read_to_string(dir.join(PIN)).unwrap();
        assert_eq!(kept, format!("{}\n", first.pin.hex()));
        assert_eq!(Pin::parse(&kept), Some(first.pin));
        let mode = |name: &str| fs::metadata(dir.join(name)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(KEY), 0o600);
        assert_eq!(mode(PIN), 0o644);

        // A pin that is not the certificate's is put right.
        fs::write(dir.join(PIN), "0".repeat(64)).unwrap();
        assert_eq!(load_or_make(&dir).unwrap().pin, first.pin);
        assert_eq!(
            Pin::parse(&fs::read_to_string(dir.join(PIN)).unwrap()),
            Some(first.pin)
        );

        // A key left without its certificate is made again, with its pin.
        fs::remove_file(dir.join(CERT)).unwrap();
        let again = load_or_make(&dir).unwrap();
        assert_ne!(again.pin, first.pin);
        assert_eq!(
            Pin::parse(&fs::read_to_string(dir.join(PIN)).unwrap()),
            Some(again.pin)
        );

        // The door is not the authority that answers for sites.
        let authority = crate::ca::load_or_make(&dir).unwrap();
        assert_ne!(
            authority.cert_pem,
            fs::read_to_string(dir.join(CERT)).unwrap()
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_connection_is_a_windows_only_while_the_door_carries_it() {
        let met = Met::default();
        let from = SocketAddr::from(([127, 0, 0, 1], 40000));
        assert_eq!(met.window(from), None);
        lock(&met.0).insert(from, "w1".to_owned());
        let carried = Carried {
            met: met.clone(),
            from,
        };
        assert_eq!(met.window(from).as_deref(), Some("w1"));
        assert_eq!(met.window(SocketAddr::from(([127, 0, 0, 1], 40001))), None);
        drop(carried);
        assert_eq!(met.window(from), None);
    }
}
