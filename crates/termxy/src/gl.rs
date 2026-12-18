//! One EGL context and one Skia context for every window.
#![allow(unsafe_code)]

use std::ffi::c_void;

use khronos_egl as egl;
use skia_safe::gpu::gl::{Format, FramebufferInfo, Interface};
use skia_safe::gpu::{
    DirectContext, SurfaceOrigin, backend_render_targets, direct_contexts, surfaces,
};
use skia_safe::{ColorType, Surface};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Proxy};
use wayland_egl::WlEglSurface;

type Egl = egl::DynamicInstance<egl::EGL1_4>;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Glyphs and images kept on the GPU, for all windows together.
const CACHE_BYTES: usize = 64 * 1024 * 1024;

pub struct Gl {
    egl: Egl,
    display: egl::Display,
    config: egl::Config,
    context: egl::Context,
    skia: DirectContext,
}

pub struct Target {
    surface: egl::Surface,
    skia: Option<Surface>,
    window: WlEglSurface,
    size: (i32, i32),
}

impl Gl {
    pub fn new(conn: &Connection) -> Result<Gl> {
        // SAFETY: loading the system's libEGL runs only its own initialisers.
        let egl = unsafe { Egl::load_required() }?;
        // SAFETY: the pointer is the live connection's, which outlives this.
        let display = unsafe { egl.get_display(conn.backend().display_ptr().cast()) }
            .ok_or("no EGL display")?;
        egl.initialize(display)?;
        egl.bind_api(egl::OPENGL_ES_API)?;
        let wanted = [
            egl::SURFACE_TYPE,
            egl::WINDOW_BIT,
            egl::RENDERABLE_TYPE,
            egl::OPENGL_ES2_BIT,
            egl::RED_SIZE,
            8,
            egl::GREEN_SIZE,
            8,
            egl::BLUE_SIZE,
            8,
            egl::ALPHA_SIZE,
            8,
            egl::NONE,
        ];
        let config = egl
            .choose_first_config(display, &wanted)?
            .ok_or("no EGL config with alpha")?;
        let version = [egl::CONTEXT_CLIENT_VERSION, 2, egl::NONE];
        let context = egl.create_context(display, config, None, &version)?;
        // Needs EGL_KHR_surfaceless_context, which Mesa has.
        egl.make_current(display, None, None, Some(context))?;
        let interface = Interface::new_load_with(|name| {
            egl.get_proc_address(name)
                .map_or(std::ptr::null(), |f| f as *const c_void)
        })
        .ok_or("no GL interface")?;
        let mut skia = direct_contexts::make_gl(interface, None).ok_or("no Skia GL context")?;
        skia.set_resource_cache_limit(CACHE_BYTES);
        Ok(Gl {
            egl,
            display,
            config,
            context,
            skia,
        })
    }

    pub fn target(&self, surface: &WlSurface, size: (i32, i32)) -> Result<Target> {
        let window = WlEglSurface::new(surface.id(), size.0, size.1)?;
        // SAFETY: the native window lives in the `Target` beside the surface,
        // which is destroyed first.
        let surface = unsafe {
            self.egl.create_window_surface(
                self.display,
                self.config,
                window.ptr() as egl::NativeWindowType,
                None,
            )
        }?;
        Ok(Target {
            surface,
            skia: None,
            window,
            size,
        })
    }

    pub fn destroy(&mut self, mut target: Target) {
        target.skia = None;
        let _ = self
            .egl
            .make_current(self.display, None, None, Some(self.context));
        let _ = self.egl.destroy_surface(self.display, target.surface);
    }

    /// Draws a frame and commits it. Whatever else the commit is to carry must
    /// be requested before.
    pub fn draw(
        &mut self,
        target: &mut Target,
        size: (i32, i32),
        draw: impl FnOnce(&skia_safe::Canvas),
    ) -> Result<()> {
        if size != target.size {
            target.skia = None;
            target.window.resize(size.0, size.1, 0, 0);
            target.size = size;
        }
        self.egl.make_current(
            self.display,
            Some(target.surface),
            Some(target.surface),
            Some(self.context),
        )?;
        // The compositor's frame callbacks set the pace.
        self.egl.swap_interval(self.display, 0)?;
        if target.skia.is_none() {
            let info = FramebufferInfo {
                fboid: 0,
                format: Format::RGBA8.into(),
                ..Default::default()
            };
            let render = backend_render_targets::make_gl(size, None, 0, info);
            target.skia = surfaces::wrap_backend_render_target(
                &mut self.skia,
                &render,
                SurfaceOrigin::BottomLeft,
                ColorType::RGBA8888,
                None,
                None,
            );
        }
        let surface = target.skia.as_mut().ok_or("no Skia surface")?;
        draw(surface.canvas());
        let _ = self.skia.flush_and_submit();
        self.egl.swap_buffers(self.display, target.surface)?;
        Ok(())
    }

    /// Gives back what hasn't been drawn with for a while.
    pub fn clean(&mut self, unused: std::time::Duration) {
        self.skia.perform_deferred_cleanup(unused, None);
    }
}
