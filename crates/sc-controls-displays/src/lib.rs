//! The Displays tool: which screens are on, the main screen's scale, and
//! the built-in brightness. springchick mirrors, so every screen that is on
//! shows the same picture and the drawer only chooses which ones are on.
//! A switch waits [`KEEP_SECS`] to be kept and otherwise goes back, so a
//! choice that leaves you looking at a dark screen undoes itself.
//!
//! [`watch`] is all of it: it streams the [`Model`] and its [`Handle`] takes
//! a shell's messages. Under it [`Tool`] has no Wayland or D-Bus in it: it
//! is fed the screens the compositor's wlr-output-management reports and
//! the backlight's value, and answers with the [`Call`]s to make.

#![forbid(unsafe_code)]

mod tool;
#[cfg(feature = "service")]
mod watch;
#[cfg(feature = "service")]
mod wlr;

use sc_controls_model::Tone;
use serde::{Deserialize, Serialize};

pub use sc_heads::Mode;
pub use tool::{Call, Event, Screen, Tool, KEEP_SECS};
#[cfg(feature = "service")]
pub use watch::{watch, Handle};
#[cfg(feature = "service")]
pub use wlr::sockets;

/// The tool's id, and its socket's name in the runtime directory.
pub const ID: &str = "org.springchick.displays";
pub const SOCKET: &str = "displays.sock";

/// The drawer, and the rail icon that opens it: none while there is
/// nothing to change.
pub type Model = sc_controls_model::Model<Option<Icon>>;

/// The rail icon's state: a screen on its stand.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Icon {
    /// Lit while an external screen is on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub external: bool,
    /// On the stand's neck: a switch waiting to be kept, or one that
    /// failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Tone>,
}
