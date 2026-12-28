//! springchick: a phone shell compositor on smithay.

mod arrange;
mod backend;
mod background_effect;
mod bar_hint;
mod blank;
mod capture;
mod catalog_watch;
mod clock;
mod columns;
mod content_type;
mod cpu_boost;
mod debug_input;
mod drawer;
mod drm_backend;
mod flip;
mod foot;
mod foreign_toplevel;
mod frame;
mod frame_stats;
mod gamma_control;
mod gles_fx;
mod gpu_boost;
mod handlers;
mod icon_menu;
mod idle_inhibit;
mod idle_notify;
mod input_common;
mod input_dispatch;
mod kbd_switch;
mod kept;
mod keybinds;
mod launcher;
mod layer_shell;
mod library;
mod media;
mod minimap;
mod mirror;
mod notices;
mod omnibar;
mod omnibar_draw;
mod opening;
mod osd;
mod output_management;
mod output_power;
mod output_scale;
mod pacing;
mod pip;
mod popups;
mod presentation;
mod provenance;
mod rail_status;
mod recents;
mod record;
mod region_select;
mod render;
mod render_scale;
mod resources;
mod rex;
mod rex_blocks;
mod rex_draw;
mod rex_hosts;
mod rex_page;
mod rex_view;
mod rex_watch;
mod rotation;
mod shortcuts_inhibit;
pub use sc_ui::scene;
mod screenshot;
mod sensor;
mod session;
mod session_lock;
mod skia_gl;
mod sleep;
mod state;
use sc_ui::switcher;
mod switcher_input;
mod term_link;
mod toplevel;
mod touch;
mod touch_viz;
mod trust;
mod uclamp;
pub use sc_ui::ui_state;
mod wallpaper;
mod web;
mod web_draw;
mod winit_backend;
mod wlr_screencopy;
mod workspaces;

pub(crate) use arrange::{DragItem, IconPress};
pub(crate) use session::{accept_client, create_display, publish_wayland_display};
pub(crate) use state::{AppToplevel, FramePrep, State};

use tracing::info;

fn main() -> std::process::ExitCode {
    // Handled before tracing so a command's stdout stays clean.
    let version = env!("CARGO_PKG_VERSION");
    match sc_cli::parse(version) {
        sc_cli::Invocation::Compositor => {}
        sc_cli::Invocation::Send(line) => return sc_cli::send(&line),
        sc_cli::Invocation::Mcp => return sc_cli::mcp::serve(version),
    }

    init_tracing();
    match backend::BackendKind::from_env() {
        backend::BackendKind::Winit => {
            info!("springchick M4 — winit dev backend");
            winit_backend::run_winit();
        }
        backend::BackendKind::Drm => {
            info!("springchick M4 — DRM device backend");
            drm_backend::run_drm();
        }
    }
    std::process::ExitCode::SUCCESS
}

fn init_tracing() {
    use tracing_subscriber::{fmt, EnvFilter};
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = fmt().with_env_filter(filter).try_init();
}
