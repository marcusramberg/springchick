//! Picture-in-picture: browsers open their floating video as an ordinary
//! toplevel. Such a window gets no column, deck or workspace and never the
//! focus: it is a small panel over everything, resting in a corner of the
//! usable area or tucked past a side edge. The geometry is
//! [`sc_layout::pip`]; this is the windows, the springs and the drags.

use std::time::Instant;

use smithay::backend::input::TouchSlot;
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Rectangle, Serial};
use smithay::wayland::shell::xdg::{SurfaceCachedState, ToplevelCachedState, ToplevelSurface};

use sc_anim::Spring;
use sc_config::style;
use sc_layout::pip::{self as geo, Edge, Edges, Rest};
use sc_layout::Rect;

use tracing::info;

use crate::state::State;
use crate::ui_state::{transition, ToplevelId, UiEvent, UiState};

/// A release this long after the last motion is not a fling.
const FLING_STALE_SECS: f32 = 0.1;

/// There is no protocol for it, so the title has to say: Firefox's
/// "Picture-in-Picture", Chromium's "Picture in picture".
pub(crate) fn is_pip_title(title: &str) -> bool {
    let mut words = title.split([' ', '-']);
    ["picture", "in", "picture"]
        .iter()
        .all(|want| words.next().is_some_and(|w| w.eq_ignore_ascii_case(want)))
        && words.next().is_none()
}

pub(crate) struct Panel {
    pub tid: ToplevelId,
    rest: Rest,
    /// Asked for, physical px. The drawn width is `logical`'s: this, held
    /// to what the area has room for just now.
    width: f32,
    /// Width over height of the size the client chose for itself. `None`
    /// until its first buffer, and nothing is drawn before it.
    aspect: Option<f32>,
    /// The size it was last configured to, and that configure.
    logical: Option<(i32, i32)>,
    configured: Option<Serial>,
    /// Top-left, view px.
    x: Spring,
    y: Spring,
    /// The springs start at the rest instead of flying in from (0, 0).
    placed: bool,
    /// First frame it was drawn; the fade-in counts from here.
    shown_at: Option<Instant>,
}

impl Panel {
    /// Physical values into a space `k` times finer; snapped, not animated.
    pub(crate) fn rescale(&mut self, k: f32) {
        self.width *= k;
        for s in [&mut self.x, &mut self.y] {
            s.value *= k;
            s.target *= k;
            s.velocity *= k;
        }
        self.rest = match self.rest {
            sc_layout::pip::Rest::Free { x, y } => {
                sc_layout::pip::Rest::Free { x: x * k, y: y * k }
            }
            sc_layout::pip::Rest::Stashed { side, y } => {
                sc_layout::pip::Rest::Stashed { side, y: y * k }
            }
            corner => corner,
        };
    }

    fn size(&self, dpi: f64) -> Option<(f32, f32)> {
        let (w, h) = self.logical?;
        Some(((w as f64 * dpi) as f32, (h as f64 * dpi) as f32))
    }

    fn rect(&self, dpi: f64) -> Option<Rect> {
        let (w, h) = self.size(dpi)?;
        self.placed.then_some(Rect {
            x: self.x.value,
            y: self.y.value,
            w,
            h,
        })
    }

    fn hold_at(&mut self, x: f32, y: f32) {
        self.x = Spring::new(x).zoomed();
        self.y = Spring::new(y).zoomed();
        self.placed = true;
    }
}

/// The logical size a panel `width` physical px wide is configured to.
fn logical_for(width: f32, aspect: f32, dpi: f64) -> (i32, i32) {
    let w = (width as f64 / dpi).round().max(1.0);
    let h = (w / aspect as f64).round().max(1.0);
    (w as i32, h as i32)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum DragInput {
    Pointer,
    Touch(TouchSlot),
}

#[derive(Clone, Copy)]
enum DragKind {
    /// `grab` is the press within the panel.
    Move {
        grab: (f32, f32),
    },
    Resize {
        edges: Edges,
        start: Rect,
    },
}

pub(crate) struct PipDrag {
    tid: ToplevelId,
    pub input: DragInput,
    kind: DragKind,
    from: (f32, f32),
    last: (f32, f32),
    at: Instant,
    /// px/s, smoothed.
    velocity: (f32, f32),
    /// False for a press on a tab until it leaves the tap slop.
    moved: bool,
    /// The client had the press and asked for the drag, so the seat is owed
    /// the button's release.
    pub from_client: bool,
    /// The pointer button whose release ends it.
    pub button: u32,
}

pub(crate) enum PipHit {
    /// The window itself, with where its buffer is drawn and at what scale.
    Body {
        tid: ToplevelId,
        origin: (f64, f64),
        scale: f64,
    },
    Edge(ToplevelId, Edges),
    Tab(ToplevelId),
}

/// A panel as [`crate::render`] draws it.
pub(crate) struct PipView {
    pub surface: WlSurface,
    /// View px; the buffer is masked to it.
    pub rect: Rect,
    pub origin: (i32, i32),
    pub scale: f64,
    pub radius: f32,
    pub alpha: f32,
}

/// A stashed panel's tab at the edge of the view.
#[derive(Clone, Copy)]
pub(crate) struct PipTab {
    pub rect: Rect,
    pub left: bool,
    pub alpha: f32,
}

/// The xdg geometry, or the whole surface for a client that sets none.
fn window_geometry(surface: &WlSurface) -> Option<Rectangle<i32, Logical>> {
    let geo = smithay::wayland::compositor::with_states(surface, |states| {
        states
            .cached_state
            .get::<SurfaceCachedState>()
            .current()
            .geometry
    })
    .or_else(|| {
        smithay::backend::renderer::utils::with_renderer_surface_state(surface, |s| {
            s.surface_size()
        })
        .flatten()
        .map(Rectangle::from_size)
    })?;
    (geo.size.w > 0 && geo.size.h > 0).then_some(geo)
}

/// The client's minimum size, `(0, 0)` for none.
fn min_size(surface: &WlSurface) -> (i32, i32) {
    smithay::wayland::compositor::with_states(surface, |states| {
        let min = states
            .cached_state
            .get::<SurfaceCachedState>()
            .current()
            .min_size;
        (min.w, min.h)
    })
}

/// The video's aspect, from a commit of `size` while `configured`: the
/// client's own size when it chose one, else its minimum size. Firefox never
/// chooses: it answers "pick your size" with 1x1 and then draws what it is
/// given, and only its minimum size has the video's shape. Until that comes,
/// 16:9 gets it drawing.
fn aspect_of(size: (i32, i32), configured: Option<(i32, i32)>, min: (i32, i32)) -> Option<f32> {
    let ratio = |(w, h): (i32, i32)| (w > 0 && h > 0).then(|| w as f32 / h as f32);
    if size != (1, 1) && configured != Some(size) {
        return ratio(size);
    }
    ratio(min).or_else(|| (configured.is_none()).then_some(16.0 / 9.0))
}

/// The configure the surface's committed state answers.
fn acked(surface: &WlSurface) -> Option<Serial> {
    smithay::wayland::compositor::with_states(surface, |states| {
        states
            .cached_state
            .get::<ToplevelCachedState>()
            .current()
            .last_acked
            .as_ref()
            .map(|c| c.serial)
    })
}

/// Where a window with `geo` is drawn in `rect`, and at what scale: 1:1 once
/// the client has the size it was configured; until then, and for one that
/// won't follow, fitted to the panel. Drawing and input both go by this.
fn fit(rect: Rect, geo: Rectangle<i32, Logical>) -> ((f64, f64), f64) {
    let (gw, gh) = (geo.size.w as f64, geo.size.h as f64);
    let scale = (rect.w as f64 / gw).min(rect.h as f64 / gh);
    let left = rect.x as f64 + (rect.w as f64 - gw * scale) / 2.0;
    let top = rect.y as f64 + (rect.h as f64 - gh * scale) / 2.0;
    (
        (
            left - geo.loc.x as f64 * scale,
            top - geo.loc.y as f64 * scale,
        ),
        scale,
    )
}

impl State {
    pub(crate) fn is_pip(&self, surface: &WlSurface) -> bool {
        self.toplevel_id(surface).is_some_and(|tid| self.pip(tid))
    }

    pub(crate) fn pip(&self, tid: ToplevelId) -> bool {
        self.pips.iter().any(|p| p.tid == tid)
    }

    /// What the corners are corners of: the usable area, beside the rail.
    fn pip_area(&self) -> Rect {
        let usable = self.layers.usable(self.dpi);
        if self.columns_mode() {
            return self.columns_area(usable);
        }
        let (w, h) = self.output_size_f();
        geo::above(usable, sc_layout::bar_rect(w, h).y)
    }

    /// The phone's home-bar band: a press there is never a panel's.
    fn in_bar_band(&self, x: f32, y: f32) -> bool {
        let (w, h) = self.output_size_f();
        !self.columns_mode() && sc_layout::bar_rect(w, h).contains(x, y)
    }

    /// Where a panel's window is drawn, for the popups it opens.
    pub(crate) fn pip_origin(&self, surface: &WlSurface) -> Option<(i32, i32)> {
        let tid = self.toplevel_id(surface)?;
        let rect = self.pip_rect(tid)?;
        let (origin, _) = fit(rect, window_geometry(surface)?);
        Some((origin.0.round() as i32, origin.1.round() as i32))
    }

    /// Each panel's window and where it is drawn, back to front: the roots
    /// of the popups they open.
    pub(crate) fn pip_popup_roots(&self) -> Vec<(WlSurface, (i32, i32))> {
        if self.session_lock.is_locked() {
            return Vec::new();
        }
        self.pips
            .iter()
            .filter_map(|p| {
                let surface = self.pip_surface(p.tid)?;
                let origin = self.pip_origin(&surface)?;
                Some((surface, origin))
            })
            .collect()
    }

    fn pip_rect(&self, tid: ToplevelId) -> Option<Rect> {
        self.pips.iter().find(|p| p.tid == tid)?.rect(self.dpi)
    }

    /// The title names a window as picture-in-picture, and it arrives after
    /// the window was registered as an app: take it back out. A title that
    /// stops saying so (a terminal's, a page's) puts it back.
    pub(crate) fn sync_pip(&mut self, surface: &ToplevelSurface) {
        let Some(id) = self.toplevel_id(surface.wl_surface()) else {
            return;
        };
        let named = is_pip_title(&self.toplevel_title(id));
        if self.pip(id) == named {
            return;
        }
        if !named {
            self.unpip(id, surface);
            return;
        }
        info!(toplevel = id, "picture-in-picture");
        self.unplace_toplevel(id);
        // Mapping it as an app put it in front: back to what was there, or
        // to the app behind it.
        let before = self.before_map.take().filter(|(t, ..)| *t == id);
        let in_front = matches!(
            self.ui,
            UiState::App { toplevel, .. } | UiState::AppOpening { toplevel, .. } if toplevel == id
        );
        match before {
            Some((_, ui, was)) if in_front => {
                self.ui = ui;
                if let Some(row) = self.workspaces.row_of_any(&was) {
                    self.workspaces.go_to(row);
                }
            }
            _ => {
                let next = self.next_app();
                transition(&mut self.ui, UiEvent::ToplevelClosed { toplevel: id, next });
            }
        }
        let taken: Vec<_> = self
            .pips
            .iter()
            .filter_map(|p| match p.rest {
                Rest::Corner(c) => Some(c),
                _ => None,
            })
            .collect();
        self.pips.push(Panel {
            tid: id,
            rest: Rest::Corner(geo::free_corner(&taken)),
            width: style::pip::WIDTH * self.dpi as f32,
            aspect: None,
            logical: None,
            configured: None,
            x: Spring::new(0.0),
            y: Spring::new(0.0),
            placed: false,
            shown_at: None,
        });
        self.configure_pip(id);
        self.needs_render = true;
    }

    /// No longer a panel: it opens as the app it is.
    fn unpip(&mut self, id: ToplevelId, surface: &ToplevelSurface) {
        info!(toplevel = id, "no longer picture-in-picture");
        self.forget_pip(id);
        let Some(Some(tl)) = self.toplevels.get(id) else {
            return;
        };
        let (app_id, left_of) = (tl.app_id.clone(), tl.left_of);
        if self.columns_mode() {
            // Joins with its next buffer, at the size it is about to get.
            self.awaiting_buffer.push(id);
        } else {
            self.go_to_opening(id);
            self.workspaces.open(id, left_of);
            transition(
                &mut self.ui,
                UiEvent::AppMapped {
                    toplevel: id,
                    app_id,
                    origin: self.last_origin,
                    open_mode: crate::ui_state::OpenMode::Zoom,
                },
            );
        }
        self.configure_maximized(surface);
        self.needs_render = true;
    }

    /// At its panel size, or its own choice until that says what aspect the
    /// video has. Never maximized or activated, and without a title bar.
    pub(crate) fn configure_pip(&mut self, id: ToplevelId) {
        let Some(Some(tl)) = self.toplevels.get(id) else {
            return;
        };
        let surface = tl.surface.clone();
        let dpi = self.dpi;
        let area = self.pip_area();
        let min = style::pip::MIN_WIDTH * dpi as f32;
        let Some(panel) = self.pips.iter_mut().find(|p| p.tid == id) else {
            return;
        };
        let size = panel
            .aspect
            .map(|a| logical_for(geo::clamp_width(panel.width, a, area, min), a, dpi));
        panel.logical = size;
        surface.with_pending_state(|state| {
            state.size = size.map(Into::into);
            state.decoration_mode = Some(DecorationMode::ServerSide);
            state.states.unset(xdg_toplevel::State::Maximized);
            state.states.unset(xdg_toplevel::State::Fullscreen);
            state.states.unset(xdg_toplevel::State::Activated);
        });
        let serial = surface.send_configure();
        if let Some(panel) = self.pips.iter_mut().find(|p| p.tid == id) {
            panel.configured = Some(serial);
        }
        if self.activated == Some(id) {
            self.activated = None;
        }
    }

    /// A size other than the one configured, from a client that has seen
    /// that configure, is its own choice: its aspect is the video's. Commits
    /// still answering an earlier configure (the app it was mapped as, a
    /// resize on its way) say nothing.
    pub(crate) fn pip_commit(&mut self, surface: &WlSurface) {
        if self.pips.is_empty() {
            return;
        }
        let Some(id) = self.toplevel_id(surface) else {
            return;
        };
        let Some(panel) = self.pips.iter_mut().find(|p| p.tid == id) else {
            return;
        };
        let current = match (acked(surface), panel.configured) {
            (Some(acked), Some(sent)) => acked >= sent,
            _ => false,
        };
        let Some(geo) = window_geometry(surface) else {
            return;
        };
        if !current {
            return;
        }
        let size = (geo.size.w, geo.size.h);
        let Some(aspect) = aspect_of(size, panel.logical, min_size(surface)) else {
            return;
        };
        // Not a rounding of the aspect it already has.
        if panel.aspect.is_some_and(|a| (a - aspect).abs() < 0.01) {
            return;
        }
        panel.aspect = Some(aspect);
        self.configure_pip(id);
        self.needs_render = true;
    }

    pub(crate) fn forget_pip(&mut self, id: ToplevelId) {
        self.pips.retain(|p| p.tid != id);
        if self.pip_drag.as_ref().is_some_and(|d| d.tid == id) {
            self.pip_drag = None;
        }
        if self.pip_touch.is_some_and(|(_, tid, _)| tid == id) {
            self.pip_touch = None;
        }
    }

    /// Once per frame: each panel springs to its rest, which follows the
    /// usable area (the OSK, a rotation).
    pub(crate) fn tick_pips(&mut self, dt: f32) {
        if self.pips.is_empty() {
            return;
        }
        let area = self.pip_area();
        let (view_w, _) = self.output_size_f();
        let dpi = self.dpi;
        let margin = style::pip::MARGIN * dpi as f32;
        let min = style::pip::MIN_WIDTH * dpi as f32;
        let held = self.pip_drag.as_ref().filter(|d| d.moved).map(|d| d.tid);
        let mut resized = Vec::new();
        for p in &mut self.pips {
            let Some(aspect) = p.aspect else { continue };
            let width = geo::clamp_width(p.width, aspect, area, min);
            if p.logical != Some(logical_for(width, aspect, dpi)) {
                resized.push(p.tid);
            }
            let Some(size) = p.size(dpi) else { continue };
            if held == Some(p.tid) {
                continue;
            }
            let rest = geo::rest_rect(p.rest, size, area, margin, view_w);
            if p.placed {
                p.x.retarget(rest.x);
                p.y.retarget(rest.y);
                p.x.step(dt);
                p.y.step(dt);
            } else {
                p.hold_at(rest.x, rest.y);
            }
        }
        for tid in resized {
            self.configure_pip(tid);
        }
    }

    pub(crate) fn pips_moving(&self) -> bool {
        self.pips
            .iter()
            .any(|p| p.placed && !(p.x.is_settled() && p.y.is_settled()))
    }

    /// Back to front, and the tabs of the stashed ones. A panel wholly off
    /// the view is left out, so its client is sent no frames.
    pub(crate) fn pip_views(&mut self, now: Instant) -> (Vec<PipView>, Vec<PipTab>) {
        let mut views = Vec::new();
        let mut tabs = Vec::new();
        if self.session_lock.is_locked() {
            return (views, tabs);
        }
        let (view_w, view_h) = self.output_size_f();
        let view = Rect {
            x: 0.0,
            y: 0.0,
            w: view_w,
            h: view_h,
        };
        let dpi = self.dpi;
        let radius = style::radius::WINDOW * dpi as f32;
        let tab_w = style::pip::TAB * dpi as f32;
        let mut fading = false;
        for i in 0..self.pips.len() {
            let p = &self.pips[i];
            let Some(rect) = p.rect(dpi) else { continue };
            if let Rest::Stashed { side, .. } = p.rest {
                // Fades in as the panel leaves the view.
                let out = match side {
                    Edge::Left => -rect.x,
                    Edge::Right => rect.x + rect.w - view_w,
                };
                tabs.push(PipTab {
                    rect: geo::tab_rect(side, rect, tab_w, view_w),
                    left: side == Edge::Left,
                    alpha: (out / rect.w).clamp(0.0, 1.0),
                });
            }
            if !rect.intersects(&view) {
                continue;
            }
            let Some(surface) = self.pip_surface(p.tid) else {
                continue;
            };
            let Some(geo) = window_geometry(&surface) else {
                continue;
            };
            let (origin, scale) = fit(rect, geo);
            let shown = *self.pips[i].shown_at.get_or_insert(now);
            let alpha = (now.duration_since(shown).as_secs_f32() / style::pip::FADE_SECS).min(1.0);
            fading |= alpha < 1.0;
            views.push(PipView {
                surface,
                rect,
                origin: (origin.0.round() as i32, origin.1.round() as i32),
                scale,
                radius,
                alpha,
            });
        }
        if fading {
            self.needs_render = true;
        }
        (views, tabs)
    }

    /// The surfaces on screen, for what only counts while visible.
    pub(crate) fn pip_shown(&self, surface: &WlSurface) -> bool {
        let (w, h) = self.output_size_f();
        let view = Rect {
            x: 0.0,
            y: 0.0,
            w,
            h,
        };
        self.toplevel_id(surface)
            .and_then(|tid| self.pip_rect(tid))
            .is_some_and(|r| r.intersects(&view))
    }

    /// Topmost first. `touch` widens the border a finger can take hold of.
    pub(crate) fn pip_at(&self, x: f32, y: f32, touch: bool) -> Option<PipHit> {
        if self.in_bar_band(x, y) {
            return None;
        }
        let dpi = self.dpi as f32;
        let (view_w, _) = self.output_size_f();
        let outside = dpi
            * if touch {
                style::pip::GRIP_TOUCH
            } else {
                style::pip::GRIP
            };
        let inside = style::pip::GRIP_INSIDE * dpi;
        // The tab is thinner than a finger.
        let tab_w = style::pip::TAB * dpi + outside;
        self.pips.iter().rev().find_map(|p| {
            let rect = p.rect(self.dpi)?;
            if let Rest::Stashed { side, .. } = p.rest {
                return geo::tab_rect(side, rect, tab_w, view_w)
                    .contains(x, y)
                    .then_some(PipHit::Tab(p.tid));
            }
            if let Some(edges) = geo::edges_at(rect, x, y, inside, outside) {
                return Some(PipHit::Edge(p.tid, edges));
            }
            if !rect.contains(x, y) {
                return None;
            }
            let tl = self.toplevels.get(p.tid)?.as_ref()?;
            let geo = window_geometry(tl.surface.wl_surface())?;
            let (origin, scale) = fit(rect, geo);
            Some(PipHit::Body {
                tid: p.tid,
                origin,
                scale,
            })
        })
    }

    pub(crate) fn pip_surface(&self, tid: ToplevelId) -> Option<WlSurface> {
        let tl = self.toplevels.get(tid)?.as_ref()?;
        Some(tl.surface.wl_surface().clone())
    }

    /// The pressed panel goes over the others.
    pub(crate) fn raise_pip(&mut self, tid: ToplevelId) {
        if let Some(i) = self.pips.iter().position(|p| p.tid == tid) {
            let panel = self.pips.remove(i);
            self.pips.push(panel);
            self.needs_render = true;
        }
    }

    fn begin_pip_drag(
        &mut self,
        tid: ToplevelId,
        input: DragInput,
        at: (f32, f32),
        edges: Option<Edges>,
    ) {
        let Some(rect) = self.pip_rect(tid) else {
            return;
        };
        let stashed = self
            .pips
            .iter()
            .any(|p| p.tid == tid && matches!(p.rest, Rest::Stashed { .. }));
        let kind = match edges {
            Some(edges) => DragKind::Resize { edges, start: rect },
            None => DragKind::Move {
                grab: (at.0 - rect.x, at.1 - rect.y),
            },
        };
        self.raise_pip(tid);
        self.pip_drag = Some(PipDrag {
            tid,
            input,
            kind,
            from: at,
            last: at,
            at: Instant::now(),
            velocity: (0.0, 0.0),
            moved: !stashed,
            from_client: false,
            button: crate::touch::BTN_LEFT,
        });
    }

    /// A press the shell keeps: the panel with Super held, or its tab.
    pub(crate) fn begin_pip_move(&mut self, tid: ToplevelId, input: DragInput, at: (f32, f32)) {
        self.begin_pip_drag(tid, input, at, None);
    }

    pub(crate) fn begin_pip_resize(
        &mut self,
        tid: ToplevelId,
        input: DragInput,
        at: (f32, f32),
        edges: Edges,
    ) {
        self.begin_pip_drag(tid, input, at, Some(edges));
    }

    /// `xdg_toplevel.move` or `.resize`: the client had the press and hands
    /// it over (the browser's own drag on the video). Only for a press that
    /// is down on this panel: the finger that went down on it, or the
    /// pointer press `serial` names.
    pub(crate) fn pip_grab_request(
        &mut self,
        surface: &ToplevelSurface,
        serial: Serial,
        edges: Option<Edges>,
    ) {
        let Some(tid) = self.toplevel_id(surface.wl_surface()) else {
            return;
        };
        if !self.pip(tid) || self.pip_drag.is_some() {
            return;
        }
        let touch = self.pip_touch.filter(|(_, t, _)| *t == tid);
        let pressed = self.pointer_pressed_on(surface.wl_surface(), serial);
        let (input, at) = match (touch, pressed) {
            (Some((slot, _, at)), _) => (DragInput::Touch(slot), Some(at)),
            (None, Some(_)) => (DragInput::Pointer, self.last_pointer_pos),
            (None, None) => return,
        };
        let Some(at) = at else { return };
        crate::touch::take_from_client(self, input);
        self.begin_pip_drag(tid, input, at, edges);
        if let Some(drag) = &mut self.pip_drag {
            drag.from_client = true;
            drag.button = pressed.unwrap_or(drag.button);
        }
    }

    /// The button of the pointer's click grab, when that began with
    /// `serial` on `root` or a surface of its tree.
    fn pointer_pressed_on(&self, root: &WlSurface, serial: Serial) -> Option<u32> {
        let ptr = self.seat.get_pointer().unwrap();
        if !self.pointer_grab || !ptr.has_grab(serial) {
            return None;
        }
        let start = ptr.grab_start_data()?;
        let (mut pressed, _) = start.focus?;
        while let Some(parent) = smithay::wayland::compositor::get_parent(&pressed) {
            pressed = parent;
        }
        (&pressed == root).then_some(start.button)
    }

    pub(crate) fn pip_drag_motion(&mut self, x: f32, y: f32) {
        let dpi = self.dpi;
        let area = self.pip_area();
        let Some(drag) = self.pip_drag.as_mut() else {
            return;
        };
        let now = Instant::now();
        let dt = now.duration_since(drag.at).as_secs_f32();
        if dt > 0.0 {
            let (vx, vy) = ((x - drag.last.0) / dt, (y - drag.last.1) / dt);
            drag.velocity = ((drag.velocity.0 + vx) / 2.0, (drag.velocity.1 + vy) / 2.0);
        }
        drag.last = (x, y);
        drag.at = now;
        let delta = (x - drag.from.0, y - drag.from.1);
        if !drag.moved {
            if delta.0.hypot(delta.1) <= style::pip::TAB_SLOP * dpi as f32 {
                return;
            }
            drag.moved = true;
        }
        let (tid, kind) = (drag.tid, drag.kind);
        let Some(panel) = self.pips.iter_mut().find(|p| p.tid == tid) else {
            return;
        };
        match kind {
            DragKind::Move { grab } => panel.hold_at(x - grab.0, y - grab.1),
            DragKind::Resize { edges, start } => {
                let aspect = start.w / start.h;
                let min = style::pip::MIN_WIDTH * dpi as f32;
                let max = geo::clamp_width(f32::MAX, aspect, area, min);
                let r = geo::resize(start, edges, delta, (min, max));
                // To whole logical px, so the edges not dragged stay still
                // under the size the client is configured to.
                let (w, _) = logical_for(r.w, aspect, dpi);
                let w = (w as f64 * dpi) as f32;
                let mut r = geo::resize(start, edges, delta, (w, w));
                if let Rest::Corner(c) = panel.rest {
                    r = geo::keep_corner(r, start, c);
                }
                panel.width = r.w;
                panel.hold_at(r.x, r.y);
            }
        }
        self.needs_render = true;
    }

    pub(crate) fn pip_drag_end(&mut self) {
        let Some(drag) = self.pip_drag.take() else {
            return;
        };
        let area = self.pip_area();
        let (view_w, _) = self.output_size_f();
        let free = self.keyboard.modifier_state().logo;
        let dpi = self.dpi;
        let Some(panel) = self.pips.iter_mut().find(|p| p.tid == drag.tid) else {
            return;
        };
        let Some(rect) = panel.rect(dpi) else {
            return;
        };
        match drag.kind {
            // A tap on the tab.
            DragKind::Move { .. } if !drag.moved => {
                if let Rest::Stashed { side, .. } = panel.rest {
                    panel.rest = geo::unstash(side, rect, area);
                }
            }
            DragKind::Move { .. } => {
                let still = drag.at.elapsed().as_secs_f32() > FLING_STALE_SECS;
                let velocity = if still { (0.0, 0.0) } else { drag.velocity };
                panel.rest = geo::release(rect, velocity, free, area, view_w);
                panel.x.velocity = velocity.0;
                panel.y.velocity = velocity.1;
            }
            // A cornered panel springs back into its corner at the new size.
            DragKind::Resize { .. } => {
                if let Rest::Free { .. } = panel.rest {
                    panel.rest = Rest::Free {
                        x: rect.x,
                        y: rect.y,
                    };
                }
            }
        }
        self.needs_render = true;
    }

    /// `springchick ipc pip`: each panel back to front, as
    /// `ID@X,Y+WxH REST`.
    pub(crate) fn pip_dump(&self) -> String {
        self.pips
            .iter()
            .map(|p| {
                let rest = match p.rest {
                    Rest::Corner(c) => format!("{c:?}"),
                    Rest::Free { .. } => "Free".into(),
                    Rest::Stashed { side, .. } => format!("Stashed{side:?}"),
                };
                match p.rect(self.dpi) {
                    Some(r) => format!(
                        "{}@{:.0},{:.0}+{:.0}x{:.0} {rest}",
                        p.tid, r.x, r.y, r.w, r.h
                    ),
                    None => format!("{}@unmapped {rest}", p.tid),
                }
            })
            .collect::<Vec<_>>()
            .join(" | ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firefox_gets_its_aspect_from_its_minimum_size() {
        assert_eq!(aspect_of((1, 1), None, (0, 0)), Some(16.0 / 9.0));
        assert_eq!(
            aspect_of((320, 180), Some((320, 180)), (142, 80)),
            Some(142.0 / 80.0)
        );
        assert_eq!(aspect_of((320, 180), Some((320, 180)), (0, 0)), None);
    }

    #[test]
    fn a_size_of_its_own_beats_the_minimum() {
        assert_eq!(
            aspect_of((400, 300), Some((320, 180)), (100, 100)),
            Some(4.0 / 3.0)
        );
        assert_eq!(aspect_of((400, 300), None, (0, 0)), Some(4.0 / 3.0));
    }

    #[test]
    fn the_browsers_titles_are_picture_in_picture() {
        assert!(is_pip_title("Picture-in-Picture"));
        assert!(is_pip_title("Picture in picture"));
        assert!(is_pip_title("Picture-in-picture"));
    }

    #[test]
    fn a_title_that_only_mentions_it_is_not() {
        assert!(!is_pip_title(""));
        assert!(!is_pip_title("Picture"));
        assert!(!is_pip_title("Picture in picture - Notes"));
        assert!(!is_pip_title("How to use Picture-in-Picture"));
    }

    #[test]
    fn a_panel_is_configured_in_whole_logical_px_at_its_aspect() {
        assert_eq!(logical_for(640.0, 16.0 / 9.0, 2.0), (320, 180));
        assert_eq!(logical_for(481.0, 4.0 / 3.0, 1.5), (321, 241));
        assert_eq!(logical_for(0.2, 100.0, 1.0), (1, 1));
    }

    #[test]
    fn a_window_is_drawn_at_the_scale_that_fits_it_to_its_panel() {
        let rect = Rect {
            x: 100.0,
            y: 50.0,
            w: 640.0,
            h: 360.0,
        };
        // The size it was configured: 1:1 at dpi 2, from the panel's corner.
        let geo = Rectangle::new((0, 0).into(), (320, 180).into());
        assert_eq!(fit(rect, geo), ((100.0, 50.0), 2.0));
        // Still at its own, squarer size: fitted by height and centred, with
        // its shadow margin kept off the panel.
        let geo = Rectangle::new((10, 10).into(), (360, 360).into());
        assert_eq!(fit(rect, geo), ((230.0, 40.0), 1.0));
    }
}
