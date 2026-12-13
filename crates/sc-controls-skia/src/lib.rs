//! A drawer in Skia: [`drawer`] paints what `sc-controls-shell` laid out,
//! [`clock`] the clock's, and [`icons`] draws the rail icons that open one.
//! Everything is in logical px; `scale` makes them physical.

#![forbid(unsafe_code)]

mod clock;
mod drawer;
pub mod icons;
mod text;
mod theme;

pub use clock::clock;
pub use drawer::drawer;
pub use text::Fonts;
pub use theme::{Ink, Theme};
