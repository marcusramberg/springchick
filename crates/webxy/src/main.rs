#![forbid(unsafe_code)]
// They panic when no one is left to read, and a host that ends that way
// loses the site storage it has out.
#![deny(clippy::print_stdout, clippy::print_stderr)]

mod block;
mod chrome;
mod folder;
mod host;
mod kept;
mod link;
mod notes;
mod pip;
mod vault;
mod wire;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};
use webkit::prelude::*;

use notes::note;
use sc_rex::page;
use sc_rex::verbs::{self, Unmade};
use webxy_way::remote::{self, Proxy};
use webxy_way::{device, private, Pin, Relay};

use webxy_state::{HEX64, NO_CERTIFICATE};

const USAGE: &str = "\
usage: webxy [--window] [--proxy HOST:PORT] [--token TOKEN] [--pin PIN]
             [--take] [ADDRESS]
       webxy --block block:ID [--server ENDPOINT]

A browser window whose cookies and site storage are kept by a webxy-proxy.
One machine at a time has what sites store. On springchick it is a page of
the workspace's Rex session, which is back after a restart. Where none runs,
it is a page of the session of the Rex terminal it is typed in.

  --window   open a window that no session keeps. --proxy, --token, --pin,
             --take and $WEBXY_PROXY do so too, as does webxy where no page
             can be made.
  --proxy    the profile's webxy-proxy (default: $WEBXY_PROXY, or
             127.0.0.1:7298). With neither given, a proxy is started on this
             machine if none runs here, and left running.
  --token    this machine's token for a proxy on another one (default:
             $WEBXY_TOKEN). `webxy-proxy device add NAME` there prints it.
             Prefer $WEBXY_TOKEN: other users can read a command line.
  --pin      that proxy's pin (default: $WEBXY_PIN), printed with the token.
             Give it whenever you give the token.
  --take     take the site storage from a window that has it on another
             machine. What that window stored since it opened is lost.
  --block    be the window of this web block of a Rex server. --window,
             --proxy, --token, --pin, --take and an address do not go
             with it.
  --server   the block's Rex server (default: $REX_SERVER, or rex's own).
             The rex that is run is $WEBXY_REX, or the one on PATH.
";

const DATA: &str = "WEBXY_DATA";
const TOKEN: &str = "WEBXY_TOKEN";
const PIN: &str = "WEBXY_PIN";
const WINDOW: &str = "WEBXY_WINDOW";
const VERSION: &str = "x-storage-version";
const ENGINE: &str = "x-storage-engine";
const HOLD_EVERY: u32 = 30;
/// A hold is asked from the main loop, which must not stand still for long.
const HOLD_PATIENCE: Duration = Duration::from_secs(5);
const ENGINE_ENDS: Duration = Duration::from_secs(30);
const ENGINE_TOLD: Duration = Duration::from_secs(5);
const ENGINE_KILLED: Duration = Duration::from_secs(5);
const PUT_TRIES: u32 = 3;
const PUT_AGAIN: Duration = Duration::from_secs(3);
const WATCH_EVERY: u32 = 5;
/// GTK's Vulkan renderer cannot take the buffers the engine draws a page
/// into, so it reads every frame back and uploads it again.
const GTK_RENDERER: &str = "GSK_RENDERER";

/// Past this the engine ends a page's process, and the page with it.
const PAGE_MEMORY_MIB: u32 = 4096;

const REX_ANSWERS: Duration = Duration::from_secs(5);
const HOST_IDLE: Duration = Duration::from_secs(10);
const LAST_WORDS: Duration = Duration::from_secs(1);
const LAST_REPORTS: Duration = Duration::from_secs(10);
const SIGHUP: i32 = 1;
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;

const HOME: &str = "about:blank";
const LOCAL: &str = webxy_state::LISTEN;

const AROUND_PROXY: &[&str] = &[];

struct Args {
    proxy: String,
    local: bool,
    take: bool,
    token: Option<String>,
    pin: Option<String>,
    address: Option<String>,
    block: Option<block::Ids>,
    page: bool,
}

fn proxy_address(given: &str) -> Result<String, String> {
    let bad = |why: &str| Err(format!("the proxy {given}: {why}"));
    let rest = match given.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => rest,
        Some(_) => return bad("a proxy is named as HOST:PORT"),
        None => given,
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.contains('@') {
        return bad("a name and a password do not go in the address; the token is $WEBXY_TOKEN");
    }
    let port = rest
        .rsplit_once(':')
        .filter(|(host, _)| !host.is_empty() && !host.contains(['/', '?', '#', ' ']))
        .and_then(|(_, port)| port.parse::<u16>().ok());
    if port.is_none() {
        return bad("is not HOST:PORT");
    }
    Ok(rest.to_owned())
}

fn parse(
    mut it: impl Iterator<Item = String>,
    named: Option<String>,
    server: Option<String>,
) -> Result<Args, String> {
    let named = named.filter(|p| !p.is_empty());
    let mut out = Args {
        local: named.is_none(),
        proxy: named.unwrap_or_else(|| LOCAL.to_owned()),
        take: false,
        token: None,
        pin: None,
        address: None,
        block: None,
        page: false,
    };
    let (mut block, mut on, mut plain) = (None, None, None);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--window" => {
                plain.get_or_insert("--window");
            }
            "--proxy" => {
                out.proxy = it.next().ok_or("--proxy needs a value")?;
                out.local = false;
                plain.get_or_insert("--proxy");
            }
            "--token" => {
                out.token = Some(it.next().ok_or("--token needs a value")?);
                plain.get_or_insert("--token");
            }
            "--pin" => {
                out.pin = Some(it.next().ok_or("--pin needs a value")?);
                plain.get_or_insert("--pin");
            }
            "--take" => {
                out.take = true;
                plain.get_or_insert("--take");
            }
            "--block" => block = Some(it.next().ok_or("--block needs a value")?),
            "--server" => on = Some(it.next().ok_or("--server needs a value")?),
            "-h" | "--help" => return Err(String::new()),
            other if other.starts_with('-') => return Err(format!("unknown argument {other}")),
            other => out.address = Some(other.to_owned()),
        }
    }
    let Some(block) = block else {
        if on.is_some() {
            return Err("--server goes with --block".to_owned());
        }
        out.page = out.local && plain.is_none();
        out.proxy = proxy_address(&out.proxy)?;
        return Ok(out);
    };
    if let Some(plain) = plain.or(out.address.is_some().then_some("an address")) {
        return Err(format!("{plain} does not go with --block"));
    }
    let ids = block::Ids {
        block: block::id(&block).ok_or("--block takes block:UUID")?,
        server: on.or(server).filter(|server| !server.is_empty()),
    };
    if !ids.sound() {
        return Err("--server takes a Rex server's address".to_owned());
    }
    out.block = Some(ids);
    Ok(out)
}

fn args() -> Result<Args, String> {
    parse(
        std::env::args().skip(1),
        std::env::var("WEBXY_PROXY").ok(),
        std::env::var(block::SERVER_ENV).ok(),
    )
}

fn window_args(proxy: &str) -> Vec<String> {
    vec!["--proxy".to_owned(), proxy.to_owned()]
}

fn host_args(args: &Args) -> Vec<String> {
    let mut out = Vec::new();
    let mut flag = |name: &str, value: &str| out.extend([name.to_owned(), value.to_owned()]);
    match &args.block {
        Some(ids) => {
            flag("--block", &ids.block);
            if let Some(server) = &ids.server {
                flag("--server", server);
            }
        }
        None => {
            if !args.local {
                flag("--proxy", &args.proxy);
            }
            if args.take {
                out.push("--take".to_owned());
            }
        }
    }
    out
}

fn name(text: &str) -> String {
    text.trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn window_name(host: &str, pid: u32) -> String {
    let pid = pid.to_string();
    let host: String = name(host).chars().take(64 - 1 - pid.len()).collect();
    format!("{host}-{pid}")
}

fn holder() -> String {
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    window_name(&host, std::process::id())
}

struct Secret {
    token: String,
    pin: Pin,
    here: bool,
}

fn given(arg: &Option<String>, name: &str) -> Option<String> {
    let named = || std::env::var(name).ok().filter(|value| !value.is_empty());
    arg.clone().or_else(named)
}

fn pair(
    token: Option<String>,
    pin: Option<String>,
    address: &str,
) -> Result<Option<(String, Pin)>, String> {
    match (token, pin) {
        (Some(token), Some(pin)) => {
            let token = remote::token(&token).ok_or(format!("the token is not {HEX64}"))?;
            let pin = Pin::parse(&pin).ok_or(format!("the pin is not {HEX64}"))?;
            Ok(Some((token, pin)))
        }
        (Some(_), None) => Err(format!(
            "a token for the proxy at {address} and no pin. `webxy-proxy device add NAME` on \
             its machine prints both; give the pin with $WEBXY_PIN or --pin"
        )),
        (None, Some(_)) => Err(format!(
            "a pin for the proxy at {address} and no token; give the token with \
             $WEBXY_TOKEN or --token"
        )),
        (None, None) => Ok(None),
    }
}

fn secret(args: &Args, started: bool) -> Result<Secret, String> {
    let dir = webxy_state::dir();
    let given = pair(
        given(&args.token, TOKEN),
        given(&args.pin, PIN),
        &args.proxy,
    )?;
    if let Some((token, pin)) = given {
        let here = false;
        return Ok(Secret { token, pin, here });
    }
    let until = Instant::now() + Duration::from_secs(if started { 5 } else { 0 });
    loop {
        let kept = |name: &str| std::fs::read_to_string(dir.join(name)).ok();
        let token = kept(webxy_state::TOKEN).and_then(|t| remote::token(&t));
        let pin = kept(webxy_state::PIN).and_then(|p| Pin::parse(&p));
        if let (Some(token), Some(pin)) = (token, pin) {
            let here = true;
            return Ok(Secret { token, pin, here });
        }
        if Instant::now() >= until {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(format!(
        "no token and pin for the proxy at {}. If it is on another machine, run \
         `webxy-proxy device add NAME` there and give what it prints with $WEBXY_TOKEN and \
         $WEBXY_PIN. This machine's own are not in {}",
        args.proxy,
        dir.display()
    ))
}

fn start_local(dir: &Path) -> Result<(), String> {
    let beside = std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name("webxy-proxy"))
        .filter(|path| path.exists());
    let program = beside.unwrap_or_else(|| PathBuf::from("webxy-proxy"));
    let log = dir.join("proxy.log");
    let to = private::create(&log).map_err(|e| format!("{}: {e}", log.display()))?;
    Command::new(&program)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(to)
        .process_group(0)
        .spawn()
        .map_err(|e| format!("{}: {e}", program.display()))?;
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if TcpStream::connect(LOCAL).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(format!(
        "this machine's proxy did not start; see {}",
        log.display()
    ))
}

fn certificate(pem: String, from: &str) -> Result<String, String> {
    if webxy_state::certificate(&pem) {
        Ok(pem)
    } else {
        Err(format!("{from} {NO_CERTIFICATE}"))
    }
}

fn authority(proxy: &Proxy, here: bool) -> Result<String, String> {
    if here {
        let path = webxy_state::dir().join(webxy_state::AUTHORITY);
        let pem = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        return certificate(pem, &path.display().to_string());
    }
    let answer = proxy.ask("GET", "/ca.pem", &[], remote::PATIENT)?;
    match answer.status {
        200 => certificate(
            String::from_utf8_lossy(&answer.body).into_owned(),
            &proxy.address,
        ),
        407 => Err(format!("{}: {}", proxy.address, remote::REFUSED)),
        _ => Err(format!("{} {}", proxy.address, remote::NOT_A_PROXY)),
    }
}

/// The engine's network process reads its trusted authorities from these.
fn trust(pem: &str, work: &Path) -> Result<(), String> {
    let path = work.join("ca.pem");
    private::write(&path, pem.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    std::env::set_var("NIX_SSL_CERT_FILE", &path);
    std::env::set_var("SSL_CERT_FILE", &path);
    Ok(())
}

fn group_of(stat: &str) -> Option<u32> {
    let after = &stat[stat.rfind(')')? + 1..];
    after.split_whitespace().nth(2)?.parse().ok()
}

fn group_lives(group: u32) -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    entries.flatten().any(|entry| {
        std::fs::read_to_string(entry.path().join("stat"))
            .ok()
            .and_then(|stat| group_of(&stat))
            == Some(group)
    })
}

/// A child that ended and is not reaped stays in its group.
fn gone_within(child: &mut Child, group: u32, patience: Duration) -> bool {
    let until = Instant::now() + patience;
    loop {
        let _ = child.try_wait();
        if !group_lives(group) {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn signal(group: u32, name: &str) {
    let _ = Command::new("kill")
        .args([&format!("-{name}"), "--", &format!("-{group}")])
        .stdin(Stdio::null())
        .status();
}

struct Patience {
    ends: Duration,
    told: Duration,
    killed: Duration,
}

fn engine_ended(child: &mut Child, group: u32, patience: &Patience) -> bool {
    if gone_within(child, group, patience.ends) {
        return true;
    }
    note!("webxy: the engine is still running; asking it to end");
    signal(group, "TERM");
    if gone_within(child, group, patience.told) {
        return true;
    }
    note!("webxy: the engine did not end when asked; killing it");
    signal(group, "KILL");
    gone_within(child, group, patience.killed)
}

fn pid_of(folder: &str) -> Option<u32> {
    folder.rsplit_once('-')?.1.parse().ok()
}

fn is_keeper(exe: &str, environ: &[u8]) -> bool {
    let exe = exe.trim_end_matches(" (deleted)");
    let program = exe.rsplit('/').next().unwrap_or(exe);
    let draws = environ
        .split(|byte| *byte == 0)
        .any(|var| var.starts_with(b"WEBXY_DATA="));
    program.contains("webxy") && !program.contains("webxy-proxy") && !draws
}

fn keeper_lives(pid: u32) -> bool {
    let process = PathBuf::from(format!("/proc/{pid}"));
    let (Ok(exe), Ok(environ)) = (
        std::fs::read_link(process.join("exe")),
        std::fs::read(process.join("environ")),
    ) else {
        return false;
    };
    is_keeper(&exe.to_string_lossy(), &environ)
}

fn sweep(base: &Path, key: &str) -> Vec<(PathBuf, u64)> {
    let mut offered = Vec::new();
    let Ok(entries) = std::fs::read_dir(base) else {
        return offered;
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let Some(pid) = entry.file_name().to_str().and_then(pid_of) else {
            continue;
        };
        let engine = std::fs::read_to_string(entry.path().join("group"))
            .ok()
            .and_then(|group| group.trim().parse().ok());
        let in_use = keeper_lives(pid) || engine.is_some_and(group_lives);
        let mark = std::fs::read_to_string(entry.path().join(kept::MARK)).ok();
        let mark = mark.as_deref().and_then(kept::Mark::read);
        match kept::left(mark.as_ref(), key, in_use) {
            kept::Left::Stays => {}
            kept::Left::Removed => drop(std::fs::remove_dir_all(entry.path())),
            kept::Left::Offered(version) => offered.push((entry.path(), version)),
        }
    }
    offered
}

fn offer_back(way: &mut Way, left: Vec<(PathBuf, u64)>) {
    for (folder, version) in left {
        let taken = Taken {
            version,
            data: folder.join("data"),
            wrote: String::new(),
        };
        let name = folder.display();
        match put_back(way, &taken, 1, PUT_AGAIN) {
            kept::Put::Done => {
                note!("webxy: what sites stored in windows that ended badly ({name}) was kept after all");
                release(way);
            }
            kept::Put::Refused(why) => {
                note!("webxy: what sites stored in windows that ended badly ({name}) is dropped: {why}");
            }
            kept::Put::Held(who) => {
                note!("webxy: {name} is not put back while {who} has the storage");
                continue;
            }
            kept::Put::Failed(why) => {
                note!("webxy: {name} could not be put back yet: {why}");
                continue;
            }
        }
        let _ = std::fs::remove_dir_all(&folder);
    }
}

struct Taken {
    version: u64,
    data: PathBuf,
    wrote: String,
}

fn engine() -> String {
    use webkit::functions::{major_version, micro_version, minor_version};
    kept::engine_name([major_version(), minor_version(), micro_version()])
}

fn not_taken(status: u16, text: &str) -> String {
    match status {
        409 => format!(
            "Site storage is in use by {}.",
            text.trim_start_matches("held ")
        ),
        407 => kept::sentence(remote::REFUSED),
        500 => "The proxy could not read the site storage it keeps.".to_owned(),
        _ => "This proxy keeps no site storage.".to_owned(),
    }
}

fn release(way: &mut Way) {
    let _ = way.ask("POST", "/storage/release", &[], HOLD_PATIENCE);
}

fn take(way: &mut Way, force: bool, work: &Path) -> Result<Taken, String> {
    let force = if force { "?force=1" } else { "" };
    let answer = way.ask(
        "POST",
        &format!("/storage/take{force}"),
        &[],
        remote::PATIENT,
    );
    let answer = match answer {
        Ok(answer) => answer,
        Err(why) => {
            release(way);
            return Err(format!("The site storage did not arrive ({why})."));
        }
    };
    if answer.status != 200 {
        return Err(not_taken(answer.status, &answer.text()));
    }
    let data = work.join("data");
    let unpacked = answer
        .header(VERSION)
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| "The proxy did not say which storage it sent.".to_owned())
        .and_then(|version| {
            folder::unpack(&answer.body, &data)
                .map(|()| Taken {
                    version,
                    data: data.clone(),
                    wrote: answer.header(ENGINE).unwrap_or_default().to_owned(),
                })
                .map_err(|e| format!("The site storage could not be unpacked ({e})."))
        });
    if unpacked.is_err() {
        release(way);
        let _ = std::fs::remove_dir_all(&data);
    }
    unpacked
}

fn put_back(way: &mut Way, taken: &Taken, mut tries: u32, again: Duration) -> kept::Put {
    let packed = match folder::pack(&taken.data) {
        Ok(packed) => packed,
        Err(why) => return kept::Put::Refused(format!("it cannot be packed ({why})")),
    };
    let path = format!("/storage?base={}&engine={}", taken.version, engine());
    loop {
        let answer = way.ask("PUT", &path, &packed, remote::PATIENT);
        match kept::put(answer.map(|answer| (answer.status, answer.text()))) {
            kept::Put::Failed(why) if tries > 1 => {
                note!("webxy: the site storage was not put back ({why}); trying again");
                std::thread::sleep(again);
                tries -= 1;
            }
            put => return put,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Folder {
    Removed,
    Left,
}

fn put_away(way: &mut Way, taken: &Taken, lost: bool, ended: bool, work: &Path) -> Folder {
    if lost {
        return Folder::Removed;
    }
    if !ended {
        note!(
            "webxy: the engine did not end, so what sites stored in these windows was not \
             put back; it is left in {} for the next webxy to put back",
            work.display()
        );
        release(way);
        return Folder::Left;
    }
    let put = put_back(way, taken, PUT_TRIES, PUT_AGAIN);
    release(way);
    match put {
        kept::Put::Done => Folder::Removed,
        kept::Put::Refused(why) => {
            note!("webxy: what sites stored in these windows was not kept: {why}");
            Folder::Removed
        }
        kept::Put::Held(who) => {
            note!("webxy: what sites stored in these windows was not kept: {who} took the storage");
            Folder::Removed
        }
        kept::Put::Failed(why) => {
            note!(
                "webxy: what sites stored in these windows could not be put back ({why}); it \
                 is left in {} for the next webxy to put back",
                work.display()
            );
            Folder::Left
        }
    }
}

enum Msg {
    Asked(wire::Request, UnixStream),
    Hung(wire::Window),
    Said(wire::Said),
    News(Option<String>, link::News),
    Missed(wire::Window, String),
    Looked(wire::Window, u64, Result<block::Page, link::Fail>),
    Added(wire::Window, block::Opener, Result<block::Ids, String>),
}

struct Blocked {
    rex: Arc<link::Rex>,
    token: String,
    reporter: Option<link::Reporter>,
    looks: u64,
    heard: u64,
    springchick: bool,
    adding: bool,
}

enum Asker {
    Stub(UnixStream),
    Window(wire::Window),
}

impl Asker {
    fn say(&self, reply: &wire::Reply) -> bool {
        match self {
            Asker::Stub(stream) => host::say(stream, reply),
            Asker::Window(_) => true,
        }
    }
}

struct Shown {
    asker: Asker,
    block: Option<Blocked>,
    open: bool,
}

struct Desk {
    child: Child,
    display: host::Display,
    rex: link::Rex,
    hears: Sender<Msg>,
    windows: BTreeMap<wire::Window, Shown>,
    next: wire::Window,
    followers: HashMap<Option<String>, link::Follower>,
    done: Vec<link::Reporter>,
    served: bool,
    closing: bool,
    lost: bool,
    storage: String,
    engine: String,
    way: Way,
}

impl Desk {
    fn tell(&mut self, told: &wire::Told) {
        if let Some(stdin) = self.child.stdin.as_mut() {
            let _ = stdin
                .write_all(wire::line(told).as_bytes())
                .and_then(|()| stdin.flush());
        }
    }

    fn say_storage(&mut self, text: String) {
        self.storage = text;
        let text = kept::notice(&self.storage, &self.engine, &self.way.closed);
        self.tell(&wire::Told::Storage { text });
    }

    fn say_way(&mut self, text: String) {
        if self.way.closed != text {
            self.way.closed = text;
            let text = kept::notice(&self.storage, &self.engine, &self.way.closed);
            self.tell(&wire::Told::Storage { text });
        }
    }

    fn mend(&mut self) {
        match self.way.mend() {
            Ok(false) => {}
            Ok(true) => {
                note!("webxy: the way to the proxy is open again");
                self.say_way(String::new());
            }
            Err(why) => {
                note!("webxy: the way to the proxy is closed: {why}");
                self.say_way(kept::way_notice(&why));
            }
        }
    }

    fn close(&mut self) {
        self.closing = true;
        self.followers.clear();
        self.child.stdin.take();
        let coming = self.windows.extract_if(.., |_, shown| !shown.open);
        for (_, shown) in coming {
            shown.asker.say(&wire::Reply::Closing);
        }
    }

    fn cannot_draw(&mut self) -> bool {
        host::gone(&self.display) || !matches!(self.child.try_wait(), Ok(None))
    }

    fn finished(&mut self, idle: Duration) -> bool {
        let unused = self.windows.is_empty() && (self.served || idle >= HOST_IDLE);
        unused || self.cannot_draw()
    }

    fn take(&mut self, msg: Msg) {
        match msg {
            Msg::Asked(request, stream) => self.asked(request, stream),
            Msg::Hung(id) => match self.windows.get(&id) {
                Some(shown) if shown.open => self.tell(&wire::Told::Close { id }),
                _ => drop(self.removed(id)),
            },
            Msg::Said(wire::Said::Report {
                id,
                number,
                url,
                title,
                session,
            }) => {
                let block = self.windows.get_mut(&id).and_then(|s| s.block.as_mut());
                if let Some(block) = block {
                    block.heard = number;
                    if let Some(reporter) = &block.reporter {
                        reporter.offer(block::Report {
                            url,
                            title,
                            session,
                        });
                    }
                }
            }
            Msg::Said(wire::Said::New { id, url }) => self.another(id, url),
            Msg::Said(wire::Said::Popup { id, from }) => self.popped_up(id, from),
            Msg::Said(wire::Said::End { id }) => self.ended(id),
            Msg::News(server, news) => self.news(&server, news),
            Msg::Missed(id, url) => self.go(id, url),
            Msg::Looked(id, look, page) => self.looked(id, look, page),
            Msg::Added(from, opener, made) => self.added(from, opener, made),
        }
    }

    fn reporter(&self, id: wire::Window) -> Option<&link::Reporter> {
        self.windows.get(&id)?.block.as_ref()?.reporter.as_ref()
    }

    fn go(&mut self, id: wire::Window, url: String) {
        if self.windows.get(&id).is_some_and(|shown| shown.open) {
            self.tell(&wire::Told::Go { id, url });
        }
    }

    fn look_again(&mut self) {
        let due = |id: &wire::Window| self.reporter(*id).is_some_and(link::Reporter::looks);
        let due: Vec<_> = self.windows.keys().copied().filter(due).collect();
        self.look(&due);
    }

    fn look(&mut self, windows: &[wire::Window]) {
        if windows.is_empty() {
            return;
        }
        let mut asks = Vec::new();
        for id in windows {
            if let Some(block) = self.windows.get_mut(id).and_then(|s| s.block.as_mut()) {
                block.looks += 1;
                asks.push((*id, block.looks, block.rex.clone()));
            }
        }
        let hears = self.hears.clone();
        std::thread::spawn(move || {
            for (id, look, rex) in asks {
                let _ = hears.send(Msg::Looked(id, look, rex.state()));
            }
        });
    }

    fn looked(&mut self, id: wire::Window, look: u64, page: Result<block::Page, link::Fail>) {
        let Some(shown) = self.windows.get_mut(&id) else {
            return;
        };
        // Between two sessions a block is in neither, so only what was asked
        // after the last event says where it is.
        let Some(block) = shown.block.as_mut().filter(|block| block.looks == look) else {
            return;
        };
        match (&block.reporter, page) {
            (Some(reporter), Ok(page)) => {
                let heard = block.heard;
                match reporter.looked(&page) {
                    Some(block::Move::Go(url)) => self.go(id, url),
                    Some(block::Move::Follow(to)) => {
                        self.tell(&wire::Told::Follow { id, to, heard });
                    }
                    None => {}
                }
            }
            (Some(_), Err(fail)) if fail.gone => self.tell(&wire::Told::Close { id }),
            (Some(_), Err(fail)) => note!("webxy: {}", fail.why),
            (None, Ok(page)) => self.ready(id, page),
            (None, Err(fail)) => self.unopened(id, fail.why),
        }
    }

    fn asked(&mut self, request: wire::Request, stream: UnixStream) {
        if self.closing || self.cannot_draw() {
            host::say(&stream, &wire::Reply::Closing);
            return;
        }
        self.served = true;
        let id = self.next;
        self.next += 1;
        let hears = self.hears.clone();
        host::watch(&stream, move || {
            let _ = hears.send(Msg::Hung(id));
        });
        let asker = Asker::Stub(stream);
        match request.block {
            None => self.plain(id, asker, request.token, request.address),
            Some(ids) => self.blocks(id, asker, request.token, ids, request.springchick),
        }
    }

    fn plain(&mut self, id: wire::Window, asker: Asker, token: String, address: Option<String>) {
        self.tell(&wire::Told::Open {
            id,
            token,
            url: address.unwrap_or_default(),
            session: String::new(),
            block: false,
            reported: false,
        });
        let answered = asker.say(&wire::Reply::Opened);
        let shown = Shown {
            asker,
            block: None,
            open: true,
        };
        self.windows.insert(id, shown);
        if !answered {
            self.tell(&wire::Told::Close { id });
        }
    }

    fn blocks(
        &mut self,
        id: wire::Window,
        asker: Asker,
        token: String,
        ids: block::Ids,
        springchick: bool,
    ) {
        let block = Blocked {
            rex: Arc::new(self.rex.like(ids)),
            token,
            reporter: None,
            looks: 0,
            heard: 0,
            springchick,
            adding: false,
        };
        let shown = Shown {
            asker,
            block: Some(block),
            open: false,
        };
        self.windows.insert(id, shown);
        self.look(&[id]);
    }

    fn another(&mut self, from: wire::Window, url: Option<String>) {
        if self.closing {
            return;
        }
        let Some(shown) = self.windows.get_mut(&from).filter(|shown| shown.open) else {
            return;
        };
        let Some(block) = shown.block.as_mut() else {
            let id = self.next;
            self.next += 1;
            return self.plain(id, Asker::Window(from), String::new(), url);
        };
        if std::mem::replace(&mut block.adding, true) {
            // One answer at a time: a key held down is not a row of pages.
            return;
        }
        let opener = block::opener(true, block.springchick);
        let (rex, hears) = (block.rex.clone(), self.hears.clone());
        std::thread::spawn(move || {
            let made = rex.add(url.as_deref(), opener);
            let _ = hears.send(Msg::Added(from, opener, made));
        });
    }

    fn popped_up(&mut self, id: wire::Window, from: wire::Window) {
        if self.closing {
            return self.tell(&wire::Told::Close { id });
        }
        let shown = Shown {
            asker: Asker::Window(from),
            block: None,
            open: true,
        };
        self.windows.entry(id).or_insert(shown);
    }

    fn added(
        &mut self,
        from: wire::Window,
        opener: block::Opener,
        made: Result<block::Ids, String>,
    ) {
        let asked = self.windows.get_mut(&from).and_then(|s| s.block.as_mut());
        if let Some(block) = asked {
            block.adding = false;
        }
        match made {
            Err(why) => self.not_opened(from, &why),
            Ok(_) if opener == block::Opener::Shell || self.closing => {}
            Ok(ids) => {
                let id = self.next;
                self.next += 1;
                self.blocks(id, Asker::Window(from), String::new(), ids, false);
            }
        }
    }

    fn not_opened(&mut self, from: wire::Window, why: &str) {
        note!("webxy: {why}");
        let text = format!("No new window: {why}");
        self.tell(&wire::Told::Notice { id: from, text });
    }

    fn unopened(&mut self, id: wire::Window, why: String) {
        let Some(asker) = self.removed(id) else {
            return;
        };
        if let Asker::Window(from) = asker {
            self.not_opened(from, &why);
        }
        asker.say(&wire::Reply::Refused { why });
    }

    fn ready(&mut self, id: wire::Window, page: block::Page) {
        let Some(shown) = self.windows.get_mut(&id) else {
            return;
        };
        let Some(block) = shown.block.as_mut() else {
            return;
        };
        let (known, hears) = (block::Known::at(page.revision), self.hears.clone());
        let missed = move |url| drop(hears.send(Msg::Missed(id, url)));
        block.reporter = Some(link::Reporter::start(block.rex.clone(), known, missed));
        shown.open = true;
        let (rex, token) = (block.rex.clone(), std::mem::take(&mut block.token));
        let answered = shown.asker.say(&wire::Reply::Opened);
        let server = rex.ids.server.clone();
        self.followers.entry(server.clone()).or_insert_with(|| {
            let hears = Mutex::new(self.hears.clone());
            link::Follower::start(rex, move |news| {
                let hears = hears.lock().unwrap_or_else(|e| e.into_inner());
                let _ = hears.send(Msg::News(server.clone(), news));
            })
        });
        self.tell(&wire::Told::Open {
            id,
            token,
            reported: page.reported(),
            url: page.url,
            session: page.session,
            block: true,
        });
        if !answered {
            self.tell(&wire::Told::Close { id });
        }
    }

    fn removed(&mut self, id: wire::Window) -> Option<Asker> {
        let Shown { asker, block, .. } = self.windows.remove(&id)?;
        if let Some(Blocked { rex, reporter, .. }) = block {
            if self.windows_of(&rex.ids.server, None).is_empty() {
                self.followers.remove(&rex.ids.server);
            }
            if let Some(reporter) = reporter {
                reporter.close();
                self.done.push(reporter);
            }
        }
        Some(asker)
    }

    fn ended(&mut self, id: wire::Window) {
        if let Some(asker) = self.removed(id) {
            asker.say(&wire::Reply::Closed);
        }
    }

    fn windows_of(&self, server: &Option<String>, block: Option<&str>) -> Vec<wire::Window> {
        let of = |shown: &Shown| {
            shown.block.as_ref().is_some_and(|shows| {
                let ids = &shows.rex.ids;
                ids.server == *server && block.is_none_or(|block| ids.block == block)
            })
        };
        let all = self.windows.iter();
        all.filter(|(_, shown)| of(shown))
            .map(|(id, _)| *id)
            .collect()
    }

    fn news(&mut self, server: &Option<String>, news: link::News) {
        match news {
            link::News::Event(block::Event::Go {
                block,
                url,
                revision,
            }) => {
                for id in self.windows_of(server, Some(&block)) {
                    if self.reporter(id).is_none_or(|r| r.asked(revision)) {
                        self.go(id, url.clone());
                    }
                }
            }
            link::News::Event(block::Event::Changed {
                block,
                url,
                revision,
            }) => {
                let mut coming = Vec::new();
                for id in self.windows_of(server, Some(&block)) {
                    match self.reporter(id) {
                        Some(reporter) => reporter.changed(revision, &url),
                        None => coming.push(id),
                    }
                }
                self.look(&coming);
            }
            link::News::Event(block::Event::Look(block)) => {
                self.look(&self.windows_of(server, block.as_deref()));
            }
            link::News::Server(text) => {
                let windows = self.windows_of(server, None);
                if text.is_empty() {
                    self.look(&windows);
                }
                for id in windows {
                    let text = text.clone();
                    self.tell(&wire::Told::Server { id, text });
                }
            }
        }
    }
}

fn host(args: &Args, sock: &Path) -> ExitCode {
    match hosted(args, sock) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(why) => {
            note!("webxy: {why}");
            ExitCode::FAILURE
        }
    }
}

struct Way {
    proxy: Proxy,
    forward: Option<link::Forward>,
    local: Option<PathBuf>,
    closed: String,
}

impl Way {
    fn forward_ended(&mut self) -> bool {
        self.forward.as_mut().is_some_and(link::Forward::gone)
    }

    fn ask(
        &mut self,
        method: &str,
        path: &str,
        body: &[u8],
        patience: Duration,
    ) -> Result<remote::Answer, String> {
        self.mend()?;
        self.proxy.ask(method, path, body, patience)
    }

    fn mend(&mut self) -> Result<bool, String> {
        if let Some(forward) = self.forward.as_mut() {
            if !forward.gone() {
                return Ok(false);
            }
            note!("webxy: the forward to the proxy ended; opening it again");
            forward.reopen()?;
        } else if let Some(dir) = &self.local {
            if TcpStream::connect(LOCAL).is_ok() {
                return Ok(false);
            }
            note!("webxy: this machine's proxy is gone; starting it again");
            start_local(dir)?;
        } else {
            return Ok(false);
        }
        self.proxy.meet().map(|()| true)
    }
}

fn reached(args: &Args, base: &Path) -> Result<(Way, String, link::Rex), String> {
    let Some(ids) = &args.block else {
        let started = args.local && TcpStream::connect(LOCAL).is_err();
        if started {
            start_local(base)?;
        }
        let secret = secret(args, started)?;
        let proxy = Proxy {
            address: args.proxy.clone(),
            pin: secret.pin,
            window: holder(),
            token: secret.token,
        };
        proxy.meet()?;
        let pem = authority(&proxy, args.local && secret.here)?;
        let way = Way {
            proxy,
            forward: None,
            local: args.local.then(|| base.to_owned()),
            closed: String::new(),
        };
        return Ok((way, pem, link::Rex::new(block::Ids::default())));
    };
    let rex = link::Rex::new(ids.clone());
    let reach = block::proxy(&rex.ask("proxy")?)?;
    let here = webxy_state::dir();
    let (token, forward) = match block::route(ids.server.as_deref()) {
        block::Route::Direct => {
            let path = Path::new(&reach.state).join(webxy_state::TOKEN);
            let kept = std::fs::read_to_string(&path).ok();
            let token = kept.and_then(|text| remote::token(&text));
            (
                token.ok_or(format!("{} is not {HEX64}", path.display()))?,
                None,
            )
        }
        block::Route::Forward => {
            let copy = |from: &Path, to: &str| rex.copy(from, to);
            let token = device::token(&here, &reach.pin, &reach.state, copy)?;
            (token, Some(link::Forward::open(&rex, reach.port, None)?))
        }
    };
    let address = forward.as_ref().map(|forward| forward.address.clone());
    let proxy = Proxy {
        address: address.unwrap_or_else(|| reach.address.clone()),
        pin: reach.pin,
        window: holder(),
        token,
    };
    proxy.meet().map_err(|why| match forward {
        Some(_) if why.contains(remote::REFUSED) => {
            let shut_out = device::shut_out(&here, &reach.pin);
            format!("{shut_out} and open the window again")
        }
        _ => why,
    })?;
    let pem = certificate(reach.ca_pem, "the block's answer")?;
    let way = Way {
        proxy,
        forward,
        local: None,
        closed: String::new(),
    };
    Ok((way, pem, rex))
}

fn hosted(args: &Args, sock: &Path) -> Result<bool, String> {
    let base = private::runtime_dir()?;
    if sock.parent() != Some(base.as_path()) {
        return Err(format!("{} is set by webxy itself", host::HOST));
    }
    let Some((lock, listener)) = host::claim(sock)? else {
        return Ok(true);
    };
    let key = sock.file_name().and_then(|name| name.to_str());
    let key = key.unwrap_or_default().to_owned();
    let left = sweep(&base, &key);
    let (mut way, pem, rex) = reached(args, &base)?;
    offer_back(&mut way, left);

    let work = base.join(&way.proxy.window);
    let _ = std::fs::remove_dir_all(&work);
    let served = private::dir(&work)
        .map_err(|e| format!("{}: {e}", work.display()))
        .and_then(|()| trust(&pem, &work))
        .and_then(|()| serve(args, &work, &key, rex, way, listener, sock));
    if !matches!(served, Ok((_, Folder::Left))) {
        let _ = std::fs::remove_dir_all(&work);
    }
    // Only now may another be the host.
    drop(lock);
    served.map(|(ok, _)| ok)
}

fn kept_from_engine(name: &str) -> bool {
    name.starts_with("REX_")
        || [block::REX_ENV, host::HOST, "WEBXY_PROXY", PIN].contains(&name)
        || sc_env::LAUNCH.contains(&name)
}

fn serve(
    args: &Args,
    work: &Path,
    key: &str,
    rex: link::Rex,
    mut way: Way,
    listener: UnixListener,
    sock: &Path,
) -> Result<(bool, Folder), String> {
    let taken = take(&mut way, args.take, work);
    if let Ok(taken) = &taken {
        let mark = kept::Mark {
            version: taken.version,
            key: key.to_owned(),
        };
        if let Err(why) = private::write(&work.join(kept::MARK), mark.text().as_bytes()) {
            note!("webxy: {}: {why}", work.display());
        }
    }
    let notice = taken
        .as_ref()
        .err()
        .map(|why| format!("{why} What sites store in these windows is not kept."));
    let engine_notice = taken
        .as_ref()
        .map(|taken| kept::engine_notice(&taken.wrote, &engine()))
        .unwrap_or_default();
    for notice in notice.iter().chain([&engine_notice]) {
        if !notice.is_empty() {
            note!("webxy: {notice}");
        }
    }

    let exe =
        std::env::current_exe().map_err(|_| "cannot find itself to open the window".to_owned())?;
    let data = taken
        .as_ref()
        .map(|t| t.data.as_os_str())
        .unwrap_or_default();
    let relay = Relay::start(way.proxy.way(), |why| {
        if why.is_empty() {
            note!("webxy: the engine reaches the proxy again");
        } else {
            note!("webxy: the engine cannot reach the proxy: {why}");
        }
    })
    .map_err(|e| format!("the engine's way to the proxy: {e}"))?;
    let mut command = Command::new(exe);
    command
        .args(window_args(&relay.address.to_string()))
        .env(DATA, data)
        .env(TOKEN, &relay.secret)
        .env(WINDOW, &way.proxy.window)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .process_group(0);
    for (name, _) in std::env::vars_os() {
        if name.to_str().is_some_and(kept_from_engine) {
            command.env_remove(name);
        }
    }
    let display = host::display(std::env::var_os);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(why) => {
            if taken.is_ok() {
                release(&mut way);
            }
            return Err(format!("the windows did not open: {why}"));
        }
    };
    let group = child.id();
    let _ = private::write(&work.join("group"), group.to_string().as_bytes());

    let (hears, heard) = mpsc::channel();
    let heard = Rc::new(heard);
    if let Some(out) = child.stdout.take() {
        let hears = hears.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                match wire::said(&line) {
                    Some(said) => drop(hears.send(Msg::Said(said))),
                    None => note!("{line}"),
                }
            }
        });
    }
    let stop = Arc::new(AtomicBool::new(false));
    let asks = Mutex::new(hears.clone());
    host::listen(listener, stop.clone(), move |request, stream| {
        let asks = asks.lock().unwrap_or_else(|e| e.into_inner());
        let _ = asks.send(Msg::Asked(request, stream));
    });
    let mut desk = Desk {
        child,
        display,
        rex,
        hears,
        windows: BTreeMap::new(),
        next: 1,
        followers: HashMap::new(),
        done: Vec::new(),
        served: false,
        closing: false,
        lost: false,
        storage: String::new(),
        engine: engine_notice,
        way,
    };
    if notice.is_some() || !desk.engine.is_empty() {
        desk.say_storage(notice.unwrap_or_default());
    }
    let desk = Rc::new(RefCell::new(desk));
    let held = taken.as_ref().ok().map(|taken| taken.version);
    wait(&desk, &heard, held);
    let mut desk = desk.borrow_mut();

    stop.store(true, Ordering::Relaxed);
    let _ = std::fs::remove_file(sock);
    desk.close();
    let patience = Patience {
        ends: ENGINE_ENDS,
        told: ENGINE_TOLD,
        killed: ENGINE_KILLED,
    };
    let ended = engine_ended(&mut desk.child, group, &patience);
    let ok = matches!(desk.child.try_wait(), Ok(Some(status)) if status.success());
    while let Ok(msg) = heard.recv_timeout(LAST_WORDS) {
        desk.take(msg);
    }
    let desk = &mut *desk;
    while let Some((&id, _)) = desk.windows.first_key_value() {
        desk.removed(id);
    }
    let until = Instant::now() + LAST_REPORTS;
    for reporter in desk.done.drain(..) {
        reporter.join(until);
    }

    let folder = match &taken {
        Ok(taken) => put_away(&mut desk.way, taken, desk.lost, ended, work),
        Err(_) => Folder::Removed,
    };
    // The desk stays for as long as GLib has the signals' closures.
    drop(desk.way.forward.take());
    Ok((ok, folder))
}

fn wait(desk: &Rc<RefCell<Desk>>, heard: &Rc<Receiver<Msg>>, held: Option<u64>) {
    let main_loop = glib::MainLoop::new(None, false);
    for signal in [SIGHUP, SIGINT, SIGTERM] {
        glib::unix_signal_add_local(
            signal,
            glib::clone!(
                #[strong]
                desk,
                move || {
                    desk.borrow_mut().close();
                    glib::ControlFlow::Continue
                }
            ),
        );
    }
    let began = Instant::now();
    glib::timeout_add_local(
        Duration::from_millis(40),
        glib::clone!(
            #[strong]
            desk,
            #[strong]
            heard,
            #[strong]
            main_loop,
            move || {
                let mut desk = desk.borrow_mut();
                while let Ok(msg) = heard.try_recv() {
                    desk.take(msg);
                }
                desk.look_again();
                if desk.way.closed.is_empty() && desk.way.forward_ended() {
                    desk.mend();
                }
                if desk.finished(began.elapsed()) {
                    main_loop.quit();
                    return glib::ControlFlow::Break;
                }
                glib::ControlFlow::Continue
            }
        ),
    );
    let turns = Cell::new(0u32);
    glib::timeout_add_seconds_local(
        WATCH_EVERY,
        glib::clone!(
            #[strong]
            desk,
            move || {
                turns.set(turns.get() + 1);
                let beat = turns.get().is_multiple_of(HOLD_EVERY / WATCH_EVERY);
                let mut desk = desk.borrow_mut();
                // A way that would not open is tried again on the beat, not on every
                // turn: each try holds up the windows' asks.
                if beat || desk.way.closed.is_empty() {
                    desk.mend();
                }
                if !beat {
                    return glib::ControlFlow::Continue;
                }
                let hold = held.filter(|_| !desk.lost);
                let hold = hold.map(|version| format!("/storage/hold?base={version}"));
                let (method, path) = match &hold {
                    Some(path) => ("POST", path.as_str()),
                    None => ("GET", "/"),
                };
                let answer = desk.way.proxy.ask(method, path, &[], HOLD_PATIENCE);
                match kept::beat(answer.map(|answer| (answer.status, answer.text()))) {
                    kept::Beat::Held => desk.say_way(String::new()),
                    kept::Beat::Lost(answer) => {
                        let text = kept::lost_notice(&answer);
                        note!("webxy: {text}");
                        desk.say_storage(text);
                        desk.lost = true;
                    }
                    kept::Beat::Refused => {
                        note!("webxy: {}", remote::REFUSED);
                        desk.say_way(kept::SHUT_OUT.to_owned());
                    }
                    kept::Beat::Silent(why) => {
                        note!("webxy: the proxy did not answer: {why}");
                        desk.say_way(kept::way_notice(&why));
                    }
                }
                glib::ControlFlow::Continue
            }
        ),
    );
    main_loop.run();
}

fn on_springchick(environ: &[u8]) -> bool {
    let display = sc_env::started_with(environ, "WAYLAND_DISPLAY");
    display.is_none_or(|display| display.contains("springchick-"))
}

fn token(environ: &[u8], springchick: impl FnOnce() -> Option<String>) -> String {
    let given = sc_env::launch_token(environ).map(str::to_owned);
    // A token is good only with the compositor that made it.
    given
        .or_else(|| on_springchick(environ).then(springchick)?)
        .unwrap_or_default()
}

/// Whether `typed` opens as a page of a Rex session. springchick is asked
/// for it, and where none answers, `beside` makes it.
fn is_page(
    typed: Option<&str>,
    ask: impl FnOnce(&str) -> Result<String, String>,
    beside: impl FnOnce(&str) -> Option<Result<String, Unmade>>,
) -> bool {
    let url = destination(typed.unwrap_or_default());
    let url = url.as_deref().unwrap_or(HOME);
    let why = match ask(&format!("page {url}")) {
        Ok(answer) if block::opened(&answer).is_ok() => return true,
        Ok(answer) => no_page("springchick", &answer),
        Err(_) => match beside(url) {
            None => return false,
            Some(Ok(_)) => return true,
            Some(Err(why)) => no_page("the Rex server", &why.to_string()),
        },
    };
    note!("{why}");
    false
}

fn no_page(asked: &str, answer: &str) -> String {
    let why = answer.strip_prefix("err ").unwrap_or(answer).trim();
    format!("webxy: {asked} made no page, so a restart loses this window: {why}")
}

/// Makes the page in the session of the Rex terminal this runs in, if it does.
fn beside_terminal(url: &str) -> Option<Result<String, Unmade>> {
    let terminal = block::id(&std::env::var("REX_BLOCK").ok()?)?;
    let server = sc_rex::local_socket()?;
    let made = || {
        let link = sc_rex::connect(&server.to_string_lossy()).map_err(sc_rex::Error::Io)?;
        link.set_timeout(Some(REX_ANSWERS))
            .map_err(sc_rex::Error::Io)?;
        let mut rex = sc_rex::Control::open_from(link, page::PROGRAM, &terminal)?;
        verbs::make_block_beside(&mut rex, &terminal, &page::block(url))
    };
    Some(made().map_err(Unmade::from))
}

fn springchick_answers() -> bool {
    UnixStream::connect(sc_ipc::socket_path()).is_ok()
}

fn asked(args: &Args, environ: &[u8]) -> Result<host::Asked, String> {
    let request = wire::Request {
        token: token(environ, || sc_ipc::query("token")),
        address: args.address.clone(),
        block: args.block.clone(),
        springchick: args.block.is_some() && springchick_answers(),
    };
    let Some(ids) = &args.block else {
        return Ok(host::Asked {
            key: host::key(Some(&args.proxy), "", ""),
            request,
            host: host_args(args),
            environment: [(TOKEN, &args.token), (PIN, &args.pin)]
                .into_iter()
                .filter_map(|(name, value)| Some((name, Some(value.clone()?))))
                .collect(),
            take: args.take,
        });
    };
    let reach = block::proxy(&link::Rex::new(ids.clone()).ask("proxy")?)?;
    let key = match block::route(ids.server.as_deref()) {
        block::Route::Direct => host::key(Some(&reach.address), "", ""),
        block::Route::Forward => host::key(
            None,
            ids.server.as_deref().unwrap_or_default(),
            &reach.profile,
        ),
    };
    Ok(host::Asked {
        key,
        request,
        host: host_args(args),
        // A block's host has no use for another proxy's token.
        environment: vec![(TOKEN, None), (PIN, None), ("WEBXY_PROXY", None)],
        take: false,
    })
}

fn run(args: &Args) -> ExitCode {
    // GDK takes a launch's variables out of the environment as its library
    // is loaded.
    let environ = std::fs::read("/proc/self/environ").unwrap_or_default();
    let page = args.page && on_springchick(&environ);
    if page && is_page(args.address.as_deref(), sc_ipc::send, beside_terminal) {
        return ExitCode::SUCCESS;
    }
    let until = Instant::now() + host::WAITS;
    let window = private::runtime_dir()
        .and_then(|base| {
            let display = host::display(std::env::var_os);
            let asked = asked(args, &environ)?;
            let stream = host::window(&base, &asked, &display, until)?;
            Ok((stream, host::log_path(&base, &asked.key)))
        })
        .map(|(stream, log)| (host::stay(stream, &[SIGHUP, SIGINT, SIGTERM]), log));
    match window {
        Ok((true, _)) => ExitCode::SUCCESS,
        Ok((false, log)) => {
            note!(
                "webxy: the profile's host ended before this window was closed; see {}",
                log.display()
            );
            ExitCode::FAILURE
        }
        Err(why) => {
            note!("webxy: {why}");
            ExitCode::FAILURE
        }
    }
}

fn searched(typed: &str) -> bool {
    let schemed = typed.split_once(':').is_some_and(|(scheme, rest)| {
        let named = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        named && (rest.starts_with("//") || !typed.contains(char::is_whitespace))
    });
    let path = ["/", "~/", "./", "../"]
        .iter()
        .any(|start| typed.starts_with(start));
    !schemed && !path
}

fn destination(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() {
        return None;
    }
    if typed.starts_with("about:") {
        return Some(typed.to_owned());
    }
    sc_omnibar::as_url(typed).or_else(|| {
        let query: String = glib::Uri::escape_string(typed, None, true).into();
        searched(typed).then(|| format!("https://duckduckgo.com/?q={query}"))
    })
}

#[derive(Clone)]
struct Near {
    address: String,
    name: String,
    secret: String,
}

/// libsoup, on a 407 from a proxy whose address carries a name and a
/// password, sends the request to the proxy's own address in place of the
/// page's: the secret is given in `connect_authenticate` and never here.
fn proxy_uri(near: &Near) -> String {
    format!("http://{}", near.address)
}

fn host_port(address: &str) -> Option<(&str, u32)> {
    let (host, port) = address.rsplit_once(':')?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    Some((host, port.parse().ok()?))
}

fn proxy_asks(for_proxy: bool, host: &str, port: u32, address: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    for_proxy
        && host_port(address)
            .is_some_and(|(ours, our_port)| ours.eq_ignore_ascii_case(host) && our_port == port)
}

struct Set {
    app: gtk::Application,
    session: webkit::NetworkSession,
    context: webkit::WebContext,
    near: Near,
    _held: gio::ApplicationHoldGuard,
}

struct Drawn {
    window: gtk::ApplicationWindow,
    view: webkit::WebView,
    label: gtk::Label,
    server: String,
    asked: String,
    reporting: Option<Reporting>,
    /// Kept as long as a window uses it: a popup may outlive the page that opened it.
    content: webkit::UserContentManager,
    float: gtk::Button,
    pip: glib::WeakRef<gtk::Window>,
}

#[derive(Default)]
struct Stage {
    set: Option<Set>,
    storage: String,
    popups: wire::Window,
    windows: HashMap<wire::Window, Drawn>,
}

type Reporting = Rc<RefCell<block::Reporting>>;

thread_local! {
    static STAGE: RefCell<Stage> = RefCell::new(Stage::default());
}

fn notice_text(storage: &str, server: &str, asked: &str) -> String {
    let said: Vec<&str> = [storage, server, asked]
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect();
    said.join("\n")
}

fn show_notice(label: &gtk::Label, text: &str) {
    label.set_label(text);
    label.set_visible(!text.is_empty());
}

fn show_asked(id: wire::Window, text: &str) {
    STAGE.with_borrow_mut(|stage| {
        if let Some(drawn) = stage.windows.get_mut(&id) {
            if drawn.asked != text {
                drawn.asked = text.to_owned();
                let said = notice_text(&stage.storage, &drawn.server, &drawn.asked);
                show_notice(&drawn.label, &said);
            }
        }
    });
}

fn say(said: &wire::Said) {
    let mut out = std::io::stdout().lock();
    let _ = out
        .write_all(wire::said_line(said).as_bytes())
        .and_then(|()| out.flush());
}

fn history(view: &webkit::WebView) -> String {
    view.session_state()
        .and_then(|state| state.serialize())
        .map(|bytes| glib::base64_encode(&bytes).to_string())
        .unwrap_or_default()
}

fn restore(view: &webkit::WebView, session: &str) -> bool {
    let bytes = glib::Bytes::from_owned(glib::base64_decode(session));
    // The engine gives nothing for what it cannot read, and the binding
    // takes that for a state: in a debug build it panics, and otherwise a
    // state that is nothing serialises to nothing.
    let said = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let state = std::panic::catch_unwind(|| webkit::WebViewSessionState::new(&bytes));
    std::panic::set_hook(said);
    match state {
        Ok(state) if state.serialize().is_some() => {
            view.restore_session_state(&state);
            true
        }
        _ => {
            note!("webxy: the block's back and forward could not be read; starting without");
            false
        }
    }
}

/// Goes to `to`, back and forward included where the engine can read them.
fn enter(view: &webkit::WebView, to: &str, session: &str) {
    let restored = !session.is_empty() && restore(view, session);
    let current = restored
        .then(|| view.back_forward_list()?.current_item())
        .flatten();
    match current.filter(|item| item.uri().as_deref() == Some(to)) {
        Some(item) => view.go_to_back_forward_list_item(&item),
        None => view.load_uri(to),
    }
}

/// `finished` is a load that just ended, whatever the view says of itself.
fn settle(
    id: wire::Window,
    view: &webkit::WebView,
    reporting: &RefCell<block::Reporting>,
    finished: bool,
) {
    if view.is_loading() && !finished {
        return;
    }
    let uri = view.uri().unwrap_or_default();
    let title = view.title().unwrap_or_default();
    let report = reporting.borrow_mut().settled(&uri, &title, &history(view));
    if let Some((number, report)) = report {
        say(&wire::Said::Report {
            id,
            number,
            url: report.url,
            title: report.title,
            session: report.session,
        });
    }
    let waited = reporting.borrow_mut().waited(&uri);
    if let Some(to) = waited {
        enter(view, &to.url, &to.session);
    }
}

fn farewell(id: wire::Window) {
    vault::closed(id);
    let Some(drawn) = STAGE.with_borrow_mut(|stage| stage.windows.remove(&id)) else {
        return;
    };
    if let Some(reporting) = &drawn.reporting {
        settle(id, &drawn.view, reporting, false);
    }
    if let Some(pip) = drawn.pip.upgrade() {
        pip.destroy();
    }
    say(&wire::Said::End { id });
}

fn shown(id: wire::Window) -> Option<(webkit::WebView, Reporting)> {
    STAGE.with_borrow(|stage| {
        let drawn = stage.windows.get(&id)?;
        Some((drawn.view.clone(), drawn.reporting.clone()?))
    })
}

/// Nothing of the stage is borrowed while a window is told something:
/// closing one comes back here.
fn obey(told: wire::Told) {
    match told {
        wire::Told::Open {
            id,
            token,
            url,
            session,
            block,
            reported,
        } => {
            let reporting = block.then(|| block::Reporting::new(&url, reported));
            let reporting = reporting.map(|reporting| Rc::new(RefCell::new(reporting)));
            open_window(id, &token, &url, &session, reporting);
        }
        wire::Told::Go { id, url } => {
            if let Some((view, reporting)) = shown(id) {
                reporting.borrow_mut().went(&url);
                view.load_uri(&url);
            }
        }
        wire::Told::Follow { id, to, heard } => {
            if let Some((view, reporting)) = shown(id) {
                let uri = view.uri().unwrap_or_default();
                let loading = view.is_loading();
                let to = reporting.borrow_mut().follow(to, heard, &uri, loading);
                if let Some(to) = to {
                    enter(&view, &to.url, &to.session);
                }
            }
        }
        wire::Told::Close { id } => {
            let window =
                STAGE.with_borrow(|stage| stage.windows.get(&id).map(|w| w.window.clone()));
            if let Some(window) = window {
                window.close();
            }
        }
        wire::Told::Storage { text } => STAGE.with_borrow_mut(|stage| {
            stage.storage = text;
            for drawn in stage.windows.values() {
                let said = notice_text(&stage.storage, &drawn.server, &drawn.asked);
                show_notice(&drawn.label, &said);
            }
        }),
        wire::Told::Server { id, text } => STAGE.with_borrow_mut(|stage| {
            if let Some(drawn) = stage.windows.get_mut(&id) {
                drawn.server = text;
                let said = notice_text(&stage.storage, &drawn.server, &drawn.asked);
                show_notice(&drawn.label, &said);
            }
        }),
        wire::Told::Notice { id, text } => show_asked(id, &text),
    }
}

/// With no font resolution named, WebKitGTK works one out from the screen's
/// size in millimetres. An output with no size makes it not a number, and a
/// view made then is 0 by 0 and draws nothing. 96 is what GTK assumes.
fn settle_font_dpi() {
    if let Some(settings) = gtk::Settings::default() {
        if settings.gtk_xft_dpi() <= 0 {
            settings.set_gtk_xft_dpi(96 * 1024);
        }
    }
}

fn bounded_context() -> webkit::WebContext {
    let mut limits = webkit::MemoryPressureSettings::new();
    limits.set_memory_limit(PAGE_MEMORY_MIB);
    webkit::WebContext::builder()
        .memory_pressure_settings(&limits)
        .build()
}

/// What a view shows in place of a page whose process ended. It is loaded at
/// the page's address, so a reload opens the page again.
fn ended_page(over_memory: bool) -> String {
    let why = if over_memory {
        format!("This page was stopped: it used more than {PAGE_MEMORY_MIB} MiB of memory.")
    } else {
        "This page's process ended.".to_owned()
    };
    format!(
        "<!doctype html><meta charset=utf-8><title>Page stopped</title>\
         <body style=\"font: 16px system-ui; margin: 3em\">\
         <p>{why}</p><p>Reload to open it again.</p>"
    )
}

fn draw(near: Near, data: Option<String>) -> ExitCode {
    std::thread::spawn(|| {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else {
                break;
            };
            if let Some(told) = wire::told(&line) {
                glib::idle_add_once(move || obey(told));
            }
        }
        glib::idle_add_once(|| {
            let open: Vec<gtk::ApplicationWindow> = STAGE
                .with_borrow(|stage| stage.windows.values().map(|w| w.window.clone()).collect());
            for window in open {
                window.close();
            }
            if let Some(app) = gio::Application::default() {
                app.quit();
            }
        });
    });

    glib::set_prgname(Some("webxy"));
    let app = gtk::Application::builder()
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(move |app| {
        let session = match data.as_deref() {
            Some(data) => {
                let cache = Path::new(data).with_file_name("cache");
                webkit::NetworkSession::new(Some(data), cache.to_str())
            }
            None => webkit::NetworkSession::new_ephemeral(),
        };
        let settings = webkit::NetworkProxySettings::new(Some(&proxy_uri(&near)), AROUND_PROXY);
        session.set_proxy_settings(webkit::NetworkProxyMode::Custom, Some(&settings));
        chrome::install(&sc_config::load().theme);
        settle_font_dpi();
        let set = Set {
            app: app.clone(),
            session,
            context: bounded_context(),
            near: near.clone(),
            _held: app.hold(),
        };
        STAGE.with_borrow_mut(|stage| stage.set = Some(set));
    });
    if app.run_with_args::<&str>(&[]) == glib::ExitCode::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[allow(clippy::print_stdout, clippy::print_stderr)]
fn main() -> ExitCode {
    let args = match args() {
        Ok(args) => args,
        Err(why) if why.is_empty() => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(why) => {
            eprintln!("webxy: {why}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let Some(data) = std::env::var_os(DATA) else {
        return match std::env::var_os(host::HOST) {
            Some(sock) => host(&args, Path::new(&sock)),
            None => run(&args),
        };
    };
    let data = data.into_string().ok().filter(|d| !d.is_empty());
    let secret = std::env::var(TOKEN).ok().and_then(|t| remote::token(&t));
    let (Some(secret), Ok(name)) = (secret, std::env::var(WINDOW)) else {
        eprintln!("webxy: {DATA} is set by webxy itself, with {TOKEN} and {WINDOW}");
        return ExitCode::from(2);
    };
    std::env::remove_var(TOKEN);
    if std::env::var_os(GTK_RENDERER).is_none() {
        std::env::set_var(GTK_RENDERER, "gl");
    }
    let near = Near {
        address: args.proxy,
        name,
        secret,
    };
    draw(near, data)
}

fn show_proxy_who_asks(view: &webkit::WebView, near: Near) {
    view.connect_authenticate(move |_, request| {
        let host = request.host().unwrap_or_default();
        if !proxy_asks(request.is_for_proxy(), &host, request.port(), &near.address) {
            return false;
        }
        if request.is_retry() {
            // Asking again would not end.
            request.cancel();
            return true;
        }
        request.authenticate(Some(&webkit::Credential::new(
            &near.name,
            &near.secret,
            webkit::CredentialPersistence::ForSession,
        )));
        true
    });
}

/// A popup's page has the handlers of the page that opened it, and the engine
/// does not say whose video it was.
fn played(content: &webkit::UserContentManager) {
    let shared: Vec<_> = STAGE.with_borrow(|stage| {
        let all = stage.windows.values();
        let shared = all.filter(|drawn| drawn.content == *content);
        shared.map(|w| (w.view.clone(), w.float.clone())).collect()
    });
    for (view, float) in shared {
        pip::has_played(&view, move |played| {
            if played {
                float.set_visible(true);
            }
        });
    }
}

fn close_pip(id: wire::Window) -> bool {
    let pip = STAGE.with_borrow(|stage| stage.windows.get(&id)?.pip.upgrade());
    pip.map(|pip| pip.close()).is_some()
}

/// A page has one video out at a time.
fn open_pip(id: wire::Window, opener: &webkit::WebView) -> Option<webkit::WebView> {
    close_pip(id);
    let (app, near) = STAGE.with_borrow(|stage| {
        let set = stage.set.as_ref()?;
        Some((set.app.clone(), set.near.clone()))
    })?;
    let (window, view) = pip::window(&app, opener, move || {
        let page = STAGE.with_borrow(|stage| stage.windows.get(&id).map(|w| w.window.clone()));
        if let Some(page) = page {
            page.present();
        }
    });
    show_proxy_who_asks(&view, near);
    STAGE.with_borrow(|stage| {
        if let Some(drawn) = stage.windows.get(&id) {
            drawn.pip.set(Some(&window));
        }
    });
    Some(view)
}

fn open_window(
    id: wire::Window,
    token: &str,
    url: &str,
    session: &str,
    reporting: Option<Reporting>,
) {
    let set = STAGE.with_borrow(|stage| {
        let set = stage.set.as_ref()?;
        Some((
            set.app.clone(),
            set.session.clone(),
            set.context.clone(),
            set.near.clone(),
        ))
    });
    let Some((app, network, context, near)) = set else {
        return say(&wire::Said::End { id });
    };
    let content = pip::content(played);
    let view = webkit::WebView::builder()
        .user_content_manager(&content)
        .network_session(&network)
        .web_context(&context)
        .vexpand(true)
        .hexpand(true)
        .build();
    let has_vault = vault::serve(&content);
    let to = match reporting {
        Some(_) => block::page_url(url),
        None => destination(url),
    };
    let to = to.unwrap_or_else(|| HOME.to_owned());
    let (window, field) = frame(id, &app, near, &view, content, has_vault, reporting);
    enter(&view, &to, session);
    if to == HOME {
        field.grab_focus();
    }
    if !token.is_empty() {
        window.set_startup_id(token);
    }
    window.present();
}

/// The view a script's `window.open` gets. Only a related view has the page
/// that opened it as its `window.opener`, which a login's popup answers to.
fn open_popup(from: wire::Window, opener: &webkit::WebView) -> Option<webkit::WebView> {
    let (id, app, near, content) = STAGE.with_borrow_mut(|stage| {
        let set = stage.set.as_ref()?;
        let (app, near) = (set.app.clone(), set.near.clone());
        let content = stage.windows.get(&from)?.content.clone();
        stage.popups += 1;
        Some((wire::POPUPS + stage.popups, app, near, content))
    })?;
    let view = webkit::WebView::builder()
        .related_view(opener)
        .vexpand(true)
        .hexpand(true)
        .build();
    let has_vault = vault::serves(from);
    let (window, _) = frame(id, &app, near, &view, content, has_vault, None);
    view.connect_ready_to_show(glib::clone!(
        #[weak]
        window,
        move |view| {
            // The engine says a popup has a toolbar whatever the script asked.
            let size = view.window_properties().map(|asked| asked.geometry());
            if let Some(size) = size.filter(|size| size.width() > 0 && size.height() > 0) {
                window.set_default_size(size.width(), size.height());
                let parent =
                    STAGE.with_borrow(|stage| stage.windows.get(&from).map(|w| w.window.clone()));
                window.set_transient_for(parent.as_ref());
            }
            say(&wire::Said::Popup { id, from });
            window.present();
        }
    ));
    view.connect_close(glib::clone!(
        #[weak]
        window,
        move |_| {
            // GTK's `close` does nothing to a window that was never shown.
            farewell(id);
            window.destroy();
        }
    ));
    Some(view)
}

fn has_cursor(field: &gtk::Entry) -> bool {
    // The focus is on the text inside the entry.
    field.delegate().is_some_and(|text| text.is_focus())
}

/// Hears of each key, click and touch in a window before the page does, and
/// leaves it to the page.
fn uses(view: &webkit::WebView, reporting: &Reporting) -> gtk::EventControllerLegacy {
    let uses = gtk::EventControllerLegacy::new();
    uses.set_propagation_phase(gtk::PropagationPhase::Capture);
    uses.connect_event(glib::clone!(
        #[weak]
        view,
        #[strong]
        reporting,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, event| {
            use gtk::gdk::EventType;
            let used = match event.event_type() {
                EventType::ButtonPress | EventType::TouchBegin => true,
                EventType::KeyPress => {
                    let key = event.downcast_ref::<gtk::gdk::KeyEvent>();
                    // The one held to leave for another window comes here too.
                    key.is_some_and(|key| !key.is_modifier())
                }
                _ => false,
            };
            if used {
                let uri = view.uri().unwrap_or_default();
                reporting.borrow_mut().used(&uri);
            }
            glib::Propagation::Proceed
        }
    ));
    uses
}

/// `content` is what the page is served by, which for a popup is not the view's own.
fn frame(
    id: wire::Window,
    app: &gtk::Application,
    near: Near,
    view: &webkit::WebView,
    content: webkit::UserContentManager,
    has_vault: bool,
    reporting: Option<Reporting>,
) -> (gtk::ApplicationWindow, gtk::Entry) {
    view.connect_web_process_terminated(|view, why| {
        let over = why == webkit::WebProcessTerminationReason::ExceededMemoryLimit;
        let at = view.uri().unwrap_or_default();
        view.load_alternate_html(&ended_page(over), &at, None);
    });
    show_proxy_who_asks(view, near);

    let theme = sc_config::load().theme;
    view.set_background_color(&chrome::rgba(chrome::page_ground(HOME, &theme)));

    let back = chrome::button(chrome::Icon::Back, "Back");
    let forward = chrome::button(chrome::Icon::Forward, "Forward");
    let reload = chrome::button(chrome::Icon::Reload, "Reload");
    let float = chrome::button(chrome::Icon::Float, "Picture-in-picture (Alt+P)");
    float.set_visible(false);
    let field = gtk::Entry::builder()
        .hexpand(true)
        .valign(gtk::Align::Center)
        .placeholder_text("Address or search")
        .input_purpose(gtk::InputPurpose::Url)
        .build();
    field.add_css_class("webxy-field");

    let bar = gtk::Box::new(gtk::Orientation::Horizontal, chrome::GAP);
    bar.add_css_class("webxy-bar");
    bar.append(&back);
    bar.append(&forward);
    bar.append(&reload);
    bar.append(&field);
    bar.append(&float);

    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let head = gtk::Box::new(gtk::Orientation::Vertical, 0);
    head.append(&bar);
    let label = gtk::Label::builder().wrap(true).xalign(0.0).build();
    label.add_css_class("webxy-notice");
    head.append(&label);
    column.append(&head);
    let vault = vault::Panel::new(id, &column);
    bar.append(vault.key());
    let whole = vault.widget().clone();
    if has_vault {
        vault::install(id, view, vault);
    }
    let storage = STAGE.with_borrow(|stage| stage.storage.clone());
    show_notice(&label, &storage);
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.add_css_class("webxy-page");
    page.set_overflow(gtk::Overflow::Hidden);
    page.append(view);
    column.append(&page);

    view.connect_enter_fullscreen(glib::clone!(
        #[weak]
        head,
        #[weak]
        page,
        #[upgrade_or]
        false,
        move |view| {
            if vault::is_asking(id) {
                vault::keep_small(view);
                return true;
            }
            head.set_visible(false);
            page.add_css_class("fullscreen");
            false
        }
    ));
    view.connect_leave_fullscreen(glib::clone!(
        #[weak]
        head,
        #[weak]
        page,
        #[upgrade_or]
        false,
        move |_| {
            head.set_visible(true);
            page.remove_css_class("fullscreen");
            false
        }
    ));

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Web")
        .decorated(false)
        .css_classes(["webxy"])
        .default_width(1100)
        .default_height(800)
        .child(&whole)
        .build();

    back.connect_clicked(glib::clone!(
        #[weak]
        view,
        move |_| view.go_back()
    ));
    forward.connect_clicked(glib::clone!(
        #[weak]
        view,
        move |_| view.go_forward()
    ));
    reload.connect_clicked(glib::clone!(
        #[weak]
        view,
        move |_| view.reload()
    ));
    field.connect_activate(glib::clone!(
        #[weak]
        view,
        move |field| {
            if let Some(to) = destination(&field.text()) {
                view.grab_focus();
                view.load_uri(&to);
            }
        }
    ));

    let steps = glib::clone!(
        #[weak]
        back,
        #[weak]
        forward,
        move |view: &webkit::WebView| {
            back.set_sensitive(view.can_go_back());
            forward.set_sensitive(view.can_go_forward());
        }
    );
    steps(view);
    let address = Rc::new(RefCell::new(glib::GString::new()));
    view.connect_uri_notify(glib::clone!(
        #[weak]
        field,
        move |view| {
            let uri = view.uri().unwrap_or_default();
            view.set_background_color(&chrome::rgba(chrome::page_ground(&uri, &theme)));
            let typed = field.text() != *address.borrow();
            if !(typed && has_cursor(&field)) {
                address.replace(if uri == HOME { "".into() } else { uri });
                field.set_text(&address.borrow());
            }
            steps(view);
        }
    ));
    view.connect_load_changed(glib::clone!(
        #[weak]
        back,
        #[weak]
        forward,
        #[weak]
        float,
        move |view, event| {
            back.set_sensitive(view.can_go_back());
            forward.set_sensitive(view.can_go_forward());
            if event == webkit::LoadEvent::Started {
                show_asked(id, "");
            }
            if event == webkit::LoadEvent::Committed {
                float.set_visible(false);
            }
        }
    ));
    view.connect_title_notify(glib::clone!(
        #[weak]
        window,
        move |view| {
            let title = view.title().filter(|t| !t.is_empty());
            window.set_title(Some(title.as_deref().unwrap_or("Web")));
        }
    ));
    // The binding's `connect_create` cannot answer with no view.
    view.connect_local("create", false, move |values| {
        let view = values.first()?.get::<webkit::WebView>().ok()?;
        let mut action = values.get(1)?.get::<webkit::NavigationAction>().ok()?;
        if action.navigation_type() != webkit::NavigationType::LinkClicked {
            let asked = action.request().and_then(|request| request.uri());
            let opened = if asked.as_deref().is_some_and(pip::asked) {
                open_pip(id, &view)
            } else {
                open_popup(id, &view)
            };
            let popup = opened.map(|view| view.upcast::<gtk::Widget>());
            return Some(popup.to_value());
        }
        let asked = action.request().and_then(|request| request.uri());
        if let Some(url) = asked.and_then(|url| block::page_url(&url)) {
            say(&wire::Said::New { id, url: Some(url) });
        }
        Some(None::<gtk::Widget>.to_value())
    });
    view.connect_load_failed_with_tls_errors(|view, uri, _, errors| {
        let page = format!(
            "<h2>This page is not coming through the profile's proxy</h2>\
             <p>{}</p><p>The connection was refused: {errors:?}.</p>",
            glib::markup_escape_text(uri)
        );
        view.load_alternate_html(&page, uri, None);
        true
    });

    if let Some(reporting) = &reporting {
        view.connect_load_changed(glib::clone!(
            #[strong]
            reporting,
            move |view, event| match event {
                webkit::LoadEvent::Started => {
                    let uri = view.uri().unwrap_or_default();
                    reporting.borrow_mut().began(&uri);
                }
                webkit::LoadEvent::Finished => settle(id, view, &reporting, true),
                _ => {}
            }
        ));
        view.connect_load_failed(glib::clone!(
            #[strong]
            reporting,
            move |_, _, uri, _| {
                reporting.borrow_mut().failed(uri);
                false
            }
        ));
        view.connect_uri_notify(glib::clone!(
            #[strong]
            reporting,
            move |view| settle(id, view, &reporting, false)
        ));
        view.connect_title_notify(glib::clone!(
            #[strong]
            reporting,
            move |view| settle(id, view, &reporting, false)
        ));
        // Or the engine asks whether to leave, and waits in a window no one is at.
        view.connect_script_dialog(glib::clone!(
            #[strong]
            reporting,
            move |_, dialog| {
                let asks = dialog.dialog_type() == webkit::ScriptDialogType::BeforeUnloadConfirm;
                let leaves = asks && reporting.borrow().follows();
                if leaves {
                    dialog.confirm_set_confirmed(true);
                }
                leaves
            }
        ));
        window.add_controller(uses(view, reporting));
    }

    let turn = glib::clone!(
        #[weak]
        view,
        move || {
            if !close_pip(id) {
                pip::ask(&view);
            }
        }
    );
    float.connect_clicked(glib::clone!(
        #[strong]
        turn,
        move |_| turn()
    ));

    let keys = gtk::ShortcutController::new();
    keys.set_scope(gtk::ShortcutScope::Global);
    let key = |trigger: &str, run: Box<dyn Fn() + 'static>| {
        keys.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string(trigger),
            Some(gtk::CallbackAction::new(move |_, _| {
                run();
                glib::Propagation::Stop
            })),
        ));
    };
    key(
        "<Control>l",
        Box::new(glib::clone!(
            #[weak]
            field,
            move || {
                field.grab_focus();
                field.select_region(0, -1);
            }
        )),
    );
    key(
        "<Alt>Left",
        Box::new(glib::clone!(
            #[weak]
            view,
            move || view.go_back()
        )),
    );
    key(
        "<Alt>Right",
        Box::new(glib::clone!(
            #[weak]
            view,
            move || view.go_forward()
        )),
    );
    key(
        "<Control>r",
        Box::new(glib::clone!(
            #[weak]
            view,
            move || view.reload()
        )),
    );
    key("<Control><Shift>l", Box::new(move || vault::keys(id)));
    key(
        "<Control>n",
        Box::new(move || {
            show_asked(id, "");
            say(&wire::Said::New { id, url: None });
        }),
    );
    key("<Alt>p", Box::new(turn));
    window.add_controller(keys);
    window.connect_close_request(move |_| {
        farewell(id);
        glib::Propagation::Proceed
    });

    STAGE.with_borrow_mut(|stage| {
        let drawn = Drawn {
            window: window.clone(),
            view: view.clone(),
            label,
            server: String::new(),
            asked: String::new(),
            reporting,
            content,
            float,
            pip: glib::WeakRef::new(),
        };
        stage.windows.insert(id, drawn);
    });
    (window, field)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &str, named: Option<&str>) -> Result<Args, String> {
        parse(
            line.split_whitespace().map(str::to_owned),
            named.map(str::to_owned),
            None,
        )
    }

    #[test]
    fn a_process_group_is_read_past_a_name_with_spaces_and_brackets() {
        let stat = "4242 (Web (x) Content) S 4100 4101 4101 0 -1 4194560 1 0";
        assert_eq!(group_of(stat), Some(4101));
        assert_eq!(group_of("nonsense"), None);
    }

    #[test]
    fn an_address_is_gone_to_and_anything_else_is_searched_for() {
        assert_eq!(
            destination("example.com").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            destination(" http://localhost:8000/x ").as_deref(),
            Some("http://localhost:8000/x")
        );
        assert_eq!(
            destination("fjord weather").as_deref(),
            Some("https://duckduckgo.com/?q=fjord%20weather")
        );
        assert_eq!(destination("  "), None);
    }

    #[test]
    fn a_file_or_an_address_of_another_scheme_is_never_searched_for() {
        for local in [
            "file:///home/me/notes.html",
            "/home/me/notes.html",
            "~/notes.html",
            "./notes.html",
            "../notes.html",
            "mailto:me@example.org",
            "javascript:alert(1)",
            "data:text/html,secret",
            "ftp://files.example.org/a",
            "smb://nas/share/my notes.html",
        ] {
            assert_eq!(destination(local), None, "{local}");
        }
        assert_eq!(
            destination("rust: the book").as_deref(),
            Some("https://duckduckgo.com/?q=rust%3A%20the%20book")
        );
        assert_eq!(
            destination("localhost:8000").as_deref(),
            Some("http://localhost:8000")
        );
    }

    #[test]
    fn a_proxy_is_a_host_and_port_with_http_dropped_and_another_scheme_or_a_user_refused() {
        assert_eq!(proxy_address("10.0.0.2:7298").unwrap(), "10.0.0.2:7298");
        assert_eq!(proxy_address("http://box:7298/").unwrap(), "box:7298");
        assert_eq!(proxy_address("HTTP://[::1]:7298").unwrap(), "[::1]:7298");
        assert!(proxy_address("https://box:7298").is_err());
        assert!(proxy_address("socks5://box:1080").is_err());
        assert!(proxy_address("http://me:secret@box:7298").is_err());
        assert!(proxy_address("me@box:7298").is_err());
        assert!(proxy_address("box").is_err());
        assert!(proxy_address("box:7298/path").is_err());
        assert!(proxy_address("box/x:7298").is_err());
        assert!(proxy_address(":7298").is_err());
        assert!(proxy_address("box:99999").is_err());
    }

    #[test]
    fn the_profile_is_this_machines_unless_a_proxy_is_named() {
        let plain = parsed("example.com", None).unwrap();
        assert!(plain.local && !plain.take);
        assert_eq!(plain.proxy, LOCAL);
        assert_eq!(plain.address.as_deref(), Some("example.com"));

        let named = parsed("--take", Some("box:7298")).unwrap();
        assert!(!named.local && named.take);
        assert_eq!(named.proxy, "box:7298");
        assert!(!parsed("--proxy http://box:1/", None).unwrap().local);
        assert!(parsed("", Some("")).unwrap().local);

        assert!(parsed("--proxy", None).is_err());
        assert!(parsed("--token", None).is_err());
        assert!(parsed("--pin", None).is_err());
        assert!(parsed("--bogus", None).is_err());
        assert!(parsed("", Some("ftp://box:21")).is_err());
        assert_eq!(parsed("--help", None).err(), Some(String::new()));
    }

    #[test]
    fn the_token_is_on_no_command_line_webxy_writes() {
        let line = "--token abc123 --pin def456 --take --proxy box:7298 example.com";
        let args = parsed(line, None).unwrap();
        assert_eq!(args.token.as_deref(), Some("abc123"));
        assert_eq!(args.pin.as_deref(), Some("def456"));
        let host = host_args(&args);
        assert_eq!(host, ["--proxy", "box:7298", "--take"]);
        let again = parse(host.into_iter(), None, None).unwrap();
        assert_eq!(again.proxy, "box:7298");
        assert!(again.take && !again.local && again.token.is_none() && again.pin.is_none());
        assert!(host_args(&parsed("example.com", None).unwrap()).is_empty());

        let passed = window_args("box:7298");
        assert_eq!(passed, ["--proxy", "box:7298"]);
        let again = parse(passed.into_iter(), None, None).unwrap();
        assert_eq!(again.proxy, "box:7298");
        assert!(again.token.is_none() && again.address.is_none());
    }

    const BLOCK: &str = "block:0f8fad5b-d9cb-469f-a165-70867728950e";

    #[test]
    fn a_blocks_window_is_named_by_its_block_and_its_server() {
        let line = format!("--block {BLOCK}");
        let args = parsed(&line, None).unwrap();
        let ids = args.block.clone().unwrap();
        assert_eq!((ids.block.as_str(), ids.server), (BLOCK, None));
        assert_eq!(host_args(&args), ["--block", BLOCK]);

        let from = |line: &str, server: Option<&str>| {
            let it = line.split_whitespace().map(str::to_owned);
            parse(it, None, server.map(str::to_owned)).map(|args| args.block.unwrap().server)
        };
        let named = format!("{line} --server https://box:7443");
        let socket = "unix:///run/user/1000/rex/server.sock";
        assert_eq!(
            from(&named, None).unwrap().as_deref(),
            Some("https://box:7443")
        );
        assert_eq!(
            from(&named, Some(socket)).unwrap().as_deref(),
            Some("https://box:7443")
        );
        assert_eq!(from(&line, Some(socket)).unwrap().as_deref(), Some(socket));
        assert_eq!(from(&line, Some("")).unwrap(), None);

        let args = parsed(&named, None).unwrap();
        let host = host_args(&args);
        assert_eq!(host[2..], ["--server", "https://box:7443"]);
        let again = parse(host.into_iter(), None, None).unwrap();
        assert_eq!(again.block, args.block);
    }

    #[test]
    fn a_proxy_named_by_the_environment_is_not_read_for_a_block() {
        let line = format!("--block {BLOCK}");
        for named in ["ftp://box:21", "box:7298"] {
            let args = parsed(&line, Some(named)).unwrap();
            assert_eq!(host_args(&args), ["--block", BLOCK]);
        }
    }

    #[test]
    fn a_blocks_window_takes_no_address_and_nothing_of_another_window() {
        let line = format!("--block {BLOCK}");
        let alone = [
            "example.com",
            "--window",
            "--proxy box:7298",
            "--token abc",
            "--pin abc",
            "--take",
        ];
        for with in alone {
            let refused = parsed(&format!("{line} {with}"), None).err().unwrap();
            assert!(refused.contains("does not go with --block"), "{refused}");
            assert!(parsed(&format!("{with} {line}"), None).is_err());
        }
        assert!(parsed("--server https://box:7443 example.com", None).is_err());
        assert!(parsed("--block", None).is_err());
        assert!(parsed("--block block:7", None).is_err());
        assert!(parsed(&format!("{line} --server --autostart"), None).is_err());
        assert!(parsed(&format!("{line} --server"), None).is_err());
    }

    #[test]
    fn the_engine_is_started_without_what_is_rexs_or_one_launchs() {
        for name in [
            "REX_SERVER",
            "REX_BLOCK",
            "REX_SESSION",
            "WEBXY_REX",
            "WEBXY_HOST",
            "WEBXY_PROXY",
            "XDG_ACTIVATION_TOKEN",
            "DESKTOP_STARTUP_ID",
        ] {
            assert!(kept_from_engine(name), "{name}");
        }
        for name in [
            "HOME",
            "WAYLAND_DISPLAY",
            "XDG_RUNTIME_DIR",
            "WEBXY_DATA",
            "TREX_X",
        ] {
            assert!(!kept_from_engine(name), "{name}");
        }
    }

    #[test]
    fn a_webxy_that_was_given_no_token_has_springchick_say_where_it_was_run() {
        let asked = || Some("theirs".to_owned());
        let shell = b"WAYLAND_DISPLAY=springchick-1\0REX_BLOCK=block:7\0";
        assert_eq!(token(shell, asked), "theirs");
        assert_eq!(token(b"REX_BLOCK=block:7\0", asked), "theirs");
        assert_eq!(token(b"XDG_ACTIVATION_TOKEN=ours\0", asked), "ours");
    }

    #[test]
    fn on_another_compositor_no_springchick_is_asked() {
        for display in ["wayland-0", "/run/user/1000/wayland-1"] {
            let environ = format!("WAYLAND_DISPLAY={display}\0");
            let asked = || panic!("asked on {display}");
            assert_eq!(token(environ.as_bytes(), asked), "");
            assert!(!on_springchick(environ.as_bytes()));
        }
        assert!(on_springchick(b"WAYLAND_DISPLAY=springchick-0\0"));
        assert!(on_springchick(b"HOME=/home/fox\0"), "as from a service");
    }

    #[test]
    fn a_webxy_is_a_page_unless_it_is_told_of_a_profile_or_to_be_a_window() {
        let page = |line: &str, named: Option<&str>| parsed(line, named).unwrap().page;
        assert!(page("", None));
        assert!(page("example.com", None));
        assert!(
            page("example.com", Some("")),
            "a name that is empty is none"
        );
        assert!(!page("example.com", Some("box:7298")));
        for own in [
            "--window",
            "--proxy box:7298",
            "--token t",
            "--pin p",
            "--take",
        ] {
            assert!(!page(own, None), "{own}");
            assert!(!page(&format!("{own} example.com"), None), "{own}");
            assert!(!page(&format!("example.com {own}"), None), "{own}");
        }
    }

    #[test]
    fn a_page_is_asked_for_at_the_address_a_window_would_go_to() {
        let asked = |typed: Option<&str>| {
            let mut line = String::new();
            let ask = |asks: &str| {
                asks.clone_into(&mut line);
                Ok(format!("ok {BLOCK}"))
            };
            let made = is_page(typed, ask, |_| panic!("springchick answered"));
            (made, line)
        };
        let page = |url: &str| (true, format!("page {url}"));
        assert_eq!(asked(None), page("about:blank"));
        assert_eq!(asked(Some("example.com")), page("https://example.com"));
        assert_eq!(
            asked(Some("two words")),
            page("https://duckduckgo.com/?q=two%20words")
        );
        let nowhere = asked(Some("file:///etc/hostname"));
        assert_eq!(nowhere, page("about:blank"));
    }

    #[test]
    fn where_no_springchick_answers_the_page_is_made_beside_the_terminal() {
        let none = |_: &str| Err("cannot connect".to_owned());
        let mut made = String::new();
        let beside = |url: &str| {
            url.clone_into(&mut made);
            Some(Ok(BLOCK.to_owned()))
        };
        assert!(is_page(Some("example.com"), none, beside));
        assert_eq!(made, "https://example.com");
        assert!(!is_page(None, none, |_| None), "in no terminal");
        assert!(!is_page(None, none, |_| Some(Err(Unmade::NoCreator))));
    }

    #[test]
    fn without_a_page_there_is_a_window() {
        let answered = |_: &str| -> Option<_> { panic!("springchick answered") };
        for answer in ["err no Rex session on this workspace", "ok locked", ""] {
            assert!(
                !is_page(None, |_| Ok(answer.to_owned()), answered),
                "{answer}"
            );
        }
        assert_eq!(
            no_page("springchick", "err no Rex session on this workspace\n"),
            "webxy: springchick made no page, so a restart loses this window: \
             no Rex session on this workspace"
        );
        assert_eq!(
            no_page("the Rex server", &Unmade::NoCreator.to_string()),
            "webxy: the Rex server made no page, so a restart loses this window: \
             the Rex server's init.lua declares no plugin for it"
        );
    }

    #[test]
    fn a_hold_falls_due_on_a_turn_of_the_watch() {
        assert_eq!(HOLD_EVERY % WATCH_EVERY, 0);
    }

    #[test]
    fn a_host_ends_with_its_last_window_or_when_none_is_asked_for() {
        let (mut desk, _told) = desk();
        let none = Duration::ZERO;
        assert!(!desk.finished(none));
        assert!(desk.finished(HOST_IDLE));
        desk.served = true;
        assert!(desk.finished(none));
        desk.plain(1, Asker::Window(0), String::new(), None);
        assert!(!desk.finished(HOST_IDLE * 100));
    }

    #[test]
    fn a_host_that_can_draw_no_more_ends_and_sends_who_asks_to_the_next() {
        let (display, compositor) = UnixStream::pair().unwrap();
        display.set_nonblocking(true).unwrap();
        let (mut no_display, _one) = Pages::opened("display");
        no_display.desk.display = Some(Ok(display));
        assert!(!no_display.desk.finished(HOST_IDLE));
        drop(compositor);
        link::tests::until("the display is gone", || {
            host::gone(&no_display.desk.display)
        });
        let (mut no_process, _two) = Pages::opened("process");
        no_process.desk.child.kill().unwrap();
        no_process.desk.child.wait().unwrap();

        for mut pages in [no_display, no_process] {
            let mut stub = BufReader::new(pages.asks());
            assert_eq!(pages.desk.windows.len(), 1);
            let reply = wire::reply(&next_line(&mut stub));
            assert_eq!(reply, Some(wire::Reply::Closing));
            assert!(pages.desk.finished(Duration::ZERO));
            pages.ends();
        }
    }

    #[test]
    fn a_host_that_ends_waits_for_its_windows_and_sends_all_others_to_the_next() {
        let (mut pages, open) = Pages::opened("ends");
        let waits = pages.asks();
        let (mut process, _) = group_running("sleep 60");
        std::mem::swap(&mut pages.desk.child, &mut process);
        pages.desk.close();
        for stub in [waits, pages.asks()] {
            let reply = wire::reply(&next_line(&mut BufReader::new(stub)));
            assert_eq!(reply, Some(wire::Reply::Closing));
        }
        pages.hears_an_answer();
        assert!(!pages.desk.finished(Duration::ZERO));
        pages.desk.take(Msg::Said(wire::Said::End { id: 1 }));
        assert!(pages.desk.finished(Duration::ZERO));
        let mut open = BufReader::new(open);
        for reply in [wire::Reply::Opened, wire::Reply::Closed] {
            assert_eq!(wire::reply(&next_line(&mut open)), Some(reply));
        }
        std::mem::swap(&mut pages.desk.child, &mut process);
        process.kill().unwrap();
        pages.ends();
    }

    #[test]
    fn a_webxy_that_is_gone_before_its_window_is_open_gets_none() {
        let mut pages = Pages::new("hung");
        let _stub = pages.asks();
        pages.desk.take(Msg::Hung(1));
        assert_eq!(pages.desk.windows.len(), 0);
        pages.hears_an_answer();
        pages.is_told_nothing();
        pages.ends();
    }

    fn desk() -> (Desk, BufReader<std::process::ChildStdout>) {
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let told = BufReader::new(child.stdout.take().unwrap());
        let desk = Desk {
            child,
            display: None,
            rex: link::Rex::new(block::Ids::default()),
            hears: mpsc::channel().0,
            windows: BTreeMap::new(),
            next: 1,
            followers: HashMap::new(),
            done: Vec::new(),
            served: false,
            closing: false,
            lost: false,
            storage: String::new(),
            engine: String::new(),
            way: way_to(nowhere()),
        };
        (desk, told)
    }

    fn next_line(from: &mut impl BufRead) -> String {
        let mut line = String::new();
        from.read_line(&mut line).unwrap();
        line
    }

    #[test]
    fn a_window_asked_for_from_a_window_is_the_hosts_until_it_closes() {
        let (mut desk, mut told) = desk();
        let open = |id| wire::Told::Open {
            id,
            token: String::new(),
            url: String::new(),
            session: String::new(),
            block: false,
            reported: false,
        };
        let new = |id| Msg::Said(wire::Said::New { id, url: None });
        let end = |id| Msg::Said(wire::Said::End { id });
        let stays = |desk: &mut Desk| !desk.finished(HOST_IDLE);

        let (stub, hosts) = UnixStream::pair().unwrap();
        stub.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut stub = BufReader::new(stub);
        let request = wire::Request {
            token: String::new(),
            address: None,
            block: None,
            springchick: false,
        };
        desk.take(Msg::Asked(request, hosts));
        assert_eq!(wire::told(&next_line(&mut told)), Some(open(1)));
        assert_eq!(
            wire::reply(&next_line(&mut stub)),
            Some(wire::Reply::Opened)
        );

        desk.take(new(1));
        assert_eq!(wire::told(&next_line(&mut told)), Some(open(2)));
        assert_eq!(desk.windows.len(), 2);
        desk.take(new(7));
        assert_eq!(desk.windows.len(), 2);

        desk.take(end(1));
        assert_eq!(
            wire::reply(&next_line(&mut stub)),
            Some(wire::Reply::Closed)
        );
        assert_eq!(desk.windows.len(), 1);
        assert!(stays(&mut desk));
        desk.take(new(2));
        assert_eq!(wire::told(&next_line(&mut told)), Some(open(3)));
        let url = "https://example.com/a".to_owned();
        desk.take(Msg::Said(wire::Said::New {
            id: 3,
            url: Some(url.clone()),
        }));
        let linked = wire::Told::Open {
            id: 4,
            token: String::new(),
            url,
            session: String::new(),
            block: false,
            reported: false,
        };
        assert_eq!(wire::told(&next_line(&mut told)), Some(linked));
        desk.take(end(4));
        desk.take(end(2));
        assert!(stays(&mut desk));
        desk.take(end(3));
        assert!(!stays(&mut desk));

        desk.take(new(3));
        desk.close();
        desk.take(new(3));
        assert_eq!(desk.windows.len(), 0);
        assert_eq!(next_line(&mut told), "");
        assert!(desk.child.wait().unwrap().success());
    }

    #[test]
    fn a_popup_keeps_the_host_after_the_window_that_opened_it_and_until_it_closes() {
        let (mut desk, mut told) = desk();
        desk.served = true;
        desk.plain(1, Asker::Window(0), String::new(), None);
        next_line(&mut told);
        let id = wire::POPUPS + 1;
        desk.take(Msg::Said(wire::Said::Popup { id, from: 1 }));
        desk.take(Msg::Said(wire::Said::End { id: 1 }));
        assert!(!desk.finished(HOST_IDLE));
        desk.take(Msg::Said(wire::Said::End { id }));
        assert!(desk.finished(HOST_IDLE));

        desk.closing = true;
        desk.take(Msg::Said(wire::Said::Popup { id, from: 1 }));
        assert_eq!(
            wire::told(&next_line(&mut told)),
            Some(wire::Told::Close { id })
        );
        desk.close();
        assert!(desk.child.wait().unwrap().success());
    }

    /// A desk that shows pages of the stand-in's server.
    struct Pages {
        desk: Desk,
        told: BufReader<std::process::ChildStdout>,
        heard: Receiver<Msg>,
        dir: PathBuf,
        ids: block::Ids,
    }

    impl Pages {
        fn new(name: &str) -> Self {
            let (rex, dir) = link::tests::stand_in(&format!("desk-{name}"));
            let (mut desk, told) = desk();
            let (hears, heard) = mpsc::channel();
            let ids = rex.ids.clone();
            (desk.rex, desk.hears) = (rex, hears);
            std::fs::write(dir.join("stay"), "").unwrap();
            let pages = Pages {
                desk,
                told,
                heard,
                dir,
                ids,
            };
            pages.answers("a", 3, 2);
            pages
        }

        fn opened(name: &str) -> (Self, UnixStream) {
            let mut pages = Self::new(name);
            let stub = pages.asks();
            pages.hears_an_answer();
            let open = pages.told();
            assert!(
                matches!(&open, Some(wire::Told::Open { id: 1, url, .. }) if url == &at("a")),
                "{open:?}"
            );
            (pages, stub)
        }

        fn asks(&mut self) -> UnixStream {
            let (stub, hosts) = UnixStream::pair().unwrap();
            stub.set_read_timeout(Some(Duration::from_secs(20)))
                .unwrap();
            let request = wire::Request {
                token: String::new(),
                address: None,
                block: Some(self.ids.clone()),
                springchick: false,
            };
            self.desk.take(Msg::Asked(request, hosts));
            stub
        }

        fn answers(&self, name: &str, revision: u64, asked: u64) {
            let url = at(name);
            let page = format!(r#"{{"url":"{url}","revision":{revision},"asked":{asked}}}"#);
            self.says("answer", &page);
        }

        fn says(&self, file: &str, text: &str) {
            std::fs::write(self.dir.join("next"), text).unwrap();
            std::fs::rename(self.dir.join("next"), self.dir.join(file)).unwrap();
        }

        fn news(&mut self, news: link::News) {
            self.desk.take(Msg::News(self.ids.server.clone(), news));
        }

        fn event(&mut self, event: block::Event) {
            self.news(link::News::Event(event));
        }

        /// What Rex says when the block is moved.
        fn moves(&mut self) {
            let (left, came) = (self.look(), self.look());
            self.event(left);
            self.event(came);
        }

        fn look(&self) -> block::Event {
            block::Event::Look(Some(self.ids.block.clone()))
        }

        fn asked_to_go(&self, name: &str, revision: u64) -> block::Event {
            block::Event::Go {
                block: self.ids.block.clone(),
                url: at(name),
                revision: Some(revision),
            }
        }

        fn reported_at(&self, name: &str, revision: u64) -> block::Event {
            block::Event::Changed {
                block: self.ids.block.clone(),
                url: at(name),
                revision,
            }
        }

        fn looks(&self) -> u64 {
            self.desk.windows[&1].block.as_ref().unwrap().looks
        }

        /// The news is the test's to say, and not the stand-in's stream's.
        fn hears_an_answer(&mut self) {
            let next = || self.heard.recv_timeout(Duration::from_secs(20)).unwrap();
            let answer = std::iter::repeat_with(next).find(|msg| !matches!(msg, Msg::News(..)));
            self.desk.take(answer.unwrap());
        }

        fn told(&mut self) -> Option<wire::Told> {
            wire::told(&next_line(&mut self.told))
        }

        fn is_told_nothing(&mut self) {
            let mark = wire::Told::Close { id: u64::MAX };
            self.desk.tell(&mark);
            assert_eq!(self.told(), Some(mark));
        }

        fn ends(mut self) {
            self.desk.close();
            assert_eq!(next_line(&mut self.told), "");
            link::tests::until("the stand-in writes no more", || {
                std::fs::remove_dir_all(&self.dir).is_ok()
            });
        }
    }

    fn at(name: &str) -> String {
        format!("https://{name}.example/")
    }

    fn gone() -> Result<block::Page, link::Fail> {
        let why = "not found".to_owned();
        Err(link::Fail { gone: true, why })
    }

    #[test]
    fn a_blocks_window_is_sent_where_it_was_asked_to_go_once_however_it_hears_of_it() {
        let (mut pages, _stub) = Pages::opened("sent");
        let go = |name: &str| {
            let url = at(name);
            Some(wire::Told::Go { id: 1, url })
        };

        pages.event(pages.asked_to_go("b", 4));
        assert_eq!(pages.told(), go("b"));
        pages.event(pages.asked_to_go("b", 4));

        pages.answers("c", 6, 6);
        pages.news(link::News::Server(String::new()));
        assert!(matches!(
            pages.told(),
            Some(wire::Told::Server { id: 1, .. })
        ));
        pages.hears_an_answer();
        assert_eq!(pages.told(), go("c"));

        pages.says(
            "answer",
            r#"{"revision":8,"stale":true,"url":"https://d.example/"}"#,
        );
        pages.desk.take(Msg::Said(wire::Said::Report {
            id: 1,
            number: 1,
            url: at("c"),
            title: String::new(),
            session: String::new(),
        }));
        pages.hears_an_answer();
        assert_eq!(pages.told(), go("d"));
        let reported = link::tests::reported(&pages.dir);
        assert_eq!(reported, [(at("c"), 6)]);
        pages.event(pages.asked_to_go("d", 8));

        pages.desk.take(Msg::Said(wire::Said::End { id: 1 }));
        for reporter in pages.desk.done.drain(..) {
            reporter.join(Instant::now() + Duration::from_secs(20));
        }
        pages.desk.take(Msg::Missed(1, at("e")));
        pages.ends();
    }

    #[test]
    fn a_window_follows_what_another_reported_once_the_block_is_still() {
        let (mut pages, _stub) = Pages::opened("follows");
        pages.says(
            "answer",
            r#"{"url":"https://c.example/","session":"QUJD","revision":5,"asked":2}"#,
        );
        for (name, revision) in [("b", 4), ("c", 5)] {
            pages.event(pages.reported_at(name, revision));
        }
        pages.desk.look_again();
        assert_eq!(pages.looks(), 1);
        link::tests::until("the look", || {
            pages.desk.look_again();
            pages.looks() == 2
        });
        pages.hears_an_answer();
        let to = block::Follow {
            url: at("c"),
            session: "QUJD".to_owned(),
            asked: false,
        };
        let follow = wire::Told::Follow {
            id: 1,
            to,
            heard: 0,
        };
        assert_eq!(pages.told(), Some(follow));
        pages.event(pages.reported_at("c", 5));
        std::thread::sleep(block::STILL);
        pages.desk.look_again();
        assert_eq!(pages.looks(), 2);
        pages.is_told_nothing();
        pages.ends();
    }

    #[test]
    fn a_window_does_not_follow_its_own_report() {
        let (mut pages, _stub) = Pages::opened("own");
        pages.says("answer", r#"{"revision":4}"#);
        pages.desk.take(Msg::Said(wire::Said::Report {
            id: 1,
            number: 1,
            url: at("b"),
            title: String::new(),
            session: String::new(),
        }));
        pages.event(pages.reported_at("b", 4));
        std::thread::sleep(block::STILL);
        pages.desk.look_again();
        assert_eq!(pages.looks(), 1);
        pages.is_told_nothing();
        pages.ends();
    }

    #[test]
    fn a_block_that_changes_while_its_window_is_on_its_way_is_looked_at_again() {
        let mut pages = Pages::new("changes");
        let _stub = pages.asks();
        pages.event(pages.reported_at("b", 4));
        assert_eq!(pages.looks(), 2);
        pages.ends();
    }

    #[test]
    fn a_page_that_is_moved_keeps_its_window() {
        let (mut pages, _stub) = Pages::opened("moved");
        pages.moves();
        pages.hears_an_answer();
        pages.hears_an_answer();
        pages.is_told_nothing();
        pages.ends();
    }

    #[test]
    fn of_a_page_that_moves_again_and_again_only_the_last_look_counts() {
        let (mut pages, _stub) = Pages::opened("again");
        for _ in 0..3 {
            pages.moves();
        }
        for look in 1..7 {
            pages.desk.take(Msg::Looked(1, look, gone()));
        }
        pages.is_told_nothing();
        pages.desk.take(Msg::Looked(1, 7, gone()));
        assert_eq!(pages.told(), Some(wire::Told::Close { id: 1 }));
        pages.ends();
    }

    #[test]
    fn a_page_that_is_moved_while_its_window_is_on_its_way_gets_it() {
        let mut pages = Pages::new("early");
        let stub = pages.asks();
        pages.moves();
        pages.desk.take(Msg::Looked(1, 1, gone()));
        assert_eq!(pages.desk.windows.len(), 1);
        while pages.desk.reporter(1).is_none() {
            pages.hears_an_answer();
        }
        assert!(matches!(pages.told(), Some(wire::Told::Open { id: 1, .. })));
        let opened = next_line(&mut BufReader::new(stub));
        assert_eq!(wire::reply(&opened), Some(wire::Reply::Opened));
        pages.ends();
    }

    #[test]
    fn a_page_that_closes_loses_its_window_and_one_whose_server_or_plugin_is_away_does_not() {
        let (mut pages, _stub) = Pages::opened("closes");
        for away in ["away", "refuse"] {
            pages.says(away, "");
            pages.event(pages.look());
            pages.hears_an_answer();
            pages.is_told_nothing();
            std::fs::remove_file(pages.dir.join(away)).unwrap();
        }
        pages.says("gone", &pages.ids.block);
        pages.event(pages.look());
        pages.hears_an_answer();
        assert_eq!(pages.told(), Some(wire::Told::Close { id: 1 }));
        pages.ends();
    }

    #[test]
    fn a_page_closed_while_its_server_was_not_heard_loses_its_window_when_it_is() {
        let (mut pages, _stub) = Pages::opened("back");
        pages.says("gone", &pages.ids.block);
        for text in [link::AWAY, ""] {
            pages.news(link::News::Server(text.to_owned()));
            let text = text.to_owned();
            assert_eq!(pages.told(), Some(wire::Told::Server { id: 1, text }));
        }
        pages.hears_an_answer();
        assert_eq!(pages.told(), Some(wire::Told::Close { id: 1 }));
        pages.ends();
    }

    #[test]
    fn a_session_that_ends_has_every_page_of_its_server_looked_at_and_no_other() {
        let mut pages = Pages::new("session");
        let (_one, _two) = (pages.asks(), pages.asks());
        let here = pages.ids.server.replace("elsewhere".to_owned());
        let _three = pages.asks();
        pages.ids.server = here;
        pages.event(block::Event::Look(None));
        let shown = pages.desk.windows.values();
        let looks: Vec<_> = shown
            .map(|shown| shown.block.as_ref().unwrap().looks)
            .collect();
        assert_eq!(looks, [2, 2, 1]);
        pages.ends();
    }

    #[test]
    fn a_page_that_cannot_be_shown_says_why_to_who_asked() {
        let mut pages = Pages::new("refused");
        pages.says("gone", &pages.ids.block);
        let mut stub = BufReader::new(pages.asks());
        pages.hears_an_answer();
        let reply = wire::reply(&next_line(&mut stub));
        assert!(
            matches!(&reply, Some(wire::Reply::Refused { why }) if why.contains("not found")),
            "{reply:?}"
        );

        let ids = pages.ids.clone();
        let host = block::Opener::Host;
        pages.desk.take(Msg::Added(7, host, Ok(ids)));
        pages.hears_an_answer();
        let told = pages.told();
        assert!(
            matches!(&told, Some(wire::Told::Notice { id: 7, text }) if text.contains("not found")),
            "{told:?}"
        );
        assert_eq!(pages.desk.windows.len(), 0);
        pages.ends();
    }

    #[test]
    fn a_server_is_followed_once_and_for_as_long_as_a_page_of_it_has_a_window() {
        let (mut pages, _stub) = Pages::opened("followed");
        let _other = pages.asks();
        pages.hears_an_answer();
        assert_eq!(pages.desk.followers.len(), 1);
        pages.desk.take(Msg::Said(wire::Said::End { id: 1 }));
        assert_eq!(pages.desk.followers.len(), 1);
        pages.says("gone", &pages.ids.block);
        let _refused = pages.asks();
        pages.desk.take(Msg::Said(wire::Said::End { id: 2 }));
        assert_eq!(pages.desk.followers.len(), 1);
        pages.hears_an_answer();
        assert_eq!(pages.desk.followers.len(), 0);
        pages.told();
        pages.ends();
    }

    #[test]
    fn a_host_that_is_ending_follows_no_server_whose_news_would_keep_it() {
        let (mut pages, _stub) = Pages::opened("ending");
        assert_eq!(pages.desk.followers.len(), 1);
        pages.desk.close();
        assert_eq!(pages.desk.followers.len(), 0);
        pages.ends();
    }

    #[test]
    fn a_closed_way_is_said_in_the_windows_until_it_is_open_again() {
        let (mut pages, _stub) = Pages::opened("way");
        let (way, _asks) = stand_in(vec![says(200, "")]);
        pages.desk.way = ended(way, &pages.desk.rex, &pages.dir);
        pages.desk.mend();
        let said = pages.told();
        assert!(
            matches!(&said, Some(wire::Told::Storage { text }) if text.contains("no session")),
            "{said:?}"
        );
        pages.says("sessions", "session:there");
        pages.desk.mend();
        let text = String::new();
        assert_eq!(pages.told(), Some(wire::Told::Storage { text }));
        pages.desk.mend();
        pages.is_told_nothing();
        pages.ends();
    }

    #[test]
    fn a_page_the_shell_opens_or_that_was_not_made_opens_no_window_here() {
        let (mut desk, mut told) = desk();
        let ids = block::Ids {
            block: "block:0f8fad5b-d9cb-469f-a165-70867728950e".to_owned(),
            server: None,
        };
        desk.take(Msg::Added(4, block::Opener::Shell, Ok(ids)));
        assert_eq!(desk.windows.len(), 0);
        assert_eq!(desk.next, 1);
        let why = "no page was made beside block:…: server is not answering".to_owned();
        desk.take(Msg::Added(4, block::Opener::Host, Err(why.clone())));
        assert_eq!(
            wire::told(&next_line(&mut told)),
            Some(wire::Told::Notice {
                id: 4,
                text: format!("No new window: {why}"),
            })
        );
        assert_eq!(desk.windows.len(), 0);
        desk.close();
        assert_eq!(next_line(&mut told), "");
    }

    #[test]
    fn a_window_says_of_the_storage_and_of_its_own_session() {
        assert_eq!(notice_text("", "", ""), "");
        assert_eq!(notice_text("Storage.", "", ""), "Storage.");
        assert_eq!(notice_text("", "Server.", ""), "Server.");
        assert_eq!(notice_text("Storage.", "Server.", ""), "Storage.\nServer.");
        assert_eq!(notice_text("", "", "No new window."), "No new window.");
        assert_eq!(notice_text("Storage.", "", "Asked."), "Storage.\nAsked.");
    }

    #[test]
    fn a_window_is_named_in_at_most_64_letters_digits_and_dashes() {
        assert_eq!(window_name("fox.local\n", 4242), "fox-local-4242");
        let long = window_name(&"næringsliv.example ".repeat(9), u32::MAX);
        assert_eq!(long.len(), 64);
        assert!(long.ends_with("-4294967295"));
        assert!(long.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
        assert_eq!(window_name("", 7), "-7");
        assert_eq!(pid_of(&long), Some(u32::MAX));
    }

    #[test]
    fn a_leftover_folder_is_one_whose_keeper_is_gone() {
        assert_eq!(pid_of("fox-local-4242"), Some(4242));
        assert_eq!(pid_of("-7"), Some(7));
        assert_eq!(pid_of("proxy.log"), None);
        assert_eq!(pid_of("fox-local"), None);

        let env = b"HOME=/home/fox\0WEBXY_PROXY=box:1\0";
        assert!(is_keeper("/usr/bin/webxy", env));
        assert!(is_keeper("/nix/store/x/bin/.webxy-wrapped (deleted)", env));
        assert!(!is_keeper("/usr/bin/webxy-proxy", env));
        assert!(!is_keeper("/usr/bin/foot", env));
        assert!(!is_keeper(
            "/usr/bin/webxy",
            b"HOME=/home/fox\0WEBXY_DATA=/run/user/1000/webxy/fox-1/data\0"
        ));
        assert!(!keeper_lives(u32::MAX));
    }

    #[test]
    fn a_folder_left_by_a_window_that_is_gone_is_swept_and_others_stay() {
        let base = std::env::temp_dir().join(format!("webxy-sweep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let left = base.join(format!("fox-{}", u32::MAX));
        let mine = std::fs::read_to_string("/proc/self/stat").unwrap();
        let running = base.join(format!("fox-{}", u32::MAX - 1));
        let other = base.join("notes");
        for dir in [&left, &running, &other] {
            std::fs::create_dir_all(dir.join("data")).unwrap();
        }
        std::fs::write(running.join("group"), group_of(&mine).unwrap().to_string()).unwrap();
        std::fs::write(base.join("proxy.log"), b"").unwrap();

        let note = |folder: &Path, version, key: &str| {
            let mark = kept::Mark {
                version,
                key: key.to_owned(),
            };
            std::fs::create_dir_all(folder.join("data")).unwrap();
            std::fs::write(folder.join(kept::MARK), mark.text()).unwrap();
        };
        let ours = base.join(format!("fox-{}", u32::MAX - 2));
        let theirs = base.join(format!("fox-{}", u32::MAX - 3));
        note(&ours, 4, "host-ours");
        note(&theirs, 9, "host-theirs");
        note(&running, 2, "host-ours");

        assert_eq!(sweep(&base, "host-ours"), [(ours.clone(), 4)]);
        assert!(!left.exists());
        assert!(ours.exists() && theirs.exists());
        assert!(running.exists() && other.exists() && base.join("proxy.log").exists());
        std::fs::remove_dir_all(&base).unwrap();
    }

    enum Canned {
        Answers(u16, Vec<(&'static str, String)>, Vec<u8>),
        Drops,
    }

    fn says(status: u16, text: &str) -> Canned {
        Canned::Answers(status, Vec::new(), text.as_bytes().to_vec())
    }

    fn nowhere() -> Proxy {
        Proxy {
            address: "127.0.0.1:1".to_owned(),
            pin: Pin::of(b"a proxy that is gone"),
            window: "fox-7".to_owned(),
            token: "ab".repeat(32),
        }
    }

    fn way_to(proxy: Proxy) -> Way {
        Way {
            proxy,
            forward: None,
            local: None,
            closed: String::new(),
        }
    }

    /// The way goes by a forward that ended with its page's session.
    fn ended(mut way: Way, rex: &link::Rex, dir: &Path) -> Way {
        let port = way.proxy.address.rsplit(':').next().unwrap();
        for (file, text) in [("port", port), ("ends", "")] {
            std::fs::write(dir.join(file), text).unwrap();
        }
        way.forward = Some(link::Forward::open(rex, 7298, None).unwrap());
        link::tests::until("the forward ends", || way.forward_ended());
        std::fs::remove_file(dir.join("ends")).unwrap();
        std::fs::write(dir.join("gone"), &rex.ids.block).unwrap();
        way
    }

    fn stand_in(canned: Vec<Canned>) -> (Way, Receiver<(String, Vec<u8>)>) {
        use std::io::Read;
        use webxy_way::server;
        let identity = server::make().unwrap();
        let answers_with = server::config(&identity).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (asked, asks) = mpsc::channel();
        std::thread::spawn(move || {
            for canned in canned {
                let (tcp, _) = listener.accept().unwrap();
                let Ok(mut stream) = server::accept_blocking(&answers_with, tcp) else {
                    continue;
                };
                let greeting = server::greeting_of_blocking(&mut stream).unwrap();
                assert_eq!(greeting, format!("webxy fox-7 {}", "ab".repeat(32)));
                let mut read = Vec::new();
                let mut buf = [0u8; 4096];
                let (head, mut body) = loop {
                    let n = stream.read(&mut buf).unwrap();
                    read.extend_from_slice(&buf[..n]);
                    if let Some(end) = read.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&read[..end]).into_owned();
                        break (head, read[end + 4..].to_vec());
                    }
                    assert!(n > 0, "the request was cut short");
                };
                let length: usize = head
                    .lines()
                    .find_map(|line| line.strip_prefix("Content-Length: "))
                    .map_or(0, |n| n.parse().unwrap());
                while body.len() < length {
                    let n = stream.read(&mut buf).unwrap();
                    assert!(n > 0, "the body was cut short");
                    body.extend_from_slice(&buf[..n]);
                }
                let line = head.lines().next().unwrap_or_default();
                let mut words = line.split(' ');
                let method = words.next().unwrap_or_default();
                let path = words.next().unwrap_or_default();
                let path = path.trim_start_matches("http://webxy.proxy");
                asked.send((format!("{method} {path}"), body)).unwrap();
                if let Canned::Answers(status, headers, body) = canned {
                    let headers: String = headers
                        .iter()
                        .map(|(name, value)| format!("{name}: {value}\r\n"))
                        .collect();
                    let head = format!(
                        "HTTP/1.1 {status} X\r\n{headers}Content-Length: {}\r\n\r\n",
                        body.len()
                    );
                    stream.write_all(head.as_bytes()).unwrap();
                    stream.write_all(&body).unwrap();
                    stream.conn.send_close_notify();
                    let _ = stream.flush();
                }
            }
        });
        let proxy = Proxy {
            address,
            pin: server::pin(&identity).unwrap(),
            ..nowhere()
        };
        (way_to(proxy), asks)
    }

    fn asked(asks: &Receiver<(String, Vec<u8>)>) -> Vec<String> {
        let patience = Duration::from_secs(10);
        let mut all = Vec::new();
        while let Ok((line, _)) = asks.recv_timeout(patience) {
            all.push(line);
        }
        all
    }

    fn put_4() -> String {
        format!("PUT /storage?base=4&engine={}", engine())
    }

    #[test]
    fn what_wrote_the_storage_is_said_with_all_else_and_in_a_name_the_proxy_takes() {
        let name = engine();
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
        assert!(name.len() <= 64 && name.chars().all(plain), "{name}");
        assert_eq!(kept::engine_notice(&name, &name), "");
        assert_ne!(kept::engine_notice("webkitgtk-999.0.0", &name), "");

        let (mut desk, mut told) = desk();
        desk.engine = "Newer.".to_owned();
        desk.say_storage(String::new());
        desk.say_way("No proxy.".to_owned());
        desk.say_storage("Not kept.".to_owned());
        desk.say_way(String::new());
        for said in [
            "Newer.",
            "Newer. No proxy.",
            "Not kept. Newer. No proxy.",
            "Not kept. Newer.",
        ] {
            let text = said.to_owned();
            assert_eq!(
                wire::told(&next_line(&mut told)),
                Some(wire::Told::Storage { text })
            );
        }
        desk.close();
        desk.child.wait().unwrap();
    }

    fn stored(name: &str) -> (PathBuf, Taken) {
        let work = std::env::temp_dir().join(format!("webxy-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        let data = work.join("data");
        std::fs::create_dir_all(data.join("localstorage")).unwrap();
        std::fs::write(data.join("localstorage/site"), b"what a site stored").unwrap();
        let wrote = String::new();
        let taken = Taken {
            version: 4,
            data,
            wrote,
        };
        (work, taken)
    }

    #[test]
    fn the_storage_is_taken_out_with_its_version_or_said_why_not() {
        let (from, taken) = stored("take-from");
        let packed = folder::pack(&taken.data).unwrap();
        let wrote = "webkitgtk-2.50.1".to_owned();
        let version = vec![(VERSION, "4".to_owned()), (ENGINE, wrote.clone())];
        let (mut way, asks) = stand_in(vec![
            Canned::Answers(200, version, packed),
            says(409, "held fox-9\n"),
        ]);
        let (work, _) = stored("take-to");
        std::fs::remove_dir_all(work.join("data")).unwrap();

        let got = take(&mut way, false, &work).ok().unwrap();
        assert_eq!((got.version, got.wrote), (4, wrote));
        let site = std::fs::read(got.data.join("localstorage/site")).unwrap();
        assert_eq!(site, b"what a site stored");

        let held = take(&mut way, true, &work).err().unwrap();
        assert_eq!(held, "Site storage is in use by fox-9.");
        assert_eq!(
            asked(&asks),
            ["POST /storage/take", "POST /storage/take?force=1"]
        );
        for dir in [from, work] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_take_that_was_cut_short_or_not_understood_is_released_and_a_refused_one_is_not() {
        let (mut way, asks) = stand_in(vec![
            says(409, "held fox-9\n"),
            Canned::Drops,
            says(200, "ok\n"),
            says(200, "not a tar"),
            says(200, "ok\n"),
        ]);
        let (work, _) = stored("take-released");

        assert!(take(&mut way, false, &work).is_err());
        let cut = take(&mut way, false, &work).err().unwrap();
        assert!(cut.contains("did not arrive"), "{cut}");
        let unsaid = take(&mut way, false, &work).err().unwrap();
        assert!(unsaid.contains("did not say which"), "{unsaid}");
        assert_eq!(
            asked(&asks),
            [
                "POST /storage/take",
                "POST /storage/take",
                "POST /storage/release",
                "POST /storage/take",
                "POST /storage/release",
            ]
        );
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn a_put_the_proxy_dropped_is_tried_again_and_one_it_refused_is_not() {
        let again = Duration::from_millis(10);
        let (work, taken) = stored("put");
        let packed = folder::pack(&taken.data).unwrap();

        let (mut way, asks) = stand_in(vec![Canned::Drops, says(500, "disk"), says(200, "5\n")]);
        assert_eq!(put_back(&mut way, &taken, 3, again), kept::Put::Done);
        let (line, sent) = asks.recv().unwrap();
        assert_eq!(line, put_4());
        assert_eq!(sent, packed);
        assert_eq!(asked(&asks), [put_4(), put_4()]);

        let (mut way, asks) = stand_in(vec![Canned::Drops, Canned::Drops]);
        let put = put_back(&mut way, &taken, 2, again);
        assert!(matches!(put, kept::Put::Failed(_)), "{put:?}");
        assert_eq!(asked(&asks).len(), 2);

        let (mut way, asks) = stand_in(vec![says(409, "stale\n")]);
        let put = put_back(&mut way, &taken, 3, again);
        assert!(matches!(put, kept::Put::Refused(_)), "{put:?}");
        assert_eq!(asked(&asks), [put_4()]);
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn a_way_that_ended_is_opened_again_for_whatever_the_host_tells_the_proxy() {
        let (rex, dir) = link::tests::stand_in("told");
        std::fs::write(dir.join("sessions"), "session:there").unwrap();
        let met = || says(200, "");
        let (mut way, asks) = stand_in(vec![met(), says(200, "ok\n"), met(), says(409, "held")]);
        let takes = |way: &mut Way| drop(take(way, false, &dir));
        for tells in [&release as &dyn Fn(&mut Way), &takes] {
            way = ended(way, &rex, &dir);
            tells(&mut way);
        }
        let told = [
            "GET /",
            "POST /storage/release",
            "GET /",
            "POST /storage/take",
        ];
        assert_eq!(asked(&asks), told);
        drop(way);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_way_that_ended_is_opened_again_between_the_tries_of_a_put_back() {
        let (work, taken) = stored("put-way");
        let (rex, dir) = link::tests::stand_in("put-way");
        let (way, asks) = stand_in(vec![says(200, ""), says(200, "5\n")]);
        let mut way = ended(way, &rex, &dir);
        std::fs::write(dir.join("told"), "").unwrap();
        let there = dir.clone();
        let makes_a_session = std::thread::spawn(move || {
            link::tests::until("a try failed", || {
                let told = std::fs::read_to_string(there.join("told")).unwrap();
                told.matches("forward").count() > 1
            });
            std::fs::write(there.join("sessions"), "session:there").unwrap();
        });
        let put = put_back(&mut way, &taken, 500, Duration::from_millis(10));
        assert_eq!(put, kept::Put::Done);
        assert_eq!(asked(&asks), ["GET /".to_owned(), put_4()]);
        makes_a_session.join().unwrap();
        drop(way);
        for dir in [work, dir] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_host_that_cannot_put_its_storage_back_leaves_the_folder() {
        let (work, taken) = stored("away");
        let mut gone = way_to(nowhere());
        let put = put_back(&mut gone, &taken, 2, Duration::from_millis(10));
        assert!(matches!(put, kept::Put::Failed(_)), "{put:?}");
        assert_eq!(
            put_away(&mut gone, &taken, false, true, &work),
            Folder::Left
        );

        let (mut way, asks) = stand_in(vec![says(200, "5\n"), says(200, "ok\n")]);
        assert_eq!(
            put_away(&mut way, &taken, false, true, &work),
            Folder::Removed
        );
        assert_eq!(asked(&asks), [put_4().as_str(), "POST /storage/release"]);

        let (mut way, _asks) = stand_in(vec![says(409, "stale\n"), says(200, "ok\n")]);
        assert_eq!(
            put_away(&mut way, &taken, false, true, &work),
            Folder::Removed
        );
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn storage_is_not_put_back_while_the_engine_still_runs_and_its_folder_is_left() {
        let (work, taken) = stored("away-running");
        let (mut way, asks) = stand_in(vec![says(200, "ok\n")]);
        assert_eq!(
            put_away(&mut way, &taken, false, false, &work),
            Folder::Left
        );
        assert_eq!(asked(&asks), ["POST /storage/release"]);
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn a_host_that_lost_its_hold_asks_nothing_of_the_proxy_and_removes_the_folder() {
        let (work, taken) = stored("away-lost");
        for ended in [true, false] {
            let (mut way, asks) = stand_in(vec![says(200, "ok\n")]);
            assert_eq!(
                put_away(&mut way, &taken, true, ended, &work),
                Folder::Removed
            );
            assert!(asks.try_recv().is_err());
        }
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn the_next_host_offers_the_proxy_what_was_left_behind() {
        let folder = |name: &str| {
            let (work, taken) = stored(name);
            (work, taken.version)
        };
        let (taken, version) = folder("offer-taken");
        let (mut way, asks) = stand_in(vec![says(200, "5\n"), says(200, "ok\n")]);
        offer_back(&mut way, vec![(taken.clone(), version)]);
        assert_eq!(asked(&asks), [put_4().as_str(), "POST /storage/release"]);
        assert!(!taken.exists());

        let (stale, version) = folder("offer-stale");
        let (held, _) = folder("offer-held");
        let (unheard, _) = folder("offer-unheard");
        let (mut way, asks) = stand_in(vec![
            Canned::Drops,
            says(409, "stale\n"),
            says(409, "held fox-9\n"),
        ]);
        let left = [&unheard, &stale, &held].map(|folder| (folder.clone(), version));
        offer_back(&mut way, left.to_vec());
        assert_eq!(asked(&asks).len(), 3);
        assert!(!stale.exists());
        assert!(held.exists() && unheard.exists());
        for dir in [held, unheard] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    fn group_running(script: &str) -> (Child, u32) {
        let child = Command::new("sh")
            .args(["-c", script])
            .process_group(0)
            .spawn()
            .unwrap();
        let group = child.id();
        (child, group)
    }

    #[test]
    fn an_engine_that_will_not_end_is_asked_to_and_then_killed() {
        let short = Duration::from_millis(200);
        let patience = Patience {
            ends: short,
            told: Duration::from_secs(10),
            killed: Duration::from_secs(10),
        };
        let (mut child, group) = group_running("sleep 60");
        let began = Instant::now();
        assert!(engine_ended(&mut child, group, &patience));
        assert!(began.elapsed() < Duration::from_secs(10));

        let patience = Patience {
            told: short,
            ..patience
        };
        let (mut child, group) = group_running("trap '' TERM; sleep 60 & wait");
        let began = Instant::now();
        assert!(engine_ended(&mut child, group, &patience));
        assert!(began.elapsed() < Duration::from_secs(10));
        assert!(!group_lives(group));

        let (mut child, group) = group_running("(trap '' TERM; sleep 60) & exit 0");
        assert!(engine_ended(&mut child, group, &patience));
        assert!(!group_lives(group));

        let (mut child, group) = group_running("sleep 60");
        assert!(!gone_within(&mut child, group, short));
        signal(group, "KILL");
        assert!(gone_within(&mut child, group, Duration::from_secs(10)));
    }

    #[test]
    fn a_refused_take_says_why_the_window_runs_without_storage() {
        assert_eq!(
            not_taken(409, "held fox-7"),
            "Site storage is in use by fox-7."
        );
        assert!(not_taken(500, "").contains("could not read"));
        assert!(not_taken(407, "").contains("token"));
        assert!(not_taken(404, "not found").contains("keeps no site storage"));
    }

    #[test]
    fn a_token_and_its_pin_are_given_together() {
        let (token, pin) = ("ab".repeat(32), "cd".repeat(32));
        let some = |text: &str| Some(text.to_owned());
        let both = pair(some(&token), some(&format!("{pin}\n")), "box:7298");
        assert_eq!(both, Ok(Some((token.clone(), Pin::parse(&pin).unwrap()))));
        assert_eq!(pair(None, None, "box:7298"), Ok(None));
        let unpinned = pair(some(&token), None, "box:7298").unwrap_err();
        assert!(unpinned.contains("no pin") && unpinned.contains("$WEBXY_PIN"));
        assert!(!unpinned.contains(&token));
        let alone = pair(None, some(&pin), "box:7298").unwrap_err();
        assert!(alone.contains("no token"), "{alone}");
        assert!(pair(some("short"), some(&pin), "box:7298").is_err());
        assert!(pair(some(&token), some(&pin.to_uppercase()), "box:7298").is_err());
    }

    #[test]
    fn the_proxy_is_met_by_its_certificate_and_whatever_else_listens_is_told_nothing() {
        use std::io::Read;
        let (Way { proxy, .. }, asks) = stand_in(vec![
            says(200, "webxy proxy\n"),
            says(407, "not the token\n"),
        ]);
        assert_eq!(proxy.meet(), Ok(()));
        let refused = proxy.meet().unwrap_err();
        assert!(refused.contains("refused the token"), "{refused}");
        assert_eq!(asked(&asks), ["GET /", "GET /"]);

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let other = Proxy {
            address: listener.local_addr().unwrap().to_string(),
            ..proxy.clone()
        };
        let got = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n");
            let mut got = Vec::new();
            let _ = stream.read_to_end(&mut got);
            got
        });
        let why = other.meet().unwrap_err();
        assert!(why.contains("was told nothing"), "{why}");
        let got = got.join().unwrap();
        let has = |word: &str| got.windows(word.len()).any(|w| w == word.as_bytes());
        assert!(!got.is_empty() && !has(&proxy.token) && !has("fox-7"));

        let (real, asks) = stand_in(vec![says(200, "webxy proxy\n")]);
        let mistaken = Proxy {
            pin: Pin::of(b"another proxy's certificate"),
            ..real.proxy
        };
        assert!(mistaken.meet().unwrap_err().contains("was told nothing"));
        assert!(asked(&asks).is_empty());
    }

    #[test]
    fn a_page_stopped_for_its_memory_says_so() {
        assert!(ended_page(true).contains("4096 MiB"));
        assert!(!ended_page(false).contains("MiB"));
    }

    #[test]
    fn only_the_hosts_relay_is_shown_its_secret() {
        let ours = "127.0.0.1:7298";
        assert!(proxy_asks(true, "127.0.0.1", 7298, ours));
        assert!(!proxy_asks(false, "127.0.0.1", 7298, ours));
        assert!(!proxy_asks(true, "127.0.0.1", 8080, ours));
        assert!(!proxy_asks(true, "evil.example", 7298, ours));
        assert!(proxy_asks(true, "Box", 7298, "box:7298"));
        assert!(proxy_asks(true, "::1", 7298, "[::1]:7298"));
        assert!(!proxy_asks(true, "box", 7298, "nonsense"));

        let near = Near {
            address: ours.to_owned(),
            name: "fox-7".to_owned(),
            secret: "ab".repeat(32),
        };
        assert_eq!(proxy_uri(&near), "http://127.0.0.1:7298");
    }

    #[test]
    fn nothing_the_engine_asks_for_goes_around_the_proxy() {
        assert!(AROUND_PROXY.is_empty());
    }
    fn flags(usage: &str) -> Vec<&str> {
        let mut flags: Vec<&str> = usage
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .filter(|word| word.starts_with("--") && word.len() > 2)
            .collect();
        flags.sort_unstable();
        flags.dedup();
        flags
    }

    #[test]
    fn the_usage_names_every_argument_webxy_takes_and_no_other() {
        assert_eq!(
            flags(USAGE),
            ["--block", "--pin", "--proxy", "--server", "--take", "--token", "--window"]
        );
        for flag in flags(USAGE) {
            let alone = parsed(flag, None);
            let unknown = format!("unknown argument {flag}");
            assert_ne!(alone.as_ref().err(), Some(&unknown), "{flag}");
        }
        assert_eq!(
            parsed("--port", None).err().unwrap(),
            "unknown argument --port"
        );
        assert_eq!(parsed("--help", None).err().unwrap(), "");
        assert!(USAGE.contains(webxy_state::LISTEN));
    }

    #[test]
    fn a_token_or_a_pin_of_another_form_is_said_with_the_form_it_has() {
        let hex = "0123456789abcdef".repeat(4);
        let said = |token: &str, pin: &str| {
            pair(Some(token.to_owned()), Some(pin.to_owned()), "a:1")
                .err()
                .unwrap()
        };
        assert_eq!(
            said("short", &hex),
            "the token is not 64 lowercase hex digits"
        );
        assert_eq!(
            said(&hex, "short"),
            "the pin is not 64 lowercase hex digits"
        );
        assert_eq!(not_taken(407, ""), "The proxy refused the token.");
        assert_eq!(
            certificate("no".to_owned(), "a:1").unwrap_err(),
            "a:1 holds no certificate"
        );
    }

    #[test]
    fn an_argument_that_is_missing_its_other_half_is_said_with_what_it_needs() {
        let said = |line: &str| parsed(line, None).err().unwrap();
        for flag in ["--proxy", "--token", "--pin", "--block", "--server"] {
            assert_eq!(said(flag), format!("{flag} needs a value"));
        }
        assert_eq!(said("--server tcp://a:1"), "--server goes with --block");
        assert_eq!(
            said(&format!("--block {BLOCK} --take")),
            "--take does not go with --block"
        );
        assert_eq!(said("--block 7"), "--block takes block:UUID");
    }
}
