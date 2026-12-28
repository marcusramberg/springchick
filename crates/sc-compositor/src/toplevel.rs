//! App window lifecycle: register/close, launch/raise, keyboard focus,
//! decorations, and rotation.

use smithay::desktop::PopupManager;
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::shell::xdg::dialog::ToplevelDialogHint;
use smithay::wayland::text_input::TextInputSeat;
use smithay::wayland::shell::xdg::{SurfaceCachedState, ToplevelSurface, XdgToplevelSurfaceData};
use smithay::wayland::xdg_activation::{XdgActivationToken, XdgActivationTokenData};

use sc_layout::Side;
use sc_shell_model::persist;

use tracing::{info, warn};

use crate::launcher::spawn_command;
use crate::state::{AppToplevel, Launching, State};
use crate::ui_state::{self, transition, ToplevelId, UiEvent, UiState, ZoomOrigin};
use crate::workspaces::RowId;
use crate::{content_type, keybinds, provenance, rotation};

/// How long a token from [`State::origin_token`] waits for a window.
const ORIGIN_TOKEN_LIFE: std::time::Duration = std::time::Duration::from_secs(120);

impl State {
    pub(crate) fn handle_return_home(&mut self) {
        // End any keyboard switch, or releasing the modifier would commit a card
        // over the Home the user asked for.
        self.kbd_switch = None;
        let origin = self.home_origin();
        transition(&mut self.ui, UiEvent::ReturnHome { origin });
    }

    /// The foreground app's own icon, not `last_origin`, which may belong to
    /// another app after switching.
    pub(crate) fn home_origin(&self) -> ZoomOrigin {
        let app_id = match self
            .ui
            .foreground_toplevel()
            .and_then(|tid| self.toplevels.get(tid))
            .and_then(|s| s.as_ref())
        {
            Some(tl) => tl.app_id.clone(),
            None => return self.last_origin,
        };
        let (w, h) = self.output_size_f();
        let layout = sc_layout::compute(w, h, self.chrome(), 0, &self.model);
        layout
            .grid
            .iter()
            .find(|s| s.app_id == app_id)
            .map(|s| ZoomOrigin::icon((s.icon_rect.center_x(), s.icon_rect.center_y())))
            .unwrap_or_else(|| ZoomOrigin::icon((w / 2.0, h / 2.0)))
    }

    /// Keyboard equivalent of `fullscreen_request`. Only sends the configure;
    /// rotation and the OSK zone follow the commit, as for the client path.
    pub(crate) fn toggle_fullscreen(&mut self) {
        let Some(surface) = self.foreground_toplevel_surface() else {
            return;
        };
        if self.foreground_is_fullscreen() {
            self.configure_maximized(&surface);
        } else {
            self.configure_fullscreen(&surface);
        }
        self.needs_render = true;
    }

    /// Search, as the Home pull-down and the `search` action ask for it:
    /// the omnibar, if it is not up already.
    pub(crate) fn open_search(&mut self) {
        self.search_arm = None;
        self.cancel_page_drag();
        self.pending_launch = None;
        if !self.omnibar.open {
            self.toggle_omnibar();
        }
    }

    /// Takes a window, not an app: with several open, the caller (the icon
    /// menu's per-window rows) is choosing against "most recent".
    pub(crate) fn raise_toplevel(&mut self, tid: ToplevelId, origin: ZoomOrigin) {
        let Some(Some(tl)) = self.toplevels.get(tid) else {
            return;
        };
        let app_id = tl.app_id.clone();
        self.last_origin = origin;
        self.workspaces.focus(tid);
        transition(
            &mut self.ui,
            UiEvent::AppMapped {
                toplevel: tid,
                app_id,
                origin,
                open_mode: ui_state::OpenMode::Zoom,
            },
        );
    }

    pub(crate) fn toplevel_title(&self, tid: ToplevelId) -> String {
        let Some(Some(tl)) = self.toplevels.get(tid) else {
            return String::new();
        };
        smithay::wayland::compositor::with_states(tl.surface.wl_surface(), |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .and_then(|d| d.lock().ok().and_then(|d| d.title.clone()))
        })
        .unwrap_or_default()
    }

    /// Front window first, so "raise the app" lands there.
    pub(crate) fn instances(&self, app_id: &str) -> Vec<ToplevelId> {
        self.workspaces
            .windows()
            .into_iter()
            .filter(|id| {
                self.toplevels
                    .get(*id)
                    .and_then(|s| s.as_ref())
                    .is_some_and(|tl| tl.app_id == app_id)
            })
            .collect()
    }

    pub(crate) fn launch_or_raise(&mut self, app_id: &str, origin: ZoomOrigin) {
        self.last_origin = origin;

        // Frecency is recorded at map (`register_toplevel`), so launches that bypass
        // this count too.
        if let Some(&idx) = self.instances(app_id).first() {
            self.workspaces.focus(idx);
            transition(
                &mut self.ui,
                UiEvent::AppMapped {
                    toplevel: idx,
                    app_id: app_id.to_string(),
                    origin,
                    open_mode: ui_state::OpenMode::Zoom,
                },
            );
            return;
        }
        if let Some(window) = self.rex_app_window(app_id) {
            self.go_to_window(window);
            return;
        }

        self.spawn_instance(app_id, origin, Side::Right);
    }

    /// Tracked in `launching` for the pulse and for attribution. Several may be
    /// in flight. Its window opens on `side` of the one focused now.
    pub(crate) fn spawn_instance(&mut self, app_id: &str, origin: ZoomOrigin, side: Side) {
        self.last_origin = origin;
        let Some(entry) = self.app_catalog.get(app_id).cloned() else {
            return;
        };
        self.thaw_instances(app_id);
        self.launch(&entry, app_id, side);
    }

    /// A single-instance app D-Bus-activates the running one, which must
    /// be awake to answer.
    fn thaw_instances(&mut self, app_id: &str) {
        let units: Vec<_> = self
            .instances(app_id)
            .into_iter()
            .filter_map(|t| self.toplevel_unit(t))
            .collect();
        for unit in units {
            self.freezer.thaw(&unit.unit, &self.resources);
        }
    }

    /// In a new window of the browser that opens such links, on `side` of
    /// the one focused now. When that browser is webxy and the workspace in
    /// view holds a Rex session, the address is a page of the session: a
    /// block, which the session keeps. The browser opens it after all when
    /// no page comes of it ([`crate::rex_page`]).
    pub(crate) fn open_url(&mut self, url: &str, side: Side) {
        self.open_url_as(url, side, true);
    }

    pub(crate) fn open_url_as(&mut self, url: &str, side: Side, page: bool) {
        let scheme = url.split_once("://").map_or("https", |(s, _)| s);
        let mime = |scheme: &str| format!("x-scheme-handler/{}", scheme.to_ascii_lowercase());
        let browser = sc_catalog::defaults_for(&mime(scheme), std::env::var_os)
            .into_iter()
            .chain(sc_catalog::defaults_for(&mime("https"), std::env::var_os))
            .find_map(|id| self.app_catalog.get(&id).cloned());
        let Some(entry) = browser else {
            let said = format!("No browser opens {scheme} links: {url}");
            self.say("browser", crate::notices::Said::News(said));
            return;
        };
        let webxy = sc_rex::page::is_browser(&entry.id);
        if page && webxy {
            let url = url.to_owned();
            let asker = crate::rex_page::Asker::Address { url, side };
            if self.rex_page(asker).is_ok() {
                return;
            }
        }
        self.thaw_instances(&entry.id);
        let mut command = sc_catalog::open_url_command(&entry, url);
        if let Some(webxy) = command.as_mut().filter(|_| webxy) {
            webxy.argv.push(sc_rex::page::WINDOW.to_owned());
        }
        self.launch_with(&entry, command, &entry.id, side);
    }

    /// Spawns `entry` as a launch of `app_id`, which its window will be
    /// attributed to. A terminal app opens in a Rex block when it can
    /// ([`Self::rex_app`]).
    pub(crate) fn launch(&mut self, entry: &sc_catalog::AppEntry, app_id: &str, side: Side) {
        if entry.terminal {
            if let Some(mut command) = sc_catalog::terminal_app_command(entry) {
                // The block starts it with no shell to search a PATH.
                if let Some(program) = sc_env::which(&command.argv[0], std::env::var_os) {
                    command.argv[0] = program.to_string_lossy().into_owned();
                }
                let app = crate::rex_blocks::App {
                    id: app_id.to_string(),
                    argv: command.argv,
                    cwd: command.cwd,
                };
                if self.rex_app(app) {
                    return;
                }
            }
        }
        self.launch_with(entry, sc_catalog::launch_command(entry), app_id, side);
    }

    /// A terminal app whose Rex session didn't come, in a plain terminal.
    pub(crate) fn launch_outside_rex(&mut self, app_id: &str) {
        let Some(entry) = self.app_catalog.get(app_id).cloned() else {
            return;
        };
        self.launch_with(
            &entry,
            sc_catalog::launch_command(&entry),
            app_id,
            Side::Right,
        );
    }

    pub(crate) fn launch_with(
        &mut self,
        entry: &sc_catalog::AppEntry,
        command: Option<sc_catalog::LaunchCommand>,
        app_id: &str,
        side: Side,
    ) -> bool {
        let token = self.mint_activation_token(app_id);
        let scope = crate::launcher::next_scope(app_id);
        let socket = &self.wayland_socket;
        if let Some(child) = spawn_command(entry, command, socket, &token, scope.as_deref()) {
            self.launching.push(Launching {
                app_id: app_id.to_string(),
                pid: child.id(),
                child,
                token,
                started: std::time::Instant::now(),
                left_of: match side {
                    Side::Left => self.workspaces.focused(),
                    Side::Right => None,
                },
            });
            return true;
        }
        false
    }

    /// Tagged with our catalog id, which is what attribution needs back.
    fn mint_activation_token(&mut self, app_id: &str) -> String {
        let data = XdgActivationTokenData {
            app_id: Some(app_id.to_string()),
            ..Default::default()
        };
        let (token, _) = self.xdg_activation_state.create_external_token(data);
        token.as_str().to_string()
    }

    /// Activation token for this surface first, then process ancestry (which
    /// survives wrappers that drop the token), then a launch handed off to
    /// the running app the window's client is. Removing the entry stops the
    /// pulse and prevents a second window claiming it.
    ///
    /// A window of the process that draws every web page is its token's
    /// launch alone ([`provenance::claim`]): its ancestry names only the
    /// page that started the process.
    fn claim_launch(&mut self, surface: &WlSurface) -> Option<Launching> {
        let claim = self.launch_claim(surface, true);
        self.pending_activation.remove(surface);
        if let provenance::Claim::Launch(i) = claim {
            return Some(self.launching.remove(i));
        }
        let app_id = &self
            .toplevels
            .get(self.origin_of(surface)?)?
            .as_ref()?
            .app_id;
        let i = self.launching.iter_mut().position(|l| {
            &l.app_id == app_id
                && provenance::Child::of(&mut l.child) == provenance::Child::HandedOff
        })?;
        Some(self.launching.remove(i))
    }

    /// Reaps failed launches and gives up on those [`provenance::over`] says
    /// are over. Mapped windows are handled in `register_toplevel`.
    pub(crate) fn poll_launching(&mut self) {
        // Every launch outcome funnels through here, so reap here.
        keybinds::reap(&mut self.children);

        if !self.uninstalling.is_empty() {
            let before = self.uninstalling.len();
            keybinds::reap(&mut self.uninstalling);
            if self.uninstalling.len() < before {
                self.reload_catalog();
                self.needs_render = true;
            }
        }

        let mut done = Vec::new();
        for (i, l) in self.launching.iter_mut().enumerate() {
            let child = provenance::Child::of(&mut l.child);
            let web = sc_web::browser::block_of(&l.app_id).is_some();
            let page = sc_rex::page::block_of(&l.app_id).is_some();
            let running = child == provenance::Child::Running;
            if sc_web::browser::over(web, l.started.elapsed(), child == provenance::Child::Failed)
                .or_else(|| sc_rex::page::over(page, l.started.elapsed(), running))
                .unwrap_or_else(|| provenance::over(l.started.elapsed(), child))
            {
                done.push(i);
            }
        }
        // Back to front so earlier indices stay valid.
        for i in done.into_iter().rev() {
            self.give_up_launch(i);
        }
    }

    /// Forgets the token too, so the pool doesn't grow all session.
    fn give_up_launch(&mut self, i: usize) {
        let l = self.launching.remove(i);
        self.forget_token(&l.token);
        self.children.push(l.child);
        self.web_unopened(&l.app_id);
        self.page_unopened(&l.app_id);
    }

    /// The window whose surface the token presented for `surface` was made
    /// for. Read before [`Self::claim_launch`] takes the token.
    fn token_origin(&self, surface: &WlSurface) -> Option<ToplevelId> {
        let token = self.pending_activation.get(surface)?;
        let data = self
            .xdg_activation_state
            .data_for_token(&XdgActivationToken::from(token.clone()))?;
        self.toplevel_id(data.surface.as_ref()?)
    }

    /// The window a client's new window came from ([`provenance::origin`]).
    fn origin_of(&self, surface: &WlSurface) -> Option<ToplevelId> {
        let pid = surface.client()?.get_credentials(&self.dh).ok()?.pid;
        self.origin_of_pid(u32::try_from(pid).ok()?)
    }

    /// A token for `XDG_ACTIVATION_TOKEN` whose origin is the window process
    /// `pid` runs in. Tokens no window took are dropped after a while.
    pub(crate) fn origin_token(&mut self, pid: u32) -> Option<String> {
        let origin = self.origin_of_pid(pid)?;
        let surface = self
            .toplevels
            .get(origin)?
            .as_ref()?
            .surface
            .wl_surface()
            .clone();
        let stale = |d: &XdgActivationTokenData| {
            d.surface.is_some() && d.timestamp.elapsed() > ORIGIN_TOKEN_LIFE
        };
        self.xdg_activation_state.retain_tokens(|_, d| !stale(d));
        let data = XdgActivationTokenData {
            surface: Some(surface),
            ..Default::default()
        };
        let (token, _) = self.xdg_activation_state.create_external_token(data);
        Some(token.as_str().to_string())
    }

    /// The window process `pid` came from ([`provenance::origin`]); of a
    /// client's several, the one the user was in last.
    fn origin_of_pid(&self, pid: u32) -> Option<ToplevelId> {
        let recent = self.workspaces.recent();
        let rest = (0..self.toplevels.len()).filter(|t| !recent.contains(t));
        let windows: Vec<(ToplevelId, u32)> = recent
            .iter()
            .copied()
            .chain(rest)
            .filter_map(|t| {
                let tl = self.toplevels.get(t)?.as_ref()?;
                let client = tl.surface.wl_surface().client()?;
                let pid = client.get_credentials(&self.dh).ok()?.pid;
                Some((t, u32::try_from(pid).ok()?))
            })
            .collect();
        let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
        let block = provenance::rex_block(&environ).and_then(|block| {
            let of = |(_, b): &(String, String)| b == block;
            self.rex_windows
                .iter()
                .find(|(_, sb)| of(sb))
                .map(|(t, _)| *t)
        });
        provenance::origin(&provenance::ancestry(pid), &windows, block)
    }

    /// Whether a window coming from `origin` comes forward: only while the
    /// user is in that window, or presses its picture-in-picture panel.
    pub(crate) fn comes_forward_from(&self, origin: ToplevelId) -> bool {
        self.in_front() == Some(origin) || self.pip(origin)
    }

    /// The window the user is in, if any.
    pub(crate) fn in_front(&self) -> Option<ToplevelId> {
        match self.ui {
            UiState::App { toplevel, .. } => Some(toplevel),
            _ => None,
        }
    }

    fn forget_token(&mut self, token: &str) {
        self.xdg_activation_state
            .remove_token(&XdgActivationToken::from(token.to_string()));
    }

    pub(crate) fn register_toplevel(&mut self, surface: ToplevelSurface) -> ToplevelId {
        self.close_omnibar();
        let wl_app_id = smithay::wayland::compositor::with_states(surface.wl_surface(), |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .and_then(|d| d.lock().ok().and_then(|d| d.app_id.clone()))
        })
        .unwrap_or_default();

        // Identity comes from the launch when one claims this window (see
        // `provenance`). Unclaimed windows get `unknown_N` unless the client id
        // matches the catalog; `resolve_app_id` may still fix them.
        let coming = self.claim_coming(surface.wl_surface());
        let from_term = coming.is_some();
        let token_origin = self.token_origin(surface.wl_surface());
        let claimed = (!from_term)
            .then(|| self.claim_launch(surface.wl_surface()))
            .flatten();
        let asked = self.launching.iter().any(Launching::pulsing);
        let after = (!from_term && claimed.is_none() && !asked)
            .then(|| token_origin.or_else(|| self.origin_of(surface.wl_surface())))
            .flatten()
            .filter(|&origin| !self.comes_forward_from(origin));
        let left_of = claimed.as_ref().and_then(|l| l.left_of);
        let page = claimed.as_ref().and_then(|l| self.claim_page(&l.app_id));
        let beside =
            coming.as_ref().is_some_and(|c| c.beside) || page.as_ref().is_some_and(|p| p.beside);
        let claimed_app_id = claimed
            .map(|l| {
                info!(
                    toplevel = self.toplevels.len(),
                    app_id = %l.app_id, wl_app_id = %wl_app_id,
                    "toplevel attributed to launch"
                );
                self.forget_token(&l.token);
                self.children.push(l.child);
                if page.is_some() {
                    return crate::rex::REX_APP_ID.to_owned();
                }
                l.app_id
            })
            .or_else(|| from_term.then(|| crate::rex::REX_APP_ID.to_owned()));
        if let Some(page) = &page {
            self.page_window_came(self.toplevels.len(), page, &surface);
        }
        let rex = coming.map(|c| c.block).or(page.map(|p| p.block));
        let id_from_launch = claimed_app_id.is_some();
        let app_id = if let Some(id) = claimed_app_id {
            id
        } else if !wl_app_id.is_empty() && self.app_catalog.contains_key(&wl_app_id) {
            wl_app_id.clone()
        } else {
            format!("unknown_{}", self.toplevels.len())
        };

        // Otherwise frecency waits for the real app_id in `app_id_changed`.
        // A Rex block is not an app to rank; an app in one is counted when
        // its block is made.
        let web = id_from_launch && sc_web::browser::block_of(&app_id).is_some();
        if id_from_launch && rex.is_none() && !web {
            self.record_launch(&app_id);
        }

        // So the client learns the scale and renders HiDPI.
        self.output.enter(surface.wl_surface());

        let id = self.toplevels.len();
        if web {
            self.web_window_came(id, &app_id);
        }
        if let Some(block) = rex {
            self.rex_windows.insert(id, block);
            if from_term {
                self.term_window_came(id);
            }
            if beside {
                self.open_beside(id);
            }
        }
        self.toplevels.push(Some(AppToplevel {
            surface,
            app_id: app_id.clone(),
            id_from_launch,
            wl_app_id,
            logged_size: None,
            rotation: rotation::Rotation::None,
            dialog: false,
            oversize: false,
            shown_at: None,
            left_of,
            after,
            opened_at: std::time::Instant::now(),
        }));

        if self.columns_mode() {
            self.awaiting_buffer.push(id);
            return id;
        }
        if after.is_some_and(|origin| self.workspaces.open_after(id, origin)) {
            info!(toplevel = id, origin = ?after, "opened beside its origin, behind");
            self.needs_render = true;
            return id;
        }
        let (rows, current) = self.workspaces.layout();
        let was = rows[current].to_vec();
        let was_row = self.workspaces.current_id();
        let quiet = self.rex_quiet(id);
        let aside = self.rex_aside(id).then(|| self.workspaces.focused());
        self.go_to_opening(id);
        self.workspaces.open(id, left_of);
        self.place_block(id);
        if let Some(before) = aside {
            self.settle_aside(before, &was);
            return id;
        }
        if quiet {
            self.settle_quiet(id, &was, was_row);
            return id;
        }
        self.before_map = Some((id, self.ui.clone(), was_row));
        transition(
            &mut self.ui,
            UiEvent::AppMapped {
                toplevel: id,
                app_id,
                origin: self.last_origin,
                open_mode: ui_state::OpenMode::Zoom,
            },
        );

        id
    }

    /// Wide outputs: a window joins its workspace with its first buffer,
    /// opening out at its column, from Home too.
    pub(crate) fn join_on_first_buffer(&mut self, surface: &WlSurface) {
        if self.awaiting_buffer.is_empty() || !crate::layer_shell::is_mapped(surface) {
            return;
        }
        let Some(id) = self.toplevel_id(surface) else {
            return;
        };
        let Some(i) = self.awaiting_buffer.iter().position(|&a| a == id) else {
            return;
        };
        self.awaiting_buffer.swap_remove(i);
        self.column_motion.arrive(id);
        let after = self.toplevels[id].as_ref().and_then(|tl| tl.after);
        if after.is_some_and(|origin| self.workspaces.open_after(id, origin)) {
            self.needs_render = true;
            return;
        }
        let left_of = self.toplevels[id].as_ref().and_then(|tl| tl.left_of);
        let (rows, current) = self.workspaces.layout();
        let was = rows[current].to_vec();
        let was_row = self.workspaces.current_id();
        let quiet = self.rex_quiet(id);
        let aside = self.rex_aside(id).then(|| self.workspaces.focused());
        self.go_to_opening(id);
        self.workspaces.open(id, left_of);
        if let Some(before) = aside {
            self.place_block(id);
            self.settle_aside(before, &was);
            return;
        }
        if quiet {
            self.place_block(id);
            self.settle_quiet(id, &was, was_row);
            return;
        }
        self.raise_toplevel_centered(id, false);
        self.place_block(id);
        self.needs_render = true;
    }

    /// A window that just opened beside a guess at its origin, its client's
    /// own window, and then presented a token from another (a browser already
    /// running opening a link): it goes beside that one instead, in front if
    /// the user is in it. Whether it moved.
    pub(crate) fn rehome(&mut self, id: ToplevelId, origin: ToplevelId) -> bool {
        let forward = self.comes_forward_from(origin);
        let Some(tl) = self.toplevels.get_mut(id).and_then(Option::as_mut) else {
            return false;
        };
        let Some(after) = provenance::rehome(tl.after, origin, tl.opened_at.elapsed(), forward)
        else {
            return false;
        };
        tl.after = after;
        info!(
            toplevel = id,
            origin, forward, "moved beside the origin its token names"
        );
        if self.awaiting_buffer.contains(&id) {
            return true;
        }
        self.workspaces.remove(id);
        self.workspaces.open_after(id, origin);
        if forward {
            self.raise_toplevel_activated(id);
        }
        self.needs_render = true;
        true
    }

    /// A window that opened in front, and then presented a token from a window
    /// the user isn't in (foot activates after its first commit): while it
    /// is still opening, it goes right of `origin`, and what was in front
    /// comes back.
    pub(crate) fn send_behind(&mut self, id: ToplevelId, origin: ToplevelId) {
        let opening = self.ui_opening(id);
        let Some(tl) = self.toplevels.get_mut(id).and_then(Option::as_mut) else {
            return;
        };
        if crate::layer_shell::is_mapped(tl.surface.wl_surface()) && !opening {
            return;
        }
        tl.after = Some(origin);
        if self.awaiting_buffer.contains(&id) {
            return;
        }
        let Some((_, ui, was)) = self.before_map.take_if(|(t, ..)| *t == id) else {
            return;
        };
        self.ui = ui;
        self.workspaces.remove(id);
        self.workspaces.open_after(id, origin);
        match self.in_front() {
            Some(front) => self.workspaces.focus(front),
            None => {
                self.workspaces.go_to_id(was);
            }
        }
        info!(toplevel = id, origin, "sent behind its origin");
        self.needs_render = true;
    }

    fn ui_opening(&self, id: ToplevelId) -> bool {
        matches!(self.ui, UiState::AppOpening { toplevel, .. } if toplevel == id)
    }

    /// Back to the window that was focused before a block made elsewhere was
    /// placed, or the workspace that was in view.
    fn settle_aside(&mut self, before: Option<ToplevelId>, was: &[ToplevelId]) {
        self.needs_render = true;
        match before {
            Some(w) => self.workspaces.focus(w),
            None => {
                if let Some(row) = self.workspaces.row_of_any(was) {
                    self.workspaces.go_to(row);
                }
            }
        }
    }

    /// Where the screen lands after a block that came back on start is placed.
    fn settle_quiet(&mut self, id: ToplevelId, was: &[ToplevelId], was_row: RowId) {
        self.needs_render = true;
        let session = self.rex_windows.get(&id).map(|(s, _)| s);
        let same = |w: &ToplevelId| self.rex_windows.get(w).map(|(s, _)| s) == session;
        if !was.iter().all(same) {
            self.workspaces.go_to_id(was_row);
            return;
        }
        let (rows, current) = self.workspaces.layout();
        if let Some(&land) = rows[current].first() {
            self.raise_toplevel_centered(land, true);
        }
    }

    /// A backgrounded app's commits can't change the frame. waydroid keeps
    /// committing on its own vsync, and rendering each one pins the DRM loop.
    /// Only tracked toplevels are judged; everything else renders.
    pub(crate) fn commit_affects_frame(&self, surface: &WlSurface) -> bool {
        let mut root = surface.clone();
        while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
            root = parent;
        }
        let owner = self.toplevels.iter().position(|slot| {
            slot.as_ref()
                .is_some_and(|tl| tl.surface.wl_surface() == &root)
        });
        commit_needs_frame(owner, &self.drawn_toplevels)
    }

    pub(crate) fn unregister_toplevel(&mut self, surface: &WlSurface) {
        let mut closed = None;
        let mut block = None;
        let mut in_front = false;
        for (idx, slot) in self.toplevels.iter_mut().enumerate() {
            if let Some(tl) = slot {
                if tl.surface.wl_surface() == surface {
                    closed = Some(idx);
                    *slot = None;
                    block = self.rex_windows.remove(&idx);
                    in_front = self.activated == Some(idx);
                    if in_front {
                        self.activated = None;
                    }
                    break;
                }
            }
        }
        if let Some(id) = closed {
            self.term_window_went(id, block, in_front);
            // It may name the closed window.
            self.before_map = None;
            self.forget_pip(id);
            self.forget_beside(id);
            self.page_window_went(id);
            self.web_closed(id);
            self.close_toplevel(id);
        }
    }

    /// A window the client closes hands the screen back to the app behind it
    /// (a dialog, or a portal's unparented GTK3 dialog in its own process).
    /// Only [`Self::close_front_app`] goes Home, and only off a wide output.
    pub(crate) fn close_toplevel(&mut self, id: ToplevelId) {
        self.detach_toplevel(id);
        let next = self.next_app();
        transition(&mut self.ui, UiEvent::ToplevelClosed { toplevel: id, next });
    }

    /// `detach_toplevel` has already pruned the closed id, so this is its
    /// neighbour. An emptied workspace is gone too: the one below takes over.
    pub(crate) fn next_app(&self) -> Option<(ToplevelId, String)> {
        let id = self.workspaces.focused()?;
        let tl = self.toplevels.get(id)?.as_ref()?;
        Some((id, tl.app_id.clone()))
    }

    /// Ask the client to close without a UI transition (the card is already
    /// gone). The slot stays until `toplevel_destroyed`: dropping the surface
    /// now would destroy the resource before `close` is flushed.
    pub(crate) fn detach_toplevel(&mut self, id: ToplevelId) {
        self.rex_closing(id);
        // A frozen app can't act on the close.
        if let Some(unit) = self.toplevel_unit(id) {
            self.freezer.thaw(&unit.unit, &self.resources);
        }
        if let Some(Some(tl)) = self.toplevels.get(id) {
            tl.surface.send_close();
        }
        self.unplace_toplevel(id);
    }

    /// Out of its column, its workspace and the switcher; the window lives.
    pub(crate) fn unplace_toplevel(&mut self, id: ToplevelId) {
        self.awaiting_buffer.retain(|&a| a != id);
        self.column_motion.forget(id);
        self.pull_switcher_view();
        self.workspaces.remove(id);
        self.sync_switcher();
    }

    pub(crate) fn close_front_app(&mut self) {
        let Some(id) = ui_state::desired_focus(&self.ui) else {
            return;
        };
        // Columns hand the focus to the neighbour, as a client's own close does.
        if self.columns_mode() {
            self.close_toplevel(id);
            return;
        }
        // Quitting the front app goes Home, even for a dialog.
        self.detach_toplevel(id);
        transition(
            &mut self.ui,
            UiEvent::ToplevelClosed {
                toplevel: id,
                next: None,
            },
        );
    }

    /// Centered zoom. `reorder = false` leaves the workspace focus to the
    /// caller.
    pub(crate) fn raise_toplevel_centered(&mut self, tid: ToplevelId, reorder: bool) {
        let Some(Some(tl)) = self.toplevels.get(tid) else {
            return;
        };
        let app_id = tl.app_id.clone();
        let (w, h) = self.output_size_f();
        self.last_origin = ZoomOrigin::icon((w / 2.0, h / 2.0));
        if reorder {
            self.workspaces.focus(tid);
        }
        transition(
            &mut self.ui,
            UiEvent::RaiseApp {
                toplevel: tid,
                app_id,
            },
        );
    }

    /// `dy` workspaces down, carrying the front window along with `carry`.
    /// An empty workspace shows Home.
    pub(crate) fn workspace_step(&mut self, dy: i32, carry: bool) {
        if let ui_state::UiState::Switcher { row, .. } = &self.ui {
            if !carry {
                let row = row.saturating_add_signed(dy as isize);
                transition(&mut self.ui, UiEvent::SwitcherGoRow { row });
                self.needs_render = true;
            }
            return;
        }
        let ok = match self.ui {
            ui_state::UiState::App { .. } => true,
            ui_state::UiState::Home { .. } => !carry,
            _ => false,
        };
        if !ok {
            return;
        }
        if carry {
            // The row left may be gone, so only `dy` tells the way.
            let moved = self.carry_focused(dy);
            self.show_workspace_toward(moved, dy);
        } else {
            let from = self.workspaces.marks().1 .0;
            let moved = self.workspaces.step_row(dy);
            self.show_workspace(moved, from);
        }
    }

    /// Straight to workspace `row`, counted from 0; past the end is the
    /// empty one.
    pub(crate) fn workspace_go(&mut self, row: usize) {
        match self.ui {
            ui_state::UiState::Switcher { .. } => {
                transition(&mut self.ui, UiEvent::SwitcherGoRow { row });
                self.needs_render = true;
            }
            ui_state::UiState::App { .. } | ui_state::UiState::Home { .. } => {
                let from = self.workspaces.marks().1 .0;
                let moved = self.workspaces.go_to(row);
                self.show_workspace(moved, from);
            }
            _ => {}
        }
    }

    /// Locks the workspace in view so it stays when it empties, or unlocks
    /// it; a banner says which. An empty one unlocked goes, and the one
    /// below takes over, as when its last window closes.
    pub(crate) fn toggle_workspace_lock(&mut self) {
        self.pull_switcher_view();
        let row = self.workspaces.current_id();
        let (_, current) = self.workspaces.layout();
        let label = match self.workspaces.names().swap_remove(current) {
            name if name.is_empty() => format!("workspace {}", current + 1),
            name => name,
        };
        let locked = self.workspaces.toggle_lock();
        let said = if locked { "locked" } else { "unlocked" };
        self.say(
            "workspaces",
            crate::notices::Said::Done(format!("{said} {label}")),
        );
        if self.workspaces.index_of(row).is_none() {
            self.sync_switcher();
            if matches!(self.ui, UiState::App { .. } | UiState::Home { .. }) {
                self.show_workspace_toward(true, 1);
            }
        }
        self.save_workspace_locks();
        self.refresh_omnibar(false);
        self.needs_render = true;
    }

    /// Keeps the locked workspaces for the next start, once they changed.
    pub(crate) fn save_workspace_locks(&mut self) {
        if !self.workspaces.take_locks_changed() {
            return;
        }
        let names = self.workspaces.locked_names();
        if names != self.model.locked_workspaces {
            self.model.locked_workspaces = names;
            self.save_model();
        }
    }

    /// The workspace `tid` is on goes one place up or down the stack. What
    /// is in view stays in view.
    pub(crate) fn move_workspace_of(&mut self, tid: ToplevelId, dy: i32) {
        self.pull_switcher_view();
        let Some(row) = self.workspaces.row_of_any(&[tid]) else {
            return;
        };
        let was = self.workspaces.marks().1 .0;
        if !self.workspaces.move_row(row, dy) {
            return;
        }
        // The same columns under another number: nothing slides.
        if self.column_row == was {
            self.column_row = self.workspaces.marks().1 .0;
        }
        self.sync_switcher();
        self.needs_render = true;
    }

    /// To `tid` where it lives: on a wide output its workspace slides in and
    /// the columns scroll to it, so it arrives among its neighbours.
    pub(crate) fn go_to_window(&mut self, tid: ToplevelId) {
        let here = matches!(
            self.ui,
            ui_state::UiState::App { .. } | ui_state::UiState::Home { .. }
        );
        if !self.columns_mode() || !here || self.awaiting_buffer.contains(&tid) {
            return self.raise_toplevel_activated(tid);
        }
        let from = self.workspaces.marks().1 .0;
        self.workspaces.focus(tid);
        self.slide_rows(from);
        self.raise_toplevel_centered(tid, false);
        self.show_minimap();
    }

    /// Puts the current workspace's focused window in front after a change
    /// of workspace from row `from`. An empty workspace shows Home.
    pub(crate) fn show_workspace(&mut self, moved: bool, from: usize) {
        let row = self.workspaces.marks().1 .0;
        self.show_workspace_toward(moved, row.cmp(&from) as i32);
    }

    /// [`Self::show_workspace`] after a change of workspace down (`dir` > 0)
    /// or up.
    pub(crate) fn show_workspace_toward(&mut self, moved: bool, dir: i32) {
        if moved && self.columns_mode() {
            self.slide_rows_toward(dir);
        }
        match self.workspaces.focused() {
            Some(tid) if moved => self.raise_toplevel_centered(tid, false),
            // The row slide is the whole transition; no zoom to an icon.
            None if moved && self.columns_mode() => {
                self.kbd_switch = None;
                self.ui = ui_state::UiState::home(0, 1);
            }
            None if moved => self.handle_return_home(),
            _ => {}
        }
        self.show_minimap();
    }

    /// After a step sideways or to another workspace under an app.
    pub(crate) fn show_minimap(&mut self) {
        let now = std::time::Instant::now();
        let wide = self.columns_mode();
        let strips = if wide {
            self.workspaces.strips(self.center_focused_column)
        } else {
            // No columns: each window is the whole screen, stacked or not.
            self.workspaces.screens()
        };
        match strips {
            Some((rows, current, scroll)) => {
                let labels = self.minimap_labels(now);
                self.minimap.show(rows, current, scroll, labels, now);
                if wide {
                    let (stacks, place) = self.workspaces.stacks();
                    self.minimap.stacked(stacks, place);
                }
            }
            // Home, which shows none.
            None => self.minimap.hide(),
        }
        self.needs_render = true;
    }

    /// One per workspace with windows: its name (if `minimap_names`) and machine.
    fn minimap_labels(&self, now: std::time::Instant) -> Vec<crate::minimap::Label> {
        use crate::minimap::Label;
        let (rows, _) = self.workspaces.layout();
        let names = self.workspaces.names();
        let marks = self.rex_marks(now);
        let hosts = self.rex_remote_hosts();
        rows.iter()
            .enumerate()
            .filter(|(_, windows)| !windows.is_empty())
            .map(|(i, _)| Label {
                name: if self.minimap_names {
                    names.get(i).cloned().unwrap_or_default()
                } else {
                    String::new()
                },
                host: hosts.get(i).cloned().flatten().unwrap_or_default(),
                cut: marks.get(i).copied().flatten().is_some_and(|m| m.cut),
            })
            .collect()
    }

    /// xdg-activation of a running app (e.g. a browser handed a URL).
    pub(crate) fn raise_activated_surface(&mut self, surface: &WlSurface) -> bool {
        let Some(tid) = self.toplevels.iter().position(|s| {
            s.as_ref()
                .is_some_and(|t| t.surface.wl_surface() == surface)
        }) else {
            return false;
        };
        // A picture-in-picture panel is already over everything.
        if !self.is_pip(surface) {
            self.raise_toplevel_activated(tid);
        }
        true
    }

    /// With another app fullscreen, slide in like a quick-switch; otherwise
    /// zoom from centre.
    pub(crate) fn raise_toplevel_activated(&mut self, tid: ToplevelId) {
        // It comes forward with its first buffer, where its launch put it.
        if self.awaiting_buffer.contains(&tid) {
            return;
        }
        let (current, current_app) = match &self.ui {
            ui_state::UiState::App { toplevel, app_id } if *toplevel != tid => {
                (*toplevel, app_id.clone())
            }
            _ => return self.raise_toplevel_centered(tid, true),
        };
        let Some(Some(tl)) = self.toplevels.get(tid) else {
            return;
        };
        let target = (tid, tl.app_id.clone());
        self.workspaces.focus(tid);
        let offset = sc_anim::Spring::zoom(0.0, -1.0);
        self.ui = ui_state::UiState::QuickSwitch {
            current,
            current_app,
            prev: None,
            next: Some(target.clone()),
            offset,
            commit: Some(target),
            releasing: true,
            start_x: 0.0,
            origin: sc_input::Pt { x: 0.5, y: 1.0 },
        };
        self.needs_render = true;
    }

    /// The Home-bar rightward swipe.
    pub(crate) fn slide_toplevel_from_home(&mut self, tid: ToplevelId) {
        let Some(Some(tl)) = self.toplevels.get(tid) else {
            return;
        };
        let app_id = tl.app_id.clone();
        let (w, h) = self.output_size_f();
        self.last_origin = ZoomOrigin::icon((w / 2.0, h / 2.0));
        self.workspaces.focus(tid);
        transition(
            &mut self.ui,
            UiEvent::AppMapped {
                toplevel: tid,
                app_id,
                // Unused by the slide; kept for the trip home.
                origin: self.last_origin,
                open_mode: ui_state::OpenMode::SlideFromLeft,
            },
        );
    }

    /// See `XdgShellHandler::app_id_changed`.
    pub(crate) fn resolve_app_id(&mut self, surface: &ToplevelSurface) {
        let wl_surface = surface.wl_surface().clone();
        let Some(id) = self.toplevels.iter().position(|s| {
            s.as_ref()
                .is_some_and(|t| t.surface.wl_surface() == &wl_surface)
        }) else {
            return;
        };
        let new_id = smithay::wayland::compositor::with_states(&wl_surface, |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .and_then(|d| d.lock().ok().and_then(|d| d.app_id.clone()))
        })
        .unwrap_or_default();
        if let Some(tl) = self.toplevels[id].as_mut() {
            tl.wl_app_id = new_id.clone();
        }
        // Only replace placeholders. A launch-owned id survives whatever the client
        // announces (`foot` for a `Terminal=true` entry).
        if !self.toplevels[id]
            .as_ref()
            .is_some_and(|t| !t.id_from_launch && t.app_id.starts_with("unknown_"))
        {
            return;
        }
        if new_id.is_empty() || !self.app_catalog.contains_key(&new_id) {
            return;
        }
        if let Some(tl) = self.toplevels[id].as_mut() {
            tl.app_id = new_id.clone();
        }
        info!(toplevel = id, app_id = %new_id, "toplevel app_id resolved");
        self.record_launch(&new_id);
        self.ui.retag_app(id, &new_id);
    }

    pub(crate) fn record_launch(&mut self, app_id: &str) {
        self.model
            .frecency
            .record_launch(app_id, sc_env::unix_secs());
        if let Err(e) = persist::save(&self.model, &persist::state_path()) {
            warn!(%e, "failed to save shell model after launch");
        }
    }

    /// Resize toplevels when the usable area changes (e.g. OSK up).
    pub(crate) fn recompute_layers(&mut self) {
        // Hold the app's size while a layer slides in, or the keyboard slides up
        // into a bare strip. `advance_frame` calls back when it lands.
        if self.layers.sliding() || self.layers.shrink_awaits_map(self.dpi) {
            return;
        }
        // Mid-slide sizes must be undone even if the guard held the final growth.
        let followed = self.slide_size.take().is_some();
        if self.layers.usable_changed(self.dpi).is_some() || followed {
            self.reconfigure_toplevels(self.layers.settled_usable(), false);
            self.regrow_background(self.layers.settled_usable());
            // Re-solve popups so an open menu flips instead of being covered.
            self.reconstrain_popups();
        }
    }

    /// Per frame while an OSK slides; `recompute_layers` lands the final size.
    pub(crate) fn follow_slide(&mut self) {
        // In transit the OSK slides inside the card over the window, so one
        // resize will do; easing would reflow it all the way.
        let transit = !matches!(self.ui, ui_state::UiState::App { .. });
        let Some(usable) = self.layers.sliding_usable(self.dpi, transit) else {
            return;
        };
        let size = (
            (usable.w as f64 / self.dpi).round() as i32,
            (usable.h as f64 / self.dpi).round() as i32,
        );
        if self.slide_size != Some(size) {
            self.slide_size = Some(size);
            self.reconfigure_toplevels(usable, false);
        }
    }

    /// `all`: the whole shell turned, so the windows behind are resized too
    /// and their cards stay upright.
    pub(crate) fn reconfigure_toplevels(&mut self, usable: sc_layout::Rect, all: bool) {
        let sizes: Vec<(i32, i32)> = (0..self.toplevels.len())
            .map(|tid| self.window_logical(Some(tid), usable))
            .collect();
        // What the geometry followed: the layer map arranges against the view,
        // which is upright while locked however `rotation` reads.
        let orientation = self.view_rotation();
        // Only the app in front (and the one just left, so its card stays
        // right) and the columns beside it need the OSK zone. The rest are
        // sized on raise (`resize_if_stale`), and a frozen app couldn't ack
        // anyway.
        let mut follow = vec![self.ui.foreground_toplevel(), self.last_app_toplevel];
        follow.extend(self.columns.iter().map(|(t, _)| Some(*t)));
        let mut thaw = Vec::new();
        for (tid, slot) in self.toplevels.iter_mut().enumerate() {
            let size = sizes[tid];
            let Some(slot) = slot else { continue };
            if self.pips.iter().any(|p| p.tid == tid) {
                continue;
            }
            // A fullscreen app owns the whole view; the usable area is not its
            // size, turned or not. `configure_fullscreen` sizes it instead.
            // Requested counts too: resizing one mid-negotiation would have it
            // commit fullscreen at the usable size, short of the screen.
            let entering = slot
                .surface
                .with_pending_state(|s| s.states.contains(xdg_toplevel::State::Fullscreen));
            if entering || surface_is_fullscreen(&slot.surface) {
                continue;
            }
            let frozen = self.frozen_toplevels.contains(&tid);
            if follow.contains(&Some(tid)) {
                if frozen {
                    continue;
                }
            } else {
                let stale = slot
                    .surface
                    .with_pending_state(|st| st.size != Some(size.into()));
                if !all || !stale {
                    continue;
                }
                if frozen {
                    thaw.push(tid);
                }
            }
            slot.surface.with_pending_state(|state| {
                state.size = Some(size.into());
            });
            slot.surface.send_configure();
            // A stale record would make `sync_anchor_orientation` skip the resize
            // later.
            slot.rotation = orientation;
        }
        self.thaw_to_resize(thaw);
    }

    /// The freezer re-freezes each once the resize is acked (`ready`).
    fn thaw_to_resize(&mut self, tids: Vec<ToplevelId>) {
        for tid in tids {
            if let Some(unit) = self.toplevel_unit(tid) {
                self.freezer.thaw(&unit.unit, &self.resources);
            }
            self.frozen_toplevels.remove(&tid);
        }
    }

    /// An app that left the front while shrunk for the OSK (quick switch with
    /// the keyboard up) would keep a short switcher card once the OSK goes.
    /// Only growth: shrinking stays with the app in front.
    fn regrow_background(&mut self, usable: sc_layout::Rect) {
        let sizes: Vec<(i32, i32)> = (0..self.toplevels.len())
            .map(|tid| self.window_logical(Some(tid), usable))
            .collect();
        let orientation = self.view_rotation();
        let mut thaw = Vec::new();
        for (tid, slot) in self.toplevels.iter_mut().enumerate() {
            let size = sizes[tid];
            let Some(slot) = slot else { continue };
            if surface_is_fullscreen(&slot.surface) || self.pips.iter().any(|p| p.tid == tid) {
                continue;
            }
            let short = slot
                .surface
                .with_pending_state(|st| st.size.is_some_and(|sz| sz.h < size.1));
            if !short {
                continue;
            }
            if self.frozen_toplevels.contains(&tid) {
                thaw.push(tid);
            }
            slot.surface
                .with_pending_state(|st| st.size = Some(size.into()));
            slot.surface.send_configure();
            slot.rotation = orientation;
        }
        self.thaw_to_resize(thaw);
    }

    /// Cheap enough per frame.
    pub(crate) fn sync_keyboard_focus(&mut self) {
        // Locked: the lock surface or nothing. Never the app.
        if self.session_lock.is_locked() {
            self.activate(None);
            let want = self.session_lock.wl_surface().cloned();
            if want != self.focused_surface {
                self.focused_surface = want.clone();
                let keyboard = self.keyboard.clone();
                keyboard.set_focus(self, want, SERIAL_COUNTER.next_serial());
                self.hide_text_input_from_ime();
            }
            return;
        }
        // A grab, and its snap back, keep focus: the OSK stays up and rides
        // the card instead of closing and reopening.
        if matches!(
            self.ui,
            ui_state::UiState::Grabbing { .. }
                | ui_state::UiState::Settling {
                    target: sc_input::NavTarget::BackToApp,
                    ..
                }
        ) {
            return;
        }
        let front = ui_state::keyboard_focus(&self.ui);
        self.activate(front);
        // Super+Tab reorders only once Super is up.
        if let (None, Some(tid)) = (&self.tab_walk, ui_state::desired_focus(&self.ui)) {
            self.workspaces.used(tid);
        }
        let app = front
            .and_then(|tid| self.toplevels.get(tid)?.as_ref())
            .map(|tl| tl.surface.wl_surface().clone());
        // A layer asking for focus (shell dialog) outranks the app. Otherwise the
        // topmost grabbing popup, else the app. Focusing a non-grab popup makes
        // Firefox read the leave as deactivation and close it.
        let want = self.layers.keyboard_focus().or_else(|| {
            app.as_ref()
                .and_then(|s| {
                    // Topmost-first, so the first grab is the deepest menu.
                    PopupManager::popups_for_surface(s)
                        .find(|(kind, _)| self.popup_grabs.contains(kind.wl_surface()))
                        .map(|(kind, _)| kind.wl_surface().clone())
                })
                .or(app)
        });
        if want == self.focused_surface {
            return;
        }
        self.focused_surface = want.clone();
        let keyboard = self.keyboard.clone();
        keyboard.set_focus(self, want, SERIAL_COUNTER.next_serial());
        self.hide_text_input_from_ime();
        self.refresh_landscape_hint();
    }

    /// Only the app in front is `activated`. A client reads losing it as
    /// going to the background (GTK's focus state, Flutter's lifecycle), which
    /// is when it starts posting notifications instead of drawing.
    fn activate(&mut self, front: Option<ToplevelId>) {
        if front == self.activated {
            return;
        }
        let was = std::mem::replace(&mut self.activated, front);
        self.leave_fullscreen_behind(front);
        for (tid, on) in [(was, false), (front, true)] {
            let Some(tl) = tid.and_then(|tid| self.toplevels.get(tid)?.as_ref()) else {
                continue;
            };
            tl.surface.with_pending_state(|st| {
                if on {
                    st.states.set(xdg_toplevel::State::Activated);
                } else {
                    st.states.unset(xdg_toplevel::State::Activated);
                }
            });
            tl.surface.send_pending_configure();
        }
    }

    /// Windows still fullscreen behind a new front go back to their columns.
    fn leave_fullscreen_behind(&mut self, front: Option<ToplevelId>) {
        let columns = self.columns_mode();
        let behind: Vec<ToplevelSurface> = self
            .toplevels
            .iter()
            .enumerate()
            .filter_map(|(tid, slot)| Some((tid, &slot.as_ref()?.surface)))
            .filter(|(tid, surface)| {
                let fullscreen = surface
                    .with_pending_state(|s| s.states.contains(xdg_toplevel::State::Fullscreen));
                fullscreen && leaves_fullscreen(columns, front, *tid)
            })
            .map(|(_, surface)| surface.clone())
            .collect();
        for surface in behind {
            self.configure_maximized(&surface);
        }
    }

    /// A window not registered yet is a new one, opening in front.
    fn is_front(&self, surface: &ToplevelSurface) -> bool {
        self.toplevel_id(surface.wl_surface())
            .is_none_or(|tid| self.activated == Some(tid))
    }

    pub(crate) fn set_hw_keyboard(&mut self, present: bool) {
        if self.hw_keyboard == present {
            return;
        }
        info!(present, "physical keyboard");
        self.hw_keyboard = present;
        // Bounce focus: smithay's leave deactivates an IME already up, and the
        // re-enter applies (or lifts) the suppression.
        let keyboard = self.keyboard.clone();
        keyboard.set_focus(self, None, SERIAL_COUNTER.next_serial());
        self.focused_surface = None;
        self.sync_keyboard_focus();
    }

    /// With no text-input focus, smithay discards the client's enable, so the
    /// IME is never activated.
    fn hide_text_input_from_ime(&self) {
        if self.hw_keyboard {
            let ti = self.seat.text_input();
            ti.leave();
            ti.set_focus(None);
        }
    }

    /// An app picked from the deck may be configured for the other
    /// orientation. Same axes just needs the record fixed; swapped needs a new
    /// size.
    fn sync_anchor_orientation(&mut self) {
        let Some(tid) = self.rotation_anchor().flatten() else {
            return;
        };
        let Some(tl) = self.toplevels.get_mut(tid).and_then(|s| s.as_mut()) else {
            return;
        };
        if tl.rotation == self.rotation {
            return;
        }
        if tl.rotation.swaps_axes() == self.rotation.swaps_axes() {
            tl.rotation = self.rotation;
        } else {
            self.reconfigure_anchor(tid);
        }
    }

    /// Re-sends the size for `tid` in whichever mode it is in.
    fn reconfigure_anchor(&mut self, tid: ToplevelId) -> Option<(i32, i32)> {
        let surface = self.toplevels.get(tid)?.as_ref()?.surface.clone();
        Some(if self.is_fullscreen(tid) {
            self.configure_fullscreen(&surface)
        } else {
            self.configure_maximized(&surface)
        })
    }

    pub(crate) fn app_focus_surface(&self) -> Option<WlSurface> {
        ui_state::desired_focus(&self.ui)
            .and_then(|tid| self.toplevels.get(tid))
            .and_then(|slot| slot.as_ref())
            .map(|tl| tl.surface.wl_surface().clone())
    }

    pub(crate) fn refresh_landscape_hint(&mut self) {
        let fullscreen = self.foreground_is_fullscreen();
        let hint = ui_state::desired_focus(&self.ui)
            .and_then(|tid| self.toplevels.get(tid))
            .and_then(|slot| slot.as_ref())
            .is_some_and(|tl| {
                content_type::wants_landscape(content_type::of(tl.surface.wl_surface()), fullscreen)
            });
        if hint != self.landscape_hint {
            self.landscape_hint = hint;
            // Logged only; rotation keys off fullscreen and the device.
            info!(target: "springchick::debug", "landscape hint {hint}");
        }
        self.sync_sensor_claim();
        // It just became or stopped being fullscreen while turned; reconfigure.
        if self.refresh_rotation() {
            if let Some(surface) = self.foreground_toplevel_surface() {
                if fullscreen {
                    self.configure_fullscreen(&surface);
                } else {
                    self.configure_maximized(&surface);
                }
            }
        }
    }

    /// A claim keeps the accelerometer powered, so hold one only while an app
    /// is fullscreen and the panel is lit. Idempotent.
    pub(crate) fn sync_sensor_claim(&mut self) {
        // A turned view outlives the app and still needs the sensor to turn back.
        let wanted =
            (self.rotate_ui || self.foreground_is_fullscreen() || self.rotation.swaps_axes())
                && !self.blank.is_blanked();
        if let Some(sensor) = &mut self.sensor {
            sensor.set_wanted(wanted);
        }
    }

    /// Committed, not just requested.
    pub(crate) fn foreground_is_fullscreen(&self) -> bool {
        ui_state::desired_focus(&self.ui).is_some_and(|tid| self.is_fullscreen(tid))
    }

    fn is_fullscreen(&self, tid: ToplevelId) -> bool {
        self.toplevels
            .get(tid)
            .and_then(|slot| slot.as_ref())
            .is_some_and(|tl| surface_is_fullscreen(&tl.surface))
    }

    /// `Some(Some(_))` for an app, `Some(None)` for Home, `None` in between
    /// (grab, switcher, quick switch, closing), where the view holds its
    /// rotation so cmd-tab between landscape apps stays landscape.
    fn rotation_anchor(&self) -> Option<Option<ToplevelId>> {
        match &self.ui {
            UiState::App { toplevel, .. } | UiState::AppOpening { toplevel, .. } => {
                Some(Some(*toplevel))
            }
            UiState::Home { .. } => Some(None),
            _ => None,
        }
    }

    pub(crate) fn desired_view_rotation(&self) -> rotation::Rotation {
        let rotatable = match self.rotation_anchor() {
            Some(Some(tid)) => self.rotate_ui || self.is_fullscreen(tid),
            Some(None) => self.rotate_ui,
            None => self.rotation.swaps_axes(),
        };
        if self.blank.is_blanked() && self.external_display {
            return rotation::mirror_only_rotation(self.rotation, rotatable);
        }
        rotation::desired_rotation(self.device_orientation, rotatable)
    }

    /// `rotate_ui` at runtime; the next tick turns the view.
    pub(crate) fn set_rotate_ui(&mut self, on: bool) {
        if self.rotate_ui == on {
            return;
        }
        self.rotate_ui = on;
        self.sync_sensor_claim();
        self.needs_render = true;
    }

    /// The smithay output carries the view rotation, so smithay's layer map
    /// arranges layer surfaces in the turned space — which is the only space
    /// we can draw and hit-test them in.
    pub(crate) fn sync_output_transform(&mut self) {
        let want = self.view_rotation().transform();
        if self.output.current_transform() == want {
            return;
        }
        self.output
            .change_current_state(None, Some(want), None, None);
        // The grid springs hold targets for the old view. Clearing makes
        // `advance_frame` re-seed them snapped, not fly across the screen.
        self.grid_anim.clear();
        let (_, vh) = self.output_size();
        // With the turn, or the anchor is configured for the old rail and
        // the fade waits on a size that is replaced a frame later.
        let rail = self.set_rail_bar();
        // False for a LeftUp->RightUp swap: same height, so the layer map and
        // every window size are already right.
        if self.layers.set_view_height(vh as f32, self.dpi) || rail {
            // Not for one fullscreen app's turn, nor the lock's turn back.
            let all = rail || self.rotate_ui && !self.session_lock.is_locked();
            self.reconfigure_toplevels(self.layers.settled_usable(), all);
            self.reconstrain_popups();
        }
        // Capture hands out view-space pixels, so a turn changes the buffer
        // size a live session was told to allocate.
        use smithay::wayland::image_copy_capture::ImageCopyCaptureHandler;
        for session in self.image_copy_capture.sessions().to_vec() {
            if let Some(c) = self.capture_constraints(&session.source()) {
                session.update_constraints(c);
            }
        }
    }

    /// Derived, not latched, so it's only on while a client really draws at the
    /// rotated size. Returns whether it changed.
    fn refresh_rotation(&mut self) -> bool {
        let want = self.desired_view_rotation();
        if want == self.rotation {
            return false;
        }
        self.rotation = want;
        self.sync_output_transform();
        self.needs_render = true;
        info!(target: "springchick::debug", "rotation {want:?}");
        true
    }

    /// Feeds the debounce; [`Self::tick_rotation`] acts on it.
    pub(crate) fn set_device_orientation(&mut self, orientation: rotation::DeviceOrientation) {
        let before = self.orientation_settle.is_pending();
        self.orientation_settle
            .observe(orientation, std::time::Instant::now());
        if self.orientation_settle.is_pending() != before {
            // Nothing else would ask for a frame on an idle screen.
            self.needs_render = true;
        }
    }

    pub(crate) fn tick_rotation(&mut self, now: std::time::Instant) {
        // A session lock turns the view back without touching `rotation`.
        self.sync_output_transform();
        if let Some(orientation) = self.orientation_settle.poll(now) {
            self.apply_device_orientation(orientation, now);
        }
        // The shell moved to something wanting the other orientation.
        if !self.rotation_fade.is_active()
            && self.desired_view_rotation() != self.rotation
            && self.rotation_fade.begin(now)
        {
            self.swap_rotation(now);
        }
        self.sync_anchor_orientation();
        match self.rotation_fade.tick(now) {
            rotation::FadeStep::Apply => self.swap_rotation(now),
            rotation::FadeStep::Done => self.rotation_await_size = None,
            rotation::FadeStep::None => {}
        }
        if self.rotation_fade.is_active() || self.orientation_settle.is_pending() {
            self.needs_render = true;
        }
    }

    /// Starts the fade, or swaps at once with fades off.
    fn apply_device_orientation(
        &mut self,
        orientation: rotation::DeviceOrientation,
        now: std::time::Instant,
    ) {
        if orientation == self.device_orientation {
            return;
        }
        info!(target: "springchick::debug", "device orientation {orientation:?}");
        self.device_orientation = orientation;
        if self.desired_view_rotation() == self.rotation {
            return;
        }
        if self.rotation_fade.begin(now) {
            self.swap_rotation(now);
        }
        self.needs_render = true;
    }

    /// Called with the screen dark (or fades off).
    fn swap_rotation(&mut self, now: std::time::Instant) {
        let changed = self.refresh_rotation();
        self.sync_sensor_claim();
        let configured = changed
            .then(|| self.rotation_anchor().flatten())
            .flatten()
            .and_then(|tid| self.reconfigure_anchor(tid));
        self.rotation_await_size = configured;
        if configured.is_none() {
            // Nothing to wait for; don't sit out `Fade::MAX_WAIT` on black.
            self.rotation_fade.content_ready(now);
        }
    }

    /// The first commit at the configured size ends the fade.
    pub(crate) fn note_rotation_commit(&mut self, surface: &WlSurface) {
        let Some(want) = self.rotation_await_size else {
            return;
        };
        if self.app_focus_surface().as_ref() != Some(surface) {
            return;
        }
        let size = smithay::backend::renderer::utils::with_renderer_surface_state(surface, |s| {
            s.surface_size()
        })
        .flatten();
        let Some(size) = size else { return };
        if (size.w, size.h) != want {
            return;
        }
        self.rotation_await_size = None;
        self.rotation_fade.content_ready(std::time::Instant::now());
        self.needs_render = true;
    }

    pub(crate) fn drain_sensor(&mut self) {
        let Some(latest) = self.sensor.as_ref().and_then(crate::sensor::Sensor::latest) else {
            return;
        };
        self.set_device_orientation(latest);
    }

    fn foreground_toplevel_surface(&self) -> Option<ToplevelSurface> {
        ui_state::desired_focus(&self.ui)
            .and_then(|tid| self.toplevels.get(tid))
            .and_then(|slot| slot.as_ref())
            .map(|tl| tl.surface.clone())
    }

    /// Foreground app or a mapped layer surface; see [`crate::idle_inhibit`].
    pub(crate) fn is_idle_inhibited(&mut self) -> bool {
        let visible = self.app_focus_surface();
        // A picture-in-picture panel on screen counts as a layer does.
        let pips: Vec<WlSurface> = self
            .pips
            .iter()
            .filter_map(|p| self.pip_surface(p.tid))
            .filter(|s| self.pip_shown(s))
            .collect();
        let layers = &self.layers;
        self.idle_inhibit.is_inhibited(visible.as_ref(), |s| {
            layers.is_mapped_layer(s) || pips.contains(s)
        })
    }

    /// `set_parent` (in-process dialogs) or a modal xdg-dialog hint (portal
    /// file choosers, a separate process). GTK4 binds xdg_dialog_v1 to every
    /// window, so a plain `Dialog` hint says nothing.
    fn is_dialog(toplevel: &ToplevelSurface) -> bool {
        if toplevel.parent().is_some() {
            return true;
        }
        smithay::wayland::compositor::with_states(toplevel.wl_surface(), |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .map(|d| d.lock().unwrap().dialog_hint == ToplevelDialogHint::Modal)
                .unwrap_or(false)
        })
    }

    /// Dialogs keep CSD: GTK draws Open/Cancel in its header bar. Apps follow
    /// `prefer_no_csd`.
    fn decoration_for(
        &self,
        toplevel: &ToplevelSurface,
        requested: Option<DecorationMode>,
    ) -> DecorationMode {
        if self.is_pip(toplevel.wl_surface()) {
            // No title bar: the browser draws its controls over the video.
            DecorationMode::ServerSide
        } else if Self::is_dialog(toplevel) {
            DecorationMode::ClientSide
        } else if self.prefer_no_csd {
            DecorationMode::ServerSide
        } else {
            requested.unwrap_or(DecorationMode::ClientSide)
        }
    }

    pub(crate) fn apply_decoration(
        &self,
        toplevel: &ToplevelSurface,
        requested: Option<DecorationMode>,
    ) {
        let mode = self.decoration_for(toplevel, requested);
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(mode);
        });
        toplevel.send_configure();
    }

    /// Maximized to the usable area (logical size). Maximized, not
    /// Fullscreen, so dialogs keep their header bar. A dialog that fits
    /// floats instead: width capped, height its own.
    /// Returns the logical size requested, which the rotation fade waits for.
    pub(crate) fn configure_maximized(&mut self, surface: &ToplevelSurface) -> (i32, i32) {
        let tid = self.toplevel_id(surface.wl_surface());
        if let Some(tid) = tid.filter(|_| self.is_pip(surface.wl_surface())) {
            self.configure_pip(tid);
            return (0, 0);
        }
        let (w, h) = self.window_logical(tid, self.layers.settled_usable());
        let orientation = self.view_rotation();
        let deco = self.decoration_for(surface, None);
        let dialog = Self::is_dialog(surface);
        let front = self.is_front(surface);
        // The VM xdg-dialog test asserts this line.
        info!(
            target: "springchick::debug",
            "configure toplevel dialog={} decoration={:?}",
            dialog,
            deco,
        );
        let floating = dialog
            && self.toplevel_mut(surface.wl_surface()).is_some_and(|tl| {
                tl.dialog = true;
                !tl.oversize
            });
        surface.with_pending_state(|state| {
            state.size = Some(if floating { (w, 0) } else { (w, h) }.into());
            state.decoration_mode = Some(deco);
            state.states.unset(xdg_toplevel::State::Fullscreen);
            if floating {
                state.states.unset(xdg_toplevel::State::Maximized);
            } else {
                state.states.set(xdg_toplevel::State::Maximized);
            }
            if front {
                state.states.set(xdg_toplevel::State::Activated);
            } else {
                state.states.unset(xdg_toplevel::State::Activated);
            }
        });
        surface.send_configure();
        self.record_toplevel_rotation(surface, orientation);
        (w, h)
    }

    /// `set_parent` / the dialog hint, which arrive after the first configure.
    /// Reconfigures, takes the parent's identity, and skips the zoom-in.
    pub(crate) fn dialog_changed(&mut self, surface: &ToplevelSurface) {
        self.configure_maximized(surface);
        let Some(id) = self.toplevel_id(surface.wl_surface()) else {
            return;
        };
        if let Some(parent) = self.dialog_parent(id) {
            let parent_app = self.toplevels[parent].as_ref().map(|p| p.app_id.clone());
            if let (Some(tl), Some(app_id)) = (self.toplevels[id].as_mut(), parent_app) {
                if tl.app_id.starts_with("unknown_") {
                    tl.app_id = app_id;
                }
            }
        }
        if let UiState::AppOpening {
            toplevel, app_id, ..
        } = &self.ui
        {
            if *toplevel == id {
                let app_id = app_id.clone();
                transition(
                    &mut self.ui,
                    UiEvent::RaiseApp {
                        toplevel: id,
                        app_id,
                    },
                );
            }
        }
    }

    pub(crate) fn toplevel_id(&self, surface: &WlSurface) -> Option<ToplevelId> {
        self.toplevels.iter().position(|t| {
            t.as_ref()
                .is_some_and(|t| t.surface.wl_surface() == surface)
        })
    }

    fn toplevel_mut(&mut self, surface: &WlSurface) -> Option<&mut AppToplevel> {
        let id = self.toplevel_id(surface)?;
        self.toplevels[id].as_mut()
    }

    /// The xdg parent, else the window it opened after (portal dialogs have
    /// no in-process parent).
    pub(crate) fn dialog_parent(&self, id: ToplevelId) -> Option<ToplevelId> {
        let tl = self.toplevels.get(id)?.as_ref()?;
        tl.surface
            .parent()
            .and_then(|p| self.toplevel_id(&p))
            .or_else(|| self.workspaces.before(id))
    }

    /// A floating dialog's rect (physical, centred in the usable area), the
    /// origin its buffer is drawn at, and the draw scale: `dpi`, shrunk when
    /// GTK's minimum width is wider than the screen. `None` when maximized.
    pub(crate) fn floating_dialog(
        &self,
        id: ToplevelId,
    ) -> Option<(sc_layout::Rect, (i32, i32), f64)> {
        let tl = self.toplevels.get(id)?.as_ref()?;
        if !tl.dialog || tl.oversize {
            return None;
        }
        let geo = smithay::wayland::compositor::with_states(tl.surface.wl_surface(), |states| {
            states
                .cached_state
                .get::<SurfaceCachedState>()
                .current()
                .geometry
        })?;
        if geo.size.w <= 0 || geo.size.h <= 0 {
            return None;
        }
        let u = self.layers.usable(self.dpi);
        let scale = dialog_scale(self.dpi, (geo.size.w, geo.size.h), (u.w, u.h))?;
        let (w, h) = (geo.size.w as f64 * scale, geo.size.h as f64 * scale);
        let rect = sc_layout::Rect {
            x: (u.x as f64 + (u.w as f64 - w) / 2.0).round() as f32,
            y: (u.y as f64 + (u.h as f64 - h) / 2.0).round() as f32,
            w: w as f32,
            h: h as f32,
        };
        let origin = (
            (rect.x as f64 - geo.loc.x as f64 * scale).round() as i32,
            (rect.y as f64 - geo.loc.y as f64 * scale).round() as i32,
        );
        Some((rect, origin, scale))
    }

    /// The front window when it is a dialog that will float, with its parent.
    /// Before its first buffer `floating_dialog` is still `None`, but the
    /// parent must already be drawn or the screen blinks to the background.
    pub(crate) fn front_floating_dialog(&self) -> Option<(ToplevelId, Option<ToplevelId>)> {
        let id = ui_state::desired_focus(&self.ui)?;
        let tl = self.toplevels.get(id)?.as_ref()?;
        (tl.dialog && !tl.oversize).then(|| (id, self.dialog_parent(id)))
    }

    /// Logs committed geometry against the configured size, on change. GTK's file
    /// chooser ignores the configure and overflows a phone; the `vm-portal` check
    /// asserts on this line.
    pub(crate) fn log_toplevel_size(&mut self, surface: &WlSurface) {
        let Some(idx) = self.toplevels.iter().position(|t| {
            t.as_ref()
                .is_some_and(|t| t.surface.wl_surface() == surface)
        }) else {
            return;
        };
        // Logical px, excluding shadows.
        let geo = smithay::wayland::compositor::with_states(surface, |states| {
            states
                .cached_state
                .get::<SurfaceCachedState>()
                .current()
                .geometry
        });
        let Some(geo) = geo else { return };
        let size = (geo.size.w, geo.size.h);
        if size == (0, 0) {
            return;
        }
        let usable = self.layers.usable(self.dpi);
        let avail_w = (usable.w as f64 / self.dpi).round() as i32;
        let avail_h = (usable.h as f64 / self.dpi).round() as i32;
        let Some(tl) = self.toplevels[idx].as_mut() else {
            return;
        };
        if tl.logged_size == Some(size) {
            return;
        }
        tl.logged_size = Some(size);
        let app_id = tl.app_id.clone();
        info!(
            target: "springchick::debug",
            "toplevel size app_id={} geometry={}x{} available={}x{} oversize={}",
            app_id,
            size.0,
            size.1,
            avail_w,
            avail_h,
            size.0 > avail_w || size.1 > avail_h,
        );
        let outgrown = dialog_scale(1.0, size, (avail_w as f32, avail_h as f32)).is_none();
        if tl.dialog && !tl.oversize && outgrown {
            tl.oversize = true;
            let surface = tl.surface.clone();
            self.configure_maximized(&surface);
        }
        self.needs_render = true;
    }

    /// Sized by the current [`Self::rotation`], not assumed landscape. Returns
    /// the logical size requested, which the rotation fade waits for.
    pub(crate) fn configure_fullscreen(&mut self, surface: &ToplevelSurface) -> (i32, i32) {
        // A picture-in-picture panel stays a panel.
        if self.is_pip(surface.wl_surface()) {
            return self.configure_maximized(surface);
        }
        let (ow, oh) = self.rotation.app_size(self.panel_size);
        let w = (ow as f64 / self.dpi).round() as i32;
        let h = (oh as f64 / self.dpi).round() as i32;
        let front = self.is_front(surface);
        let orientation = self.rotation;
        info!(target: "springchick::debug", "fullscreen request; configure {w}x{h} {orientation:?}");
        surface.with_pending_state(|state| {
            state.size = Some((w, h).into());
            state.decoration_mode = Some(DecorationMode::ServerSide);
            state.states.unset(xdg_toplevel::State::Maximized);
            state.states.set(xdg_toplevel::State::Fullscreen);
            if front {
                state.states.set(xdg_toplevel::State::Activated);
            } else {
                state.states.unset(xdg_toplevel::State::Activated);
            }
        });
        surface.send_configure();
        self.record_toplevel_rotation(surface, orientation);
        (w, h)
    }

    /// See [`crate::state::AppToplevel::rotation`].
    fn record_toplevel_rotation(
        &mut self,
        surface: &ToplevelSurface,
        rotation: rotation::Rotation,
    ) {
        if let Some(tl) = self
            .toplevels
            .iter_mut()
            .flatten()
            .find(|tl| tl.surface.wl_surface() == surface.wl_surface())
        {
            tl.rotation = rotation;
        }
    }
}

/// Committed, not just requested.
fn surface_is_fullscreen(surface: &ToplevelSurface) -> bool {
    surface.with_committed_state(|state| {
        state.is_some_and(|s| s.states.contains(xdg_toplevel::State::Fullscreen))
    })
}

fn commit_needs_frame(owner: Option<ToplevelId>, drawn: &[ToplevelId]) -> bool {
    match owner {
        Some(id) => drawn.contains(&id),
        None => true,
    }
}

/// Whether a fullscreen `tid` goes back to its column now that `front` is in
/// front. Only beside columns: a phone shows one window at a time, so there
/// it keeps the screen for when it comes back.
fn leaves_fullscreen(columns: bool, front: Option<ToplevelId>, tid: ToplevelId) -> bool {
    columns && front.is_some_and(|f| f != tid)
}

/// Draw scale for a dialog of logical `size` in a `usable` area of `dpi`
/// units: `dpi`, shrunk to fit the width. `None` when even that is too tall.
fn dialog_scale(dpi: f64, size: (i32, i32), usable: (f32, f32)) -> Option<f64> {
    let scale = dpi.min(usable.0 as f64 / size.0 as f64);
    (size.1 as f64 * scale <= usable.1 as f64 + 0.5).then_some(scale)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_dialog_floats_at_dpi_shrinks_to_the_width_or_is_too_tall() {
        assert_eq!(
            super::dialog_scale(3.0, (100, 50), (360.0, 702.0)),
            Some(3.0)
        );
        let s = super::dialog_scale(3.0, (401, 255), (1080.0, 2106.0)).unwrap();
        assert!((s - 1080.0 / 401.0).abs() < 1e-9);
        assert_eq!(super::dialog_scale(1.0, (360, 720), (360.0, 702.0)), None);
    }

    use super::*;

    #[test]
    fn only_undrawn_toplevels_skip_the_frame() {
        assert!(commit_needs_frame(Some(2), &[0, 2]), "drawn app renders");
        assert!(
            !commit_needs_frame(Some(1), &[0, 2]),
            "backgrounded app does not"
        );
        assert!(
            !commit_needs_frame(Some(0), &[]),
            "nothing drawn: no app commit renders"
        );
        assert!(commit_needs_frame(None, &[]));
    }

    #[test]
    fn beside_columns_a_fullscreen_window_leaves_it_when_another_takes_the_front() {
        assert!(leaves_fullscreen(true, Some(2), 1));
        assert!(!leaves_fullscreen(true, Some(1), 1), "it is the front");
        assert!(
            !leaves_fullscreen(true, None, 1),
            "the overview, an empty workspace or the lock: nothing took its place"
        );
        assert!(!leaves_fullscreen(false, Some(2), 1), "a phone keeps it");
    }
}
