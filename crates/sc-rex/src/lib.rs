//! A client for Rex servers: the control connection, a block's data stream,
//! and the messages Rex puts inside a terminal stream.
//!
//! Written from the protocol document every server serves at `/llms.txt`
//! (API revision 31). Payloads stay `serde_json::Value`: the server ignores
//! fields it doesn't know and so do we.

#![forbid(unsafe_code)]

pub mod input;
mod io;
pub mod proto;
pub mod term;

pub use io::{Control, Data, Error};
