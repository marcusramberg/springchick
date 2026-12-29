use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::block::{self, Event, Ids, Known, Move, Opener, Pace, Page, Report};
use crate::notes::note;

const TRUST: [&str; 2] = ["NIX_SSL_CERT_FILE", "SSL_CERT_FILE"];
const FORWARD_STARTS: Duration = Duration::from_secs(15);
const ENDS: Duration = Duration::from_secs(3);
const STEADY: Duration = Duration::from_secs(5);
/// What `rex` exits with when nothing is at the ID it was given. It is 4 when
/// no server answered.
const NOT_FOUND: i32 = 3;
pub const AWAY: &str = "This page's server is not answering: the page no longer follows its \
                        block, and where it goes is not kept. Trying again.";

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(|e| e.into_inner())
}

fn why(stderr: &str) -> String {
    let lines = || stderr.lines().map(str::trim).filter(|l| !l.is_empty());
    let error = lines().find_map(|l| l.strip_prefix("Error: "));
    let said = error.or_else(|| lines().next_back());
    let said = said.unwrap_or("rex failed").trim_end_matches(':');
    said.chars().filter(|c| !c.is_control()).take(200).collect()
}

fn end(pid: u32) {
    let _ = Command::new("kill")
        .args(["-TERM", "--", &pid.to_string()])
        .stdin(Stdio::null())
        .status();
}

#[derive(Debug)]
pub struct Fail {
    pub gone: bool,
    pub why: String,
}

impl From<String> for Fail {
    fn from(why: String) -> Self {
        Fail { gone: false, why }
    }
}

impl From<Fail> for String {
    fn from(fail: Fail) -> Self {
        fail.why
    }
}

#[derive(Clone)]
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

    pub fn like(&self, ids: Ids) -> Self {
        Rex {
            ids,
            ..self.clone()
        }
    }

    fn command(&self, line: &[String]) -> Command {
        let mut command = Command::new(&line[0]);
        command.args(&line[1..]);
        // As from a shell in the block: what it opens comes beside it.
        command.env("REX_BLOCK", &self.ids.block);
        for (name, value) in &self.trust {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        command
    }

    /// `rex` finds the session that has a block and then asks it: a block that is
    /// moved in between is not found, and is when it is asked for again.
    fn run(&self, line: &[String], input: Option<&str>) -> Result<String, Fail> {
        match self.run_once(line, input) {
            Err(fail) if fail.gone => self.run_once(line, input),
            answer => answer,
        }
    }

    fn run_once(&self, line: &[String], input: Option<&str>) -> Result<String, Fail> {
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
            let _ = stdin.write_all(input.as_bytes());
        }
        let output = child
            .wait_with_output()
            .map_err(|e| format!("{program}: {e}"))?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(Fail {
                gone: output.status.code() == Some(NOT_FOUND),
                why: why(&String::from_utf8_lossy(&output.stderr)),
            })
        }
    }

    pub fn ask(&self, method: &str) -> Result<String, Fail> {
        self.run(&block::asks(&self.program, &self.ids, method), None)
            .map_err(|fail| Fail {
                why: format!("{} did not answer {method}: {}", self.ids.block, fail.why),
                ..fail
            })
    }

    pub fn state(&self) -> Result<Page, Fail> {
        Ok(block::state(&self.ask("state")?)?)
    }

    pub fn copy(&self, from: &Path, to: &str) -> Result<(), String> {
        let from = from.to_str().ok_or("a path that is not text")?;
        self.run(&block::copies(&self.program, &self.ids, from, to), None)?;
        Ok(())
    }

    fn tell(&self, method: &str, args: &str) -> Result<String, Fail> {
        self.run(&block::tells(&self.program, &self.ids, method), Some(args))
    }

    pub fn add(&self, url: Option<&str>, opener: Opener) -> Result<Ids, String> {
        let by_rex = || {
            let answer = self.run(&block::adds(&self.program, &self.ids, url), None)?;
            block::added(&answer)
        };
        let made = match opener {
            Opener::Shell => match self.run(&block::opens(url), None) {
                Ok(answer) => block::opened(&answer),
                Err(_) => by_rex(),
            },
            Opener::Host => by_rex(),
        };
        match made {
            Ok(block) => Ok(Ids {
                block,
                ..self.ids.clone()
            }),
            Err(why) => Err(format!("no page was made beside {}: {why}", self.ids.block)),
        }
    }
}

pub struct Forward {
    rex: Rex,
    child: Child,
    port: u16,
    pub address: String,
}

fn stop(child: &mut Child) -> Option<i32> {
    let until = Instant::now() + ENDS;
    if matches!(child.try_wait(), Ok(None)) {
        end(child.id());
    }
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= until {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    child.wait().ok()?.code()
}

impl Forward {
    /// Rex ends a forward with its session. The page's own comes first: a listed
    /// one may have lost its last window, and end while the page loads.
    pub fn open(rex: &Rex, port: u16, on: Option<u16>) -> Result<Forward, String> {
        if let Some(opened) = Forward::start(rex, &rex.ids.block, port, on)? {
            return Ok(opened);
        }
        let listed = rex.run(&block::sessions(&rex.program, &rex.ids), None)?;
        for session in listed.lines() {
            if let Some(opened) = Forward::start(rex, session, port, on)? {
                return Ok(opened);
            }
        }
        Err("no session is left on its server to reach it through".to_owned())
    }

    fn start(
        rex: &Rex,
        session: &str,
        port: u16,
        on: Option<u16>,
    ) -> Result<Option<Forward>, String> {
        let line = block::forwards(&rex.program, &rex.ids, session, port, on);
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
            Some(address) => Ok(Some(Forward {
                rex: rex.clone(),
                child,
                port,
                address,
            })),
            None if stop(&mut child) == Some(NOT_FOUND) => Ok(None),
            None => Err(format!(
                "no forward to the proxy on the block's server (port {port} there): \
                 rex forward did not say where it listens"
            )),
        }
    }

    pub fn gone(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    pub fn reopen(&mut self) -> Result<(), String> {
        *self = Forward::open(&self.rex, self.port, block::loopback(&self.address))?;
        Ok(())
    }
}

impl Drop for Forward {
    fn drop(&mut self) {
        stop(&mut self.child);
    }
}

struct Mail {
    pace: Pace<(Report, u64)>,
    known: Known,
    closing: bool,
}

pub struct Reporter {
    mail: Arc<(Mutex<Mail>, Condvar)>,
    sender: JoinHandle<()>,
}

impl Reporter {
    pub fn start<F>(rex: Arc<Rex>, known: Known, missed: F) -> Reporter
    where
        F: Fn(String) + Send + 'static,
    {
        let mail = Arc::new((
            Mutex::new(Mail {
                pace: Pace::new(block::REPORT_EVERY),
                known,
                closing: false,
            }),
            Condvar::new(),
        ));
        let sent = mail.clone();
        let sender = std::thread::spawn(move || {
            let (lock, wake) = &*sent;
            let send = |(report, base): &(Report, u64)| rex.tell("report", &report.json(*base));
            let mut mail = held(lock);
            loop {
                if mail.closing {
                    let last = mail.pace.last();
                    drop(mail);
                    if let Some(Err(Fail { gone: false, why })) = last.map(|last| send(&last)) {
                        let block = &rex.ids.block;
                        note!("webxy: {block} was not told where its page was at the end: {why}");
                    }
                    return;
                }
                if let Some(report) = mail.pace.due(Instant::now()) {
                    drop(mail);
                    let answer = send(&report);
                    mail = held(lock);
                    match answer {
                        Ok(answer) => {
                            mail.pace.taken();
                            if let Some(url) = mail.known.answered(&answer) {
                                missed(url);
                            }
                        }
                        Err(Fail { gone, why }) => {
                            if mail.pace.failed(report, Instant::now()) && !gone {
                                let block = &rex.ids.block;
                                note!(
                                    "webxy: {block} was not told where its page is: {why}; \
                                     trying again"
                                );
                            }
                        }
                    }
                    continue;
                }
                mail = match mail.pace.wait(Instant::now()) {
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
        let mut mail = held(&self.mail.0);
        let base = mail.known.revision();
        mail.pace.offer((report, base));
        self.mail.1.notify_all();
    }

    pub fn asked(&self, revision: Option<u64>) -> bool {
        held(&self.mail.0).known.asked(revision)
    }

    pub fn changed(&self, revision: u64, url: &str) {
        let known = &mut held(&self.mail.0).known;
        known.changed(revision, url, Instant::now());
    }

    pub fn looks(&self) -> bool {
        let mut mail = held(&self.mail.0);
        let reporting = mail.pace.reporting();
        mail.known.looks(reporting, Instant::now())
    }

    pub fn looked(&self, page: &Page) -> Option<Move> {
        let mut mail = held(&self.mail.0);
        let reporting = mail.pace.reporting();
        mail.known.looked(page, reporting, Instant::now())
    }

    pub fn close(&self) {
        held(&self.mail.0).closing = true;
        self.mail.1.notify_all();
    }

    pub fn join(self, until: Instant) {
        while !self.sender.is_finished() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

pub enum News {
    Event(Event),
    Server(String),
}

pub struct Follower {
    stop: Arc<AtomicBool>,
    pid: Arc<Mutex<Option<u32>>>,
}

impl Follower {
    pub fn start<F>(rex: Arc<Rex>, news: F) -> Follower
    where
        F: Fn(News) + Send + Sync + 'static,
    {
        Self::steady(rex, news, STEADY)
    }

    fn steady<F>(rex: Arc<Rex>, news: F, steady: Duration) -> Follower
    where
        F: Fn(News) + Send + Sync + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let pid = Arc::new(Mutex::new(None));
        let (stopped, running) = (stop.clone(), pid.clone());
        std::thread::spawn(move || follow(&rex, Arc::new(news), steady, &stopped, &running));
        Follower { stop, pid }
    }
}

impl Drop for Follower {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Held while the signal goes, so the id is still that process's.
        let pid = held(&self.pid);
        if let Some(pid) = *pid {
            end(pid);
        }
    }
}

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
    steady: Duration,
    stop: &Arc<AtomicBool>,
    running: &Mutex<Option<u32>>,
) {
    let line = block::follows(&rex.program, &rex.ids);
    let run = Arc::new(AtomicU64::new(0));
    let away = Arc::new(AtomicBool::new(false));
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
                let lasts = (run.clone(), away.clone(), news.clone(), stop.clone());
                std::thread::spawn(move || {
                    let (run, away, news, stop) = lasts;
                    if rest(steady, &stop) && run.load(Ordering::Relaxed) == this {
                        away.store(false, Ordering::Relaxed);
                        news(News::Server(String::new()));
                    }
                });
                if let Some(out) = child.stdout.take() {
                    let lines = BufReader::new(out).lines().map_while(Result::ok);
                    for event in lines.filter_map(|line| block::event(&line)) {
                        news(News::Event(event));
                    }
                }
                run.fetch_add(1, Ordering::Relaxed);
                let mut running = held(running);
                if matches!(child.try_wait(), Ok(None)) {
                    end(child.id());
                }
                let _ = child.wait();
                *running = None;
            }
            Err(e) if !away.load(Ordering::Relaxed) => note!("webxy: {}: {e}", line[0]),
            Err(_) => {}
        }
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if began.elapsed() >= steady {
            tries = 0;
        }
        if !away.swap(true, Ordering::Relaxed) {
            let server = rex.ids.server.as_deref().unwrap_or(block::REX);
            note!("webxy: the events of {server} ended; looking for it again");
            news(News::Server(AWAY.to_owned()));
        }
        if !rest(block::backoff(tries), stop) {
            return;
        }
        tries += 1;
    }
}

#[cfg(test)]
pub(crate) mod tests {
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

    #[test]
    fn what_a_page_runs_says_it_is_from_the_page_s_block() {
        let (rex, dir) = stand_in("identity");
        let command = rex.command(&block::opens(None));
        let block = Some(rex.ids.block.as_ref());
        assert!(command
            .get_envs()
            .any(|set| set == ("REX_BLOCK".as_ref(), block)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_new_page_is_made_once_and_by_rex_only_when_springchick_made_none() {
        let (mut rex, dir) = stand_in("adds");
        let path = std::env::var("PATH").unwrap();
        rex.trust = vec![("PATH", Some(format!("{}:{path}", dir.display()).into()))];
        let made = |by: &str| format!("block:{by}f8fad5b-d9cb-469f-a165-70867728950e");
        let answer = format!(r#"{{"block_ids": ["{}"]}}"#, made("2"));
        std::fs::write(dir.join("answer"), answer).unwrap();
        // By a child: a program this process wrote does not run ("text file busy")
        // while another test's fork has it open still.
        let springchick = |does: &str| {
            let write = format!("echo '#!/bin/sh\n{does}' >springchick && chmod +x springchick");
            let mut child = Command::new("sh");
            let wrote = child.args(["-c", &write]).current_dir(&dir).status();
            assert!(wrote.unwrap().success());
        };
        let asked = || std::fs::read_to_string(dir.join("told")).unwrap_or_default();

        springchick(&format!("echo ok {}", made("1")));
        assert_eq!(rex.add(None, Opener::Shell).unwrap().block, made("1"));
        springchick("echo ok");
        assert!(rex.add(None, Opener::Shell).is_err());
        assert_eq!(asked(), "", "it may have made one");

        springchick("exit 1");
        assert_eq!(rex.add(None, Opener::Shell).unwrap().block, made("2"));
        assert_eq!(asked().lines().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    pub(crate) fn stand_in(name: &str) -> (Rex, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("webxy-rex-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let rex = Rex {
            program: concat!(env!("CARGO_MANIFEST_DIR"), "/tests/rex.sh").to_owned(),
            ids: Ids {
                block: "block:0f8fad5b-d9cb-469f-a165-70867728950e".to_owned(),
                server: Some(dir.to_str().unwrap().to_owned()),
            },
            trust: Vec::new(),
        };
        (rex, dir)
    }

    #[test]
    fn a_block_that_is_nowhere_is_told_from_one_whose_server_or_plugin_is_away() {
        let (rex, dir) = stand_in("gone");
        let fails = |file: &str, says: &str| {
            std::fs::write(dir.join(file), says).unwrap();
            let fail = rex.state().unwrap_err();
            std::fs::remove_file(dir.join(file)).unwrap();
            fail.gone
        };
        assert!(fails("gone", &rex.ids.block));
        assert!(!fails("away", ""));
        assert!(!fails("refuse", "the plugin crashed"));
        assert!(!fails("answer", "no page"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_block_that_is_between_two_sessions_when_it_is_asked_for_is_not_gone() {
        let (rex, dir) = stand_in("between");
        let says = |file: &str, text: &str| std::fs::write(dir.join(file), text).unwrap();
        says("answer", r#"{"url":"https://a.example/","revision":3}"#);
        says("between", "");
        assert_eq!(rex.state().unwrap().revision, 3);
        says("between", "");
        rex.tell("report", "{}").unwrap();
        assert!(!dir.join("between").exists());
        std::fs::remove_dir_all(&dir).unwrap();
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
        let mut forward = Forward::open(&rex, 7298, None).unwrap();
        assert_eq!(forward.address, "127.0.0.1:41000");
        assert!(!forward.gone());

        forward.child.kill().unwrap();
        assert!(ended(&mut forward));
        std::fs::write(dir.join("port"), "42000").unwrap();
        forward.reopen().unwrap();
        assert!(!forward.gone());
        assert_eq!(forward.address, "127.0.0.1:41000");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_forward_ends_with_the_host_that_holds_it() {
        let (rex, dir) = stand_in("held");
        std::fs::write(dir.join("port"), "41000").unwrap();
        let forward = Forward::open(&rex, 7298, None).unwrap();
        let process = std::path::PathBuf::from(format!("/proc/{}", forward.child.id()));
        assert!(process.exists());
        drop(forward);
        assert!(!process.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_forward_is_opened_in_its_pages_session_or_else_in_any_its_server_has() {
        let (rex, dir) = stand_in("sessions");
        let own = &rex.ids.block;
        let says = |file: &str, text: &str| std::fs::write(dir.join(file), text).unwrap();
        let opens = || {
            says("told", "");
            let opened = Forward::open(&rex, 7298, None).map(|forward| forward.address.clone());
            (opened, std::fs::read_to_string(dir.join("told")).unwrap())
        };
        let address = || Ok("127.0.0.1:41000".to_owned());
        let asks_its_own = format!("forward {own}\n");
        says("port", "41000");
        says("sessions", "session:ended\nsession:there\nsession:other\n");
        assert_eq!(opens(), (address(), asks_its_own.clone()));

        says("gone", &format!("{own}\nsession:ended"));
        let told = asks_its_own.clone() + "ls\nforward session:ended\nforward session:there\n";
        assert_eq!(opens(), (address(), told));

        says("sessions", "session:ended\n");
        assert!(opens().0.unwrap_err().contains("no session"));

        says("away", "");
        let (away, told) = opens();
        assert!(!away.unwrap_err().contains("no session"));
        assert_eq!(told, asks_its_own);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    pub(crate) fn until(what: &str, mut there: impl FnMut() -> bool) {
        let until = Instant::now() + Duration::from_secs(20);
        while !there() {
            assert!(Instant::now() < until, "waited for nothing: {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn at(url: &str) -> Report {
        Report {
            url: url.to_owned(),
            title: String::new(),
            session: String::new(),
        }
    }

    pub(crate) fn reported(dir: &std::path::Path) -> Vec<(String, u64)> {
        let told = std::fs::read_to_string(dir.join("told")).unwrap_or_default();
        told.split_inclusive('\n')
            .filter(|line| line.ends_with('\n'))
            .filter_map(|line| line.strip_prefix("report "))
            .map(|args| {
                let args: serde_json::Value = serde_json::from_str(args).unwrap();
                let url = args["url"].as_str().unwrap().to_owned();
                (url, args["base"].as_u64().unwrap())
            })
            .collect()
    }

    fn known(reporter: &Reporter) -> u64 {
        held(&reporter.mail.0).known.revision()
    }

    fn waits(reporter: &Reporter) -> bool {
        let mail = held(&reporter.mail.0);
        mail.pace.wait(Instant::now()).is_some()
    }

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(20)
    }

    #[test]
    fn a_report_says_which_revision_it_is_based_on() {
        let (rex, dir) = stand_in("base");
        std::fs::write(dir.join("answer"), r#"{"revision":8}"#).unwrap();
        let reporter = Reporter::start(Arc::new(rex), Known::at(3), |url| panic!("sent to {url}"));
        reporter.offer(at("https://a.example/"));
        until("the answer", || known(&reporter) == 8);
        reporter.offer(at("https://b.example/"));
        reporter.close();
        reporter.join(soon());
        let all = [("a", 3), ("b", 8)];
        let all = all.map(|(name, base)| (format!("https://{name}.example/"), base));
        assert_eq!(reported(&dir), all);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_report_made_before_an_event_keeps_the_revision_it_was_based_on() {
        let (rex, dir) = stand_in("before");
        std::fs::write(dir.join("answer"), r#"{"revision":8}"#).unwrap();
        let reporter = Reporter::start(Arc::new(rex), Known::at(8), |url| panic!("sent to {url}"));
        reporter.offer(at("https://a.example/"));
        until("the first", || reported(&dir).len() == 1);
        reporter.offer(at("https://b.example/"));
        assert!(reporter.asked(Some(9)));
        reporter.close();
        reporter.join(soon());
        let all = ["a", "b"].map(|name| (format!("https://{name}.example/"), 8));
        assert_eq!(reported(&dir), all);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_report_that_was_refused_is_sent_again() {
        let (rex, dir) = stand_in("again");
        std::fs::write(dir.join("answer"), r#"{"revision":4}"#).unwrap();
        std::fs::write(dir.join("refuse"), "no server").unwrap();
        let reporter = Reporter::start(Arc::new(rex), Known::at(3), |url| panic!("sent to {url}"));
        reporter.offer(at("https://a.example/"));
        until("the refusal", || {
            !reported(&dir).is_empty() && waits(&reporter)
        });
        std::fs::remove_file(dir.join("refuse")).unwrap();
        until("the second try", || known(&reporter) == 4);
        assert!(!waits(&reporter));
        let one = ("https://a.example/".to_owned(), 3);
        let all = reported(&dir);
        assert!(all.len() >= 2 && all.iter().all(|report| *report == one));
        reporter.close();
        reporter.join(soon());
        assert_eq!(reported(&dir).len(), all.len());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_stale_report_sends_the_window_where_the_block_was_asked_to_go() {
        let (rex, dir) = stand_in("stale");
        let answer = r#"{"revision":6,"stale":true,"url":"https://b.example/"}"#;
        std::fs::write(dir.join("answer"), answer).unwrap();
        let (sent, went) = mpsc::channel();
        let reporter = Reporter::start(Arc::new(rex), Known::at(3), move |url| {
            sent.send(url).unwrap();
        });
        reporter.offer(at("https://a.example/"));
        let to = went.recv_timeout(Duration::from_secs(20)).unwrap();
        assert_eq!(to, "https://b.example/");
        reporter.offer(at("https://b.example/"));
        until("the next", || reported(&dir).len() == 2);
        assert_eq!(reported(&dir)[1].1, 6);
        reporter.close();
        reporter.join(soon());
        assert!(went.try_recv().is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_window_that_closes_has_its_last_report_tried_once_and_not_waited_on_for_long() {
        let (rex, dir) = stand_in("last");
        std::fs::write(dir.join("refuse"), "no server").unwrap();
        let rex = Arc::new(rex);
        let started = || Reporter::start(rex.clone(), Known::at(3), |_| {});
        let reporter = started();
        reporter.offer(at("https://a.example/"));
        until("the refusal", || {
            !reported(&dir).is_empty() && waits(&reporter)
        });
        let tried = reported(&dir).len();
        reporter.close();
        until("the last try", || reporter.sender.is_finished());
        assert_eq!(reported(&dir).len(), tried + 1);

        std::fs::write(dir.join("slow"), "3").unwrap();
        let before = reported(&dir).len();
        let reporter = started();
        reporter.offer(at("https://b.example/"));
        until("the report", || reported(&dir).len() > before);
        reporter.close();
        let began = Instant::now();
        reporter.join(began + Duration::from_millis(100));
        assert!(began.elapsed() < Duration::from_secs(2));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_servers_events_are_followed_again_when_they_end_and_not_when_stopped() {
        let (rex, dir) = stand_in("events");
        let block = rex.ids.block.clone();
        let line = format!(
            r#"{{"type":"block_event","payload":{{"block_id":"{block}","creator_name":"{}","name":"navigate_asked","payload":{{"url":"https://a.example/","revision":4}}}}}}"#,
            block::CREATOR
        );
        std::fs::write(dir.join("events"), format!("not an event\n{line}\n")).unwrap();
        let (says, said) = mpsc::channel();
        let says = Mutex::new(says);
        let follower = Follower::steady(
            Arc::new(rex),
            move |news| drop(held(&says).send(news)),
            Duration::from_millis(200),
        );
        let next = || match said.recv_timeout(Duration::from_secs(20)).unwrap() {
            News::Event(Event::Go {
                block: of,
                url,
                revision,
            }) => {
                assert_eq!((of, revision), (block.clone(), Some(4)));
                url
            }
            News::Event(_) => "another event".to_owned(),
            News::Server(text) => text,
        };
        assert_eq!(next(), "https://a.example/");
        assert_eq!(next(), AWAY);
        assert_eq!(next(), "https://a.example/");
        until("the second end", || held(&follower.pid).is_none());
        std::fs::write(dir.join("stay"), "").unwrap();
        assert_eq!(next(), "https://a.example/");
        assert_eq!(next(), "");

        let running = follower.pid.clone();
        drop(follower);
        until("the end of rex", || held(&running).is_none());
        let end = said.recv_timeout(Duration::from_secs(20)).err();
        assert_eq!(end, Some(mpsc::RecvTimeoutError::Disconnected));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_server_first_heard_is_said_to_answer_as_one_that_is_back() {
        let (rex, dir) = stand_in("first");
        std::fs::write(dir.join("stay"), "").unwrap();
        let (says, said) = mpsc::channel();
        let says = Mutex::new(says);
        let _follower = Follower::steady(
            Arc::new(rex),
            move |news| drop(held(&says).send(news)),
            Duration::from_millis(200),
        );
        let first = said.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(matches!(first, News::Server(text) if text.is_empty()));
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
