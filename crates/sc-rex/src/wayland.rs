//! The block of a Wayland window. The server is told which app it is and on
//! which desktop, and never what the window shows. `share/wayland.lua` is
//! the server's half.

use serde_json::{json, Value};

use crate::proto::wayland::{ABOUT, WINDOW};
use crate::transport::Transport;
use crate::view::{self, Kind};
use crate::{proto, verbs, Control, Error};

/// What the server takes; a longer one is `bad_request`, as is one with a
/// control character.
const LABEL_MOST: usize = 128;

/// One run of a desktop, on one machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Desktop {
    host: String,
    /// A digest: machine-id(5) asks that the id itself is told nobody.
    machine: Option<u64>,
    boot: String,
    pid: u32,
    /// When the process started, in ticks since boot: a pid is used again.
    started: u64,
}

impl Desktop {
    /// This process's.
    pub fn here() -> Desktop {
        let read = |path| std::fs::read_to_string(path).unwrap_or_default();
        let line = |path| read(path).trim().to_owned();
        let pid = std::process::id();
        Desktop {
            host: line("/proc/sys/kernel/hostname"),
            machine: digest(&line("/etc/machine-id")),
            boot: line("/proc/sys/kernel/random/boot_id"),
            pid,
            started: started(pid).unwrap_or_default(),
        }
    }

    fn run(&self) -> String {
        let machine = self.machine.map_or(String::new(), |m| format!("{m:016x}"));
        format!("{machine}/{}/{}/{}", self.boot, self.pid, self.started)
    }

    /// What `ask` goes by on a server that other desktops ask too.
    pub fn key(&self, ask: u64) -> String {
        format!("{}/{ask}", self.run())
    }

    /// The block for a window of `app` called `title`.
    pub fn block(&self, app: &str, title: &str) -> Value {
        let options = json!({"app": app, "host": self.host, "desktop": self.run()});
        json!({"flavor": WINDOW, "label": label(title, app), "options": options})
    }

    /// Whether the window of the block with these `options` is gone: its
    /// desktop ran on this machine, and does so no longer.
    pub fn left(&self, options: &Value) -> bool {
        self.left_with(options, started)
    }

    fn left_with(&self, options: &Value, started: impl Fn(u32) -> Option<u64>) -> bool {
        let run = options["desktop"].as_str().unwrap_or_default();
        let mut parts = run.split('/');
        let machine = parts.next().and_then(|m| u64::from_str_radix(m, 16).ok());
        let (Some(boot), Some(pid), Some(at)) = (parts.next(), parts.next(), parts.next()) else {
            return false;
        };
        let (Ok(pid), Ok(at)) = (pid.parse(), at.parse()) else {
            return false;
        };
        let here = machine.is_some() && machine == self.machine;
        here && (boot != self.boot || started(pid) != Some(at))
    }
}

/// Closes the blocks of windows that went with a desktop of this machine,
/// `here`'s, which had no time to, and ends the sessions that held nothing
/// else.
pub fn sweep<S: Transport>(control: &mut Control<S>, here: &Desktop) -> Result<(), Error> {
    let (list, _) = verbs::list(control)?;
    for (session, _) in verbs::sessions(&list) {
        let Some((shown, _)) = answered(verbs::view(control, session))? else {
            continue;
        };
        let mut closed = false;
        for block in view::blocks(&shown) {
            if block.kind != Kind::Wayland {
                continue;
            }
            let ask = proto::block(session, &block.id, json!({}));
            let about = answered(control.call(ABOUT, ask))?;
            if about.is_some_and(|(options, _)| here.left(&options)) {
                closed |= answered(verbs::close_block(control, session, &block.id))?.is_some();
            }
        }
        if closed {
            let left = answered(verbs::view(control, session))?;
            if left.is_some_and(|(left, _)| view::is_empty(&left, session)) {
                answered(verbs::end(control, session))?;
            }
        }
    }
    Ok(())
}

/// `None` when the server refused.
fn answered<T>(answer: Result<T, Error>) -> Result<Option<T>, Error> {
    match answer {
        Ok(answer) => Ok(Some(answer)),
        Err(Error::Rpc(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// What the block of a window of `app` called `title` is called.
pub fn label(title: &str, app: &str) -> String {
    let line = |text: &str| -> String {
        let text = text.replace(char::is_control, " ");
        let cut: String = text.trim().chars().take(LABEL_MOST).collect();
        cut.trim_end().to_owned()
    };
    Some(line(title))
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| line(app))
}

/// FNV-1a.
fn digest(id: &str) -> Option<u64> {
    let mix = |hash: u64, byte: u8| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
    (!id.is_empty()).then(|| id.bytes().fold(0xcbf2_9ce4_8422_2325, mix))
}

fn started(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    start_of(&stat)
}

/// Field 22 of a `/proc/<pid>/stat`, whose second may hold any character.
fn start_of(stat: &str) -> Option<u64> {
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_ascii_whitespace().nth(19)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::fake::connect_to;
    use crate::proto::terminal::CREATOR as TERMINAL;
    use crate::proto::wayland::CREATOR as WAYLAND;

    fn desktop(machine: u64, boot: &str, pid: u32, started: u64) -> Desktop {
        Desktop {
            host: "fox".into(),
            machine: Some(machine),
            boot: boot.into(),
            pid,
            started,
        }
    }

    #[test]
    fn a_window_s_block_says_its_app_its_machine_and_its_desktop() {
        let block = desktop(1, "boot", 42, 7).block("org.gnome.Maps", "Oslo");
        assert_eq!(
            block,
            json!({"flavor": "com.fjordxy.wayland.window", "label": "Oslo", "options": {
                "app": "org.gnome.Maps", "host": "fox", "desktop": "0000000000000001/boot/42/7"}})
        );
    }

    #[test]
    fn each_ask_of_each_desktop_has_a_key_of_its_own_that_the_server_takes() {
        let here = desktop(1, "today", 50, 9);
        for other in [
            here.key(8),
            desktop(2, "today", 50, 9).key(7),
            desktop(1, "yesterday", 50, 9).key(7),
            desktop(1, "today", 51, 9).key(7),
            desktop(1, "today", 50, 8).key(7),
        ] {
            assert_ne!(here.key(7), other);
        }
        assert!(Desktop::here().key(u64::MAX).len() <= 128);
    }

    #[test]
    fn a_label_is_one_the_server_takes() {
        assert_eq!(label(" Oslo\n- Maps\t", "maps"), "Oslo - Maps");
        assert_eq!(label("å".repeat(200).as_str(), "maps").chars().count(), 128);
        assert_eq!(label("\u{7}", "maps"), "maps");
        assert_eq!(label("", "maps"), "maps");
    }

    #[test]
    fn a_block_is_left_once_its_desktop_s_process_or_boot_is_gone() {
        let here = desktop(1, "today", 50, 9);
        let left = |of: Desktop, started: Option<u64>| {
            here.left_with(&of.block("app", "")["options"], |pid| {
                assert_eq!(pid, 42);
                started
            })
        };
        assert!(!left(desktop(1, "today", 42, 7), Some(7)));
        assert!(left(desktop(1, "today", 42, 7), None));
        assert!(
            left(desktop(1, "today", 42, 7), Some(8)),
            "its pid is used again"
        );
        assert!(left(desktop(1, "yesterday", 42, 7), Some(7)));
    }

    #[test]
    fn a_block_of_another_machine_s_desktop_or_of_none_known_is_never_left() {
        let here = desktop(1, "today", 50, 9);
        let left = |here: &Desktop, options: Value| here.left_with(&options, |_| None);
        let other = desktop(2, "yesterday", 42, 7).block("app", "");
        assert!(!left(&here, other["options"].clone()));
        for run in [
            "",
            "1",
            "1/today/42",
            "x/yesterday/42/7",
            "/yesterday/42/7",
            "1/b/pid/7",
        ] {
            assert!(!left(&here, json!({"desktop": run})), "{run}");
        }
        assert!(!left(&here, json!({})));
        let nameless = Desktop::default();
        assert!(!left(
            &nameless,
            nameless.block("app", "")["options"].clone()
        ));
    }

    #[test]
    fn a_sweep_closes_what_a_dead_desktop_here_left_and_ends_the_sessions_it_emptied() {
        let here = desktop(1, "today", 50, 9);
        let options = |of: Desktop| of.block("app", "")["options"].clone();
        let mut held = HashMap::from([
            ("session:left", vec![("block:a", WAYLAND)]),
            (
                "session:work",
                vec![("block:b", WAYLAND), ("block:t", TERMINAL)],
            ),
            ("session:theirs", vec![("block:c", WAYLAND)]),
        ]);
        let dead = options(desktop(1, "yesterday", 42, 7));
        let theirs = options(desktop(2, "yesterday", 42, 7));
        let (tell, told) = std::sync::mpsc::channel();
        let (mut control, _) = connect_to(move |msg| {
            let (method, ask) = (msg["method"].as_str().unwrap(), &msg["payload"]);
            let session = ask["session_id"].as_str().unwrap_or_default();
            let block = ask["block_id"].as_str().unwrap_or_default();
            let answer = match method {
                "session.list" => {
                    let listed = |id| json!({"session_id": id, "label": "x"});
                    let ids = [
                        "session:left",
                        "session:work",
                        "session:theirs",
                        "session:gone",
                    ];
                    json!({"sessions": ids.map(listed)})
                }
                "session.view" => {
                    let Some(blocks) = held.get(session) else {
                        return json!({"error": {"code": "session_not_found", "message": ""}});
                    };
                    let block = |(id, creator): &(&str, &str)| {
                        let block = json!({"block_id": id, "creator_name": creator});
                        json!({"window_id": id, "layers": [{"blocks": [block]}]})
                    };
                    let windows: Vec<Value> = blocks.iter().map(block).collect();
                    json!({"session_id": session, "revision": 1, "windows": windows})
                }
                ABOUT if block == "block:c" => theirs.clone(),
                ABOUT => dead.clone(),
                "block.close" => {
                    let blocks = held.get_mut(session).unwrap();
                    blocks.retain(|(id, _)| *id != block);
                    tell.send(block.to_owned()).unwrap();
                    json!({})
                }
                "session.destroy" => {
                    tell.send(session.to_owned()).unwrap();
                    json!({})
                }
                _ => json!({}),
            };
            json!({"payload": answer})
        });
        sweep(&mut control, &here).unwrap();
        let told: Vec<String> = told.try_iter().collect();
        assert_eq!(told, ["block:a", "session:left", "block:b"]);
    }

    #[test]
    fn this_process_s_desktop_is_not_left() {
        let here = Desktop::here();
        assert!(!here.left(&here.block("app", "")["options"]));
        assert_eq!(started(here.pid), Some(here.started));
    }

    #[test]
    fn a_process_s_start_is_read_past_any_name() {
        let stat = "42 (a) b (c) S 1 42 42 0 -1 4194560 1 0 0 0 0 0 0 0 20 0 1 0 7731 0 0";
        assert_eq!(start_of(stat), Some(7731));
        assert_eq!(start_of("42"), None);
    }
}
