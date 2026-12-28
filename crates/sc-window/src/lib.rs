//! A window of its own with Skia on GL in it: hassmote's.

// glutin makes its context and its surface from a raw window handle.
#![deny(unsafe_code)]

use std::ffi::CString;
use std::num::NonZeroU32;

use glutin::config::ConfigTemplateBuilder;
use glutin::context::{ContextApi, ContextAttributesBuilder, PossiblyCurrentContext};
use glutin::display::GetGlDisplay;
use glutin::prelude::*;
use glutin::surface::{Surface as GlWindowSurface, SurfaceAttributesBuilder, WindowSurface};
use glutin_winit::DisplayBuilder;
use raw_window_handle::HasWindowHandle;
use skia_safe::gpu::gl::{Format, FramebufferInfo, Interface};
use skia_safe::gpu::SurfaceOrigin;
use skia_safe::gpu::{backend_render_targets, direct_contexts, surfaces, DirectContext};
use skia_safe::{Canvas, ColorType, Surface};
use winit::dpi::LogicalSize;
use winit::event_loop::ActiveEventLoop;
use winit::platform::startup_notify::{
    EventLoopExtStartupNotify, WindowAttributesExtStartupNotify,
};
use winit::platform::wayland::WindowAttributesExtWayland;
use winit::window::{Fullscreen, Window};

pub struct Attributes {
    pub title: &'static str,
    pub app_id: &'static str,
    /// In logical px, or over the whole panel.
    pub size: Option<(u32, u32)>,
}

/// Dropped from the top: Skia before its context, and the window, which the
/// GL surface is on, last.
pub struct Gfx {
    surface: Surface,
    skia: DirectContext,
    gl_surface: GlWindowSurface<WindowSurface>,
    context: PossiblyCurrentContext,
    pub window: Window,
    stencil: usize,
}

type Failed = Box<dyn std::error::Error>;

fn nonzero(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n.max(1)).unwrap()
}

/// Skia's surface on the window's own framebuffer.
fn surface(skia: &mut DirectContext, (w, h): (u32, u32), stencil: usize) -> Option<Surface> {
    let info = FramebufferInfo {
        fboid: 0,
        format: Format::RGBA8.into(),
        ..Default::default()
    };
    let size = (w.max(1) as i32, h.max(1) as i32);
    let target = backend_render_targets::make_gl(size, None, stencil, info);
    surfaces::wrap_backend_render_target(
        skia,
        &target,
        SurfaceOrigin::BottomLeft,
        ColorType::RGBA8888,
        None,
        None,
    )
}

impl Gfx {
    pub fn new(el: &ActiveEventLoop, wanted: Attributes) -> Result<Gfx, Failed> {
        let attrs = Window::default_attributes()
            .with_title(wanted.title)
            .with_name(wanted.app_id, wanted.app_id);
        let attrs = match wanted.size {
            Some((w, h)) => attrs.with_inner_size(LogicalSize::new(w, h)),
            None => attrs.with_fullscreen(Some(Fullscreen::Borderless(None))),
        };
        let attrs = match el.read_token_from_env() {
            Some(token) => attrs.with_activation_token(token),
            None => attrs,
        };
        let template = ConfigTemplateBuilder::new()
            .with_alpha_size(8)
            .with_stencil_size(8);
        // Skia antialiases by itself: the config with the fewest samples.
        let (window, config) = DisplayBuilder::new()
            .with_window_attributes(Some(attrs))
            .build(el, template, |configs| {
                configs
                    .min_by_key(|c| c.num_samples())
                    .expect("a GL config")
            })?;
        let window = window.ok_or("no window")?;
        let raw = window.window_handle()?.as_raw();
        let display = config.display();
        let gles = ContextAttributesBuilder::new()
            .with_context_api(ContextApi::Gles(None))
            .build(Some(raw));
        let gl = ContextAttributesBuilder::new()
            .with_context_api(ContextApi::OpenGl(None))
            .build(Some(raw));
        // SAFETY: `raw` is the handle of `window`, which `Gfx` drops last.
        #[allow(unsafe_code)]
        let context = unsafe {
            display
                .create_context(&config, &gles)
                .or_else(|_| display.create_context(&config, &gl))?
        };
        let size = window.inner_size();
        let attrs = SurfaceAttributesBuilder::<WindowSurface>::new().build(
            raw,
            nonzero(size.width),
            nonzero(size.height),
        );
        // SAFETY: as above.
        #[allow(unsafe_code)]
        let gl_surface = unsafe { display.create_window_surface(&config, &attrs)? };
        let context = context.make_current(&gl_surface)?;
        let interface = Interface::new_load_with(|name| {
            // Skia asks EGL for its display by this name, which no GL library has.
            if name == "eglGetCurrentDisplay" {
                return std::ptr::null();
            }
            display.get_proc_address(&CString::new(name).unwrap()) as *const _
        })
        .ok_or("no GL interface for Skia")?;
        let mut skia = direct_contexts::make_gl(interface, None).ok_or("no Skia context")?;
        let stencil = config.stencil_size() as usize;
        let surface =
            surface(&mut skia, (size.width, size.height), stencil).ok_or("no Skia surface")?;
        Ok(Gfx {
            surface,
            skia,
            gl_surface,
            context,
            window,
            stencil,
        })
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        self.gl_surface
            .resize(&self.context, nonzero(w), nonzero(h));
        if let Some(surface) = surface(&mut self.skia, (w, h), self.stencil) {
            self.surface = surface;
        }
    }

    /// The window's size in its own pixels.
    pub fn size(&self) -> (f32, f32) {
        (self.surface.width() as f32, self.surface.height() as f32)
    }

    /// A frame: what `paint` draws, on the screen.
    pub fn frame(&mut self, paint: impl FnOnce(&Canvas)) {
        paint(self.surface.canvas());
        let _ = self.skia.flush_and_submit();
        let _ = self.gl_surface.swap_buffers(&self.context);
    }
}
