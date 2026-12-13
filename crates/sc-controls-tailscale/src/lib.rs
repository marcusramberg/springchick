//! The Tailscale tool: the tailnet's devices, an exit node, logging in and
//! out, and the switch.
//!
//! [`watch`] is all of it: it streams the [`Model`] and its [`Handle`] takes
//! a shell's messages. Under it [`Tool`] has no socket in it: it is fed what
//! tailscaled says as a [`Daemon`] and [`Event`]s, and answers with the
//! [`Call`]s to make.

#![forbid(unsafe_code)]

#[cfg(feature = "local")]
mod local;
mod net;
mod tool;
#[cfg(feature = "local")]
mod watch;

use serde::{Deserialize, Serialize};

pub use net::{Account, Backend, Path, Peer, Place, Snapshot};
pub use tool::{Call, Daemon, Event, Tool, NOT_ALLOWED};
#[cfg(feature = "local")]
pub use watch::{watch, watch_at, Handle, TAILSCALED};

/// The tool's id, and its socket's name in the runtime directory.
pub const ID: &str = "org.springchick.tailscale";
pub const SOCKET: &str = "tailscale.sock";

/// The drawer, and the rail icon that opens it: none while there is no
/// tailscaled to ask.
pub type Model = sc_controls_model::Model<Option<Icon>>;

/// The rail icon's state, in the status icons' words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Icon {
    pub state: State,
    /// Traffic goes out through another machine.
    #[serde(
        default,
        rename = "exitNode",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub exit_node: bool,
    /// The dot at the top of the T, whatever the state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Alert>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    Off,
    Starting,
    /// Logged out, or waiting for an admin's approval.
    NeedsLogin,
    Running,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Alert {
    /// Amber: the exit node is offline, or tailscaled has a warning.
    Attention,
    /// Red: something asked for was refused.
    Failed,
}
