//! How an attached session is doing, as its rail dot, the overview and its
//! workspace say it. Pure: the caller asks the server on a beat and tells
//! this how long it has been silent.

use std::time::Duration;

/// How often an attached session's server is asked.
pub const BEAT: Duration = Duration::from_secs(2);
/// A server silent this long has stalled: one beat went unanswered.
pub const STALL: Duration = Duration::from_secs(5);
/// A stall this long is the machine being away.
pub const GIVE_UP: Duration = Duration::from_secs(10);

/// The connection to a session's server.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Link {
    Ok {
        rtt: Duration,
    },
    /// No answer, for this long past [`STALL`].
    Stalled {
        since: Duration,
    },
    Down,
}

impl Link {
    /// From how long ago the server last answered, and how fast it did.
    pub fn after(silence: Duration, rtt: Duration) -> Link {
        match silence.checked_sub(STALL) {
            None => Link::Ok { rtt },
            Some(since) if since < GIVE_UP => Link::Stalled { since },
            Some(_) => Link::Down,
        }
    }

    pub fn accepts_input(self) -> bool {
        matches!(self, Link::Ok { .. })
    }
}

/// The rail's shared language: something in progress, something that needs
/// you, something that failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Progress,
    Asks,
    Failed,
}

/// What an attached session is in.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Its blocks are on their way.
    Attaching,
    Attached {
        rtt: Duration,
    },
    /// Other clients are attached too.
    Shared {
        rtt: Duration,
        others: Vec<String>,
    },
    Reconnecting {
        secs: u64,
    },
    Offline,
}

impl State {
    /// A link that is not answering comes first: a block on its way (a
    /// page's window may take 90 seconds) must not hide that the session's
    /// machine is gone, and leave its other windows taking keys. Then a
    /// session still attaching says so, before who else is there.
    pub fn of(attaching: bool, link: Link, others: &[String]) -> State {
        match link {
            Link::Stalled { since } => State::Reconnecting {
                secs: since.as_secs().max(1),
            },
            Link::Down => State::Offline,
            _ if attaching => State::Attaching,
            Link::Ok { rtt } if others.is_empty() => State::Attached { rtt },
            Link::Ok { rtt } => State::Shared {
                rtt,
                others: others.to_vec(),
            },
        }
    }

    pub fn tone(&self) -> Option<Tone> {
        match self {
            State::Attaching => Some(Tone::Progress),
            State::Reconnecting { .. } => Some(Tone::Asks),
            State::Offline => Some(Tone::Failed),
            State::Attached { .. } | State::Shared { .. } => None,
        }
    }

    /// The link is down: the rail's square goes hollow, the workspace keeps
    /// its last screen and takes no keys.
    pub fn cut(&self) -> bool {
        matches!(self, State::Reconnecting { .. } | State::Offline)
    }

    /// What the overview says. `since` is when an offline machine was last
    /// heard from; a session on this machine has no round trip to tell.
    pub fn says(&self, remote: bool, since: &str) -> String {
        match self {
            State::Attaching => "attaching".to_owned(),
            State::Attached { rtt } if remote => millis(*rtt),
            State::Attached { .. } => String::new(),
            State::Shared { others, .. } => format!("also on {}", others.join(", ")),
            State::Reconnecting { secs } => format!("reconnecting {secs}s"),
            State::Offline => format!("offline since {since}"),
        }
    }
}

fn millis(rtt: Duration) -> String {
    format!("{} ms", rtt.as_millis().max(1))
}

/// Who else is attached to a session, from `session.list_clients`: every
/// client but ours, named by its device and listed once. Ours are the
/// `programs` clients that reached the server as `me` did (`server.whoami`).
pub fn others(
    clients: &serde_json::Value,
    me: &serde_json::Value,
    programs: &[&str],
) -> Vec<String> {
    let same = |a: &serde_json::Value, b: &serde_json::Value| {
        ["node", "uid", "user_id"].iter().all(|k| a[k] == b[k]) && a["kind"] == b["kind"]
    };
    let mut names: Vec<String> = Vec::new();
    for client in clients["clients"].as_array().into_iter().flatten() {
        let (who, info) = (&client["principal"], &client["info"]);
        let ours = info["name"].as_str().is_some_and(|n| programs.contains(&n));
        if ours && same(who, &me["principal"]) {
            continue;
        }
        let name = [&who["node"], &info["label"], &info["name"], &who["display"]]
            .into_iter()
            .find_map(|v| v.as_str().filter(|s| !s.is_empty()))
            .unwrap_or("someone");
        if !names.iter().any(|n| n == name) {
            names.push(name.to_owned());
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MS: Duration = Duration::from_millis(14);

    #[test]
    fn a_link_stalls_after_a_missed_beat_and_is_down_ten_seconds_later() {
        assert_eq!(Link::after(BEAT, MS), Link::Ok { rtt: MS });
        assert_eq!(
            Link::after(STALL + Duration::from_secs(3), MS),
            Link::Stalled {
                since: Duration::from_secs(3)
            }
        );
        assert_eq!(Link::after(STALL + GIVE_UP, MS), Link::Down);
        assert!(Link::after(BEAT, MS).accepts_input());
        assert!(!Link::after(STALL, MS).accepts_input());
        assert!(!Link::Down.accepts_input());
    }

    #[test]
    fn every_state_has_its_tone_its_shape_and_its_words() {
        let ok = Link::Ok { rtt: MS };
        let mac = ["mac".to_owned()];
        let stalled = Link::Stalled {
            since: Duration::from_millis(3200),
        };

        let attaching = State::of(true, ok, &mac);
        assert_eq!(attaching, State::Attaching);
        assert_eq!(attaching.tone(), Some(Tone::Progress));
        assert!(!attaching.cut());
        assert_eq!(attaching.says(true, ""), "attaching");

        let attached = State::of(false, ok, &[]);
        assert_eq!(attached.tone(), None);
        assert_eq!(attached.says(true, ""), "14 ms");
        assert_eq!(attached.says(false, ""), "");

        let shared = State::of(false, ok, &mac);
        assert_eq!(shared.tone(), None);
        assert_eq!(shared.says(true, ""), "also on mac");

        let reconnecting = State::of(false, stalled, &mac);
        assert_eq!(reconnecting.tone(), Some(Tone::Asks));
        assert!(reconnecting.cut());
        assert_eq!(reconnecting.says(true, ""), "reconnecting 3s");

        let offline = State::of(false, Link::Down, &[]);
        assert_eq!(offline.tone(), Some(Tone::Failed));
        assert!(offline.cut());
        assert_eq!(offline.says(true, "14:02"), "offline since 14:02");
    }

    #[test]
    fn a_dead_link_wins_over_a_block_on_its_way() {
        let stalled = Link::Stalled {
            since: Duration::from_secs(2),
        };
        let reconnecting = State::of(true, stalled, &[]);
        assert_eq!(reconnecting, State::Reconnecting { secs: 2 });
        assert!(reconnecting.cut());
        let offline = State::of(true, Link::Down, &[]);
        assert_eq!(offline, State::Offline);
        assert!(offline.cut());
    }

    #[test]
    fn a_stall_counts_from_one() {
        let just = Link::Stalled {
            since: Duration::ZERO,
        };
        assert_eq!(State::of(false, just, &[]), State::Reconnecting { secs: 1 });
    }

    #[test]
    fn others_are_every_client_but_ours_each_device_once() {
        let me = json!({"principal": {"kind": "tailscale", "node": "laptop", "user_id": "u1"}});
        let client = |node: &str, name: &str| {
            json!({
                "principal": {"kind": "tailscale", "node": node, "user_id": "u1"},
                "info": {"name": name},
            })
        };
        let clients = json!({"clients": [
            client("laptop", "termxy"),
            client("laptop", "termxy"),
            client("mac", "Rex.app"),
            client("mac", "rex"),
            client("laptop", "rex"),
            {"principal": {"kind": "peer", "uid": 1000, "display": "uid 1000"}, "info": {"name": "rex", "label": "studio"}},
        ]});
        assert_eq!(
            others(&clients, &me, &["termxy"]),
            ["mac", "laptop", "studio"]
        );
        assert_eq!(others(&json!({}), &me, &["termxy"]), [] as [&str; 0]);
    }
}
