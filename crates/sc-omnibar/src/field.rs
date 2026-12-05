/// A one-line text field with a caret, edited the way a shell prompt is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Field {
    text: String,
    /// Byte offset, always on a char boundary.
    caret: usize,
    /// All of the text is selected, so typing replaces it.
    selected: bool,
}

impl Field {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    pub fn is_selected(&self) -> bool {
        self.selected
    }

    /// `text`, all of it selected.
    pub fn fill(&mut self, text: &str) {
        self.text = text.to_string();
        self.caret = self.text.len();
        self.selected = !self.text.is_empty();
    }

    /// Takes the selection, if there is one; true if that removed text.
    fn take_selection(&mut self) -> bool {
        if !std::mem::take(&mut self.selected) {
            return false;
        }
        self.text.clear();
        self.caret = 0;
        true
    }

    pub fn insert(&mut self, s: &str) {
        self.take_selection();
        let s: String = s.chars().filter(|c| !c.is_control()).collect();
        self.text.insert_str(self.caret, &s);
        self.caret += s.len();
    }

    pub fn backspace(&mut self) -> bool {
        if self.take_selection() {
            return true;
        }
        let Some(prev) = self.prev(self.caret) else {
            return false;
        };
        self.text.replace_range(prev..self.caret, "");
        self.caret = prev;
        true
    }

    pub fn delete(&mut self) -> bool {
        if self.take_selection() {
            return true;
        }
        let Some(next) = self.next(self.caret) else {
            return false;
        };
        self.text.replace_range(self.caret..next, "");
        true
    }

    /// Ctrl+W: back over spaces, then over the word before them.
    pub fn delete_word(&mut self) -> bool {
        if self.take_selection() {
            return true;
        }
        let before = &self.text[..self.caret];
        let trimmed = before.trim_end();
        let start = trimmed
            .rfind(char::is_whitespace)
            .map(|i| i + trimmed[i..].chars().next().map_or(1, char::len_utf8))
            .unwrap_or(0);
        if start == self.caret {
            return false;
        }
        self.text.replace_range(start..self.caret, "");
        self.caret = start;
        true
    }

    /// Ctrl+U: everything before the caret.
    pub fn clear(&mut self) -> bool {
        if self.take_selection() {
            return true;
        }
        if self.caret == 0 {
            return false;
        }
        self.text.replace_range(..self.caret, "");
        self.caret = 0;
        true
    }

    pub fn left(&mut self) {
        self.selected = false;
        self.caret = self.prev(self.caret).unwrap_or(0);
    }

    pub fn right(&mut self) {
        self.selected = false;
        self.caret = self.next(self.caret).unwrap_or(self.text.len());
    }

    pub fn home(&mut self) {
        self.selected = false;
        self.caret = 0;
    }

    pub fn end(&mut self) {
        self.selected = false;
        self.caret = self.text.len();
    }

    fn prev(&self, at: usize) -> Option<usize> {
        self.text[..at].char_indices().next_back().map(|(i, _)| i)
    }

    fn next(&self, at: usize) -> Option<usize> {
        self.text[at..].chars().next().map(|c| at + c.len_utf8())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(s: &str) -> Field {
        let mut f = Field::default();
        f.insert(s);
        f
    }

    #[test]
    fn typing_and_backspace_work_on_chars_not_bytes() {
        let mut f = typed("blåbær");
        assert!(f.backspace());
        assert_eq!(f.text(), "blåbæ");
        f.left();
        f.left();
        f.insert("x");
        assert_eq!(f.text(), "blåxbæ");
        assert!(f.delete());
        assert_eq!(f.text(), "blåxæ");
    }

    #[test]
    fn control_characters_never_reach_the_text() {
        assert_eq!(typed("a\tb\u{8}").text(), "ab");
    }

    #[test]
    fn ctrl_w_takes_the_word_before_the_caret() {
        let mut f = typed("open the  ");
        assert!(f.delete_word());
        assert_eq!(f.text(), "open ");
        assert!(f.delete_word());
        assert_eq!(f.text(), "");
        assert!(!f.delete_word());
    }

    #[test]
    fn a_filled_field_is_replaced_by_typing_and_kept_by_moving() {
        let mut f = Field::default();
        f.fill("web");
        assert!(f.is_selected());
        f.insert("m");
        assert_eq!(f.text(), "m");
        f.fill("web");
        assert!(f.backspace());
        assert_eq!(f.text(), "");
        f.fill("web");
        f.end();
        f.insert("s");
        assert_eq!(f.text(), "webs");
        f.fill("");
        assert!(!f.is_selected());
    }

    #[test]
    fn ctrl_u_takes_everything_before_the_caret() {
        let mut f = typed("telegram");
        f.left();
        assert!(f.clear());
        assert_eq!(f.text(), "m");
        assert_eq!(f.caret(), 0);
        assert!(!f.clear());
    }
}
