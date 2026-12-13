//! Changing the render scale at runtime; see [`crate::render_scale`]. The
//! panel size and dpi move together, so logical sizes (window configures, the
//! layer map, the lock surface) stay put but for the dpi's snap to a
//! fractional-scale step; what changes is every value the shell keeps in
//! physical pixels, and the scale clients render at.

use smithay::output::{Mode as OutputMode, Scale};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::{with_surface_tree_downward, TraversalAction};
use smithay::wayland::fractional_scale::with_fractional_scale;
use tracing::info;

use crate::render_scale::Resolved;
use crate::state::State;

impl State {
    /// The main screen's own scale: what `dpi` is at render scale 1. The
    /// frame keeps its size and render scale.
    pub(crate) fn set_base_scale(&mut self, scale: f64) {
        self.base_dpi = scale;
        let base = (
            (f64::from(self.panel_size.0) / self.render_scale).round() as i32,
            (f64::from(self.panel_size.1) / self.render_scale).round() as i32,
        );
        let r = crate::render_scale::resolve(scale, base, self.render_scale);
        self.set_render_scale(r);
    }

    /// Called by the backend once it has a target of `r.size`.
    pub(crate) fn set_render_scale(&mut self, r: Resolved) {
        let k = r.scale / self.render_scale;
        self.render_scale = r.scale;
        self.dpi = r.dpi;
        self.panel_size = r.size;

        let mode = OutputMode {
            size: r.size.into(),
            refresh: self.output.current_mode().map_or(90_000, |m| m.refresh),
        };
        self.output
            .change_current_state(Some(mode), None, Some(Scale::Fractional(r.dpi)), None);
        self.output.set_preferred(mode);

        self.panel = self
            .panel_detected
            .as_ref()
            .and_then(|p| p.fit(r.size.0, r.size.1));
        self.card_radius = crate::state::resolve_card_radius(
            self.card_radius_config,
            self.panel.as_ref(),
            r.scale,
        );

        self.rescale_physical(k as f32);
        self.fx.drop_backdrop(true);
        self.fx.drop_backdrop(false);

        // Same logical height, new physical one: the layer map re-derives its
        // physical rects, and windows get a configure at the new scale.
        let (_, vh) = self.output_size();
        self.layers.set_view_height(vh as f32, self.dpi);
        self.reconfigure_toplevels(self.layers.settled_usable(), true);
        self.reconstrain_popups();
        self.resend_client_scale();

        use smithay::wayland::image_copy_capture::ImageCopyCaptureHandler;
        for session in self.image_copy_capture.sessions().to_vec() {
            if let Some(c) = self.capture_constraints(&session.source()) {
                session.update_constraints(c);
            }
        }
        info!(target: "springchick::debug", scale = r.scale, "render scale applied");
        self.needs_render = true;
    }

    /// Physical values that persist across frames, scaled by `k`; anything
    /// mid-flight is snapped rather than flown across the new space.
    fn rescale_physical(&mut self, k: f32) {
        let scale = |p: (f32, f32)| (p.0 * k, p.1 * k);
        // A finger mid-gesture holds positions from the old space.
        self.cancel_gestures();
        self.grid_anim.clear();
        self.dock_anim.clear();
        self.last_pointer_pos = self.last_pointer_pos.map(scale);
        self.last_touch_pos = self.last_touch_pos.map(scale);
        self.last_origin = self.last_origin.scaled(k);
        self.ui.scale_origins(k);
        if let Some((_, ui, _)) = &mut self.before_map {
            ui.scale_origins(k);
        }
        for p in &mut self.pips {
            p.rescale(k);
        }
        if let Some(f) = &mut self.folder {
            f.scroll *= k;
            f.anchor = scale(f.anchor);
            f.drag = f.drag.map(|(x, y, s)| (x * k, y * k, s * k));
        }
        if let Some(m) = &mut self.icon_menu {
            m.anchor = scale(m.anchor);
        }
        self.row_slide.drop_leaving();
        self.layers.drop_closing();
        self.touch_viz = crate::touch_viz::TouchViz::new();
        self.skia.set_scale(self.dpi as f32);
        self.wallpaper.invalidate();
    }

    /// Fractional-scale clients learn the new scale per surface; the rest
    /// get it from the wl_output change.
    fn resend_client_scale(&mut self) {
        let scale = self.dpi;
        let mut roots: Vec<WlSurface> = self
            .xdg_shell_state
            .toplevel_surfaces()
            .iter()
            .map(|t| t.wl_surface().clone())
            .collect();
        roots.extend(
            self.xdg_shell_state
                .popup_surfaces()
                .iter()
                .map(|p| p.wl_surface().clone()),
        );
        roots.extend(
            self.layer_shell_state
                .layer_surfaces()
                .map(|l| l.wl_surface().clone()),
        );
        roots.extend(self.session_lock.wl_surface().cloned());
        for root in roots {
            with_surface_tree_downward(
                &root,
                (),
                |_, _, _| TraversalAction::DoChildren(()),
                |_, states, _| {
                    with_fractional_scale(states, |f| f.set_preferred_scale(scale));
                },
                |_, _, _| true,
            );
        }
    }
}
