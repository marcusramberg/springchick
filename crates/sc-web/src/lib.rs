//! Web blocks: a terminal block's server shown in a browser window of its
//! own, through a Rex forward to that block. Pure: which port, the commands
//! to run, the band over the window, and what is open ([`life`]).

#![forbid(unsafe_code)]

pub mod band;
pub mod browser;
pub mod forward;
pub mod life;
