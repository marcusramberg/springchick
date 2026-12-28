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

use crate::devices::Devices;
use crate::lock;
use crate::store::{exclusive, write_private};

const CERT: &str = "tls.pem";
const KEY: &str = "tls.key";
pub use webxy_state::PIN;

const GREETS: Duration = Duration::from_secs(10);
const LOOKS: Duration = Duration::from_secs(1);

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

#[derive(Clone, Default)]
pub struct Met(Arc<Mutex<HashMap<SocketAddr, String>>>);

impl Met {
    pub fn window(&self, from: SocketAddr) -> Option<String> {
        lock(&self.0).get(&from).cloned()
    }
}

/// Who may come in: this machine, by its token, and the devices as their
/// folder has them now.
pub struct Guests {
    token: String,
    devices: Devices,
    seals: watch::Sender<HashMap<String, String>>,
}

impl Guests {
    pub fn new(token: String, devices: Devices) -> Self {
        Self {
            token,
            devices,
            seals: watch::Sender::default(),
        }
    }

    fn look(&self) {
        self.seals.send_if_modified(|seals| {
            // Read under the lock, or an older look could replace a newer one.
            let Ok(now) = self.devices.seals() else {
                return false;
            };
            let changed = *seals != now;
            *seals = now;
            changed
        });
    }

    /// The window, and the seal of its device's token when it has one.
    fn greeted(&self, line: &str) -> Option<(String, Option<String>)> {
        if let Some(window) = webxy_way::greeted(line, &self.token) {
            return Some((window, None));
        }
        let shown = line.split(' ').nth(2)?;
        let window = webxy_way::greeted(line, shown)?;
        self.look();
        let seal = webxy_way::seal(shown);
        let name = self.seals.borrow().get(&seal).cloned()?;
        self.devices.saw(&name);
        Some((window, Some(seal)))
    }

    async fn removed(&self, seal: Option<String>) {
        let mut seals = self.seals.subscribe();
        if let Some(seal) = seal {
            // An error is a sender that is gone, which `self` still holds.
            let _ = seals.wait_for(|all| !all.contains_key(&seal)).await;
        } else {
            std::future::pending().await
        }
    }
}

struct Carried {
    met: Met,
    from: SocketAddr,
}

impl Drop for Carried {
    fn drop(&mut self) {
        lock(&self.met.0).remove(&self.from);
    }
}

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

pub async fn answer(
    listener: TcpListener,
    inner: SocketAddr,
    door: Arc<ServerConfig>,
    guests: Guests,
    met: Met,
    mut stop: watch::Receiver<bool>,
) {
    let acceptor = TlsAcceptor::from(door);
    let guests = Arc::new(guests);
    let mut look = tokio::time::interval(LOOKS);
    loop {
        let tcp = tokio::select! {
            got = listener.accept() => match got {
                Ok((tcp, _)) => tcp,
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            },
            _ = look.tick() => {
                guests.look();
                continue;
            }
            _ = stop.changed() => return,
        };
        let (acceptor, guests, met) = (acceptor.clone(), Arc::clone(&guests), met.clone());
        tokio::spawn(async move {
            let _ = tcp.set_nodelay(true);
            let Ok(Ok(mut tls)) = timeout(GREETS, acceptor.accept(tcp)).await else {
                return;
            };
            let line = timeout(GREETS, server::greeting_of(&mut tls)).await;
            let window = line.ok().flatten();
            let window = window.and_then(|line| guests.greeted(&line));
            let Some((window, seal)) = window else {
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
            tokio::select! {
                _ = tokio::io::copy_bidirectional(&mut tls, &mut inward) => {}
                () = guests.removed(seal) => {}
            }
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

        fs::write(dir.join(PIN), "0".repeat(64)).unwrap();
        assert_eq!(load_or_make(&dir).unwrap().pin, first.pin);
        assert_eq!(
            Pin::parse(&fs::read_to_string(dir.join(PIN)).unwrap()),
            Some(first.pin)
        );

        fs::remove_file(dir.join(CERT)).unwrap();
        let again = load_or_make(&dir).unwrap();
        assert_ne!(again.pin, first.pin);
        assert_eq!(
            Pin::parse(&fs::read_to_string(dir.join(PIN)).unwrap()),
            Some(again.pin)
        );

        let authority = crate::ca::load_or_make(&dir).unwrap();
        assert_ne!(
            authority.cert_pem,
            fs::read_to_string(dir.join(CERT)).unwrap()
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_doors_certificate_is_not_put_in_place_without_its_key() {
        let dir =
            std::env::temp_dir().join(format!("webxy-proxy-door-last-{}", std::process::id()));
        crate::store::private_dir(&dir).unwrap();
        fs::create_dir(dir.join(KEY)).unwrap();
        assert!(load_or_make(&dir).is_err());
        assert!(!dir.join(CERT).exists());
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
