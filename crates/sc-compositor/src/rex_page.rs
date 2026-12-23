use std::collections::{HashMap, HashSet};
use std::sync::mpsc::SyncSender;
use std::time::{Duration, Instant};

use sc_layout::Side;
use sc_rex::page;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::wayland::shell::xdg::ToplevelSurface;
use tracing::{info, warn};

use crate::notices::Said;
use crate::provenance::{self, Claim};
use crate::state::{Launching, State};
use crate::ui_state::ToplevelId;

pub(crate) const ANSWER: Duration = Duration::from_secs(5);

pub(crate) struct Coming {
    pub block: (String, String),
    pub beside: bool,
    shut: bool,
}

pub(crate) enum Asker {
    Socket {
        url: String,
        reply: SyncSender<String>,
    },
    Address {
        url: String,
        side: Side,
    },
}

impl Asker {
    pub(crate) fn url(&self) -> &str {
        match self {
            Asker::Socket { url, .. } | Asker::Address { url, .. } => url,
        }
    }

    fn told(&self, made: &Result<(String, Vec<String>), String>) -> Outcome {
        match (self, made) {
            (Asker::Socket { .. }, made) => Outcome::Answer(answer(made)),
            (Asker::Address { side, .. }, Ok((_, blocks))) => Outcome::Opens(blocks.clone(), *side),
            (Asker::Address { url, side }, Err(why)) => Outcome::Browse {
                url: url.clone(),
                side: *side,
                says: format!("no page · {why}"),
            },
        }
    }
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Answer(String),
    Opens(Vec<String>, Side),
    Browse {
        url: String,
        side: Side,
        says: String,
    },
}

struct Asked {
    ask: u64,
    until: Instant,
    asker: Asker,
}

#[derive(Default)]
pub(crate) struct Pages {
    pub coming: Vec<Coming>,
    hosts: HashMap<ToplevelId, i32>,
    parked: Vec<(ToplevelSurface, Instant)>,
    asked: Vec<Asked>,
    left: HashSet<String>,
    said_missing: bool,
}

impl Pages {
    pub(crate) fn waiting(&self) -> bool {
        !self.parked.is_empty()
    }

    pub(crate) fn ask(&mut self, ask: u64, asker: Asker, until: Instant) {
        self.asked.push(Asked { ask, until, asker });
    }
}

fn answer(made: &Result<(String, Vec<String>), String>) -> String {
    match made {
        Ok((_, blocks)) => format!("ok {}\n", blocks.join(" ")),
        Err(why) => format!("err {why}\n"),
    }
}

impl State {
    pub(crate) fn open_page(&mut self, session: &str, block: &str, beside: bool) {
        let Some(endpoint) = self.rex_endpoint(session).map(str::to_owned) else {
            return;
        };
        let default = sc_env::runtime_dir(std::env::var_os).map(|dir| dir.join("rex/server.sock"));
        let default = default.as_deref().and_then(|path| path.to_str());
        let program = crate::launcher::beside(page::PROGRAM);
        let server = page::server(&endpoint, default);
        let argv = page::command(&program, session, block, server);
        let launch = page::launch_id(block);
        let entry = sc_catalog::AppEntry {
            id: launch.clone(),
            name: page::PROGRAM.to_owned(),
            exec: argv.join(" "),
            ..Default::default()
        };
        let command = sc_catalog::LaunchCommand { argv, cwd: None };
        let side = match self.rex.pages.left.remove(block) {
            true => Side::Left,
            false => Side::Right,
        };
        if !self.launch_with(&entry, Some(command), &launch, side) {
            warn!(block, program, "a page's window could not be started");
            self.say_no_page_window();
            return;
        }
        self.rex.pages.coming.push(Coming {
            block: (session.to_owned(), block.to_owned()),
            beside,
            shut: false,
        });
    }

    fn say_no_page_window(&mut self) {
        if !std::mem::replace(&mut self.rex.pages.said_missing, true) {
            let text = format!("{} showed no window · a page stays closed", page::PROGRAM);
            self.say("rex", Said::News(text));
        }
    }

    pub(crate) fn claim_page(&mut self, launch: &str) -> Option<Coming> {
        let block = page::block_of(launch)?;
        let coming = &mut self.rex.pages.coming;
        let at = coming.iter().position(|c| c.block.1 == block)?;
        Some(coming.remove(at))
    }

    pub(crate) fn page_window_came(
        &mut self,
        id: ToplevelId,
        coming: &Coming,
        surface: &ToplevelSurface,
    ) {
        let client = surface.wl_surface().client();
        let pid = client.and_then(|c| c.get_credentials(&self.dh).ok());
        if let Some(pid) = pid.map(|c| c.pid) {
            self.rex.pages.hosts.insert(id, pid);
        }
        self.rex.pages.said_missing = false;
        let (session, block) = &coming.block;
        info!(toplevel = id, block, "a page's window came");
        let held = self.rex_holds(session);
        if coming.shut || !held {
            surface.send_close();
        }
    }

    pub(crate) fn page_window_went(&mut self, id: ToplevelId) {
        self.rex.pages.hosts.remove(&id);
    }

    pub(crate) fn page_unopened(&mut self, launch: &str) {
        if self.claim_page(launch).is_some() {
            warn!(launch, "a page's window did not come");
            self.say_no_page_window();
        }
    }

    pub(crate) fn shut_page(&mut self, session: &str, block: &str) {
        let coming = self.rex.pages.coming.iter_mut();
        for coming in coming.filter(|c| c.block.1 == block && c.block.0 == session) {
            coming.shut = true;
        }
        let of = |(_, (s, b)): &(&ToplevelId, &(String, String))| s == session && b == block;
        let window = self.rex_windows.iter().find(of).map(|(id, _)| *id);
        if let Some(Some(tl)) = window.and_then(|id| self.toplevels.get(id)) {
            info!(block, "a page's block is gone, closing its window");
            tl.surface.send_close();
        }
    }

    pub(crate) fn launch_claim(&self, surface: &WlSurface, waited: bool) -> Claim {
        let by_token = |token: &String| self.launching.iter().position(|l| l.token == *token);
        let token = self.pending_activation.get(surface).and_then(by_token);
        let client = surface.client();
        let pid = client.and_then(|c| c.get_credentials(&self.dh).ok());
        let pid = pid.map(|c| c.pid);
        let ancestor = pid.and_then(|pid| u32::try_from(pid).ok()).and_then(|pid| {
            let pids: Vec<u32> = self.launching.iter().map(|l| l.pid).collect();
            provenance::match_ancestry(&pids, &provenance::ancestry(pid))
        });
        let page = |l: &Launching| page::block_of(&l.app_id).is_some();
        let hosts = &self.rex.pages.hosts;
        let shared = pid.is_some_and(|pid| hosts.values().any(|host| *host == pid))
            || ancestor.is_some_and(|i| page(&self.launching[i]));
        provenance::claim(token, ancestor, shared, waited)
    }

    pub(crate) fn park_page_window(&mut self, surface: &ToplevelSurface) -> bool {
        if self.launch_claim(surface.wl_surface(), false) != Claim::Wait {
            return false;
        }
        let parked = (surface.clone(), Instant::now());
        self.rex.pages.parked.push(parked);
        self.needs_render = true;
        true
    }

    pub(crate) fn page_token_came(&mut self, surface: &WlSurface, token: &str) -> bool {
        let launches = self.launching.iter().map(|l| l.token.as_str());
        if !provenance::awaited(launches, token) {
            return false;
        }
        let parked = &mut self.rex.pages.parked;
        let Some(at) = parked.iter().position(|(p, _)| p.wl_surface() == surface) else {
            return false;
        };
        let (toplevel, _) = parked.remove(at);
        self.pending_activation
            .insert(surface.clone(), token.to_owned());
        self.place_waited(&toplevel);
        true
    }

    /// What configured it while it waited (its dialog hint, its decoration) may
    /// have had it draw already, and then no first buffer is to come.
    fn place_waited(&mut self, surface: &ToplevelSurface) {
        self.register_toplevel(surface.clone());
        self.configure_maximized(surface);
        self.join_on_first_buffer(surface.wl_surface());
    }

    pub(crate) fn poll_pages(&mut self, now: Instant) {
        let pages = &mut self.rex.pages;
        pages.parked.retain(|(surface, _)| surface.alive());
        let over =
            |since: &Instant| now.saturating_duration_since(*since) >= provenance::TOKEN_WAIT;
        let late: Vec<ToplevelSurface> = pages
            .parked
            .extract_if(.., |(_, since)| over(since))
            .map(|(surface, _)| surface)
            .collect();
        let silent = |a: &mut Asked| now >= a.until;
        let unanswered: Vec<Asked> = pages.asked.extract_if(.., silent).collect();
        for surface in late {
            info!("a page host's window came without a token");
            self.place_waited(&surface);
        }
        for asked in unanswered {
            let none = Err("the Rex server is not answering".to_owned());
            self.tell_asker(&asked.asker, &none);
        }
    }

    pub(crate) fn page_answered(&mut self, ask: u64, made: &Result<(String, Vec<String>), String>) {
        let asked = &mut self.rex.pages.asked;
        let Some(at) = asked.iter().position(|a| a.ask == ask) else {
            return;
        };
        let asked = asked.remove(at);
        self.tell_asker(&asked.asker, made);
    }

    /// Comes before the page's window is started, which takes its side from
    /// `left`.
    fn tell_asker(&mut self, asker: &Asker, made: &Result<(String, Vec<String>), String>) {
        match asker.told(made) {
            Outcome::Answer(line) => {
                if let Asker::Socket { reply, .. } = asker {
                    let _ = reply.send(line);
                }
            }
            Outcome::Opens(blocks, Side::Left) => self.rex.pages.left.extend(blocks),
            Outcome::Opens(_, Side::Right) => {}
            Outcome::Browse { url, side, says } => {
                self.say("rex", Said::News(says));
                self.open_url_as(&url, side, false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_asker_is_answered_with_the_block_or_why_there_is_none() {
        let made = Ok(("session:s".to_owned(), vec!["block:b".to_owned()]));
        assert_eq!(answer(&made), "ok block:b\n");
        assert_eq!(answer(&Err("no creator".into())), "err no creator\n");
    }

    #[test]
    fn a_typed_address_with_no_page_opens_in_the_browser_on_its_side() {
        let asker = Asker::Address {
            url: "https://example.org".into(),
            side: Side::Left,
        };
        let made = Ok(("session:s".to_owned(), vec!["block:b".to_owned()]));
        let opens = Outcome::Opens(vec!["block:b".into()], Side::Left);
        assert_eq!(asker.told(&made), opens);
        let browse = Outcome::Browse {
            url: "https://example.org".into(),
            side: Side::Left,
            says: "no page · no creator".into(),
        };
        assert_eq!(asker.told(&Err("no creator".into())), browse);
    }

    #[test]
    fn the_control_socket_is_answered_and_never_sent_to_the_browser() {
        let (reply, _heard) = std::sync::mpsc::sync_channel(1);
        let url = "https://example.org".into();
        let asker = Asker::Socket { url, reply };
        let err = Outcome::Answer("err no creator\n".into());
        assert_eq!(asker.told(&Err("no creator".into())), err);
        let made = Ok(("session:s".to_owned(), vec!["block:b".to_owned()]));
        assert_eq!(asker.told(&made), Outcome::Answer("ok block:b\n".into()));
    }
}
