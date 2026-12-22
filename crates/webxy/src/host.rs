//! One host for a profile on a machine: the process that has the site
//! storage and runs the one engine every window of the profile is drawn
//! by. A `webxy` that is run finds the host by its socket and asks it for
//! a window; if there is none it starts one, detached, and asks that.
//!
//! The socket is in webxy's runtime folder, which no other user can enter
//! (`private.rs`), so whoever connects is this user. Which process is the
//! host is settled by a lock on a file beside the socket: it is held for
//! as long as the host has the storage, so a host that is ending (putting
//! the storage back) is waited for and never joined.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk::glib;

use crate::wire::{self, Reply, Request};

/// Set for the host: the socket it is to answer on.
pub const HOST: &str = "WEBXY_HOST";
/// What a shell gives a launch to know its window by.
pub const LAUNCH: [&str; 2] = ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"];
/// How long a host may take to answer its first request: a host before it
/// may be putting the storage back, which waits for the engine to end.
const HOST_STARTS: Duration = Duration::from_secs(60);
/// How long a new host waits for the one before it to let go.
const HOST_ENDS: Duration = Duration::from_secs(45);
const ASKS: Duration = Duration::from_secs(5);

/// Which profile a host is for, as told from this machine. A proxy reached
/// at an address of this machine's is that address, whether a block or the
/// user named it. A proxy on another machine's loopback, reached through a
/// forward whose port here is new each time, is its session's server and
/// the profile's name there.
pub fn key(address: Option<&str>, server: &str, profile: &str) -> String {
    match address {
        Some(address) => format!("proxy {}", address.to_ascii_lowercase()),
        None => format!("server {server} profile {profile}"),
    }
}

/// The socket's name for a key: short enough for a socket's path, and
/// nothing of the key's own letters in it.
pub fn socket_name(key: &str) -> String {
    let digest = glib::compute_checksum_for_string(glib::ChecksumType::Sha256, key)
        .map(|digest| digest.to_string())
        .unwrap_or_default();
    format!("host-{}.sock", &digest[..24.min(digest.len())])
}

fn lock_path(sock: &Path) -> PathBuf {
    sock.with_extension("lock")
}

/// Becomes the host that answers on `sock`, waiting for one that is
/// ending. Nothing if a host is there and answering: this one is not
/// needed. The file returned is the lock, held until it is dropped.
pub fn claim(sock: &Path) -> Result<Option<(File, UnixListener)>, String> {
    let fail = |path: &Path, e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let path = lock_path(sock);
    // Never removed: a lock on a file that is gone keeps no one out.
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&path)
        .map_err(|e| fail(&path, &e))?;
    let until = Instant::now() + HOST_ENDS;
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(TryLockError::Error(e)) => return Err(fail(&path, &e)),
            Err(TryLockError::WouldBlock) => {}
        }
        if UnixStream::connect(sock).is_ok() {
            return Ok(None);
        }
        if Instant::now() >= until {
            return Err("the webxy that has this profile's site storage is not ending".to_owned());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // Whatever is at the name was left by a host that is gone.
    let _ = std::fs::remove_file(sock);
    let listener = UnixListener::bind(sock).map_err(|e| fail(sock, &e))?;
    std::fs::set_permissions(sock, std::fs::Permissions::from_mode(0o600))
        .and_then(|()| listener.set_nonblocking(true))
        .map_err(|e| fail(sock, &e))?;
    Ok(Some((lock, listener)))
}

/// Says something to the other end; false if it is gone.
pub fn say<T: serde::Serialize>(mut stream: &UnixStream, message: &T) -> bool {
    stream.write_all(wire::line(message).as_bytes()).is_ok()
}

/// Answers the socket until `stop`: each request is handed on with the
/// connection it came on. After `stop` the socket no longer answers.
pub fn listen<F>(listener: UnixListener, stop: Arc<AtomicBool>, asked: F)
where
    F: Fn(Request, UnixStream) + Send + Sync + 'static,
{
    let asked = Arc::new(asked);
    std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            let Ok((stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(30));
                continue;
            };
            let asked = asked.clone();
            std::thread::spawn(move || {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(ASKS));
                let mut line = String::new();
                let read = stream
                    .try_clone()
                    .and_then(|read| BufReader::new(read).read_line(&mut line));
                let _ = stream.set_read_timeout(None);
                match wire::request(&line) {
                    Some(request) => asked(request, stream),
                    // A connection that asks nothing is someone looking
                    // whether a host is there.
                    None if read.is_ok_and(|n| n == 0) => {}
                    None => {
                        let why = "the request was not understood".to_owned();
                        say(&stream, &Reply::Refused { why });
                    }
                }
            });
        }
    });
}

/// Tells when the other end of a window's connection is gone: its `webxy`
/// ended, or was told to.
pub fn watch<F: FnOnce() + Send + 'static>(stream: &UnixStream, gone: F) {
    let Ok(read) = stream.try_clone() else {
        return gone();
    };
    std::thread::spawn(move || {
        for line in BufReader::new(read).lines() {
            if line.is_err() {
                break;
            }
        }
        gone();
    });
}

/// What a `webxy` that was run wants, and how the host for it is started.
pub struct Asked {
    pub key: String,
    pub request: Request,
    /// The host's arguments: which proxy, or which block's.
    pub host: Vec<String>,
    /// Set or removed in a host's environment.
    pub environment: Vec<(&'static str, Option<String>)>,
    /// `--take` was given, which only a host that starts can do.
    pub take: bool,
}

fn start(sock: &Path, asked: &Asked) -> Result<Child, String> {
    let exe = std::env::current_exe().map_err(|_| "cannot find itself to start".to_owned())?;
    let mut command = Command::new(exe);
    command
        .args(&asked.host)
        .env(HOST, sock)
        .stdin(Stdio::null())
        // Of no launch: it outlives the window of the one that started it.
        .process_group(0);
    for name in LAUNCH {
        command.env_remove(name);
    }
    for (name, value) in &asked.environment {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    command.spawn().map_err(|e| format!("the host: {e}"))
}

fn asks(sock: &Path, request: &Request) -> Option<(UnixStream, Reply)> {
    let stream = UnixStream::connect(sock).ok()?;
    if !say(&stream, request) {
        return None;
    }
    let mut line = String::new();
    BufReader::new(stream.try_clone().ok()?)
        .read_line(&mut line)
        .ok()?;
    Some((stream, wire::reply(&line)?))
}

/// Gets a window from the profile's host, starting the host if there is
/// none. The connection is the window's: it says when the window closed,
/// and closing it closes the window. An empty error is one the host has
/// already told.
pub fn window(base: &Path, asked: &Asked) -> Result<UnixStream, String> {
    let sock = base.join(socket_name(&asked.key));
    let until = Instant::now() + HOST_STARTS;
    let mut host: Option<Child> = None;
    let mut started = false;
    loop {
        match asks(&sock, &asked.request) {
            Some((stream, Reply::Opened)) => {
                if asked.take && !started {
                    eprintln!(
                        "webxy: --take does nothing here: this machine already has the \
                         profile's site storage, in the windows that are open"
                    );
                }
                return Ok(stream);
            }
            Some((_, Reply::Refused { why })) => return Err(why),
            Some((_, Reply::Closed)) => return Err("the window closed as it opened".to_owned()),
            // A host that is ending, or one that ended before it answered.
            Some((_, Reply::Closing)) | None => {}
        }
        match host.as_mut().map(Child::try_wait) {
            None => {
                host = Some(start(&sock, asked)?);
                started = true;
            }
            // It said why itself.
            Some(Ok(Some(status))) if !status.success() => return Err(String::new()),
            // Another became the host first, and may be gone again.
            Some(Ok(Some(_))) => host = None,
            Some(_) => {}
        }
        if Instant::now() >= until {
            return Err("the profile's host did not answer".to_owned());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Stays until the window has closed. A signal to stop closes the window,
/// and only it. True if the host said the window closed; false if the host
/// was gone first.
pub fn stay(stream: UnixStream, signals: &[i32]) -> bool {
    let main_loop = glib::MainLoop::new(None, false);
    for signal in signals {
        let Ok(stream) = stream.try_clone() else {
            continue;
        };
        glib::unix_signal_add_local(*signal, move || {
            // The end of what this says is what tells the host to close it.
            let _ = stream.shutdown(Shutdown::Write);
            glib::ControlFlow::Continue
        });
    }
    let (ended, hears) = mpsc::channel();
    std::thread::spawn(move || {
        let closed = BufReader::new(stream)
            .lines()
            .map_while(Result::ok)
            .any(|line| wire::reply(&line) == Some(Reply::Closed));
        let _ = ended.send(closed);
    });
    let closed = std::rc::Rc::new(std::cell::Cell::new(false));
    glib::timeout_add_local(
        Duration::from_millis(50),
        glib::clone!(
            #[strong]
            closed,
            #[strong]
            main_loop,
            move || match hears.try_recv() {
                Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                said => {
                    closed.set(said.unwrap_or(false));
                    main_loop.quit();
                    glib::ControlFlow::Break
                }
            }
        ),
    );
    main_loop.run();
    closed.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_is_its_proxys_address_here_or_its_server_and_name() {
        assert_eq!(
            key(Some("127.0.0.1:7298"), "", "default"),
            "proxy 127.0.0.1:7298"
        );
        // A block's proxy on this machine is the one the user would name.
        assert_eq!(
            key(Some("127.0.0.1:7298"), "unix:///run/rex.sock", "work"),
            key(Some("127.0.0.1:7298"), "", "default")
        );
        assert_eq!(key(Some("Box:7298"), "", ""), "proxy box:7298");
        assert_ne!(
            key(Some("127.0.0.1:7298"), "", ""),
            key(Some("127.0.0.1:7299"), "", "")
        );
        let there = key(None, "https://box:7443", "default");
        assert_eq!(there, "server https://box:7443 profile default");
        assert_ne!(there, key(None, "https://box:7443", "work"));
        assert_ne!(there, key(None, "https://fox:7443", "default"));
    }

    #[test]
    fn a_hosts_socket_is_named_shortly_and_the_same_for_the_same_profile() {
        let name = socket_name("proxy 127.0.0.1:7298");
        assert_eq!(name, socket_name("proxy 127.0.0.1:7298"));
        assert_ne!(name, socket_name("proxy 127.0.0.1:7299"));
        assert_eq!(name.len(), "host-.sock".len() + 24);
        let inner = &name["host-".len()..name.len() - ".sock".len()];
        assert!(inner.chars().all(|c| c.is_ascii_hexdigit()));

        let long = socket_name(&format!(
            "server https://{}/ profile ../../x",
            "a".repeat(500)
        ));
        assert_eq!(long.len(), name.len());
        assert!(!long.contains('/') && !long.contains(".."));
        // With the longest runtime folder a user is likely to have, the
        // path still fits a socket's address (108 bytes).
        assert!("/run/user/4294967295/webxy/".len() + name.len() < 100);
        assert_eq!(
            lock_path(Path::new("/run/user/1000/webxy/host-ab.sock")),
            Path::new("/run/user/1000/webxy/host-ab.lock")
        );
    }

    #[test]
    fn one_of_two_that_would_be_host_is_and_a_stale_socket_is_replaced() {
        let base = std::env::temp_dir().join(format!("webxy-host-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let sock = base.join(socket_name("proxy test"));
        // A socket left by a host that is gone.
        drop(UnixListener::bind(&sock).unwrap());
        assert!(UnixStream::connect(&sock).is_err());

        let (lock, listener) = claim(&sock).unwrap().expect("the first is the host");
        let mode = std::fs::metadata(&sock).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        // The second finds the first answering and is not needed.
        assert!(claim(&sock).unwrap().is_none());

        let stop = Arc::new(AtomicBool::new(false));
        let (asked, hears) = mpsc::channel();
        let asked = std::sync::Mutex::new(asked);
        listen(listener, stop.clone(), move |request, stream| {
            say(&stream, &Reply::Opened);
            let _ = asked.lock().unwrap().send(request);
        });
        let request = Request {
            token: "tok".to_owned(),
            address: Some("example.com".to_owned()),
            block: None,
            springchick: false,
        };
        let (_stream, reply) = asks(&sock, &request).unwrap();
        assert_eq!(reply, Reply::Opened);
        assert_eq!(hears.recv().unwrap(), request);

        let mut odd = UnixStream::connect(&sock).unwrap();
        odd.write_all(b"open sesame\n").unwrap();
        let mut line = String::new();
        BufReader::new(odd).read_line(&mut line).unwrap();
        assert!(matches!(wire::reply(&line), Some(Reply::Refused { .. })));

        // An ending host no longer answers but still has the storage: the
        // next waits for it to let go, then is the host.
        stop.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(200));
        assert!(asks(&sock, &request).is_none());
        let next = {
            let sock = sock.clone();
            std::thread::spawn(move || claim(&sock).map(|claimed| claimed.is_some()))
        };
        std::thread::sleep(Duration::from_millis(300));
        assert!(!next.is_finished());
        drop(lock);
        assert_eq!(next.join().unwrap(), Ok(true));
        std::fs::remove_dir_all(&base).unwrap();
    }
}
