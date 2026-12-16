//! The sheet's measures in logical px: the bar, the list's rows, and what
//! fits. Drawing and hit-testing both read them.

use crate::{BREAKS, ROWS};
use sc_layout::Rect;

/// The ruled gap a new group opens with, and the list's padding at each end.
const GAP: f32 = 8.0;

/// How the sheet is laid out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Form {
    /// The list beside a ledger, its rows a cursor's: a screen with keys.
    #[default]
    Wide,
    /// The list alone, its rows a finger's: a phone.
    Narrow,
}

/// What the list has room for: a row's cost, a group break's, and their sum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    pub row: u32,
    pub gap: u32,
    pub all: u32,
}

impl Default for Room {
    fn default() -> Self {
        Form::Wide.room(f32::MAX)
    }
}

impl Form {
    pub fn bar(self) -> f32 {
        match self {
            Form::Wide => 32.0,
            Form::Narrow => 44.0,
        }
    }

    /// A row's height.
    pub fn line(self) -> f32 {
        match self {
            Form::Wide => 20.0,
            Form::Narrow => 44.0,
        }
    }

    /// Under the bar, with every row and group break a search lists.
    pub fn body(self) -> f32 {
        ROWS as f32 * self.line() + (2 + BREAKS) as f32 * GAP
    }

    /// The sheet fully down: the bar, its rule and the body.
    pub fn height(self) -> f32 {
        self.bar() + 1.0 + self.body()
    }

    /// The list's share of a sheet `width` wide; the ledger has the rest.
    pub fn list_width(self, width: f32) -> f32 {
        match self {
            Form::Wide => (width * 5.0 / 11.0).round(),
            Form::Narrow => width,
        }
    }

    /// Whether a surface layered over the shell keeps its presses while the
    /// sheet is open: a phone's keyboard, which types into it.
    pub fn under_layers(self) -> bool {
        self == Form::Narrow
    }

    /// Whether a finger's row waits for it to lift, or to rest long enough
    /// to lift an app: a phone's. On a wide sheet a touch acts as a click does.
    pub fn holds(self) -> bool {
        self == Form::Narrow
    }

    /// Whether an app's row brings back the window it has, as its icon
    /// does: a phone shows one at a time, with nowhere to open another beside it.
    pub fn raises(self) -> bool {
        self == Form::Narrow
    }

    /// Whether the shell asks for the on-screen keyboard while the sheet is
    /// open: its field has no text-input to ask with.
    pub fn wants_keyboard(self, hardware: bool) -> bool {
        self == Form::Narrow && !hardware
    }

    /// The sheet's height where it has `room`: a narrow one ends with it.
    pub fn height_in(self, room: f32) -> f32 {
        match self {
            Form::Wide => self.height(),
            Form::Narrow => self.height().min(room),
        }
    }

    /// What the sheet drops into: all of the output beside the rail, or
    /// on a phone the usable area above the pill's `band`.
    pub fn area(self, all: Rect, usable: Rect, band: f32) -> Rect {
        match self {
            Form::Wide => all,
            Form::Narrow => Rect {
                h: (band.min(usable.y + usable.h) - usable.y).max(0.0),
                ..usable
            },
        }
    }

    /// What the list holds: all a search lists, or on a narrow sheet what
    /// `height` leaves it, a row at least.
    pub fn room(self, height: f32) -> Room {
        let body = self.height_in(height) - self.bar() - 1.0;
        Room {
            row: self.line() as u32,
            gap: GAP as u32,
            all: (body - 2.0 * GAP).max(self.line()) as u32,
        }
    }

    /// Each row's top below the bar; a new group opens with a ruled gap.
    pub fn row_tops(self, first_of_group: impl Iterator<Item = bool>, scale: f32) -> Vec<f32> {
        let mut y = GAP;
        first_of_group
            .enumerate()
            .map(|(i, first)| {
                if i > 0 && first {
                    y += GAP;
                }
                let top = y * scale;
                y += self.line();
                top
            })
            .collect()
    }

    /// The list row under a point on the sheet, from its top left corner.
    pub fn row_at(
        self,
        first_of_group: impl Iterator<Item = bool>,
        x: f32,
        y: f32,
        width: f32,
        scale: f32,
    ) -> Option<usize> {
        let y = y - (self.bar() + 1.0) * scale;
        if x < 0.0 || x >= self.list_width(width) || y < 0.0 {
            return None;
        }
        self.row_tops(first_of_group, scale)
            .iter()
            .position(|&top| y >= top && y < top + self.line() * scale)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_lands_on_the_row_drawn_there() {
        let groups = || [true, false, true].into_iter();
        let at = |x, y, width, scale| Form::Wide.row_at(groups(), x, y, width, scale);
        let body = Form::Wide.bar() + 1.0;
        assert_eq!(at(10.0, body + 9.0, 1100.0, 1.0), Some(0));
        assert_eq!(at(10.0, body + 29.0, 1100.0, 1.0), Some(1));
        assert_eq!(at(10.0, body + 50.0, 1100.0, 1.0), None);
        assert_eq!(at(10.0, body + 57.0, 1100.0, 1.0), Some(2));
        assert_eq!(at(2.0 * 9.0, 2.0 * (body + 57.0), 2200.0, 2.0), Some(2));
        assert_eq!(at(600.0, body + 9.0, 1100.0, 1.0), None);
        assert_eq!(at(10.0, 10.0, 1100.0, 1.0), None);
    }

    #[test]
    fn the_wide_sheet_keeps_its_measures() {
        assert_eq!(Form::Wide.height(), 32.0 + 1.0 + 9.0 * 20.0 + 16.0 + 24.0);
        assert_eq!(Form::Wide.list_width(1100.0), 500.0);
        assert_eq!(
            Form::Wide.row_tops([true, false, true].into_iter(), 2.0),
            [16.0, 56.0, 112.0]
        );
        // As five units a row and two a break, in nine rows and three breaks.
        let room = Room::default();
        assert_eq!((room.row / 4, room.gap / 4, room.all / 4), (5, 2, 51));
        assert_eq!(Form::Wide.room(100.0), room, "it is never squeezed");
    }

    #[test]
    fn a_narrow_row_is_a_finger_high_and_the_whole_width() {
        let groups = || [true, false, true].into_iter();
        let at = |x, y| Form::Narrow.row_at(groups(), x, y, 720.0, 2.0);
        assert!(Form::Narrow.line() >= 44.0);
        assert_eq!(Form::Narrow.list_width(720.0), 720.0);
        let body = 2.0 * (Form::Narrow.bar() + 1.0);
        assert_eq!(at(700.0, body + 16.0), Some(0));
        assert_eq!(at(700.0, body + 16.0 + 87.0), Some(0));
        assert_eq!(at(10.0, body + 16.0 + 88.0), Some(1));
        assert_eq!(at(10.0, body + 16.0 + 180.0), None, "the group's gap");
        assert_eq!(at(10.0, body + 16.0 + 192.0), Some(2));
        assert_eq!(at(10.0, body - 1.0), None, "the bar");
    }

    #[test]
    fn a_narrow_sheet_keeps_off_the_strip_the_keyboard_and_the_pill() {
        let rect = |x, y, w, h| Rect { x, y, w, h };
        let all = rect(0.0, 0.0, 720.0, 1440.0);
        let band = 1440.0 * 0.97;
        // Under the bar's strip, with nothing docked below: down to the pill.
        let usable = rect(0.0, 56.0, 720.0, 1384.0);
        let area = Form::Narrow.area(all, usable, band);
        assert_eq!(area, rect(0.0, 56.0, 720.0, band - 56.0));
        assert_eq!(Form::Narrow.height_in(2000.0), Form::Narrow.height());
        // A keyboard has the pill's band under its keys.
        let usable = rect(0.0, 56.0, 720.0, 868.0);
        let area = Form::Narrow.area(all, usable, band);
        assert_eq!(area, usable);
        assert_eq!(Form::Narrow.height_in(area.h / 2.0), 434.0);
        assert_eq!(
            Form::Narrow
                .area(all, rect(0.0, 1430.0, 720.0, 10.0), band)
                .h,
            0.0
        );
        // The wide sheet has the output, whatever is docked.
        assert_eq!(Form::Wide.area(all, usable, band), all);
        assert_eq!(Form::Wide.height_in(100.0), Form::Wide.height());
    }

    #[test]
    fn only_a_phone_s_sheet_leaves_the_layers_over_it_their_presses() {
        assert!(Form::Narrow.under_layers());
        assert!(!Form::Wide.under_layers());
    }

    #[test]
    fn only_a_phone_s_rows_wait_for_the_finger() {
        assert!(Form::Narrow.holds());
        assert!(!Form::Wide.holds(), "a touch there acts when it lands");
    }

    #[test]
    fn a_phone_s_app_row_raises_the_window_the_app_has() {
        assert!(Form::Narrow.raises());
        assert!(!Form::Wide.raises(), "a new one, beside yours");
    }

    #[test]
    fn a_phone_with_no_keys_of_its_own_asks_for_the_keyboard() {
        assert!(Form::Narrow.wants_keyboard(false));
        assert!(!Form::Narrow.wants_keyboard(true), "a keyboard is attached");
        assert!(!Form::Wide.wants_keyboard(false));
    }

    #[test]
    fn a_narrow_list_holds_what_the_height_left_it() {
        let full = Form::Narrow.room(f32::MAX);
        assert_eq!((full.row, full.gap), (44, 8));
        assert_eq!(full.all, 9 * 44 + 3 * 8);
        assert_eq!(Form::Narrow.room(Form::Narrow.height()), full);
        // Above a keyboard: the bar, the padding, and five rows.
        let short = Form::Narrow.room(45.0 + 16.0 + 5.0 * 44.0 + 10.0);
        assert_eq!(short.all / short.row, 5);
        assert_eq!(Form::Narrow.room(0.0).all, 44, "a row at least");
    }
}
