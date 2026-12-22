//! Running `rex` for the windows that are blocks' windows. Only the host
//! and a `webxy` that was run do: the process that draws the windows and
//! the engine under it are started without the `REX_*` variables and have
//! no use for a session.
//!
//! Nothing secret is ever given to `rex`: the proxy's token comes out of
//! it (the block's answer to `proxy`) and never goes in.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::block::{self, Event, Ids, Pace, Report};
use crate::notes::note;

/// The variables that say which authorities a program believes. The host
/// changes them for the engine; `rex` must go on believing the real ones.
const TRUST: [&str; 2] = ["NIX_SSL_CERT_FILE", "SSL_CERT_FILE"];
/// How long a forward gets to say where it listens.
const FORWARD_STARTS: Duration = Duration::from_secs(15);
const ENDS: Duration = Duration::from_secs(3);
/// A stream of events that lasted this long was a server that answered.
const STEADY: Duration = Duration::from_secs(5);
pub const GONE: &str = "The session's server is not answering: this page no longer follows its \
                        block, and where it goes is not kept. Trying again.";

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(|e| e.into_inner())
}

/// Why a `rex` command failed, from what it wrote: its error without the
/// prefix, or else its last line.
fn why(stderr: &str) -> String {
    let lines = || stderr.lines().map(str::trim).filter(|l| !l.is_empty());
    let error = lines().find_map(|l| l.strip_prefix("Error: "));
    let said = error.or_else(|| lines().next_back());
    let said = said.unwrap_or("rex failed").trim_end_matches(':');
    said.chars().filter(|c| !c.is_control()).take(200).collect()
}

/// Asks a process this one started to end, by its id.
fn end(pid: u32) {
    let _ = Command::new("kill")
        .args(["-TERM", "--", &pid.to_string()])
        .stdin(Stdio::null())
        .status();
}

/// How `rex` is run for one block.
pub struct Rex {
    program: String,
    pub ids: Ids,
    trust: Vec<(&'static str, Option<OsString>)>,
}

impl Rex {
    /// To be made before the host changes which authorities its children
    /// believe: see [`Rex::like`] for one made after.
    pub fn new(ids: Ids) -> Self {
        let named = std::env::var(block::REX_ENV).ok().filter(|p| !p.is_empty());
        Rex {
            program: named.unwrap_or_else(|| block::REX.to_owned()),
            ids,
            trust: TRUST.map(|name| (name, std::env::var_os(name))).into(),
        }
    }

    /// The same `rex`, believing the same authorities, for another block.
    pub fn like(&self, ids: Ids) -> Self {
        Rex {
            program: self.program.clone(),
            ids,
            trust: self.trust.clone(),
        }
    }

    fn command(&self, line: &[String]) -> Command {
        let mut command = Command::new(&line[0]);
        command.args(&line[1..]);
        for (name, value) in &self.trust {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        command
    }

    fn run(&self, line: &[String], input: Option<&str>) -> Result<String, String> {
        let program = &line[0];
        let mut child = self
            .command(line)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("{program}: {e}"))?;
        if let (Some(mut stdin), Some(input)) = (child.stdin.take(), input) {
            // A command that ended without reading says why below.
            let _ = stdin.write_all(input.as_bytes());
        }
        let output = child
            .wait_with_output()
            .map_err(|e| format!("{program}: {e}"))?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(why(&String::from_utf8_lossy(&output.stderr)))
        }
    }

    /// The block's answer to a method that takes nothing.
    pub fn ask(&self, method: &str) -> Result<String, String> {
        self.run(&block::asks(&self.program, &self.ids, method), None)
            .map_err(|why| format!("{} did not answer {method}: {why}", self.ids.block))
    }

    fn tell(&self, method: &str, args: &str) -> Result<(), String> {
        self.run(&block::tells(&self.program, &self.ids, method), Some(args))
            .map(drop)
    }

    /// Has the block's session make an empty page in a window of its own,
    /// on the same server. The new page's ids.
    pub fn add(&self) -> Result<Ids, String> {
        let made = self
            .run(&block::adds(&self.program, &self.ids), None)
            .and_then(|answer| block::added(&answer));
        match made {
            Ok(block) => Ok(Ids {
                block,
                ..self.ids.clone()
            }),
            Err(why) => Err(format!("{} made no new page: {why}", self.ids.session)),
        }
    }
}

/// A port of this machine carried to the proxy's on the server's.
pub struct Forward {
    child: Child,
    rex: Rex,
    /// The proxy's port on the server, and where this machine's end
    /// listens: the engine was told that address once and looks nowhere
    /// else.
    port: u16,
    address: String,
}

/// Starts `rex forward open` and waits for it to say where it listens.
fn forward(rex: &Rex, port: u16, on: Option<u16>) -> Result<(Child, String), String> {
    let line = block::forwards(&rex.program, &rex.ids, port, on);
    let mut child = rex
        .command(&line)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{}: {e}", line[0]))?;
    let (said, hears) = mpsc::channel();
    if let Some(out) = child.stdout.take() {
        std::thread::spawn(move || {
            // Read to its end, so the forward never writes to no one.
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let _ = said.send(line);
            }
        });
    }
    let first = hears.recv_timeout(FORWARD_STARTS).ok();
    match first.as_deref().and_then(block::forwarded) {
        Some(address) => Ok((child, address)),
        None => {
            stop(&mut child);
            Err(format!(
                "no forward to the proxy on the session's server (port {port} there): \
                 rex forward did not say where it listens"
            ))
        }
    }
}

/// Ends a `rex` this process started: asked to, then made to.
fn stop(child: &mut Child) {
    end(child.id());
    let until = Instant::now() + ENDS;
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= until {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.wait();
}

impl Forward {
    /// Starts the forward on a free port of this machine and waits for it
    /// to say where it listens.
    pub fn open(rex: Rex, port: u16) -> Result<(Forward, String), String> {
        let (child, address) = forward(&rex, port, None)?;
        let forward = Forward {
            child,
            rex,
            port,
            address: address.clone(),
        };
        Ok((forward, address))
    }

    /// Whether the forward has ended by itself: its server restarted, the
    /// network went, or someone closed it.
    pub fn gone(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    /// Opens an ended forward again, on the address it had. One that
    /// comes up anywhere else is no use and is ended: the port may have
    /// been taken meanwhile.
    pub fn reopen(&mut self) -> Result<(), String> {
        let _ = self.child.wait();
        let on = block::loopback(&self.address);
        let (mut child, address) = forward(&self.rex, self.port, on)?;
        if address != self.address {
            stop(&mut child);
            return Err(format!(
                "the forward to the proxy came back on {address}, not on {}",
                self.address
            ));
        }
        self.child = child;
        Ok(())
    }

    /// Ends the forward with the host.
    pub fn close(mut self) {
        stop(&mut self.child);
    }
}

struct Mail {
    pace: Pace,
    /// The window is closed: send what waits, or drop it, and stop.
    closing: Option<bool>,
}

/// Tells one block what its window reports, off the host's main loop: a
/// `rex` that is slow or fails holds up nothing but the next report.
pub struct Reporter {
    mail: Arc<(Mutex<Mail>, Condvar)>,
    sender: JoinHandle<()>,
}

impl Reporter {
    pub fn start(rex: Arc<Rex>) -> Reporter {
        let mail = Arc::new((
            Mutex::new(Mail {
                pace: Pace::new(block::REPORT_EVERY),
                closing: None,
            }),
            Condvar::new(),
        ));
        let sent = mail.clone();
        let sender = std::thread::spawn(move || {
            let (lock, wake) = &*sent;
            let mut failing = false;
            let mut send = |report: Report| match rex.tell("report", &report.json()) {
                Ok(()) => failing = false,
                // Said once for each time the block stops taking reports.
                Err(why) if !failing => {
                    failing = true;
                    let block = &rex.ids.block;
                    note!("webxy: {block} was not told where its page is: {why}");
                }
                Err(_) => {}
            };
            let mut mail = held(lock);
            loop {
                if let Some(last) = mail.closing {
                    let waiting = mail.pace.last();
                    drop(mail);
                    if let Some(report) = waiting.filter(|_| last) {
                        send(report);
                    }
                    return;
                }
                let now = Instant::now();
                if let Some(report) = mail.pace.due(now) {
                    drop(mail);
                    send(report);
                    mail = held(lock);
                    continue;
                }
                mail = match mail.pace.wait(now) {
                    Some(wait) => match wake.wait_timeout(mail, wait) {
                        Ok((mail, _)) => mail,
                        Err(poisoned) => poisoned.into_inner().0,
                    },
                    None => wake.wait(mail).unwrap_or_else(|e| e.into_inner()),
                };
            }
        });
        Reporter { mail, sender }
    }

    pub fn offer(&self, report: Report) {
        held(&self.mail.0).pace.offer(report);
        self.mail.1.notify_all();
    }

    /// The window has closed. Its last report is sent if `last` (a closed
    /// block takes none); this does not wait for that.
    pub fn close(&self, last: bool) {
        held(&self.mail.0).closing = Some(last);
        self.mail.1.notify_all();
    }

    /// Waits until what was to be sent has been. After [`Reporter::close`].
    pub fn join(self) {
        let _ = self.sender.join();
    }
}

/// What a session has for its blocks' windows.
pub enum News {
    Event(String, Event),
    /// What to say of the session's server; empty when it answers.
    Server(String),
}

/// Follows one session's events, for all of its blocks that have windows.
pub struct Follower {
    stop: Arc<AtomicBool>,
    /// The running `rex events`, while there is one.
    pid: Arc<Mutex<Option<u32>>>,
}

impl Follower {
    pub fn start<F>(rex: Rex, news: F) -> Follower
    where
        F: Fn(News) + Send + Sync + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let pid = Arc::new(Mutex::new(None));
        let (stopped, running) = (stop.clone(), pid.clone());
        std::thread::spawn(move || follow(&rex, Arc::new(news), &stopped, &running));
        Follower { stop, pid }
    }

    /// Ends the following; its `rex events` is asked to end, by its id.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        // Held while the signal goes, so the id is still that process's.
        let pid = held(&self.pid);
        if let Some(pid) = *pid {
            end(pid);
        }
    }
}

/// Sleeps unless told to stop; false when it was.
fn rest(wait: Duration, stop: &AtomicBool) -> bool {
    let until = Instant::now() + wait;
    while Instant::now() < until {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    !stop.load(Ordering::Relaxed)
}

fn follow(
    rex: &Rex,
    news: Arc<dyn Fn(News) + Send + Sync>,
    stop: &Arc<AtomicBool>,
    running: &Mutex<Option<u32>>,
) {
    let line = block::follows(&rex.program, &rex.ids);
    // Which run of `rex events` this is, and whether the server is being
    // said to be gone.
    let run = Arc::new(AtomicU64::new(0));
    let gone = Arc::new(AtomicBool::new(false));
    let mut tries = 0;
    while !stop.load(Ordering::Relaxed) {
        let began = Instant::now();
        let child = rex
            .command(&line)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        match child {
            Ok(mut child) => {
                *held(running) = Some(child.id());
                if stop.load(Ordering::Relaxed) {
                    // Told to stop before there was an id to stop.
                    end(child.id());
                }
                let this = run.fetch_add(1, Ordering::Relaxed) + 1;
                if gone.load(Ordering::Relaxed) {
                    // Events that go on coming are a server that is back.
                    let (run, gone, news, stop) =
                        (run.clone(), gone.clone(), news.clone(), stop.clone());
                    std::thread::spawn(move || {
                        let steady = rest(STEADY, &stop) && run.load(Ordering::Relaxed) == this;
                        if steady && gone.swap(false, Ordering::Relaxed) {
                            news(News::Server(String::new()));
                        }
                    });
                }
                if let Some(out) = child.stdout.take() {
                    for line in BufReader::new(out).lines().map_while(Result::ok) {
                        if let Some((block, event)) = block::event(&line, &rex.ids) {
                            news(News::Event(block, event));
                        }
                    }
                }
                run.fetch_add(1, Ordering::Relaxed);
                let mut running = held(running);
                if matches!(child.try_wait(), Ok(None)) {
                    // Its output ended and it did not: nothing more comes of it.
                    end(child.id());
                }
                let _ = child.wait();
                *running = None;
            }
            Err(e) if !gone.load(Ordering::Relaxed) => note!("webxy: {}: {e}", line[0]),
            Err(_) => {}
        }
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if began.elapsed() >= STEADY {
            tries = 0;
        }
        if !gone.swap(true, Ordering::Relaxed) {
            let session = &rex.ids.session;
            note!("webxy: the events of {session} ended; looking for its server again");
            news(News::Server(GONE.to_owned()));
        }
        if !rest(block::backoff(tries), stop) {
            return;
        }
        tries += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn why_rex_failed_is_its_error_or_its_last_line() {
        assert_eq!(
            why("Error: block not found\nUsage:\n  rex block call\n"),
            "block not found"
        );
        assert_eq!(
            why("dial unix: no such file\n\n"),
            "dial unix: no such file"
        );
        assert_eq!(why(""), "rex failed");
        assert_eq!(why("Error: a\u{1b}[31mb"), "a[31mb");
    }

    #[test]
    fn rex_goes_on_believing_the_authorities_it_was_started_with() {
        let ids = Ids {
            block: "block:0f8fad5b-d9cb-469f-a165-70867728950e".to_owned(),
            session: "session:7c9e6679-7425-40de-944b-e07fc1f90ae7".to_owned(),
            server: None,
        };
        let first = Rex {
            program: "/opt/rex".to_owned(),
            ids: ids.clone(),
            trust: vec![
                ("NIX_SSL_CERT_FILE", None),
                ("SSL_CERT_FILE", Some("/etc/ssl/certs/ca.crt".into())),
            ],
        };
        let rex = first.like(ids);
        let command = rex.command(&block::follows(&rex.program, &rex.ids));
        assert_eq!(command.get_program(), "/opt/rex");
        let set: Vec<_> = command.get_envs().collect();
        assert!(set.contains(&("NIX_SSL_CERT_FILE".as_ref(), None)));
        assert!(set.contains(&(
            "SSL_CERT_FILE".as_ref(),
            Some("/etc/ssl/certs/ca.crt".as_ref())
        )));
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args[0], "--autostart=false");
        assert!(!set.iter().any(|(name, _)| *name == "WEBXY_TOKEN"));
    }

    /// A `rex` that is `tests/rex.sh`, for a session that is a folder of
    /// this test's: the files there say what it answers.
    pub(crate) fn stand_in(name: &str) -> (Rex, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("webxy-rex-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let rex = Rex {
            program: concat!(env!("CARGO_MANIFEST_DIR"), "/tests/rex.sh").to_owned(),
            ids: Ids {
                block: "block:0f8fad5b-d9cb-469f-a165-70867728950e".to_owned(),
                session: dir.to_str().unwrap().to_owned(),
                server: None,
            },
            trust: Vec::new(),
        };
        (rex, dir)
    }

    fn ended(forward: &mut Forward) -> bool {
        let until = Instant::now() + Duration::from_secs(10);
        while !forward.gone() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        forward.gone()
    }

    #[test]
    fn a_forward_that_ended_is_seen_and_opened_again_where_it_was() {
        let (rex, dir) = stand_in("forward");
        std::fs::write(dir.join("port"), "41000").unwrap();
        let (mut forward, address) = Forward::open(rex, 7298).unwrap();
        assert_eq!(address, "127.0.0.1:41000");
        assert!(!forward.gone());

        // The server restarted, or someone closed it.
        forward.child.kill().unwrap();
        assert!(ended(&mut forward));
        // It asks for the port it had, not for the one a new forward gets.
        std::fs::write(dir.join("port"), "42000").unwrap();
        forward.reopen().unwrap();
        assert!(!forward.gone());
        assert_eq!(forward.address, "127.0.0.1:41000");

        // One that comes back somewhere else is no way to the proxy: the
        // engine would go on asking the old address.
        forward.child.kill().unwrap();
        assert!(ended(&mut forward));
        std::fs::write(dir.join("moves"), "").unwrap();
        let why = forward.reopen().unwrap_err();
        assert!(why.contains("127.0.0.1:41001"), "{why}");
        assert!(forward.gone());
        forward.close();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_rest_ends_early_when_told_to_stop() {
        let stop = AtomicBool::new(true);
        let began = Instant::now();
        assert!(!rest(Duration::from_secs(30), &stop));
        assert!(began.elapsed() < Duration::from_secs(5));
        assert!(rest(Duration::ZERO, &AtomicBool::new(false)));
    }
}
