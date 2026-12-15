//! The Battery tool: the charge and its last day, the power profile, and
//! keeping the computer awake. [`watch`] runs it; under it [`Tool`] is the
//! state machine, with no bus in it.

#![forbid(unsafe_code)]

#[cfg(feature = "bus")]
mod bus;
mod net;
mod tool;
#[cfg(feature = "bus")]
mod watch;

use serde::{Deserialize, Serialize};

pub use net::{
    history, Battery, Critical, Health, Hold, Inhibitor, Profiles, Reading, Snapshot, CHARGING,
    DISCHARGING, FULL, PENDING, UNKNOWN,
};
pub use tool::{Call, Event, Tool};
#[cfg(feature = "bus")]
pub use watch::{watch, Handle};

/// The tool's id, and its socket's name in the runtime directory.
pub const ID: &str = "org.springchick.battery";
pub const SOCKET: &str = "battery.sock";

/// The drawer, and the rail icon that opens it: none while there is no
/// battery, or no UPower to ask about one.
pub type Model = sc_controls_model::Model<Option<Icon>>;

/// The rail icon's state, in the status icons' words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Icon {
    /// 0 to 100: a ninth of it to each dot of the grid.
    pub percent: u8,
    pub state: State,
    /// The computer is being kept awake from here: a dot each side of the
    /// one that carries the state.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awake: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Discharging,
    Charging,
    /// Plugged in and not charging: full, or held back from it.
    Plugged,
}
