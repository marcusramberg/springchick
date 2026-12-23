//! The engine's proxy on this machine: a port on loopback that the
//! profile's host answers, and carries to the profile's proxy.
//!
//! The engine cannot be given a proxy that it must know by a certificate,
//! and anything it holds it sends to whatever listens where its proxy was.
//! So it holds a secret that is this relay's alone, made when the relay
//! starts and worth nothing once it is gone, and the host keeps the token.
//! A connection that shows the secret in its first request is carried
//! whole, as it came, to the proxy over a [`Way`].

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::client::Way;
use crate::greet::basic;

/// The longest head of a request that is read for its secret.
const HEAD_MOST: usize = 64 * 1024;
/// How long a connection may take to say what it wants.
const ASKS: Duration = Duration::from_secs(60);
/// How long the proxy may take to answer its certificate.
const OPENS: Duration = Duration::from_secs(15);
/// How often one connection is asked for the secret before it is closed.
const TRIES: u32 = 3;

type Said = Box<dyn Fn(&str) + Send + Sync>;

struct Shared {
    way: Way,
    secret: String,
    said: Said,
    last: Mutex<String>,
}

impl Shared {
    /// Says why the way is closed, once for each reason, and with nothing
    /// that it is open again.
    fn say(&self, why: &str) {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if *last != why {
            why.clone_into(&mut last);
            (self.said)(why);
        }
    }
}

/// A running relay. It ends when this is dropped.
pub struct Relay {
    /// Where the engine finds it: a port on `127.0.0.1`.
    pub address: SocketAddr,
    /// What the engine shows it, as the password of its proxy.
    pub secret: String,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Relay {
    /// Starts a relay to the proxy at the end of `way`. `said` hears why
    /// the proxy could not be reached, once for each reason, and an empty
    /// text when it is reached again.
    pub fn start(way: Way, said: impl Fn(&str) + Send + Sync + 'static) -> io::Result<Relay> {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let mut random = [0u8; 32];
        aws_lc_rs::rand::fill(&mut random).map_err(|_| io::Error::other("no random bytes"))?;
        let secret: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let shared = Arc::new(Shared {
            way,
            secret: secret.clone(),
            said: Box::new(said),
            last: Mutex::new(String::new()),
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (stop, stopped) = oneshot::channel();
        let thread = std::thread::Builder::new()
            .name("webxy-relay".to_owned())
            .spawn(move || {
                runtime.block_on(async move {
                    let Ok(listener) = TcpListener::from_std(listener) else {
                        return;
                    };
                    tokio::select! {
                        () = accept(listener, shared) => {}
                        _ = stopped => {}
                    }
                });
            })?;
        Ok(Relay {
            address,
            secret,
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

async fn accept(listener: TcpListener, shared: Arc<Shared>) {
    loop {
        match listener.accept().await {
            Ok((engine, _)) => {
                tokio::spawn(carry(engine, Arc::clone(&shared)));
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

/// Where a request's head ends in what was read: after its empty line.
fn head_end(read: &[u8]) -> Option<usize> {
    read.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|at| at + 4)
}

/// The values of a head's lines called `name`.
fn named<'a>(head: &'a str, name: &'a str) -> impl Iterator<Item = &'a str> {
    head.split("\r\n")
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .filter(move |(n, _)| n.trim().eq_ignore_ascii_case(name))
        .map(|(_, value)| value.trim())
}

/// Whether a request's head shows the relay's secret, once.
pub(crate) fn admitted(head: &[u8], secret: &str) -> bool {
    let Ok(head) = std::str::from_utf8(head) else {
        return false;
    };
    let mut shown = named(head, "proxy-authorization");
    let (first, more) = (shown.next(), shown.next());
    more.is_none() && first.is_some_and(|value| basic(value, secret).is_some())
}

/// Whether a request's head says that more than the head follows.
pub(crate) fn has_body(head: &[u8]) -> bool {
    let Ok(head) = std::str::from_utf8(head) else {
        return true;
    };
    let long = named(head, "content-length").any(|length| length != "0");
    long || named(head, "transfer-encoding").next().is_some()
}

/// Reads until `read` holds a whole head. `None` if the other end closed
/// first, or sent more than a head may be.
async fn head(engine: &mut TcpStream, read: &mut Vec<u8>) -> Option<usize> {
    let mut part = [0u8; 4096];
    loop {
        if let Some(end) = head_end(read) {
            return Some(end);
        }
        if read.len() > HEAD_MOST {
            return None;
        }
        match engine.read(&mut part).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => read.extend_from_slice(&part[..n]),
        }
    }
}

fn answer(status: &str, more: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\n{more}Content-Type: text/plain; charset=utf-8\r\n\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// Says the last thing on a connection and lets the other end read it
/// before it is closed under what it may still be sending.
async fn last_words(mut engine: TcpStream, words: &[u8]) {
    if engine.write_all(words).await.is_err() || engine.shutdown().await.is_err() {
        return;
    }
    let mut sink = [0u8; 4096];
    let drained = async {
        let mut left = 1 << 20;
        while left > 0 {
            match engine.read(&mut sink).await {
                Ok(0) | Err(_) => break,
                Ok(n) => left -= n.min(left),
            }
        }
    };
    let _ = timeout(Duration::from_secs(1), drained).await;
}

async fn carry(mut engine: TcpStream, shared: Arc<Shared>) {
    const ASK: &str = "Proxy-Authenticate: Basic realm=\"webxy\"\r\n";
    let _ = engine.set_nodelay(true);
    let mut read = Vec::new();
    let mut tries = 0;
    // Until a request shows the secret, nothing is opened for it.
    loop {
        let Ok(Some(end)) = timeout(ASKS, head(&mut engine, &mut read)).await else {
            return;
        };
        if admitted(&read[..end], &shared.secret) {
            break;
        }
        tries += 1;
        if tries >= TRIES || has_body(&read[..end]) {
            let ask = format!("{ASK}Connection: close\r\n");
            let words = answer("407 Proxy Authentication Required", &ask, "");
            return last_words(engine, &words).await;
        }
        let words = answer("407 Proxy Authentication Required", ASK, "");
        if engine.write_all(&words).await.is_err() {
            return;
        }
        read.drain(..end);
    }
    let opened = match timeout(OPENS, shared.way.open()).await {
        Ok(opened) => opened.map_err(|why| why.to_string()),
        Err(_) => Err(format!("{}: no answer", shared.way.address)),
    };
    let mut proxy = match opened {
        Ok(proxy) => {
            shared.say("");
            proxy
        }
        Err(why) => {
            shared.say(&why);
            let words = answer(
                "502 Bad Gateway",
                "Connection: close\r\n",
                &format!("{why}\n"),
            );
            return last_words(engine, &words).await;
        }
    };
    if proxy.write_all(&read).await.is_err() {
        return;
    }
    drop(read);
    let _ = tokio::io::copy_bidirectional(&mut engine, &mut proxy).await;
}
