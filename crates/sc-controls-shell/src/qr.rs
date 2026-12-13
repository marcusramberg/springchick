//! The code a row asks for: which squares are dark. A shell draws it black
//! on white whatever the theme, since that is what a phone reads best.

use qrcode::{Color, EcLevel, QrCode};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Qr {
    /// Squares along a side.
    pub size: usize,
    /// Row by row, true where dark.
    dark: Vec<bool>,
}

impl Qr {
    /// `None` for text too long for a code.
    pub fn new(text: &str) -> Option<Qr> {
        let code = QrCode::with_error_correction_level(text, EcLevel::M).ok()?;
        Some(Qr {
            size: code.width(),
            dark: code
                .to_colors()
                .into_iter()
                .map(|c| c == Color::Dark)
                .collect(),
        })
    }

    /// Outside the code is light.
    pub fn dark(&self, x: usize, y: usize) -> bool {
        x < self.size && y < self.size && self.dark[y * self.size + x]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_makes_a_code_with_its_finder_squares() {
        let qr = Qr::new("https://login.tailscale.com/a/7f3c19a2b4e8").unwrap();
        assert!(qr.size >= 21 && qr.size % 4 == 1);
        // A finder pattern in three corners: a dark ring round a dark core.
        for (x, y) in [(0, 0), (qr.size - 7, 0), (0, qr.size - 7)] {
            assert!(qr.dark(x, y) && qr.dark(x + 6, y + 6) && qr.dark(x + 3, y + 3));
            assert!(!qr.dark(x + 1, y + 1) && !qr.dark(x + 5, y + 5));
        }
        assert!(!qr.dark(qr.size, 0) && !qr.dark(0, qr.size));
        assert_ne!(qr, Qr::new("https://login.tailscale.com/a/other").unwrap());
    }

    #[test]
    fn text_too_long_for_a_code_makes_none() {
        assert!(Qr::new(&"x".repeat(8000)).is_none());
    }
}
