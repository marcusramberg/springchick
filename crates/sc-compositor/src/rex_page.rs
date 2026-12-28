//! The windows of a session's web pages. Each is a launch of `webxy`, whose
//! one process draws them all: a window is its page's by the token of that
//! launch, and waits for it ([`provenance::claim`]).

use std::time::Instant;

use sc_rex::page;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::wayland::shell::xdg::ToplevelSurface;
use tracing::{info, warn};

use crate::notices::Said;
use crate::opening::Opening;
use crate::pip::is_pip_title;
use crate::provenance::{self, Claim};
use crate::state::State;
use crate::toplevel::title_of;
use crate::ui_state::ToplevelId;

#[derive(Default)]
pub(crate) struct Pages {
    parked: Vec<(ToplevelSurface, Instant)>,
    said_missing: bool,
}

impl Pages {
    pub(crate) fn waiting(&self) -> bool {
        !self.parked.is_empty()
    }
}

impl State {
    pub(crate) fn open_page(&mut self, session: &str, block: &str, opening: Opening) {
        let Some(endpoint) = self.rex_endpoint(session).map(str::to_owned) else {
            return;
        };
        let default = sc_env::runtime_dir(std::env::var_os).map(|dir| dir.join("rex/server.sock"));
        let default = default.as_deref().and_then(|path| path.to_str());
        let program = crate::launcher::beside(page::PROGRAM);
        let server = page::server(&endpoint, default);
        let argv = page::command(&program, block, server);
        let entry = sc_catalog::AppEntry {
            id: page::launch_id(block),
            name: page::PROGRAM.to_owned(),
            exec: argv.join(" "),
            ..Default::default()
        };
        let command = sc_catalog::LaunchCommand { argv, cwd: None };
        if !self.launch_with(&entry, Some(command), &entry.id, opening) {
            warn!(block, program, "a page's window could not be started");
            return self.say_no_page_window();
        }
        if let Some(launch) = self.launching.last_mut() {
            launch.block = Some((session.to_owned(), block.to_owned()));
        }
    }

    pub(crate) fn say_no_page_window(&mut self) {
        if !std::mem::replace(&mut self.rex.pages.said_missing, true) {
            let text = format!("{} showed no window · a page stays closed", page::PROGRAM);
            self.say("rex", Said::News(text));
        }
    }

    /// Window `id` shows the page `block` of `session`, which may be gone
    /// since the window was asked for.
    pub(crate) fn page_window_came(&mut self, id: ToplevelId, session: &str, block: &str) {
        info!(toplevel = id, block, "a page's window came");
        self.rex.pages.said_missing = false;
        let Some(Some(tl)) = self.toplevels.get(id) else {
            return;
        };
        if !self.rex.attached.has(session, block) {
            tl.surface.send_close();
        }
    }

    pub(crate) fn launch_claim(&self, surface: &WlSurface, waited: bool) -> Claim {
        let by_token = |token: &String| self.launching.iter().position(|l| l.token == *token);
        let token = self.pending_activation.get(surface).and_then(by_token);
        let client = surface.client();
        let pid = client.and_then(|c| c.get_credentials(&self.dh).ok());
        let pid = pid.and_then(|c| u32::try_from(c.pid).ok());
        let ancestor = pid.and_then(|pid| {
            let pids: Vec<u32> = self.launching.iter().map(|l| l.pid).collect();
            provenance::match_ancestry(&pids, &provenance::ancestry(pid))
        });
        let mut pages = self.launching.iter().filter(|l| l.block.is_some());
        let shared = pid.is_some_and(|pid| pages.any(|l| provenance::same_program(l.pid, pid)));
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

    /// A picture-in-picture panel is no page's window, so no token is to come.
    pub(crate) fn release_pip(&mut self, surface: &ToplevelSurface) {
        let parked = &mut self.rex.pages.parked;
        let Some(at) = parked.iter().position(|(p, _)| p == surface) else {
            return;
        };
        if is_pip_title(&title_of(surface.wl_surface())) {
            parked.remove(at);
            self.register_toplevel(surface.clone());
            self.configure_maximized(surface);
        }
    }

    /// What configured it while it waited (its dialog hint, its decoration) may
    /// have had it draw already, and then no first buffer is to come.
    fn place_waited(&mut self, surface: &ToplevelSurface) {
        self.register_toplevel(surface.clone());
        self.configure_maximized(surface);
        self.join_on_first_buffer(surface.wl_surface());
    }

    pub(crate) fn poll_pages(&mut self, now: Instant) {
        let awaited = self.launching.iter().any(|l| l.block.is_some());
        let pages = &mut self.rex.pages;
        pages.parked.retain(|(surface, _)| surface.alive());
        let over =
            |since: &Instant| !provenance::waits(now.saturating_duration_since(*since), awaited);
        let late: Vec<ToplevelSurface> = pages
            .parked
            .extract_if(.., |(_, since)| over(since))
            .map(|(surface, _)| surface)
            .collect();
        for surface in late {
            info!("a page host's window came without a token");
            self.place_waited(&surface);
        }
    }
}
