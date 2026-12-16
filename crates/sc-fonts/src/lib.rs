//! springchick's typeface, Inter, built in so the shell, keyboard and search
//! look the same everywhere. The two files are Inter 4.1 (SIL OFL 1.1,
//! `Inter-LICENSE.txt`), taken out of nixpkgs' `Inter.ttc` with fonttools:
//! the variable font is over the repo's 500 KB limit, and only Regular and
//! SemiBold are drawn. The status bar's IBM Plex Mono 2.5.0 (SIL OFL 1.1,
//! `IBMPlexMono-LICENSE.txt`) is nixpkgs' `ibm-plex` file as it comes, and
//! so is the Light the lock screen's clock is set in.
#![forbid(unsafe_code)]

#[cfg(feature = "skia")]
mod runs;
#[cfg(feature = "skia")]
mod typeface;
#[cfg(feature = "skia")]
pub use runs::{fitted, runs, runs_with};
#[cfg(feature = "skia")]
pub use typeface::typeface;

pub const INTER: &[u8] = include_bytes!("../Inter-Regular.ttf");
pub const INTER_SEMIBOLD: &[u8] = include_bytes!("../Inter-SemiBold.ttf");
pub const PLEX_MONO: &[u8] = include_bytes!("../IBMPlexMono-Regular.ttf");
pub const PLEX_MONO_LIGHT: &[u8] = include_bytes!("../IBMPlexMono-Light.ttf");

#[cfg(test)]
mod tests {
    #[test]
    fn are_truetype_fonts() {
        assert_eq!(&super::INTER[..4], &[0, 1, 0, 0]);
        assert_eq!(&super::INTER_SEMIBOLD[..4], &[0, 1, 0, 0]);
        assert_eq!(&super::PLEX_MONO[..4], &[0, 1, 0, 0]);
        assert_eq!(&super::PLEX_MONO_LIGHT[..4], &[0, 1, 0, 0]);
    }
}
