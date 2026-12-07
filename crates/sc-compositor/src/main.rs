//! springchick: a phone shell compositor on smithay.

mod arrange;
mod backend;
mod background_effect;
mod bar_hint;
mod blank;
mod capture;
mod catalog_watch;
mod columns;
mod complete;
mod content_type;
mod cpu_boost;
mod debug_input;
mod drm_backend;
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
mod ipc;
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
mod osd;
mod output_power;
mod pacing;
mod pip;
mod popups;
mod presentation;
mod provenance;
mod record;
mod region_select;
mod render;
mod resources;
mod rotation;
pub mod scene;
mod screenshot;
mod sensor;
mod session;
mod session_lock;
mod skia_gl;
mod sleep;
mod state;
mod switcher;
mod switcher_input;
mod toplevel;
mod touch;
mod touch_viz;
mod uclamp;
pub mod ui_state;
mod wallpaper;
mod winit_backend;
mod wlr_screencopy;
mod workspaces;

pub(crate) use arrange::{DragItem, IconPress};
pub(crate) use session::{accept_client, create_display, publish_wayland_display};
pub(crate) use state::{AppToplevel, FramePrep, State};

use tracing::info;

const USAGE: &str = "\
usage: springchick                          start the compositor
       springchick ipc <command> [args...]  drive a running compositor
       springchick --version | --help

SPRINGCHICK_BACKEND=drm selects the DRM backend; the default is a nested winit window.";

fn main() -> std::process::ExitCode {
    // Handled before tracing so the ipc client's stdout stays clean.
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        None => {}
        Some("--version" | "-V") => {
            println!("springchick {}", env!("CARGO_PKG_VERSION"));
            return std::process::ExitCode::SUCCESS;
        }
        Some("--help" | "-h") => {
            println!("{USAGE}");
            return std::process::ExitCode::SUCCESS;
        }
        Some("ipc") => return ipc::run_client(&args[2..]),
        Some("complete") => {
            complete::run(&args[2..]);
            return std::process::ExitCode::SUCCESS;
        }
        Some(other) => {
            eprintln!("springchick: unknown argument '{other}'\n\n{USAGE}");
            return std::process::ExitCode::from(2);
        }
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
