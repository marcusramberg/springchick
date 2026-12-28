//! A client for Rex servers: the control connection, a block's data stream,
//! and the messages Rex puts inside a terminal stream.
//!
//! Written from the protocol document every server serves at `/llms.txt`
//! ([`proto::API_REVISION`]). Payloads stay `serde_json::Value`: the server
//! ignores fields it doesn't know and so do we.

#![forbid(unsafe_code)]

pub mod bytes;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
pub mod hosts;
mod io;
pub mod link;
pub mod open;
pub mod page;
pub mod place;
pub mod ports;
pub mod probe;
pub mod program;
pub mod proto;
pub mod sessions;
pub mod tailnet;
pub mod term;
pub mod term_sock;
pub mod transfer;
mod transport;
pub mod verbs;
pub mod view;
pub mod watch;
pub mod wayland;

pub use io::{Control, Data, Error};
pub use transport::{connect, https, remote, Hangup, Link, Transport};

/// The local server's socket: `REX_SERVER` when a Rex terminal set it, else
/// where a server puts it by default.
pub fn local_socket() -> Option<std::path::PathBuf> {
    match std::env::var("REX_SERVER") {
        Ok(server) => Some(server.strip_prefix("unix://").unwrap_or(&server).into()),
        Err(_) => Some(sc_env::runtime_dir(std::env::var_os)?.join("rex/server.sock")),
    }
}
