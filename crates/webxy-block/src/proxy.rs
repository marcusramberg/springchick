//! Reaching the profile's `webxy-proxy` on this machine: where it listens,
//! its token, its pin and its authority, and starting it when it is not
//! running.
//!
//! The plugin says nothing to what listens there. A window is given the
//! pin of the proxy's own certificate with the token, both from the
//! proxy's folder, and says the token only to what answers with that
//! certificate: something else that has the port is told nothing.
//!
//! The proxy's own rules for its folder, its token and its pin are
//! repeated here (`crates/webxy-proxy`: `store.rs`, `secret.rs`,
//! `door.rs`), so that the plugin does not link the proxy.

use std::ffi::OsString;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

const TOKEN: &str = "token";
const PIN: &str = "pin";
const CERT: &str = "ca.pem";
const LOG: &str = "proxy.log";
/// How long a proxy this starts may take to listen.
const START: Duration = Duration::from_secs(5);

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
    /// The SHA-256 of the proxy's own certificate.
    pub pin: String,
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

/// A token or a pin as the proxy keeps it: 64 lowercase hex digits, and a
/// line end.
fn hex64(text: &str) -> Option<String> {
    let text = text.trim_end_matches(['\n', '\r']);
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    (text.len() == 64 && text.bytes().all(hex)).then(|| text.to_owned())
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

/// Makes sure something listens where the proxy does, and says how a
/// window reaches the proxy and knows it. May take seconds: not for the
/// thread that reads the pipe.
pub fn reach(settings: &Settings, log_dir: &Path) -> Result<Reach, String> {
    let address = settings.address();
    if !listening(address) {
        start(settings, log_dir)?;
    }
    let dir = state_dir();
    let kept = |name: &str, what: &str| {
        let path = dir.join(name);
        fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|text| {
                hex64(&text).ok_or_else(|| "it is not 64 lowercase hex digits".to_owned())
            })
            .map_err(|why| {
                format!(
                    "the proxy's {what} at {}: {why}. The proxy on {address} keeps its state \
                     elsewhere, is older than this plugin, or something else listens there",
                    path.display()
                )
            })
    };
    let token = kept(TOKEN, "token")?;
    let pin = kept(PIN, "pin")?;
    let path = dir.join(CERT);
    let ca_pem = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !ca_pem.contains("-----BEGIN CERTIFICATE-----") {
        return Err(format!("{} holds no certificate", path.display()));
    }
    Ok(Reach {
        address: address.to_string(),
        token,
        pin,
        ca_pem,
        profile: settings.profile.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
    fn a_token_and_a_pin_are_64_lowercase_hex_digits_and_a_line_end() {
        let hex = "0123456789abcdef".repeat(4);
        assert_eq!(hex64(&hex), Some(hex.clone()));
        assert_eq!(hex64(&format!("{hex}\n")), Some(hex.clone()));
        assert_eq!(hex64(&hex.to_uppercase()), None);
        assert_eq!(hex64(&hex[1..]), None);
        assert_eq!(hex64(&format!(" {hex}")), None);
        assert_eq!(hex64(""), None);
    }
}
