//! The Bluetooth tool: the devices paired with this computer and those in
//! range, and connecting, disconnecting, pairing, forgetting, scanning and
//! the adapter's switch. While it runs it is BlueZ's pairing agent, so a
//! device asking to pair is asked about in the drawer.
//!
//! [`watch`] is all of it: it streams the [`Model`] and its [`Handle`] takes
//! a shell's messages. Under it [`Tool`] has no bus in it: it is fed what
//! BlueZ says as a [`Snapshot`] and [`Event`]s, and answers with the
//! [`Call`]s to make.

#![forbid(unsafe_code)]

#[cfg(feature = "bluez")]
mod agent;
#[cfg(feature = "bluez")]
mod bluez;
mod device;
#[cfg(feature = "bluez")]
mod notify;
mod tool;
#[cfg(feature = "bluez")]
mod watch;

use sc_controls_model::Tone;
use serde::{Deserialize, Serialize};

pub use device::{clean, kind, Absent, Blocked, Device, Snapshot};
pub use tool::{escape, Ask, Call, Event, Failure, Notice, Op, Reply, Tool, NOT_ALLOWED};
#[cfg(feature = "bluez")]
pub use watch::{watch, Handle};

/// The tool's id, and its socket's name in the runtime directory.
pub const ID: &str = "org.springchick.bluetooth";
pub const SOCKET: &str = "bluetooth.sock";

/// The drawer, and the rail icon that opens it.
pub type Model = sc_controls_model::Model<Icon>;

/// The rune on the rail. It has no hub for a status square, so the status
/// colours the whole of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Icon {
    pub state: State,
    /// Blue while a connect or pair is under way, amber while something is
    /// asked or a battery is low, red when one failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Tone>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    #[default]
    Off,
    /// On, with nothing connected.
    Idle,
    Connected,
}

impl Icon {
    pub(crate) fn new(state: State) -> Self {
        Icon {
            state,
            status: None,
        }
    }
}
