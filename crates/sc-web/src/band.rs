//! The band across a web block's window: back and forward at its left end,
//! then the page's title. Sizes are logical px; `scale` makes them physical.

use sc_layout::Rect;

/// The band's height.
pub const HEIGHT: f32 = 28.0;
/// From the band's ends to what it holds.
const PAD: f32 = 6.0;
/// A button's width; it is as high as the band.
const BUTTON: f32 = 32.0;
/// Between the buttons and the title.
const GAP: f32 = 8.0;
/// Narrower than this, a band is a column still opening: nothing to press.
const MIN: f32 = 120.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Back,
    Forward,
}

impl Button {
    /// The keys that say it to the browser, by xkb keysym name, held
    /// together: the first chord the keymap has every key of is the one to
    /// send. Alt and an arrow, with either Alt since a layout may give one
    /// away, else the key a keyboard has for it.
    pub fn chords(self) -> [&'static [&'static str]; 3] {
        match self {
            Button::Back => [&["Alt_L", "Left"], &["Alt_R", "Left"], &["XF86Back"]],
            Button::Forward => [&["Alt_L", "Right"], &["Alt_R", "Right"], &["XF86Forward"]],
        }
    }

    /// The first of [`Self::chords`] that `code` knows every key of, as
    /// what it gave for each.
    pub fn chord<K>(self, mut code: impl FnMut(&str) -> Option<K>) -> Option<Vec<K>> {
        let mut chords = self.chords().into_iter();
        chords.find_map(|chord| chord.iter().map(|key| code(key)).collect())
    }
}

/// Where a band's parts are, physical px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub back: Rect,
    pub forward: Rect,
    pub title: Rect,
}

impl Layout {
    pub fn button(&self, button: Button) -> Rect {
        match button {
            Button::Back => self.back,
            Button::Forward => self.forward,
        }
    }
}

/// The parts of the band at `band`, or `None` while it has no room.
pub fn layout(band: Rect, scale: f32) -> Option<Layout> {
    if band.w < MIN * scale {
        return None;
    }
    let button = |i: f32| Rect {
        x: band.x + (PAD + BUTTON * i) * scale,
        w: BUTTON * scale,
        ..band
    };
    let left = band.x + (PAD + BUTTON * 2.0 + GAP) * scale;
    let title = Rect {
        x: left,
        w: (band.x + band.w - PAD * scale - left).max(0.0),
        ..band
    };
    Some(Layout {
        back: button(0.0),
        forward: button(1.0),
        title,
    })
}

/// The button of the band at `band` under (`x`, `y`).
pub fn hit(band: Rect, scale: f32, x: f32, y: f32) -> Option<Button> {
    let layout = layout(band, scale)?;
    [Button::Back, Button::Forward]
        .into_iter()
        .find(|b| layout.button(*b).contains(x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn band() -> Rect {
        Rect {
            x: 100.0,
            y: 40.0,
            w: 800.0,
            h: 56.0,
        }
    }

    #[test]
    fn back_then_forward_stand_at_the_left_end_and_the_title_takes_the_rest() {
        let l = layout(band(), 2.0).unwrap();
        assert_eq!((l.back.x, l.back.w), (112.0, 64.0));
        assert_eq!((l.forward.x, l.forward.w), (176.0, 64.0));
        assert_eq!((l.back.y, l.back.h), (40.0, 56.0));
        assert_eq!(l.title.x, 256.0);
        assert_eq!(l.title.x + l.title.w, 888.0);
    }

    #[test]
    fn a_press_finds_the_button_under_it() {
        assert_eq!(hit(band(), 2.0, 120.0, 60.0), Some(Button::Back));
        assert_eq!(hit(band(), 2.0, 200.0, 60.0), Some(Button::Forward));
        assert_eq!(hit(band(), 2.0, 104.0, 60.0), None);
        assert_eq!(hit(band(), 2.0, 400.0, 60.0), None);
        assert_eq!(hit(band(), 2.0, 120.0, 100.0), None);
    }

    #[test]
    fn a_button_is_alt_and_an_arrow_with_whichever_alt_the_keymap_has() {
        let all = |key: &str| Some(key.to_owned());
        assert_eq!(Button::Back.chord(all).unwrap(), ["Alt_L", "Left"]);
        assert_eq!(Button::Forward.chord(all).unwrap(), ["Alt_L", "Right"]);
        let no_left_alt = |key: &str| (key != "Alt_L").then(|| key.to_owned());
        assert_eq!(Button::Back.chord(no_left_alt).unwrap(), ["Alt_R", "Left"]);
    }

    #[test]
    fn a_keymap_with_no_alt_sends_the_browser_key() {
        let no_alt = |key: &str| (!key.starts_with("Alt")).then(|| key.to_owned());
        assert_eq!(Button::Back.chord(no_alt).unwrap(), ["XF86Back"]);
        assert_eq!(Button::Forward.chord(no_alt).unwrap(), ["XF86Forward"]);
        assert_eq!(Button::Back.chord(|_| None::<u32>), None);
    }

    #[test]
    fn a_band_with_no_room_has_no_buttons() {
        let narrow = Rect { w: 200.0, ..band() };
        assert_eq!(layout(narrow, 2.0), None);
        assert_eq!(hit(narrow, 2.0, 120.0, 60.0), None);
        assert!(layout(narrow, 1.0).is_some());
    }
}
