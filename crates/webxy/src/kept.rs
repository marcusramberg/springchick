use std::time::Duration;

pub const MARK: &str = "taken";

/// How long a folder waits for a host of its profile.
const FORGOTTEN: Duration = Duration::from_secs(30 * 24 * 60 * 60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub version: u64,
    pub key: String,
    /// The name its host greets the proxy by.
    pub holder: String,
    /// Which run of the machine it is of: the next one gives the same process
    /// ids to other programs.
    pub boot: String,
}

impl Mark {
    pub fn text(&self) -> String {
        let Mark {
            version,
            key,
            holder,
            boot,
        } = self;
        format!("{version}\n{key}\n{holder}\n{boot}\n")
    }

    pub fn read(text: &str) -> Option<Mark> {
        let mut lines = text.lines();
        let version = lines.next()?.trim().parse().ok()?;
        let mut word = || Some(lines.next()?.trim().to_owned()).filter(|word| !word.is_empty());
        Some(Mark {
            version,
            key: word()?,
            holder: word()?,
            boot: word()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Left {
    Stays,
    Removed,
    Offered,
}

pub fn left(mark: Option<&Mark>, key: &str, in_use: bool, age: Duration) -> Left {
    match mark {
        _ if in_use => Left::Stays,
        None => Left::Removed,
        Some(mark) if mark.key == key => Left::Offered,
        Some(_) if age > FORGOTTEN => Left::Removed,
        Some(_) => Left::Stays,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Put {
    Done,
    Refused(String),
    Held(String),
    Failed(String),
}

pub fn put(answer: Result<(u16, String), String>) -> Put {
    match answer {
        Ok((200, _)) => Put::Done,
        Ok((409, text)) if text.trim() != "stale" => {
            Put::Held(text.trim().trim_start_matches("held ").to_owned())
        }
        Ok((status, text)) if (400..500).contains(&status) => Put::Refused(refusal(status, &text)),
        Ok((status, text)) => Put::Failed(format!("the proxy answered {status} {text}")),
        Err(why) => Put::Failed(why),
    }
}

fn refusal(status: u16, text: &str) -> String {
    match (status, text.trim()) {
        (409, _) => "another machine put its storage back since".to_owned(),
        (413, _) => "it is larger than the proxy takes".to_owned(),
        (407, _) => webxy_way::remote::REFUSED.to_owned(),
        (status, text) => format!("the proxy answered {status} {text}"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Beat {
    Held,
    Lost(String),
    Refused,
    Silent(String),
}

pub fn beat(answer: Result<(u16, String), String>) -> Beat {
    match answer {
        Ok((200, _)) => Beat::Held,
        Ok((409, text)) => Beat::Lost(text),
        Ok((407, _)) => Beat::Refused,
        Ok((status, text)) => Beat::Silent(format!("it answered {status} {}", text.trim())),
        Err(why) => Beat::Silent(why),
    }
}

pub const SHUT_OUT: &str =
    "The proxy no longer lets this machine in, so pages do not load. Close webxy's windows here and open one again.";

pub const UNKEPT: &str = "What sites store in this window is no longer kept.";

pub fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), letters.as_str()),
        None => String::new(),
    }
}

pub fn lost_notice(answer: &str) -> String {
    match answer.trim() {
        "stale" => format!(
            "Another machine took the site storage and put it back while this one said nothing. \
             {UNKEPT}"
        ),
        answer => {
            let who = match answer.strip_prefix("held ") {
                Some(who) if !who.is_empty() => format!(" ({who})"),
                _ => String::new(),
            };
            format!("Another window{who} took the site storage. {UNKEPT}")
        }
    }
}

pub fn engine_name(version: [u32; 3]) -> String {
    let [major, minor, micro] = version;
    format!("webkitgtk-{major}.{minor}.{micro}")
}

fn engine_version(name: &str) -> Option<[u32; 3]> {
    let mut parts = name.strip_prefix("webkitgtk-")?.split('.');
    let mut part = || parts.next()?.parse().ok();
    let version = [part()?, part()?, part()?];
    parts.next().is_none().then_some(version)
}

pub fn engine_notice(wrote: &str, ours: &str) -> String {
    match (engine_version(wrote), engine_version(ours)) {
        (Some(theirs), Some(own)) if theirs > own => format!(
            "The site storage was written by a newer engine ({wrote}) than this machine's \
             ({ours}), which may not read all of it."
        ),
        _ => String::new(),
    }
}

pub fn way_notice(why: &str) -> String {
    format!("The proxy is not answering ({why}). Pages do not load until it is back.")
}

pub fn notice(storage: &str, engine: &str, way: &str) -> String {
    [storage, engine, way]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_s_note_is_written_and_read() {
        let mark = Mark {
            version: 7,
            key: "host-1a2b".to_owned(),
            holder: "fox-7".to_owned(),
            boot: "0c1d".to_owned(),
        };
        assert_eq!(mark.text(), "7\nhost-1a2b\nfox-7\n0c1d\n");
        assert_eq!(Mark::read(&mark.text()), Some(mark));
        for bad in [
            "",
            "7",
            "7\n",
            "x\nhost\nfox-7\n0c1d",
            "7\n \nfox-7\n0c1d",
            "7\nhost\n",
        ] {
            assert_eq!(Mark::read(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_folder_left_behind_is_offered_by_the_next_host_of_its_profile() {
        let mark = Mark {
            version: 3,
            key: "host-a".to_owned(),
            holder: "fox-7".to_owned(),
            boot: "0c1d".to_owned(),
        };
        assert_eq!(left(Some(&mark), "host-a", false, FORGOTTEN), Left::Offered);
        assert_eq!(left(Some(&mark), "host-b", false, FORGOTTEN), Left::Stays);
        assert_eq!(left(Some(&mark), "host-a", true, FORGOTTEN), Left::Stays);
        assert_eq!(left(None, "host-a", true, FORGOTTEN), Left::Stays);
        assert_eq!(left(None, "host-a", false, FORGOTTEN), Left::Removed);
        let old = FORGOTTEN * 2;
        assert_eq!(left(Some(&mark), "host-a", false, old), Left::Offered);
        assert_eq!(left(Some(&mark), "host-b", true, old), Left::Stays);
        assert_eq!(left(Some(&mark), "host-b", false, old), Left::Removed);
    }

    #[test]
    fn a_put_that_did_not_arrive_is_tried_again_and_one_refused_is_not() {
        assert_eq!(put(Ok((200, "4\n".into()))), Put::Done);
        assert!(matches!(
            put(Err("connection refused".into())),
            Put::Failed(_)
        ));
        assert!(matches!(put(Ok((500, "disk full".into()))), Put::Failed(_)));
        assert!(matches!(put(Ok((502, String::new()))), Put::Failed(_)));
        let stale = put(Ok((409, "stale\n".into())));
        assert_eq!(
            stale,
            Put::Refused("another machine put its storage back since".into())
        );
        let held = put(Ok((409, "held fox-7\n".into())));
        assert_eq!(held, Put::Held("fox-7".into()));
        assert!(matches!(
            put(Ok((413, "too large".into()))),
            Put::Refused(_)
        ));
        assert!(matches!(put(Ok((407, String::new()))), Put::Refused(_)));
    }

    #[test]
    fn a_beat_tells_a_lost_hold_from_a_proxy_that_is_not_there() {
        assert_eq!(beat(Ok((200, "ok".into()))), Beat::Held);
        assert_eq!(beat(Ok((409, "stale".into()))), Beat::Lost("stale".into()));
        assert_eq!(beat(Ok((407, "not the token".into()))), Beat::Refused);
        assert!(matches!(beat(Ok((502, String::new()))), Beat::Silent(_)));
        assert!(matches!(beat(Err("timed out".into())), Beat::Silent(_)));
    }

    #[test]
    fn a_lost_hold_says_who_took_it_when_the_proxy_does() {
        assert!(lost_notice("held fox-7\n").contains("(fox-7)"));
        assert!(!lost_notice("other").contains('('));
        assert!(lost_notice("stale\n").contains("put it back"));
    }

    #[test]
    fn storage_a_newer_engine_wrote_is_said_to_be_and_any_other_is_not() {
        let ours = engine_name([2, 50, 1]);
        assert_eq!(ours, "webkitgtk-2.50.1");
        for newer in ["webkitgtk-2.50.2", "webkitgtk-2.52.0", "webkitgtk-3.0.0"] {
            let said = engine_notice(newer, &ours);
            assert!(said.contains(newer) && said.contains(&ours), "{said}");
        }
        assert_eq!(engine_notice("webkitgtk-2.9.9", &ours), "");
        for unknown in [
            "webkitgtk-2.50.1",
            "webkitgtk-2.48.7",
            "",
            "webkitgtk-3",
            "webkitgtk-3.0.0.1",
            "webkitgtk-3.0.x",
            "wpe-3.0.0",
        ] {
            assert_eq!(engine_notice(unknown, &ours), "", "{unknown}");
        }
    }

    #[test]
    fn the_line_under_the_address_says_both_or_either_or_nothing() {
        assert_eq!(notice("", "", ""), "");
        assert_eq!(notice("Not kept.", "", ""), "Not kept.");
        assert_eq!(notice("", "", "No proxy."), "No proxy.");
        assert_eq!(notice("Not kept.", "", "No proxy."), "Not kept. No proxy.");
        assert_eq!(notice("Not kept.", "Newer.", ""), "Not kept. Newer.");
        assert!(way_notice("connection refused").contains("(connection refused)"));
    }
}
