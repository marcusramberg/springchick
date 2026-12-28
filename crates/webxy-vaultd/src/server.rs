//! The way to the server that keeps the shared vault: a forward by Rex, held
//! only while there is something to say.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::{kill_process, Pid, Signal};
use serde_json::{json, Value};
use webxy_state::vault::{LARGEST, MARK, NONE, PATH};
use webxy_vault::{kdbx, sync::Event};
use webxy_way::remote::{self, Answer, Limits, Proxy};
use webxy_way::{device, private, Pin};

/// Where the proxy keeps its state, from the home there.
const STATE: &str = ".local/state/webxy";
/// The label of a session made for this, which ends once it is empty.
const OURS: &str = "webxy-vaultd";
const STARTS: Duration = Duration::from_secs(20);
const ENDS: Duration = Duration::from_secs(3);
/// A save is often followed by another.
const LINGERS: Duration = Duration::from_secs(20);
const LIMITS: Limits = Limits {
    patience: Duration::from_secs(30),
    time: Duration::from_secs(5 * 60),
    bytes: LARGEST + (1 << 20),
};

pub enum Job {
    /// To [`Files::incoming`].
    Fetch { have: String },
    /// What is at [`Files::outgoing`].
    Send { base: String },
}

/// What is on its way, in a folder of the agent's own.
#[derive(Clone)]
pub struct Files(PathBuf);

impl Files {
    pub fn at(state: &Path) -> Result<Self, String> {
        let dir = state.join("vault-sync");
        fs::create_dir_all(state).map_err(|e| format!("{}: {e}", state.display()))?;
        private::claim(&dir)?;
        Ok(Self(dir))
    }

    pub fn incoming(&self) -> PathBuf {
        self.0.join("incoming.kdbx")
    }

    pub fn outgoing(&self) -> PathBuf {
        self.0.join("outgoing.kdbx")
    }

    pub fn memory(&self) -> PathBuf {
        self.0.join("memory")
    }

    fn pin(&self) -> PathBuf {
        self.0.join("pin")
    }
}

#[derive(Clone)]
struct Rex {
    program: String,
    server: String,
}

fn why(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines = || text.lines().map(str::trim).filter(|line| !line.is_empty());
    let error = lines().find_map(|line| line.strip_prefix("Error: "));
    let said = error
        .or_else(|| lines().next_back())
        .unwrap_or("rex failed");
    said.chars().filter(|c| !c.is_control()).take(200).collect()
}

/// A session that is there, for the forward to be in.
fn session(listed: &str) -> Option<(String, bool)> {
    let all: Value = serde_json::from_str(listed).ok()?;
    let all = all.as_array().or_else(|| all["sessions"].as_array())?;
    all.iter()
        .find_map(|one| Some((named(one)?, one["label"] == OURS)))
}

fn named(session: &Value) -> Option<String> {
    let id = session["session_id"].as_str().or(session["id"].as_str())?;
    id.starts_with("session:").then(|| id.to_owned())
}

fn address(line: &str) -> Option<String> {
    let address = line.trim().strip_prefix("http://")?.trim_end_matches('/');
    let port = address.rsplit_once(':')?.1.parse::<u16>().ok()?;
    Some(format!("127.0.0.1:{port}"))
}

impl Rex {
    fn command(&self, words: &[&str]) -> Command {
        let mut command = Command::new(&self.program);
        command.args(["--autostart=false", "-S", &self.server]);
        command.args(words).stdin(Stdio::null());
        for ours in ["REX_SESSION", "REX_BLOCK"] {
            command.env_remove(ours);
        }
        command
    }

    fn ask(&self, words: &[&str]) -> Result<String, String> {
        let did = self.command(words).output();
        let did = did.map_err(|e| format!("{}: {e}", self.program))?;
        if !did.status.success() {
            return Err(why(&did.stderr));
        }
        Ok(String::from_utf8_lossy(&did.stdout).into_owned())
    }

    /// Rex copies and forwards by way of a session only.
    fn session(&self) -> Result<Place, String> {
        let place = |id, ours| Place {
            rex: self.clone(),
            id,
            ours,
        };
        if let Some((id, ours)) = session(&self.ask(&["ls", "--json"])?) {
            return Ok(place(id, ours));
        }
        let label = json!({ "label": OURS }).to_string();
        let made = self.ask(&["api", "call", "session.create", &label])?;
        let made: Value = serde_json::from_str(&made).unwrap_or_default();
        named(&made)
            .or_else(|| named(&made["session"]))
            .map(|id| place(id, true))
            .ok_or_else(|| "rex did not say which session it made".to_owned())
    }
}

struct Place {
    rex: Rex,
    id: String,
    ours: bool,
}

/// Somebody may have opened something in it since.
fn is_empty(blocks: &str) -> bool {
    let all: Value = serde_json::from_str(blocks).unwrap_or_default();
    let all = all.as_array().or_else(|| all["blocks"].as_array());
    all.is_some_and(Vec::is_empty)
}

impl Drop for Place {
    fn drop(&mut self) {
        let blocks = || self.rex.ask(&["block", "ls", "--json", "-s", &self.id]);
        if self.ours && blocks().is_ok_and(|blocks| is_empty(&blocks)) {
            let _ = self.rex.ask(&["kill", &self.id]);
        }
    }
}

struct Forward(Child);

impl Forward {
    fn open(rex: &Rex, session: &str, port: u16) -> Result<(Self, String), String> {
        let to = format!("127.0.0.1:{port}");
        let words = ["forward", "open", "--url-only", "--session", session, &to];
        let child = rex.command(&words).stdout(Stdio::piped()).spawn();
        let mut forward = Self(child.map_err(|e| format!("{}: {e}", rex.program))?);
        let (said, hears) = mpsc::channel();
        if let Some(out) = forward.0.stdout.take() {
            thread::spawn(move || {
                // Read to its end, so the forward never writes to no one.
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    let _ = said.send(line);
                }
            });
        }
        let first = hears.recv_timeout(STARTS).ok();
        let address = first.as_deref().and_then(address);
        let address = address.ok_or("rex forward did not say where it listens")?;
        Ok((forward, address))
    }

    fn gone(&mut self) -> bool {
        !matches!(self.0.try_wait(), Ok(None))
    }
}

impl Drop for Forward {
    fn drop(&mut self) {
        // Killed at once it would leave its block in the session.
        if let (false, Some(pid)) = (self.gone(), Pid::from_raw(self.0.id().cast_signed())) {
            let _ = kill_process(pid, Signal::TERM);
        }
        let until = Instant::now() + ENDS;
        while !self.gone() && Instant::now() < until {
            thread::sleep(Duration::from_millis(50));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Way {
    proxy: Proxy,
    // Dropped in this order: the session is left empty first.
    forward: Option<Forward>,
    _place: Option<Place>,
}

struct Server {
    rex: Rex,
    port: u16,
    here: PathBuf,
    files: Files,
    way: Option<Way>,
}

fn is_this_machine(server: &str, host: &str) -> bool {
    let host = host.trim();
    server == "localhost" || (!host.is_empty() && server.eq_ignore_ascii_case(host))
}

impl Server {
    fn reach(&self) -> Result<Way, String> {
        let proxy = |address: String, pin, token| Proxy {
            address,
            pin,
            window: webxy_state::vault::WINDOW.to_owned(),
            token,
        };
        let pin_in = |path: &Path| {
            let text = fs::read_to_string(path).unwrap_or_default();
            Pin::parse(&text).ok_or_else(|| {
                format!(
                    "{} has no webxy-proxy: {STATE}/pin is not there",
                    self.rex.server
                )
            })
        };
        let host = fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
        if is_this_machine(&self.rex.server, &host) {
            let pin = pin_in(&self.here.join(webxy_state::PIN))?;
            let token = fs::read_to_string(self.here.join(webxy_state::TOKEN));
            let token = token.ok().and_then(|text| remote::token(&text));
            let token = token.ok_or("this machine's webxy-proxy has no token yet")?;
            let address = format!("127.0.0.1:{}", self.port);
            return Ok(Way {
                proxy: proxy(address, pin, token),
                forward: None,
                _place: None,
            });
        }
        let kept = self.files.pin();
        let path = |path: &Path| {
            path.to_str()
                .map(str::to_owned)
                .ok_or("a path that is not text")
        };
        let _ = fs::remove_file(&kept);
        let place = self.rex.session()?;
        self.rex.ask(&[
            "cp",
            &format!(":{STATE}/{}", webxy_state::PIN),
            &path(&kept)?,
        ])?;
        let pin = pin_in(&kept)?;
        let token = device::token(&self.here, &pin, STATE, |from, to| {
            let words = ["cp", &path(from)?, &format!(":{to}")];
            self.rex.ask(&words).map(drop)
        })?;
        let (forward, address) = Forward::open(&self.rex, &place.id, self.port)?;
        Ok(Way {
            proxy: proxy(address, pin, token),
            forward: Some(forward),
            _place: Some(place),
        })
    }

    fn ask(&mut self, method: &str, copy: &str, body: &[u8]) -> Result<Answer, String> {
        let path = format!("{PATH}?copy={copy}");
        // One that lingered may have ended unseen.
        if let Some(way) = &mut self.way {
            let ended = way.forward.as_mut().is_some_and(Forward::gone);
            if !ended {
                if let Ok(answer) = way.proxy.ask(method, &path, body, LIMITS) {
                    return Ok(answer);
                }
            }
            self.way = None;
        }
        let way = self.reach()?;
        let answer = way.proxy.ask(method, &path, body, LIMITS);
        let answer = answer.map_err(|why| {
            eprintln!("webxy-vaultd: {}: {why}", self.rex.server);
            "its webxy-proxy does not answer".to_owned()
        })?;
        self.way = Some(way);
        Ok(answer)
    }

    fn refusal(&self, answer: &Answer) -> Event {
        let server = &self.rex.server;
        match answer.status {
            407 => {
                if let Some(way) = &self.way {
                    let shut = device::shut_out(&self.here, &way.proxy.pin);
                    eprintln!("webxy-vaultd: {server}: {shut}");
                }
                Event::Refused(format!("{server} removed this device."))
            }
            404 => Event::Refused(format!(
                "The webxy-proxy on {server} is too old to keep a vault. Update it."
            )),
            413 => Event::Refused(format!("The vault is larger than {server} takes.")),
            status => Event::Away(format!("it answered {status} {}", answer.text())),
        }
    }

    fn fetch(&mut self, have: &str) -> Result<Event, String> {
        let answer = self.ask("GET", have, &[])?;
        match (answer.status, answer.header(MARK)) {
            (204, _) => Ok(Event::Same),
            (200, Some(NONE)) => Ok(Event::Empty),
            (200, Some(mark)) => {
                if webxy_way::hash(&answer.body) != mark {
                    return Err("its copy did not arrive whole".to_owned());
                }
                if !kdbx::is_sane(&answer.body) {
                    return Ok(Event::Refused(format!(
                        "What {} has is not a vault.",
                        self.rex.server
                    )));
                }
                let to = self.files.incoming();
                private::write(&to, &answer.body).map_err(|e| format!("{}: {e}", to.display()))?;
                Ok(Event::Got(mark.to_owned()))
            }
            _ => Ok(self.refusal(&answer)),
        }
    }

    fn send(&mut self, base: &str) -> Result<Event, String> {
        let from = self.files.outgoing();
        let body = fs::read(&from).map_err(|e| format!("{}: {e}", from.display()))?;
        let _ = fs::remove_file(&from);
        let answer = self.ask("PUT", base, &body)?;
        match answer.status {
            200 if answer.text() == webxy_way::hash(&body) => Ok(Event::Sent(answer.text())),
            200 => Err("what it kept is not what was sent".to_owned()),
            409 => Ok(Event::Stale),
            _ => Ok(self.refusal(&answer)),
        }
    }

    fn serve(mut self, jobs: &Receiver<Job>, tell: impl Fn(Event)) {
        let mut last = None;
        loop {
            let job = match jobs.recv_timeout(LINGERS) {
                Ok(job) => job,
                Err(RecvTimeoutError::Timeout) => {
                    self.way = None;
                    match jobs.recv() {
                        Ok(job) => job,
                        Err(_) => return,
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            };
            let did = match job {
                Job::Fetch { have } => self.fetch(&have),
                Job::Send { base } => self.send(&base),
            };
            let away = did.as_ref().err().cloned();
            if let Some(why) = away.as_ref().filter(|_| away != last) {
                eprintln!("webxy-vaultd: {}: {why}", self.rex.server);
            }
            last = away;
            tell(did.unwrap_or_else(Event::Away));
        }
    }
}

pub fn start(
    server: String,
    here: PathBuf,
    files: Files,
    tell: impl Fn(Event) + Send + 'static,
) -> Sender<Job> {
    let (tx, jobs) = mpsc::channel();
    let named = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let server = Server {
        rex: Rex {
            program: named("WEBXY_REX").unwrap_or_else(|| "rex".to_owned()),
            server,
        },
        port: webxy_state::listen().port(),
        here,
        files,
        way: None,
    };
    thread::spawn(move || server.serve(&jobs, tell));
    tx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_that_is_there_is_used() {
        let id = "session:7c9e6679-7425-40de-944b-e07fc1f90ae7";
        let listed = format!(r#"{{"sessions":[{{"session_id":"{id}","label":"fox"}}]}}"#);
        assert_eq!(session(&listed), Some((id.to_owned(), false)));
        let ours = listed.replace("fox", OURS);
        assert_eq!(session(&ours), Some((id.to_owned(), true)));
        for none in ["", "[]", "{}", r#"{"sessions":[{"session_id":"block:1"}]}"#] {
            assert_eq!(session(none), None, "{none}");
        }
    }

    #[test]
    fn a_session_is_ended_only_when_nothing_is_known_to_be_in_it() {
        assert!(is_empty("[]") && is_empty(r#"{"blocks":[]}"#));
        for held in ["", "{}", r#"[{"block_id":"block:1"}]"#] {
            assert!(!is_empty(held), "{held}");
        }
    }

    #[test]
    fn a_forward_is_reached_on_this_machine_only() {
        let there = Some("127.0.0.1:4001".to_owned());
        assert_eq!(address("http://localhost:4001/\n"), there);
        assert_eq!(address("http://127.0.0.1:4001"), there);
        for odd in ["", "http://localhost", "error: 4001", "http://a:b"] {
            assert_eq!(address(odd), None, "{odd}");
        }
    }

    #[test]
    fn the_server_itself_needs_no_rex() {
        assert!(is_this_machine("fox", "fox\n") && is_this_machine("Fox", "fox"));
        assert!(is_this_machine("localhost", "phone"));
        assert!(!is_this_machine("fox", "phone\n") && !is_this_machine("", ""));
    }
}
