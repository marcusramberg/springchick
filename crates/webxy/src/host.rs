use std::ffi::OsString;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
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

use crate::notes::note;
use crate::private;
use crate::wire::{self, Reply, Request};

pub const HOST: &str = "WEBXY_HOST";
pub const LAUNCH: [&str; 2] = ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"];
const HOST_STARTS: Duration = Duration::from_secs(60);
const HOST_ENDS: Duration = Duration::from_secs(45);
const ASKS: Duration = Duration::from_secs(5);
const LOG_MOST: u64 = 1024 * 1024;

pub fn key(address: Option<&str>, server: &str, profile: &str) -> String {
    match address {
        Some(address) => format!("proxy {}", address.to_ascii_lowercase()),
        None => format!("server {server} profile {profile}"),
    }
}

pub fn socket_name(key: &str) -> String {
    let digest = glib::compute_checksum_for_string(glib::ChecksumType::Sha256, key)
        .map(|digest| digest.to_string())
        .unwrap_or_default();
    format!("host-{}.sock", &digest[..24.min(digest.len())])
}

fn lock_path(sock: &Path) -> PathBuf {
    sock.with_extension("lock")
}

pub fn log_path(base: &Path, key: &str) -> PathBuf {
    base.join(socket_name(key)).with_extension("log")
}

fn last_words(added: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(added);
    let mut said = text.lines().filter_map(|l| l.strip_prefix("webxy: "));
    said.next_back().map(str::to_owned)
}

fn added(log: &Path, from: u64) -> Vec<u8> {
    let read = std::fs::read(log).unwrap_or_default();
    let from = usize::try_from(from).unwrap_or(usize::MAX);
    read.get(from..).unwrap_or(&read).to_vec()
}

/// A connection to the Wayland display that says nothing and ends with the
/// compositor.
pub fn display(var: impl Fn(&'static str) -> Option<OsString>) -> Option<UnixStream> {
    let dir = PathBuf::from(var("XDG_RUNTIME_DIR")?);
    let display = UnixStream::connect(dir.join(var("WAYLAND_DISPLAY")?)).ok()?;
    display.set_nonblocking(true).ok()?;
    Some(display)
}

pub fn gone(display: &Option<UnixStream>) -> bool {
    let ended = |mut display: &UnixStream| match display.read(&mut [0]) {
        Ok(read) => read == 0,
        Err(why) => why.kind() != ErrorKind::WouldBlock,
    };
    display.as_ref().is_some_and(ended)
}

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
    let _ = std::fs::remove_file(sock);
    let listener = UnixListener::bind(sock).map_err(|e| fail(sock, &e))?;
    std::fs::set_permissions(sock, std::fs::Permissions::from_mode(0o600))
        .and_then(|()| listener.set_nonblocking(true))
        .map_err(|e| fail(sock, &e))?;
    Ok(Some((lock, listener)))
}

pub fn say<T: serde::Serialize>(mut stream: &UnixStream, message: &T) -> bool {
    stream.write_all(wire::line(message).as_bytes()).is_ok()
}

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

pub struct Asked {
    pub key: String,
    pub request: Request,
    pub host: Vec<String>,
    pub environment: Vec<(&'static str, Option<String>)>,
    pub take: bool,
}

fn start(sock: &Path, log: &Path, asked: &Asked) -> Result<(Child, u64), String> {
    let exe = std::env::current_exe().map_err(|_| "cannot find itself to start".to_owned())?;
    let fail = |e: std::io::Error| format!("{}: {e}", log.display());
    let to = private::append(log, LOG_MOST).map_err(fail)?;
    let from = to.metadata().map_err(fail)?.len();
    let mut command = Command::new(exe);
    command
        .args(&asked.host)
        .env(HOST, sock)
        .stdin(Stdio::null())
        .stdout(to.try_clone().map_err(fail)?)
        .stderr(to)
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
    let child = command.spawn().map_err(|e| format!("the host: {e}"))?;
    Ok((child, from))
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

pub fn window(
    base: &Path,
    asked: &Asked,
    display: &Option<UnixStream>,
) -> Result<UnixStream, String> {
    let sock = base.join(socket_name(&asked.key));
    let until = Instant::now() + HOST_STARTS;
    let log = log_path(base, &asked.key);
    let mut host: Option<(Child, u64)> = None;
    let mut started = false;
    loop {
        let answer = asks(&sock, &asked.request);
        if gone(display) {
            return Err("the display is gone".to_owned());
        }
        match answer {
            Some((stream, Reply::Opened)) => {
                if asked.take && !started {
                    note!(
                        "webxy: --take does nothing here: this machine already has the \
                         profile's site storage, in the windows that are open"
                    );
                }
                return Ok(stream);
            }
            Some((_, Reply::Refused { why })) => return Err(why),
            Some((_, Reply::Closed)) => return Err("the window closed as it opened".to_owned()),
            Some((_, Reply::Closing)) | None => {}
        }
        match host.as_mut().map(|(child, from)| (child.try_wait(), *from)) {
            None => {
                host = Some(start(&sock, &log, asked)?);
                started = true;
            }
            Some((Ok(Some(status)), from)) if !status.success() => {
                return Err(match last_words(&added(&log, from)) {
                    Some(why) => why,
                    None => format!("the profile's host ended; see {}", log.display()),
                });
            }
            Some((Ok(Some(_)), _)) => host = None,
            Some(_) => {}
        }
        if Instant::now() >= until {
            return Err(format!(
                "the profile's host did not answer; see {}",
                log.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn stay(stream: UnixStream, signals: &[i32]) -> bool {
    let main_loop = glib::MainLoop::new(None, false);
    for signal in signals {
        let Ok(stream) = stream.try_clone() else {
            continue;
        };
        glib::unix_signal_add_local(*signal, move || {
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
    use crate::link::tests::until;

    #[test]
    fn a_profile_is_its_proxys_address_here_or_its_server_and_name() {
        assert_eq!(
            key(Some("127.0.0.1:7298"), "", "default"),
            "proxy 127.0.0.1:7298"
        );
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
    fn a_webxy_waits_for_its_host_longer_than_that_host_waits_for_the_one_before_it() {
        assert!(HOST_STARTS > HOST_ENDS);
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
        // A socket's address holds 108 bytes.
        assert!("/run/user/4294967295/webxy/".len() + name.len() < 100);
        assert_eq!(
            lock_path(Path::new("/run/user/1000/webxy/host-ab.sock")),
            Path::new("/run/user/1000/webxy/host-ab.lock")
        );
    }

    #[test]
    fn a_host_that_would_not_start_says_why_in_its_log() {
        let base = std::env::temp_dir().join(format!("webxy-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let key = "proxy 127.0.0.1:7298";
        let log = log_path(&base, key);
        assert_eq!(log.parent(), Some(base.as_path()));
        assert_eq!(
            log.file_name().unwrap().to_str().unwrap(),
            socket_name(key).replace(".sock", ".log")
        );

        assert_eq!(last_words(&added(&log, 0)), None);
        std::fs::write(&log, "webxy: earlier\n").unwrap();
        assert_eq!(last_words(&added(&log, 15)), None);
        std::fs::write(
            &log,
            b"webxy: earlier\nwebxy: one\nwebxy: no token\n** engine \xff\n",
        )
        .unwrap();
        assert_eq!(last_words(&added(&log, 15)).as_deref(), Some("no token"));
        std::fs::write(&log, "webxy: new\n").unwrap();
        assert_eq!(last_words(&added(&log, 15)).as_deref(), Some("new"));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_display_is_gone_with_its_compositor_and_not_while_it_is_silent() {
        let dir = std::env::temp_dir().join(format!("webxy-display-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let var = |name: &str| match name {
            "XDG_RUNTIME_DIR" => Some(dir.clone().into()),
            "WAYLAND_DISPLAY" => Some("wayland-7".into()),
            _ => None,
        };
        let none = display(var);
        assert!(none.is_none() && !gone(&none));
        let compositor = UnixListener::bind(dir.join("wayland-7")).unwrap();
        let (one, two) = (display(var), display(var));
        let taken = compositor.accept().unwrap();
        assert!(one.is_some() && !gone(&one) && !gone(&two));
        drop((compositor, taken));
        until("the compositor is gone", || display(var).is_none());
        assert!(gone(&two), "the compositor never took this one");
        until("the display is gone", || gone(&one));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_webxy_whose_display_went_while_it_waited_starts_no_host_and_takes_no_window() {
        let base = std::env::temp_dir().join(format!("webxy-no-display-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        for (key, answer) in [("one", Reply::Closing), ("two", Reply::Opened)] {
            let asked = Asked {
                key: key.to_owned(),
                request: Request {
                    token: String::new(),
                    address: None,
                    block: None,
                    springchick: false,
                },
                // The tests' program would run every test.
                host: vec!["--no-host".to_owned()],
                environment: Vec::new(),
                take: false,
            };
            let (display, compositor) = UnixStream::pair().unwrap();
            display.set_nonblocking(true).unwrap();
            let (display, seen) = (Some(display.try_clone().unwrap()), Some(display));
            let compositor = std::sync::Mutex::new(Some(compositor));
            let (_lock, listener) = claim(&base.join(socket_name(key))).unwrap().unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            listen(listener, stop.clone(), move |_, stream| {
                drop(compositor.lock().unwrap().take());
                until("the display is gone", || gone(&seen));
                say(&stream, &answer);
            });
            let why = window(&base, &asked, &display).unwrap_err();
            assert_eq!(why, "the display is gone");
            assert!(!log_path(&base, key).exists());
            stop.store(true, Ordering::Relaxed);
        }
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn one_of_two_that_would_be_host_is_and_a_stale_socket_is_replaced() {
        let base = std::env::temp_dir().join(format!("webxy-host-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let sock = base.join(socket_name("proxy test"));
        drop(UnixListener::bind(&sock).unwrap());
        // A child another test is starting has it open until its exec.
        until("the socket is stale", || {
            UnixStream::connect(&sock).is_err()
        });

        let (lock, listener) = claim(&sock).unwrap().expect("the first is the host");
        let mode = std::fs::metadata(&sock).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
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
