//! The way between a machine's windows and the profile's proxy.
//!
//! The proxy answers with TLS under a certificate of its own, which signs
//! nothing and answers for no site. A client knows that certificate's
//! [`Pin`] before it connects, from where it has the token, and says the
//! token only inside a connection that certificate answered: whatever else
//! listens on the port is sent a TLS greeting and nothing more.
//!
//! The engine is never given the token. It speaks plain HTTP to a
//! [`Relay`] the profile's host runs on this machine's loopback, with a
//! secret that is only that relay's, and the relay carries each connection
//! to the proxy.

#![forbid(unsafe_code)]

mod client;
mod greet;
mod pin;
mod relay;
#[cfg(any(feature = "server", test))]
pub mod server;

pub use client::{Closed, Stream, Way};
pub use greet::{basic, greeted, greeting, window_ok, GREETING_MOST};
pub use pin::Pin;
pub use relay::Relay;

/// 64 lowercase hex digits, as the proxy keeps its token and its pin.
pub fn hex64(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Whether two secrets are the same, in a time that does not say where
/// they differ.
pub(crate) fn same(a: &str, b: &str) -> bool {
    aws_lc_rs::constant_time::verify_slices_are_equal(a.as_bytes(), b.as_bytes()).is_ok()
}

#[cfg(test)]
mod tests;
