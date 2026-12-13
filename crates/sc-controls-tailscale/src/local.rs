//! tailscaled's LocalAPI, as much of it as the tool needs: HTTP over the
//! daemon's Unix socket, a request a connection, and the IPN bus as a
//! stream of lines that says when to ask again.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::{DeserializeOwned, IgnoredAny};
use serde::Deserialize;
use serde_json::json;

use crate::net::{Account, Backend, Path, Peer, Place, Snapshot};
use crate::tool::Call;

/// tailscaled answers from memory: longer than this and it is stuck.
const ANSWER: Duration = Duration::from_secs(5);
/// More than any tailnet's status or netmap comes to.
const BODY: u64 = 64 << 20;
/// The exit nodes Tailscale resells are on a tailnet of their own.
const MULLVAD: &str = ".mullvad.ts.net";
/// What the bus is asked for: the state as it is now (2), and never the
/// machine's private keys (16).
const MASK: u32 = 2 | 16;

/// Why tailscaled didn't do what it was asked.
pub(crate) enum Refusal {
    /// 403: this user is not its operator.
    Denied,
    /// In its own words.
    Failed(String),
    /// Its socket doesn't answer.
    Down,
}

/// What the bus says.
pub(crate) enum Notice {
    /// It is being listened to.
    Up,
    /// The state, the preferences, the peers or the warnings changed.
    Changed,
    /// Where to log in.
    LoginUrl(String),
    /// Something tailscaled wants said.
    Error(String),
}

pub(crate) struct Local {
    socket: PathBuf,
}

/// A body sent in chunks, as tailscaled sends everything.
struct Chunked<R> {
    inner: R,
    left: usize,
    done: bool,
}

impl<R: BufRead> Read for Chunked<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            // The end of the chunk before, then this one's size in hex.
            let mut line = String::new();
            while line.trim().is_empty() {
                line.clear();
                if self.inner.read_line(&mut line)? == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
            }
            let size = line.trim().split(';').next().unwrap_or_default().trim();
            let size = usize::from_str_radix(size, 16)
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not a chunk"))?;
            if size == 0 {
                self.done = true;
                return Ok(0);
            }
            self.left = size;
        }
        let most = buf.len().min(self.left);
        let read = self.inner.read(&mut buf[..most])?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.left -= read;
        Ok(read)
    }
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct Status {
    backend_state: String,
    #[serde(rename = "AuthURL")]
    auth_url: String,
    health: Option<Vec<String>>,
    #[serde(rename = "MagicDNSSuffix")]
    suffix: String,
    #[serde(rename = "Self")]
    me: Option<Node>,
    peer: Option<HashMap<String, Node>>,
    user: Option<HashMap<String, User>>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct Node {
    #[serde(rename = "ID")]
    id: String,
    host_name: String,
    #[serde(rename = "DNSName")]
    dns_name: String,
    #[serde(rename = "OS")]
    os: String,
    #[serde(rename = "UserID")]
    user_id: i64,
    #[serde(rename = "TailscaleIPs")]
    ips: Option<Vec<String>>,
    online: bool,
    active: bool,
    relay: String,
    cur_addr: String,
    last_seen: String,
    exit_node_option: bool,
    location: Option<Location>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct Location {
    country: String,
    country_code: String,
    city: String,
    priority: i64,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct User {
    login_name: String,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct Prefs {
    want_running: bool,
    #[serde(rename = "ExitNodeID")]
    exit_node_id: String,
    #[serde(rename = "ExitNodeAllowLANAccess")]
    lan: bool,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct Profile {
    #[serde(rename = "ID")]
    id: String,
    name: String,
    network_profile: Option<Network>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct Network {
    #[serde(rename = "MagicDNSName")]
    magic_dns_name: String,
    domain_name: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Suggestion {
    #[serde(rename = "ID")]
    id: String,
}

/// A line of the bus: what is in it matters, not what it says.
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct Notify {
    state: Option<IgnoredAny>,
    prefs: Option<IgnoredAny>,
    net_map: Option<IgnoredAny>,
    health: Option<IgnoredAny>,
    #[serde(rename = "BrowseToURL")]
    browse_to_url: Option<String>,
    err_message: Option<String>,
}

/// The first label of a MagicDNS name, which is what a machine is called
/// on the tailnet whatever it calls itself.
fn label(address: &str) -> Option<&str> {
    address.split('.').next().filter(|label| !label.is_empty())
}

/// An RFC 3339 time as seconds since 1970. None for one before then, which
/// is how tailscaled writes "never".
fn unix(stamp: &str) -> Option<u64> {
    let number = |range: std::ops::Range<usize>| stamp.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    // Days since 1970, counted in years that start in March.
    let y = if month <= 2 { year - 1 } else { year };
    let (era, year_of_era) = (y.div_euclid(400), y.rem_euclid(400));
    let month_from_march = (month + 9) % 12;
    let day_of_year = (153 * month_from_march + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    // Its offset from UTC, when it has one, is the last six characters.
    let zone = stamp.len().checked_sub(6).and_then(|at| stamp.get(at..));
    let offset = zone.and_then(|zone| {
        let sign = match zone.as_bytes()[0] {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let part = |range: std::ops::Range<usize>| zone.get(range)?.parse::<i64>().ok();
        Some(sign * (part(1..3)? * 3600 + part(4..6)? * 60))
    });
    let at = days * 86_400 + hour * 3600 + minute * 60 + second - offset.unwrap_or(0);
    u64::try_from(at).ok().filter(|at| *at > 0)
}

fn peer(node: Node, suffix: &str, users: &HashMap<String, User>) -> Peer {
    let address = node.dns_name.trim_end_matches('.').to_string();
    let mullvad = address.ends_with(MULLVAD);
    // A machine under another tailnet's name was shared in from it.
    let ours = suffix.is_empty() || address.ends_with(&format!(".{suffix}"));
    let shared = !address.is_empty() && !ours && !mullvad;
    // Whose it is, by the name they log in with. A tagged machine is
    // nobody's: it is shared, and that is all there is to say.
    let owner = users.get(&node.user_id.to_string());
    let owner = owner.and_then(|user| user.login_name.split('@').next());
    let owner = owner.filter(|owner| *owner != "tagged-devices");
    let path = match (node.online && node.active, &*node.cur_addr, &*node.relay) {
        (false, ..) | (true, "", "") => Path::Idle,
        (true, "", relay) => Path::Relay(relay.into()),
        (true, ..) => Path::Direct,
    };
    let ips = node.ips.unwrap_or_default();
    Peer {
        name: label(&address).unwrap_or(&node.host_name).into(),
        address,
        id: node.id,
        os: node.os,
        online: node.online,
        path,
        seen: unix(&node.last_seen).filter(|_| !node.online),
        ip: ips.into_iter().find(|ip| !ip.contains(':')),
        exit: node.exit_node_option,
        place: node.location.filter(|_| mullvad).map(|place| Place {
            country: place.country,
            code: place.country_code,
            city: place.city,
            priority: place.priority,
        }),
        owner: shared.then(|| owner.unwrap_or_default().into()),
    }
}

impl Local {
    pub fn new(socket: PathBuf) -> Local {
        Local { socket }
    }

    /// There is a Tailscale on this machine, running or not: its socket or
    /// the directory it goes in, its unit, or its command. A service's
    /// `PATH` is a short one, so the usual places are looked in as well.
    pub fn installed(&self) -> bool {
        const UNITS: [&str; 3] = [
            "/etc/systemd/system/tailscaled.service",
            "/usr/lib/systemd/system/tailscaled.service",
            "/lib/systemd/system/tailscaled.service",
        ];
        const BINS: [&str; 4] = [
            "/run/current-system/sw/bin",
            "/usr/bin",
            "/usr/sbin",
            "/usr/local/bin",
        ];
        let path = std::env::var_os("PATH").unwrap_or_default();
        let mut dirs = std::env::split_paths(&path).chain(BINS.map(PathBuf::from));
        self.socket.parent().is_some_and(|dir| dir.is_dir())
            || UNITS.iter().any(|unit| std::path::Path::new(unit).exists())
            || dirs.any(|dir| dir.join("tailscale").is_file() || dir.join("tailscaled").is_file())
    }

    /// Asks, and hands back the status and the body still to be read.
    fn ask(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        patience: Option<Duration>,
    ) -> io::Result<(u16, Box<dyn BufRead>)> {
        let mut stream = UnixStream::connect(&self.socket)?;
        stream.set_read_timeout(Some(ANSWER))?;
        stream.set_write_timeout(Some(ANSWER))?;
        let sent = body.unwrap_or_default();
        // tailscaled answers only to its own name, and only with the header
        // a web page can't send.
        let mut request = format!(
            "{method} /localapi/v0/{path} HTTP/1.1\r\nHost: local-tailscaled.sock\r\n\
             Sec-Tailscale: localapi\r\nConnection: close\r\nContent-Length: {}\r\n",
            sent.len()
        );
        if body.is_some() {
            request.push_str("Content-Type: application/json\r\n");
        }
        request.push_str("\r\n");
        request.push_str(sent);
        stream.write_all(request.as_bytes())?;

        let mut reader = BufReader::new(stream);
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "not HTTP");
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let status = line.split(' ').nth(1).and_then(|code| code.parse().ok());
        let status: u16 = status.ok_or_else(bad)?;
        let (mut chunked, mut length) = (false, None);
        loop {
            line.clear();
            if reader.read_line(&mut line)? == 0 {
                return Err(bad());
            }
            let Some((name, value)) = line.trim().split_once(':') else {
                break;
            };
            match name.to_ascii_lowercase().as_str() {
                "transfer-encoding" => chunked = value.to_ascii_lowercase().contains("chunked"),
                "content-length" => length = value.trim().parse::<u64>().ok(),
                _ => {}
            }
        }
        // The headers came in time: what follows may take as long as asked.
        reader.get_ref().set_read_timeout(patience)?;
        let body: Box<dyn BufRead> = match (chunked, length) {
            (true, _) => Box::new(BufReader::new(Chunked {
                inner: reader,
                left: 0,
                done: false,
            })),
            (false, Some(length)) => Box::new(reader.take(length)),
            (false, None) => Box::new(reader),
        };
        Ok((status, body))
    }

    /// One request, and all of its answer.
    fn request(&self, method: &str, path: &str, body: Option<&str>) -> Result<Vec<u8>, Refusal> {
        let (status, reader) = self
            .ask(method, path, body, Some(ANSWER))
            .map_err(|_| Refusal::Down)?;
        let mut answer = Vec::new();
        let read = reader.take(BODY).read_to_end(&mut answer);
        match (status, read) {
            (_, Err(_)) => Err(Refusal::Down),
            (200..=299, Ok(_)) => Ok(answer),
            (403, Ok(_)) => Err(Refusal::Denied),
            (_, Ok(_)) => {
                let text = String::from_utf8_lossy(&answer);
                Err(Refusal::Failed(
                    text.lines().next().unwrap_or_default().into(),
                ))
            }
        }
    }

    fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, Refusal> {
        let answer = self.request("GET", path, None)?;
        serde_json::from_slice(&answer).map_err(|e| Refusal::Failed(e.to_string()))
    }

    /// Everything the tool shows, and the link of a login that is waiting.
    /// `rows` is false when nobody is looking at them: what only they need
    /// is then not asked for.
    pub fn read(&self, rows: bool) -> Result<(Snapshot, Option<String>), Refusal> {
        let status: Status = self.get("status")?;
        let prefs: Prefs = self.get("prefs")?;
        let users = status.user.unwrap_or_default();
        let peers = status.peer.unwrap_or_default().into_values();
        let mut peers: Vec<Peer> = peers
            .map(|node| peer(node, &status.suffix, &users))
            .collect();
        peers.sort_by(|a, b| a.id.cmp(&b.id));
        let me = status.me.unwrap_or_default();
        let name = label(&me.dns_name).unwrap_or(&me.host_name).to_string();
        let state = Backend::named(&status.backend_state);
        let mut snapshot = Snapshot {
            state,
            want: prefs.want_running,
            name,
            at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| since.as_secs()),
            peers,
            exit: Some(prefs.exit_node_id).filter(|id| !id.is_empty()),
            lan: prefs.lan,
            health: status.health.unwrap_or_default(),
            ..Snapshot::default()
        };
        if rows && state == Backend::Running {
            // Neither is worth failing for: a user who isn't the operator
            // may not read the profiles at all.
            if snapshot.peers.iter().any(|p| p.exit && p.place.is_none()) {
                let suggested = self.get::<Suggestion>("suggest-exit-node").ok();
                snapshot.suggested = suggested.map(|s| s.id).filter(|id| !id.is_empty());
            }
            let profiles = self.get::<Vec<Profile>>("profiles/").unwrap_or_default();
            let current = self.get::<Profile>("profiles/current").ok();
            snapshot.account = current.map(|p| p.id).filter(|id| !id.is_empty());
            snapshot.accounts = profiles
                .into_iter()
                .filter(|p| !p.id.is_empty())
                .map(|p| {
                    let network = p.network_profile.unwrap_or_default();
                    let tailnet = match network.magic_dns_name.is_empty() {
                        true => network.domain_name,
                        false => network.magic_dns_name,
                    };
                    Account {
                        id: p.id,
                        name: p.name,
                        tailnet,
                    }
                })
                .collect();
        }
        Ok((
            snapshot,
            Some(status.auth_url).filter(|url| !url.is_empty()),
        ))
    }

    pub fn call(&self, call: &Call) -> Result<(), Refusal> {
        let patch = |prefs: serde_json::Value| ("PATCH", "prefs".to_string(), Some(prefs));
        let (method, path, body) = match call {
            Call::Want(on) => patch(json!({"WantRunning": on, "WantRunningSet": true})),
            // One exit node by its id: not by address, and not whichever
            // tailscaled likes best.
            Call::ExitNode(id) => patch(json!({
                "ExitNodeID": id, "ExitNodeIDSet": true,
                "ExitNodeIP": "", "ExitNodeIPSet": true,
                "AutoExitNode": "", "AutoExitNodeSet": true,
            })),
            Call::Lan(allow) => patch(json!({
                "ExitNodeAllowLANAccess": allow, "ExitNodeAllowLANAccessSet": true,
            })),
            Call::Login => ("POST", "login-interactive".to_string(), None),
            Call::Logout => ("POST", "logout".to_string(), None),
            Call::Switch(id) => {
                if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
                    return Err(Refusal::Failed("no such profile".into()));
                }
                ("POST", format!("profiles/{id}"), None)
            }
        };
        let body = body.map(|body| body.to_string());
        self.request(method, &path, body.as_deref()).map(|_| ())
    }

    /// Listens to the IPN bus for as long as it lasts, which is as long as
    /// tailscaled runs. `on` is false when nobody wants to hear any more.
    pub fn listen(&self, mut on: impl FnMut(Notice) -> bool) -> io::Result<()> {
        let path = format!("watch-ipn-bus?mask={MASK}");
        let (status, mut reader) = self.ask("GET", &path, None, None)?;
        if status != 200 || !on(Notice::Up) {
            return Ok(());
        }
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = (&mut reader).take(BODY).read_until(b'\n', &mut line)?;
            if read == 0 || !line.ends_with(b"\n") {
                return Ok(());
            }
            let Ok(notify) = serde_json::from_slice::<Notify>(&line) else {
                continue;
            };
            let changed = notify.state.is_some()
                || notify.prefs.is_some()
                || notify.net_map.is_some()
                || notify.health.is_some();
            let notices = [
                notify.browse_to_url.map(Notice::LoginUrl),
                notify.err_message.map(Notice::Error),
                changed.then_some(Notice::Changed),
            ];
            for notice in notices.into_iter().flatten() {
                if !on(notice) {
                    return Ok(());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chunked_body_is_read_as_one() {
        let wire = "5\r\nhello\r\n1;ext=1\r\n \r\n6\r\nthere\n\r\n0\r\n\r\n";
        let mut body = String::new();
        let mut chunked = Chunked {
            inner: wire.as_bytes(),
            left: 0,
            done: false,
        };
        chunked.read_to_string(&mut body).unwrap();
        assert_eq!(body, "hello there\n");
        // One cut short is an error, not an end.
        let mut cut = Chunked {
            inner: "5\r\nhel".as_bytes(),
            left: 0,
            done: false,
        };
        assert!(cut.read_to_string(&mut String::new()).is_err());
    }

    #[test]
    fn times_are_seconds_since_1970_and_year_one_is_never() {
        assert_eq!(unix("1970-01-01T00:00:01Z"), Some(1));
        assert_eq!(unix("2026-12-12T22:52:33Z"), Some(1_797_115_953));
        assert_eq!(unix("2026-12-12T22:52:33.123456789Z"), Some(1_797_115_953));
        assert_eq!(unix("2026-12-12T23:52:33+01:00"), Some(1_797_115_953));
        assert_eq!(unix("2024-02-29T12:00:00-08:00"), Some(1_709_236_800));
        assert_eq!(unix("0001-01-01T00:00:00Z"), None);
        assert_eq!(unix(""), None);
    }

    fn node(json: serde_json::Value) -> Peer {
        let user = |id: &str, login: &str| {
            let login_name = login.into();
            (id.to_string(), User { login_name })
        };
        let users = HashMap::from([user("7", "ingrid@example.com"), user("8", "tagged-devices")]);
        peer(
            serde_json::from_value(json).unwrap(),
            "tail3f2a.ts.net",
            &users,
        )
    }

    #[test]
    fn a_peer_is_named_by_its_dns_label_and_reached_as_tailscaled_says() {
        let fox = node(json!({
            "ID": "nFx1", "HostName": "Fox Mulder's Laptop", "DNSName": "fox.tail3f2a.ts.net.",
            "OS": "linux", "UserID": 7, "TailscaleIPs": ["fd7a:115c::1", "100.101.7.12"],
            "Online": true, "Active": true, "CurAddr": "192.168.1.4:41641", "Relay": "fra",
            "LastSeen": "0001-01-01T00:00:00Z", "ExitNodeOption": true,
            "Location": null, "PeerAPIURL": ["http://100.101.7.12:1234"],
        }));
        assert_eq!(
            (fox.name.as_str(), fox.address.as_str()),
            ("fox", "fox.tail3f2a.ts.net")
        );
        assert_eq!(fox.ip.as_deref(), Some("100.101.7.12"));
        assert_eq!(
            (fox.path.clone(), fox.exit, fox.seen),
            (Path::Direct, true, None)
        );
        // On its own tailnet it is nobody's to name.
        assert_eq!(fox.owner, None);

        let relayed = node(json!({"DNSName": "meow.tail3f2a.ts.net.", "Online": true,
            "Active": true, "CurAddr": "", "Relay": "fra"}));
        assert_eq!(relayed.path, Path::Relay("fra".into()));
        let idle = node(json!({"DNSName": "pixel.tail3f2a.ts.net.", "Online": true,
            "Active": false, "Relay": "fra"}));
        assert_eq!(idle.path, Path::Idle);
        let gone = node(json!({"HostName": "nas", "DNSName": "", "Online": false,
            "LastSeen": "2026-12-09T10:00:00Z", "TailscaleIPs": null}));
        assert_eq!((gone.name.as_str(), gone.ip.as_deref()), ("nas", None));
        assert!(gone.seen.is_some());
    }

    #[test]
    fn a_shared_machine_has_an_owner_and_one_of_mullvad_s_a_place() {
        let shared = node(json!({"DNSName": "ingrid-mbp.tail9c1d.ts.net.", "UserID": 7}));
        assert_eq!(shared.owner.as_deref(), Some("ingrid"));
        let tagged = node(json!({"DNSName": "ci.tail9c1d.ts.net.", "UserID": 8}));
        assert_eq!(tagged.owner.as_deref(), Some(""));
        assert_eq!(shared.place, None);
        let oslo = node(json!({
            "DNSName": "no-osl-wg-003.mullvad.ts.net.", "ExitNodeOption": true, "UserID": 7,
            "Location": {"Country": "Norway", "CountryCode": "NO", "City": "Oslo",
                         "CityCode": "OSL", "Latitude": 59.9, "Priority": 90},
        }));
        assert_eq!(oslo.owner, None);
        let place = oslo.place.unwrap();
        assert_eq!(
            (place.code.as_str(), place.city.as_str(), place.priority),
            ("NO", "Oslo", 90)
        );
        // A place on a machine of one's own is only where it is.
        let home = node(json!({"DNSName": "fox.tail3f2a.ts.net.",
            "Location": {"Country": "Norway", "CountryCode": "NO", "City": "Oslo"}}));
        assert_eq!(home.place, None);
    }
}
