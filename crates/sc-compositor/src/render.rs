//! Shared render path. Backends differ only in how they bind the framebuffer
//! and present.

use std::collections::{HashMap, HashSet};

use crate::background_effect::BlurRect;
use crate::gles_fx::BackdropKey;
use crate::scene::Scene;
use crate::skia_gl::SkiaGl;
use smithay::wayland::presentation::PresentationFeedbackCallback;

use sc_catalog::AppEntry;
use sc_icons::IconPixels;
use sc_shell_model::ShellModel;

use smithay::backend::renderer::element::surface::{
    render_elements_from_surface_tree, WaylandSurfaceRenderElement,
};
use smithay::backend::renderer::element::texture::TextureRenderElement;
use smithay::backend::renderer::element::utils::{
    Relocate, RelocateRenderElement, RescaleRenderElement,
};
use smithay::backend::renderer::element::{Element, Id as ElementId, Kind};
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesRenderer, GlesTexProgram, GlesTexture, Uniform, UniformName,
    UniformType,
};
use smithay::backend::renderer::utils::{draw_render_elements, CommitCounter};
use smithay::backend::renderer::{
    buffer_type, BufferType, Color32F, Frame, ImportDmaWl, ImportMemWl, Renderer, RendererSuper,
    Texture,
};
use smithay::backend::SwapBuffersError;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Physical, Point, Rectangle, Scale, Size, Transform};
use smithay::wayland::compositor::{
    with_surface_tree_downward, SurfaceAttributes, TraversalAction,
};

use tracing::warn;

/// ext-background-effect blur, logical px (scaled by dpi).
const BLUR_SIGMA_LOGICAL: f32 = 8.0;

/// The switcher backdrop, logical px. Stronger: it pushes all of Home back.
const BACKDROP_BLUR_SIGMA_LOGICAL: f32 = 18.0;

/// smithay's `texture.frag` (pin 7ddcd17) plus a rounded-rect SDF mask.
///
/// The mask works in framebuffer px off `gl_FragCoord`, with the card rect as
/// a uniform. `v_coords` can't be used: it folds in the client's viewport
/// crop, so for waydroid (a viewport-mapped gralloc buffer) the mask
/// collapses to a constant, painting the card black or unrounded. Inverting
/// `tex_matrix` in the shader breaks on the phone's precision.
const ROUNDED_TEX_SHADER: &str = r#"#version 100

//_DEFINES_

#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif

precision highp float;
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

uniform float alpha;
varying vec2 v_coords;

uniform float corner_radius;
// The card in framebuffer px: origin in `gl_FragCoord` space (y from the
// bottom), then size.
uniform vec4 card_rect;
// Half-width of the edge ramp.
uniform float aa;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

void main() {
    vec4 color = texture2D(tex, v_coords);

#if defined(NO_ALPHA)
    color = vec4(color.rgb, 1.0) * alpha;
#else
    color = color * alpha;
#endif

#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif

    // Rounded-rect signed distance field in card-local physical px.
    vec2 p = gl_FragCoord.xy - card_rect.xy;
    vec2 half_size = card_rect.zw * 0.5;
    vec2 q = abs(p - half_size) - (half_size - vec2(corner_radius));
    float dist = length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - corner_radius;
    float mask = 1.0 - smoothstep(-aa, aa, dist);
    color *= mask;

    gl_FragColor = color;
}
"#;

/// Call once per backend after creating the `GlesRenderer`.
pub fn compile_rounded_tex_shader(
    renderer: &mut GlesRenderer,
) -> Result<GlesTexProgram, GlesError> {
    renderer.compile_custom_texture_shader(
        ROUNDED_TEX_SHADER,
        &[
            UniformName::new("corner_radius", UniformType::_1f),
            UniformName::new("card_rect", UniformType::_4f),
            UniformName::new("aa", UniformType::_1f),
        ],
    )
}

pub struct ArrangeView<'a> {
    pub drag_app: Option<&'a str>,
    /// Output pixels.
    pub drag_pos: Option<(f32, f32)>,
    pub over_dock: bool,
    /// Upright panel px.
    pub cutouts: Vec<sc_layout::Rect>,
}

/// Everything the Skia home pass draws from, assembled by [`pass_home`].
pub struct HomeView<'a> {
    /// Dock/dots page. Grid icons come from `grid_positions`.
    pub page: usize,
    pub model: &'a ShellModel,
    pub icon_cache: &'a HashMap<String, IconPixels>,
    pub app_catalog: &'a HashMap<String, AppEntry>,
    pub pressed_app: Option<&'a str>,
    /// `(app_id, seconds since spawn)` per pending launch.
    pub launch_pulses: &'a [(String, f32)],
    pub running_apps: &'a HashSet<String>,
    pub arrange: Option<&'a ArrangeView<'a>>,
    pub grid_positions: &'a HashMap<String, (f32, f32)>,
    pub dock_positions: &'a HashMap<String, (f32, f32)>,
    /// Drawn with the grid so it pages with it.
    pub library: Option<&'a LibraryView>,
    /// Home bounce (up) and drag-out (sideways).
    pub lift: f32,
    pub shift: f32,
    pub recede: Option<crate::scene::HomeRecede>,
    /// Scale and alpha while Home comes in after an unlock.
    pub arrival: Option<(f32, f32)>,
}

/// Tiles are page-local; `x_offset` slides them with the pages.
pub struct LibraryView {
    pub tiles: Vec<sc_layout::library::FolderSlot>,
    /// Up to four ids per tile, parallel to `tiles`.
    pub previews: Vec<Vec<String>>,
    pub search: sc_layout::Rect,
    pub x_offset: f32,
}

pub struct FolderView {
    pub layout: sc_layout::library::PanelLayout,
    pub title: String,
    pub pressed: Option<usize>,
    pub anchor: (f32, f32),
    /// 0→1, and back while closing.
    pub progress: f32,
}

pub struct MenuView {
    /// Output pixels.
    pub layout: sc_layout::menu::MenuLayout,
    /// `(label, destructive)`, parallel to `layout.items`.
    pub items: Vec<(String, bool)>,
    pub pressed: Option<usize>,
    pub anchor: (f32, f32),
    pub progress: f32,
}

#[derive(Default)]
pub struct CardChromeView {
    /// 0 when the deck is down.
    pub icon_alpha: f32,
    /// `None` when no title is on screen.
    pub title: Option<(crate::ui_state::ToplevelId, String)>,
    /// Already multiplied by `icon_alpha`.
    pub title_alpha: f32,
}

/// Obligations for the backend after presenting: unanswered feedback hangs a
/// client, and an unreleased blocker leaves its commit unapplied. See
/// [`crate::presentation`] and [`crate::pacing`].
#[derive(Default)]
pub struct FrameSinks {
    pub presented: Vec<PresentationFeedbackCallback>,
    pub unblocked: Vec<smithay::reexports::wayland_server::Client>,
}

pub struct DrawCtx<'a> {
    pub scene: &'a Scene,
    pub app_surface: Option<&'a WlSurface>,
    pub skia: &'a mut SkiaGl,
    /// The blur and the cards' shadow and scrim.
    pub fx: &'a mut crate::gles_fx::GlesFx,
    pub wallpaper: &'a mut crate::wallpaper::Wallpaper,
    pub model: &'a ShellModel,
    pub icon_cache: &'a HashMap<String, IconPixels>,
    pub app_catalog: &'a HashMap<String, AppEntry>,
    /// A change drops the renderer's uploaded icons.
    pub catalog_gen: u64,
    pub toplevels: &'a Vec<Option<crate::AppToplevel>>,
    /// `dpi`. Apps render oversized buffers, so elements are generated at this
    /// scale to land at physical size.
    pub app_scale: f64,
    /// Usable-area origin: below/right of top/left exclusive zones.
    pub app_origin: (i32, i32),
    /// Physical rect the app is cut to while its column opens out.
    pub app_clip: Option<Rectangle<i32, Physical>>,
    /// The focused column and its corner radius, physical px: the app is
    /// masked to it.
    pub app_rounded: Option<(Rectangle<i32, Physical>, f32)>,
    /// winit = Flipped180; DRM = connector transform.
    pub transform: Transform,
    /// Composed on `transform` for every pass; Skia gets it via
    /// [`SkiaGl::set_view`].
    pub rotation: crate::rotation::Rotation,
    /// DRM scanout is Y-flipped vs Skia's BottomLeft surface; winit is not.
    pub skia_flip_y: bool,
    pub frame_time: u32,
    pub osd: Option<crate::osd::View>,
    pub omnibar: Option<&'a crate::omnibar::OmnibarView>,
    pub bare_home: bool,
    pub minimap: Option<&'a (crate::minimap::Minimap, f32)>,
    pub rail: Option<&'a crate::columns::Rail>,
    pub rex: Option<&'a crate::rex::RexView>,
    pub screenshot_flash: Option<crate::screenshot::FlashView>,
    pub region_select: Option<crate::region_select::Overlay>,
    pub home_arrival: Option<(f32, f32)>,
    /// Physical coords.
    pub touches: &'a [crate::touch_viz::TouchMark],
    /// Physical px.
    pub cursor: Option<(f32, f32)>,
    /// Anything but `Unlocked` replaces the scene; see [`draw_locked`].
    pub lock_view: crate::session_lock::LockView,
    pub lock_surface: Option<&'a WlSurface>,
    pub layers_below: &'a [(WlSurface, (i32, i32))],
    pub layers_above: &'a [(WlSurface, (i32, i32))],
    /// Docked members of `layers_above` and the app whose card carries them.
    pub card_layers: (&'a [WlSurface], Option<&'a WlSurface>),
    /// Set once a card pass drew them, so the overlay pass skips them.
    pub card_layers_drawn: bool,
    /// The held buffer, its physical rect this frame, and where it rests.
    pub closing: Option<(
        &'a smithay::backend::renderer::utils::Buffer,
        sc_layout::Rect,
        sc_layout::Rect,
    )>,
    /// Root→leaf, clamped physical origins. Above the app, below top layers.
    pub app_popups: &'a [(WlSurface, (i32, i32))],
    /// A floating dialog, its buffer origin and draw scale: the app is
    /// frosted under it.
    pub dialog: Option<(&'a WlSurface, (i32, i32), f64, f32)>,
    /// Picture-in-picture panels, back to front: over the apps, the deck and
    /// Home, under the top layers.
    pub pips: &'a [crate::pip::PipView],
    pub pip_tabs: &'a [crate::pip::PipTab],
    /// Root→leaf. Above the layers, below springchick chrome.
    pub layer_popups: &'a [(WlSurface, (i32, i32))],
    pub bar_alpha: f32,
    /// Drawn rect of the card the pill rides, set by the card passes. Drawn
    /// bounds, not the slot: with a top bar the client's pixels end short of the
    /// slot bottom.
    pub pill_anchor: Option<sc_layout::Rect>,
    /// The rotation dip.
    pub dim: f32,
    pub pressed_app: Option<&'a str>,
    /// `(app_id, seconds since spawn)`.
    pub launch_pulses: &'a [(String, f32)],
    pub running_apps: &'a HashSet<String>,
    pub arrange: Option<ArrangeView<'a>>,
    pub icon_menu: Option<&'a MenuView>,
    pub library: Option<&'a LibraryView>,
    pub folder: Option<&'a FolderView>,
    pub card_chrome: &'a CardChromeView,
    pub deck_mirror: bool,
    /// Screen-space centers from `State.grid_anim`.
    pub grid_positions: &'a HashMap<String, (f32, f32)>,
    /// Screen-space centers from `State.dock_anim`.
    pub dock_positions: &'a HashMap<String, (f32, f32)>,
    /// The backend can use a narrowed damage hint; `draw_scene` decides
    /// whether this frame qualifies.
    pub report_partial_damage: bool,
    /// The app surface and its last presented `CommitCounter`. A different
    /// surface resets to full damage.
    pub last_present: &'a mut Option<(WlSurface, CommitCounter)>,
    /// Applied when `corner_radius > 0`.
    pub rounded_tex_shader: &'a GlesTexProgram,
    /// Expected presentation time, for releasing commit-timing commits.
    pub frame_target: smithay::utils::Time<smithay::utils::Monotonic>,
    pub sinks: &'a mut FrameSinks,
}

impl DrawCtx<'_> {
    fn base(&self) -> Transform {
        self.transform + self.rotation.transform()
    }

    /// Element space for [`Self::base`], and what Skia and the scene lay out in.
    fn view(&self, size: Size<i32, Physical>) -> Size<i32, Physical> {
        self.rotation.app_size((size.w, size.h)).into()
    }
}

/// Blur whatever is already drawn behind `surface`, if it asked. Run after
/// everything behind it and before the surface.
fn blur_behind(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &mut DrawCtx<'_>,
    surface: &WlSurface,
    origin: (i32, i32),
    scale: f64,
) {
    let rects = crate::background_effect::blur_rects(surface, origin, scale);
    if rects.is_empty() {
        return;
    }
    let sigma = BLUR_SIGMA_LOGICAL * scale as f32;
    frost_live(renderer, framebuffer, size, ctx, &rects, sigma);
}

/// View-space blur rects as the framebuffer region [`crate::gles_fx`] paints.
fn fb_region(
    size: Size<i32, Physical>,
    ctx: &DrawCtx<'_>,
    rects: &[BlurRect],
) -> Vec<Rectangle<i32, Physical>> {
    let base = ctx.base();
    crate::gles_fx::clip_region(rects, |r| fb_rect((r.x, r.y, r.w, r.h), base, size))
}

/// Blur what's drawn so far inside `rects`, afresh.
fn frost_live(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &mut DrawCtx<'_>,
    rects: &[BlurRect],
    sigma: f32,
) {
    let region = fb_region(size, ctx, rects);
    ctx.fx
        .blur_backdrop(renderer, framebuffer, size, &region, sigma);
}

/// Paint the cached frost for `key`, priming it from what's drawn so far.
/// `clip` of `None` paints everything.
fn frost_cached(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &mut DrawCtx<'_>,
    (key, sigma): (BackdropKey, f32),
    clip: Option<&[BlurRect]>,
) {
    let region = clip.map(|rects| fb_region(size, ctx, rects));
    ctx.fx
        .blur_backdrop_cached(renderer, framebuffer, size, key, sigma, region.as_deref());
}

fn draw_layer(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &DrawCtx<'_>,
    surface: &WlSurface,
    origin: (i32, i32),
    (scale, alpha): (f64, f32),
) -> Result<(), SwapBuffersError> {
    let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
        render_elements_from_surface_tree(
            renderer,
            surface,
            origin,
            scale,
            alpha,
            Kind::Unspecified,
        );
    if elements.is_empty() {
        return Ok(());
    }
    let mut frame = renderer
        .render(framebuffer, size, ctx.base())
        .map_err(SwapBuffersError::from)?;
    let damage = Rectangle::from_size(ctx.view(size));
    if let Err(e) = draw_render_elements(&mut frame, scale, &elements, &[damage]) {
        warn!(?e, "failed to draw layer surface");
    }
    let _sync = frame.finish().map_err(SwapBuffersError::from)?;
    Ok(())
}

/// A shrunken app card in physical px.
#[derive(Clone, Copy, Debug)]
struct Card {
    x: i32,
    y: i32,
    /// 1.0 = fullscreen.
    scale: f32,
    /// Physical px. `0` uses the default program.
    corner_radius: f32,
    /// For the shader's SDF.
    size: (f32, f32),
}

impl Card {
    fn centered(
        output: Size<i32, Physical>,
        center_x: f32,
        center_y: f32,
        scale: f32,
        corner_radius: f32,
    ) -> Self {
        let w = output.w as f32 * scale;
        let h = output.h as f32 * scale;
        Card {
            x: (center_x - w / 2.0) as i32,
            y: (center_y - h / 2.0) as i32,
            scale,
            corner_radius,
            size: (w, h),
        }
    }

    /// Not `Transform::invert()`: as rect mappings the flipped quarter-turns are
    /// involutions, and `invert()` pairs them, mis-mapping everything composed
    /// with winit's `Flipped180`. The round-trip test keeps this honest.
    fn inverse_transform(t: Transform) -> Transform {
        match t {
            Transform::_90 => Transform::_270,
            Transform::_270 => Transform::_90,
            other => other,
        }
    }

    /// A card drawn with `card_t` in a view drawn with `base` (a landscape app in
    /// an upright deck, or vice versa). The slot stays where [`Card::centered`]
    /// put it; only the space changes. The rect goes through the output
    /// transform and back through the composed one, since winit (`Flipped180`)
    /// and DRM (`Normal`) disagree and a hardcoded mapping mirrors on one.
    #[allow(clippy::too_many_arguments)]
    fn placed(
        view: Size<i32, Physical>,
        center_x: f32,
        center_y: f32,
        scale: f32,
        corner_radius: f32,
        base: Transform,
        card_t: Transform,
    ) -> Self {
        let slot = Card::centered(view, center_x, center_y, scale, corner_radius);
        if card_t == base {
            return slot;
        }
        let rect: Rectangle<i32, Physical> = Rectangle::new(
            slot.origin(),
            (slot.size.0 as i32, slot.size.1 as i32).into(),
        );
        let turned = Card::turned_rect(rect, view, base, card_t);
        Card {
            x: turned.loc.x,
            y: turned.loc.y,
            scale,
            corner_radius,
            size: (turned.size.w as f32, turned.size.h as f32),
        }
    }

    /// A view rect in the space of a frame drawn with `card_t`.
    fn turned_rect(
        rect: Rectangle<i32, Physical>,
        view: Size<i32, Physical>,
        base: Transform,
        card_t: Transform,
    ) -> Rectangle<i32, Physical> {
        if card_t == base {
            return rect;
        }
        let framebuffer = base.transform_size(view);
        let on_screen = base.transform_rect_in(rect, &view);
        Card::inverse_transform(card_t).transform_rect_in(on_screen, &framebuffer)
    }

    /// The view's left as a unit vector in a frame drawn with `card_t`: where
    /// the fan's shadow falls on a card turned against the view.
    fn view_left(view: Size<i32, Physical>, base: Transform, card_t: Transform) -> (f32, f32) {
        let at = |x: i32| {
            let px = Rectangle::new((x, 0).into(), (1, 1).into());
            Card::turned_rect(px, view, base, card_t).loc
        };
        let d = at(0) - at(1);
        (d.x as f32, d.y as f32)
    }

    fn origin(&self) -> Point<i32, Physical> {
        Point::<i32, Physical>::from((self.x, self.y))
    }

    /// Where the root surface actually lands: a backgrounded toplevel keeps its
    /// configured size, so it may be smaller or offset from the card. Shadow,
    /// scrim and the shader mask all use this. The root is `elements.last()`:
    /// the slice is front-to-back.
    fn drawn_bounds(
        &self,
        elements: &[WaylandSurfaceRenderElement<GlesRenderer>],
        app_scale: f64,
    ) -> (f32, f32, f32, f32) {
        let Some(root) = elements.last() else {
            return (self.x as f32, self.y as f32, self.size.0, self.size.1);
        };
        let g = root.geometry(Scale::from(app_scale));
        (
            self.x as f32 + g.loc.x as f32 * self.scale,
            self.y as f32 + g.loc.y as f32 * self.scale,
            g.size.w as f32 * self.scale,
            g.size.h as f32 * self.scale,
        )
    }

    /// The drawn rect in `gl_FragCoord` terms (origin bottom-left), via the same
    /// projection `GlesFrame::render` builds. Hand-rolling "transform then flip"
    /// is right on winit and upside-down on DRM.
    fn fb_rect(
        &self,
        bounds: Bounds,
        pass_transform: Transform,
        fb_size: Size<i32, Physical>,
    ) -> [f32; 4] {
        fb_rect(bounds, pass_transform, fb_size)
    }
}

/// See [`Card::fb_rect`]; `bounds` is in the space of a pass drawn with
/// `pass_transform`.
pub(crate) fn fb_rect(
    (x, y, w, h): Bounds,
    pass_transform: Transform,
    fb_size: Size<i32, Physical>,
) -> [f32; 4] {
    // Axis-swapped for a quarter turn, as `GlesFrame::render` does.
    let elem = pass_transform.transform_size(fb_size);
    let (ew, eh) = (elem.w as f32, elem.h as f32);
    let (fw, fh) = (fb_size.w as f32, fb_size.h as f32);
    let m = pass_transform.matrix().to_cols_array();

    let project = |px: f32, py: f32| -> (f32, f32) {
        let (nx, ny) = (2.0 * px / ew - 1.0, 1.0 - 2.0 * py / eh);
        let tx = m[0] * nx + m[2] * ny + m[4];
        let ty = m[1] * nx + m[3] * ny + m[5];
        // GL's y flip, after the transform like the renderer's `flip180`.
        ((tx + 1.0) * 0.5 * fw, (-ty + 1.0) * 0.5 * fh)
    };

    let (x0, y0) = project(x, y);
    let (x1, y1) = project(x + w, y + h);
    [x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs()]
}

/// `(x, y, w, h)` in view px.
type Bounds = (f32, f32, f32, f32);

fn union(a: Bounds, b: Bounds) -> Bounds {
    let x = a.0.min(b.0);
    let y = a.1.min(b.1);
    (
        x,
        y,
        (a.0 + a.2).max(b.0 + b.2) - x,
        (a.1 + a.3).max(b.1 + b.3) - y,
    )
}

/// The docked layers riding `host`'s card, in the card's app-local space.
/// Front-to-back, so they go before the app's elements. Marks them drawn.
fn card_layer_elements(
    renderer: &mut GlesRenderer,
    ctx: &mut DrawCtx<'_>,
    host: &WlSurface,
    alpha: f32,
) -> Vec<WaylandSurfaceRenderElement<GlesRenderer>> {
    if ctx.card_layers.1 != Some(host) {
        return Vec::new();
    }
    let (ox, oy) = ctx.app_origin;
    let elements: Vec<_> = ctx
        .layers_above
        .iter()
        .filter(|(s, _)| ctx.card_layers.0.contains(s))
        .flat_map(|(s, (x, y))| {
            render_elements_from_surface_tree(
                renderer,
                s,
                (x - ox, y - oy),
                ctx.app_scale,
                alpha,
                Kind::Unspecified,
            )
        })
        .collect();
    ctx.card_layers_drawn |= !elements.is_empty();
    elements
}

type ScaledTexture = RescaleRenderElement<RelocateRenderElement<TextureRenderElement<GlesTexture>>>;

/// Everything a card draws under one mask: the app tree (front-to-back, with
/// any docked layers first), the OSK slide-out, and the mask's bounds.
struct CardContent {
    elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>>,
    closing: Option<ScaledTexture>,
    bounds: Bounds,
}

/// The held OSK buffer as an element filling `rect` (physical), whatever
/// scale the client rendered at. Draw it at scale 1.
fn closing_element(
    renderer: &mut GlesRenderer,
    buffer: &smithay::backend::renderer::utils::Buffer,
    rect: sc_layout::Rect,
) -> Option<TextureRenderElement<GlesTexture>> {
    let texture = match buffer_type(buffer) {
        Some(BufferType::Shm) => renderer.import_shm_buffer(buffer, None, &[]).ok(),
        Some(BufferType::Dma) => renderer.import_dma_buffer(buffer, None, &[]).ok(),
        _ => None,
    }?;
    let whole = Rectangle::from_size(texture.size().to_logical(1, Transform::Normal).to_f64());
    Some(TextureRenderElement::from_static_texture(
        ElementId::new(),
        renderer.context_id(),
        (rect.x as f64, rect.y as f64),
        texture,
        1,
        Transform::Normal,
        Some(1.0),
        Some(whole),
        Some((rect.w as i32, rect.h as i32).into()),
        None,
        Kind::Unspecified,
    ))
}

/// The OSK sliding out of `host`'s card: drawn at its slid position and
/// clipped by the card mask, which spans its resting rect. Marks it drawn.
fn card_closing(
    renderer: &mut GlesRenderer,
    ctx: &mut DrawCtx<'_>,
    host: &WlSurface,
    card: Card,
) -> Option<(ScaledTexture, Bounds)> {
    if ctx.card_layers.1 != Some(host) {
        return None;
    }
    let (buffer, rect, rest) = ctx.closing?;
    let (ox, oy) = (ctx.app_origin.0 as f32, ctx.app_origin.1 as f32);
    let local = sc_layout::Rect {
        x: rect.x - ox,
        y: rect.y - oy,
        ..rect
    };
    let element = closing_element(renderer, buffer, local)?;
    let relocated = RelocateRenderElement::from_element(element, card.origin(), Relocate::Relative);
    let scaled = RescaleRenderElement::from_element(
        relocated,
        card.origin(),
        Scale::from(card.scale as f64),
    );
    let s = card.scale;
    let bounds = (
        card.x as f32 + (rest.x - ox) * s,
        card.y as f32 + (rest.y - oy) * s,
        rest.w * s,
        rest.h * s,
    );
    ctx.card_layers_drawn = true;
    Some((scaled, bounds))
}

/// Relocate and rescale the tree to the card, then draw it into an open
/// frame. Rounded cards go through the shader in one `draw_render_elements`
/// call: the slice is front-to-back and reversed internally, so splitting it
/// drew waydroid's opaque root over its content (a black card). Every element
/// gets the mask, since it's in framebuffer coords.
fn draw_card_in_frame(
    frame: &mut GlesFrame<'_, '_>,
    size: Size<i32, Physical>,
    ctx: &DrawCtx<'_>,
    content: CardContent,
    card: Card,
    pass_transform: Transform,
) {
    let CardContent {
        elements,
        closing,
        bounds,
    } = content;
    if elements.is_empty() {
        return;
    }
    let app_scale = ctx.app_scale;
    let card_rect = card.fb_rect(bounds, pass_transform, size);
    let damage = Rectangle::from_size(pass_transform.transform_size(size));
    let scaled: Vec<
        RescaleRenderElement<RelocateRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>>,
    > = elements
        .into_iter()
        .map(|e| {
            let relocated =
                RelocateRenderElement::from_element(e, card.origin(), Relocate::Relative);
            RescaleRenderElement::from_element(
                relocated,
                card.origin(),
                Scale::from(card.scale as f64),
            )
        })
        .collect();

    if card.corner_radius > 0.5 {
        // Full size: a crisp edge. Shrunk: softer, so it holds up in motion.
        let aa = if card.scale >= 0.99 {
            0.5
        } else {
            (card_rect[2].min(card_rect[3]) * 0.004).max(0.5)
        };
        let uniforms = vec![
            Uniform::new("corner_radius", card.corner_radius),
            Uniform::new("card_rect", card_rect),
            Uniform::new("aa", aa),
        ];
        frame.override_default_tex_program(ctx.rounded_tex_shader.clone(), uniforms);
    }
    if let Err(e) = draw_render_elements(frame, app_scale, &scaled, &[damage]) {
        warn!(?e, "failed to draw scaled card elements");
    }
    // On top of the app, under the same mask.
    if let Some(closing) = closing {
        // Sized in physical px already.
        if let Err(e) = draw_render_elements::<GlesRenderer, f64, ScaledTexture>(
            frame,
            1.0,
            &[closing],
            &[damage],
        ) {
            warn!(?e, "failed to draw closing layer in card");
        }
    }
    frame.clear_tex_program_override();
}

/// Element collection borrows the renderer, so it happens before any pass.
struct ScenePlan {
    app_elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>>,
    below_elements: Vec<Vec<WaylandSurfaceRenderElement<GlesRenderer>>>,
    /// `None` when fullscreen or absent.
    window_transform: Option<crate::scene::WindowTransform>,
    is_fullscreen: bool,
    /// A fullscreen-scaled window with no content yet must still show Home.
    app_fills_screen: bool,
    app_blur: Vec<BlurRect>,
    /// Translucent or fading in, so Home is drawn and blurred behind it.
    app_blurred: bool,
    /// Below 1 while a fullscreen window fades in; its blur ramps with it.
    app_alpha: f32,
}

fn plan_scene(renderer: &mut GlesRenderer, ctx: &DrawCtx<'_>) -> ScenePlan {
    let scene = ctx.scene;
    let is_fullscreen = scene.window_covers_screen();
    let app_alpha = scene.window.as_ref().map_or(1.0, |(_, t)| t.alpha);

    let app_elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
        if let Some(wl_surface) = ctx.app_surface {
            render_elements_from_surface_tree(
                renderer,
                wl_surface,
                if is_fullscreen {
                    ctx.app_origin
                } else {
                    (0, 0)
                },
                ctx.app_scale,
                app_alpha,
                Kind::Unspecified,
            )
        } else {
            Vec::new()
        };

    let below_elements: Vec<Vec<WaylandSurfaceRenderElement<GlesRenderer>>> = ctx
        .layers_below
        .iter()
        .map(|(surface, origin)| {
            render_elements_from_surface_tree(
                renderer,
                surface,
                *origin,
                ctx.app_scale,
                1.0,
                Kind::Unspecified,
            )
        })
        .filter(|e| !e.is_empty())
        .collect();

    let app_fills_screen = is_fullscreen && !app_elements.is_empty();
    let app_blur = ctx
        .app_surface
        .map(|s| crate::background_effect::blur_rects(s, ctx.app_origin, ctx.app_scale))
        .unwrap_or_default();

    ScenePlan {
        app_blurred: app_fills_screen && (!app_blur.is_empty() || app_alpha < 1.0),
        app_alpha,
        app_elements,
        below_elements,
        window_transform: scene.window.as_ref().map(|(_, t)| *t),
        is_fullscreen,
        app_fills_screen,
        app_blur,
    }
}

/// Full output by default. Narrowed only for a quiet fullscreen app that is a
/// single element at the origin with nothing else composited. Skia overlays
/// are caught by the draw counter in [`draw_scene`].
fn flip_damage(
    size: Size<i32, Physical>,
    ctx: &mut DrawCtx<'_>,
    plan: &ScenePlan,
) -> Vec<Rectangle<i32, Physical>> {
    let full_damage = Rectangle::from_size(size);
    let any_blur = plan.app_blurred
        || ctx.scene.backdrop_blur > 0.0
        || ctx.minimap.is_some()
        || ctx
            .layers_above
            .iter()
            .chain(ctx.app_popups)
            .chain(ctx.layer_popups)
            .any(|(surface, _)| crate::background_effect::has_blur_region(surface));

    let only_app = ctx.scene.cards.is_empty()
        && ctx.scene.ghost.is_none()
        && ctx.layers_below.is_empty()
        && ctx.layers_above.is_empty()
        && ctx.app_popups.is_empty()
        && ctx.layer_popups.is_empty()
        && ctx.dialog.is_none()
        && ctx.pips.is_empty()
        && ctx.closing.is_none();
    if !(ctx.report_partial_damage
        && only_app
        && !any_blur
        && plan.app_fills_screen
        && plan.app_elements.len() == 1)
    {
        return vec![full_damage];
    }

    let app_wl = ctx
        .app_surface
        .expect("app_fills_screen implies app_surface");
    let elem = &plan.app_elements[0];
    let same_surface = ctx.last_present.as_ref().is_some_and(|(s, _)| s == app_wl);
    let since = same_surface
        .then(|| ctx.last_present.as_ref().map(|(_, c)| *c))
        .flatten();
    let damage = elem.damage_since(Scale::from(ctx.app_scale), since);
    *ctx.last_present = Some((app_wl.clone(), elem.current_commit()));
    // No baseline on a newly focused surface: repaint all.
    if same_surface {
        let turn = ctx.rotation.transform();
        let view = ctx.view(size);
        damage
            .iter()
            .map(|r| turn.transform_rect_in(*r, &view))
            .collect()
    } else {
        vec![full_damage]
    }
}

/// Masks the app to its rounded column until `clear_tex_program_override`.
fn round_app(frame: &mut GlesFrame<'_, '_>, size: Size<i32, Physical>, ctx: &DrawCtx<'_>) {
    let Some((r, radius)) = ctx.app_rounded else {
        return;
    };
    let bounds = (
        r.loc.x as f32,
        r.loc.y as f32,
        r.size.w as f32,
        r.size.h as f32,
    );
    let uniforms = vec![
        Uniform::new("corner_radius", radius),
        Uniform::new("card_rect", fb_rect(bounds, ctx.base(), size)),
        Uniform::new("aa", 0.5f32),
    ];
    frame.override_default_tex_program(ctx.rounded_tex_shader.clone(), uniforms);
}

/// Pass 1: clear, below-app layers, and the app if opaquely fullscreen.
/// Rotated or blurred apps get their own passes.
fn pass_background(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &DrawCtx<'_>,
    plan: &ScenePlan,
) -> Result<(), SwapBuffersError> {
    // Everything here is in the view: layers are arranged there and the app
    // is drawn there.
    let damage = Rectangle::from_size(ctx.view(size));
    let app_covers = plan.app_fills_screen && !plan.app_blurred;
    let mut frame = renderer
        .render(framebuffer, size, ctx.base())
        .map_err(SwapBuffersError::from)?;
    let [_, r, g, b] = ctx
        .skia
        .theme
        .background
        .to_be_bytes()
        .map(|c| c as f32 / 255.0);
    frame
        .clear(Color32F::new(r, g, b, 1.0), &[damage])
        .map_err(SwapBuffersError::from)?;
    // Columns cover the view only up to their gaps: with the rail shown,
    // `wallpaper_behind_windows` fills those with the wallpaper.
    let wallpaper_shows = !app_covers || (ctx.rail.is_some() && ctx.wallpaper.behind_windows());
    if let Some(tex) = ctx.wallpaper.texture().filter(|_| wallpaper_shows) {
        let src = crate::wallpaper::cover_src(tex.size(), damage.size);
        frame
            .render_texture_from_to(
                tex,
                src,
                damage,
                &[damage],
                &[],
                Transform::Normal,
                1.0,
                None,
                &[],
            )
            .map_err(SwapBuffersError::from)?;
    }

    for elements in &plan.below_elements {
        if let Err(e) = draw_render_elements(&mut frame, ctx.app_scale, elements, &[damage]) {
            warn!(?e, "failed to draw background layer surface");
        }
    }

    if app_covers {
        let clip = ctx
            .app_clip
            .and_then(|c| c.intersection(damage))
            .unwrap_or(damage);
        round_app(&mut frame, size, ctx);
        if let Err(e) = draw_render_elements(&mut frame, ctx.app_scale, &plan.app_elements, &[clip])
        {
            warn!(?e, "failed to draw app elements");
        }
        frame.clear_tex_program_override();
    }

    let _sync = frame.finish().map_err(SwapBuffersError::from)?;
    Ok(())
}

/// Skipped once the app has actually covered the screen, or Home flashes
/// over it before the state settles. Gating on scale alone blanks the app
/// before its first frame. A blurred app needs Home even in `App`.
fn pass_home(size: Size<i32, Physical>, ctx: &mut DrawCtx<'_>, plan: &ScenePlan) {
    let scene = ctx.scene;
    if ctx.bare_home || !(plan.app_blurred || (scene.show_home && !plan.app_fills_screen)) {
        return;
    }
    if backdrop_key(size, ctx, plan).is_some_and(|k| ctx.fx.backdrop_cached(k)) {
        return;
    }
    let view = HomeView {
        page: scene.home_page,
        model: ctx.model,
        icon_cache: ctx.icon_cache,
        app_catalog: ctx.app_catalog,
        pressed_app: ctx.pressed_app,
        launch_pulses: ctx.launch_pulses,
        running_apps: ctx.running_apps,
        arrange: ctx.arrange.as_ref(),
        grid_positions: ctx.grid_positions,
        dock_positions: ctx.dock_positions,
        library: ctx.library,
        lift: scene.home_lift,
        shift: scene.home_shift,
        recede: scene.home_recede,
        arrival: ctx.home_arrival,
    };
    let v = ctx.view(size);
    ctx.skia.draw_home(v.w, v.h, ctx.skia_flip_y, &view);
}

/// Only when Home itself is drawn.
fn pass_icon_menu(size: Size<i32, Physical>, ctx: &mut DrawCtx<'_>, plan: &ScenePlan) {
    let Some(menu) = ctx.icon_menu else {
        return;
    };
    if ctx.bare_home || !ctx.scene.show_home || plan.app_fills_screen {
        return;
    }
    let v = ctx.view(size);
    ctx.skia.draw_icon_menu(v.w, v.h, menu, ctx.skia_flip_y);
}

fn pass_folder(size: Size<i32, Physical>, ctx: &mut DrawCtx<'_>, plan: &ScenePlan) {
    let Some(folder) = ctx.folder else {
        return;
    };
    if ctx.bare_home || !ctx.scene.show_home || plan.app_fills_screen {
        return;
    }
    let (icon_cache, app_catalog) = (ctx.icon_cache, ctx.app_catalog);
    let v = ctx.view(size);
    ctx.skia
        .draw_folder_panel(v.w, v.h, folder, icon_cache, app_catalog, ctx.skia_flip_y);
}

fn pass_blurred_app(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &mut DrawCtx<'_>,
    plan: &ScenePlan,
) -> Result<(), SwapBuffersError> {
    if !plan.app_blurred {
        return Ok(());
    }
    let sigma = BLUR_SIGMA_LOGICAL * ctx.app_scale as f32;
    let rects = plan.app_blur.as_slice();
    match backdrop_key(size, ctx, plan) {
        Some(key) => frost_cached(renderer, framebuffer, size, ctx, (key, sigma), Some(rects)),
        None => frost_live(
            renderer,
            framebuffer,
            size,
            ctx,
            rects,
            sigma * plan.app_alpha,
        ),
    }
    let damage = Rectangle::from_size(ctx.view(size));
    let mut frame = renderer
        .render(framebuffer, size, ctx.base())
        .map_err(SwapBuffersError::from)?;
    round_app(&mut frame, size, ctx);
    if let Err(e) = draw_render_elements(&mut frame, ctx.app_scale, &plan.app_elements, &[damage]) {
        warn!(?e, "failed to draw blurred app elements");
    }
    frame.clear_tex_program_override();
    let _sync = frame.finish().map_err(SwapBuffersError::from)?;
    Ok(())
}

/// Portrait if not a tracked toplevel.
fn surface_rotation(ctx: &DrawCtx<'_>, surface: &WlSurface) -> crate::rotation::Rotation {
    ctx.toplevels
        .iter()
        .flatten()
        .find(|tl| tl.surface.wl_surface() == surface)
        .map(|tl| tl.rotation)
        .unwrap_or_default()
}

/// Physical px.
fn drawn_size(
    elements: &[WaylandSurfaceRenderElement<GlesRenderer>],
    app_scale: f64,
) -> Option<Size<i32, Physical>> {
    let root = elements.first()?;
    Some(root.geometry(Scale::from(app_scale)).size)
}

/// The stored rotation only says which way; the committed buffer decides
/// whether, by fitting the turned output. A background window can be
/// reconfigured back to portrait by any layer change, and turning it then
/// breaks the card.
fn card_rotation(
    stored: crate::rotation::Rotation,
    buffer: Option<Size<i32, Physical>>,
    output: Size<i32, Physical>,
) -> crate::rotation::Rotation {
    let Some(buffer) = buffer else {
        return crate::rotation::Rotation::None;
    };
    // By fit, not by shape: a column of a turned view can be taller than wide.
    let turned = buffer.w <= output.h && buffer.h <= output.w;
    if stored.swaps_axes() && turned {
        stored
    } else {
        crate::rotation::Rotation::None
    }
}

/// Independent of the view's rotation.
fn card_transform(
    ctx: &DrawCtx<'_>,
    stored: crate::rotation::Rotation,
    elements: &[WaylandSurfaceRenderElement<GlesRenderer>],
    size: Size<i32, Physical>,
) -> Transform {
    ctx.transform + card_rotation(stored, drawn_size(elements, ctx.app_scale), size).transform()
}

/// Pass 2: the scaled app card over Home. Consumes `plan.app_elements`.
fn pass_app_card(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &mut DrawCtx<'_>,
    plan: &mut ScenePlan,
) -> Result<(), SwapBuffersError> {
    if plan.is_fullscreen || plan.app_elements.is_empty() {
        return Ok(());
    }
    let Some(t) = plan.window_transform else {
        return Ok(());
    };
    // The card follows the window's orientation, not necessarily the view's.
    let card_t = card_transform(
        ctx,
        ctx.app_surface
            .map(|s| surface_rotation(ctx, s))
            .unwrap_or_default(),
        &plan.app_elements,
        size,
    );
    let upright = card_t == ctx.base();
    let card = Card::placed(
        ctx.view(size),
        t.center_x,
        t.center_y,
        t.scale,
        t.corner_radius,
        ctx.base(),
        card_t,
    );
    // Skipped for a card turned against the view: its rect isn't in view
    // space.
    if let (Some(surface), true) = (ctx.app_surface, upright) {
        let scale = ctx.app_scale * t.scale as f64;
        let origin = (card.x, card.y);
        let key = card_frost_key(size, ctx, plan).filter(|k| ctx.fx.backdrop_cached(*k));
        if let Some(key) = key {
            let rects = crate::background_effect::blur_rects(surface, origin, scale);
            let sigma = BLUR_SIGMA_LOGICAL * ctx.app_scale as f32;
            frost_cached(renderer, framebuffer, size, ctx, (key, sigma), Some(&rects));
        } else if ctx.scene.backdrop_blur < 1.0 {
            // Over the full deck frost a second blur shows nothing.
            blur_behind(renderer, framebuffer, size, ctx, surface, origin, scale);
        }
    }
    let mut bounds = card.drawn_bounds(&plan.app_elements, ctx.app_scale);
    // Docked layers sit in view space, so only an upright card carries them.
    let host = ctx.app_surface.filter(|_| upright);
    let mut elements = host
        .map(|host| card_layer_elements(renderer, ctx, host, 1.0))
        .unwrap_or_default();
    if !elements.is_empty() {
        bounds = union(bounds, card.drawn_bounds(&elements, ctx.app_scale));
    }
    let closing = host
        .and_then(|host| card_closing(renderer, ctx, host, card))
        .map(|(e, b)| {
            bounds = union(bounds, b);
            e
        });
    if upright {
        let (x, y, w, h) = bounds;
        ctx.pill_anchor = Some(sc_layout::Rect { x, y, w, h });
    }
    elements.append(&mut plan.app_elements);
    let mut frame = renderer
        .render(framebuffer, size, card_t)
        .map_err(SwapBuffersError::from)?;
    let content = CardContent {
        elements,
        closing,
        bounds,
    };
    draw_card_in_frame(&mut frame, size, ctx, content, card, card_t);
    let _sync = frame.finish().map_err(SwapBuffersError::from)?;
    Ok(())
}

/// Frost Home before the deck. Ramps with `scene.backdrop_blur`; popping to
/// full reads as a cut. Skipped while the app still fills the screen: Home
/// isn't drawn, so it would frost the app itself.
fn pass_backdrop_blur(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &mut DrawCtx<'_>,
    plan: &ScenePlan,
) {
    let strength = ctx.scene.backdrop_blur.clamp(0.0, 1.0);
    let key = backdrop_key(size, ctx, plan);
    if strength <= 0.0 || plan.app_fills_screen {
        ctx.fx.drop_backdrop(true);
        return;
    }
    let sigma = BACKDROP_BLUR_SIGMA_LOGICAL * ctx.app_scale as f32;
    if let Some(key) = key {
        frost_cached(renderer, framebuffer, size, ctx, (key, sigma), None);
        return;
    }
    ctx.fx.drop_backdrop(true);
    let full = [whole_view(ctx.view(size))];
    frost_live(renderer, framebuffer, size, ctx, &full, sigma * strength);
}

fn whole_view(v: Size<i32, Physical>) -> BlurRect {
    BlurRect {
        x: 0.0,
        y: 0.0,
        w: v.w as f32,
        h: v.h as f32,
        add: true,
    }
}

/// `Some` while the deck, or a settled translucent app (search), sits on a
/// frosted, static Home: the frames the cached backdrop can serve.
fn backdrop_key(
    size: Size<i32, Physical>,
    ctx: &DrawCtx<'_>,
    plan: &ScenePlan,
) -> Option<BackdropKey> {
    let scene = ctx.scene;
    let deck = scene.backdrop_blur >= 1.0 && !plan.app_fills_screen;
    // A fade ramps the blur, which the cache can't.
    let app = plan.app_blurred && scene.backdrop_blur <= 0.0 && plan.app_alpha >= 1.0;
    ((deck || app) && home_static(ctx)).then(|| frost_key(size, ctx, deck))
}

/// `Some` while a translucent app's card moves over a static Home (search
/// sliding up): its frost can come from the cache too. Home is still drawn.
fn card_frost_key(
    size: Size<i32, Physical>,
    ctx: &DrawCtx<'_>,
    plan: &ScenePlan,
) -> Option<BackdropKey> {
    let card = !plan.is_fullscreen && plan.window_transform.is_some() && !plan.app_blur.is_empty();
    (card && home_static(ctx)).then(|| frost_key(size, ctx, false))
}

fn home_static(ctx: &DrawCtx<'_>) -> bool {
    let scene = ctx.scene;
    scene.home_lift == 0.0
        && scene.home_shift == 0.0
        && scene.home_recede.is_none()
        && ctx.pressed_app.is_none()
        && ctx.launch_pulses.is_empty()
        && ctx.arrange.is_none()
}

fn frost_key(size: Size<i32, Physical>, ctx: &DrawCtx<'_>, deck: bool) -> BackdropKey {
    BackdropKey {
        page: ctx.scene.home_page,
        catalog_gen: ctx.catalog_gen,
        running: ctx.running_apps.len(),
        size: (size.w, size.h),
        view: ctx.rotation,
        library: ctx.library.is_some(),
        deck,
    }
}

/// Frost the sharp Home for the app card before anything else lands on it.
/// Not while the deck's frost stands in for Home.
fn pass_prime_card_frost(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &mut DrawCtx<'_>,
    plan: &ScenePlan,
) {
    if plan.app_blur.is_empty() {
        ctx.fx.drop_backdrop(false);
        return;
    }
    let Some(key) = card_frost_key(size, ctx, plan) else {
        return;
    };
    if backdrop_key(size, ctx, plan).is_some_and(|k| ctx.fx.backdrop_cached(k)) {
        return;
    }
    let sigma = BLUR_SIGMA_LOGICAL * ctx.app_scale as f32;
    ctx.fx
        .prime_backdrop(renderer, framebuffer, size, key, sigma);
}

/// A deck card with its elements collected and placement solved.
struct DeckCard {
    content: CardContent,
    placement: Card,
    card_t: Transform,
    decor: crate::skia_gl::CardDecor,
    toplevel: crate::ui_state::ToplevelId,
    app_id: String,
    alpha: f32,
}

/// Back-to-front. Every submit costs ~1ms of driver CPU on the phone, so the
/// cards share one frame per transform and the decor one Skia pass; the
/// per-card shadow/scrim/card interleave is reproduced by clipping.
fn pass_switcher_cards(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &mut DrawCtx<'_>,
) -> Result<(), SwapBuffersError> {
    let view = ctx.view(size);
    let mut deck: Vec<DeckCard> = Vec::with_capacity(ctx.scene.cards.len());
    for card in &ctx.scene.cards {
        let Some(Some(tl)) = ctx.toplevels.get(card.toplevel) else {
            continue;
        };
        // Whether a card is turned depends on its buffer, so collect first.
        let app_elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(
                renderer,
                tl.surface.wl_surface(),
                (0, 0),
                ctx.app_scale,
                card.alpha,
                Kind::Unspecified,
            );
        if app_elements.is_empty() {
            continue;
        }
        let card_t = card_transform(ctx, tl.rotation, &app_elements, size);
        let upright = card_t == ctx.base();
        // Docked layers sit in view space, so only an upright card carries them.
        let mut elements = if upright {
            card_layer_elements(renderer, ctx, tl.surface.wl_surface(), card.alpha)
        } else {
            Vec::new()
        };
        let n_layers = elements.len();
        elements.extend(app_elements);
        let placement = Card::placed(
            view,
            card.center_x,
            card.center_y,
            card.scale,
            card.corner_radius,
            ctx.base(),
            card_t,
        );
        // Use the real drawn bounds: a backgrounded app keeps its old size. A card
        // turned against the view fills its slot, and its placement is in its own
        // space, so the decor uses the view-space slot but the mask, drawn with
        // `card_t`, needs the card-space bounds.
        let mut closing = None;
        let mut mask = placement.drawn_bounds(&elements[n_layers..], ctx.app_scale);
        if n_layers > 0 {
            mask = union(
                mask,
                placement.drawn_bounds(&elements[..n_layers], ctx.app_scale),
            );
        }
        if upright {
            if let Some((e, cb)) = card_closing(renderer, ctx, tl.surface.wl_surface(), placement) {
                mask = union(mask, cb);
                closing = Some(e);
            }
        }
        let (x, y, w, h) = if upright {
            mask
        } else {
            let slot = Card::centered(
                view,
                card.center_x,
                card.center_y,
                card.scale,
                card.corner_radius,
            );
            (slot.x as f32, slot.y as f32, slot.size.0, slot.size.1)
        };
        // The overview's cards are too small to carry it, and beside an app
        // the pill is the app's.
        if upright && card.scale > 0.5 && ctx.scene.window.is_none() {
            // Ascending z: the front card's rect is what's left for the pill.
            ctx.pill_anchor = Some(sc_layout::Rect { x, y, w, h });
        }
        deck.push(DeckCard {
            content: CardContent {
                elements,
                closing,
                bounds: mask,
            },
            placement,
            card_t,
            decor: crate::skia_gl::CardDecor {
                x,
                y,
                w,
                h,
                radius: placement.corner_radius,
                alpha: card.alpha,
                dim: card.dim,
                chrome: ctx.card_chrome.icon_alpha,
                dpi: ctx.app_scale as f32,
                mirror: ctx.deck_mirror,
                shown: w,
            },
            toplevel: card.toplevel,
            app_id: tl.app_id.clone(),
            alpha: card.alpha,
        });
    }
    for i in 0..deck.len() {
        let d = deck[i].decor;
        // Ascending z: what follows in the same row is in front.
        let front = deck[i + 1..]
            .iter()
            .map(|c| c.decor)
            .filter(|f| (f.y - d.y).abs() < 1.0)
            .map(|f| (f.x, f.w));
        deck[i].decor.shown = crate::switcher::shown_width((d.x, d.w), front, d.mirror);
    }

    // A turned card breaks the batch: the frame transform is per frame.
    let mut i = 0;
    while i < deck.len() {
        let t = deck[i].card_t;
        let mut frame = renderer
            .render(framebuffer, size, t)
            .map_err(SwapBuffersError::from)?;
        while i < deck.len() && deck[i].card_t == t {
            let content = std::mem::replace(
                &mut deck[i].content,
                CardContent {
                    elements: Vec::new(),
                    closing: None,
                    bounds: (0.0, 0.0, 0.0, 0.0),
                },
            );
            let placement = deck[i].placement;
            // The decor rect is the view's; a turned card's frame isn't.
            let decor = if t == ctx.base() {
                deck[i].decor
            } else {
                crate::skia_gl::CardDecor {
                    x: placement.x as f32,
                    y: placement.y as f32,
                    w: placement.size.0,
                    h: placement.size.1,
                    ..deck[i].decor
                }
            };
            let left = Card::view_left(view, ctx.base(), t);
            ctx.fx.card_shadow(&mut frame, &decor, left);
            draw_card_in_frame(&mut frame, size, ctx, content, placement, t);
            ctx.fx.card_dim(&mut frame, &decor);
            i += 1;
        }
        let _sync = frame.finish().map_err(SwapBuffersError::from)?;
    }

    let items: Vec<crate::skia_gl::CardDecorItem<'_>> = deck
        .iter()
        .map(|c| crate::skia_gl::CardDecorItem {
            decor: c.decor,
            app_id: &c.app_id,
            title: ctx
                .card_chrome
                .title
                .as_ref()
                .filter(|(tid, _)| *tid == c.toplevel)
                .map(|(_, title)| (title.as_str(), c.alpha * ctx.card_chrome.title_alpha)),
        })
        .collect();
    let (vw, vh) = (view.w as f32, view.h as f32);
    let deck = crate::skia_gl::DeckChrome {
        ghost: ctx.scene.ghost.map(|g| {
            let (w, h) = (vw * g.scale, vh * g.scale);
            let rect = sc_layout::Rect {
                x: g.center_x - w / 2.0,
                y: g.center_y - h / 2.0,
                w,
                h,
            };
            (rect, g.corner_radius, g.alpha * ctx.card_chrome.icon_alpha)
        }),
        // Fades in with the rest of the chrome when the deck arrives.
        dots: ctx.scene.dots.map(|d| crate::scene::Dots {
            alpha: d.alpha * ctx.card_chrome.icon_alpha,
            ..d
        }),
        mirror: ctx.deck_mirror,
    };
    ctx.skia.draw_cards_decor(
        view.w,
        view.h,
        &items,
        deck,
        ctx.icon_cache,
        ctx.skia_flip_y,
    );
    Ok(())
}

/// Frost everything drawn so far (the app behind), then the dialog itself.
fn pass_dialog(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &mut DrawCtx<'_>,
) -> Result<(), SwapBuffersError> {
    let Some((surface, origin, scale, alpha)) = ctx.dialog else {
        return Ok(());
    };
    let full = [whole_view(ctx.view(size))];
    let sigma = BACKDROP_BLUR_SIGMA_LOGICAL * ctx.app_scale as f32 * alpha;
    frost_live(renderer, framebuffer, size, ctx, &full, sigma);
    draw_layer(
        renderer,
        framebuffer,
        size,
        ctx,
        surface,
        origin,
        (scale, alpha),
    )
}

/// Each panel's shadow, then its window masked to the rounded panel; the
/// tabs of the stashed ones after.
fn pass_pips(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &mut DrawCtx<'_>,
) -> Result<(), SwapBuffersError> {
    let damage = Rectangle::from_size(ctx.view(size));
    for pip in ctx.pips {
        let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(
                renderer,
                &pip.surface,
                pip.origin,
                pip.scale,
                pip.alpha,
                Kind::Unspecified,
            );
        if elements.is_empty() {
            continue;
        }
        let r = pip.rect;
        let bounds = (r.x.round(), r.y.round(), r.w.round(), r.h.round());
        let mut frame = renderer
            .render(framebuffer, size, ctx.base())
            .map_err(SwapBuffersError::from)?;
        let dpi = ctx.app_scale as f32;
        ctx.fx
            .panel_shadow(&mut frame, bounds, pip.radius, dpi, pip.alpha);
        let uniforms = vec![
            Uniform::new("corner_radius", pip.radius),
            Uniform::new("card_rect", fb_rect(bounds, ctx.base(), size)),
            Uniform::new("aa", 0.5f32),
        ];
        frame.override_default_tex_program(ctx.rounded_tex_shader.clone(), uniforms);
        if let Err(e) = draw_render_elements(&mut frame, pip.scale, &elements, &[damage]) {
            warn!(?e, "failed to draw picture-in-picture panel");
        }
        frame.clear_tex_program_override();
        let _sync = frame.finish().map_err(SwapBuffersError::from)?;
    }
    if !ctx.pip_tabs.is_empty() {
        let view = ctx.view(size);
        ctx.skia
            .draw_pip_tabs(view.w, view.h, ctx.pip_tabs, ctx.skia_flip_y);
    }
    Ok(())
}

/// Back-to-front: app popups (in the view), top/overlay layers, then their
/// popups. Layers and their popups are hidden while turned;
/// `touch::surface_under` skips them too.
fn pass_overlays(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &mut DrawCtx<'_>,
) -> Result<(), SwapBuffersError> {
    let (app_popups, layers_above, layer_popups) =
        (ctx.app_popups, ctx.layers_above, ctx.layer_popups);
    for (surface, origin) in app_popups {
        draw_overlay(renderer, framebuffer, size, ctx, surface, *origin)?;
    }
    for (surface, origin) in layers_above {
        if ctx.card_layers_drawn && ctx.card_layers.0.contains(surface) {
            continue;
        }
        draw_overlay(renderer, framebuffer, size, ctx, surface, *origin)?;
    }
    // The hidden OSK is gone from the render lists; draw its held buffer
    // unless a card took it.
    if let (Some((buffer, rect, _)), false) = (ctx.closing, ctx.card_layers_drawn) {
        draw_closing(renderer, framebuffer, size, ctx, buffer, rect)?;
    }
    for (surface, origin) in layer_popups {
        draw_overlay(renderer, framebuffer, size, ctx, surface, *origin)?;
    }
    Ok(())
}

fn draw_overlay(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &mut DrawCtx<'_>,
    surface: &WlSurface,
    origin: (i32, i32),
) -> Result<(), SwapBuffersError> {
    let scale = ctx.app_scale;
    blur_behind(renderer, framebuffer, size, ctx, surface, origin, scale);
    // Layer clients render at `dpi`, so their buffers land 1:1 like apps.
    draw_layer(
        renderer,
        framebuffer,
        size,
        ctx,
        surface,
        origin,
        (ctx.app_scale, 1.0),
    )
}

/// A full upload every frame (the buffer may belong to a destroyed surface,
/// ruling out smithay's cache); ~0.5ms for the ~0.18s slide. Non-dmabuf
/// buffers fail the import and just vanish.
fn draw_closing(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &DrawCtx<'_>,
    buffer: &smithay::backend::renderer::utils::Buffer,
    rect: sc_layout::Rect,
) -> Result<(), SwapBuffersError> {
    let Some(element) = closing_element(renderer, buffer, rect) else {
        return Ok(());
    };
    let elements = [element];
    let mut frame = renderer
        .render(framebuffer, size, ctx.base())
        .map_err(SwapBuffersError::from)?;
    let damage = [Rectangle::from_size(ctx.view(size))];
    if let Err(e) = draw_render_elements::<GlesRenderer, f64, TextureRenderElement<GlesTexture>>(
        &mut frame, 1.0, &elements, &damage,
    ) {
        warn!(?e, "failed to draw closing layer surface");
    }
    let _sync = frame.finish().map_err(SwapBuffersError::from)?;
    Ok(())
}

/// The rail's strip, over any column scrolled under it and under the
/// overlays: its ground, a bar docked there drawn again, the workspace dots.
fn pass_rail(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &mut DrawCtx<'_>,
    plan: &ScenePlan,
) -> Result<(), SwapBuffersError> {
    let Some(rail) = ctx.rail else {
        return Ok(());
    };
    let width = rail.width;
    let view = ctx.view(size);
    let strip: Rectangle<i32, Physical> =
        Rectangle::new((0, 0).into(), (width.ceil() as i32, view.h).into());
    let mut frame = renderer
        .render(framebuffer, size, ctx.base())
        .map_err(SwapBuffersError::from)?;
    let [_, r, g, b] = ctx
        .skia
        .theme
        .background
        .to_be_bytes()
        .map(|c| c as f32 / 255.0);
    frame
        .clear(Color32F::new(r, g, b, 1.0), &[strip])
        .map_err(SwapBuffersError::from)?;
    let scale = Scale::from(ctx.app_scale);
    for elements in &plan.below_elements {
        // Only what is docked in the strip: a wallpaper client stays under the ground.
        if elements
            .iter()
            .any(|e| e.geometry(scale).size.w > strip.size.w + 1)
        {
            continue;
        }
        if let Err(e) = draw_render_elements(&mut frame, ctx.app_scale, elements, &[strip]) {
            warn!(?e, "failed to draw the rail's layer surface");
        }
    }
    let _sync = frame.finish().map_err(SwapBuffersError::from)?;
    ctx.skia
        .draw_rail_overlay(view.w, view.h, rail, ctx.skia_flip_y);
    Ok(())
}

/// The blur behind the minimap's glass; [`pass_chrome`] draws the panel over
/// it. Ramps out with the panel.
fn pass_minimap_frost(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &mut DrawCtx<'_>,
) {
    let Some((map, alpha)) = ctx.minimap else {
        return;
    };
    let (view, scale) = (ctx.view(size), ctx.skia.scale());
    let Some(layout) = map.layout(view.w as f32, view.h as f32, scale) else {
        return;
    };
    let r = layout.frost(scale);
    let rect = BlurRect {
        x: r.x,
        y: r.y,
        w: r.w,
        h: r.h,
        add: true,
    };
    let sigma = crate::minimap::BLUR_SIGMA * scale * alpha;
    frost_live(renderer, framebuffer, size, ctx, &[rect], sigma);
}

fn pass_chrome(size: Size<i32, Physical>, ctx: &mut DrawCtx<'_>) {
    let size = ctx.view(size);
    // Always on top: it's the only way out of a fullscreen app.
    ctx.skia.draw_bar_overlay(
        size.w,
        size.h,
        ctx.bar_alpha,
        ctx.skia_flip_y,
        ctx.pill_anchor,
    );
    if let Some(view) = ctx.omnibar {
        ctx.skia
            .draw_omnibar_overlay(size.w, size.h, view, ctx.skia_flip_y);
    }

    // Beside the rail's sound and displays icons where there is a rail.
    match (ctx.osd, ctx.rail) {
        (Some(osd), Some(rail)) => {
            ctx.skia
                .draw_rail_level(size.w, size.h, rail, &osd, ctx.skia_flip_y)
        }
        (Some(osd), None) => ctx
            .skia
            .draw_osd_overlay(size.w, size.h, &osd, ctx.skia_flip_y),
        (None, _) => {}
    }
    if let Some((map, alpha)) = ctx.minimap {
        ctx.skia
            .draw_minimap_overlay(size.w, size.h, map, *alpha, ctx.skia_flip_y);
    }

    if let Some(overlay) = ctx.region_select {
        ctx.skia
            .draw_region_select(size.w, size.h, &overlay, ctx.skia_flip_y);
    }

    if let Some(flash) = ctx.screenshot_flash {
        ctx.skia
            .draw_screenshot_flash(size.w, size.h, flash, ctx.skia_flip_y);
    }

    if !ctx.touches.is_empty() {
        ctx.skia
            .draw_touches_overlay(size.w, size.h, ctx.touches, ctx.skia_flip_y);
    }

    if let Some((x, y)) = ctx.cursor {
        // Picking a screenshot region wants a cross, not an arrow.
        let shape = if ctx.region_select.is_some() {
            crate::skia_gl::CursorShape::Cross
        } else {
            crate::skia_gl::CursorShape::Arrow
        };
        ctx.skia.draw_cursor(
            size.w,
            size.h,
            x,
            y,
            ctx.app_scale as f32,
            ctx.skia_flip_y,
            shape,
        );
    }
}

/// Every drawn surface gets a callback, including switcher cards, or
/// backgrounded clients stop presenting and their cards go blank. The same
/// surfaces have their presentation feedback taken.
fn send_frame_callbacks(ctx: &mut DrawCtx<'_>) {
    let mut drawn: Vec<&WlSurface> = Vec::new();
    if let Some(wl_surface) = ctx.app_surface {
        drawn.push(wl_surface);
    }
    if let Some((surface, _, _, _)) = ctx.dialog {
        drawn.push(surface);
    }
    drawn.extend(ctx.pips.iter().map(|pip| &pip.surface));
    for card in &ctx.scene.cards {
        if let Some(Some(tl)) = ctx.toplevels.get(card.toplevel) {
            drawn.push(tl.surface.wl_surface());
        }
    }
    drawn.extend(
        ctx.layers_below
            .iter()
            .chain(ctx.layers_above)
            .chain(ctx.app_popups)
            .chain(ctx.layer_popups)
            .map(|(surface, _)| surface),
    );

    for surface in drawn {
        send_frames_surface_tree(surface, ctx.frame_time);
        crate::presentation::take_feedback(surface, &mut ctx.sinks.presented);
        // Its content is in this frame, so the fifo barrier is honoured.
        crate::pacing::signal_fifo(surface, &mut ctx.sinks.unblocked);
        crate::pacing::signal_commit_timers(surface, ctx.frame_target, &mut ctx.sinks.unblocked);
    }
}

/// Returns the KMS damage hint; presenting is the caller's job. Passes run
/// strictly back-to-front; the blur passes sample what's already drawn.
pub fn draw_scene(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &mut DrawCtx<'_>,
) -> Result<Vec<Rectangle<i32, Physical>>, SwapBuffersError> {
    if ctx.wallpaper.load(renderer, size) {
        ctx.fx.drop_backdrop(true);
        ctx.fx.drop_backdrop(false);
    }
    // Before planning, so no client content can reach the framebuffer.
    if ctx.lock_view != crate::session_lock::LockView::Unlocked {
        return draw_locked(renderer, framebuffer, size, ctx);
    }

    ctx.skia.sync_catalog_gen(ctx.catalog_gen);
    ctx.skia.set_view(ctx.rotation);
    ctx.fx.prepare(renderer);

    let mut plan = plan_scene(renderer, ctx);
    // Before drawing: reads the pre-draw commit counter.
    let damage_hint = flip_damage(size, ctx, &plan);
    let skia_draws = ctx.skia.draw_count();

    pass_background(renderer, &mut *framebuffer, size, ctx, &plan)?;
    pass_home(size, ctx, &plan);
    pass_folder(size, ctx, &plan);
    pass_icon_menu(size, ctx, &plan);
    pass_prime_card_frost(renderer, &mut *framebuffer, size, ctx, &plan);
    // Before any card pass, or a dragged card gets blurred too.
    pass_backdrop_blur(renderer, &mut *framebuffer, size, ctx, &plan);
    pass_blurred_app(renderer, &mut *framebuffer, size, ctx, &plan)?;
    pass_app_card(renderer, &mut *framebuffer, size, ctx, &mut plan)?;
    pass_switcher_cards(renderer, &mut *framebuffer, size, ctx)?;
    pass_dialog(renderer, &mut *framebuffer, size, ctx)?;
    // Under the rail, as the columns a band belongs to are.
    if let Some(rex) = ctx.rex {
        let v = ctx.view(size);
        ctx.skia.draw_rex_overlay(v.w, v.h, rex, ctx.skia_flip_y);
    }
    pass_rail(renderer, &mut *framebuffer, size, ctx, &plan)?;
    pass_pips(renderer, &mut *framebuffer, size, ctx)?;
    pass_overlays(renderer, &mut *framebuffer, size, ctx)?;
    pass_minimap_frost(renderer, &mut *framebuffer, size, ctx);
    pass_chrome(size, ctx);
    let v = ctx.view(size);
    ctx.skia.draw_screen_dim(v.w, v.h, ctx.dim, ctx.skia_flip_y);

    send_frame_callbacks(ctx);
    ctx.skia.end_frame();
    // Skia overlays lie outside the app damage.
    if ctx.skia.draw_count() != skia_draws {
        return Ok(vec![Rectangle::from_size(size)]);
    }
    Ok(damage_hint)
}

/// The lock surface over the wallpaper, or black without one. Only the OSD,
/// touch marks and cursor are kept; none shows session content. Always full damage.
fn draw_locked(
    renderer: &mut GlesRenderer,
    framebuffer: &mut <GlesRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
    ctx: &mut DrawCtx<'_>,
) -> Result<Vec<Rectangle<i32, Physical>>, SwapBuffersError> {
    let damage = Rectangle::from_size(size);
    ctx.skia.set_view(crate::rotation::Rotation::None);

    // Configured at the output's logical size, so drawn from the origin.
    let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = ctx
        .lock_surface
        .map(|surface| {
            render_elements_from_surface_tree(
                renderer,
                surface,
                (0, 0),
                ctx.app_scale,
                1.0,
                Kind::Unspecified,
            )
        })
        .unwrap_or_default();

    let mut frame = renderer
        .render(framebuffer, size, ctx.transform)
        .map_err(SwapBuffersError::from)?;
    // Black without a surface: an idle-looking backdrop would hide a dead
    // lock client. Under one, what Home has, for a locker that leaves it
    // showing (`sc-bar`).
    let [_, r, g, b] = match ctx.lock_surface {
        Some(_) => ctx.skia.theme.background.to_be_bytes(),
        None => [0; 4],
    }
    .map(|c| c as f32 / 255.0);
    frame
        .clear(Color32F::new(r, g, b, 1.0), &[damage])
        .map_err(SwapBuffersError::from)?;
    if let Some(tex) = ctx
        .wallpaper
        .texture()
        .filter(|_| ctx.lock_surface.is_some())
    {
        let src = crate::wallpaper::cover_src(tex.size(), size);
        frame
            .render_texture_from_to(
                tex,
                src,
                damage,
                &[damage],
                &[],
                Transform::Normal,
                1.0,
                None,
                &[],
            )
            .map_err(SwapBuffersError::from)?;
    }
    if let Err(e) = draw_render_elements(&mut frame, ctx.app_scale, &elements, &[damage]) {
        warn!(?e, "failed to draw lock surface");
    }
    let _sync = frame.finish().map_err(SwapBuffersError::from)?;

    // The lock surface covers the rail.
    if let Some(osd) = ctx.osd {
        ctx.skia
            .draw_osd_overlay(size.w, size.h, &osd, ctx.skia_flip_y);
    }
    if let Some((map, alpha)) = ctx.minimap {
        ctx.skia
            .draw_minimap_overlay(size.w, size.h, map, *alpha, ctx.skia_flip_y);
    }
    if !ctx.touches.is_empty() {
        ctx.skia
            .draw_touches_overlay(size.w, size.h, ctx.touches, ctx.skia_flip_y);
    }
    if let Some((x, y)) = ctx.cursor {
        ctx.skia.draw_cursor(
            size.w,
            size.h,
            x,
            y,
            ctx.app_scale as f32,
            ctx.skia_flip_y,
            crate::skia_gl::CursorShape::Arrow,
        );
    }

    ctx.skia.end_frame();
    if let Some(surface) = ctx.lock_surface {
        send_frames_surface_tree(surface, ctx.frame_time);
    }
    Ok(vec![damage])
}

pub fn send_frames_surface_tree(surface: &WlSurface, time: u32) {
    with_surface_tree_downward(
        surface,
        (),
        |_, _, &()| TraversalAction::DoChildren(()),
        |_surf, states, &()| {
            for callback in states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .frame_callbacks
                .drain(..)
            {
                callback.done(time);
            }
        },
        |_, _, &()| true,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rotation::Rotation;

    fn output() -> Size<i32, Physical> {
        Size::from((1224, 2700))
    }

    fn on_framebuffer(card: &Card, transform: Transform) -> Rectangle<i32, Physical> {
        let rect: Rectangle<i32, Physical> = Rectangle::new(
            card.origin(),
            (card.size.0 as i32, card.size.1 as i32).into(),
        );
        let element_space = transform.invert().transform_size(output());
        transform.transform_rect_in(rect, &element_space)
    }

    /// winit renders `Flipped180`, DRM `Normal`; a mapping right for one draws
    /// mirrored on the other.
    const OUT_TRANSFORMS: [Transform; 2] = [Transform::Normal, Transform::Flipped180];

    #[test]
    fn a_turned_card_lands_on_the_same_pixels_as_its_upright_slot() {
        // Off-centre: a centred card passes even with inverted handedness.
        let (cx, cy, scale) = (500.0_f32, 900.0_f32, 0.62_f32);
        for out in OUT_TRANSFORMS {
            let slot = Card::centered(output(), cx, cy, scale, 40.0);
            let want = on_framebuffer(&slot, out);
            for rotation in [Rotation::LeftUp, Rotation::RightUp] {
                let card_t = out + rotation.transform();
                let turned = Card::placed(output(), cx, cy, scale, 40.0, out, card_t);
                let got = on_framebuffer(&turned, card_t);
                assert!(
                    (got.loc.x - want.loc.x).abs() <= 1 && (got.loc.y - want.loc.y).abs() <= 1,
                    "{out:?} + {rotation:?}: landed {:?}, slot {:?}",
                    got.loc,
                    want.loc
                );
                assert!(
                    (got.size.w - want.size.w).abs() <= 1 && (got.size.h - want.size.h).abs() <= 1,
                    "{out:?} + {rotation:?}: size {:?} vs {:?}",
                    got.size,
                    want.size
                );
            }
        }
    }

    #[test]
    fn the_shadow_of_a_turned_card_still_falls_to_the_views_left() {
        let (cx, cy, scale) = (500.0_f32, 900.0_f32, 0.62_f32);
        for out in OUT_TRANSFORMS {
            assert_eq!(Card::view_left(output(), out, out), (-1.0, 0.0));
            let mut slot = Card::centered(output(), cx, cy, scale, 40.0);
            slot.x -= 10;
            let want = on_framebuffer(&slot, out);
            for rotation in [Rotation::LeftUp, Rotation::RightUp] {
                let card_t = out + rotation.transform();
                let mut turned = Card::placed(output(), cx, cy, scale, 40.0, out, card_t);
                let (lx, ly) = Card::view_left(output(), out, card_t);
                turned.x += (lx * 10.0) as i32;
                turned.y += (ly * 10.0) as i32;
                let got = on_framebuffer(&turned, card_t);
                assert!(
                    (got.loc.x - want.loc.x).abs() <= 1 && (got.loc.y - want.loc.y).abs() <= 1,
                    "{out:?} + {rotation:?}: shadow at {:?}, wanted {:?}",
                    got.loc,
                    want.loc
                );
            }
        }
    }

    #[test]
    fn a_turned_card_is_the_slot_swapped_into_app_space() {
        let (cx, cy, scale) = (500.0_f32, 900.0_f32, 0.62_f32);
        let slot = Card::centered(output(), cx, cy, scale, 40.0);
        for out in OUT_TRANSFORMS {
            for rotation in [Rotation::LeftUp, Rotation::RightUp] {
                let turned = Card::placed(
                    output(),
                    cx,
                    cy,
                    scale,
                    40.0,
                    out,
                    out + rotation.transform(),
                );
                assert!(
                    (turned.size.0 - slot.size.1).abs() <= 1.0
                        && (turned.size.1 - slot.size.0).abs() <= 1.0,
                    "{out:?} + {rotation:?}: turned {:?} vs slot {:?}",
                    turned.size,
                    slot.size
                );
            }
        }
    }

    #[test]
    fn the_inverse_table_really_inverts_every_transform() {
        // Guards `Card::inverse_transform` against `Transform::invert()`.
        let area = output();
        let rect: Rectangle<i32, Physical> = Rectangle::new((37, 91).into(), (240, 410).into());
        for t in [
            Transform::Normal,
            Transform::_90,
            Transform::_180,
            Transform::_270,
            Transform::Flipped,
            Transform::Flipped90,
            Transform::Flipped180,
            Transform::Flipped270,
        ] {
            let mapped = t.transform_rect_in(rect, &area);
            let back =
                Card::inverse_transform(t).transform_rect_in(mapped, &t.transform_size(area));
            assert_eq!(back, rect, "{t:?} did not round-trip");
        }
    }

    #[test]
    fn a_card_turns_only_while_its_buffer_is_actually_landscape() {
        let portrait = output();
        let landscape: Size<i32, Physical> = Size::from((2700, 1224));
        assert_eq!(
            card_rotation(Rotation::LeftUp, Some(landscape), portrait),
            Rotation::LeftUp
        );
        // A half-width column of the landscape view: taller than wide.
        let column: Size<i32, Physical> = Size::from((1200, 1224));
        assert_eq!(
            card_rotation(Rotation::LeftUp, Some(column), portrait),
            Rotation::LeftUp
        );
        // Reconfigured back to portrait while the stored value says LeftUp.
        assert_eq!(
            card_rotation(Rotation::LeftUp, Some(portrait), portrait),
            Rotation::None
        );
        assert_eq!(
            card_rotation(Rotation::None, Some(landscape), portrait),
            Rotation::None
        );
        assert_eq!(
            card_rotation(Rotation::LeftUp, None, portrait),
            Rotation::None
        );
    }

    #[test]
    fn an_upright_card_is_untouched_by_the_rotated_constructor() {
        let plain = Card::centered(output(), 700.0, 900.0, 0.5, 24.0);
        let same = Card::placed(
            output(),
            700.0,
            900.0,
            0.5,
            24.0,
            Transform::Normal,
            Transform::Normal,
        );
        assert_eq!((plain.x, plain.y), (same.x, same.y));
        assert_eq!(plain.size, same.size);
    }

    #[test]
    fn an_upright_card_in_a_turned_view_lands_on_its_view_slot() {
        let (cx, cy, scale) = (900.0_f32, 500.0_f32, 0.62_f32);
        for out in OUT_TRANSFORMS {
            for rotation in [Rotation::LeftUp, Rotation::RightUp] {
                let base = out + rotation.transform();
                let view = rotation.app_size((output().w, output().h)).into();
                let slot = Card::centered(view, cx, cy, scale, 40.0);
                let want = on_framebuffer(&slot, base);
                let card = Card::placed(view, cx, cy, scale, 40.0, base, out);
                let got = on_framebuffer(&card, out);
                assert!(
                    (got.loc.x - want.loc.x).abs() <= 1
                        && (got.loc.y - want.loc.y).abs() <= 1
                        && (got.size.w - want.size.w).abs() <= 1
                        && (got.size.h - want.size.h).abs() <= 1,
                    "{out:?} + {rotation:?}: landed {got:?}, slot {want:?}",
                );
            }
        }
    }
}
