#![forbid(unsafe_code)]
pub mod catalog;
pub mod folders;
pub mod matcher;
pub mod mime;
pub use catalog::{
    is_bare_terminal, launch_command, open_url_command, parse_desktop, parse_desktop_in,
    parse_exec, parse_exec_with, scan_apps, terminal_app_command, AppEntry, DesktopEnv,
    ExecContext, LaunchCommand,
};
pub use folders::{folder_for, folders, Folder};
pub use matcher::{matches, scored, Match};
pub use mime::defaults_for;
