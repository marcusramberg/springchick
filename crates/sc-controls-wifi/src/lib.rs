//! The Wi-Fi tool: the networks in range, and connecting, disconnecting,
//! forgetting, scanning and the radio's switch.

#![forbid(unsafe_code)]

#[cfg(feature = "nm")]
mod agent;
mod net;
#[cfg(feature = "nm")]
mod nm;
mod tool;
#[cfg(feature = "nm")]
mod watch;

use sc_controls_model::Tone;
use serde::{Deserialize, Serialize};

pub use net::{id, name, AccessPoint, Security, Snapshot};
pub use tool::{Call, Event, Tool, NOT_ALLOWED};
#[cfg(feature = "nm")]
pub use watch::{watch, Handle};

/// The tool's id, and its socket's name in the runtime directory.
pub const ID: &str = "org.springchick.wifi";
pub const SOCKET: &str = "wifi.sock";

/// The drawer, and the rail icon that opens it.
pub type Model = sc_controls_model::Model<Icon>;

/// The rail icon's state, in the status icons' words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Icon {
    pub state: State,
    /// 0 to 100, when connected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strength: Option<u8>,
    /// False with no internet, or a sign-in page in the way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub online: Option<bool>,
    /// The square at the hub, whatever the state: amber while a password
    /// is asked for, red once a connect has failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Tone>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Off,
    Searching,
    Connecting,
    Connected,
    Hotspot,
}

impl Icon {
    pub(crate) fn new(state: State) -> Self {
        Icon {
            state,
            strength: None,
            online: None,
            status: None,
        }
    }
}
