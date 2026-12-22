//! What becomes of the site storage a host has out when something goes
//! wrong: the proxy does not take it back, the host dies with it, or the
//! way to the proxy closes. Pure: the host does what this says.
//!
//! A host notes beside the folder which version it took and for which
//! profile ([`Mark`]). A folder that is left with that note (its host
//! crashed, or could not put it back) is what the next host of the profile
//! offers the proxy before it takes the storage out itself. The proxy
//! takes it only if nobody put a newer one back since, so an old folder
//! never replaces what another machine stored after it.

/// The file in a host's folder that says what its `data` is.
pub const MARK: &str = "taken";

/// Which storage a folder holds: the version it was taken as, and the
/// profile, as the host's socket names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub version: u64,
    pub key: String,
}

impl Mark {
    pub fn text(&self) -> String {
        format!("{}\n{}\n", self.version, self.key)
    }

    pub fn read(text: &str) -> Option<Mark> {
        let mut lines = text.lines();
        let version = lines.next()?.trim().parse().ok()?;
        let key = lines.next()?.trim();
        (!key.is_empty()).then(|| Mark {
            version,
            key: key.to_owned(),
        })
    }
}

/// What a host that starts does with a folder it finds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Left {
    /// Its host or its engine lives, or it is another profile's to offer.
    Stays,
    /// Nothing says what it holds: it is removed.
    Removed,
    /// This profile's: offered to the proxy as what came of this version.
    Offered(u64),
}

/// `mark` is the folder's note, `key` the profile of the host that looks,
/// and `in_use` whether the folder's host or engine is still running.
pub fn left(mark: Option<&Mark>, key: &str, in_use: bool) -> Left {
    match mark {
        _ if in_use => Left::Stays,
        None => Left::Removed,
        Some(mark) if mark.key == key => Left::Offered(mark.version),
        Some(_) => Left::Stays,
    }
}

/// How putting the storage back went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Put {
    Done,
    /// The proxy will never take this copy: a newer one is there, or it is
    /// too large. The reason.
    Refused(String),
    /// Another machine has the storage out, and is named. Its copy will
    /// be the newer once it puts it back; until then this one is.
    Held(String),
    /// It did not get there, or the proxy failed: worth another try, and
    /// worth keeping the folder for.
    Failed(String),
}

/// What the proxy's answer to a `PUT /storage`, or the lack of one, means.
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
        (407, _) => "the proxy refused this window's token".to_owned(),
        (status, text) => format!("the proxy answered {status} {text}"),
    }
}

/// What the proxy said when told this host still has the storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Beat {
    Held,
    /// Another has it, or put a newer copy back: the proxy's words.
    Lost(String),
    /// No answer, or none that says: the way to the proxy, or the proxy,
    /// is down. Why.
    Silent(String),
}

pub fn beat(answer: Result<(u16, String), String>) -> Beat {
    match answer {
        Ok((200, _)) => Beat::Held,
        Ok((409, text)) => Beat::Lost(text),
        Ok((status, text)) => Beat::Silent(format!("it answered {status} {}", text.trim())),
        Err(why) => Beat::Silent(why),
    }
}

/// What the windows say when the proxy refuses to go on holding the
/// storage for them.
pub fn lost_notice(answer: &str) -> String {
    match answer.trim() {
        "stale" => "Another machine took the site storage and put it back while this one said \
                    nothing. What sites store in this window is no longer kept."
            .to_owned(),
        answer => {
            let who = match answer.strip_prefix("held ") {
                Some(who) if !who.is_empty() => format!(" ({who})"),
                _ => String::new(),
            };
            format!(
                "Another window{who} took the site storage. \
                 What sites store in this window is no longer kept."
            )
        }
    }
}

/// How an engine that writes the storage is named to the proxy.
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

/// What the windows say when the storage was last written by a newer engine
/// than this machine's, which may not read all of it; nothing otherwise,
/// or when a name says no version.
pub fn engine_notice(wrote: &str, ours: &str) -> String {
    match (engine_version(wrote), engine_version(ours)) {
        (Some(theirs), Some(own)) if theirs > own => format!(
            "The site storage was written by a newer engine ({wrote}) than this machine's \
             ({ours}), which may not read all of it."
        ),
        _ => String::new(),
    }
}

/// What the windows say while the proxy cannot be reached.
pub fn way_notice(why: &str) -> String {
    format!("The proxy is not answering ({why}). Pages do not load until it is back.")
}

/// The one line under every address field: what is to be said of the
/// storage, then of the engine that wrote it, then of the way to the proxy.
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
        };
        assert_eq!(mark.text(), "7\nhost-1a2b\n");
        assert_eq!(Mark::read(&mark.text()), Some(mark));
        for bad in ["", "7", "7\n", "x\nhost", "7\n \n"] {
            assert_eq!(Mark::read(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_folder_left_behind_is_offered_by_the_next_host_of_its_profile() {
        let mark = Mark {
            version: 3,
            key: "host-a".to_owned(),
        };
        assert_eq!(left(Some(&mark), "host-a", false), Left::Offered(3));
        // Another profile's host leaves it for that profile's.
        assert_eq!(left(Some(&mark), "host-b", false), Left::Stays);
        // A host or an engine that lives has it still.
        assert_eq!(left(Some(&mark), "host-a", true), Left::Stays);
        assert_eq!(left(None, "host-a", true), Left::Stays);
        // One that never took the storage holds nothing to keep.
        assert_eq!(left(None, "host-a", false), Left::Removed);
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
        // By number and not by letter.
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
        // Storage another machine took says still what wrote it.
        assert_eq!(notice("Not kept.", "Newer.", ""), "Not kept. Newer.");
        assert!(way_notice("connection refused").contains("(connection refused)"));
    }
}
