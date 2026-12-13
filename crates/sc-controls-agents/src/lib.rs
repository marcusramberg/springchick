//! The Agents tool: every coding agent in a Rex terminal of a session the
//! shell has attached, here or on another machine, those that need you
//! first. A switcher: Enter goes to the agent's terminal.
//!
//! [`watch`] is all of it: it streams the [`Model`] and its [`Handle`] takes
//! what the shell says. Under it [`Tool`] has no socket in it: it is fed
//! what each Rex server says and answers with the model.

#![forbid(unsafe_code)]

#[cfg(feature = "rex")]
mod rex;
mod tool;
#[cfg(feature = "rex")]
mod watch;

use sc_controls_model::Tone;
use serde::{Deserialize, Serialize};

pub use tool::{local_server, Block, Record, Snapshot, Tool};
#[cfg(feature = "rex")]
pub use watch::{watch, Handle};

/// The tool's id, and its socket's name in the runtime directory.
pub const ID: &str = "org.springchick.agents";
pub const SOCKET: &str = "agents.sock";

/// The programs that are agents, by the `app` they report. Others, such as
/// `cargo`, are never listed, whatever they report.
pub const APPS: [&str; 5] = ["claude-code", "codex", "gemini-cli", "aider", "opencode"];

/// The drawer, and the robot on the rail: none while no agent is listed.
pub type Model = sc_controls_model::Model<Option<Icon>>;

/// The robot's antenna: the most serious state any listed agent is in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Icon {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Tone>,
}
