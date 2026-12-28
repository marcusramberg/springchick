//! A drawer in Skia: [`drawer`] paints what `sc-controls-shell` laid out,
//! [`clock`] the clock's, and [`icons`] draws the rail icons that open one.
//! [`parts`] is what a drawer is made of, for a whole window in its style.
//! Everything is in logical px; `scale` makes them physical.

#![forbid(unsafe_code)]

mod clock;
mod drawer;
pub mod icons;
mod text;
mod theme;

/// See [`drawer`].
pub mod parts {
    pub use crate::drawer::{field, field_start, key_box, row, sensor};
    pub use crate::text::{draw as text, Align};
    pub use crate::theme::wash;
}

pub use clock::clock;
pub use drawer::drawer;
pub use text::Fonts;
pub use theme::{Ink, Theme};
