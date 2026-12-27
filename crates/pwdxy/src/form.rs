//! A login being changed or added.

use webxy_vault::pwdxy::{Entry, Fields};
use webxy_vault::secret::Secret;
use zeroize::Zeroizing;

/// No reallocation leaves a copy behind before a text is longer than this.
const ROOM: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Ctrl(char),
    Enter,
    Escape,
    Tab,
    BackTab,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Backspace,
    Delete,
}

pub struct Text {
    text: Zeroizing<String>,
    /// In bytes.
    caret: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Insert(char),
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
}

impl Text {
    pub fn new(from: &str) -> Self {
        let mut text = Zeroizing::new(String::with_capacity(ROOM.max(from.len())));
        text.push_str(from);
        let caret = text.len();
        Self { text, caret }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn before(&self) -> &str {
        &self.text[..self.caret]
    }

    pub fn edit(&mut self, edit: Edit) {
        let left = self.before().chars().next_back().map_or(0, char::len_utf8);
        let right = self.text[self.caret..].chars().next();
        let right = right.map_or(0, char::len_utf8);
        match edit {
            Edit::Insert(c) if c.is_control() => {}
            Edit::Insert(c) => {
                self.text.insert(self.caret, c);
                self.caret += c.len_utf8();
            }
            Edit::Backspace if left > 0 => {
                self.caret -= left;
                self.text.remove(self.caret);
            }
            Edit::Delete if right > 0 => {
                self.text.remove(self.caret);
            }
            Edit::Backspace | Edit::Delete => {}
            Edit::Left => self.caret -= left,
            Edit::Right => self.caret += right,
            Edit::Home => self.caret = 0,
            Edit::End => self.caret = self.text.len(),
        }
    }
}

pub const NAMES: [&str; 4] = ["name", "username", "password", "site"];
pub const PASSWORD: usize = 2;

pub struct Form {
    /// The login that is changed, with its password. A new one otherwise.
    pub of: Option<(Entry, Secret)>,
    pub texts: [Text; 4],
    pub at: usize,
    pub saving: bool,
}

impl Default for Form {
    fn default() -> Self {
        Self {
            of: None,
            texts: [""; 4].map(Text::new),
            at: 0,
            saving: false,
        }
    }
}

impl Form {
    pub fn of(entry: Entry, password: Secret) -> Self {
        let texts = [&entry.title, &entry.name, password.expose(), &entry.site].map(Text::new);
        Self {
            of: Some((entry, password)),
            texts,
            at: PASSWORD,
            saving: false,
        }
    }

    pub fn step(&mut self, by: usize) {
        self.at = (self.at + by) % NAMES.len();
    }

    pub fn set_password(&mut self, password: &Secret) {
        self.texts[PASSWORD] = Text::new(password.expose());
        self.at = PASSWORD;
    }

    /// Only what is not as it was.
    pub fn changes(&self) -> Fields {
        let was = match &self.of {
            Some((entry, password)) => {
                [&entry.title, &entry.name, password.expose(), &entry.site].map(Some)
            }
            None => [None; 4],
        };
        let to = |i: usize| {
            let text = self.texts[i].text();
            let same = was[i].map_or(text.is_empty(), |was| was == text);
            (!same).then_some(text)
        };
        Fields {
            title: to(0).map(Into::into),
            name: to(1).map(Into::into),
            password: to(PASSWORD).map(Secret::new),
            site: to(3).map(Into::into),
            generate: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_edited_where_the_caret_is_by_whole_characters() {
        let mut text = Text::new("sjø");
        for edit in [Edit::Left, Edit::Insert('ø'), Edit::Left, Edit::Backspace] {
            text.edit(edit);
        }
        assert_eq!((text.text(), text.before()), ("søø", "s"));
        text.edit(Edit::Delete);
        text.edit(Edit::End);
        text.edit(Edit::Right);
        text.edit(Edit::Delete);
        text.edit(Edit::Insert('\n'));
        assert_eq!((text.text(), text.before()), ("sø", "sø"));
        text.edit(Edit::Home);
        text.edit(Edit::Left);
        text.edit(Edit::Backspace);
        assert_eq!((text.text(), text.before()), ("sø", ""));
    }

    #[test]
    fn only_what_was_changed_is_sent() {
        let entry = Entry {
            title: "Havn Forge".into(),
            name: "ada".into(),
            ..Entry::default()
        };
        let mut form = Form::of(entry, Secret::new("redden"));
        assert_eq!(form.changes(), Fields::default());
        form.texts[1] = Text::new("");
        let changes = form.changes();
        assert_eq!(
            (changes.name.as_deref(), changes.password),
            (Some(""), None)
        );

        let mut form = Form::default();
        form.texts[0] = Text::new("Router");
        let title = Some("Router".into());
        assert_eq!(
            form.changes(),
            Fields {
                title,
                ..Fields::default()
            }
        );
    }
}
