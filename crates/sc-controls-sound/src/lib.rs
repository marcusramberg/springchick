//! The Sound tool: the volume, the outputs and inputs, which of them is the
//! default, the apps playing now and whether anything is recording.
//!
//! [`watch`] is all of it: it streams the [`Model`] and its [`Handle`] takes
//! a shell's messages. Under it [`Tool`] has no PipeWire in it: it is fed
//! what PipeWire says as a [`Snapshot`], made from `pw-dump --monitor`'s
//! objects by [`Dump`], and answers with the [`Call`]s to make with `wpctl`.
//! Volumes are WirePlumber's, on the cubic scale `wpctl` and pavucontrol
//! show.

#![forbid(unsafe_code)]

mod dump;
mod net;
mod tool;
#[cfg(feature = "pw")]
mod watch;

use sc_controls_model::Tone;
use serde::{Deserialize, Serialize};

pub use dump::{batches, Dump, Lines};
pub use net::{snapshot, Device, Mode, Place, Snapshot, Stream};
pub use tool::{queue, step, Call, Event, Tool};
#[cfg(feature = "pw")]
pub use watch::{watch, Handle};

/// The tool's id, and its socket's name in the runtime directory.
pub const ID: &str = "org.springchick.sound";
pub const SOCKET: &str = "sound.sock";

/// The drawer, and the rail icon that opens it: none while PipeWire isn't
/// running.
pub type Model = sc_controls_model::Model<Option<Icon>>;

/// The rail icon's state: the default output's volume.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Icon {
    /// 1 is 100%, and another app can set it past that.
    pub volume: f32,
    pub muted: bool,
    /// The square at the speaker's back: amber past 100%, red when a change
    /// came to nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Tone>,
}
