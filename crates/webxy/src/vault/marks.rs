use std::collections::HashMap;
use std::fmt::Write;

use crate::wire::Window;

/// Tells which window a page's message is from.
///
/// WebKitGTK gives a popup's page the scripts and handlers of the page that opened it, whatever
/// manager the popup's view is built with, and does not say which page a message came from.
#[derive(Default)]
pub struct Marks(HashMap<Window, String>);

impl Marks {
    pub fn give(&mut self, window: Window, random: [u8; 16]) -> String {
        let mark = random.iter().fold(String::new(), |mut all, byte| {
            let _ = write!(all, "{byte:02x}");
            all
        });
        self.0.insert(window, mark.clone());
        mark
    }

    pub fn window(&self, mark: &str) -> Option<Window> {
        let mut all = self.0.iter();
        all.find_map(|(window, had)| (had == mark).then_some(*window))
    }

    pub fn forget(&mut self, window: Window) {
        self.0.remove(&window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_is_for_the_window_it_was_given_to() {
        let mut marks = Marks::default();
        let page = marks.give(1, [1; 16]);
        let popup = marks.give(2, [2; 16]);
        assert_eq!(page, "01010101010101010101010101010101");
        assert_eq!(
            (marks.window(&page), marks.window(&popup)),
            (Some(1), Some(2))
        );
        assert_eq!(marks.window(""), None);
    }

    #[test]
    fn the_mark_of_the_page_before_is_for_no_window() {
        let mut marks = Marks::default();
        let before = marks.give(1, [1; 16]);
        let now = marks.give(1, [2; 16]);
        assert_eq!((marks.window(&before), marks.window(&now)), (None, Some(1)));
        marks.forget(1);
        assert_eq!(marks.window(&now), None);
    }
}
