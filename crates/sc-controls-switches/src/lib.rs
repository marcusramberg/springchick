//! The Switches tool: what a phone turns on and off that has no drawer of
//! its own. Airplane mode, mobile data and the hotspot; the torch, rotation
//! lock, silence and dark mode. A switch the machine has nothing behind is
//! left out. [`watch`] runs it; under it [`Tool`] is the state machine,
//! with no bus in it.

#![forbid(unsafe_code)]

mod tool;
#[cfg(feature = "service")]
mod watch;

use serde::{Deserialize, Serialize};

pub use tool::{Call, Event, Snapshot, Switch, Tool};
#[cfg(feature = "service")]
pub use watch::{watch, Handle};

/// The tool's id, and its socket's name in the runtime directory.
pub const ID: &str = "org.springchick.switches";
pub const SOCKET: &str = "switches.sock";

/// The drawer, and the rail icon that opens it: none while there is
/// nothing to switch.
pub type Model = sc_controls_model::Model<Option<Icon>>;

/// The rail icon, which has no states.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Icon {}
