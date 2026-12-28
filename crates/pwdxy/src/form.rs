//! A login being changed or added.

use sc_controls_shell as shell;
use webxy_vault::names::hides;
use webxy_vault::pwdxy::{Deed, Entry, Fields, Want};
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
    /// With Shift held: what is passed is selected.
    Select(Edit),
}

impl Key {
    /// As the list of logins knows it.
    pub fn in_a_list(self) -> Option<shell::Key> {
        Some(match self {
            Key::Char(c) => shell::Key::Char(c),
            Key::Enter => shell::Key::Enter,
            Key::Escape => shell::Key::Escape,
            Key::Up => shell::Key::Up,
            Key::Down => shell::Key::Down,
            Key::Backspace => shell::Key::Backspace,
            _ => return None,
        })
    }
}

pub struct Text {
    text: Zeroizing<String>,
    /// In bytes.
    caret: usize,
    /// Where the selection began, which goes on to the caret.
    anchor: usize,
}

impl Default for Text {
    fn default() -> Self {
        Self::new("")
    }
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
        Self {
            text,
            caret,
            anchor: caret,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn before(&self) -> &str {
        &self.text[..self.caret]
    }

    /// What is left of the selection, and what is left of its end.
    pub fn picked(&self) -> Option<[&str; 2]> {
        let (from, to) = (self.caret.min(self.anchor), self.caret.max(self.anchor));
        (from < to).then(|| [&self.text[..from], &self.text[..to]])
    }

    pub fn selected(&self) -> Option<&str> {
        let [before, whole] = self.picked()?;
        Some(&whole[before.len()..])
    }

    pub fn select_all(&mut self) {
        (self.anchor, self.caret) = (0, self.text.len());
    }

    /// The caret goes after so many of the characters that are shown.
    pub fn place(&mut self, shown: usize, selects: bool) {
        let mut ends = self.text.char_indices().filter(|(_, c)| !hides(*c));
        let start = ends.nth(shown).map(|(at, _)| at);
        self.caret = start.unwrap_or(self.text.len());
        if !selects {
            self.anchor = self.caret;
        }
    }

    /// As one line.
    pub fn paste(&mut self, text: &str) {
        self.take_out();
        for c in text.chars() {
            self.edit(Edit::Insert(c));
        }
    }

    /// False if nothing was selected.
    pub fn take_out(&mut self) -> bool {
        let (from, to) = (self.caret.min(self.anchor), self.caret.max(self.anchor));
        self.text.replace_range(from..to, "");
        (self.caret, self.anchor) = (from, from);
        from < to
    }

    pub fn edit(&mut self, edit: Edit) {
        let (from, to) = (self.caret.min(self.anchor), self.caret.max(self.anchor));
        match edit {
            Edit::Insert(c) if c.is_control() => return,
            Edit::Insert(_) => _ = self.take_out(),
            Edit::Backspace | Edit::Delete if self.take_out() => return,
            Edit::Left if from < to => self.caret = from,
            Edit::Right if from < to => self.caret = to,
            _ => self.step(edit),
        }
        if let Edit::Insert(_) = edit {
            self.step(edit);
        }
        self.anchor = self.caret;
    }

    /// What is passed is selected.
    pub fn select(&mut self, edit: Edit) {
        if let Edit::Left | Edit::Right | Edit::Home | Edit::End = edit {
            self.step(edit);
        }
    }

    fn step(&mut self, edit: Edit) {
        let left = self.before().chars().next_back().map_or(0, char::len_utf8);
        let right = self.text[self.caret..].chars().next();
        let right = right.map_or(0, char::len_utf8);
        match edit {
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

/// What a key in a form asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressed {
    Typed,
    Generate,
    Save,
    Leave,
}

pub const NAMES: [&str; 4] = ["name", "username", "password", "site"];
pub const PASSWORD: usize = 2;

pub struct Form {
    /// The login that is changed. A new one otherwise.
    pub of: Option<Entry>,
    /// Its password, for whoever may have it.
    was: Option<Secret>,
    /// The vault makes the password up as it saves.
    pub made_up: bool,
    pub texts: [Text; 4],
    pub at: usize,
    pub saving: bool,
}

impl Default for Form {
    fn default() -> Self {
        Self {
            of: None,
            was: None,
            made_up: false,
            texts: [""; 4].map(Text::new),
            at: 0,
            saving: false,
        }
    }
}

impl Form {
    pub fn of(entry: Entry, password: Option<Secret>) -> Self {
        let known = password.as_ref().map_or("", Secret::expose);
        let texts = [&entry.title, &entry.name, known, &entry.site].map(Text::new);
        Self {
            of: Some(entry),
            was: password,
            texts,
            at: PASSWORD,
            ..Self::default()
        }
    }

    /// What was typed goes, or the next letter would add to it unseen.
    pub fn make_up(&mut self) {
        self.set_password(&Secret::new(""));
        self.made_up = true;
    }

    pub fn step(&mut self, by: usize) {
        self.at = (self.at + by) % NAMES.len();
    }

    pub fn set_password(&mut self, password: &Secret) {
        self.texts[PASSWORD] = Text::new(password.expose());
        self.at = PASSWORD;
    }

    pub fn key(&mut self, key: Key) -> Pressed {
        let edit = match key {
            Key::Escape => return Pressed::Leave,
            Key::Ctrl('s') => return Pressed::Save,
            Key::Ctrl('g') => return Pressed::Generate,
            Key::Tab | Key::Down | Key::Enter => {
                self.step(1);
                return Pressed::Typed;
            }
            Key::BackTab | Key::Up => {
                self.step(NAMES.len() - 1);
                return Pressed::Typed;
            }
            Key::Char(c) => Edit::Insert(c),
            Key::Backspace => Edit::Backspace,
            Key::Delete => Edit::Delete,
            Key::Left => Edit::Left,
            Key::Right => Edit::Right,
            Key::Home => Edit::Home,
            Key::End => Edit::End,
            Key::Select(edit) => {
                self.texts[self.at].select(edit);
                return Pressed::Typed;
            }
            Key::Ctrl(_) => return Pressed::Typed,
        };
        if !self.saving {
            self.made_up &= self.at != PASSWORD;
            self.texts[self.at].edit(edit);
        }
        Pressed::Typed
    }

    /// Where the keys go, unless it is being saved.
    pub fn text(&mut self) -> Option<&mut Text> {
        (!self.saving).then(|| &mut self.texts[self.at])
    }

    pub fn paste(&mut self, text: &str) {
        if !self.saving {
            self.made_up &= self.at != PASSWORD;
            self.texts[self.at].paste(text);
        }
    }

    pub fn is_unnamed(&self) -> bool {
        self.texts[0].text().trim().is_empty()
    }

    /// What to ask the vault, or nothing if all is as it was.
    pub fn want(&self) -> Option<Want> {
        let fields = self.changes();
        match &self.of {
            None => Some(Want::Add(fields)),
            Some(_) if fields == Fields::default() => None,
            Some(entry) => Some(Want::To {
                entry: entry.id.clone(),
                deed: Deed::Change(fields),
            }),
        }
    }

    /// Only what is not as it was.
    pub fn changes(&self) -> Fields {
        let was = match &self.of {
            Some(entry) => {
                let known = self.was.as_ref().map_or("", Secret::expose);
                [&entry.title, &entry.name, known, &entry.site].map(Some)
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
            password: to(PASSWORD).filter(|_| !self.made_up).map(Secret::new),
            site: to(3).map(Into::into),
            generate: self.made_up,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_selected_goes_with_the_next_thing_typed() {
        let selected = |keys: &[Edit]| {
            let mut text = Text::new("sjøen");
            keys.iter().for_each(|key| text.select(*key));
            text
        };
        let last_two = [Edit::Left, Edit::Left];
        assert_eq!(selected(&last_two).selected(), Some("en"));
        assert_eq!(selected(&[Edit::Home]).selected(), Some("sjøen"));
        assert_eq!(selected(&[Edit::Left, Edit::Right]).selected(), None);
        for (edit, text, before) in [
            (Edit::Insert('å'), "sjøå", "sjøå"),
            (Edit::Backspace, "sjø", "sjø"),
            (Edit::Delete, "sjø", "sjø"),
            (Edit::Left, "sjøen", "sjø"),
            (Edit::Right, "sjøen", "sjøen"),
            (Edit::Home, "sjøen", ""),
            (Edit::Insert('\n'), "sjøen", "sjø"),
        ] {
            let mut now = selected(&last_two);
            now.edit(edit);
            assert_eq!((now.text(), now.before()), (text, before), "{edit:?}");
            let kept = edit == Edit::Insert('\n');
            assert_eq!(now.selected().is_some(), kept, "{edit:?}");
        }
        let mut now = selected(&last_two);
        now.paste("\tby\r\n");
        assert_eq!((now.text(), now.before()), ("sjøby", "sjøby"));
    }

    #[test]
    fn the_caret_goes_where_the_text_is_pressed_as_it_is_shown() {
        let mut text = Text::new("a\u{202e}bø");
        for (shown, before) in [
            (0, ""),
            (1, "a\u{202e}"),
            (2, "a\u{202e}b"),
            (3, "a\u{202e}bø"),
            (9, "a\u{202e}bø"),
        ] {
            text.place(shown, false);
            assert_eq!((text.before(), text.selected()), (before, None), "{shown}");
        }
        text.place(2, false);
        text.place(3, true);
        assert_eq!(text.selected(), Some("ø"));
        text.place(0, true);
        assert_eq!(text.selected(), Some("a\u{202e}b"));
    }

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
        let mut form = Form::of(entry.clone(), Some(Secret::new("redden")));
        assert_eq!(form.changes(), Fields::default());
        form.texts[1] = Text::new("");
        let changes = form.changes();
        assert_eq!(
            (changes.name.as_deref(), changes.password),
            (Some(""), None)
        );

        // Whoever has not seen the password leaves it as it is, or gives another.
        let mut form = Form::of(entry, None);
        assert_eq!(form.want(), None);
        form.key(Key::Char('y'));
        form.make_up();
        assert!(form.changes().generate);
        form.key(Key::Char('x'));
        let changes = form.changes();
        assert_eq!(changes.password, Some(Secret::new("x")));
        assert!(!changes.generate, "what is typed is what is meant");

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
