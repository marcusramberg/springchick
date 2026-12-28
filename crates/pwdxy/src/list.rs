//! The logins that are found, and which is selected.

use sc_controls_shell::Key;
use webxy_vault::pwdxy::Entry;

use crate::form::{Edit, Text};

#[derive(Default)]
pub struct List {
    entries: Vec<Entry>,
    search: Text,
    searching: bool,
    selected: Option<String>,
    index: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Took {
    /// Another login is selected.
    Moved,
    Yes,
    /// The key is someone else's.
    No,
}

impl List {
    /// The selection stays on its login, or goes to the one now in its place.
    pub fn set(&mut self, entries: Vec<Entry>) {
        self.entries = entries;
        self.settle();
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn found(&self) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(|e| e.matches(self.search.text()))
    }

    pub fn search(&self) -> &Text {
        &self.search
    }

    /// Where the keys go while searching.
    pub fn edit(&mut self, edit: impl FnOnce(&mut Text)) -> Took {
        if !self.searching {
            return Took::No;
        }
        let before = self.search.text().to_owned();
        edit(&mut self.search);
        // The best match is the first, not the one that was selected.
        match before != self.search.text() && self.go(0) {
            true => Took::Moved,
            false => Took::Yes,
        }
    }

    pub fn is_searching(&self) -> bool {
        self.searching
    }

    pub fn start_searching(&mut self) {
        self.searching = true;
    }

    pub fn selected(&self) -> Option<&Entry> {
        self.found().nth(self.index)
    }

    pub fn is_selected(&self, entry: &Entry) -> bool {
        self.selected.as_deref() == Some(&entry.id)
    }

    /// False if it was already.
    pub fn select(&mut self, id: &str) -> bool {
        let Some(index) = self.found().position(|e| e.id == id) else {
            return false;
        };
        self.searching = false;
        self.go(index)
    }

    fn go(&mut self, index: usize) -> bool {
        self.index = index;
        let selected = self.selected().map(|e| e.id.clone());
        let moved = selected != self.selected;
        self.selected = selected;
        moved
    }

    fn settle(&mut self) -> bool {
        let same = |id: &String| self.found().position(|e| &e.id == id);
        let index = self.selected.as_ref().and_then(same).unwrap_or(self.index);
        let last = self.found().count().saturating_sub(1);
        self.go(index.min(last))
    }

    /// While searching every letter goes to the search.
    pub fn key(&mut self, key: Key) -> Took {
        let moved = match key {
            Key::Down => self.step(1),
            Key::Up => self.step(-1),
            Key::Escape if self.searching || !self.search.text().is_empty() => {
                self.searching = false;
                self.search = Text::default();
                self.settle()
            }
            Key::Char(c) if self.searching && !c.is_control() => {
                return self.edit(|text| text.edit(Edit::Insert(c)));
            }
            Key::Backspace if self.searching => {
                self.search.edit(Edit::Backspace);
                self.settle()
            }
            Key::Char('/') => {
                self.searching = true;
                false
            }
            Key::Char('j') => self.step(1),
            Key::Char('k') => self.step(-1),
            _ => return Took::No,
        };
        match moved {
            true => Took::Moved,
            false => Took::Yes,
        }
    }

    fn step(&mut self, by: isize) -> bool {
        let last = self.found().count().saturating_sub(1);
        self.go(self.index.saturating_add_signed(by).min(last))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(titles: &[&str]) -> List {
        let mut list = List::default();
        list.set(titles.iter().map(|title| entry(title)).collect());
        list
    }

    fn entry(title: &str) -> Entry {
        Entry {
            id: title.into(),
            title: title.into(),
            ..Entry::default()
        }
    }

    fn at(list: &List) -> Option<&str> {
        list.selected().map(|e| e.title.as_str())
    }

    #[test]
    fn a_search_selects_the_first_that_is_found_and_escape_goes_back_to_all() {
        let mut list = list(&["Fjellbanken", "Havn Forge", "Router"]);
        assert_eq!(at(&list), Some("Fjellbanken"));
        assert_eq!(list.key(Key::Char('/')), Took::Yes);
        assert_eq!(list.key(Key::Char('r')), Took::Moved);
        assert_eq!(list.key(Key::Char('o')), Took::Moved);
        assert_eq!(at(&list), Some("Router"));
        list.key(Key::Char('j'));
        assert_eq!((at(&list), list.search().text()), (None, "roj"));
        list.key(Key::Backspace);
        assert_eq!(at(&list), Some("Router"));
        assert_eq!(list.key(Key::Enter), Took::No);
        list.key(Key::Escape);
        assert_eq!((list.search().text(), list.is_searching()), ("", false));
        assert_eq!(at(&list), Some("Router"));
        assert_eq!(list.key(Key::Escape), Took::No);
    }

    #[test]
    fn the_selection_stays_on_its_login_when_the_list_changes() {
        let mut list = list(&["a", "b", "c"]);
        list.key(Key::Char('j'));
        list.set(["0", "a", "b", "c"].map(entry).into());
        assert_eq!(at(&list), Some("b"));
        list.set(["0", "a", "c"].map(entry).into());
        assert_eq!(at(&list), Some("c"));
        list.set(Vec::new());
        assert_eq!(at(&list), None);
        assert_eq!(list.key(Key::Down), Took::Yes);
    }
}
