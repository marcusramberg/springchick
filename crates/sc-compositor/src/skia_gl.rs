//! Skia (Ganesh GL) drawing into smithay's GLES context. The Skia `Surface`
//! is cached on (fboid, width, height) and recreated only on change.

use crate::render::HomeView;
use crate::rotation::Rotation;
use sc_catalog::AppEntry;
use sc_icons::IconPixels;
use sc_layout::{self, IconSlot, Layout};
use sc_shell_model::ShellModel;

use sc_config::style::{pip, radius, wash};
use sc_config::Theme;
use skia_safe::gpu::gl::{Format, FramebufferInfo, Interface};
use skia_safe::gpu::{
    backend_render_targets, direct_contexts, surfaces, DirectContext, SurfaceOrigin,
};
use skia_safe::{
    images, BlurStyle, ClipOp, Color, ColorType, Font, FontMgr, FontStyle, Image, ImageInfo,
    MaskFilter, Matrix, Paint, RRect, Rect, Surface, TextBlob, TileMode,
};

use std::collections::HashMap;
use std::ffi::c_void;
use std::os::raw::c_int;

use tracing::{debug, warn};

const GL_FRAMEBUFFER_BINDING: u32 = 0x8CA6;
type GlGetIntegerv = unsafe extern "system" fn(pname: u32, params: *mut c_int);
type GlFinish = unsafe extern "system" fn();
type GlFlush = unsafe extern "system" fn();

/// Label and menu text, logical px.
const TEXT_SIZE: f32 = 12.0;

pub struct SkiaGl {
    pub theme: Theme,
    /// `dpi`: sizes here are logical px times this.
    scale: f32,
    context: Option<DirectContext>,
    gl_get_integerv: Option<GlGetIntegerv>,
    gl_finish: Option<GlFinish>,
    gl_flush: Option<GlFlush>,
    setup_failed: bool,
    cached_surface: Option<CachedSurface>,
    icon_images: HashMap<String, Image>,
    icon_gen: u64,
    font: Option<Font>,
    /// SemiBold, for "Done".
    bold: Option<Font>,
    /// IBM Plex Mono at 13 logical px, for the omnibar.
    mono: Option<Font>,
    draws: u64,
    /// Every draw takes view-space sizes; set per frame by [`Self::set_view`].
    view: Rotation,
}

/// A switcher card's rect in physical px (top-left origin, y down), plus its
/// drop shadow and depth scrim.
#[derive(Clone, Copy, Debug)]
pub struct CardDecor {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub radius: f32,
    /// Both cues fade with it.
    pub alpha: f32,
    pub dim: f32,
    /// Chrome (badge, title) fade, multiplied by `alpha`. The shadow and scrim
    /// don't ride it.
    pub chrome: f32,
    pub dpi: f32,
    /// Badge on the right, close button on the left.
    pub mirror: bool,
    /// [`crate::switcher::shown_width`].
    pub shown: f32,
}

/// One switcher card for [`SkiaGl::draw_cards_decor`].
pub struct CardDecorItem<'a> {
    pub decor: CardDecor,
    pub app_id: &'a str,
    /// `(text, alpha)`, already multiplied by the card alpha. The titled card
    /// is the one in front, so it also gets the close button.
    pub title: Option<(&'a str, f32)>,
}

/// What the switcher draws besides its cards.
#[derive(Clone, Copy, Default)]
pub struct DeckChrome {
    /// The empty workspace's outline: `(rect, corner radius, alpha)`.
    pub ghost: Option<(sc_layout::Rect, f32, f32)>,
    pub dots: Option<crate::scene::Dots>,
    pub mirror: bool,
}

const CARD_ICON_SHADOW_OFFSET_FRAC: f32 = 0.06;
const CARD_ICON_SHADOW_SIGMA_FRAC: f32 = 0.13;
const CARD_ICON_SHADOW_ALPHA: f32 = 0.45;

/// Fractions of the badge side.
const CARD_TITLE_GAP_FRAC: f32 = 0.28;
const CARD_TITLE_SIZE_FRAC: f32 = 0.34;
const CARD_TITLE_FADE_FRAC: f32 = 0.25;

impl CardDecor {
    fn rrect(&self) -> RRect {
        RRect::new_rect_xy(
            Rect::from_xywh(self.x, self.y, self.w, self.h),
            self.radius,
            self.radius,
        )
    }
}

/// Clipped to outside the card: apps are often translucent, and an unclipped
/// shadow shows through them as a dark wash.
/// Launching icon: eased in over the ramp, then breathes at the rate (rad/s),
/// shrinking and darkening by these fractions at the trough.
const LAUNCH_RAMP_SECS: f32 = 0.25;
const LAUNCH_BREATH_RATE: f32 = 3.6;
const LAUNCH_SHRINK: f32 = 0.08;
const LAUNCH_DIM: f32 = 0.45;

/// Home grows this much and darkens this far behind a fully open window.
const HOME_RECEDE_ZOOM: f32 = 0.15;
const HOME_RECEDE_DIM: f32 = 0.6;

pub(crate) fn argb(alpha: u8, rgb: u32) -> Color {
    Color::from_argb(alpha, (rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

/// `rgb` at one of the [`wash`] steps.
fn washed(rgb: u32, alpha: f32) -> Color {
    argb((alpha * 255.0).round() as u8, rgb)
}

/// `t` of the way to white, for the paler rim and glow around `highlight`.
fn lighten(rgb: u32, t: f32) -> u32 {
    let [_, r, g, b] = rgb.to_be_bytes();
    let up = |c: u8| (c as f32 + (255.0 - c as f32) * t).round() as u32;
    up(r) << 16 | up(g) << 8 | up(b)
}

#[derive(Clone, Copy)]
struct IconAssets<'a> {
    icon_images: &'a HashMap<String, Image>,
    font: &'a Option<Font>,
    app_catalog: &'a HashMap<String, AppEntry>,
    theme: Theme,
    scale: f32,
}

#[derive(Clone, Copy)]
struct IconCues {
    pressed: bool,
    launching: Option<f32>,
    running: bool,
}

/// Floats above the card's top-left, after the scrim so it stays legible.
fn draw_card_icon_image(canvas: &skia_safe::Canvas, card: &CardDecor, image: &Image, alpha: f32) {
    let dst = card_icon_rect(card);
    let side = dst.width();
    let mut shadow = Paint::default();
    shadow.set_anti_alias(true);
    shadow.set_color(Color::from_argb(
        (CARD_ICON_SHADOW_ALPHA * alpha * 255.0)
            .round()
            .clamp(0.0, 255.0) as u8,
        0,
        0,
        0,
    ));
    shadow.set_mask_filter(MaskFilter::blur(
        BlurStyle::Normal,
        (side * CARD_ICON_SHADOW_SIGMA_FRAC).max(1.0),
        false,
    ));
    let lift = side * CARD_ICON_SHADOW_OFFSET_FRAC;
    canvas.draw_rrect(
        RRect::new_rect_xy(dst.with_offset((lift, lift)), side * 0.22, side * 0.22),
        &shadow,
    );
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_alpha_f(alpha);
    canvas.draw_image_rect(image, None, dst, &paint);
}

/// Not ellipsized: an overrunning title fades out at the card's right edge.
fn draw_card_title_text(
    canvas: &skia_safe::Canvas,
    card: &CardDecor,
    title: &str,
    alpha: f32,
    base_font: &Font,
    foreground: u32,
) {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.0 || title.is_empty() {
        return;
    }
    // Between the badge and the close button, whichever way round they are.
    let (icon, close) = card_chrome_rects(card);
    let gap = icon.width() * CARD_TITLE_GAP_FRAC;
    let (x0, right) = if card.mirror {
        (close.right() + gap, icon.left() - gap)
    } else {
        (icon.right() + gap, close.left() - gap)
    };
    let avail = right - x0;
    if avail <= 0.0 {
        return;
    }
    let Some(font) = base_font.with_size(icon.width() * CARD_TITLE_SIZE_FRAC) else {
        return;
    };
    let Some(blob) = TextBlob::new(title, &font) else {
        return;
    };
    let text_w = font.measure_str(title, None).0;
    let left = x0;
    // Mirrored, a title that fits ends at the badge.
    let x0 = if card.mirror && text_w <= avail {
        right - text_w
    } else {
        x0
    };
    // Metrics are negative above the baseline.
    let (_, metrics) = font.metrics();
    let baseline = icon.center_y() - (metrics.ascent + metrics.descent) / 2.0;

    // A DstIn fade needs its own layer or it eats the card.
    let bounds = Rect::new(left, icon.top(), right, icon.bottom());
    canvas.save_layer_alpha_f(bounds, 1.0);
    canvas.clip_rect(bounds, None, true);

    let mut shadow = Paint::default();
    shadow.set_anti_alias(true);
    shadow.set_color(Color::from_argb(
        (CARD_ICON_SHADOW_ALPHA * alpha * 255.0)
            .round()
            .clamp(0.0, 255.0) as u8,
        0,
        0,
        0,
    ));
    shadow.set_mask_filter(MaskFilter::blur(
        BlurStyle::Normal,
        (font.size() * 0.12).max(1.0),
        false,
    ));
    canvas.draw_text_blob(&blob, (x0, baseline + font.size() * 0.06), &shadow);

    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(argb(255, foreground));
    paint.set_alpha_f(alpha);
    canvas.draw_text_blob(&blob, (x0, baseline), &paint);

    if text_w > avail {
        let fade = (avail * CARD_TITLE_FADE_FRAC).min(icon.width());
        let mut mask = Paint::default();
        mask.set_blend_mode(skia_safe::BlendMode::DstIn);
        let stops = [
            skia_safe::Color4f::new(1.0, 1.0, 1.0, 1.0),
            skia_safe::Color4f::new(1.0, 1.0, 1.0, 0.0),
        ];
        let colors = skia_safe::gradient::Colors::new_evenly_spaced(&stops, TileMode::Clamp, None);
        mask.set_shader(skia_safe::gradient::shaders::linear_gradient(
            ((right - fade, 0.0), (right, 0.0)),
            &skia_safe::gradient::Gradient::new(
                colors,
                skia_safe::gradient::Interpolation::default(),
            ),
            None,
        ));
        canvas.draw_rect(
            Rect::new(right - fade, bounds.top(), right, bounds.bottom()),
            &mask,
        );
    }
    canvas.restore();
}

/// The badge and the close button's touch target ([`switcher::chrome_rects`]).
fn card_chrome_rects(card: &CardDecor) -> (Rect, Rect) {
    let (icon, close) =
        crate::switcher::chrome_rects(card.x, card.y, card.w, card.shown, card.dpi, card.mirror);
    let skia = |r: sc_layout::Rect| Rect::from_xywh(r.x, r.y, r.w, r.h);
    (skia(icon), skia(close))
}

fn card_icon_rect(card: &CardDecor) -> Rect {
    card_chrome_rects(card).0
}

/// The disc is this much of its touch target, which is badge-sized.
const CARD_CLOSE_DISC_FRAC: f32 = 48.0 / 73.0;

/// A glass disc with a cross, the shape of Notification Centre's clear button.
fn draw_card_close(canvas: &skia_safe::Canvas, card: &CardDecor, alpha: f32, foreground: u32) {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.0 {
        return;
    }
    let hit = card_chrome_rects(card).1;
    let (cx, cy) = (hit.center_x(), hit.center_y());
    let r = hit.width() * CARD_CLOSE_DISC_FRAC / 2.0;
    let mut disc = Paint::default();
    disc.set_anti_alias(true);
    disc.set_color(washed(foreground, wash::FILL * alpha));
    canvas.draw_circle((cx, cy), r, &disc);
    let mut stroke = Paint::default();
    stroke.set_anti_alias(true);
    stroke.set_style(skia_safe::PaintStyle::Stroke);
    stroke.set_stroke_cap(skia_safe::PaintCap::Round);
    stroke.set_stroke_width((r * 0.1).max(1.0));
    stroke.set_color(argb(255, foreground));
    stroke.set_alpha_f(alpha);
    let arm = r * 0.3;
    canvas.draw_line((cx - arm, cy - arm), (cx + arm, cy + arm), &stroke);
    canvas.draw_line((cx - arm, cy + arm), (cx + arm, cy - arm), &stroke);
}

/// An outlined card with a plus: the empty workspace.
fn draw_ghost(
    canvas: &skia_safe::Canvas,
    rect: sc_layout::Rect,
    radius: f32,
    alpha: f32,
    foreground: u32,
    scale: f32,
) {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.0 || rect.w <= 0.0 {
        return;
    }
    let mut outline = Paint::default();
    outline.set_anti_alias(true);
    outline.set_style(skia_safe::PaintStyle::Stroke);
    outline.set_stroke_width(1.5 * scale);
    outline.set_color(washed(foreground, wash::HAIRLINE * alpha));
    canvas.draw_rrect(
        RRect::new_rect_xy(
            Rect::from_xywh(rect.x, rect.y, rect.w, rect.h),
            radius,
            radius,
        ),
        &outline,
    );
    let (cx, cy) = (rect.center_x(), rect.center_y());
    let r = rect.w * 0.115;
    let mut disc = Paint::default();
    disc.set_anti_alias(true);
    disc.set_color(washed(foreground, wash::PRESSED * alpha));
    canvas.draw_circle((cx, cy), r, &disc);
    let mut plus = Paint::default();
    plus.set_anti_alias(true);
    plus.set_style(skia_safe::PaintStyle::Stroke);
    plus.set_stroke_cap(skia_safe::PaintCap::Round);
    plus.set_stroke_width((r * 0.13).max(1.0));
    plus.set_color(argb(255, foreground));
    plus.set_alpha_f(alpha);
    let arm = r * 0.45;
    canvas.draw_line((cx - arm, cy), (cx + arm, cy), &plus);
    canvas.draw_line((cx, cy - arm), (cx, cy + arm), &plus);
}

struct CachedSurface {
    surface: Surface,
    fboid: u32,
    width: i32,
    height: i32,
}

impl SkiaGl {
    pub fn new(theme: Theme, scale: f32) -> Self {
        Self {
            theme,
            scale,
            context: None,
            gl_get_integerv: None,
            gl_finish: None,
            gl_flush: None,
            setup_failed: false,
            cached_surface: None,
            icon_images: HashMap::new(),
            icon_gen: 0,
            font: None,
            bold: None,
            mono: None,
            draws: 0,
            view: Rotation::None,
        }
    }

    pub fn set_view(&mut self, view: Rotation) {
        self.view = view;
    }

    fn ensure_context(&mut self) -> bool {
        if self.context.is_some() {
            return true;
        }
        if self.setup_failed {
            return false;
        }

        let loader = |symbol: &str| -> *const c_void {
            unsafe { smithay::backend::egl::get_proc_address(symbol) }
        };

        let interface = Interface::new_native().or_else(|| {
            debug!("Interface::new_native() None; using EGL proc loader");
            Interface::new_load_with(loader)
        });
        let Some(interface) = interface else {
            warn!("failed to build Skia GL Interface");
            self.setup_failed = true;
            return false;
        };

        let Some(context) = direct_contexts::make_gl(interface, None) else {
            warn!("make_gl returned None");
            self.setup_failed = true;
            return false;
        };

        let getter_ptr = loader("glGetIntegerv");
        if getter_ptr.is_null() {
            warn!("could not load glGetIntegerv");
            self.setup_failed = true;
            return false;
        }
        let gl_get_integerv: GlGetIntegerv = unsafe { std::mem::transmute(getter_ptr) };

        let finish_ptr = loader("glFinish");
        if !finish_ptr.is_null() {
            self.gl_finish =
                Some(unsafe { std::mem::transmute::<*const c_void, GlFinish>(finish_ptr) });
        }

        let flush_ptr = loader("glFlush");
        if !flush_ptr.is_null() {
            self.gl_flush =
                Some(unsafe { std::mem::transmute::<*const c_void, GlFlush>(flush_ptr) });
        }

        self.context = Some(context);
        self.gl_get_integerv = Some(gl_get_integerv);
        debug!("Skia Ganesh-GL context initialized");
        true
    }

    /// Blocks until all GL commands complete. The DRM fallback when no fence
    /// can be exported.
    pub fn finish_gpu(&self) {
        if let Some(finish) = self.gl_finish {
            unsafe { finish() };
        }
    }

    /// A fence only becomes signalable once the commands before it are flushed.
    pub fn flush_gpu(&self) {
        if let Some(flush) = self.gl_flush {
            unsafe { flush() };
        }
    }

    /// One GPU submit per frame; the draws only `flush` so smithay's passes
    /// share the driver batch instead of each forcing a kernel submit.
    pub fn end_frame(&mut self) {
        if let Some(ctx) = self.context.as_mut() {
            ctx.submit(skia_safe::gpu::SubmitInfo::default());
        }
    }

    /// Hands a draw's ops to GL without submitting; `end_frame` submits.
    fn flush_draws(&mut self) {
        if let Some(ctx) = self.context.as_mut() {
            if ctx.flush(None).is_err() {
                debug!("Skia flush failed");
            }
        }
    }

    fn current_fbo(&self) -> u32 {
        let Some(get) = self.gl_get_integerv else {
            return 0;
        };
        let mut fbo: c_int = 0;
        unsafe { get(GL_FRAMEBUFFER_BINDING, &mut fbo as *mut c_int) };
        fbo.max(0) as u32
    }

    fn ensure_font(&mut self) {
        if self.font.is_none() {
            let mgr = FontMgr::default();
            let typeface = mgr
                .new_from_bytes(sc_fonts::INTER, None)
                .or_else(|| mgr.match_family_style("sans-serif", FontStyle::normal()))
                .unwrap_or_else(|| mgr.legacy_make_typeface(None, FontStyle::normal()).unwrap());
            let mut font = Font::from_typeface(typeface, TEXT_SIZE * self.scale);
            font.set_subpixel(true);
            self.bold = mgr
                .new_from_bytes(sc_fonts::INTER_SEMIBOLD, None)
                .map(|face| {
                    let mut bold = font.clone();
                    bold.set_typeface(face);
                    bold
                });
            self.font = Some(font);
        }
    }

    /// Manual surface acquisition, not `with_overlay_canvas`: the rows need
    /// `&self.font` while the canvas borrows `&mut self.cached_surface`.
    pub fn draw_icon_menu(
        &mut self,
        width: i32,
        height: i32,
        menu: &crate::render::MenuView,
        flip_y: bool,
    ) {
        self.ensure_font();
        if !self.ensure_surface(width, height) {
            return;
        }
        let view = self.view;
        let surface = &mut self.cached_surface.as_mut().unwrap().surface;
        let canvas = surface.canvas();

        canvas.save();
        orient(canvas, view, width, height, flip_y);
        let p = menu.progress.clamp(0.0, 1.0);
        let scale = 0.85 + 0.15 * p;
        canvas.translate((menu.anchor.0, menu.anchor.1));
        canvas.scale((scale, scale));
        canvas.translate((-menu.anchor.0, -menu.anchor.1));
        draw_menu_panel(canvas, menu, &self.font, p, self.theme, self.scale);
        canvas.restore();

        self.flush_draws();
    }

    /// Manual surface acquisition, as in `draw_icon_menu`.
    pub fn draw_folder_panel(
        &mut self,
        width: i32,
        height: i32,
        folder: &crate::render::FolderView,
        icon_cache: &HashMap<String, IconPixels>,
        app_catalog: &HashMap<String, AppEntry>,
        flip_y: bool,
    ) {
        self.ensure_font();
        self.upload_missing_icons(icon_cache);
        if !self.ensure_surface(width, height) {
            return;
        }
        let view = self.view;
        let surface = &mut self.cached_surface.as_mut().unwrap().surface;
        let canvas = surface.canvas();

        // One restore unwinds the flip, zoom, alpha layer and clip.
        let base = canvas.save();
        orient(canvas, view, width, height, flip_y);

        let open = folder.progress.clamp(0.0, 1.0);
        let mut dim = Paint::default();
        dim.set_color(Color::from_argb((140.0 * open) as u8, 0, 0, 0));
        canvas.draw_rect(Rect::new(0.0, 0.0, width as f32, height as f32), &dim);

        let scale = 0.4 + 0.6 * open;
        canvas.translate((folder.anchor.0, folder.anchor.1));
        canvas.scale((scale, scale));
        canvas.translate((-folder.anchor.0, -folder.anchor.1));
        canvas.save_layer_alpha_f(None, open);

        let p = folder.layout.panel;
        let card = Rect::new(p.x, p.y, p.x + p.w, p.y + p.h);
        let radius = p.w * 0.06;
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(argb(235, self.theme.surface));
        canvas.draw_rrect(RRect::new_rect_xy(card, radius, radius), &paint);

        if let Some(f) = &self.font {
            let mut text = Paint::default();
            text.set_color(argb(255, self.theme.foreground));
            if let Some(blob) = TextBlob::new(&folder.title, f) {
                let tw = f.measure_str(&folder.title, None).0;
                let t = folder.layout.title_rect;
                canvas.draw_text_blob(&blob, (t.x + (t.w - tw) / 2.0, t.y + t.h * 0.7), &text);
            }
        }

        // Same rect the hit-test uses, so tappable == drawn.
        let title = folder.layout.title_rect;
        canvas.clip_rect(
            Rect::new(
                p.x,
                title.y + title.h,
                p.x + p.w,
                title.y + title.h + folder.layout.view_h,
            ),
            None,
            Some(true),
        );
        let assets = IconAssets {
            icon_images: &self.icon_images,
            font: &self.font,
            app_catalog,
            theme: self.theme,
            scale: self.scale,
        };
        for (i, slot) in folder.layout.apps.iter().enumerate() {
            draw_icon_slot(
                canvas,
                slot,
                assets,
                IconCues {
                    pressed: folder.pressed == Some(i),
                    launching: None,
                    running: false,
                },
            );
        }
        canvas.restore_to_count(base);

        self.flush_draws();
    }

    /// Icons are keyed by app id; a rescan must drop them or re-themed apps keep
    /// old pixels. Call once per frame before drawing icons.
    pub fn sync_catalog_gen(&mut self, gen: u64) {
        if self.icon_gen != gen {
            self.icon_gen = gen;
            self.icon_images.clear();
        }
    }

    fn upload_missing_icons(&mut self, icon_cache: &HashMap<String, IconPixels>) {
        if self.icon_images.len() >= icon_cache.len() {
            return;
        }
        for (app_id, pixels) in icon_cache {
            if !self.icon_images.contains_key(app_id) {
                self.get_or_upload_icon(app_id, pixels);
            }
        }
    }

    fn get_or_upload_icon(&mut self, app_id: &str, pixels: &IconPixels) -> Option<Image> {
        if let Some(img) = self.icon_images.get(app_id) {
            return Some(img.clone());
        }

        let info = ImageInfo::new(
            (pixels.width as i32, pixels.height as i32),
            ColorType::RGBA8888,
            skia_safe::AlphaType::Unpremul,
            None,
        );
        let row_bytes = pixels.width as usize * 4;
        let image =
            images::raster_from_data(&info, skia_safe::Data::new_copy(&pixels.data), row_bytes)?;
        self.icon_images.insert(app_id.to_string(), image.clone());
        Some(image)
    }

    /// Grid icons are drawn from `grid_positions`, so paging and reflow are icon
    /// motion.
    pub fn draw_home(&mut self, width: i32, height: i32, flip_y: bool, view: &HomeView<'_>) {
        let &HomeView {
            page,
            model,
            icon_cache,
            app_catalog,
            pressed_app,
            launch_pulses,
            running_apps,
            arrange,
            grid_positions,
            dock_positions,
            library,
            lift,
            shift,
            recede,
            arrival,
        } = view;
        self.ensure_font();
        self.upload_missing_icons(icon_cache);

        // Manual acquisition: the body needs `&self.icon_images` and `&self.font`.
        if !self.ensure_surface(width, height) {
            return;
        }

        let view = self.view;
        let surface = &mut self.cached_surface.as_mut().unwrap().surface;
        let canvas = surface.canvas();

        // Save/restore so the cached surface's matrix doesn't accumulate.
        let saved = canvas.save();
        orient(canvas, view, width, height, flip_y);
        if let Some((z, alpha)) = arrival {
            let centre = (width as f32 / 2.0, height as f32 / 2.0);
            canvas.translate(centre);
            canvas.scale((z, z));
            canvas.translate((-centre.0, -centre.1));
            canvas.save_layer_alpha_f(None, alpha);
        }
        // The lift's sign follows the flip.
        if lift != 0.0 || shift != 0.0 {
            canvas.translate((shift, if flip_y { lift } else { -lift }));
        }
        if let Some(r) = recede {
            let z = 1.0 + r.amount * HOME_RECEDE_ZOOM;
            canvas.translate(r.pivot);
            canvas.scale((z, z));
            canvas.translate((-r.pivot.0, -r.pivot.1));
        }

        // Deterministic model order (see `visible_grid_slots`); reused for the
        // arrange badges so they track the sliding icons.
        let anim_slots = visible_grid_slots(model, grid_positions, width as f32, height as f32);
        let assets = IconAssets {
            icon_images: &self.icon_images,
            font: &self.font,
            app_catalog,
            theme: self.theme,
            scale: self.scale,
        };
        let cues = |slot: &IconSlot| IconCues {
            pressed: pressed_app == Some(slot.app_id.as_str()),
            launching: launch_pulse(launch_pulses, &slot.app_id),
            running: running_apps.contains(&slot.app_id),
        };
        for slot in &anim_slots {
            draw_icon_slot(canvas, slot, assets, cues(slot));
        }

        if let Some(lib) = library {
            canvas.save();
            canvas.translate((lib.x_offset, 0.0));
            draw_library_search(canvas, lib.search, assets);
            for (tile, preview) in lib.tiles.iter().zip(lib.previews.iter()) {
                draw_folder_tile(canvas, tile, preview, assets);
            }
            canvas.restore();
        }

        let mut current_layout = sc_layout::compute(width as f32, height as f32, page, model);

        draw_dock_frame(canvas, &current_layout, self.theme.foreground);
        let dock_slots = visible_dock_slots(&current_layout, dock_positions);
        for slot in &dock_slots {
            draw_icon_slot(canvas, slot, assets, cues(slot));
        }

        draw_dots(
            canvas,
            &current_layout,
            page,
            self.theme.foreground,
            self.scale,
        );

        // No bar here: the chrome overlay draws the pill.

        if let Some(view) = arrange {
            for slot in anim_slots.iter().chain(dock_slots.iter()) {
                draw_remove_badge(canvas, slot, self.theme);
            }
            current_layout.avoid_cutouts(&view.cutouts);
            let done = self.bold.as_ref().or(self.font.as_ref());
            draw_arrange_buttons(canvas, &current_layout, done, self.theme.foreground);

            if view.over_dock {
                draw_dock_highlight(canvas, &current_layout, self.theme.foreground);
            }

            if let (Some(app_id), Some(pos)) = (view.drag_app, view.drag_pos) {
                draw_drag_ghost(canvas, app_id, pos, &current_layout, &self.icon_images);
            }
        }

        // Zoomed past the edges above, so the screen rect covers everything.
        if let Some(r) = recede.filter(|r| r.amount > 0.0) {
            let mut paint = Paint::default();
            paint.set_color(Color::from_argb(
                (r.amount * HOME_RECEDE_DIM * 255.0)
                    .round()
                    .clamp(0.0, 255.0) as u8,
                0,
                0,
                0,
            ));
            canvas.draw_rect(
                skia_safe::Rect::from_xywh(0.0, 0.0, width as f32, height as f32),
                &paint,
            );
        }

        canvas.restore_to_count(saved);

        self.flush_draws();
    }

    /// Takes the view size; the render target is the panel's. On false,
    /// `cached_surface` must not be touched.
    /// Every draw goes through `ensure_surface`, so a change across a frame
    /// means an overlay was painted.
    pub fn draw_count(&self) -> u64 {
        self.draws
    }

    fn ensure_surface(&mut self, width: i32, height: i32) -> bool {
        self.draws += 1;
        let (width, height) = self.view.app_size((width, height));
        if width <= 0 || height <= 0 {
            return false;
        }
        if !self.ensure_context() {
            return false;
        }

        let fboid = self.current_fbo();
        let context = match self.context.as_mut() {
            Some(c) => c,
            None => return false,
        };
        context.reset(None);

        let needs_recreate = match &self.cached_surface {
            Some(c) => c.fboid != fboid || c.width != width || c.height != height,
            None => true,
        };
        if needs_recreate {
            let fb_info = FramebufferInfo {
                fboid,
                format: Format::RGBA8.into(),
                ..Default::default()
            };
            let render_target = backend_render_targets::make_gl((width, height), None, 8, fb_info);
            let Some(surface) = surfaces::wrap_backend_render_target(
                context,
                &render_target,
                SurfaceOrigin::BottomLeft,
                ColorType::RGBA8888,
                None,
                None,
            ) else {
                warn!("wrap_backend_render_target returned None");
                return false;
            };
            self.cached_surface = Some(CachedSurface {
                surface,
                fboid,
                width,
                height,
            });
        }
        true
    }

    fn with_overlay_canvas<F: FnOnce(&skia_safe::Canvas)>(
        &mut self,
        width: i32,
        height: i32,
        flip_y: bool,
        f: F,
    ) {
        if !self.ensure_surface(width, height) {
            return;
        }

        let view = self.view;
        let surface = &mut self.cached_surface.as_mut().unwrap().surface;
        let canvas = surface.canvas();

        canvas.save();
        orient(canvas, view, width, height, flip_y);
        f(canvas);
        canvas.restore();

        self.flush_draws();
    }

    /// `card` is the drawn rect the pill rides; `None` puts it in the bar band.
    pub fn draw_bar_overlay(
        &mut self,
        width: i32,
        height: i32,
        alpha: f32,
        flip_y: bool,
        card: Option<sc_layout::Rect>,
    ) {
        if alpha <= 0.0 {
            return;
        }
        let pill = match card {
            Some(c) => sc_layout::pill_under(c, width as f32, height as f32),
            None => sc_layout::pill_rect(width as f32, height as f32),
        };
        let foreground = self.theme.foreground;
        self.with_overlay_canvas(width, height, flip_y, |canvas| {
            draw_pill(canvas, pill, alpha, foreground)
        });
    }

    /// Right edge, top third, next to the physical rockers. For outputs
    /// without a rail, and over the lock screen.
    pub fn draw_osd_overlay(
        &mut self,
        width: i32,
        height: i32,
        osd: &crate::osd::View,
        flip_y: bool,
    ) {
        if osd.alpha <= 0.0 {
            return;
        }
        let theme = self.theme;
        let osd = *osd;
        self.with_overlay_canvas(width, height, flip_y, |canvas| {
            draw_volume_osd(
                canvas,
                width as f32,
                height as f32,
                osd.level,
                osd.muted,
                osd.alpha,
                theme,
            );
        });
    }

    /// The level meter in the rail's free middle, its foot above the rail's
    /// icons, its top kept under the workspace dots.
    pub fn draw_rail_level(
        &mut self,
        width: i32,
        height: i32,
        rail: &crate::columns::Rail,
        osd: &crate::osd::View,
        flip_y: bool,
    ) {
        use sc_config::style::rail::{
            dot_y, DOT, LEVEL_FOOT, LEVEL_H, LEVEL_LABEL, LEVEL_LABEL_GAP, LEVEL_W, LINE,
        };
        if osd.alpha <= 0.0 {
            return;
        }
        let Some(font) = self.mono_font() else {
            return;
        };
        let (theme, s) = (self.theme, self.scale);
        let font = font.with_size(11.0 * s).unwrap_or(font);
        let osd = *osd;
        let label = osd.label();
        let dots_end = dot_y(rail.occupied.len().max(1) - 1) + DOT / 2.0;
        self.with_overlay_canvas(width, height, flip_y, |canvas| {
            let foot = height as f32 - LEVEL_FOOT * s;
            let ceiling = (dots_end + LINE / 2.0 + LEVEL_LABEL + LEVEL_LABEL_GAP) * s;
            let track_h = (LEVEL_H * s).min(foot - ceiling);
            if track_h < LINE * s {
                return;
            }
            let x = (rail.width - LEVEL_W * s) / 2.0;
            let top = foot - track_h;
            let radius = 2.0 * s;
            let over = osd.kind == crate::osd::Level::Volume && !osd.muted && osd.level > 1.0;
            let a = |opacity: f32| (opacity * osd.alpha * 255.0).round().clamp(0.0, 255.0) as u8;
            let paint = |colour| {
                let mut p = Paint::default();
                p.set_anti_alias(true);
                p.set_color(colour);
                p
            };
            let track = Rect::new(x, top, x + LEVEL_W * s, foot);
            canvas.draw_rrect(
                RRect::new_rect_xy(track, radius, radius),
                &paint(argb(a(wash::FILL), theme.foreground)),
            );
            let fill = if osd.muted {
                argb(a(wash::FILL), theme.foreground)
            } else if over {
                argb(a(1.0), theme.warning)
            } else {
                argb(a(wash::LIT), theme.foreground)
            };
            let fill_h = track_h * osd.level.clamp(0.0, 1.0);
            if fill_h > 0.5 {
                let r = Rect::new(x, foot - fill_h, x + LEVEL_W * s, foot);
                canvas.draw_rrect(RRect::new_rect_xy(r, radius, radius), &paint(fill));
            }
            let ink = if osd.muted {
                argb(a(1.0), theme.muted)
            } else if over {
                argb(a(1.0), theme.warning)
            } else {
                argb(a(1.0), theme.foreground)
            };
            let text_w = font.measure_str(&label, None).0;
            let baseline = top - (LEVEL_LABEL_GAP + 3.0) * s;
            canvas.draw_str(
                &label,
                ((rail.width - text_w) / 2.0, baseline),
                &font,
                &paint(ink),
            );
        });
    }

    /// IBM Plex Mono at the omnibar's size, loaded once.
    fn mono_font(&mut self) -> Option<Font> {
        if self.mono.is_none() {
            let mgr = FontMgr::default();
            let face = mgr
                .new_from_bytes(sc_fonts::PLEX_MONO, None)
                .or_else(|| mgr.match_family_style("monospace", FontStyle::normal()));
            self.mono = face.map(|face| {
                let mut font = Font::from_typeface(face, crate::omnibar_draw::TEXT * self.scale);
                font.set_subpixel(true);
                font
            });
        }
        self.mono.clone()
    }

    pub fn draw_omnibar_overlay(
        &mut self,
        width: i32,
        height: i32,
        view: &crate::omnibar::OmnibarView,
        flip_y: bool,
    ) {
        if view.shown <= 0.0 && view.banner.is_none() {
            return;
        }
        let Some(font) = self.mono_font() else {
            return;
        };
        let (theme, scale) = (self.theme, self.scale);
        self.with_overlay_canvas(width, height, flip_y, |canvas| {
            crate::omnibar_draw::draw(canvas, width as f32, view, &font, theme, scale);
        });
    }

    /// The rail down the left of a wide output: the clock, one dot per
    /// workspace under it, and the status at the foot. A Rex session on
    /// another machine is a square, hollow while its link is down.
    pub fn draw_rail_overlay(
        &mut self,
        width: i32,
        height: i32,
        rail: &crate::columns::Rail,
        flip_y: bool,
    ) {
        use sc_config::style::rail::{dot_y, DOT};
        let (theme, scale) = (self.theme, self.scale);
        let mut font = self.mono_font();
        self.with_overlay_canvas(width, height, flip_y, |canvas| {
            if let Some(font) = &mut font {
                canvas.save();
                canvas.scale((scale, scale));
                let size = (rail.width / scale, height as f32 / scale);
                let (clock, status) = (&rail.clock, &rail.status);
                let order = rail.order.as_deref();
                sc_status::rail::column(
                    canvas, size, clock, status, &theme, font, rail.secs, order,
                );
                canvas.restore();
            }
            let x = rail.width / 2.0;
            for i in 0..rail.occupied.len() {
                let mark = rail.mark(i);
                let (square, hollow) = mark.map_or((false, false), |m| (m.remote, m.cut));
                let breath = if mark.is_some_and(|m| m.breathes()) {
                    rail.breath
                } else {
                    1.0
                };
                let mut paint = Paint::default();
                paint.set_anti_alias(true);
                let alpha = (breath * 255.0).round().clamp(0.0, 255.0) as u8;
                paint.set_color(argb(alpha, rail.dot_colour(i, &theme)));
                // A stroke is centred on its outline: inset, it stays the
                // dot's size.
                let line = 1.5 * scale;
                if hollow {
                    paint.set_style(skia_safe::paint::Style::Stroke);
                    paint.set_stroke_width(line);
                }
                let half = DOT / 2.0 * scale - if hollow { line / 2.0 } else { 0.0 };
                let shape = |canvas: &skia_safe::Canvas, half: f32, paint: &Paint| {
                    let y = dot_y(i) * scale;
                    if square {
                        let r = Rect::new(x - half, y - half, x + half, y + half);
                        canvas.draw_rrect(RRect::new_rect_xy(r, scale, scale), paint);
                    } else {
                        canvas.draw_circle((x, y), half, paint);
                    }
                };
                shape(canvas, half, &paint);
                if rail.ringed(i) {
                    let mut ring = Paint::default();
                    ring.set_anti_alias(true);
                    ring.set_style(skia_safe::paint::Style::Stroke);
                    ring.set_stroke_width(scale);
                    ring.set_color(argb((wash::LIT * 255.0) as u8, theme.foreground));
                    shape(canvas, (DOT / 2.0 + 2.5) * scale, &ring);
                }
            }
        });
    }

    /// What Rex sessions draw over their workspace; see [`crate::rex_draw`].
    pub fn draw_rex_overlay(
        &mut self,
        width: i32,
        height: i32,
        view: &crate::rex::RexView,
        flip_y: bool,
    ) {
        let Some(font) = self.mono_font() else {
            return;
        };
        let (theme, scale) = (self.theme, self.scale);
        self.with_overlay_canvas(width, height, flip_y, |canvas| {
            crate::rex_draw::draw(canvas, view, &font, theme, scale);
        });
    }

    pub fn draw_minimap_overlay(
        &mut self,
        width: i32,
        height: i32,
        map: &crate::minimap::Minimap,
        alpha: f32,
        flip_y: bool,
    ) {
        if alpha <= 0.0 {
            return;
        }
        let (theme, scale) = (self.theme, self.scale);
        let Some(layout) = map.layout(width as f32, height as f32, scale) else {
            return;
        };
        self.with_overlay_canvas(width, height, flip_y, |canvas| {
            draw_minimap(canvas, &layout, alpha, theme, scale);
        });
    }

    /// What the overlays' logical px are scaled by.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// All cards' decor in one pass, back-to-front, after the cards were
    /// drawn. Each card's pieces are clipped out of every card in front, which
    /// is what the old draw order (shadow, card, scrim, badge per card) gave.
    /// The shadow and scrim are [`crate::gles_fx`]'s.
    pub fn draw_cards_decor(
        &mut self,
        width: i32,
        height: i32,
        cards: &[CardDecorItem<'_>],
        deck: DeckChrome,
        icon_cache: &HashMap<String, IconPixels>,
        flip_y: bool,
    ) {
        let chrome =
            |c: &CardDecorItem<'_>| c.decor.alpha * c.decor.chrome > 0.0 || c.title.is_some();
        let dots = deck.dots.filter(|d| d.alpha > 0.0);
        if !cards.iter().any(chrome) && deck.ghost.is_none() && dots.is_none() {
            return;
        }
        self.ensure_font();
        for c in cards {
            // The deck may be drawn in frames where Home wasn't.
            if let Some(pixels) = icon_cache.get(c.app_id) {
                self.get_or_upload_icon(c.app_id, pixels);
            }
        }
        if !self.ensure_surface(width, height) {
            return;
        }
        let view = self.view;
        let (foreground, scale) = (self.theme.foreground, self.scale);
        let surface = &mut self.cached_surface.as_mut().unwrap().surface;
        let canvas = surface.canvas();
        canvas.save();
        orient(canvas, view, width, height, flip_y);
        if let Some((rect, radius, alpha)) = deck.ghost {
            draw_ghost(canvas, rect, radius, alpha, foreground, scale);
        }
        if let Some(d) = dots {
            // Down the gutter the deck leaves free.
            let gutter = width as f32 * crate::switcher::DOTS_GUTTER_FRAC / 2.0;
            let x = if deck.mirror {
                gutter
            } else {
                width as f32 - gutter
            };
            let run = DotRun {
                center: (x, height as f32 * 0.51),
                count: d.count,
                current: d.current,
                vertical: true,
            };
            draw_dot_run(canvas, run, foreground, scale, d.alpha);
        }
        for (k, c) in cards.iter().enumerate() {
            let card = &c.decor;
            if card.w <= 0.0 || card.h <= 0.0 {
                continue;
            }
            canvas.save();
            for front in &cards[k + 1..] {
                canvas.clip_rrect(front.decor.rrect(), Some(ClipOp::Difference), Some(true));
            }
            let chrome = (card.alpha * card.chrome).clamp(0.0, 1.0);
            if chrome > 0.0 {
                if let Some(image) = self.icon_images.get(c.app_id) {
                    draw_card_icon_image(canvas, card, image, chrome);
                }
            }
            if let Some((title, alpha)) = c.title {
                draw_card_close(canvas, card, alpha, foreground);
                if let Some(font) = &self.font {
                    draw_card_title_text(canvas, card, title, alpha, font, foreground);
                }
            }
            canvas.restore();
        }
        canvas.restore();
        self.flush_draws();
    }

    /// The rotation dip, drawn over everything.
    pub fn draw_screen_dim(&mut self, width: i32, height: i32, alpha: f32, flip_y: bool) {
        if alpha <= 0.0 {
            return;
        }
        self.with_overlay_canvas(width, height, flip_y, |canvas| {
            let mut paint = Paint::default();
            paint.set_color(Color::from_argb(
                (alpha * 255.0).round().clamp(0.0, 255.0) as u8,
                0,
                0,
                0,
            ));
            canvas.draw_rect(
                skia_safe::Rect::from_xywh(0.0, 0.0, width as f32, height as f32),
                &paint,
            );
        });
    }

    /// The region-screenshot scrim: everything outside the marked rectangle
    /// dims; the rectangle itself stays live behind an accent border. With no
    /// rectangle yet the whole screen dims lightly.
    pub fn draw_region_select(
        &mut self,
        width: i32,
        height: i32,
        overlay: &crate::region_select::Overlay,
        flip_y: bool,
    ) {
        let (accent, scale) = (self.theme.accent, self.scale);
        let rect = overlay.rect;
        self.with_overlay_canvas(width, height, flip_y, |canvas| {
            draw_region_select(canvas, width as f32, height as f32, rect, accent, scale);
        });
    }

    /// Copier-style capture flash over the captured rect, gone by `t` = 1.
    pub fn draw_screenshot_flash(
        &mut self,
        width: i32,
        height: i32,
        flash: crate::screenshot::FlashView,
        flip_y: bool,
    ) {
        let (highlight, scale) = (self.theme.highlight, self.scale);
        self.with_overlay_canvas(width, height, flip_y, |canvas| {
            draw_screenshot_flash(canvas, width as f32, height as f32, flash, highlight, scale);
        });
    }

    pub fn draw_touches_overlay(
        &mut self,
        width: i32,
        height: i32,
        marks: &[crate::touch_viz::TouchMark],
        flip_y: bool,
    ) {
        if marks.is_empty() {
            return;
        }
        let (highlight, scale) = (self.theme.highlight, self.scale);
        self.with_overlay_canvas(width, height, flip_y, |canvas| {
            draw_touch_marks(canvas, marks, highlight, scale);
        });
    }

    /// The tabs stashed picture-in-picture panels leave at the view's edges.
    pub fn draw_pip_tabs(
        &mut self,
        width: i32,
        height: i32,
        tabs: &[crate::pip::PipTab],
        flip_y: bool,
    ) {
        let (theme, scale) = (self.theme, self.scale);
        self.with_overlay_canvas(width, height, flip_y, |canvas| {
            for tab in tabs {
                draw_pip_tab(canvas, tab, theme, scale);
            }
        });
    }

    /// `scale` is `dpi`.
    pub fn draw_cursor(
        &mut self,
        width: i32,
        height: i32,
        x: f32,
        y: f32,
        scale: f32,
        flip_y: bool,
        shape: CursorShape,
    ) {
        self.with_overlay_canvas(width, height, flip_y, |canvas| match shape {
            CursorShape::Arrow => draw_cursor_arrow(canvas, x, y, scale),
            CursorShape::Cross => draw_cursor_cross(canvas, x, y, scale),
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CursorShape {
    Arrow,
    /// Region screenshot: the pointer is a pick, not a pointer.
    Cross,
}

/// View space to panel: the inverse of [`Rotation::map_input`], then the DRM
/// y-flip.
fn orient(canvas: &skia_safe::Canvas, view: Rotation, width: i32, height: i32, flip_y: bool) {
    let (pw, ph) = view.app_size((width, height));
    if flip_y {
        canvas.translate((0.0, ph as f32));
        canvas.scale((1.0, -1.0));
    }
    let turn = match view {
        Rotation::None => return,
        Rotation::LeftUp => Matrix::new_all(0.0, 1.0, 0.0, -1.0, 0.0, ph as f32, 0.0, 0.0, 1.0),
        Rotation::RightUp => Matrix::new_all(0.0, -1.0, pw as f32, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0),
    };
    canvas.concat(&turn);
}

/// We draw our own arrow: `cursor_image` is a no-op, so client cursor
/// surfaces are never composited.
fn draw_cursor_arrow(canvas: &skia_safe::Canvas, x: f32, y: f32, scale: f32) {
    const POINTS: [(f32, f32); 7] = [
        (0.0, 0.0),
        (0.0, 16.0),
        (4.0, 12.4),
        (6.8, 19.0),
        (9.6, 17.8),
        (6.9, 11.4),
        (11.8, 11.4),
    ];
    let s = (scale * 8.0).clamp(12.0, 48.0) / 12.0;
    let pts: Vec<skia_safe::Point> = POINTS
        .iter()
        .map(|(px, py)| skia_safe::Point::new(x + px * s, y + py * s))
        .collect();
    let path = skia_safe::Path::polygon(&pts, true, None, None);

    // Black outline under white fill, visible on dark and light.
    let mut outline = Paint::default();
    outline.set_anti_alias(true);
    outline.set_stroke(true);
    outline.set_stroke_width(1.6 * s);
    outline.set_color(Color::from_argb(230, 0, 0, 0));
    canvas.draw_path(&path, &outline);

    let mut fill = Paint::default();
    fill.set_anti_alias(true);
    fill.set_color(Color::from_argb(255, 255, 255, 255));
    canvas.draw_path(&path, &fill);
}

/// A plus centred on the hotspot, outlined like the arrow.
fn draw_cursor_cross(canvas: &skia_safe::Canvas, x: f32, y: f32, scale: f32) {
    let s = (scale * 8.0).clamp(12.0, 48.0) / 12.0;
    let arm = 8.0 * s;
    let arms = [((x - arm, y), (x + arm, y)), ((x, y - arm), (x, y + arm))];

    let mut outline = Paint::default();
    outline.set_anti_alias(true);
    outline.set_stroke(true);
    outline.set_stroke_cap(skia_safe::PaintCap::Round);
    outline.set_stroke_width(3.2 * s);
    outline.set_color(Color::from_argb(230, 0, 0, 0));
    for (from, to) in arms {
        canvas.draw_line(from, to, &outline);
    }

    let mut line = Paint::default();
    line.set_anti_alias(true);
    line.set_stroke(true);
    line.set_stroke_cap(skia_safe::PaintCap::Round);
    line.set_stroke_width(1.6 * s);
    line.set_color(Color::from_argb(255, 255, 255, 255));
    for (from, to) in arms {
        canvas.draw_line(from, to, &line);
    }
}

/// A glass strip rounded on its inner side, with a chevron pointing back
/// into the view.
fn draw_pip_tab(canvas: &skia_safe::Canvas, tab: &crate::pip::PipTab, theme: Theme, scale: f32) {
    if tab.alpha <= 0.0 {
        return;
    }
    let r = tab.rect;
    let radius = radius::PANEL * scale;
    // Square against the edge: the rounding there is pushed off the view.
    let x = if tab.left { r.x - radius } else { r.x };
    let strip = RRect::new_rect_xy(Rect::from_xywh(x, r.y, r.w + radius, r.h), radius, radius);
    let mut fill = Paint::default();
    fill.set_anti_alias(true);
    fill.set_color(washed(theme.surface, tab.alpha));
    canvas.draw_rrect(strip, &fill);
    let mut line = Paint::default();
    line.set_anti_alias(true);
    line.set_stroke(true);
    line.set_stroke_width(scale.max(1.0));
    line.set_color(washed(theme.foreground, wash::HAIRLINE * tab.alpha));
    canvas.draw_rrect(strip, &line);

    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let (dx, dy) = (r.w * pip::CHEVRON_ACROSS, r.w * pip::CHEVRON_ALONG);
    // Points into the view.
    let dx = if tab.left { dx } else { -dx };
    line.set_stroke_width((pip::CHEVRON_STROKE * scale).max(1.0));
    line.set_stroke_cap(skia_safe::PaintCap::Round);
    line.set_color(washed(theme.foreground, wash::LIT * tab.alpha));
    canvas.draw_line((cx - dx, cy - dy), (cx + dx, cy), &line);
    canvas.draw_line((cx + dx, cy), (cx - dx, cy + dy), &line);
}

fn draw_region_select(
    canvas: &skia_safe::Canvas,
    w: f32,
    h: f32,
    rect: Option<(f32, f32, f32, f32)>,
    accent: u32,
    scale: f32,
) {
    let mut scrim = Paint::default();
    scrim.set_color(Color::from_argb(96, 0, 0, 0));
    let Some((x, y, rw, rh)) = rect else {
        canvas.draw_rect(Rect::from_xywh(0.0, 0.0, w, h), &scrim);
        return;
    };
    // Four rects around the hole, so the selection stays live.
    for r in [
        Rect::from_xywh(0.0, 0.0, w, y),
        Rect::from_xywh(0.0, y, x, rh),
        Rect::from_xywh(x + rw, y, w - x - rw, rh),
        Rect::from_xywh(0.0, y + rh, w, h - y - rh),
    ] {
        canvas.draw_rect(r, &scrim);
    }
    let mut border = Paint::default();
    border.set_anti_alias(true);
    border.set_stroke(true);
    border.set_stroke_width((1.5 * scale).max(2.0));
    border.set_color(argb(230, accent));
    canvas.draw_rect(Rect::from_xywh(x, y, rw, rh), &border);
}

/// Photocopier scan: a brief white pop over the captured rect, a light bar
/// swept down it, and a border that fades out. A region flash draws only
/// around its rect; the full flash covers the output.
fn draw_screenshot_flash(
    canvas: &skia_safe::Canvas,
    w: f32,
    h: f32,
    flash: crate::screenshot::FlashView,
    highlight: u32,
    scale: f32,
) {
    let a = |x: f32| (x * 255.0).round().clamp(0.0, 255.0) as u8;
    let t = flash.t;
    let (x, y, rw, rh) = flash.rect.unwrap_or((0.0, 0.0, w, h));
    let rect = Rect::from_xywh(x, y, rw, rh);

    let pop = (1.0 - t / 0.15).max(0.0) * 0.3;
    if pop > 0.0 {
        let mut paint = Paint::default();
        paint.set_color(Color::from_argb(a(pop), 255, 255, 255));
        canvas.draw_rect(rect, &paint);
    }

    let scan = crate::screenshot::scan(t);
    if scan.alpha > 0.0 {
        let half = (rh * 0.08).clamp(8.0, 64.0);
        let cy = y + scan.pos * rh;
        let stops = [
            skia_safe::Color4f::new(1.0, 1.0, 1.0, 0.0),
            skia_safe::Color4f::new(1.0, 1.0, 1.0, 0.75 * scan.alpha),
            skia_safe::Color4f::new(1.0, 1.0, 1.0, 0.0),
        ];
        let colors = skia_safe::gradient::Colors::new_evenly_spaced(&stops, TileMode::Clamp, None);
        let mut lamp = Paint::default();
        lamp.set_shader(skia_safe::gradient::shaders::linear_gradient(
            ((x, cy - half), (x, cy + half)),
            &skia_safe::gradient::Gradient::new(
                colors,
                skia_safe::gradient::Interpolation::default(),
            ),
            None,
        ));
        canvas.save();
        canvas.clip_rect(rect, None, false);
        canvas.draw_rect(Rect::from_xywh(x, cy - half, rw, 2.0 * half), &lamp);
        canvas.restore();
    }

    let mut border = Paint::default();
    border.set_anti_alias(true);
    border.set_stroke(true);
    border.set_stroke_width((1.5 * scale).max(2.0));
    border.set_color(argb(a((1.0 - t).powi(2) * 0.9), lighten(highlight, 0.85)));
    canvas.draw_rect(rect, &border);
}

fn draw_touch_marks(
    canvas: &skia_safe::Canvas,
    marks: &[crate::touch_viz::TouchMark],
    highlight: u32,
    scale: f32,
) {
    for m in marks {
        let m = &crate::touch_viz::TouchMark {
            radius: m.radius * scale,
            ..*m
        };
        let a = |x: f32| (x * m.alpha).round().clamp(0.0, 255.0) as u8;
        if m.filled {
            let mut fill = Paint::default();
            fill.set_anti_alias(true);
            fill.set_color(argb(a(255.0), highlight));
            canvas.draw_circle((m.x, m.y), m.radius, &fill);

            let mut rim = Paint::default();
            rim.set_anti_alias(true);
            rim.set_stroke(true);
            rim.set_stroke_width(m.radius * 0.10);
            rim.set_color(argb(a(255.0), lighten(highlight, 0.55)));
            canvas.draw_circle((m.x, m.y), m.radius, &rim);
        } else {
            let mut ring = Paint::default();
            ring.set_anti_alias(true);
            ring.set_stroke(true);
            ring.set_stroke_width(m.radius * 0.12);
            ring.set_color(argb(a(255.0), highlight));
            canvas.draw_circle((m.x, m.y), m.radius, &ring);
        }
    }
}

/// A glass panel above the bottom edge, over the blur `render` put there: a
/// strip of marks per workspace, and a bracket around what is in view.
fn draw_minimap(
    canvas: &skia_safe::Canvas,
    layout: &crate::minimap::Layout,
    alpha: f32,
    theme: Theme,
    scale: f32,
) {
    use crate::minimap::{
        BRACKET_RADIUS, BRACKET_STROKE, MARK_RADIUS, PANEL_FILL, PANEL_HAIRLINE, PANEL_RADIUS,
    };
    // `r` is the outer corner; a stroke `stroke` wide is drawn inside it.
    let rounded = |rect: sc_layout::Rect, r: f32, stroke: f32| {
        let (inset, r) = (stroke / 2.0, (r - stroke / 2.0) * scale);
        let rect = Rect::from_xywh(
            rect.x + inset,
            rect.y + inset,
            rect.w - stroke,
            rect.h - stroke,
        );
        RRect::new_rect_xy(rect, r, r)
    };
    let paint = |colour: Color, stroke: f32| {
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(colour);
        if stroke > 0.0 {
            paint.set_stroke(true);
            paint.set_stroke_width(stroke);
        }
        paint
    };

    canvas.draw_rrect(
        rounded(layout.panel, PANEL_RADIUS, 0.0),
        &paint(washed(theme.surface, PANEL_FILL * alpha), 0.0),
    );
    canvas.draw_rrect(
        rounded(layout.panel, PANEL_RADIUS, scale),
        &paint(washed(theme.foreground, PANEL_HAIRLINE * alpha), scale),
    );
    for mark in &layout.marks {
        canvas.draw_rrect(
            rounded(mark.rect, MARK_RADIUS, 0.0),
            &paint(washed(theme.foreground, mark.wash * alpha), 0.0),
        );
    }
    if let Some(bracket) = layout.bracket {
        let stroke = BRACKET_STROKE * scale;
        canvas.draw_rrect(
            rounded(bracket, BRACKET_RADIUS, stroke),
            &paint(washed(theme.foreground, alpha), stroke),
        );
    }
}

fn draw_volume_osd(
    canvas: &skia_safe::Canvas,
    width: f32,
    height: f32,
    level: f32,
    muted: bool,
    alpha: f32,
    theme: Theme,
) {
    let a = |x: f32| (x * alpha).round().clamp(0.0, 255.0) as u8;

    let track_w = (width * 0.020).clamp(10.0, 22.0);
    let track_h = height * 0.24;
    let margin = width * 0.03;
    let x = width - margin - track_w;
    let y = height * 0.10;
    let radius = track_w / 2.0;

    // Without it the white fill vanishes over a light app.
    let pad = track_w * 0.35;
    let mut backing = Paint::default();
    backing.set_anti_alias(true);
    backing.set_color(argb(a(170.0), theme.surface));
    let backing_rect = Rect::new(x - pad, y - pad, x + track_w + pad, y + track_h + pad);
    canvas.draw_rrect(
        RRect::new_rect_xy(backing_rect, radius + pad, radius + pad),
        &backing,
    );

    let mut track = Paint::default();
    track.set_anti_alias(true);
    track.set_color(argb(a(10.0), theme.foreground));
    let track_rect = Rect::new(x, y, x + track_w, y + track_h);
    canvas.draw_rrect(RRect::new_rect_xy(track_rect, radius, radius), &track);

    let frac = level.clamp(0.0, 1.0);
    let fill_h = track_h * frac;
    let fill_top = y + track_h - fill_h;
    let level_color = if muted {
        theme.muted
    } else if level > 1.0 {
        theme.warning
    } else {
        theme.foreground
    };
    let mut fill = Paint::default();
    fill.set_anti_alias(true);
    fill.set_color(argb(a(235.0), level_color));
    if fill_h > 0.5 {
        let fill_rect = Rect::new(x, fill_top, x + track_w, y + track_h);
        canvas.draw_rrect(RRect::new_rect_xy(fill_rect, radius, radius), &fill);
    }

    if muted {
        let mut slash = Paint::default();
        slash.set_anti_alias(true);
        slash.set_color(argb(a(235.0), theme.danger));
        slash.set_stroke_width(track_w * 0.22);
        slash.set_stroke(true);
        let cx = x + track_w / 2.0;
        let cy = y + track_h / 2.0;
        let r = track_w * 1.1;
        canvas.draw_line((cx - r, cy - r), (cx + r, cy + r), &slash);
    }
}

/// Seconds since launch while an app is waiting for its window. With several
/// in flight, the oldest wins.
fn launch_pulse(launch_pulses: &[(String, f32)], app_id: &str) -> Option<f32> {
    launch_pulses
        .iter()
        .filter(|(id, _)| id == app_id)
        .map(|(_, elapsed)| *elapsed)
        .fold(None, |acc: Option<f32>, e| {
            Some(acc.map_or(e, |a| a.max(e)))
        })
}

fn draw_icon_slot(
    canvas: &skia_safe::Canvas,
    slot: &IconSlot,
    assets: IconAssets<'_>,
    cues: IconCues,
) {
    let IconAssets {
        icon_images,
        font,
        app_catalog,
        theme,
        scale,
    } = assets;
    let IconCues {
        pressed,
        launching,
        running,
    } = cues;
    // Breathing: the icon itself dims and shrinks, so any icon shape works.
    let breath = launching.map(|elapsed| {
        let ramp = (elapsed / LAUNCH_RAMP_SECS).clamp(0.0, 1.0);
        ramp * (1.0 - (elapsed * LAUNCH_BREATH_RATE).cos()) * 0.5
    });
    let icon_scale = 1.0 - breath.unwrap_or(0.0) * LAUNCH_SHRINK;
    if pressed && launching.is_none() {
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(washed(theme.foreground, wash::PRESSED));
        let pad = slot.icon_rect.w * 0.12;
        let rect = Rect::new(
            slot.icon_rect.x - pad,
            slot.icon_rect.y - pad,
            slot.icon_rect.x + slot.icon_rect.w + pad,
            slot.icon_rect.y + slot.icon_rect.h + pad,
        );
        let r = radius::PANEL * scale;
        let rrect = RRect::new_rect_xy(rect, r, r);
        canvas.draw_rrect(rrect, &paint);
    }

    let cx = slot.icon_rect.x + slot.icon_rect.w / 2.0;
    let cy = slot.icon_rect.y + slot.icon_rect.h / 2.0;
    let hw = slot.icon_rect.w / 2.0 * icon_scale;
    let hh = slot.icon_rect.h / 2.0 * icon_scale;
    let icon_dst = Rect::new(cx - hw, cy - hh, cx + hw, cy + hh);

    if let Some(image) = icon_images.get(&slot.app_id) {
        let mut paint = Paint::default();
        if let Some(b) = breath {
            let a = (b * LAUNCH_DIM * 255.0).round().clamp(0.0, 255.0) as u8;
            paint.set_color_filter(skia_safe::color_filters::blend(
                Color::from_argb(a, 0, 0, 0),
                skia_safe::BlendMode::SrcATop,
            ));
        }
        canvas.draw_image_rect(image, None, icon_dst, &paint);
    } else {
        let mut paint = Paint::default();
        paint.set_color(argb(115, theme.muted));
        let r = radius::PANEL * scale;
        let rrect = RRect::new_rect_xy(icon_dst, r, r);
        canvas.draw_rrect(rrect, &paint);
    }

    if running {
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(argb(200, theme.foreground));
        let d = slot.dot_rect;
        canvas.draw_circle((d.center_x(), d.center_y()), d.w / 2.0, &paint);
    }

    if let Some(entry) = app_catalog.get(&slot.app_id) {
        if let Some(f) = font {
            let mut paint = Paint::default();
            paint.set_color(argb(255, theme.foreground));
            // Long names would run under their neighbours' labels, or into them.
            let name = ellipsize(f, &entry.name, slot.label_rect.w - 6.0 * scale);
            if let Some(blob) = TextBlob::new(&name, f) {
                let text_width = f.measure_str(&name, None).0;
                let x = slot.label_rect.x + (slot.label_rect.w - text_width) / 2.0;
                let y = slot.label_rect.y + slot.label_rect.h * 0.75;
                draw_label(canvas, &blob, (x, y), &paint, scale);
            }
        }
    }
}

/// Mirrors sc-search's field: pill, magnifier, hint.
fn draw_library_search(canvas: &skia_safe::Canvas, bar: sc_layout::Rect, assets: IconAssets<'_>) {
    let theme = assets.theme;
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(washed(theme.foreground, wash::FILL));
    let rect = Rect::new(bar.x, bar.y, bar.x + bar.w, bar.y + bar.h);
    canvas.draw_rrect(RRect::new_rect_xy(rect, bar.h / 2.0, bar.h / 2.0), &paint);

    paint.set_color(argb(255, theme.muted));
    let u = bar.h / sc_config::style::search_field::HEIGHT;
    let c = (bar.x + 26.0 * u, bar.center_y() - u);
    if let Some(f) = assets.font.as_ref().and_then(|f| f.with_size(17.0 * u)) {
        canvas.draw_str(
            "Search",
            (bar.x + 46.0 * u, bar.center_y() + 6.0 * u),
            &f,
            &paint,
        );
    }
    paint.set_stroke(true);
    paint.set_stroke_width(2.0 * u);
    canvas.draw_circle(c, 7.0 * u, &paint);
    canvas.draw_line(
        (c.0 + 5.0 * u, c.1 + 5.0 * u),
        (c.0 + 10.5 * u, c.1 + 10.5 * u),
        &paint,
    );
}

fn draw_folder_tile(
    canvas: &skia_safe::Canvas,
    slot: &sc_layout::library::FolderSlot,
    preview: &[String],
    assets: IconAssets<'_>,
) {
    let IconAssets {
        icon_images,
        font,
        theme,
        ..
    } = assets;
    let t = slot.tile_rect;
    let rect = Rect::new(t.x, t.y, t.x + t.w, t.y + t.h);
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(washed(theme.foreground, wash::FILL));
    let r = t.w * radius::CONTAINER;
    canvas.draw_rrect(RRect::new_rect_xy(rect, r, r), &paint);

    for (r, app_id) in slot.preview.iter().zip(preview.iter()) {
        let dst = Rect::new(r.x, r.y, r.x + r.w, r.y + r.h);
        if let Some(image) = icon_images.get(app_id) {
            canvas.draw_image_rect(image, None, dst, &Paint::default());
        }
    }

    if let Some(f) = font {
        let mut paint = Paint::default();
        paint.set_color(argb(255, theme.foreground));
        if let Some(blob) = TextBlob::new(&slot.name, f) {
            let text_width = f.measure_str(&slot.name, None).0;
            let x = slot.label_rect.x + (slot.label_rect.w - text_width) / 2.0;
            let y = slot.label_rect.y + slot.label_rect.h * 0.75;
            draw_label(canvas, &blob, (x, y), &paint, assets.scale);
        }
    }
}

/// A label over the wallpaper, on a hard shadow so a light one doesn't
/// swallow it. Not blurred: there are dozens a frame.
fn draw_label(
    canvas: &skia_safe::Canvas,
    blob: &TextBlob,
    (x, y): (f32, f32),
    paint: &Paint,
    scale: f32,
) {
    let mut shadow = Paint::default();
    shadow.set_color(Color::from_argb(110, 0, 0, 0));
    canvas.draw_text_blob(blob, (x, y + scale), &shadow);
    canvas.draw_text_blob(blob, (x, y), paint);
}

/// Fraction of the panel width.
const MENU_TEXT_INSET_FRAC: f32 = 0.08;

/// Trims by char, so multi-byte titles aren't split; empty if even the
/// ellipsis doesn't fit.
fn ellipsize(font: &Font, label: &str, max_w: f32) -> String {
    if font.measure_str(label, None).0 <= max_w {
        return label.to_string();
    }
    let mut chars: Vec<char> = label.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let candidate: String = chars.iter().collect::<String>() + "…";
        if font.measure_str(&candidate, None).0 <= max_w {
            return candidate;
        }
    }
    String::new()
}

fn draw_menu_panel(
    canvas: &skia_safe::Canvas,
    menu: &crate::render::MenuView,
    font: &Option<Font>,
    progress: f32,
    theme: Theme,
    scale: f32,
) {
    let a = |alpha: f32| (alpha * progress).clamp(0.0, 255.0) as u8;
    let panel = &menu.layout.panel;
    let panel_rect = Rect::new(panel.x, panel.y, panel.x + panel.w, panel.y + panel.h);
    let radius = radius::PANEL * scale;

    let mut shadow = Paint::default();
    shadow.set_anti_alias(true);
    shadow.set_color(Color::from_argb(a(90.0), 0, 0, 0));
    shadow.set_mask_filter(skia_safe::MaskFilter::blur(
        skia_safe::BlurStyle::Normal,
        6.0 * scale,
        false,
    ));
    canvas.draw_rrect(RRect::new_rect_xy(panel_rect, radius, radius), &shadow);

    // Fully opaque: any bleed-through ghosts the icon labels across the rows.
    let mut bg = Paint::default();
    bg.set_anti_alias(true);
    bg.set_color(argb(a(255.0), theme.surface));
    canvas.draw_rrect(RRect::new_rect_xy(panel_rect, radius, radius), &bg);

    for (i, row) in menu.layout.items.iter().enumerate() {
        let rect = Rect::new(row.x, row.y, row.x + row.w, row.y + row.h);
        if menu.pressed == Some(i) {
            let mut hl = Paint::default();
            hl.set_anti_alias(true);
            hl.set_color(argb(a(255.0 * wash::PRESSED), theme.foreground));
            canvas.draw_rect(rect, &hl);
        }
        if i > 0 {
            let mut sep = Paint::default();
            sep.set_color(argb(a(255.0 * wash::HAIRLINE), theme.foreground));
            let inset = row.w * 0.05;
            canvas.draw_rect(
                Rect::new(row.x + inset, row.y, row.x + row.w - inset, row.y + 1.0),
                &sep,
            );
        }
        let Some((label, destructive)) = menu.items.get(i) else {
            continue;
        };
        let Some(f) = font else { continue };
        let x = row.x + row.w * MENU_TEXT_INSET_FRAC;
        let label = ellipsize(f, label, row.w * (1.0 - 2.0 * MENU_TEXT_INSET_FRAC));
        let Some(blob) = TextBlob::new(&label, f) else {
            continue;
        };
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(argb(
            a(255.0),
            if *destructive {
                theme.danger
            } else {
                theme.foreground
            },
        ));
        let (_, metrics) = f.metrics();
        let y = row.y + row.h / 2.0 - (metrics.ascent + metrics.descent) / 2.0;
        canvas.draw_text_blob(&blob, (x, y), &paint);
    }
}

fn draw_dots(
    canvas: &skia_safe::Canvas,
    layout: &Layout,
    current_page: usize,
    foreground: u32,
    scale: f32,
) {
    let run = DotRun {
        center: (layout.dots_rect.center_x(), layout.dots_rect.center_y()),
        count: layout.page_count,
        current: current_page,
        vertical: false,
    };
    draw_dot_run(canvas, run, foreground, scale, 1.0);
}

/// Page dots: Home's pages across, the switcher's workspaces down.
#[derive(Clone, Copy)]
struct DotRun {
    center: (f32, f32),
    count: usize,
    current: usize,
    vertical: bool,
}

fn draw_dot_run(canvas: &skia_safe::Canvas, run: DotRun, foreground: u32, scale: f32, alpha: f32) {
    let dot_radius = 2.0 * scale;
    let dot_spacing = 7.0 * scale;
    let first = -(run.count as f32 - 1.0) / 2.0 * dot_spacing;
    for i in 0..run.count {
        let along = first + i as f32 * dot_spacing;
        let at = if run.vertical {
            (run.center.0, run.center.1 + along)
        } else {
            (run.center.0 + along, run.center.1)
        };
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        paint.set_color(argb(if i == run.current { 255 } else { 128 }, foreground));
        paint.set_alpha_f(paint.alpha_f() * alpha.clamp(0.0, 1.0));
        canvas.draw_circle(at, dot_radius, &paint);
    }
}

fn draw_pill(canvas: &skia_safe::Canvas, pill: sc_layout::Rect, alpha: f32, foreground: u32) {
    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(washed(foreground, wash::PILL * alpha.clamp(0.0, 1.0)));

    let rect = Rect::new(pill.x, pill.y, pill.x + pill.w, pill.y + pill.h);
    let radius = pill.h / 2.0;
    let rrect = RRect::new_rect_xy(rect, radius, radius);
    canvas.draw_rrect(rrect, &paint);
}

fn draw_remove_badge(canvas: &skia_safe::Canvas, slot: &IconSlot, theme: Theme) {
    let r = &slot.badge_rect;
    let cx = r.center_x();
    let cy = r.center_y();
    let radius = r.w.min(r.h) / 2.0;

    let mut fill = Paint::default();
    fill.set_anti_alias(true);
    fill.set_color(argb(255, theme.badge));
    canvas.draw_circle((cx, cy), radius, &fill);

    let mut stroke = Paint::default();
    stroke.set_anti_alias(true);
    stroke.set_color(argb(255, theme.foreground));
    stroke.set_stroke_width((radius * 0.22).max(1.5));
    let half = radius * 0.5;
    canvas.draw_line((cx - half, cy), (cx + half, cy), &stroke);
}

/// Over the hidden status bar: a "+" disc on the left, bare "Done" on the right.
fn draw_arrange_buttons(
    canvas: &skia_safe::Canvas,
    layout: &Layout,
    font: Option<&Font>,
    foreground: u32,
) {
    let mut fill = Paint::default();
    fill.set_anti_alias(true);
    fill.set_color(washed(foreground, wash::PRESSED));
    let add = &layout.add_button;
    let radius = add.h * 0.3;
    let (cx, cy) = (add.x + radius, add.center_y());
    canvas.draw_circle((cx, cy), radius, &fill);

    let mut stroke = Paint::default();
    stroke.set_anti_alias(true);
    stroke.set_color(argb(255, foreground));
    stroke.set_stroke_width((radius * 0.14).max(1.5));
    stroke.set_stroke_cap(skia_safe::paint::Cap::Round);
    let half = radius * 0.5;
    canvas.draw_line((cx - half, cy), (cx + half, cy), &stroke);
    canvas.draw_line((cx, cy - half), (cx, cy + half), &stroke);

    let Some(f) = font else {
        return;
    };
    let done = &layout.done_button;
    let width = f.measure_str("Done", None).0;
    let (_, metrics) = f.metrics();
    // Baseline that centers the cap height.
    let y = done.center_y() - (metrics.ascent + metrics.descent) / 2.0;
    let mut text = Paint::default();
    text.set_anti_alias(true);
    text.set_color(argb(255, foreground));
    canvas.draw_str("Done", (done.x + done.w - width, y), f, &text);
}

fn draw_dock_highlight(canvas: &skia_safe::Canvas, layout: &Layout, foreground: u32) {
    let z = &layout.dock_zone;
    let rect = Rect::new(z.x, z.y, z.x + z.w, z.y + z.h);

    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_color(washed(foreground, wash::PRESSED));
    canvas.draw_rect(rect, &paint);
}

fn draw_dock_frame(canvas: &skia_safe::Canvas, layout: &Layout, foreground: u32) {
    let z = &layout.dock_zone;
    // Full band height: dock icons already sit tight to its top.
    let inset = z.h * 0.16;
    let rect = Rect::new(z.x + inset, z.y, z.x + z.w - inset, z.y + z.h);

    let mut paint = Paint::default();
    paint.set_anti_alias(true);
    paint.set_style(skia_safe::paint::Style::Stroke);
    paint.set_stroke_width((z.h * 0.012).max(1.0));
    paint.set_color(washed(foreground, wash::HAIRLINE));
    let r = z.h * radius::CONTAINER;
    canvas.draw_round_rect(rect, r, r, &paint);
}

/// Skipped if the icon isn't uploaded yet.
fn draw_drag_ghost(
    canvas: &skia_safe::Canvas,
    app_id: &str,
    pos: (f32, f32),
    layout: &Layout,
    icon_images: &HashMap<String, Image>,
) {
    let Some(image) = icon_images.get(app_id) else {
        return;
    };
    let base_size = layout
        .grid
        .iter()
        .chain(layout.dock.iter())
        .find(|s| s.app_id == app_id)
        .map(|s| s.icon_rect.w)
        .unwrap_or(64.0);
    let size = base_size * 1.2;
    let (cx, cy) = pos;
    let dst = Rect::new(
        cx - size / 2.0,
        cy - size / 2.0,
        cx + size / 2.0,
        cy + size / 2.0,
    );
    canvas.draw_image_rect(image, None, dst, &Paint::default());
}

/// Walks `model.pages` for a stable z-order; iterating the `HashMap` would
/// shimmer as overlapping icons z-fight. Off-screen icons are culled.
pub(crate) fn visible_grid_slots(
    model: &ShellModel,
    grid_positions: &HashMap<String, (f32, f32)>,
    width: f32,
    height: f32,
) -> Vec<IconSlot> {
    let mut out = Vec::new();
    for page in &model.pages {
        for app in page {
            if let Some((sx, sy)) = grid_positions.get(app) {
                if *sx < -width * 0.3 || *sx > width * 1.3 {
                    continue;
                }
                out.push(sc_layout::slot_at_center(
                    app.clone(),
                    *sx,
                    *sy,
                    width,
                    height,
                ));
            }
        }
    }
    out
}

pub(crate) fn visible_dock_slots(
    layout: &Layout,
    dock_positions: &HashMap<String, (f32, f32)>,
) -> Vec<IconSlot> {
    // A dragged dock icon is absent from `dock_positions`; it renders only as
    // the ghost.
    layout
        .dock
        .iter()
        .filter_map(|slot| {
            dock_positions
                .get(&slot.app_id)
                .map(|&(cx, cy)| slot.centered_at(cx, cy))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_shell_model::ShellModel;
    use std::collections::HashMap;

    #[test]
    fn lighten_runs_from_the_colour_to_white() {
        assert_eq!(lighten(0xffcd46, 0.0), 0xffcd46);
        assert_eq!(lighten(0xffcd46, 1.0), 0xffffff);
        assert_eq!(lighten(0x204060, 0.5), 0x90a0b0);
    }

    #[test]
    fn argb_keeps_channel_order() {
        assert_eq!(
            argb(0x12, 0x345678),
            Color::from_argb(0x12, 0x34, 0x56, 0x78)
        );
    }

    fn on_screen_positions(apps: &[&str]) -> HashMap<String, (f32, f32)> {
        let mut gp = HashMap::new();
        for (i, a) in apps.iter().enumerate().rev() {
            gp.insert((*a).to_string(), (100.0 + i as f32 * 50.0, 400.0));
        }
        gp
    }

    #[test]
    fn visible_grid_slots_follow_model_order_deterministically() {
        let m = ShellModel {
            pages: vec![vec!["a".into(), "b".into(), "c".into()]],
            ..Default::default()
        };
        for _ in 0..25 {
            let gp = on_screen_positions(&["a", "b", "c"]);
            let order: Vec<String> = visible_grid_slots(&m, &gp, 1224.0, 2700.0)
                .iter()
                .map(|s| s.app_id.clone())
                .collect();
            assert_eq!(order, vec!["a", "b", "c"]);
        }
    }

    #[test]
    fn visible_grid_slots_culls_offscreen() {
        let m = ShellModel {
            pages: vec![vec!["on".into(), "off".into()]],
            ..Default::default()
        };
        let mut gp = HashMap::new();
        gp.insert("on".to_string(), (600.0, 400.0));
        gp.insert("off".to_string(), (1224.0 * 2.0, 400.0));
        let slots = visible_grid_slots(&m, &gp, 1224.0, 2700.0);
        assert_eq!(slots.len(), 1);
        assert_eq!(slots[0].app_id, "on");
    }
}
