//! Per-frame shell advance: springs, UI transitions, popup chains, the bar
//! fade, and the "keep rendering" gate for the DRM loop.

use smithay::desktop::{
    find_popup_root_surface, get_popup_toplevel_coords, PopupKind, PopupManager,
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Rectangle};

use tracing::debug;

use crate::layer_shell;
use crate::popups;
use crate::render;
use crate::scene::compute_scene;
use crate::state::{AppToplevel, FramePrep, Launching, PopupRect, State, SEARCH_APP_ID};
use crate::ui_state::{self, transition, ToplevelId, UiEvent, UiState};

use std::collections::{HashMap, HashSet};

/// A floating dialog and the frost under it fade in over this long.
const DIALOG_FADE_SECS: f32 = 0.15;

fn bar_mode(ui: &UiState) -> crate::bar_hint::BarMode {
    use crate::bar_hint::BarMode;
    match ui {
        UiState::Home { .. } | UiState::AppClosing { .. } => BarMode::Off,
        UiState::App { .. } | UiState::AppOpening { .. } => BarMode::Auto,
        _ => BarMode::Shown,
    }
}

/// Shifted left by `scroll` (zero for the dock). In place, so a steady grid
/// allocates nothing per frame.
fn sync_positions(
    out: &mut HashMap<String, (f32, f32)>,
    springs: &HashMap<String, (sc_anim::Spring, sc_anim::Spring)>,
    scroll: f32,
) {
    out.retain(|app, _| springs.contains_key(app));
    for (app, (sx, sy)) in springs {
        let pos = (sx.value - scroll, sy.value);
        match out.get_mut(app) {
            Some(slot) => *slot = pos,
            None => {
                out.insert(app.clone(), pos);
            }
        }
    }
}

/// App ids with an open window, for the running dots. In place, as
/// [`sync_positions`].
fn sync_running_apps(out: &mut HashSet<String>, toplevels: &[Option<AppToplevel>]) {
    let shown = |id: &str| !id.starts_with("unknown_") && id != SEARCH_APP_ID;
    out.retain(|id| toplevels.iter().flatten().any(|tl| tl.app_id == *id));
    for tl in toplevels.iter().flatten() {
        if shown(&tl.app_id) && !out.contains(tl.app_id.as_str()) {
            out.insert(tl.app_id.clone());
        }
    }
}

/// `(app_id, seconds since spawn)` per pending launch. Positional, in place.
fn sync_launch_pulses(out: &mut Vec<(String, f32)>, launching: &[Launching]) {
    out.truncate(launching.len());
    for (i, l) in launching.iter().enumerate() {
        let elapsed = l.started.elapsed().as_secs_f32();
        match out.get_mut(i) {
            Some(slot) => {
                if slot.0 != l.app_id {
                    slot.0.clear();
                    slot.0.push_str(&l.app_id);
                }
                slot.1 = elapsed;
            }
            None => out.push((l.app_id.clone(), elapsed)),
        }
    }
}

impl State {
    /// Popups under `root`, root→leaf, as `(kind, phys_origin, phys_size)`, each
    /// clamped into `bound` (the output, or a rotated app's turned space).
    /// smithay yields topmost-first, so this reverses it.
    fn popup_chain(
        &self,
        root: &WlSurface,
        root_origin: (i32, i32),
        bound: (i32, i32),
    ) -> Vec<PopupRect> {
        let dpi = self.dpi;
        let mut chain: Vec<PopupRect> = PopupManager::popups_for_surface(root)
            .map(|(kind, loc)| {
                // Geometry, not the drawn bbox: wvkbd's key preview has no geometry but a
                // buffer covering the whole keyboard, and must hit-test as nothing.
                let geo = kind.geometry();
                let size = (
                    (geo.size.w as f64 * dpi).round() as i32,
                    (geo.size.h as f64 * dpi).round() as i32,
                );
                let origin = (
                    root_origin.0 + (loc.x as f64 * dpi).round() as i32,
                    root_origin.1 + (loc.y as f64 * dpi).round() as i32,
                );
                let clamped = popups::clamp_origin(origin, size, bound);
                (kind, clamped, size)
            })
            .collect();
        chain.reverse();
        chain
    }

    /// App-rooted popups get [`State::app_popup_space`]; layer-rooted ones
    /// (OSK menus) the whole output.
    pub(crate) fn popup_target(&self, kind: &PopupKind) -> Rectangle<i32, Logical> {
        let root = find_popup_root_surface(kind).ok();
        let app_rooted = root.is_some() && root == self.app_focus_surface();
        let pip_origin = root.as_ref().and_then(|r| self.pip_origin(r));
        let (area, root_origin) = if app_rooted {
            let (o, (w, h)) = self.app_popup_space();
            ((o.0, o.1, w, h), self.app_popup_root())
        } else if let Some(origin) = pip_origin {
            // A panel is small and may sit anywhere: the whole view.
            let (w, h) = self.output_size();
            ((0, 0, w, h), origin)
        } else {
            let (below, above) = self.layers.render_lists(self.dpi);
            let origin = root
                .and_then(|r| {
                    below
                        .iter()
                        .chain(above.iter())
                        .find(|(s, _)| *s == r)
                        .map(|(_, o)| *o)
                })
                .unwrap_or((0, 0));
            ((0, 0, self.panel_size.0, self.panel_size.1), origin)
        };
        let tc = get_popup_toplevel_coords(kind);
        let (x, y, w, h) = popups::unconstrain_target(area, root_origin, (tc.x, tc.y), self.dpi);
        Rectangle::new((x, y).into(), (w, h).into())
    }

    /// Re-solve every live popup when the space they may occupy changes (OSK
    /// map/unmap). Only reactive popups can be reconfigured; others error in
    /// `send_pending_configure`, which is expected, and stay clamped.
    pub(crate) fn reconstrain_popups(&mut self) {
        let mut roots: Vec<WlSurface> = self
            .toplevels
            .iter()
            .flatten()
            .map(|slot| slot.surface.wl_surface().clone())
            .collect();
        let (below, above) = self.layers.render_lists(self.dpi);
        roots.extend(below.into_iter().chain(above).map(|(s, _)| s));

        let kinds: Vec<PopupKind> = roots
            .iter()
            .flat_map(|r| PopupManager::popups_for_surface(r).map(|(kind, _)| kind))
            .collect();

        for kind in kinds {
            // IME popups follow the text cursor, not a positioner.
            let PopupKind::Xdg(popup) = kind else {
                continue;
            };
            let target = self.popup_target(&PopupKind::Xdg(popup.clone()));
            popup.with_pending_state(|state| {
                state.geometry = state.positioner.get_unconstrained_geometry(target);
            });
            if let Ok(Some(_)) = popup.send_pending_configure() {
                self.needs_render = true;
            }
        }
    }

    /// `(origin, size)` in view px: the usable area, or the whole view when
    /// fullscreen. Clamp, unconstrain, hit-test and draw must all agree on
    /// this.
    pub(crate) fn app_popup_space(&self) -> ((i32, i32), (i32, i32)) {
        if let Some((rect, _, _)) = self
            .front_floating_dialog()
            .and_then(|(id, _)| self.floating_dialog(id))
        {
            return (
                (rect.x as i32, rect.y as i32),
                (rect.w.round() as i32, rect.h.round() as i32),
            );
        }
        if self.foreground_is_fullscreen() {
            return ((0, 0), self.output_size());
        }
        let u = self.layers.usable(self.dpi);
        (
            (u.x.round() as i32, u.y.round() as i32),
            (u.w.round() as i32, u.h.round() as i32),
        )
    }

    /// Where the focused app's window geometry sits, which is what its popups'
    /// positions are relative to. In columns that is its column, not the area.
    pub(crate) fn app_popup_root(&self) -> (i32, i32) {
        if let Some((rect, _, _)) = self
            .front_floating_dialog()
            .and_then(|(id, _)| self.floating_dialog(id))
        {
            return (rect.x as i32, rect.y as i32);
        }
        let (x, y) = self.app_origin();
        let geo = self
            .app_focus_surface()
            .and_then(|s| {
                smithay::wayland::compositor::with_states(&s, |states| {
                    states
                        .cached_state
                        .get::<smithay::wayland::shell::xdg::SurfaceCachedState>()
                        .current()
                        .geometry
                })
            })
            .map_or((0, 0), |g| (g.loc.x, g.loc.y));
        let px = |v: i32| (v as f64 * self.dpi).round() as i32;
        (x.round() as i32 + px(geo.0), y.round() as i32 + px(geo.1))
    }

    fn app_popups(&self) -> Vec<PopupRect> {
        // Clamped to the whole view, so a menu may overhang the bar strip.
        let origin = self.app_popup_root();
        let bound = self.output_size();
        let mut out = self
            .app_focus_surface()
            .map(|s| self.popup_chain(&s, origin, bound))
            .unwrap_or_default();
        // The panels are drawn over the app, and so are their popups.
        for (surface, origin) in self.pip_popup_roots() {
            out.extend(self.popup_chain(&surface, origin, bound));
        }
        out
    }

    fn layer_popups(&self) -> Vec<PopupRect> {
        let (below, above) = self.layers.render_lists(self.dpi);
        self.layer_popups_in(&below, &above)
    }

    fn layer_popups_in(
        &self,
        below: &layer_shell::RenderList,
        above: &layer_shell::RenderList,
    ) -> Vec<PopupRect> {
        let mut out = Vec::new();
        for (surface, origin) in below.iter().chain(above.iter()) {
            out.extend(self.popup_chain(surface, *origin, self.panel_size));
        }
        out
    }

    /// `springchick ipc home`: what the grid actually draws. `!` = not in the
    /// catalog (draws nothing).
    pub(crate) fn home_dump(&self) -> String {
        let (page, page_count) = match &self.ui {
            UiState::Home {
                page, page_count, ..
            } => (*page, *page_count),
            _ => (0, self.home_page_count()),
        };
        // `!` = not in the catalog. `~` = no reflow spring, so it can't be placed.
        let slot = |id: &String, anim: &HashMap<String, (sc_anim::Spring, sc_anim::Spring)>| {
            if id.is_empty() {
                return "_".to_string();
            }
            let mut s = id.clone();
            if !self.app_catalog.contains_key(id) {
                s.push('!');
            }
            if !anim.contains_key(id) {
                s.push('~');
            }
            s
        };
        let lens: Vec<String> = self
            .model
            .pages
            .iter()
            .map(|p| p.iter().filter(|a| !a.is_empty()).count().to_string())
            .collect();
        let mut parts = vec![format!(
            "ui={} page={page}/{page_count} pages=[{}] arrange={} gen={}",
            format!("{:?}", self.ui)
                .split([' ', '{', '('])
                .next()
                .unwrap_or("?")
                .to_string(),
            lens.join(","),
            self.arrange.is_some(),
            self.catalog_gen,
        )];
        parts.push(format!(
            "dock={}",
            self.model
                .dock
                .iter()
                .map(|id| slot(id, &self.dock_anim))
                .collect::<Vec<_>>()
                .join(" ")
        ));
        // View px, so a test can map a tap back through the rotation.
        let (vw, vh) = self.output_size_f();
        let layout = sc_layout::compute(vw, vh, page, &self.model);
        parts.push(format!(
            "icons={}",
            layout
                .grid
                .iter()
                .map(|s| format!(
                    "{}@{:.0},{:.0}",
                    s.app_id,
                    s.icon_rect.center_x(),
                    s.icon_rect.center_y()
                ))
                .collect::<Vec<_>>()
                .join(" ")
        ));
        for (i, p) in self.model.pages.iter().enumerate() {
            parts.push(format!(
                "page{i}={}",
                p.iter()
                    .map(|id| slot(id, &self.grid_anim))
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
        }
        parts.join(" | ")
    }

    /// `springchick ipc layers`: every layer surface and layer-rooted popup
    /// being composited, to find surfaces drawn after their client moved on.
    pub(crate) fn layers_dump(&self) -> String {
        let infos = self.layers.dump(self.dpi);
        let popups = self.active_popups();
        let rotated = match self.view_rotation() {
            crate::rotation::Rotation::None => String::new(),
            r => format!(" rotated={r:?}"),
        };
        let mut parts = vec![format!(
            "out={}x{} dpi={} {}{} layers={} popups={}",
            self.panel_size.0,
            self.panel_size.1,
            self.dpi,
            self.layers.dump_header(self.dpi),
            rotated,
            infos.len(),
            popups.len(),
        )];
        parts.extend(
            infos
                .iter()
                .enumerate()
                .map(|(i, l)| layer_shell::format_layer(i, l)),
        );
        for (kind, origin, size) in popups {
            // Geometry may be zero while a buffer is committed (wvkbd's key preview).
            let surface = kind.wl_surface().clone();
            let buf = match layer_shell::buffer_size(&surface) {
                Some((w, h)) => format!("{w}x{h}"),
                None => "none".into(),
            };
            parts.push(format!(
                "popup at={},{} geo={}x{} buf={buf}",
                origin.0, origin.1, size.0, size.1,
            ));
        }
        parts.join(" | ")
    }

    /// On-screen popups, app-rooted first. Every hit popup takes the tap; only
    /// grabbing ones swallow outside taps (`touch::popup_press`).
    pub(crate) fn active_popups(&self) -> Vec<PopupRect> {
        let mut v = self.app_popups();
        v.extend(self.layer_popups());
        v
    }

    pub(crate) fn popup_has_grab(&self, surface: &WlSurface) -> bool {
        self.popup_grabs.contains(surface)
    }

    /// 0 when a Top/Overlay surface covers the pill. The OSK is lifted above it
    /// and doesn't count.
    fn bar_alpha_target(&self) -> f32 {
        let (w, h) = self.output_size_f();
        let pill = sc_layout::pill_rect(w, h);
        if self.layers.top_overlaps(pill, self.dpi) {
            0.0
        } else {
            1.0
        }
    }

    /// ~0.13s fade. Multiplied with [`crate::bar_hint`]'s visibility policy.
    /// Never on a wide output: the pill, and its gesture zone, are a phone
    /// affordance.
    fn tick_bar_alpha(&mut self, now: std::time::Instant) -> f32 {
        if self.columns_mode() {
            self.bar_hint.set_mode(crate::bar_hint::BarMode::Off, now);
            self.bar_alpha = 0.0;
            return 0.0;
        }
        self.bar_hint.set_mode(bar_mode(&self.ui), now);
        let target = self.bar_alpha_target();
        let step = 0.15;
        if (self.bar_alpha - target).abs() <= step {
            self.bar_alpha = target;
        } else if self.bar_alpha < target {
            self.bar_alpha += step;
        } else {
            self.bar_alpha -= step;
        }
        self.bar_hint.advance(now);
        // A hint is for the layer covering the pill, so it shows through it,
        // and ends with it.
        if self.bar_hint.hinting() {
            if target > 0.0 {
                self.bar_hint.end_hint();
            }
            return self.bar_hint.alpha(now);
        }
        self.bar_alpha * self.bar_hint.alpha(now)
    }

    /// Also keeps the partial-damage fast path off.
    pub(crate) fn bar_fading(&self) -> bool {
        if self.columns_mode() {
            return false;
        }
        (self.bar_alpha - self.bar_alpha_target()).abs() > f32::EPSILON
            || self.bar_hint.is_animating(std::time::Instant::now())
    }

    /// False on a static screen so the vblank loop can stop and the GPU idle.
    /// `needs_render` and the springs re-arm it.
    pub(crate) fn is_animating(&self, now: std::time::Instant) -> bool {
        self.animating_reason(now).is_some()
    }

    /// What keeps the frame loop running, if anything does: the `busy` ipc
    /// verb's answer, for a loop that stays on with nothing moving.
    /// `needs-render` is last, so a client's commits don't hide a stuck term.
    pub(crate) fn animating_reason(&self, now: std::time::Instant) -> Option<&'static str> {
        let springs =
            |anim: &std::collections::HashMap<String, (sc_anim::Spring, sc_anim::Spring)>| {
                anim.values()
                    .any(|(sx, sy)| !sx.is_settled() || !sy.is_settled())
            };
        let terms = [
            (self.ui.needs_animation(), "ui"),
            (!self.launching.is_empty(), "launching"),
            (self.osd.is_active(now), "osd"),
            (self.omnibar.is_moving(now), "omnibar"),
            (self.banner_moving(), "banner"),
            (self.minimap.is_active(now), "minimap"),
            (self.pips_moving(), "pip"),
            (self.rex_animating(now), "rex"),
            (
                !self.row_slide.is_settled()
                    || !self.columns.is_empty()
                        && !(self.column_scroll.is_settled() && self.column_motion.is_settled()),
                "columns",
            ),
            (
                crate::screenshot::flash_progress(self.screenshot_flash, now).is_some(),
                "screenshot-flash",
            ),
            (self.bar_fading(), "bar-fading"),
            (self.layers.sliding(), "layer-slide"),
            // The held-back regrow is only checked from a frame.
            (self.layers.regrow_pending(), "layer-regrow"),
            // The lock confirmation waits for a presented frame.
            (self.session_lock.needs_frame(), "session-lock"),
            (
                crate::session_lock::arrival(self.session_lock.unlocked_at, now).is_some(),
                "unlock",
            ),
            // A still finger sends no events, so the long-press timer needs frames.
            // Gated on `pointer_down`: a stale `icon_press` from a lost touch-up
            // would otherwise pin the loop on (battery).
            (
                self.pointer_down && (self.icon_press.is_some() || self.bg_press.is_some()),
                "press-held",
            ),
            (
                self.pointer_down && self.switcher_drag.is_some_and(|d| d.awaiting_hold()),
                "card-held",
            ),
            (
                self.icon_menu
                    .as_ref()
                    .is_some_and(|m| !m.open.is_settled()),
                "icon-menu",
            ),
            (
                self.folder.as_ref().is_some_and(|f| !f.open.is_settled()),
                "folder",
            ),
            // Deck fades outlive the deck on the way out.
            (self.card_chrome.is_animating(), "card-chrome"),
            // Debug-input playback; always None in normal runs.
            (self.active_gesture.is_some(), "ipc-gesture"),
            (self.active_key.is_some(), "ipc-key"),
            (self.active_touch.is_some(), "ipc-touch"),
            (self.pending_settle.is_some(), "ipc-settle"),
            (self.file_shot.is_some(), "ipc-shot"),
            // An orientation change needs frames to settle.
            (self.orientation_settle.is_pending(), "orientation"),
            (self.rotation_fade.is_active(), "rotation-fade"),
            (springs(&self.grid_anim), "grid-springs"),
            (springs(&self.dock_anim), "dock-springs"),
            (self.needs_render, "needs-render"),
        ];
        terms.iter().find(|t| t.0).map(|t| t.1)
    }

    /// Tick springs, apply effects, compute the scene, and gather the render
    /// snapshot. Shared by both backends.
    pub(crate) fn advance_frame(&mut self, dt: f32) -> FramePrep {
        // First, so the snapshot matches the lock state being confirmed.
        self.session_lock.tick();

        // Never over (or under) the lock.
        if self.session_lock.is_locked() {
            self.region_cancel();
        }

        // Before the scene, so a rotation landing this frame is the one drawn.
        self.tick_rotation(std::time::Instant::now());

        self.maybe_engage_arrange_hold();
        self.omnibar_on_blank();
        self.maybe_open_icon_menu();
        if let Some(menu) = &mut self.icon_menu {
            menu.open.step(dt);
        }
        if let Some(f) = &mut self.folder {
            f.open.step(dt);
            if f.closing && f.open.is_settled() {
                self.folder = None;
            }
        }

        // Seed lazily so springs snap to the current order, not in from (0,0).
        if self.grid_anim.is_empty() {
            self.reflow_grid();
        }
        if self.dock_anim.is_empty() {
            self.reflow_dock();
        }
        // Gated on the drag, not `hover`, so the dragged app leaves `grid_anim`
        // at once instead of double-drawing.
        if self.arrange.as_ref().is_some_and(|a| a.drag.is_some()) {
            self.reflow_grid();
            self.reflow_dock();
        }

        self.tick_edge_page_flip();

        // Apps resize along with an OSK slide; the exact size and popup re-solve
        // land on the final frame.
        let was_sliding = self.layers.sliding();
        if self.layers.tick_slides(dt) {
            self.follow_slide();
        } else if was_sliding {
            self.recompute_layers();
        }

        if self.layers.regrow_pending() {
            self.recompute_layers();
        }

        for (sx, sy) in self.grid_anim.values_mut() {
            sx.step(dt);
            sy.step(dt);
        }
        for (sx, sy) in self.dock_anim.values_mut() {
            sx.step(dt);
            sy.step(dt);
        }

        self.poll_card_hold();
        self.pull_switcher_view();
        let effect = transition(&mut self.ui, UiEvent::Tick { dt });
        match effect {
            ui_state::Effect::CloseToplevel { toplevel } => {
                self.close_toplevel(toplevel);
            }
            ui_state::Effect::EnterSwitcher => {
                let (decks, row) = self.workspaces.decks();
                debug!(target: "springchick::debug", "Effect::EnterSwitcher decks={:?}", decks);
                transition(&mut self.ui, UiEvent::EnterSwitcher { decks, row });
            }
            _ => {}
        }

        // Super+Tab steps or release may have queued while the deck animated in.
        self.poll_kbd_switch();
        // After the tick, so the frame an app lands in already tiles.
        self.tick_columns(dt);
        self.tick_pips(dt);

        self.refresh_home_pages();

        self.sync_card_spans();
        let scene = compute_scene(
            &self.ui,
            self.output_size(),
            self.app_origin(),
            crate::scene::Corners {
                card: self.card_radius,
                screen: self.panel.as_ref().map_or(0.0, |p| p.corner_radius),
                mirror: self.deck_mirror,
            },
        );
        self.switcher_cards = scene.cards.clone();
        // Off-screen workspaces are neither drawn nor sent frame callbacks.
        let mut scene = scene;
        if matches!(self.ui, UiState::App { .. } | UiState::Home { .. }) {
            scene.cards.extend(self.column_cards());
        }
        let size = self.output_size_f();
        scene.cards.retain(|c| crate::switcher::visible(c, size));
        // A commit from a toplevel absent here gets no frame (`commit_affects_frame`).
        self.drawn_toplevels.clear();
        self.drawn_toplevels
            .extend(scene.window.as_ref().map(|(tid, _)| *tid));
        self.drawn_toplevels
            .extend(scene.cards.iter().map(|c| c.toplevel));
        let disc = (
            std::mem::discriminant(&self.ui),
            ui_state::desired_focus(&self.ui),
        );
        if self.last_log_state != Some(disc) {
            self.last_log_state = Some(disc);
            debug!(target: "springchick::debug", "state changed to {:?} cards={}", self.ui, scene.cards.len());
        }
        // `tick_rotation` ran before this frame's transition: settling on Home
        // from a turned app would otherwise stay turned until something redraws.
        if self.desired_view_rotation() != self.rotation {
            self.needs_render = true;
        }

        // No-op except on the frame focus settles.
        self.apply_resource_tiers();

        // A floating dialog is drawn over its (blurred) parent, not as the app.
        let floating = self.front_floating_dialog();
        let placed = floating.and_then(|(id, _)| self.floating_dialog(id));
        let now = std::time::Instant::now();
        // The fade counts from the first frame with pixels.
        let fade = floating.filter(|_| placed.is_some()).and_then(|(id, _)| {
            let shown = *self.toplevels[id].as_mut()?.shown_at.get_or_insert(now);
            Some((now.duration_since(shown).as_secs_f32() / DIALOG_FADE_SECS).min(1.0))
        });
        if fade.is_some_and(|a| a < 1.0) {
            self.needs_render = true;
        }
        let wl = |tid: ToplevelId| {
            self.toplevels
                .get(tid)
                .and_then(|slot| slot.as_ref())
                .map(|tl| tl.surface.wl_surface().clone())
        };
        let app_surface = match floating {
            Some((_, parent)) => parent.and_then(wl),
            None => scene.window.as_ref().and_then(|(tid, _)| wl(*tid)),
        };
        let dialog = floating.and_then(|(id, _)| {
            let (_, origin, scale) = placed?;
            Some((wl(id)?, origin, scale, fade?))
        });
        self.drawn_toplevels.extend(floating.and_then(|(_, p)| p));
        let (pips, pip_tabs) = self.pip_views(now);
        for pip in &pips {
            self.drawn_toplevels.extend(self.toplevel_id(&pip.surface));
        }

        let docked = self.layers.docked_above(self.dpi);
        if !docked.is_empty() {
            // The deck has no front app; the last host keeps the keyboard.
            if let Some(host) = self.app_focus_surface().or_else(|| app_surface.clone()) {
                self.card_layer_host = Some(host);
            }
        } else if self.layers.closing_view().is_none() {
            self.card_layer_host = None;
        }

        let frame_time = self.clock.now().as_millis();
        let osd_now = std::time::Instant::now();
        let osd_view = self.osd.view(osd_now);
        let screenshot_flash = crate::screenshot::flash_progress(self.screenshot_flash, osd_now);
        let bar_alpha = self.tick_bar_alpha(std::time::Instant::now());
        let (mut layers_below, mut layers_above) = self.layers.render_lists(self.dpi);
        if self.arrange.is_some() {
            let bars = self.layers.top_bars(self.dpi);
            layers_below.retain(|(s, _)| !bars.contains(s));
            layers_above.retain(|(s, _)| !bars.contains(s));
        }
        // `origin` is the geometry top-left; the buffer's (0,0) sits `geometry.loc`
        // above-left of it (client shadows), as in smithay's placement.
        let dpi = self.dpi;
        let to_render_list = |chain: Vec<PopupRect>| {
            chain
                .into_iter()
                .map(|(kind, origin, _)| {
                    let gloc = kind.geometry().loc;
                    let render_origin = (
                        origin.0 - (gloc.x as f64 * dpi).round() as i32,
                        origin.1 - (gloc.y as f64 * dpi).round() as i32,
                    );
                    (kind.wl_surface().clone(), render_origin)
                })
                .collect::<layer_shell::RenderList>()
        };
        let app_popups = to_render_list(self.app_popups());
        let layer_popups = to_render_list(self.layer_popups_in(&layers_below, &layers_above));

        let touch_marks = if self.show_touches {
            self.touch_viz.prune(osd_now);
            if self.touch_viz.is_active(osd_now) {
                self.needs_render = true;
            }
            self.touch_viz.marks(osd_now)
        } else {
            Vec::new()
        };

        // Grid springs are global; subtract the page scroll. Overlays refill in
        // place since their keys are stable.
        let page_scroll = self.home_page_scroll();
        let (out_w, _) = self.output_size_f();
        sync_positions(
            &mut self.icon_overlays.grid_positions,
            &self.grid_anim,
            page_scroll * out_w,
        );
        sync_positions(&mut self.icon_overlays.dock_positions, &self.dock_anim, 0.0);
        sync_running_apps(&mut self.icon_overlays.running_apps, &self.toplevels);
        sync_launch_pulses(&mut self.icon_overlays.launch_pulses, &self.launching);

        // `CardChrome` owns its title copy so it survives the fade-out.
        let focused = match &self.ui {
            // The overview is too small for titles.
            UiState::Switcher {
                rows, row, zoom, ..
            } if zoom.target < 0.5 => rows
                .get(*row)
                .and_then(|r| crate::switcher::focused_card(&r.cards, r.scroll.value)),
            _ => None,
        };
        let deck_up = matches!(self.ui, UiState::Switcher { .. });
        let focused_title = focused.map(|tid| (tid, self.toplevel_title(tid)));
        self.card_chrome.advance(
            dt,
            deck_up,
            focused_title
                .as_ref()
                .map(|(tid, title)| (*tid, title.as_str())),
        );
        let card_chrome = render::CardChromeView {
            icon_alpha: self.card_chrome.icon_alpha(),
            title: self
                .card_chrome
                .title()
                .map(|(tid, text, _)| (tid, text.to_string())),
            title_alpha: self.card_chrome.title().map_or(0.0, |(_, _, a)| a),
        };

        let icon_menu = self.icon_menu.as_ref().map(|m| {
            let (w, h) = self.output_size_f();
            render::MenuView {
                layout: m.layout(w, h),
                items: m
                    .items
                    .iter()
                    .map(|i| (i.label.clone(), i.action.is_destructive()))
                    .collect(),
                pressed: m.pressed,
                anchor: m.anchor,
                progress: m.open.value,
            }
        });

        let library = scene.show_home.then(|| {
            let tiles = self.library_tiles();
            let previews = self
                .folders
                .iter()
                .map(|f| f.apps.iter().take(4).cloned().collect())
                .collect();
            render::LibraryView {
                tiles,
                previews,
                search: self.library_search_bar(),
                x_offset: self.library_x_offset(),
            }
        });
        let folder = self.folder_panel().map(|layout| render::FolderView {
            layout,
            title: self
                .folder
                .as_ref()
                .and_then(|f| self.folders.get(f.index))
                .map_or(String::new(), |f| f.name.to_string()),
            pressed: self.folder.as_ref().and_then(|f| f.pressed),
            anchor: self.folder.as_ref().map_or((0.0, 0.0), |f| f.anchor),
            progress: self.folder.as_ref().map_or(1.0, |f| f.open.value),
        });

        FramePrep {
            scene,
            app_surface: app_surface.clone(),
            dialog,
            pips,
            pip_tabs,
            frame_time,
            osd_view,
            omnibar_view: self.omnibar_view(osd_now),
            bare_home: self.columns_mode(),
            rail: self.rail(),
            rex_view: self.rex_view(osd_now),
            // Only under an app: the switcher shows the workspaces itself.
            minimap_view: (self.minimap.is_active(osd_now)
                && matches!(self.ui, UiState::App { .. }))
            .then(|| (self.minimap.clone(), self.minimap.alpha(osd_now))),
            screenshot_flash,
            region_select: self
                .region_select
                .map(|sel| crate::region_select::Overlay { rect: sel.rect() }),
            home_arrival: crate::session_lock::arrival(self.session_lock.unlocked_at, osd_now),
            bar_alpha,
            layers_below,
            layers_above,
            app_popups,
            layer_popups,
            touch_marks,
            cursor: if self.cursor_overlay && self.cursor_visible {
                self.last_pointer_pos
            } else {
                None
            },
            lock_view: self.session_lock.view(),
            lock_surface: self.session_lock.wl_surface().cloned(),
            icon_menu,
            library,
            folder,
            closing: self.layers.closing_view(),
            card_layers: (docked, self.card_layer_host.clone()),
            card_chrome,
            dim: self.rotation_fade.dim(std::time::Instant::now()),
        }
    }

    /// The render context for [`crate::render::draw_scene`]. One builder for
    /// both backends; inlined copies drifted.
    pub(crate) fn draw_ctx<'a>(
        &'a mut self,
        prep: &'a FramePrep,
        transform: smithay::utils::Transform,
        skia_flip_y: bool,
        report_partial_damage: bool,
        rounded_tex_shader: &'a smithay::backend::renderer::gles::GlesTexProgram,
        sinks: &'a mut render::FrameSinks,
    ) -> render::DrawCtx<'a> {
        // Resolved before the literal: `skia` and `last_present` borrow `self`
        // mutably.
        let (ox, oy) = self.app_origin();
        let app_origin = (ox.round() as i32, oy.round() as i32);
        let app_clip = (!self.column_motion.is_settled())
            .then(|| self.focused_column())
            .flatten()
            .map(|r| {
                let (x, y) = (r.x.round() as i32, r.y.round() as i32);
                Rectangle::new(
                    (x, y).into(),
                    (r.w.round() as i32, r.h.round() as i32).into(),
                )
            });
        let app_rounded = (!self.foreground_is_fullscreen())
            .then(|| self.focused_column())
            .flatten()
            .map(|r| {
                let (x, y) = (r.x.round() as i32, r.y.round() as i32);
                let rect = Rectangle::new(
                    (x, y).into(),
                    (r.w.round() as i32, r.h.round() as i32).into(),
                );
                (rect, sc_config::style::radius::WINDOW * self.dpi as f32)
            });
        let rotation = self.view_rotation();
        let dock_zone = self.arrange.as_ref().map(|_| {
            let (w, h) = self.output_size_f();
            sc_layout::compute(w, h, self.current_home_page(), &self.model).dock_zone
        });
        // Only arrange mode reads them, and `skia` borrows `self` mutably below.
        let cutouts = match self.arrange {
            Some(_) => self.shell_cutouts(),
            None => Vec::new(),
        };
        let arrange = self.arrange.as_ref().map(move |a| {
            let drag = a.drag.as_ref();
            // Dock→dock is a no-op; only highlight drags that can pin.
            let over_dock = drag.is_some_and(|d| {
                d.source != crate::input_dispatch::IconSource::Dock
                    && dock_zone.is_some_and(|z| z.contains(d.cur.0, d.cur.1))
            });
            render::ArrangeView {
                drag_app: drag.map(|d| d.app_id.as_str()),
                drag_pos: drag.map(|d| d.cur),
                over_dock,
                cutouts,
            }
        });
        let pressed_app = self.pending_launch.as_ref().map(|p| p.app_id.as_str());

        // One refresh out. Targeting "now" would hold each commit back a frame.
        let frame_target = self.clock.now() + self.output_refresh_interval();

        render::DrawCtx {
            frame_target,
            sinks,
            scene: &prep.scene,
            app_surface: prep.app_surface.as_ref(),
            skia: &mut self.skia,
            fx: &mut self.fx,
            wallpaper: &mut self.wallpaper,
            model: &self.model,
            icon_cache: &self.icon_cache,
            app_catalog: &self.app_catalog,
            catalog_gen: self.catalog_gen,
            toplevels: &self.toplevels,
            app_scale: self.dpi,
            app_origin,
            app_clip,
            app_rounded,
            transform,
            rotation,
            skia_flip_y,
            frame_time: prep.frame_time,
            osd: prep.osd_view,
            omnibar: prep.omnibar_view.as_ref(),
            bare_home: prep.bare_home,
            minimap: prep.minimap_view.as_ref(),
            rail: prep.rail.as_ref(),
            rex: prep.rex_view.as_ref(),
            screenshot_flash: prep.screenshot_flash,
            region_select: prep.region_select,
            home_arrival: prep.home_arrival,
            touches: &prep.touch_marks,
            cursor: prep.cursor,
            lock_view: prep.lock_view,
            lock_surface: prep.lock_surface.as_ref(),
            layers_below: &prep.layers_below,
            layers_above: &prep.layers_above,
            card_layers: (&prep.card_layers.0, prep.card_layers.1.as_ref()),
            card_layers_drawn: false,
            closing: prep.closing.as_ref().map(|(b, r, rest)| (b, *r, *rest)),
            app_popups: &prep.app_popups,
            dialog: prep.dialog.as_ref().map(|(s, o, k, a)| (s, *o, *k, *a)),
            pips: &prep.pips,
            pip_tabs: &prep.pip_tabs,
            layer_popups: &prep.layer_popups,
            bar_alpha: prep.bar_alpha,
            pill_anchor: None,
            pressed_app,
            launch_pulses: &self.icon_overlays.launch_pulses,
            running_apps: &self.icon_overlays.running_apps,
            arrange,
            icon_menu: prep.icon_menu.as_ref(),
            library: prep.library.as_ref(),
            folder: prep.folder.as_ref(),
            card_chrome: &prep.card_chrome,
            deck_mirror: self.deck_mirror,
            dim: prep.dim,
            report_partial_damage,
            last_present: &mut self.last_present,
            grid_positions: &self.icon_overlays.grid_positions,
            dock_positions: &self.icon_overlays.dock_positions,
            rounded_tex_shader,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn springs(
        entries: &[(&str, f32, f32)],
    ) -> HashMap<String, (sc_anim::Spring, sc_anim::Spring)> {
        entries
            .iter()
            .map(|(app, x, y)| {
                (
                    (*app).to_string(),
                    (sc_anim::Spring::new(*x), sc_anim::Spring::new(*y)),
                )
            })
            .collect()
    }

    #[test]
    fn sync_positions_fills_an_empty_map() {
        let mut out = HashMap::new();
        sync_positions(&mut out, &springs(&[("a", 10.0, 20.0)]), 0.0);
        assert_eq!(out.get("a"), Some(&(10.0, 20.0)));
    }

    #[test]
    fn sync_positions_subtracts_the_page_scroll() {
        let mut out = HashMap::new();
        sync_positions(&mut out, &springs(&[("a", 10.0, 20.0)]), 4.0);
        assert_eq!(out.get("a"), Some(&(6.0, 20.0)));
    }

    #[test]
    fn sync_positions_drops_apps_the_springs_no_longer_have() {
        let mut out = HashMap::new();
        sync_positions(&mut out, &springs(&[("a", 1.0, 1.0), ("b", 2.0, 2.0)]), 0.0);
        sync_positions(&mut out, &springs(&[("b", 3.0, 3.0)]), 0.0);
        assert_eq!(out.len(), 1);
        assert_eq!(out.get("b"), Some(&(3.0, 3.0)));
    }

    #[test]
    fn sync_positions_reuses_the_key_allocations() {
        let s = springs(&[("a", 1.0, 1.0)]);
        let mut out = HashMap::new();
        sync_positions(&mut out, &s, 0.0);
        let first = out.keys().next().unwrap().as_ptr();
        sync_positions(&mut out, &springs(&[("a", 9.0, 9.0)]), 0.0);
        assert_eq!(out.get("a"), Some(&(9.0, 9.0)));
        assert_eq!(out.keys().next().unwrap().as_ptr(), first);
    }
}
