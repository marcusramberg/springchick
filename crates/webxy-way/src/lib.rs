#![forbid(unsafe_code)]

mod client;
pub mod device;
mod greet;
mod pin;
pub mod private;
mod relay;
pub mod remote;
#[cfg(any(feature = "server", test))]
pub mod server;
mod token;

pub use client::{Closed, Stream, Way};
pub use greet::{basic, greeted, greeting, window_ok, GREETING_MOST};
pub use pin::Pin;
pub use relay::Relay;
pub use token::{hash, seal, secret};

pub use webxy_state::hex64;

pub(crate) fn same(a: &str, b: &str) -> bool {
    aws_lc_rs::constant_time::verify_slices_are_equal(a.as_bytes(), b.as_bytes()).is_ok()
}

#[cfg(test)]
mod tests;
