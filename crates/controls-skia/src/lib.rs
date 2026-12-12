//! A drawer in Skia: [`drawer`] paints what `controls-shell` laid out, and
//! [`icons`] draws the rail icons that open one. Everything is in logical
//! px; `scale` makes them physical.

#![forbid(unsafe_code)]

mod drawer;
pub mod icons;
mod text;
mod theme;

pub use drawer::drawer;
pub use text::Fonts;
pub use theme::{Ink, Theme};
