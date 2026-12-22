//! Reaching the profile's `webxy-proxy` on this machine: where it listens,
//! its token and authority, starting it when it is not running, and having
//! it show that it is the one.
//!
//! The proxy's own rules for its folder, its token and its `/hello` are
//! repeated here (`crates/webxy-proxy`: `store.rs`, `secret.rs`), so that
//! the plugin does not link the proxy.

use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use aws_lc_rs::{hmac, rand};
use serde_json::Value;

const TOKEN: &str = "token";
const CERT: &str = "ca.pem";
const LOG: &str = "proxy.log";
/// How long a proxy this starts may take to listen.
const START: Duration = Duration::from_secs(5);
/// How long a listener on this machine may take over one answer.
const PATIENCE: Duration = Duration::from_secs(5);

/// The plugin's `settings` in the server's init.lua.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub listen: SocketAddr,
    pub profile: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            listen: SocketAddr::from(([127, 0, 0, 1], 7298)),
            profile: "default".to_owned(),
        }
    }
}

/// A profile's name as the proxy takes it: letters, digits, `-`, `_`.
fn profile_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Settings {
    /// The settings a server's hello gave. A mistake is said, not passed
    /// over: the proxy would turn it down later, at a block's first window.
    pub fn from(given: Option<&Value>) -> Result<Settings, String> {
        let mut settings = Settings::default();
        let members = match given {
            None | Some(Value::Null) => return Ok(settings),
            Some(Value::Object(members)) => members,
            Some(_) => return Err("the settings must be a table".to_owned()),
        };
        for (name, value) in members {
            let text = value
                .as_str()
                .ok_or_else(|| format!("the setting {name} must be a string"))?;
            match name.as_str() {
                "listen" => {
                    settings.listen = text.parse().map_err(|_| {
                        format!("the setting listen: {text} is not ADDRESS:PORT, as 127.0.0.1:7298")
                    })?;
                }
                "profile" => {
                    if !profile_ok(text) {
                        return Err(format!(
                            "the setting profile: {text} is not letters, digits, - and _"
                        ));
                    }
                    settings.profile = text.to_owned();
                }
                other => {
                    return Err(format!(
                        "unknown setting {other}: there are listen and profile"
                    ))
                }
            }
        }
        Ok(settings)
    }

    /// Where a window on this machine reaches the proxy: loopback when it
    /// listens on every address.
    pub fn address(&self) -> SocketAddr {
        let ip = match self.listen.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
            ip => ip,
        };
        SocketAddr::new(ip, self.listen.port())
    }
}

/// What a window needs to use the proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reach {
    pub address: String,
    pub token: String,
    pub ca_pem: String,
    pub profile: String,
}

/// The proxy's state folder, by its own rule.
fn state_dir_from(xdg: Option<OsString>, home: Option<OsString>) -> PathBuf {
    let base = xdg
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home.map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("webxy")
}

/// The plugin has the server's environment, and the proxy it starts has the
/// plugin's, so both mean the same folder.
pub fn state_dir() -> PathBuf {
    state_dir_from(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
}

/// A secret as the proxy keeps it: 64 lowercase hex digits, and a line end.
fn token(text: &str) -> Option<String> {
    let text = text.trim_end_matches(['\n', '\r']);
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    (text.len() == 64 && text.bytes().all(hex)).then(|| text.to_owned())
}

/// What only a holder of the token can say of a nonce.
fn proof(token: &str, nonce: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, token.as_bytes());
    hmac::sign(&key, nonce.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Letters and digits made from random bytes.
fn nonce_from(random: &[u8]) -> String {
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    random
        .iter()
        .map(|byte| LETTERS[usize::from(*byte) % LETTERS.len()] as char)
        .collect()
}

fn nonce() -> Result<String, String> {
    let mut random = [0u8; 32];
    rand::fill(&mut random).map_err(|_| "no random bytes".to_owned())?;
    Ok(nonce_from(&random))
}

/// The request for the proxy's own `/hello`, in proxy form. It carries no
/// secret, so it may go to whatever listens.
fn asked(nonce: &str) -> String {
    format!(
        "GET http://webxy.proxy/hello?nonce={nonce} HTTP/1.1\r\nHost: webxy.proxy\r\n\
         X-Webxy: 1\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
    )
}

/// The status and body of an answer read to its end.
fn parse(raw: &[u8]) -> Result<(u16, Vec<u8>), &'static str> {
    const NOT: &str = "is not a webxy proxy";
    const CUT: &str = "the answer was cut short";
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or(NOT)?;
    let head = std::str::from_utf8(&raw[..end]).map_err(|_| NOT)?;
    let mut lines = head.split("\r\n");
    let line = lines.next().ok_or(NOT)?;
    if !line.starts_with("HTTP/1.") {
        return Err(NOT);
    }
    let status = line
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or(NOT)?;
    let headers: Vec<(&str, &str)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim(), v.trim()))
        .collect();
    let named = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| *v)
    };
    let rest = &raw[end + 4..];
    let body = if named("transfer-encoding").is_some_and(|v| v.contains("chunked")) {
        unchunk(rest).ok_or(CUT)?
    } else {
        let length: usize = named("content-length")
            .ok_or("the answer does not say how long it is")?
            .parse()
            .map_err(|_| NOT)?;
        if rest.len() != length {
            return Err(CUT);
        }
        rest.to_vec()
    };
    Ok((status, body))
}

fn unchunk(mut rest: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let end = rest.windows(2).position(|w| w == b"\r\n")?;
        let size = std::str::from_utf8(&rest[..end]).ok()?;
        let size = usize::from_str_radix(size.split(';').next()?.trim(), 16).ok()?;
        rest = rest.get(end + 2..)?;
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(rest.get(..size)?);
        rest = rest.get(size.checked_add(2)?..)?;
    }
}

/// Whether an answer to `/hello` is the proxy's that holds the token.
fn proven(raw: &[u8], token: &str, nonce: &str) -> bool {
    match parse(raw) {
        Ok((200, body)) => String::from_utf8_lossy(&body).trim() == proof(token, nonce),
        _ => false,
    }
}

/// Has whatever listens at the address show that it knows the token.
fn hello(address: SocketAddr, token: &str) -> Result<(), String> {
    let other = || {
        format!(
            "something else is listening on {address}: it does not know the proxy's token. \
             Stop it, or give the plugin another address with settings = {{ listen = \"127.0.0.1:PORT\" }}"
        )
    };
    let nonce = nonce()?;
    let mut stream =
        TcpStream::connect_timeout(&address, PATIENCE).map_err(|e| format!("{address}: {e}"))?;
    let _ = stream.set_read_timeout(Some(PATIENCE));
    let _ = stream.set_write_timeout(Some(PATIENCE));
    stream
        .write_all(asked(&nonce).as_bytes())
        .map_err(|_| other())?;
    let mut raw = Vec::new();
    // No proof is longer than this; what sends more is not the proxy.
    let _ = stream.take(64 * 1024).read_to_end(&mut raw);
    if proven(&raw, token, &nonce) {
        Ok(())
    } else {
        Err(other())
    }
}

fn listening(address: SocketAddr) -> bool {
    TcpStream::connect_timeout(&address, Duration::from_millis(500)).is_ok()
}

/// The proxy's program: the one beside this one, else the one on `PATH`.
fn program() -> PathBuf {
    std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name("webxy-proxy"))
        .filter(|path| path.exists())
        .unwrap_or_else(|| PathBuf::from("webxy-proxy"))
}

/// Starts the proxy and leaves it running, in a process group of its own,
/// for the windows that come after.
fn start(settings: &Settings, log_dir: &Path) -> Result<(), String> {
    let program = program();
    let log = log_dir.join(LOG);
    let to = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&log)
        .map_err(|e| format!("{}: {e}", log.display()))?;
    let out = to
        .try_clone()
        .map_err(|e| format!("{}: {e}", log.display()))?;
    let mut child = Command::new(&program)
        .arg("--listen")
        .arg(settings.listen.to_string())
        .arg("--profile")
        .arg(&settings.profile)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(to)
        .process_group(0)
        .spawn()
        .map_err(|e| {
            format!(
                "starting the proxy, {}: {e}. It is looked for beside webxy-block, then on the server's PATH",
                program.display()
            )
        })?;
    let (sender, ended) = std::sync::mpsc::channel();
    // Waited for, so that a proxy that ends is not left a zombie.
    std::thread::spawn(move || {
        let _ = sender.send(child.wait());
    });
    let address = settings.address();
    let until = Instant::now() + START;
    while Instant::now() < until {
        if listening(address) {
            return Ok(());
        }
        if let Ok(status) = ended.recv_timeout(Duration::from_millis(50)) {
            let how = status.map_or_else(|e| e.to_string(), |s| s.to_string());
            return Err(format!(
                "{} ended at once ({how}); see {}",
                program.display(),
                log.display()
            ));
        }
    }
    Err(format!(
        "{} was started and does not listen on {address} after {} seconds; see {}",
        program.display(),
        START.as_secs(),
        log.display()
    ))
}

/// Makes sure the proxy runs and is the real one, and says how a window
/// reaches it. May take seconds: not for the thread that reads the pipe.
pub fn reach(settings: &Settings, log_dir: &Path) -> Result<Reach, String> {
    let address = settings.address();
    if !listening(address) {
        start(settings, log_dir)?;
    }
    let dir = state_dir();
    let path = dir.join(TOKEN);
    let token = fs::read_to_string(&path)
        .map_err(|e| e.to_string())
        .and_then(|text| token(&text).ok_or_else(|| "it is not 64 lowercase hex digits".to_owned()))
        .map_err(|why| {
            format!(
                "the proxy's token at {}: {why}. The proxy on {address} keeps its state elsewhere, \
                 or something else listens there",
                path.display()
            )
        })?;
    hello(address, &token)?;
    let path = dir.join(CERT);
    let ca_pem = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !ca_pem.contains("-----BEGIN CERTIFICATE-----") {
        return Err(format!("{} holds no certificate", path.display()));
    }
    Ok(Reach {
        address: address.to_string(),
        token,
        ca_pem,
        profile: settings.profile.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::net::TcpListener;

    #[test]
    fn settings_left_out_are_the_proxys_own_defaults() {
        for given in [None, Some(Value::Null), Some(json!({}))] {
            let settings = Settings::from(given.as_ref()).unwrap();
            assert_eq!(settings.listen.to_string(), "127.0.0.1:7298");
            assert_eq!(settings.profile, "default");
        }
    }

    #[test]
    fn settings_give_where_the_proxy_listens_and_its_profile() {
        let given = json!({"listen": "127.0.0.1:17611", "profile": "work_2"});
        let settings = Settings::from(Some(&given)).unwrap();
        assert_eq!(settings.listen.to_string(), "127.0.0.1:17611");
        assert_eq!(settings.address().to_string(), "127.0.0.1:17611");
        assert_eq!(settings.profile, "work_2");
    }

    #[test]
    fn a_setting_the_proxy_would_turn_down_is_said() {
        let refused = |given: Value| Settings::from(Some(&given)).unwrap_err();
        assert_eq!(
            refused(json!({"listen": "localhost"})),
            "the setting listen: localhost is not ADDRESS:PORT, as 127.0.0.1:7298"
        );
        assert_eq!(
            refused(json!({"listen": 7298})),
            "the setting listen must be a string"
        );
        assert_eq!(
            refused(json!({"profile": "a/b"})),
            "the setting profile: a/b is not letters, digits, - and _"
        );
        assert!(Settings::from(Some(&json!({"profile": ""}))).is_err());
        assert!(Settings::from(Some(&json!({"profile": "a".repeat(65)}))).is_err());
        assert_eq!(
            refused(json!({"port": "1"})),
            "unknown setting port: there are listen and profile"
        );
        assert_eq!(refused(json!([1])), "the settings must be a table");
    }

    #[test]
    fn a_proxy_on_every_address_is_reached_on_loopback() {
        let at = |listen: &str| {
            Settings::from(Some(&json!({"listen": listen})))
                .unwrap()
                .address()
                .to_string()
        };
        assert_eq!(at("0.0.0.0:7298"), "127.0.0.1:7298");
        assert_eq!(at("[::]:7298"), "[::1]:7298");
        assert_eq!(at("100.64.0.7:7298"), "100.64.0.7:7298");
    }

    #[test]
    fn the_state_folder_is_the_proxys() {
        let dir = |xdg: Option<&str>, home: Option<&str>| {
            state_dir_from(xdg.map(OsString::from), home.map(OsString::from))
        };
        assert_eq!(
            dir(Some("/x/state"), Some("/home/a")),
            PathBuf::from("/x/state/webxy")
        );
        assert_eq!(
            dir(None, Some("/home/a")),
            PathBuf::from("/home/a/.local/state/webxy")
        );
        assert_eq!(
            dir(Some("relative"), Some("/home/a")),
            PathBuf::from("/home/a/.local/state/webxy")
        );
        assert_eq!(dir(None, None), PathBuf::from("./webxy"));
    }

    #[test]
    fn a_token_is_64_lowercase_hex_digits_and_a_line_end() {
        let hex = "0123456789abcdef".repeat(4);
        assert_eq!(token(&hex), Some(hex.clone()));
        assert_eq!(token(&format!("{hex}\n")), Some(hex.clone()));
        assert_eq!(token(&hex.to_uppercase()), None);
        assert_eq!(token(&hex[1..]), None);
        assert_eq!(token(&format!(" {hex}")), None);
        assert_eq!(token(""), None);
    }

    #[test]
    fn the_proof_is_the_hmac_of_the_nonce_under_the_token() {
        // RFC 4231, test case 2.
        assert_eq!(
            proof("Jefe", "what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn hello_is_asked_in_proxy_form_with_a_nonce_of_letters_and_digits_and_no_secret() {
        let nonce = nonce_from(&(0..=255).collect::<Vec<u8>>()[..64]);
        assert_eq!(nonce.len(), 64);
        assert!(nonce.chars().all(|c| c.is_ascii_alphanumeric()));
        let random = super::nonce().unwrap();
        assert_eq!(random.len(), 32);
        assert!(random.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(random, super::nonce().unwrap());
        let asked = asked("abc");
        assert!(asked.starts_with("GET http://webxy.proxy/hello?nonce=abc HTTP/1.1\r\n"));
        assert!(asked.contains("\r\nHost: webxy.proxy\r\n"));
        assert!(asked.contains("\r\nX-Webxy: 1\r\n"));
        assert!(asked.ends_with("\r\n\r\n"));
        assert!(!asked.to_ascii_lowercase().contains("authorization"));
    }

    #[test]
    fn an_answer_is_read_whole_or_in_chunks_and_not_when_cut_short() {
        let whole = parse(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nab\r\ncd").unwrap();
        assert_eq!(whole, (200, b"ab\r\ncd".to_vec()));
        let chunks = parse(
            b"HTTP/1.1 409 Conflict\r\ntransfer-encoding: chunked\r\n\r\n5\r\nheld \r\n3\r\nfox\r\n0\r\n\r\n",
        )
        .unwrap();
        assert_eq!(chunks, (409, b"held fox".to_vec()));
        assert!(parse(b"SSH-2.0-OpenSSH").is_err());
        assert!(parse(b"SSH-2.0-OpenSSH\r\n\r\n").is_err());
        assert!(parse(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc").is_err());
        assert!(parse(b"HTTP/1.1 200 OK\r\n\r\nabc").is_err());
        assert!(parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhel").is_err());
    }

    #[test]
    fn only_the_tokens_proof_of_the_nonce_with_a_200_is_the_proxy() {
        let token = "a".repeat(64);
        let answer = |status: &str, body: &str| {
            format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .into_bytes()
        };
        let right = proof(&token, "nonce");
        assert!(proven(&answer("200 OK", &right), &token, "nonce"));
        assert!(proven(
            &answer("200 OK", &format!("{right}\n")),
            &token,
            "nonce"
        ));
        assert!(!proven(
            &answer("407 Proxy Authentication Required", &right),
            &token,
            "nonce"
        ));
        assert!(!proven(
            &answer("200 OK", &proof(&token, "other")),
            &token,
            "nonce"
        ));
        assert!(!proven(
            &answer("200 OK", &proof(&"b".repeat(64), "nonce")),
            &token,
            "nonce"
        ));
        assert!(!proven(&answer("200 OK", ""), &token, "nonce"));
        assert!(!proven(b"hello", &token, "nonce"));
    }

    #[test]
    fn a_listener_that_is_not_the_proxy_is_named_as_something_else() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let served = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut asked = [0u8; 1024];
            let _ = stream.read(&mut asked);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi");
        });
        let why = hello(address, &"a".repeat(64)).unwrap_err();
        assert!(
            why.starts_with(&format!("something else is listening on {address}")),
            "{why}"
        );
        served.join().unwrap();
    }

    #[test]
    fn a_listener_that_proves_the_token_is_the_proxy() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let token = "c".repeat(64);
        let knows = token.clone();
        let served = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut asked = [0u8; 1024];
            let n = stream.read(&mut asked).unwrap();
            let asked = String::from_utf8_lossy(&asked[..n]).into_owned();
            let nonce = asked
                .split("nonce=")
                .nth(1)
                .and_then(|rest| rest.split(' ').next())
                .unwrap();
            let body = proof(&knows, nonce);
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(answer.as_bytes()).unwrap();
        });
        assert_eq!(hello(address, &token), Ok(()));
        served.join().unwrap();
    }
}
