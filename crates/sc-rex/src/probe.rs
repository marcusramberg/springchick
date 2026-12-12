//! Which servers a search asks, where, and what it keeps of their answers
//! from one search to the next. Pure: the caller dials and reads the clock.
//!
//! A machine that turned out to be no Rex server is left alone for
//! [`OTHER`], one that did not answer in time for [`SILENT`]. One that
//! answered as a server is asked straight away on every search, at the
//! endpoint that answered, for [`SERVER`] after it last did. Hosts the
//! config names are asked every time.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::time::{Duration, Instant};

use crate::io::Error;
use crate::tailnet::{self, Peer};

/// How long a machine where something else answered is left alone.
pub const OTHER: Duration = Duration::from_secs(60 * 60);

/// How long a machine that did not answer in time is left alone.
pub const SILENT: Duration = Duration::from_secs(5 * 60);

/// How long a server is asked on every search after it last answered as one.
pub const SERVER: Duration = Duration::from_secs(24 * 60 * 60);

/// A machine to ask.
#[derive(Debug, Clone, PartialEq)]
pub struct Server {
    /// What to call it.
    pub label: String,
    /// Where a server could answer, in the order to try them.
    pub endpoints: Vec<String>,
    /// Asked on every search: this machine's own, or one the config names.
    pub always: bool,
}

/// What an endpoint answered.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Server,
    /// A Rex server that does not let us in, and why.
    Refused(String),
    /// Something that is not a Rex server, or nothing listening.
    Other,
    /// Nothing in time.
    Silent,
}

impl Answer {
    /// What a failed attempt to ask a server says of it.
    pub fn of(e: &Error) -> Answer {
        match e {
            Error::Refused(why) => Answer::Refused(why.clone()),
            Error::Rpc(e) if matches!(e.status, 401 | 403) => {
                Answer::Refused(format!("{}: {}", e.code, e.message))
            }
            Error::Rpc(_) => Answer::Server,
            Error::Closed(1008, why) => Answer::Refused(why.clone()),
            Error::Io(e) => match e.kind() {
                ErrorKind::ConnectionRefused
                | ErrorKind::ConnectionReset
                | ErrorKind::ConnectionAborted
                | ErrorKind::InvalidData
                | ErrorKind::InvalidInput
                | ErrorKind::UnexpectedEof => Answer::Other,
                _ => Answer::Silent,
            },
            Error::Protocol(_) | Error::Rejected(_) | Error::Closed(..) => Answer::Other,
        }
    }

    fn is_server(&self) -> bool {
        matches!(self, Answer::Server | Answer::Refused(_))
    }
}

struct Kept {
    answer: Answer,
    at: Instant,
    /// When it last answered as a Rex server.
    server: Option<Instant>,
}

/// What each endpoint answered, by endpoint.
#[derive(Default)]
pub struct Memory {
    kept: HashMap<String, Kept>,
}

impl Memory {
    /// The endpoints of `server` to ask now, in order: one that answered as a
    /// server first, and none where something else or nothing answered
    /// lately, unless it is asked [`Server::always`].
    pub fn endpoints(&self, server: &Server, now: Instant) -> Vec<String> {
        let since = |at: Instant| now.saturating_duration_since(at);
        let known = |endpoint: &String| self.is_server(endpoint, now);
        let ask = |endpoint: &&String| {
            let Some(kept) = self.kept.get(*endpoint) else {
                return true;
            };
            server.always
                || known(endpoint)
                || match kept.answer {
                    Answer::Other => since(kept.at) >= OTHER,
                    Answer::Silent => since(kept.at) >= SILENT,
                    Answer::Server | Answer::Refused(_) => true,
                }
        };
        let mut endpoints: Vec<String> = server.endpoints.iter().filter(ask).cloned().collect();
        endpoints.sort_by_key(|e| !known(e));
        endpoints
    }

    /// Whether `endpoint` answered as a server lately.
    pub fn is_server(&self, endpoint: &str, now: Instant) -> bool {
        let kept = self.kept.get(endpoint).and_then(|k| k.server);
        kept.is_some_and(|at| now.saturating_duration_since(at) < SERVER)
    }

    /// Keeps what `endpoint` answered. The refusal's words the first time a
    /// server refuses with them, to tell once.
    pub fn record(&mut self, endpoint: &str, answer: Answer, now: Instant) -> Option<String> {
        let before = self.kept.remove(endpoint);
        let told = before.as_ref().is_some_and(|k| k.answer == answer);
        let refused = match &answer {
            Answer::Refused(why) if !told => Some(why.clone()),
            _ => None,
        };
        let server = match answer.is_server() {
            true => Some(now),
            false => before.and_then(|k| k.server),
        };
        let kept = Kept {
            answer,
            at: now,
            server,
        };
        self.kept.insert(endpoint.to_owned(), kept);
        refused
    }

    /// Takes `endpoint` as silent, unless it has answered since `asked`.
    pub fn silent(&mut self, endpoint: &str, asked: Instant, now: Instant) {
        if self.kept.get(endpoint).is_some_and(|k| k.at >= asked) {
            return;
        }
        self.record(endpoint, Answer::Silent, now);
    }

    /// Forgets every endpoint but these: a machine that went offline is
    /// asked again as soon as it is back.
    pub fn retain<'a>(&mut self, endpoints: impl IntoIterator<Item = &'a str>) {
        let keep: Vec<&str> = endpoints.into_iter().collect();
        self.kept.retain(|e, _| keep.contains(&e.as_str()));
    }
}

/// A `[rex] hosts` entry: `https://NAME:PORT` (or `wss://`), 443 without a
/// port; `NAME:PORT`, which means https; or a bare `NAME`, tried on 443 and
/// then on [`tailnet::PORT`], as Rex's own CLI does. `None` for anything
/// else.
pub fn configured(entry: &str) -> Option<Server> {
    let entry = entry.trim();
    let (name, ports) = match entry.contains("://") {
        true => crate::remote(entry).map(|(name, port)| (name, vec![port]))?,
        false if entry.contains(':') => {
            let (name, port) = crate::remote(&format!("https://{entry}"))?;
            (name, vec![port])
        }
        false => {
            let (name, _) = crate::remote(&format!("https://{entry}"))?;
            (name, vec![443, tailnet::PORT])
        }
    };
    let label = match name.parse::<std::net::IpAddr>() {
        Ok(_) => name.clone(),
        Err(_) => name.split('.').next().unwrap_or(&name).to_owned(),
    };
    Some(Server {
        label,
        endpoints: ports.iter().map(|&p| crate::https(&name, p)).collect(),
        always: true,
    })
}

/// The machines a search asks, each once: `always` first as they come, then
/// the tailnet's devices. A machine named again is left to the first that
/// names it.
pub fn servers(always: Vec<Server>, tailnet: Vec<Peer>) -> Vec<Server> {
    let probed = tailnet.into_iter().map(|p| Server {
        label: p.label,
        endpoints: vec![p.endpoint],
        always: false,
    });
    let mut named: Vec<String> = Vec::new();
    let mut servers = Vec::new();
    for server in always.into_iter().chain(probed) {
        let names: Vec<String> = server
            .endpoints
            .iter()
            .filter_map(|e| crate::remote(e).map(|(name, _)| name))
            .collect();
        if names.iter().any(|n| named.contains(n)) {
            continue;
        }
        named.extend(names);
        servers.push(server);
    }
    servers
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::RpcError;
    use std::io;

    const FOX: &str = "https://fox.x.ts.net:7297";

    fn peer(label: &str, endpoint: &str) -> Server {
        Server {
            label: label.to_owned(),
            endpoints: vec![endpoint.to_owned()],
            always: false,
        }
    }

    fn after(now: Instant, secs: u64) -> Instant {
        now + Duration::from_secs(secs)
    }

    #[test]
    fn what_failed_says_what_answered() {
        let io = |kind: ErrorKind| Error::Io(io::Error::from(kind));
        assert_eq!(Answer::of(&io(ErrorKind::ConnectionRefused)), Answer::Other);
        assert_eq!(Answer::of(&io(ErrorKind::InvalidData)), Answer::Other);
        assert_eq!(Answer::of(&io(ErrorKind::TimedOut)), Answer::Silent);
        assert_eq!(Answer::of(&io(ErrorKind::WouldBlock)), Answer::Silent);
        assert_eq!(Answer::of(&io(ErrorKind::HostUnreachable)), Answer::Silent);
        assert_eq!(
            Answer::of(&Error::Protocol("HTTP 404 Not Found".into())),
            Answer::Other
        );
        assert_eq!(
            Answer::of(&Error::Closed(1006, String::new())),
            Answer::Other
        );
        assert_eq!(
            Answer::of(&Error::Refused("no account".into())),
            Answer::Refused("no account".into())
        );
        let rpc = RpcError {
            code: "forbidden".into(),
            message: "not yours".into(),
            status: 403,
        };
        assert_eq!(
            Answer::of(&Error::Rpc(rpc)),
            Answer::Refused("forbidden: not yours".into())
        );
        let unknown = RpcError {
            code: "method_not_found".into(),
            message: "session.attach_all".into(),
            status: 404,
        };
        assert_eq!(Answer::of(&Error::Rpc(unknown)), Answer::Server);
        assert_eq!(
            Answer::of(&Error::Closed(1008, "no common API revision".into())),
            Answer::Refused("no common API revision".into())
        );
    }

    #[test]
    fn a_machine_that_is_no_server_is_left_alone_for_an_hour() {
        let now = Instant::now();
        let mut memory = Memory::default();
        let fox = peer("fox", FOX);
        assert_eq!(memory.endpoints(&fox, now), [FOX]);
        memory.record(FOX, Answer::Other, now);
        assert!(memory.endpoints(&fox, after(now, 59 * 60)).is_empty());
        assert_eq!(memory.endpoints(&fox, after(now, 60 * 60)), [FOX]);
    }

    #[test]
    fn a_machine_that_did_not_answer_is_asked_again_sooner() {
        let now = Instant::now();
        let mut memory = Memory::default();
        let fox = peer("fox", FOX);
        memory.record(FOX, Answer::Silent, now);
        assert!(memory.endpoints(&fox, after(now, 4 * 60)).is_empty());
        assert_eq!(memory.endpoints(&fox, after(now, 5 * 60)), [FOX]);
    }

    #[test]
    fn a_server_is_asked_every_time_even_after_a_miss() {
        let now = Instant::now();
        let mut memory = Memory::default();
        let fox = peer("fox", FOX);
        memory.record(FOX, Answer::Server, now);
        assert!(memory.is_server(FOX, after(now, 1)));
        assert_eq!(memory.endpoints(&fox, after(now, 1)), [FOX]);
        memory.record(FOX, Answer::Silent, after(now, 2));
        memory.record(FOX, Answer::Other, after(now, 3));
        assert_eq!(memory.endpoints(&fox, after(now, 4)), [FOX]);
        memory.record(FOX, Answer::Other, after(now, 24 * 60 * 60 - 1));
        assert!(memory.endpoints(&fox, after(now, 24 * 60 * 60)).is_empty());
    }

    #[test]
    fn the_port_that_answered_is_asked_first_and_the_config_s_hosts_always() {
        let now = Instant::now();
        let mut memory = Memory::default();
        let fox = configured("fox.x.ts.net").unwrap();
        assert_eq!(fox.endpoints, ["https://fox.x.ts.net", FOX]);
        memory.record("https://fox.x.ts.net", Answer::Other, now);
        memory.record(FOX, Answer::Server, now);
        assert_eq!(
            memory.endpoints(&fox, after(now, 1)),
            [FOX, "https://fox.x.ts.net"]
        );
    }

    #[test]
    fn a_refusal_is_told_once_until_it_changes() {
        let now = Instant::now();
        let mut memory = Memory::default();
        let no = || Answer::Refused("no account".into());
        assert_eq!(memory.record(FOX, no(), now), Some("no account".into()));
        assert_eq!(memory.record(FOX, no(), now), None);
        let other = Answer::Refused("not allowed".into());
        assert_eq!(memory.record(FOX, other, now), Some("not allowed".into()));
        memory.record(FOX, Answer::Server, now);
        assert_eq!(memory.record(FOX, no(), now), Some("no account".into()));
        assert_eq!(memory.endpoints(&peer("fox", FOX), now), [FOX]);
    }

    #[test]
    fn a_late_answer_is_not_taken_for_silence() {
        let now = Instant::now();
        let mut memory = Memory::default();
        memory.record(FOX, Answer::Server, after(now, 1));
        memory.silent(FOX, now, after(now, 5));
        memory.silent("https://rex.x.ts.net", now, after(now, 5));
        let rex = peer("rex", "https://rex.x.ts.net");
        assert!(memory.endpoints(&rex, after(now, 6)).is_empty());
        memory.record(FOX, Answer::Other, after(now, 7));
        memory.silent(FOX, after(now, 8), after(now, 9));
        assert_eq!(memory.endpoints(&peer("fox", FOX), after(now, 10)), [FOX]);
    }

    #[test]
    fn a_machine_back_online_is_asked_at_once() {
        let now = Instant::now();
        let mut memory = Memory::default();
        let fox = peer("fox", FOX);
        memory.record(FOX, Answer::Other, now);
        memory.retain(["https://rex.x.ts.net"]);
        assert_eq!(memory.endpoints(&fox, after(now, 1)), [FOX]);
    }

    #[test]
    fn a_configured_host_is_an_endpoint_a_name_and_port_or_a_name() {
        let one = |entry: &str| configured(entry).map(|s| (s.label, s.endpoints));
        let pair = |label: &str, endpoints: &[&str]| {
            Some((
                label.to_owned(),
                endpoints.iter().map(|e| e.to_string()).collect(),
            ))
        };
        assert_eq!(one("https://Fox.x.ts.net:7297/"), pair("fox", &[FOX]));
        assert_eq!(
            one("wss://rex.x.ts.net"),
            pair("rex", &["https://rex.x.ts.net"])
        );
        assert_eq!(one(" fox.x.ts.net:7297 "), pair("fox", &[FOX]));
        assert_eq!(
            one("fox.x.ts.net"),
            pair("fox", &["https://fox.x.ts.net", FOX])
        );
        assert_eq!(
            one("100.64.0.7:7297"),
            pair("100.64.0.7", &["https://100.64.0.7:7297"])
        );
        for bad in [
            "",
            "http://fox:7297",
            "unix:///run/rex.sock",
            "fox:x",
            "fox/x",
        ] {
            assert_eq!(one(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_machine_the_config_names_is_asked_as_the_config_says() {
        let here = Server {
            always: true,
            ..peer("here", "/run/user/1000/rex/server.sock")
        };
        let fox = configured("fox.x.ts.net").unwrap();
        let tailnet = vec![
            Peer {
                label: "fox".into(),
                endpoint: FOX.into(),
            },
            Peer {
                label: "mtop".into(),
                endpoint: "https://mtop-rex.x.ts.net".into(),
            },
        ];
        let again = configured("https://fox.x.ts.net:7297").unwrap();
        let asked = servers(vec![here.clone(), fox.clone(), again], tailnet);
        assert_eq!(
            asked,
            [here, fox, peer("mtop", "https://mtop-rex.x.ts.net")]
        );
    }
}
