//! The client half of webxy: an engine that draws the page here and
//! keeps nothing once its window is closed. Every request goes to the
//! profile's proxy (`webxy-proxy`), which holds the cookies, and what sites
//! store in the engine is taken from the proxy when the window opens and
//! sent back when it closes.
//!
//! Three kinds of process run this program. The one that is run asks for a
//! window and stays until that window is closed. The profile's host, of
//! which a machine has one for each profile in use, has the site storage
//! and opens the windows (`host.rs`). The process that draws them, and the
//! engine under it, is the host's child.

#![forbid(unsafe_code)]
// They panic when no one reads any more: see `notes.rs`.
#![deny(clippy::print_stdout, clippy::print_stderr)]

mod block;
mod chrome;
mod folder;
mod host;
mod kept;
mod link;
mod notes;
mod private;
mod remote;
mod wire;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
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
use remote::Proxy;
use webxy_way::{Pin, Relay};

const USAGE: &str = "\
usage: webxy [--proxy HOST:PORT] [--token TOKEN] [--pin PIN] [--take] [ADDRESS]
       webxy --block block:ID --session session:ID [--server ENDPOINT]

A browser window whose profile lives on the proxy's machine. It draws the
page here and keeps no cookies of its own. What sites store in it comes from
the proxy when the first window of the profile opens on this machine and
goes back when the last one closes, so one machine has it at a time.

  --proxy  the profile's webxy-proxy (default: $WEBXY_PROXY, or 127.0.0.1:7298).
           With neither given, the profile is this machine's: if no proxy is
           running here, one is started and left running.
  --token  the proxy's secret (default: $WEBXY_TOKEN, or this machine's own
           proxy's). A proxy keeps it in webxy/token under its machine's
           state folder (~/.local/state). Other users can read a command
           line, so $WEBXY_TOKEN is the better place for it.
  --pin    which certificate is that proxy's (default: $WEBXY_PIN, or this
           machine's own proxy's): webxy/pin beside the token, and given
           with it. The token is said to nothing that answers with another.
  --take   take the site storage from a window that has it elsewhere; what
           that window stored since it opened is then not kept
  --block  be the window of this web block of a Rex session (--session):
           the page and its back and forward are the block's, and the proxy
           is the one the block names. --server is the session's Rex server
           (default: $REX_SERVER, or rex's own). The rex that is run is
           $WEBXY_REX, or the one on PATH.
";

/// Set for the process that draws the window: the engine's data folder, or
/// nothing when the storage is not this window's to keep.
const DATA: &str = "WEBXY_DATA";
/// The proxy's secret: the user's to give, and the keeper's to hand to the
/// window. It goes in the environment because other users can read argv.
const TOKEN: &str = "WEBXY_TOKEN";
/// Which certificate is the proxy's: the user's to give, with the token.
const PIN: &str = "WEBXY_PIN";
/// Who the window is to the proxy, handed to it by the keeper.
const WINDOW: &str = "WEBXY_WINDOW";
const VERSION: &str = "x-storage-version";
/// Which engine wrote the storage the proxy sent, if that was said.
const ENGINE: &str = "x-storage-engine";
const HOLD_EVERY: u32 = 30;
/// A hold is asked from the main loop, which must not stand still for long.
const HOLD_PATIENCE: Duration = Duration::from_secs(5);
/// How long the engine gets to end by itself, and then after being asked.
const ENGINE_ENDS: Duration = Duration::from_secs(30);
const ENGINE_TOLD: Duration = Duration::from_secs(5);
/// How long a killed engine has to be gone.
const ENGINE_KILLED: Duration = Duration::from_secs(5);
/// How often the storage is offered to a proxy that does not answer
/// before its folder is left for the next host, and how long between.
const PUT_TRIES: u32 = 3;
const PUT_AGAIN: Duration = Duration::from_secs(3);
/// How often the host looks whether its way to the proxy still stands,
/// in seconds. [`HOLD_EVERY`] is a multiple of it.
const WATCH_EVERY: u32 = 5;
/// How long a host with no window waits to be asked for one.
const HOST_IDLE: Duration = Duration::from_secs(10);
/// How long what the windows said as they closed is waited for.
const LAST_WORDS: Duration = Duration::from_secs(1);
/// How long the blocks get to take the last reports of their windows,
/// before the storage goes back without waiting for them.
const LAST_REPORTS: Duration = Duration::from_secs(10);
const SIGHUP: i32 = 1;
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;

const HOME: &str = "about:blank";
const LOCAL: &str = "127.0.0.1:7298";

/// Hosts the engine may reach without the proxy: none. A request that went
/// around the proxy would go without the profile's cookies and past its
/// authority, so this stays empty.
const AROUND_PROXY: &[&str] = &[];

struct Args {
    proxy: String,
    local: bool,
    take: bool,
    token: Option<String>,
    pin: Option<String>,
    address: Option<String>,
    /// The block this is the window of. The proxy is then the block's.
    block: Option<block::Ids>,
}

/// The proxy's `HOST:PORT` from what was given for it. An address says no
/// scheme of its own (`http://` is taken for none: it was how a proxy was
/// named before it answered with TLS), and its secret is not part of it.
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

/// Reads the command line. `named` is the proxy the environment names and
/// `server` the Rex server it names; a block's window has no use for the
/// first, and no other window for the second.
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
    };
    let (mut block, mut session, mut on) = (None, None, None);
    // What was given that only a window of no block takes.
    let mut plain = None;
    while let Some(arg) = it.next() {
        match arg.as_str() {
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
            "--session" => session = Some(it.next().ok_or("--session needs a value")?),
            "--server" => on = Some(it.next().ok_or("--server needs a value")?),
            "-h" | "--help" => return Err(String::new()),
            other if other.starts_with('-') => return Err(format!("unknown argument {other}")),
            other => {
                out.address = Some(other.to_owned());
                plain.get_or_insert("an address");
            }
        }
    }
    let (block, session) = match (block, session) {
        (None, None) if on.is_none() => {
            out.proxy = proxy_address(&out.proxy)?;
            return Ok(out);
        }
        (Some(block), Some(session)) => (block, session),
        (Some(_), None) => return Err("--block needs --session".to_owned()),
        (None, _) => return Err("--session and --server go with --block".to_owned()),
    };
    if let Some(plain) = plain {
        return Err(format!(
            "{plain} does not go with --block: the block says which page and which proxy"
        ));
    }
    let ids = block::Ids {
        block: block::id("block", &block).ok_or("--block takes block:UUID")?,
        session: block::id("session", &session).ok_or("--session takes session:UUID")?,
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

/// What the process that draws the windows is started with: where the
/// host's relay listens. The relay's secret is not among them: it goes in
/// the environment.
fn window_args(proxy: &str) -> Vec<String> {
    vec!["--proxy".to_owned(), proxy.to_owned()]
}

/// What a profile's host is started with: which proxy, or which block's.
/// The token is not among them either.
fn host_args(args: &Args) -> Vec<String> {
    let mut out = Vec::new();
    let mut flag = |name: &str, value: &str| out.extend([name.to_owned(), value.to_owned()]);
    match &args.block {
        Some(ids) => {
            flag("--block", &ids.block);
            flag("--session", &ids.session);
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

/// Who a window is to the proxy: the machine and the process, in at most
/// 64 letters, digits and dashes.
fn window_name(host: &str, pid: u32) -> String {
    let pid = pid.to_string();
    let host: String = name(host).chars().take(64 - 1 - pid.len()).collect();
    format!("{host}-{pid}")
}

fn holder() -> String {
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    window_name(&host, std::process::id())
}

/// Where a proxy on this machine keeps its state. The same rule as
/// `state_dir` in `webxy-proxy`'s `store.rs`.
fn state_dir_from(state: Option<OsString>, home: Option<OsString>) -> PathBuf {
    let base = state
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("webxy")
}

fn state_dir() -> PathBuf {
    state_dir_from(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
}

/// The proxy's secret, which certificate is its own, and whether it is
/// this machine's own proxy's.
struct Secret {
    token: String,
    pin: Pin,
    here: bool,
}

/// What the user gave for `name`: on the command line, else in the
/// environment.
fn given(arg: &Option<String>, name: &str) -> Option<String> {
    let named = || std::env::var(name).ok().filter(|value| !value.is_empty());
    arg.clone().or_else(named)
}

/// The token and the pin the user gave for the proxy at `address`, if
/// any. They are given together: a token is said only to what answers with
/// the pin's certificate, so a token from elsewhere with no pin, or with
/// this machine's, would be said to nothing.
fn pair(
    token: Option<String>,
    pin: Option<String>,
    address: &str,
) -> Result<Option<(String, Pin)>, String> {
    match (token, pin) {
        (Some(token), Some(pin)) => {
            let token = remote::token(&token).ok_or("the token is 64 lowercase hex digits")?;
            let pin = Pin::parse(&pin).ok_or("the pin is 64 lowercase hex digits")?;
            Ok(Some((token, pin)))
        }
        (Some(_), None) => Err(format!(
            "a token for the proxy at {address} and no pin. A proxy keeps both under its \
             machine's state folder (~/.local/state/webxy/token and \
             ~/.local/state/webxy/pin); give the pin with $WEBXY_PIN or --pin"
        )),
        (None, Some(_)) => Err(format!(
            "a pin for the proxy at {address} and no token; give the token with \
             $WEBXY_TOKEN or --token"
        )),
        (None, None) => Ok(None),
    }
}

/// The token and the pin given, or else the ones this machine's proxy
/// keeps. A proxy just started may not have written its own yet, so those
/// are waited for.
fn secret(args: &Args, started: bool) -> Result<Secret, String> {
    let dir = state_dir();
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
        let token = kept("token").and_then(|t| remote::token(&t));
        let pin = kept("pin").and_then(|p| Pin::parse(&p));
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
        "no token and pin for the proxy at {}. A proxy keeps them in webxy/token and \
         webxy/pin under its machine's state folder (~/.local/state); give them with \
         $WEBXY_TOKEN and $WEBXY_PIN, or --token and --pin (they are not in {})",
        args.proxy,
        dir.display()
    ))
}

/// Starts this machine's proxy and leaves it running for the windows that
/// come after.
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
    if pem.contains("-----BEGIN CERTIFICATE-----") {
        Ok(pem)
    } else {
        Err(format!("{from} holds no certificate"))
    }
}

/// The authority the proxy answers for sites with. This machine's proxy
/// keeps it in a file; another's is asked for, inside a connection the
/// proxy's own certificate answered.
fn authority(proxy: &Proxy, here: bool) -> Result<String, String> {
    if here {
        let path = state_dir().join("ca.pem");
        let pem = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        return certificate(pem, &path.display().to_string());
    }
    let answer = proxy.ask("GET", "/ca.pem", &[], remote::PATIENT)?;
    match answer.status {
        200 => certificate(
            String::from_utf8_lossy(&answer.body).into_owned(),
            &proxy.address,
        ),
        407 => Err(format!("{} refused the token", proxy.address)),
        _ => Err(format!("{} is not a webxy proxy", proxy.address)),
    }
}

/// The engine's network process reads its trusted authorities from these.
/// They are set for this process and so for everything it starts after:
/// this machine's proxy, which must go on trusting the real authorities,
/// is started before.
fn trust(pem: &str, work: &Path) -> Result<(), String> {
    let path = work.join("ca.pem");
    private::write(&path, pem.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
    std::env::set_var("NIX_SSL_CERT_FILE", &path);
    std::env::set_var("SSL_CERT_FILE", &path);
    Ok(())
}

/// The process group in a line of `/proc/PID/stat`.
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

/// Whether the group `child` leads is gone within `patience`. The child is
/// reaped as it ends: one that ended and was not would stay in its group
/// for as long as this process lives.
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

/// Sends a signal to the group this process made for the windows, by its
/// id.
fn signal(group: u32, name: &str) {
    let _ = Command::new("kill")
        .args([&format!("-{name}"), "--", &format!("-{group}")])
        .stdin(Stdio::null())
        .status();
}

/// How long each step of ending the engine may take.
struct Patience {
    ends: Duration,
    told: Duration,
    killed: Duration,
}

/// Waits for the process that draws the windows and the engine under it
/// to end and let go of the data folder: by themselves, then asked to,
/// then killed. A folder is packed only once nothing writes to it, and
/// what a killed engine leaves is what a crashed one would: its databases
/// are made to be read after that. False if something of the group is
/// there even so.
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

/// The process a window's folder is named for.
fn pid_of(folder: &str) -> Option<u32> {
    folder.rsplit_once('-')?.1.parse().ok()
}

/// Whether a process is a webxy that keeps a window's storage, going by
/// its program and its environment: not the proxy, and not the process
/// that draws a window.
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

/// Looks through the folders of hosts that are gone without having
/// cleaned up. One that holds storage taken for the profile `key` is
/// kept, and returned with the version it was taken as, for this host to
/// offer the proxy ([`offer_back`]); another profile's is left for that
/// profile's next host; one that says nothing of what it holds is removed.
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

/// Offers the proxy what hosts of this profile left behind: a host that
/// crashed, or one the proxy did not answer when it put the storage back.
/// The proxy takes a folder only if no newer copy was put back since it
/// was taken. A folder the proxy took or refused is removed; one that did
/// not get there stays for the next host.
///
/// The proxy is told this host's engine wrote it. The host that left it ran
/// the same one, unless the package changed in between; the storage then
/// goes under the newer name, which is what opens it next here anyway.
fn offer_back(proxy: &Proxy, left: Vec<(PathBuf, u64)>) {
    for (folder, version) in left {
        let taken = Taken {
            version,
            data: folder.join("data"),
            wrote: String::new(),
        };
        let name = folder.display();
        match put_once(proxy, &taken) {
            kept::Put::Done => {
                note!("webxy: what sites stored in windows that ended badly ({name}) was kept after all");
                release(proxy);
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

/// What the storage this window took is, and where it is unpacked.
struct Taken {
    version: u64,
    data: PathBuf,
    /// The engine that wrote it, or nothing if the proxy did not say.
    wrote: String,
}

/// This machine's engine, as the proxy is told of it.
fn engine() -> String {
    use webkit::functions::{major_version, micro_version, minor_version};
    kept::engine_name([major_version(), minor_version(), micro_version()])
}

/// What the proxy's answer to taking the storage means when it is not the
/// storage.
fn not_taken(status: u16, text: &str) -> String {
    match status {
        409 => format!(
            "Site storage is in use by {}.",
            text.trim_start_matches("held ")
        ),
        407 => "The proxy refused this window's token.".to_owned(),
        500 => "The proxy could not read the site storage it keeps.".to_owned(),
        _ => "This proxy keeps no site storage.".to_owned(),
    }
}

fn release(proxy: &Proxy) {
    let _ = proxy.ask("POST", "/storage/release", &[], HOLD_PATIENCE);
}

fn take(proxy: &Proxy, force: bool, work: &Path) -> Result<Taken, String> {
    let force = if force { "?force=1" } else { "" };
    let answer = proxy.ask(
        "POST",
        &format!("/storage/take{force}"),
        &[],
        remote::PATIENT,
    );
    let answer = match answer {
        Ok(answer) => answer,
        Err(why) => {
            // An answer cut short may have been the storage: the proxy
            // then counts it as this window's.
            release(proxy);
            return Err(format!("The site storage did not arrive ({why})."));
        }
    };
    if answer.status != 200 {
        return Err(not_taken(answer.status, &answer.text()));
    }
    // From here the proxy counts the storage as this window's, so a
    // failure gives it back.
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
        release(proxy);
        let _ = std::fs::remove_dir_all(&data);
    }
    unpacked
}

fn put_packed(proxy: &Proxy, version: u64, packed: &[u8]) -> kept::Put {
    let path = format!("/storage?base={version}&engine={}", engine());
    let answer = proxy.ask("PUT", &path, packed, remote::PATIENT);
    kept::put(answer.map(|answer| (answer.status, answer.text())))
}

/// Offers the proxy a folder once.
fn put_once(proxy: &Proxy, taken: &Taken) -> kept::Put {
    match folder::pack(&taken.data) {
        Ok(packed) => put_packed(proxy, taken.version, &packed),
        // Nothing that can be read is nothing to keep.
        Err(why) => kept::Put::Refused(format!("it cannot be packed ({why})")),
    }
}

/// Puts the storage back, trying again `tries` times in all, `again`
/// apart, while the proxy does not answer.
fn put_back(proxy: &Proxy, taken: &Taken, tries: u32, again: Duration) -> kept::Put {
    let packed = match folder::pack(&taken.data) {
        Ok(packed) => packed,
        Err(why) => return kept::Put::Refused(format!("it cannot be packed ({why})")),
    };
    let mut put = put_packed(proxy, taken.version, &packed);
    for _ in 1..tries {
        let kept::Put::Failed(why) = &put else {
            break;
        };
        note!("webxy: the site storage was not put back ({why}); trying again");
        std::thread::sleep(again);
        put = put_packed(proxy, taken.version, &packed);
    }
    put
}

/// What the host does with its folder as it ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Folder {
    Removed,
    /// It holds what sites stored and the proxy does not have: the next
    /// host of the profile offers it ([`offer_back`]).
    Left,
}

/// The end of a host that had the storage out: puts it back, or says why
/// not. `lost` when the proxy said another has it; `ended` when nothing
/// of the engine is left to write to the folder.
fn put_away(proxy: &Proxy, taken: &Taken, lost: bool, ended: bool, work: &Path) -> Folder {
    if lost {
        // The proxy would refuse it: another's copy is the newer.
        return Folder::Removed;
    }
    if !ended {
        // Something still writes there: a folder packed now could be put
        // back broken.
        note!(
            "webxy: the engine did not end, so what sites stored in these windows was not \
             put back; it is left in {} for the next webxy to put back",
            work.display()
        );
        release(proxy);
        return Folder::Left;
    }
    let put = put_back(proxy, taken, PUT_TRIES, PUT_AGAIN);
    release(proxy);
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

/// What the host hears, from the threads that listen for it.
enum Msg {
    /// A `webxy` that was run asks for a window, on this connection.
    Asked(wire::Request, UnixStream),
    /// A window's `webxy` is gone, or was told to stop.
    Hung(wire::Window),
    /// What a block answered when asked for its page, and the token of
    /// the launch that waits for the window.
    Ready(wire::Window, Result<(block::Page, String), String>),
    Said(wire::Said),
    News(Stream, link::News),
    /// A block was asked to go to this address and its window did not hear
    /// of it, as the block's answer to a report shows.
    Missed(wire::Window, String),
    /// A block's page, read again once its session's server is back.
    State(wire::Window, block::Page),
    /// What a session answered when a block's window asked for a new
    /// window, and who opens the window of a page it made.
    Added(wire::Window, block::Opener, Result<block::Ids, String>),
}

/// A session whose events are followed: its server and its id.
type Stream = (Option<String>, String);

/// A window's block, to the host.
struct Blocked {
    rex: Arc<link::Rex>,
    /// There once the window is open.
    reporter: Option<link::Reporter>,
    /// The block is closed: it takes no last report.
    closed: bool,
    /// The `webxy` that asked for the window found a springchick.
    springchick: bool,
    /// Its session is being asked for a new page.
    adding: bool,
}

/// Who asked for a window.
enum Asker {
    /// A `webxy` that was run, which is told when the window has closed.
    Stub(UnixStream),
    /// A window of the host's, from which a new one was asked for. No
    /// `webxy` stays for the new window: it is the host's like any other,
    /// and the host does not end while it is open.
    Window(wire::Window),
}

impl Asker {
    /// Says something to the `webxy` that asked; false if it is gone.
    fn say(&self, reply: &wire::Reply) -> bool {
        match self {
            Asker::Stub(stream) => host::say(stream, reply),
            Asker::Window(_) => true,
        }
    }
}

/// A window, to the host.
struct Shown {
    asker: Asker,
    block: Option<Blocked>,
    /// The process that draws has been told of it.
    open: bool,
    hung: bool,
}

/// The host's windows and what it runs for them.
struct Desk {
    child: Child,
    /// The `rex` of the host's start, which every block's is like.
    rex: link::Rex,
    hears: Sender<Msg>,
    windows: BTreeMap<wire::Window, Shown>,
    next: wire::Window,
    followers: HashMap<Stream, (link::Follower, usize)>,
    /// Reporters of closed windows, which may still be sending.
    done: Vec<link::Reporter>,
    /// A window was asked for; until one is, the host waits.
    served: bool,
    /// No more windows are opened: the host is ending.
    closing: bool,
    /// Another machine took the storage.
    lost: bool,
    /// What the windows say of the storage, and of the way to the proxy.
    storage: String,
    /// The same of the engine that wrote it, for as long as the host runs.
    engine: String,
    way: String,
}

impl Desk {
    /// Says something to the process that draws the windows.
    fn tell(&mut self, told: &wire::Told) {
        if let Some(stdin) = self.child.stdin.as_mut() {
            let _ = stdin
                .write_all(wire::line(told).as_bytes())
                .and_then(|()| stdin.flush());
        }
    }

    /// Says under every address field what is to be said of the storage.
    fn say_storage(&mut self, text: String) {
        self.storage = text;
        let text = kept::notice(&self.storage, &self.engine, &self.way);
        self.tell(&wire::Told::Storage { text });
    }

    /// The same of the way to the proxy; nothing when it stands. Said
    /// once for each time it changes.
    fn say_way(&mut self, text: String) {
        if self.way != text {
            self.way = text;
            let text = kept::notice(&self.storage, &self.engine, &self.way);
            self.tell(&wire::Told::Storage { text });
        }
    }

    /// Closes every window: the end of its input is what tells the
    /// process that draws them.
    fn close(&mut self) {
        self.closing = true;
        self.child.stdin.take();
    }

    fn take(&mut self, msg: Msg) {
        match msg {
            Msg::Asked(request, stream) => self.asked(request, stream),
            Msg::Hung(id) => match self.windows.get_mut(&id) {
                Some(shown) if shown.open => self.tell(&wire::Told::Close { id }),
                Some(shown) => shown.hung = true,
                None => {}
            },
            Msg::Ready(id, page) => self.ready(id, page),
            Msg::Said(wire::Said::Report {
                id,
                url,
                title,
                session,
            }) => {
                if let Some(reporter) = self.reporter(id) {
                    reporter.offer(block::Report {
                        url,
                        title,
                        session,
                    });
                }
            }
            Msg::Said(wire::Said::New { id }) => self.another(id),
            Msg::Said(wire::Said::End { id }) => self.ended(id),
            Msg::News(stream, news) => self.news(&stream, news),
            Msg::Missed(id, url) => self.go(id, url),
            Msg::State(id, page) => {
                let reporter = self.reporter(id);
                if let Some(url) = reporter.and_then(|reporter| reporter.caught_up(&page)) {
                    self.go(id, url);
                }
            }
            Msg::Added(from, opener, made) => self.added(from, opener, made),
        }
    }

    /// What tells a window's block, if the window is open and has one.
    fn reporter(&self, id: wire::Window) -> Option<&link::Reporter> {
        self.windows.get(&id)?.block.as_ref()?.reporter.as_ref()
    }

    /// Sends an open window somewhere.
    fn go(&mut self, id: wire::Window, url: String) {
        if self.windows.get(&id).is_some_and(|shown| shown.open) {
            self.tell(&wire::Told::Go { id, url });
        }
    }

    /// Asks the blocks of these windows for their pages again, off the main
    /// loop and one after another. One that does not answer is left: its
    /// server is down again and will be back again, or its window's next
    /// report finds out.
    fn read_again(&self, windows: &[wire::Window]) {
        let rex = |id: &wire::Window| {
            let block = self.windows.get(id)?.block.as_ref()?;
            Some((*id, block.rex.clone()))
        };
        let asks: Vec<_> = windows.iter().filter_map(rex).collect();
        let hears = self.hears.clone();
        std::thread::spawn(move || {
            for (id, rex) in asks {
                match rex.state() {
                    Ok(page) => drop(hears.send(Msg::State(id, page))),
                    Err(why) => note!("webxy: {why}"),
                }
            }
        });
    }

    fn asked(&mut self, request: wire::Request, stream: UnixStream) {
        if self.closing {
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

    /// Opens a window that is no block's.
    fn plain(&mut self, id: wire::Window, asker: Asker, token: String, address: Option<String>) {
        self.tell(&wire::Told::Open {
            id,
            token,
            url: address.unwrap_or_default(),
            session: String::new(),
            block: false,
        });
        let answered = asker.say(&wire::Reply::Opened);
        let shown = Shown {
            asker,
            block: None,
            open: true,
            hung: false,
        };
        self.windows.insert(id, shown);
        if !answered {
            // Its `webxy` was gone before it was answered.
            self.tell(&wire::Told::Close { id });
        }
    }

    /// Starts on a block's window. The block is asked off the main loop;
    /// the window opens when it has answered. The launch's token waits
    /// with it.
    fn blocks(
        &mut self,
        id: wire::Window,
        asker: Asker,
        token: String,
        ids: block::Ids,
        springchick: bool,
    ) {
        let rex = Arc::new(self.rex.like(ids));
        let (asks, hears) = (rex.clone(), self.hears.clone());
        std::thread::spawn(move || {
            let _ = hears.send(Msg::Ready(id, asks.state().map(|page| (page, token))));
        });
        let block = Blocked {
            rex,
            reporter: None,
            closed: false,
            springchick,
            adding: false,
        };
        let shown = Shown {
            asker,
            block: Some(block),
            open: false,
            hung: false,
        };
        self.windows.insert(id, shown);
    }

    /// A window asks for another. From one that is no block's the host
    /// opens it. From a block's, the block's session is asked for a page,
    /// off the main loop, and [`Desk::added`] goes on from its answer.
    fn another(&mut self, from: wire::Window) {
        if self.closing {
            return;
        }
        let Some(shown) = self.windows.get_mut(&from).filter(|shown| shown.open) else {
            return;
        };
        let Some(block) = shown.block.as_mut() else {
            let id = self.next;
            self.next += 1;
            return self.plain(id, Asker::Window(from), String::new(), None);
        };
        if std::mem::replace(&mut block.adding, true) {
            // One answer at a time: a key held down is not a row of pages.
            return;
        }
        let opener = block::opener(true, block.springchick);
        let (rex, hears) = (block.rex.clone(), self.hears.clone());
        std::thread::spawn(move || {
            let _ = hears.send(Msg::Added(from, opener, rex.add()));
        });
    }

    /// The session answered a window that asked for another.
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
            Err(why) => {
                note!("webxy: {why}");
                let text = format!("No new window: {why}");
                self.tell(&wire::Told::Notice { id: from, text });
            }
            // The page is in the session, and its window is not the host's
            // to open, or the host is ending and opens none.
            Ok(_) if opener == block::Opener::Shell || self.closing => {}
            Ok(ids) => {
                let id = self.next;
                self.next += 1;
                self.blocks(id, Asker::Window(from), String::new(), ids, false);
            }
        }
    }

    fn ready(&mut self, id: wire::Window, page: Result<(block::Page, String), String>) {
        let Some(shown) = self.windows.get_mut(&id) else {
            return;
        };
        let (page, token) = match page {
            Ok(page) if !shown.hung && !self.closing => page,
            unopened => {
                let asker = self.windows.remove(&id).map(|shown| shown.asker);
                match (asker, unopened) {
                    (Some(Asker::Stub(stream)), Ok(_)) => {
                        host::say(&stream, &wire::Reply::Closing);
                    }
                    (Some(Asker::Stub(stream)), Err(why)) => {
                        host::say(&stream, &wire::Reply::Refused { why });
                    }
                    (Some(Asker::Window(from)), Err(why)) => {
                        note!("webxy: {why}");
                        let text = format!("No new window: {why}");
                        self.tell(&wire::Told::Notice { id: from, text });
                    }
                    _ => {}
                }
                return;
            }
        };
        let Some(block) = shown.block.as_mut() else {
            return;
        };
        let (known, hears) = (block::Known(page.revision), self.hears.clone());
        let missed = move |url| drop(hears.send(Msg::Missed(id, url)));
        block.reporter = Some(link::Reporter::start(block.rex.clone(), known, missed));
        shown.open = true;
        let answered = shown.asker.say(&wire::Reply::Opened);
        let ids = block.rex.ids.clone();
        let stream = ids.stream();
        match self.followers.get_mut(&stream) {
            Some((_, windows)) => *windows += 1,
            None => {
                let (hears, of) = (Mutex::new(self.hears.clone()), stream.clone());
                let follower = link::Follower::start(self.rex.like(ids), move |news| {
                    let hears = hears.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = hears.send(Msg::News(of.clone(), news));
                });
                self.followers.insert(stream, (follower, 1));
            }
        }
        self.tell(&wire::Told::Open {
            id,
            token,
            url: page.url,
            session: page.session,
            block: true,
        });
        if !answered {
            self.tell(&wire::Told::Close { id });
        }
    }

    /// The process that draws says a window is closed.
    fn ended(&mut self, id: wire::Window) {
        let Some(shown) = self.windows.remove(&id) else {
            return;
        };
        if let Some(block) = shown.block {
            if let Some(reporter) = block.reporter {
                reporter.close(!block.closed);
                self.done.push(reporter);
            }
            let stream = block.rex.ids.stream();
            let left = self.followers.get_mut(&stream).map(|(_, windows)| {
                *windows -= 1;
                *windows
            });
            if left == Some(0) {
                if let Some((follower, _)) = self.followers.remove(&stream) {
                    follower.stop();
                }
            }
        }
        shown.asker.say(&wire::Reply::Closed);
    }

    fn news(&mut self, stream: &Stream, news: link::News) {
        let of = |shown: &Shown, block: Option<&str>| {
            shown.open
                && shown.block.as_ref().is_some_and(|b| {
                    b.rex.ids.stream() == *stream && block.is_none_or(|id| b.rex.ids.block == id)
                })
        };
        let windows = |desk: &Desk, block: Option<&str>| -> Vec<wire::Window> {
            let all = desk.windows.iter();
            all.filter(|(_, shown)| of(shown, block))
                .map(|(id, _)| *id)
                .collect()
        };
        match news {
            link::News::Event(block, block::Event::Go { url, revision }) => {
                for id in windows(self, Some(&block)) {
                    if self.reporter(id).is_none_or(|r| r.asked(revision)) {
                        self.go(id, url.clone());
                    }
                }
            }
            link::News::Event(block, block::Event::Closed) => {
                for id in windows(self, Some(&block)) {
                    if let Some(block) = self.windows.get_mut(&id).and_then(|s| s.block.as_mut()) {
                        block.closed = true;
                    }
                    self.tell(&wire::Told::Close { id });
                }
            }
            link::News::Server(text) => {
                let windows = windows(self, None);
                if text.is_empty() {
                    // Someone may have asked a page to go somewhere while
                    // no one listened.
                    self.read_again(&windows);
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

/// The profile's proxy as the host found it, its authority, the `rex` it
/// was found with and the forward it is reached through, if any.
type Reached = (Proxy, String, link::Rex, Option<link::Forward>);

/// The host's way to the proxy, which it watches while it runs: the
/// forward to another machine's, or this machine's own, which it may start
/// again in the folder given.
struct Way {
    forward: Option<link::Forward>,
    local: Option<PathBuf>,
}

impl Way {
    /// Looks whether the way still stands and opens it again if not:
    /// `Ok(true)` when it had to, and the proxy is there again. Whatever
    /// else has the port meanwhile is told nothing, by the host or by the
    /// engine: every connection is the proxy's certificate's to answer.
    fn mend(&mut self, proxy: &Proxy) -> Result<bool, String> {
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
        proxy.meet().map(|()| true)
    }
}

/// Finds the profile's proxy. A block says where its proxy is, what its
/// token is, which certificate is its own and what authority it signs
/// sites with; the token goes to that address only inside a connection
/// that certificate answered.
fn reached(args: &Args, base: &Path) -> Result<Reached, String> {
    let Some(ids) = &args.block else {
        // This machine's proxy is started before `trust` changes which
        // authorities this process's children believe.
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
        return Ok((proxy, pem, link::Rex::new(block::Ids::default()), None));
    };
    let rex = link::Rex::new(ids.clone());
    let reach = block::proxy(&rex.ask("proxy")?)?;
    let (address, forward) = match block::route(ids.server.as_deref()) {
        block::Route::Direct => (reach.address.clone(), None),
        block::Route::Forward => {
            let (forward, address) = link::Forward::open(rex.like(ids.clone()), reach.port)?;
            (address, Some(forward))
        }
    };
    let proxy = Proxy {
        address,
        pin: reach.pin,
        window: holder(),
        token: reach.token,
    };
    let pem = proxy
        .meet()
        .and_then(|()| certificate(reach.ca_pem, "the block's answer"));
    match pem {
        Ok(pem) => Ok((proxy, pem, rex, forward)),
        Err(why) => {
            if let Some(forward) = forward {
                forward.close();
            }
            Err(why)
        }
    }
}

/// The host: it takes the storage out, runs the one process that draws
/// every window of the profile, opens a window for each `webxy` that asks,
/// and puts the storage back once the last window is closed and the engine
/// has let go of it.
fn hosted(args: &Args, sock: &Path) -> Result<bool, String> {
    let base = private::runtime_dir()?;
    if sock.parent() != Some(base.as_path()) {
        return Err(format!("{} is set by webxy itself", host::HOST));
    }
    let Some((lock, listener)) = host::claim(sock)? else {
        // Another is the host, and answers.
        return Ok(true);
    };
    // The profile, as its hosts' folders note it.
    let key = sock.file_name().and_then(|name| name.to_str());
    let key = key.unwrap_or_default().to_owned();
    let left = sweep(&base, &key);
    let (proxy, pem, rex, forward) = reached(args, &base)?;
    offer_back(&proxy, left);

    let work = base.join(&proxy.window);
    let _ = std::fs::remove_dir_all(&work);
    let way = Rc::new(RefCell::new(Way {
        forward,
        local: (args.local && args.block.is_none()).then(|| base.clone()),
    }));
    let host = Host {
        proxy: &proxy,
        work: &work,
        key: &key,
        way: way.clone(),
    };
    let served = private::dir(&work)
        .map_err(|e| format!("{}: {e}", work.display()))
        .and_then(|()| serve(args, &host, &pem, rex, listener, sock));
    if !matches!(served, Ok((_, Folder::Left))) {
        let _ = std::fs::remove_dir_all(&work);
    }
    if let Some(forward) = way.borrow_mut().forward.take() {
        forward.close();
    }
    // Only now may another be the host.
    drop(lock);
    served.map(|(ok, _)| ok)
}

/// What a host runs its windows with.
struct Host<'a> {
    proxy: &'a Proxy,
    /// Its folder, and the profile it notes there.
    work: &'a Path,
    key: &'a str,
    way: Rc<RefCell<Way>>,
}

/// Whether a variable is kept from the process that draws the windows and
/// the engine under it: what is `rex`'s, what finds a host or a proxy, and
/// what a shell gave one launch.
fn kept_from_engine(name: &str) -> bool {
    name.starts_with("REX_")
        || [block::REX_ENV, host::HOST, "WEBXY_PROXY", PIN].contains(&name)
        || host::LAUNCH.contains(&name)
}

/// Runs the windows with what is in the host's folder. Says whether it
/// ended well, and what became of the folder.
fn serve(
    args: &Args,
    host: &Host,
    pem: &str,
    rex: link::Rex,
    listener: UnixListener,
    sock: &Path,
) -> Result<(bool, Folder), String> {
    let (proxy, work) = (host.proxy, host.work);
    trust(pem, work)?;
    let taken = take(proxy, args.take, work);
    if let Ok(taken) = &taken {
        // From here the folder says what it holds, whatever becomes of
        // this host.
        let mark = kept::Mark {
            version: taken.version,
            key: host.key.to_owned(),
        };
        if let Err(why) = private::write(&work.join(kept::MARK), mark.text().as_bytes()) {
            note!("webxy: {}: {why}", work.display());
        }
    }
    let notice = taken
        .as_ref()
        .err()
        .map(|why| format!("{why} What sites store in these windows is not kept."));
    // The host goes on with what a newer engine wrote: it may well be read,
    // and the windows say why if it is not.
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
    // The engine is given this relay for its proxy and the relay's own
    // secret, never the token: what it holds it would send to whatever
    // listens where its proxy was.
    let relay = Relay::start(proxy.way(), |why| {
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
        .env(WINDOW, &proxy.window)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .process_group(0);
    for (name, _) in std::env::vars_os() {
        if name.to_str().is_some_and(kept_from_engine) {
            command.env_remove(name);
        }
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(why) => {
            if taken.is_ok() {
                release(proxy);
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
            // The windows' own lines are for the host; the engine's go on
            // to the host's log.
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
        way: String::new(),
    };
    if notice.is_some() || !desk.engine.is_empty() {
        desk.say_storage(notice.unwrap_or_default());
    }
    let desk = Rc::new(RefCell::new(desk));
    let held = taken.as_ref().ok().map(|taken| taken.version);
    wait(&desk, &heard, proxy, held, &host.way);
    let mut desk = desk.borrow_mut();

    // From here no `webxy` finds this host: one that asks starts another,
    // which waits for this one to let go of the storage.
    stop.store(true, Ordering::Relaxed);
    let _ = std::fs::remove_file(sock);
    desk.close();
    // The windows' process and the engine under it end, or are ended: a
    // process that will not must not keep the storage from going back.
    let patience = Patience {
        ends: ENGINE_ENDS,
        told: ENGINE_TOLD,
        killed: ENGINE_KILLED,
    };
    let ended = engine_ended(&mut desk.child, group, &patience);
    let ok = matches!(desk.child.try_wait(), Ok(Some(status)) if status.success());
    // What the windows said as they closed, and who asked too late.
    while let Ok(msg) = heard.recv_timeout(LAST_WORDS) {
        desk.take(msg);
    }
    let desk = &mut *desk;
    for (_, shown) in std::mem::take(&mut desk.windows) {
        // A window that never said it closed: its `webxy` sees the host go.
        if let Some(reporter) = shown.block.and_then(|block| block.reporter) {
            reporter.close(false);
            desk.done.push(reporter);
        }
    }
    for (_, (follower, _)) in desk.followers.drain() {
        follower.stop();
    }
    // Every block that answers has its last report before the storage goes
    // back.
    let until = Instant::now() + LAST_REPORTS;
    for reporter in desk.done.drain(..) {
        reporter.join(until);
    }

    let Ok(taken) = &taken else {
        return Ok((ok, Folder::Removed));
    };
    // The put-back may be the first thing to find the way closed.
    if let Err(why) = host.way.borrow_mut().mend(proxy) {
        note!("webxy: the way to the proxy is closed: {why}");
    }
    Ok((ok, put_away(proxy, taken, desk.lost, ended, work)))
}

/// Whether the host is done: its last window is closed (or none was ever
/// asked for), or the process that drew them is gone.
fn host_done(windows: usize, served: bool, idle: Duration, gone: Option<Duration>) -> bool {
    (windows == 0 && (served || idle >= HOST_IDLE)) || gone.is_some_and(|gone| gone >= LAST_WORDS)
}

/// Runs until the host is done, opening and closing windows as asked,
/// watching the way to the proxy and telling the proxy these windows still
/// have the storage they took as version `held`. A signal to stop closes
/// every window first.
fn wait(
    desk: &Rc<RefCell<Desk>>,
    heard: &Rc<Receiver<Msg>>,
    proxy: &Proxy,
    held: Option<u64>,
    way: &Rc<RefCell<Way>>,
) {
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
    let gone = Cell::new(None::<Instant>);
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
                if gone.get().is_none() && !matches!(desk.child.try_wait(), Ok(None)) {
                    gone.set(Some(Instant::now()));
                }
                let gone = gone.get().map(|at| at.elapsed());
                if host_done(desk.windows.len(), desk.served, began.elapsed(), gone) {
                    main_loop.quit();
                    return glib::ControlFlow::Break;
                }
                glib::ControlFlow::Continue
            }
        ),
    );
    let proxy = proxy.clone();
    let turns = Cell::new(0u32);
    glib::timeout_add_seconds_local(
        WATCH_EVERY,
        glib::clone!(
            #[strong]
            desk,
            #[strong]
            way,
            move || {
                turns.set(turns.get() + 1);
                let beat = turns.get().is_multiple_of(HOLD_EVERY / WATCH_EVERY);
                let mut desk = desk.borrow_mut();
                // A way that would not open is tried again on the beat, not
                // on every turn: each try holds up the windows' asks.
                if beat || desk.way.is_empty() {
                    match way.borrow_mut().mend(&proxy) {
                        Ok(false) => {}
                        Ok(true) => {
                            note!("webxy: the way to the proxy is open again");
                            desk.say_way(String::new());
                        }
                        Err(why) => {
                            note!("webxy: the way to the proxy is closed: {why}");
                            desk.say_way(kept::way_notice(&why));
                        }
                    }
                }
                let Some(version) = held.filter(|_| beat && !desk.lost) else {
                    return glib::ControlFlow::Continue;
                };
                let path = format!("/storage/hold?base={version}");
                let answer = proxy.ask("POST", &path, &[], HOLD_PATIENCE);
                match kept::beat(answer.map(|answer| (answer.status, answer.text()))) {
                    kept::Beat::Held => desk.say_way(String::new()),
                    kept::Beat::Lost(answer) => {
                        let text = kept::lost_notice(&answer);
                        note!("webxy: {text}");
                        desk.say_storage(text);
                        desk.lost = true;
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

/// What the shell gave this launch to know its window by, from what the
/// process was started with (`/proc/self/environ`). The variables
/// themselves are gone by now: GDK takes them out of the environment as
/// its library is loaded, so that no child is started with them.
fn launch_token(started_with: &[u8]) -> String {
    let given = |name: &str| {
        started_with
            .split(|byte| *byte == 0)
            .filter_map(|var| std::str::from_utf8(var).ok())
            .find_map(|var| var.strip_prefix(name)?.strip_prefix('='))
            .filter(|token| !token.is_empty())
    };
    host::LAUNCH
        .iter()
        .find_map(|name| given(name))
        .unwrap_or_default()
        .to_owned()
}

/// Whether a springchick answers where its clients look for one. Said by
/// the `webxy` that was run, which is started where its window is to show;
/// the host may have been started somewhere else. A socket left by one
/// that is gone refuses, and is none.
fn springchick_answers() -> bool {
    UnixStream::connect(block::springchick_socket(|name| std::env::var_os(name))).is_ok()
}

/// What a `webxy` that was run asks of the profile's host, and which host
/// that is. For a block the block is asked where its proxy is, which is
/// what tells the profile.
fn asked(args: &Args) -> Result<host::Asked, String> {
    let started_with = std::fs::read("/proc/self/environ").unwrap_or_default();
    let request = wire::Request {
        token: launch_token(&started_with),
        address: args.address.clone(),
        block: args.block.clone(),
        springchick: args.block.is_some() && springchick_answers(),
    };
    let Some(ids) = &args.block else {
        return Ok(host::Asked {
            key: host::key(Some(&args.proxy), "", ""),
            request,
            host: host_args(args),
            // Other users can read a command line, so a token given on
            // this one goes on in the environment, and its pin with it.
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
        // A block's host has the token from the block and from nowhere else.
        environment: vec![(TOKEN, None), (PIN, None), ("WEBXY_PROXY", None)],
        take: false,
    })
}

/// The `webxy` that was run: it asks the profile's host for its window and
/// stays until the window has closed.
fn run(args: &Args) -> ExitCode {
    let window = private::runtime_dir()
        .and_then(|base| {
            let asked = asked(args)?;
            let stream = host::window(&base, &asked)?;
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

/// Whether text that is no web address is something to search for. Not
/// what names a place of its own: an address of another scheme
/// (`file:///home/me/notes.html`, `mailto:me@example.org`) or a path. A
/// file opened with webxy, or a link of a kind it does not open, would
/// otherwise have its name sent to the search engine.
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

/// What typing into the address field means: an address, or a search, or
/// nothing for what is neither ([`searched`]).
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

/// The engine's proxy: the relay its host runs on this machine, and what
/// the engine shows it. Not the profile's proxy, and not the token.
#[derive(Clone)]
struct Near {
    address: String,
    name: String,
    secret: String,
}

/// The relay as the engine is given it: its address and nothing more.
/// libsoup, on a 407 from a proxy whose address carries a name and a
/// password, answers it by sending the request to the proxy's own address
/// in place of the page's, so the secret is given when the engine asks
/// (`proxy_asks`) and never here.
fn proxy_uri(near: &Near) -> String {
    format!("http://{}", near.address)
}

fn host_port(address: &str) -> Option<(&str, u32)> {
    let (host, port) = address.rsplit_once(':')?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    Some((host, port.parse().ok()?))
}

/// Whether a request for a name and password is the host's relay
/// asking, which alone is answered with its secret. A site's own request
/// is left to the engine.
fn proxy_asks(for_proxy: bool, host: &str, port: u32, address: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    for_proxy
        && host_port(address)
            .is_some_and(|(ours, our_port)| ours.eq_ignore_ascii_case(host) && our_port == port)
}

/// What every window of the process that draws them shares: one engine,
/// reaching the web through its host's relay to the profile's proxy.
struct Set {
    app: gtk::Application,
    session: webkit::NetworkSession,
    near: Near,
    /// Keeps the process when its last window closes: the host says when
    /// it is to end.
    _held: gio::ApplicationHoldGuard,
}

/// A window, to the process that draws it.
struct Drawn {
    window: gtk::ApplicationWindow,
    view: webkit::WebView,
    label: gtk::Label,
    /// What is said of this window's session's server.
    server: String,
    /// What is said of something this window asked for.
    asked: String,
    reporting: Option<Rc<RefCell<block::Reporting>>>,
}

#[derive(Default)]
struct Stage {
    set: Option<Set>,
    /// What is said of the site storage, in every window.
    storage: String,
    windows: HashMap<wire::Window, Drawn>,
}

thread_local! {
    static STAGE: RefCell<Stage> = RefCell::new(Stage::default());
}

/// What a window says under its address field: of the storage, which is
/// every window's, of its own session, and of what it asked for itself.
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

/// Says in one window what became of something it asked for; nothing
/// takes it away again.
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

/// Says something to the host: a marked line on this process's output.
fn say(said: &wire::Said) {
    let mut out = std::io::stdout().lock();
    let _ = out
        .write_all(wire::said_line(said).as_bytes())
        .and_then(|()| out.flush());
}

/// The engine's back and forward, as a block keeps it.
fn history(view: &webkit::WebView) -> String {
    view.session_state()
        .and_then(|state| state.serialize())
        .map(|bytes| glib::base64_encode(&bytes).to_string())
        .unwrap_or_default()
}

/// Gives the view the back and forward a block kept. False if the engine
/// cannot read it (another version's, or not an engine's at all).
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

/// Tells the block where the page is, if it settled somewhere new.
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
    if let Some(report) = report {
        say(&wire::Said::Report {
            id,
            url: report.url,
            title: report.title,
            session: report.session,
        });
    }
}

/// A window is closing: its last report, and then that it is closed.
fn farewell(id: wire::Window) {
    let Some(drawn) = STAGE.with_borrow_mut(|stage| stage.windows.remove(&id)) else {
        return;
    };
    if let Some(reporting) = &drawn.reporting {
        settle(id, &drawn.view, reporting, false);
    }
    say(&wire::Said::End { id });
}

/// Does what the host says. Nothing of the stage is borrowed while a
/// window is told something: closing one comes back here.
fn obey(told: wire::Told) {
    match told {
        wire::Told::Open {
            id,
            token,
            url,
            session,
            block,
        } => open_window(id, &token, &url, &session, block),
        wire::Told::Go { id, url } => {
            let view = STAGE.with_borrow(|stage| stage.windows.get(&id).map(|w| w.view.clone()));
            if let Some(view) = view {
                view.load_uri(&url);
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

/// Gives GTK a font resolution where the desktop names none. The engine
/// scales a page by it, and with none named it works one out from the
/// screen's size in millimetres. An output that says it has no size (a
/// nested or headless compositor, some panels) then makes that not a
/// number for every view made once a window is up, and such a view is
/// 0 by 0 to its page and draws nothing. 96 is what GTK itself assumes.
fn settle_font_dpi() {
    if let Some(settings) = gtk::Settings::default() {
        if settings.gtk_xft_dpi() <= 0 {
            settings.set_gtk_xft_dpi(96 * 1024);
        }
    }
}

/// The process that draws the windows: every window of the profile on
/// this machine, in one engine.
fn draw(near: Near, data: Option<String>) -> ExitCode {
    // The host speaks on this process's input: a line is something to do,
    // and the end of it means close every window and end.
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

// Said before anything is started, to the one who typed it.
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
    // The engine's processes have no use for the relay's secret.
    std::env::remove_var(TOKEN);
    let near = Near {
        address: args.proxy,
        name,
        secret,
    };
    draw(near, data)
}

/// Opens a window: for a block, on its page with its back and forward;
/// for none, on what was typed.
fn open_window(id: wire::Window, token: &str, url: &str, session: &str, block: bool) {
    let set = STAGE.with_borrow(|stage| {
        let set = stage.set.as_ref()?;
        Some((set.app.clone(), set.session.clone(), set.near.clone()))
    });
    let Some((app, network, near)) = set else {
        return say(&wire::Said::End { id });
    };
    let view = webkit::WebView::builder()
        .network_session(&network)
        .vexpand(true)
        .hexpand(true)
        .build();
    // The relay asks a connection who it is from, and the engine asks
    // here: once, after which it sends the answer with each request.
    view.connect_authenticate(move |_, request| {
        let host = request.host().unwrap_or_default();
        if !proxy_asks(request.is_for_proxy(), &host, request.port(), &near.address) {
            return false;
        }
        if request.is_retry() {
            // The relay did not take its secret; asking again would not end.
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

    let theme = sc_config::load().theme;
    view.set_background_color(&chrome::rgba(chrome::page_ground(HOME, &theme)));

    let back = chrome::button(chrome::Icon::Back, "Back");
    let forward = chrome::button(chrome::Icon::Forward, "Forward");
    let reload = chrome::button(chrome::Icon::Reload, "Reload");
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

    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&bar);
    let label = gtk::Label::builder().wrap(true).xalign(0.0).build();
    label.add_css_class("webxy-notice");
    column.append(&label);
    let storage = STAGE.with_borrow(|stage| stage.storage.clone());
    show_notice(&label, &storage);
    // The page's own top corners: the bar's ground shows in the notches.
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.add_css_class("webxy-page");
    page.set_overflow(gtk::Overflow::Hidden);
    page.append(&view);
    column.append(&page);

    // The shell draws no title bar, and the window none of its own.
    let window = gtk::ApplicationWindow::builder()
        .application(&app)
        .title("Web")
        .decorated(false)
        .css_classes(["webxy"])
        .default_width(1100)
        .default_height(800)
        .child(&column)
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
                view.load_uri(&to);
                view.grab_focus();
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
    steps(&view);
    view.connect_uri_notify(glib::clone!(
        #[weak]
        field,
        move |view| {
            let uri = view.uri().unwrap_or_default();
            view.set_background_color(&chrome::rgba(chrome::page_ground(&uri, &theme)));
            if !field.has_focus() {
                field.set_text(if uri == HOME { "" } else { &uri });
            }
            steps(view);
        }
    ));
    view.connect_load_changed(glib::clone!(
        #[weak]
        back,
        #[weak]
        forward,
        move |view, event| {
            back.set_sensitive(view.can_go_back());
            forward.set_sensitive(view.can_go_forward());
            if event == webkit::LoadEvent::Started {
                // Going somewhere else: what was asked before is old news.
                show_asked(id, "");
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
    view.connect_load_failed_with_tls_errors(|view, uri, _, errors| {
        let page = format!(
            "<h2>This page is not coming through the profile's proxy</h2>\
             <p>{}</p><p>The connection was refused: {errors:?}.</p>",
            glib::markup_escape_text(uri)
        );
        view.load_alternate_html(&page, uri, None);
        true
    });

    // A block's window tells the block where its page is, whenever that
    // settles: a load ended, or the address or the title changed with no
    // load going on (a page that rewrites its own address).
    let reporting = block.then(|| Rc::new(RefCell::new(block::Reporting::default())));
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
    }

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
    // Another window: the host opens it, or has the block's session make
    // the page it is the window of.
    key(
        "<Control>n",
        Box::new(move || {
            show_asked(id, "");
            say(&wire::Said::New { id });
        }),
    );
    window.add_controller(keys);
    window.connect_close_request(move |_| {
        farewell(id);
        glib::Propagation::Proceed
    });

    // A block's page is where the block says, with the back and forward it
    // kept if they end there; another window's is what was typed.
    let to = if block {
        block::page_url(url)
    } else {
        destination(url)
    };
    let kept = block && !session.is_empty() && restore(&view, session);
    let current = kept
        .then(|| view.back_forward_list()?.current_item())
        .flatten();
    match (current, to) {
        (Some(item), Some(to)) if item.uri().as_deref() == Some(to.as_str()) => {
            view.go_to_back_forward_list_item(&item);
        }
        (_, Some(to)) if to != HOME => view.load_uri(&to),
        _ => {
            view.load_uri(HOME);
            field.grab_focus();
        }
    }
    STAGE.with_borrow_mut(|stage| {
        let drawn = Drawn {
            window: window.clone(),
            view,
            label,
            server: String::new(),
            asked: String::new(),
            reporting,
        };
        stage.windows.insert(id, drawn);
    });
    // The shell that launched this window's `webxy` knows the window by
    // the token it gave that launch.
    if !token.is_empty() {
        window.set_startup_id(token);
    }
    window.present();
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
        // Words with a colon in them are words still.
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
    fn a_proxy_is_a_host_and_a_port_spoken_to_in_plain_http() {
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
        // The host is told which proxy, and takes as the user asked; the
        // address is the window's, asked for over the host's socket.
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
    const SESSION: &str = "session:7c9e6679-7425-40de-944b-e07fc1f90ae7";

    #[test]
    fn a_blocks_window_is_named_by_its_block_its_session_and_their_server() {
        let line = format!("--block {BLOCK} --session {SESSION}");
        let args = parsed(&line, None).unwrap();
        let ids = args.block.clone().unwrap();
        assert_eq!((ids.block.as_str(), ids.session.as_str()), (BLOCK, SESSION));
        assert_eq!(ids.server, None);
        assert_eq!(host_args(&args), ["--block", BLOCK, "--session", SESSION]);

        // The server is the one named, or else the one the environment names.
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
        assert_eq!(host[4..], ["--server", "https://box:7443"]);
        let again = parse(host.into_iter(), None, None).unwrap();
        assert_eq!(again.block, args.block);
        // A proxy the environment names is not the block's, and is not read.
        assert!(parsed(&line, Some("ftp://box:21")).is_ok());
    }

    #[test]
    fn a_blocks_window_takes_no_address_proxy_token_pin_or_take() {
        let line = format!("--block {BLOCK} --session {SESSION}");
        let alone = [
            "example.com",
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
        assert!(parsed(&format!("--block {BLOCK}"), None).is_err());
        assert!(parsed(&format!("--session {SESSION}"), None).is_err());
        assert!(parsed("--server https://box:7443 example.com", None).is_err());
        assert!(parsed("--block", None).is_err());
        assert!(parsed(&format!("--block block:7 --session {SESSION}"), None).is_err());
        assert!(parsed(&format!("--block {SESSION} --session {SESSION}"), None).is_err());
        assert!(parsed(&format!("--block {BLOCK} --session {BLOCK}"), None).is_err());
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
    fn the_launchs_token_is_read_from_what_the_process_was_started_with() {
        let both = b"HOME=/home/fox\0DESKTOP_STARTUP_ID=old\0XDG_ACTIVATION_TOKEN=tok =\"odd\"\0";
        assert_eq!(launch_token(both), "tok =\"odd\"");
        assert_eq!(launch_token(b"DESKTOP_STARTUP_ID=sn-7\0A=b\0"), "sn-7");
        assert_eq!(
            launch_token(b"XDG_ACTIVATION_TOKEN=\0DESKTOP_STARTUP_ID=sn-7\0"),
            "sn-7"
        );
        assert_eq!(
            launch_token(b"MY_XDG_ACTIVATION_TOKEN=x\0XDG_ACTIVATION_TOKENS=y\0"),
            ""
        );
        assert_eq!(launch_token(b""), "");
    }

    #[test]
    fn a_host_ends_with_its_last_window_or_when_none_is_asked_for() {
        let none = Duration::ZERO;
        assert!(!host_done(0, false, none, None));
        assert!(host_done(0, false, HOST_IDLE, None));
        assert!(!host_done(1, true, HOST_IDLE * 100, None));
        assert!(host_done(0, true, none, None));
        // The process that draws is gone: what it last said is waited for.
        assert!(!host_done(2, true, none, Some(none)));
        assert!(host_done(2, true, none, Some(LAST_WORDS)));
    }

    /// A desk whose windows are drawn by `cat`: what it is told comes
    /// back a line at a time.
    fn desk() -> (Desk, BufReader<std::process::ChildStdout>) {
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let told = BufReader::new(child.stdout.take().unwrap());
        let desk = Desk {
            child,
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
            way: String::new(),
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
        };
        let new = |id| Msg::Said(wire::Said::New { id });
        let end = |id| Msg::Said(wire::Said::End { id });
        let stays = |desk: &Desk| !host_done(desk.windows.len(), desk.served, HOST_IDLE, None);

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

        // No `webxy` was run for the second; it opens on the empty page
        // with no launch's token, and is a window like the first.
        desk.take(new(1));
        assert_eq!(wire::told(&next_line(&mut told)), Some(open(2)));
        assert_eq!(desk.windows.len(), 2);
        // A window that is not there asks for nothing.
        desk.take(new(7));
        assert_eq!(desk.windows.len(), 2);

        // The first closes: its `webxy` is told, and the host stays for
        // the one no `webxy` waits on.
        desk.take(end(1));
        assert_eq!(
            wire::reply(&next_line(&mut stub)),
            Some(wire::Reply::Closed)
        );
        assert_eq!(desk.windows.len(), 1);
        assert!(stays(&desk));
        desk.take(new(2));
        assert_eq!(wire::told(&next_line(&mut told)), Some(open(3)));
        desk.take(end(2));
        assert!(stays(&desk));
        desk.take(end(3));
        assert!(!stays(&desk));

        // A host that is ending opens no more.
        desk.take(new(3));
        desk.close();
        desk.take(new(3));
        assert_eq!(desk.windows.len(), 0);
        assert_eq!(next_line(&mut told), "");
        assert!(desk.child.wait().unwrap().success());
    }

    #[test]
    fn a_blocks_window_is_sent_where_it_was_asked_to_go_once_however_it_hears_of_it() {
        let (rex, dir) = link::tests::stand_in("desk");
        let answers = |text: String| {
            // Whole or not at all: a `rex` may be reading it.
            std::fs::write(dir.join("next"), text).unwrap();
            std::fs::rename(dir.join("next"), dir.join("answer")).unwrap();
        };
        let page = |name: &str, revision: u64, asked: u64| {
            let url = format!("https://{name}.example/");
            format!(r#"{{"url":"{url}","revision":{revision},"asked":{asked}}}"#)
        };
        std::fs::write(dir.join("stay"), "").unwrap();
        answers(page("a", 3, 2));
        let (mut desk, mut told) = desk();
        let (hears, heard) = mpsc::channel();
        let ids = rex.ids.clone();
        (desk.rex, desk.hears) = (rex, hears);
        let next = || heard.recv_timeout(Duration::from_secs(20)).unwrap();
        let go = |name: &str| {
            let url = format!("https://{name}.example/");
            Some(wire::Told::Go { id: 1, url })
        };

        let (_stub, hosts) = UnixStream::pair().unwrap();
        let request = wire::Request {
            token: String::new(),
            address: None,
            block: Some(ids.clone()),
            springchick: false,
        };
        desk.take(Msg::Asked(request, hosts));
        desk.take(next());
        assert!(matches!(
            wire::told(&next_line(&mut told)),
            Some(wire::Told::Open { id: 1, url, .. }) if url == "https://a.example/"
        ));

        // By the event, and not again by the same one.
        let event = |name: &str, revision| {
            let url = format!("https://{name}.example/");
            let revision = Some(revision);
            let event = block::Event::Go { url, revision };
            Msg::News(ids.stream(), link::News::Event(ids.block.clone(), event))
        };
        desk.take(event("b", 4));
        assert_eq!(wire::told(&next_line(&mut told)), go("b"));
        desk.take(event("b", 4));

        // By the state, once the server is back.
        answers(page("c", 6, 6));
        let back = || Msg::News(ids.stream(), link::News::Server(String::new()));
        desk.take(back());
        assert!(matches!(
            wire::told(&next_line(&mut told)),
            Some(wire::Told::Server { id: 1, .. })
        ));
        desk.take(next());
        assert_eq!(wire::told(&next_line(&mut told)), go("c"));

        // By the answer to a report made without knowing of it.
        answers(r#"{"revision":8,"stale":true,"url":"https://d.example/"}"#.to_owned());
        desk.take(Msg::Said(wire::Said::Report {
            id: 1,
            url: "https://c.example/".to_owned(),
            title: String::new(),
            session: String::new(),
        }));
        desk.take(next());
        assert_eq!(wire::told(&next_line(&mut told)), go("d"));
        let reported = link::tests::reported(&dir);
        assert_eq!(reported, [("https://c.example/".to_owned(), 6)]);
        // The event that comes after all is old news.
        desk.take(event("d", 8));

        desk.take(Msg::Said(wire::Said::End { id: 1 }));
        for reporter in desk.done.drain(..) {
            reporter.join(Instant::now() + Duration::from_secs(20));
        }
        desk.take(Msg::Missed(1, "https://e.example/".to_owned()));
        desk.close();
        assert_eq!(next_line(&mut told), "");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_page_the_shell_opens_or_that_was_not_made_opens_no_window_here() {
        let (mut desk, mut told) = desk();
        let ids = block::Ids {
            block: "block:0f8fad5b-d9cb-469f-a165-70867728950e".to_owned(),
            session: "session:7c9e6679-7425-40de-944b-e07fc1f90ae7".to_owned(),
            server: None,
        };
        // Springchick starts the window of the page: nothing is told.
        desk.take(Msg::Added(4, block::Opener::Shell, Ok(ids)));
        assert_eq!(desk.windows.len(), 0);
        assert_eq!(desk.next, 1);
        // The session refused: the window that asked says so.
        let why = "session:… made no new page: server is not answering".to_owned();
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
    fn the_proxys_state_is_looked_for_where_the_proxy_keeps_it() {
        let os = |text: &str| Some(OsString::from(text));
        assert_eq!(
            state_dir_from(os("/x/state"), os("/home/fox")),
            PathBuf::from("/x/state/webxy")
        );
        assert_eq!(
            state_dir_from(os("relative"), os("/home/fox")),
            PathBuf::from("/home/fox/.local/state/webxy")
        );
        assert_eq!(
            state_dir_from(None, os("/home/fox")),
            PathBuf::from("/home/fox/.local/state/webxy")
        );
        assert_eq!(state_dir_from(None, None), PathBuf::from("./webxy"));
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
        // A folder whose engine still runs stays: this test's own process
        // group stands in for it.
        let mine = std::fs::read_to_string("/proc/self/stat").unwrap();
        let running = base.join(format!("fox-{}", u32::MAX - 1));
        let other = base.join("notes");
        for dir in [&left, &running, &other] {
            std::fs::create_dir_all(dir.join("data")).unwrap();
        }
        std::fs::write(running.join("group"), group_of(&mine).unwrap().to_string()).unwrap();
        std::fs::write(base.join("proxy.log"), b"").unwrap();

        // One that notes what it holds is kept: this profile's to offer
        // the proxy, another's for that profile's host.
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

    /// What a stand-in for the proxy does with one connection.
    enum Canned {
        Answers(u16, Vec<(&'static str, String)>, Vec<u8>),
        /// Reads what is asked and closes without a word.
        Drops,
    }

    fn says(status: u16, text: &str) -> Canned {
        Canned::Answers(status, Vec::new(), text.as_bytes().to_vec())
    }

    /// A stand-in for the proxy: it takes one connection for each of
    /// `canned`, in order, and says what each asked, as "METHOD PATH" and
    /// the bytes that came with it.
    fn stand_in(canned: Vec<Canned>) -> (Proxy, Receiver<(String, Vec<u8>)>) {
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
                // One that would not believe this certificate asked nothing.
                let Ok(mut stream) = server::accept_blocking(&answers_with, tcp) else {
                    continue;
                };
                // The window and the token come first, and once.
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
            window: "fox-7".to_owned(),
            token: "ab".repeat(32),
        };
        (proxy, asks)
    }

    /// What the stand-in was asked, in order, once it has been asked it all.
    fn asked(asks: &Receiver<(String, Vec<u8>)>) -> Vec<String> {
        let patience = Duration::from_secs(10);
        let mut all = Vec::new();
        while let Ok((line, _)) = asks.recv_timeout(patience) {
            all.push(line);
        }
        all
    }

    /// How a folder taken as version 4 is put back.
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

    /// A folder of a test's own with a site's storage in it.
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
        let (proxy, asks) = stand_in(vec![
            Canned::Answers(200, version, packed),
            says(409, "held fox-9\n"),
            // An answer cut short may have been the storage: it is given
            // back.
            Canned::Drops,
            says(200, "ok\n"),
            // One that does not say which storage it is, too.
            says(200, "not a tar"),
            says(200, "ok\n"),
        ]);
        let (work, _) = stored("take-to");
        std::fs::remove_dir_all(work.join("data")).unwrap();

        let got = take(&proxy, false, &work).ok().unwrap();
        assert_eq!((got.version, got.wrote), (4, wrote));
        let site = std::fs::read(got.data.join("localstorage/site")).unwrap();
        assert_eq!(site, b"what a site stored");

        let held = take(&proxy, true, &work).err().unwrap();
        assert_eq!(held, "Site storage is in use by fox-9.");
        let cut = take(&proxy, false, &work).err().unwrap();
        assert!(cut.contains("did not arrive"), "{cut}");
        let unsaid = take(&proxy, false, &work).err().unwrap();
        assert!(unsaid.contains("did not say which"), "{unsaid}");
        assert_eq!(
            asked(&asks),
            [
                "POST /storage/take",
                "POST /storage/take?force=1",
                "POST /storage/take",
                "POST /storage/release",
                "POST /storage/take",
                "POST /storage/release",
            ]
        );
        for dir in [from, work] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_put_the_proxy_dropped_is_tried_again_and_one_it_refused_is_not() {
        let again = Duration::from_millis(10);
        let (work, taken) = stored("put");
        let packed = folder::pack(&taken.data).unwrap();

        let (proxy, asks) = stand_in(vec![Canned::Drops, says(500, "disk"), says(200, "5\n")]);
        assert_eq!(put_back(&proxy, &taken, 3, again), kept::Put::Done);
        let (line, sent) = asks.recv().unwrap();
        assert_eq!(line, put_4());
        assert_eq!(sent, packed);
        assert_eq!(asked(&asks), [put_4(), put_4()]);

        let (proxy, asks) = stand_in(vec![Canned::Drops, Canned::Drops]);
        let put = put_back(&proxy, &taken, 2, again);
        assert!(matches!(put, kept::Put::Failed(_)), "{put:?}");
        assert_eq!(asked(&asks).len(), 2);

        let (proxy, asks) = stand_in(vec![says(409, "stale\n")]);
        let put = put_back(&proxy, &taken, 3, again);
        assert!(matches!(put, kept::Put::Refused(_)), "{put:?}");
        assert_eq!(asked(&asks), [put_4()]);
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn a_host_that_cannot_put_its_storage_back_leaves_the_folder() {
        let (work, taken) = stored("away");
        // The proxy is gone: every try fails, and so does letting go.
        let gone = Proxy {
            address: "127.0.0.1:1".to_owned(),
            pin: Pin::of(b"a proxy that is gone"),
            window: "fox-7".to_owned(),
            token: "ab".repeat(32),
        };
        let put = put_back(&gone, &taken, 2, Duration::from_millis(10));
        assert!(matches!(put, kept::Put::Failed(_)), "{put:?}");

        // An engine that would not end: nothing is packed, the hold is let
        // go, and the folder stays for the next host.
        let (proxy, asks) = stand_in(vec![says(200, "ok\n")]);
        assert_eq!(put_away(&proxy, &taken, false, false, &work), Folder::Left);
        assert_eq!(asked(&asks), ["POST /storage/release"]);

        // Put back: the folder has done its work.
        let (proxy, asks) = stand_in(vec![says(200, "5\n"), says(200, "ok\n")]);
        assert_eq!(
            put_away(&proxy, &taken, false, true, &work),
            Folder::Removed
        );
        assert_eq!(asked(&asks), [put_4().as_str(), "POST /storage/release"]);

        // Overtaken: the proxy would refuse it, and is not asked.
        let (proxy, asks) = stand_in(Vec::new());
        assert_eq!(put_away(&proxy, &taken, true, true, &work), Folder::Removed);
        assert!(asked(&asks).is_empty());

        // Refused as stale: nothing to keep it for.
        let (proxy, _asks) = stand_in(vec![says(409, "stale\n"), says(200, "ok\n")]);
        assert_eq!(
            put_away(&proxy, &taken, false, true, &work),
            Folder::Removed
        );
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn the_next_host_offers_the_proxy_what_was_left_behind() {
        let folder = |name: &str| {
            let (work, taken) = stored(name);
            (work, taken.version)
        };
        // Taken by the proxy: kept after all, and the folder is done with.
        let (taken, version) = folder("offer-taken");
        let (proxy, asks) = stand_in(vec![says(200, "5\n"), says(200, "ok\n")]);
        offer_back(&proxy, vec![(taken.clone(), version)]);
        assert_eq!(asked(&asks), [put_4().as_str(), "POST /storage/release"]);
        assert!(!taken.exists());

        // A newer copy was put back since: dropped.
        let (stale, version) = folder("offer-stale");
        // Another machine has the storage out, or the proxy did not
        // answer: each stays for a later host.
        let (held, _) = folder("offer-held");
        let (unheard, _) = folder("offer-unheard");
        let (proxy, asks) = stand_in(vec![
            says(409, "stale\n"),
            says(409, "held fox-9\n"),
            Canned::Drops,
        ]);
        let left = [&stale, &held, &unheard].map(|folder| (folder.clone(), version));
        offer_back(&proxy, left.to_vec());
        assert_eq!(asked(&asks).len(), 3);
        assert!(!stale.exists());
        assert!(held.exists() && unheard.exists());
        for dir in [held, unheard] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// A process group of this test's own, as the host makes one for the
    /// windows.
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
        // One that ends when asked.
        let (mut child, group) = group_running("sleep 60");
        let began = Instant::now();
        assert!(engine_ended(&mut child, group, &patience));
        assert!(began.elapsed() < Duration::from_secs(10));

        // One that does not hear the asking is killed, and so is what it
        // started.
        let patience = Patience {
            told: short,
            ..patience
        };
        let (mut child, group) = group_running("trap '' TERM; sleep 60 & wait");
        let began = Instant::now();
        assert!(engine_ended(&mut child, group, &patience));
        assert!(began.elapsed() < Duration::from_secs(10));
        assert!(!group_lives(group));

        // The windows' process ended and left the engine running in its
        // group: the group is what is waited for.
        let (mut child, group) = group_running("(trap '' TERM; sleep 60) & exit 0");
        assert!(engine_ended(&mut child, group, &patience));
        assert!(!group_lives(group));

        // And one that is still there when the patience runs out is said
        // to be.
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
        let (proxy, asks) = stand_in(vec![
            says(200, "webxy proxy\n"),
            says(407, "not the token\n"),
        ]);
        assert_eq!(proxy.meet(), Ok(()));
        let refused = proxy.meet().unwrap_err();
        assert!(refused.contains("refused the token"), "{refused}");
        assert_eq!(asked(&asks), ["GET /", "GET /"]);

        // Something else has the port: what answered `/hello` in the clear
        // once, or passes on what it is sent. It gets the start of a TLS
        // handshake, and neither the token nor the window's name.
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

        // The same proxy known by another pin is not this window's proxy.
        let (real, asks) = stand_in(vec![says(200, "webxy proxy\n")]);
        let mistaken = Proxy {
            pin: Pin::of(b"another proxy's certificate"),
            ..real
        };
        assert!(mistaken.meet().unwrap_err().contains("was told nothing"));
        assert!(asked(&asks).is_empty());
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
}
