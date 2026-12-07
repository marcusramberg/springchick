//! The per-frame hot passes (backdrop blur, card shadow and scrim) as GLES
//! shaders on smithay's renderer, with Skia out of them.
//!
//! The blur is a dual-kawase pyramid under a quarter-size copy of the
//! framebuffer. It works in raw framebuffer px (`Transform::Normal` frames
//! are exactly `gl_FragCoord` space), so callers map their rects with
//! [`crate::render::fb_rect`] first.

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::gles::{
    Capability, GlesError, GlesFrame, GlesPixelProgram, GlesRenderer, GlesTexProgram, GlesTexture,
    Uniform, UniformName, UniformType,
};
use smithay::backend::renderer::{
    Bind, BlitFrame, Frame, Offscreen, Renderer, RendererSuper, Texture, TextureFilter,
};
use smithay::utils::{Physical, Rectangle, Size, Transform};

use tracing::warn;

use crate::background_effect::BlurRect;
use crate::rotation::Rotation;
use crate::skia_gl::CardDecor;

type Target<'a> = <GlesRenderer as RendererSuper>::Framebuffer<'a>;
type Rect = Rectangle<i32, Physical>;

/// What the cached backdrop was built from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackdropKey {
    pub page: usize,
    pub catalog_gen: u64,
    pub running: usize,
    pub size: (i32, i32),
    pub view: Rotation,
    pub library: bool,
    /// The deck's frost, not a translucent app's lighter one.
    pub deck: bool,
}

/// Fractions of card width. The deck fans left, so the shadow is cast left
/// only and kept tight enough to stay inside the neighbour's exposed strip;
/// wider reads as dirt.
const SHADOW_SIGMA_FRAC: f32 = 0.005;
const SHADOW_DX_FRAC: f32 = 0.006;
const SHADOW_ALPHA: f32 = 0.30;

/// Both kawase passes sample `tex` around `v_coords`, clamped by hand:
/// offscreen textures are created without a wrap mode.
const KAWASE_HEAD: &str = r#"#version 100
//_DEFINES_
precision highp float;
uniform sampler2D tex;
uniform float alpha;
varying vec2 v_coords;
// Half a source texel, and the tap spread in those.
uniform vec2 half_pixel;
uniform float offset;

vec4 tap(vec2 d) {
    vec2 uv = clamp(v_coords + d * half_pixel * offset, half_pixel, vec2(1.0) - half_pixel);
    return texture2D(tex, uv);
}
"#;

const KAWASE_DOWN: &str = r#"
void main() {
    vec4 sum = tap(vec2(0.0)) * 4.0;
    sum += tap(vec2(-1.0, -1.0)) + tap(vec2(1.0, 1.0));
    sum += tap(vec2(1.0, -1.0)) + tap(vec2(-1.0, 1.0));
    gl_FragColor = sum / 8.0 * alpha;
}
"#;

const KAWASE_UP: &str = r#"
void main() {
    vec4 sum = tap(vec2(-2.0, 0.0)) + tap(vec2(2.0, 0.0));
    sum += tap(vec2(0.0, -2.0)) + tap(vec2(0.0, 2.0));
    sum += (tap(vec2(-1.0, 1.0)) + tap(vec2(1.0, 1.0))) * 2.0;
    sum += (tap(vec2(1.0, -1.0)) + tap(vec2(-1.0, -1.0))) * 2.0;
    gl_FragColor = sum / 12.0 * alpha;
}
"#;

/// A soft black rounded rect, optionally with another one cut out of it.
/// Everything is in px local to the drawn area.
const RRECT_SHADER: &str = r#"
precision highp float;
uniform float alpha;
uniform vec2 size;
varying vec2 v_coords;
#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

// Origin, then size.
uniform vec4 rect;
uniform vec4 hole;
uniform float radius;
// Half-width of the edge ramp.
uniform float soft;
// 1.0 cuts `hole` out.
uniform float cut;

float dist(vec2 p, vec4 r) {
    vec2 half_size = r.zw * 0.5;
    vec2 q = abs(p - r.xy - half_size) - (half_size - vec2(radius));
    return length(max(q, vec2(0.0))) + min(max(q.x, q.y), 0.0) - radius;
}

void main() {
    vec2 p = v_coords * size;
    float a = 1.0 - smoothstep(-soft, soft, dist(p, rect));
    a *= mix(1.0, smoothstep(-0.5, 0.5, dist(p, hole)), cut);
    gl_FragColor = vec4(0.0, 0.0, 0.0, a * alpha);
}
"#;

struct Programs {
    down: GlesTexProgram,
    up: GlesTexProgram,
    rrect: GlesPixelProgram,
}

fn compile(renderer: &mut GlesRenderer) -> Result<Programs, GlesError> {
    let kawase = [
        UniformName::new("half_pixel", UniformType::_2f),
        UniformName::new("offset", UniformType::_1f),
    ];
    Ok(Programs {
        down: renderer
            .compile_custom_texture_shader(format!("{KAWASE_HEAD}{KAWASE_DOWN}"), &kawase)?,
        up: renderer.compile_custom_texture_shader(format!("{KAWASE_HEAD}{KAWASE_UP}"), &kawase)?,
        rrect: renderer.compile_custom_pixel_shader(
            RRECT_SHADER,
            &[
                UniformName::new("rect", UniformType::_4f),
                UniformName::new("hole", UniformType::_4f),
                UniformName::new("radius", UniformType::_1f),
                UniformName::new("soft", UniformType::_1f),
                UniformName::new("cut", UniformType::_1f),
            ],
        )?,
    })
}

/// Deepest pyramid: the scratch textures go from 1/4 down to 1/64.
const MAX_LEVELS: usize = 4;

/// Below this the pyramid's own softness is more blur than was asked for, so
/// the live blur fades in instead.
const MIN_SIGMA: f32 = 6.0;

/// Down/up pairs and tap spread for a gaussian `sigma` in framebuffer px.
/// The quarter-size copy and its upscale blur by ~2px on their own, and a
/// pair under texels of `s` px adds a variance of ~2.4 s² at spread 1.
fn kawase(sigma: f32) -> (usize, f32) {
    let spread = |n: usize| {
        let pairs = 12.8 * (4f32.powi(n as i32) - 1.0);
        ((sigma * sigma - 4.0).max(0.0) / pairs).sqrt()
    };
    let n = (1..MAX_LEVELS)
        .find(|n| spread(*n) <= 1.5)
        .unwrap_or(MAX_LEVELS);
    (n, spread(n).min(2.5))
}

/// The additive rects less the subtractive ones, as framebuffer rects.
/// `map` takes a view rect to `[x, y, w, h]` there.
pub fn clip_region(rects: &[BlurRect], map: impl Fn(&BlurRect) -> [f32; 4]) -> Vec<Rect> {
    let to_rect = |r: &BlurRect| -> Rect {
        let [x, y, w, h] = map(r);
        let (x0, y0) = (x.round() as i32, y.round() as i32);
        Rectangle::new(
            (x0, y0).into(),
            ((x + w).round() as i32 - x0, (y + h).round() as i32 - y0).into(),
        )
    };
    let side = |add: bool| rects.iter().filter(move |r| r.add == add).map(to_rect);
    Rectangle::subtract_rects_many(side(true), side(false))
}

pub struct GlesFx {
    programs: Option<Programs>,
    /// No blit, or compiling or a pass failed: no blur from here on.
    failed: bool,
    /// Scratch pyramid for a framebuffer of this size, 1/4 first.
    levels: Option<(Size<i32, Physical>, Vec<GlesTexture>)>,
    /// Frosted Home at quarter size, `[app, deck]`.
    backdrop: [Option<(BackdropKey, GlesTexture)>; 2],
}

impl GlesFx {
    pub fn new() -> Self {
        Self {
            programs: None,
            failed: false,
            levels: None,
            backdrop: [None, None],
        }
    }

    /// Once per frame, before any pass asks [`Self::active`].
    pub fn prepare(&mut self, renderer: &mut GlesRenderer) {
        if self.failed || self.programs.is_some() {
            return;
        }
        match compile(renderer) {
            Ok(p) => self.programs = Some(p),
            Err(e) => return self.fail(&e),
        }
        // The framebuffer copy is a blit, which needs GLES 3. The card decor
        // doesn't, so it stays.
        if !renderer.capabilities().contains(&Capability::Blit) {
            warn!("gles fx: no framebuffer blit, blur is off");
            self.failed = true;
        }
    }

    fn active(&self) -> bool {
        !self.failed && self.programs.is_some()
    }

    fn fail(&mut self, e: &GlesError) {
        warn!(?e, "gles fx failed, blur is off");
        self.failed = true;
        self.backdrop = [None, None];
    }

    pub fn backdrop_cached(&self, key: BackdropKey) -> bool {
        self.backdrop[key.deck as usize]
            .as_ref()
            .is_some_and(|(k, _)| *k == key)
    }

    pub fn drop_backdrop(&mut self, deck: bool) {
        self.backdrop[deck as usize] = None;
    }

    /// Blur what's drawn so far inside `region`. A small `sigma` fades in.
    pub fn blur_backdrop(
        &mut self,
        renderer: &mut GlesRenderer,
        framebuffer: &mut Target<'_>,
        size: Size<i32, Physical>,
        region: &[Rect],
        sigma: f32,
    ) {
        if !self.active() || region.is_empty() || sigma <= 0.0 {
            return;
        }
        let alpha = (sigma / MIN_SIGMA).min(1.0);
        let done = self
            .frost(renderer, framebuffer, size, sigma, None)
            .and_then(|frosted| paint(renderer, framebuffer, size, &frosted, region, alpha));
        self.settle(renderer, framebuffer, size, done);
    }

    /// Paint the cached frost for `key`, priming it from what's drawn so far.
    /// Home is static behind it, so the caller skips drawing Home while
    /// [`Self::backdrop_cached`]. A `region` of `None` paints everything.
    pub fn blur_backdrop_cached(
        &mut self,
        renderer: &mut GlesRenderer,
        framebuffer: &mut Target<'_>,
        size: Size<i32, Physical>,
        key: BackdropKey,
        sigma: f32,
        region: Option<&[Rect]>,
    ) {
        let whole = [Rectangle::from_size(size)];
        let region = region.unwrap_or(&whole);
        if region.is_empty() || !self.prime_backdrop(renderer, framebuffer, size, key, sigma) {
            return;
        }
        let frosted = self.backdrop[key.deck as usize].as_ref().unwrap().1.clone();
        let done = paint(renderer, framebuffer, size, &frosted, region, 1.0);
        self.settle(renderer, framebuffer, size, done);
    }

    /// Frost what's drawn so far into the cache without painting it. False
    /// when there is nothing cached afterwards.
    pub fn prime_backdrop(
        &mut self,
        renderer: &mut GlesRenderer,
        framebuffer: &mut Target<'_>,
        size: Size<i32, Physical>,
        key: BackdropKey,
        sigma: f32,
    ) -> bool {
        if self.backdrop_cached(key) {
            return true;
        }
        if !self.active() {
            return false;
        }
        let done = quarter(renderer, size, 0).and_then(|kept| {
            let frosted = self.frost(renderer, framebuffer, size, sigma, Some(kept))?;
            self.backdrop[key.deck as usize] = Some((key, frosted));
            // Nothing was painted, so the framebuffer isn't bound again yet.
            rebind(renderer, framebuffer, size)
        });
        self.settle(renderer, framebuffer, size, done);
        self.backdrop_cached(key)
    }

    /// Skia draws into whatever is bound, so a failed pass must not leave a
    /// scratch texture there.
    fn settle(
        &mut self,
        renderer: &mut GlesRenderer,
        framebuffer: &mut Target<'_>,
        size: Size<i32, Physical>,
        done: Result<(), GlesError>,
    ) {
        if let Err(e) = done {
            self.fail(&e);
            let _ = rebind(renderer, framebuffer, size);
        }
    }

    /// The framebuffer frosted at quarter size, into `into` or the pyramid's
    /// top. Leaves a scratch texture bound.
    fn frost(
        &mut self,
        renderer: &mut GlesRenderer,
        framebuffer: &mut Target<'_>,
        size: Size<i32, Physical>,
        sigma: f32,
        into: Option<GlesTexture>,
    ) -> Result<GlesTexture, GlesError> {
        if self.levels.as_ref().is_none_or(|(s, _)| *s != size) {
            let levels = (0..=MAX_LEVELS)
                .map(|i| quarter(renderer, size, i))
                .collect::<Result<_, _>>()?;
            self.levels = Some((size, levels));
        }
        // Clones are handles; they let one level be read while the next is bound.
        let mut levels = self.levels.as_ref().unwrap().1.clone();
        let programs = self
            .programs
            .as_ref()
            .ok_or(GlesError::ShaderCompileError)?;
        let (n, offset) = kawase(sigma);

        {
            let top = levels[0].size();
            let mut to = renderer.bind(&mut levels[0])?;
            let mut frame = renderer.render(framebuffer, size, Transform::Normal)?;
            let _sync = frame.blit_to(
                &mut to,
                Rectangle::from_size(size),
                Rectangle::from_size((top.w, top.h).into()),
                TextureFilter::Linear,
            )?;
            let _sync = frame.finish()?;
        }
        for i in 0..n {
            let (src, dst) = levels.split_at_mut(i + 1);
            pass(renderer, &programs.down, &src[i], &mut dst[0], offset)?;
        }
        for i in (1..n).rev() {
            let (dst, src) = levels.split_at_mut(i + 1);
            pass(renderer, &programs.up, &src[0], &mut dst[i], offset)?;
        }
        let mut out = into.unwrap_or_else(|| levels[0].clone());
        pass(renderer, &programs.up, &levels[1], &mut out, offset)?;
        Ok(out)
    }

    /// The fan's shadow on the card's left, kept off the card itself: apps
    /// are often translucent. Before the card, in its frame; `left` is the
    /// view's left as a unit vector there.
    pub fn card_shadow(&self, frame: &mut GlesFrame<'_, '_>, card: &CardDecor, left: (f32, f32)) {
        // The card's width as the view sees it.
        let across = card.w * left.0.abs() + card.h * left.1.abs();
        let sigma = (across * SHADOW_SIGMA_FRAC).max(1.0);
        let dx = across * SHADOW_DX_FRAC;
        // A blurred edge is an erf; a ramp of two sigma either way is close.
        let soft = 2.0 * sigma;
        let margin = dx + soft;
        self.rrect(
            frame,
            (card.x, card.y, card.w, card.h),
            card.radius,
            margin,
            [margin + left.0 * dx, margin + left.1 * dx, card.w, card.h],
            (soft, true),
            SHADOW_ALPHA * card.alpha,
        );
    }

    /// A floating panel's shadow: all round it and dropped a little, kept off
    /// the panel itself. Before the panel, in its frame. `scale` is `dpi`.
    pub fn panel_shadow(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        (x, y, w, h): (f32, f32, f32, f32),
        radius: f32,
        scale: f32,
        alpha: f32,
    ) {
        use sc_config::style::pip::{SHADOW_ALPHA, SHADOW_DY, SHADOW_SIGMA};
        let soft = 2.0 * SHADOW_SIGMA * scale;
        let dy = SHADOW_DY * scale;
        let margin = soft + dy;
        self.rrect(
            frame,
            (x, y, w, h),
            radius,
            margin,
            [margin, margin + dy, w, h],
            (soft, true),
            SHADOW_ALPHA * alpha,
        );
    }

    /// The depth scrim over the card. After the card, in its frame.
    pub fn card_dim(&self, frame: &mut GlesFrame<'_, '_>, card: &CardDecor) {
        // The card mask's own ramp, so the two edges coincide.
        let soft = (card.w.min(card.h) * 0.004).max(0.5);
        self.rrect(
            frame,
            (card.x, card.y, card.w, card.h),
            card.radius,
            0.0,
            [0.0, 0.0, card.w, card.h],
            (soft, false),
            card.dim * card.alpha,
        );
    }

    /// `rect` is local to the card's area grown by `margin`.
    #[allow(clippy::too_many_arguments)]
    fn rrect(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        (x, y, w, h): (f32, f32, f32, f32),
        radius: f32,
        margin: f32,
        rect: [f32; 4],
        (soft, cut): (f32, bool),
        alpha: f32,
    ) {
        let Some(programs) = &self.programs else {
            return;
        };
        if alpha <= 0.0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        // Whole px, so the local coordinates stay exact.
        let (x0, y0) = ((x - margin).floor(), (y - margin).floor());
        let (x1, y1) = ((x + w + margin).ceil(), (y + h + margin).ceil());
        let (ox, oy) = (x - margin - x0, y - margin - y0);
        let shifted = |r: [f32; 4]| [r[0] + ox, r[1] + oy, r[2], r[3]];
        let area: Rect = Rectangle::new(
            (x0 as i32, y0 as i32).into(),
            ((x1 - x0) as i32, (y1 - y0) as i32).into(),
        );
        let drawn = frame.render_pixel_shader_to(
            &programs.rrect,
            Rectangle::from_size((area.size.w as f64, area.size.h as f64).into()),
            area,
            (area.size.w, area.size.h).into(),
            None,
            alpha.min(1.0),
            &[
                Uniform::new("rect", shifted(rect)),
                Uniform::new("hole", shifted([margin, margin, w, h])),
                Uniform::new("radius", radius),
                Uniform::new("soft", soft),
                Uniform::new("cut", if cut { 1.0 } else { 0.0 }),
            ],
        );
        if let Err(e) = drawn {
            warn!(?e, "gles fx: card decor failed");
        }
    }
}

/// A scratch texture `4 << level` times smaller than the framebuffer.
fn quarter(
    renderer: &mut GlesRenderer,
    size: Size<i32, Physical>,
    level: usize,
) -> Result<GlesTexture, GlesError> {
    let side = |v: i32| (v >> (2 + level)).max(1);
    Offscreen::<GlesTexture>::create_buffer(
        renderer,
        Fourcc::Abgr8888,
        (side(size.w), side(size.h)).into(),
    )
}

/// One kawase pass of all of `src` over all of `dst`.
fn pass(
    renderer: &mut GlesRenderer,
    program: &GlesTexProgram,
    src: &GlesTexture,
    dst: &mut GlesTexture,
    offset: f32,
) -> Result<(), GlesError> {
    let (from, to) = (src.size(), dst.size());
    let area: Rect = Rectangle::from_size((to.w, to.h).into());
    let mut target = renderer.bind(dst)?;
    let mut frame = renderer.render(&mut target, area.size, Transform::Normal)?;
    frame.render_texture_from_to(
        src,
        Rectangle::from_size((from.w as f64, from.h as f64).into()),
        area,
        &[area],
        &[area],
        Transform::Normal,
        1.0,
        Some(program),
        &[
            Uniform::new("half_pixel", [0.5 / from.w as f32, 0.5 / from.h as f32]),
            Uniform::new("offset", offset),
        ],
    )?;
    let _sync = frame.finish()?;
    Ok(())
}

/// Stretch `frosted` over the framebuffer, drawing only `region`.
fn paint(
    renderer: &mut GlesRenderer,
    framebuffer: &mut Target<'_>,
    size: Size<i32, Physical>,
    frosted: &GlesTexture,
    region: &[Rect],
    alpha: f32,
) -> Result<(), GlesError> {
    let from = frosted.size();
    let mut frame = renderer.render(framebuffer, size, Transform::Normal)?;
    frame.render_texture_from_to(
        frosted,
        Rectangle::from_size((from.w as f64, from.h as f64).into()),
        Rectangle::from_size(size),
        region,
        // Opaque regions skip the blend.
        if alpha >= 1.0 { region } else { &[] },
        Transform::Normal,
        alpha,
        None,
        &[],
    )?;
    let _sync = frame.finish()?;
    Ok(())
}

fn rebind(
    renderer: &mut GlesRenderer,
    framebuffer: &mut Target<'_>,
    size: Size<i32, Physical>,
) -> Result<(), GlesError> {
    let frame = renderer.render(framebuffer, size, Transform::Normal)?;
    let _sync = frame.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32, add: bool) -> BlurRect {
        BlurRect { x, y, w, h, add }
    }

    fn area(region: &[Rect]) -> i32 {
        region.iter().map(|r| r.size.w * r.size.h).sum()
    }

    fn same(r: &BlurRect) -> [f32; 4] {
        [r.x, r.y, r.w, r.h]
    }

    #[test]
    fn a_region_is_its_additive_rects_less_the_subtractive_ones() {
        let rects = [
            rect(0.0, 0.0, 100.0, 40.0, true),
            rect(10.0, 10.0, 20.0, 20.0, false),
        ];
        let region = clip_region(&rects, same);
        assert_eq!(area(&region), 100 * 40 - 20 * 20);
        let hole: Rect = Rectangle::new((10, 10).into(), (20, 20).into());
        assert!(region.iter().all(|r| !r.overlaps(hole)));
    }

    #[test]
    fn a_region_without_an_additive_rect_is_empty() {
        let rects = [rect(10.0, 10.0, 20.0, 20.0, false)];
        assert!(clip_region(&rects, same).is_empty());
    }

    #[test]
    fn a_region_goes_through_the_callers_mapping() {
        let rects = [rect(0.0, 0.0, 10.0, 10.0, true)];
        let region = clip_region(&rects, |r| [r.x + 5.0, 90.0 - r.h, r.w, r.h]);
        assert_eq!(
            region,
            vec![Rectangle::new((5, 80).into(), (10, 10).into())]
        );
    }

    #[test]
    fn a_stronger_blur_never_gets_a_shallower_pyramid() {
        let mut last = 0;
        for sigma in 1..120 {
            let (n, offset) = kawase(sigma as f32);
            assert!(n >= last && (1..=MAX_LEVELS).contains(&n));
            assert!((0.0..=2.5).contains(&offset));
            last = n;
        }
    }
}
