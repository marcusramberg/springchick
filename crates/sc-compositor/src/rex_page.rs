//! Rex web page blocks: each one's window is `webxy`'s, started once for
//! the block as an app is launched, in the block's place in its session's
//! workspace ([`sc_rex::page`]).
//!
//! One `webxy` process draws every page's window, so the program started
//! for a block may only hand its window to one already running. The
//! window is the block's by the activation token of its launch, never by
//! its process: a window of such a process that came without a token waits
//! for it ([`crate::provenance::claim`]).
//!
//! A page's window is closed as a user closes one, by asking its toplevel:
//! the scope of the launch that started the shared process holds every
//! page's window.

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

/// How long the server has to make a page before its asker is answered.
pub(crate) const ANSWER: Duration = Duration::from_secs(5);

/// A page whose window is on its way.
pub(crate) struct Coming {
    /// Session and block.
    pub block: (String, String),
    pub beside: bool,
    /// Its block went from its session since: the window closes as it comes.
    shut: bool,
}

/// Who asked for a new page on `url`, as it was typed.
pub(crate) enum Asker {
    /// The control socket's `page`, which `reply` answers.
    Socket {
        url: String,
        reply: SyncSender<String>,
    },
    /// The omnibar's address, to open on `side` of the focused window.
    Address { url: String, side: Side },
}

impl Asker {
    pub(crate) fn url(&self) -> &str {
        match self {
            Asker::Socket { url, .. } | Asker::Address { url, .. } => url,
        }
    }

    /// What is done for the asker once the server made its page, or why
    /// there is none.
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

/// What an asker gets.
#[derive(Debug, PartialEq)]
enum Outcome {
    /// Its line on the control socket, and nothing else.
    Answer(String),
    /// The blocks' windows, on this side of the focused one.
    Opens(Vec<String>, Side),
    /// The address in the browser after all, on the side it was asked for.
    Browse {
        url: String,
        side: Side,
        says: String,
    },
}

/// A new page asked of a watch, and who waits to hear of it.
struct Asked {
    ask: u64,
    until: Instant,
    asker: Asker,
}

#[derive(Default)]
pub(crate) struct Pages {
    pub coming: Vec<Coming>,
    /// The process of each page's window: one that draws for every page.
    hosts: HashMap<ToplevelId, i32>,
    /// Windows of such a process waiting for their token, and since when.
    parked: Vec<(ToplevelSurface, Instant)>,
    asked: Vec<Asked>,
    /// The blocks made for an address that opens left of the focused window,
    /// until each one's window is started.
    left: HashSet<String>,
    /// That `webxy` could not be started was said, and it has not started
    /// since.
    said_missing: bool,
}

impl Pages {
    /// Whether a window waits for its token: the frame loop keeps turning
    /// until it is registered.
    pub(crate) fn waiting(&self) -> bool {
        !self.parked.is_empty()
    }

    /// A page was asked of a watch as `ask`; `asker` hears how it went, by
    /// `until` at the latest.
    pub(crate) fn ask(&mut self, ask: u64, asker: Asker, until: Instant) {
        self.asked.push(Asked { ask, until, asker });
    }
}

/// What the control socket's `page` is answered.
fn answer(made: &Result<(String, Vec<String>), String>) -> String {
    match made {
        Ok((_, blocks)) => format!("ok {}\n", blocks.join(" ")),
        Err(why) => format!("err {why}\n"),
    }
}

impl State {
    /// Starts `webxy` on the session's page `block`, as an app is launched:
    /// its window takes the block's place, beside the focused window with
    /// `beside`.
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

    /// The page the launch named `launch` is the window of, when it is one
    /// still on its way.
    pub(crate) fn claim_page(&mut self, launch: &str) -> Option<Coming> {
        let block = page::block_of(launch)?;
        let coming = &mut self.rex.pages.coming;
        let at = coming.iter().position(|c| c.block.1 == block)?;
        Some(coming.remove(at))
    }

    /// Window `id` is page `coming`'s. One whose block went while it was on
    /// its way, or whose session is let go, closes again.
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

    /// Window `id` closed.
    pub(crate) fn page_window_went(&mut self, id: ToplevelId) {
        self.rex.pages.hosts.remove(&id);
    }

    /// The launch named `launch` was given up on with no window.
    pub(crate) fn page_unopened(&mut self, launch: &str) {
        if self.claim_page(launch).is_some() {
            warn!(launch, "a page's window did not come");
            self.say_no_page_window();
        }
    }

    /// The session's page `block` is gone from it: its window closes, as
    /// one closed by hand does, and one on its way closes as it comes.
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

    /// Which launch `surface`'s new window belongs to
    /// ([`provenance::claim`]); `waited` once its token had its time.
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

    /// Whether a new window is kept back until its token comes: one of the
    /// process that draws every page, which no token names yet.
    pub(crate) fn park_page_window(&mut self, surface: &ToplevelSurface) -> bool {
        if self.launch_claim(surface.wl_surface(), false) != Claim::Wait {
            return false;
        }
        let parked = (surface.clone(), Instant::now());
        self.rex.pages.parked.push(parked);
        self.needs_render = true;
        true
    }

    /// `token` was presented for `surface`. True when that is a window
    /// waiting for it, which is registered now as its launch's. A token
    /// that is no launch's ([`provenance::awaited`]) leaves it waiting.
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

    /// Registers a window that waited for its token. What configured it
    /// meanwhile (its dialog hint, its decoration) may have had it draw
    /// already, and then no first buffer is to come: it joins now.
    fn place_waited(&mut self, surface: &ToplevelSurface) {
        self.register_toplevel(surface.clone());
        self.configure_maximized(surface);
        self.join_on_first_buffer(surface.wl_surface());
    }

    /// Once per loop turn: a window whose token never came is registered
    /// without, and an asker the server left waiting is answered.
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

    /// The watch answered the page asked as `ask`.
    pub(crate) fn page_answered(&mut self, ask: u64, made: &Result<(String, Vec<String>), String>) {
        let asked = &mut self.rex.pages.asked;
        let Some(at) = asked.iter().position(|a| a.ask == ask) else {
            return;
        };
        let asked = asked.remove(at);
        self.tell_asker(&asked.asker, made);
    }

    /// Does what the asker gets ([`Asker::told`]). A page's window is started
    /// after this, by its session.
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
