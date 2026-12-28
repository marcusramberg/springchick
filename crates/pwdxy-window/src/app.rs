//! What the window shows and asks for.

use std::collections::VecDeque;

use pwdxy::form::{Edit, Form, Key, Pressed, Text, NAMES, PASSWORD};
use pwdxy::list::{List, Took};
use sc_config::VaultLock;
use webxy_vault::names::{site_host, visible};
use webxy_vault::pwdxy::{Deed, Entry, Field, Said, Told, Want, CLEARS, TAKEN_BACK};
use webxy_vault::secret::Secret;
use webxy_vault::wire::Finger;

use crate::layout::in_halves;

/// Seconds since 1970.
pub type Now = u64;

pub const CHOICES: [VaultLock; 3] = [VaultLock::TenMinutes, VaultLock::Day, VaultLock::Restart];

/// What a key does, and a press on the word for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Unlock,
    Copy(Field),
    Show,
    Site,
    Edit,
    New,
    /// Asks whether to.
    Remove,
    /// Yes, do.
    Delete,
    Settings,
    Lock,
    Generate,
    Save,
    Leave,
    Close,
}

/// A text that can be selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum On {
    Search,
    Field(usize),
    Password,
    Username,
    Code,
    Site,
}

/// What the mouse does to a text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Point {
    Press,
    Twice,
    /// It is dragged, or pressed with Shift held.
    Extend,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Act(Act),
    Row(String),
    Search,
    Field(usize),
    Choice(usize),
}

pub enum Event {
    Told(Told),
    /// The agent is not there, and why.
    Gone(String),
    Key(Key),
    Press(Target),
    /// Where nothing is.
    PressNothing,
    /// After so many of the characters that are shown.
    Point(On, usize, Point),
    Focus(bool),
    Lock(VaultLock),
    LineCopied(Result<(), String>),
    /// And whether the clipboard is cleared of it.
    Copied(Result<(), String>, bool),
    Pasted(Result<Secret, String>),
    /// About to be drawn.
    Seen,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Do {
    Say(Said),
    CopyLine(String),
    /// And whether the clipboard is to be cleared of it.
    Copy(Secret, bool),
    Paste,
    Browse(String),
    /// From the start, as another process: this one shut its memory, so
    /// another agent could not see which program it is.
    Restart,
    Close,
}

/// The first of a queue is asked; the agent answers each once.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Ask {
    Open,
    List,
    Password(String),
    Code(String),
    Edit(String),
    Copy(String, Field),
    Generate,
    Save(Want),
    Delete(String),
}

impl Ask {
    fn want(&self) -> Want {
        let to = |id: &String, deed| Want::To {
            entry: id.clone(),
            deed,
        };
        match self {
            Ask::Open => Want::Open,
            Ask::List => Want::List,
            Ask::Password(id) | Ask::Edit(id) => to(id, Deed::Show(Field::Password)),
            Ask::Code(id) => to(id, Deed::Show(Field::Code)),
            Ask::Copy(id, field) => to(id, Deed::Copy(*field)),
            Ask::Generate => Want::Generate,
            Ask::Save(want) => want.clone(),
            Ask::Delete(id) => to(id, Deed::Delete),
        }
    }
}

pub struct Locked {
    /// The agent waits for a finger, and this is how that goes.
    pub waits: bool,
    pub shut: bool,
    pub finger: Finger,
    pub misses: u32,
    pub typing: bool,
    pub pin: bool,
    /// Why it takes the password.
    pub why: Option<String>,
}

impl Locked {
    pub fn takes_a_finger(&self) -> bool {
        !self.typing && !self.shut && self.finger != Finger::Off
    }
}

pub enum View {
    Gone(String),
    Locked(Locked),
    Logins,
    Form(Box<Form>),
    /// Whether to delete the login that is selected.
    Delete,
    /// The choice that is picked.
    Settings(usize),
}

struct Code {
    of: String,
    text: Secret,
    until: Now,
}

/// What is selected of a login that is shown.
struct Picked {
    on: On,
    of: Secret,
    /// In characters, from where it was pressed to where the mouse went.
    from: usize,
    to: usize,
}

pub struct App {
    pub vault: String,
    pub view: View,
    pub list: List,
    pub lock: VaultLock,
    shown: Option<Secret>,
    code: Option<Code>,
    picked: Option<Picked>,
    /// And until when it is worth saying.
    status: Option<(String, Now)>,
    asks: VecDeque<Ask>,
    focused: bool,
}

pub fn choice(lock: VaultLock) -> (&'static str, &'static str) {
    match lock {
        VaultLock::TenMinutes => ("after 10 minutes", "without use, and sleep counts"),
        VaultLock::Day => ("after 24 hours", "without use, and sleep counts"),
        VaultLock::Restart => ("after restart", "it stays open until then"),
    }
}

pub fn line(lock: VaultLock) -> &'static str {
    match lock {
        VaultLock::TenMinutes => "lock_after = \"10m\"",
        VaultLock::Day => "lock_after = \"24h\"",
        VaultLock::Restart => "lock_after = \"restart\"",
    }
}

/// The address to open, unless it is of something else than a page.
fn page(site: &str) -> Option<String> {
    let odd = |c: char| c.is_whitespace() || c.is_control();
    let (scheme, rest) = site.split_once("://").unwrap_or(("https", site));
    let web = ["http", "https"].contains(&scheme.to_ascii_lowercase().as_str());
    let fine = web && !rest.is_empty() && !rest.starts_with('-') && !rest.contains(odd);
    fine.then(|| format!("{scheme}://{rest}"))
}

fn closed() -> View {
    View::Locked(Locked {
        waits: false,
        shut: false,
        finger: Finger::Off,
        misses: 0,
        typing: false,
        pin: false,
        why: None,
    })
}

impl App {
    pub fn new(vault: String, lock: VaultLock) -> Self {
        Self {
            vault,
            view: closed(),
            list: List::default(),
            lock,
            shown: None,
            code: None,
            picked: None,
            status: None,
            asks: VecDeque::new(),
            focused: false,
        }
    }

    pub fn password(&self) -> Option<&str> {
        self.shown.as_ref().map(Secret::expose)
    }

    pub fn code(&self, now: Now) -> Option<(&str, u64)> {
        let code = self.code.as_ref().filter(|code| code.until > now)?;
        let of = self.list.selected().is_some_and(|e| e.id == code.of);
        of.then(|| (code.text.expose(), code.until - now))
    }

    /// What the selected login shows, where that can be selected.
    pub fn says(&self, on: On, now: Now) -> Option<String> {
        let entry = self.list.selected()?;
        let says = match on {
            On::Search | On::Field(_) => return None,
            On::Password => visible(self.password()?),
            On::Username => visible(&entry.name),
            On::Code => in_halves(self.code(now)?.0),
            On::Site => visible(site_host(&entry.site).unwrap_or(&entry.site)),
        };
        Some(says).filter(|says| !says.is_empty())
    }

    /// From and to which of its characters.
    pub fn picked(&self, on: On) -> Option<(usize, usize)> {
        let picked = self.picked.as_ref().filter(|picked| picked.on == on)?;
        let (from, to) = (picked.from.min(picked.to), picked.from.max(picked.to));
        (from < to).then_some((from, to))
    }

    fn point(&mut self, on: On, at: usize, how: Point, now: Now) {
        let put = |text: &mut Text| match how {
            Point::Twice => text.select_all(),
            _ => text.place(at, how == Point::Extend),
        };
        match (on, &mut self.view) {
            (On::Search, View::Logins) => {
                self.list.start_searching();
                self.edit(put);
            }
            (On::Field(field), View::Form(form)) => {
                form.at = field.min(NAMES.len() - 1);
                self.edit(put);
            }
            (_, View::Logins) => {
                let Some(of) = self.says(on, now) else {
                    return;
                };
                let began = self.picked.as_ref().filter(|picked| picked.on == on);
                let (from, to) = match how {
                    Point::Press => (at, at),
                    Point::Twice => (0, of.chars().count()),
                    Point::Extend => (began.map_or(at, |picked| picked.from), at),
                };
                let of = Secret::new(&of);
                self.picked = Some(Picked { on, of, from, to });
            }
            _ => {}
        }
    }

    /// The text that the keys go into.
    fn edit(&mut self, edit: impl FnOnce(&mut Text)) {
        match &mut self.view {
            View::Logins => {
                if self.list.edit(edit) == Took::Moved {
                    self.moved();
                }
            }
            View::Form(form) => {
                if let Some(text) = form.text() {
                    edit(text);
                }
            }
            _ => {}
        }
    }

    /// The keys for a selection, wherever it is.
    fn selects(&mut self, key: Key) -> Option<Vec<Do>> {
        let searching = matches!(self.view, View::Logins) && self.list.is_searching();
        let types = searching || matches!(self.view, View::Form(_));
        match key {
            Key::Ctrl('c') => return Some(self.copy_picked()),
            Key::Ctrl('x') if types => {
                let out = self.copy_picked();
                self.edit(|text| _ = text.take_out());
                return Some(out);
            }
            Key::Ctrl('v') if types => return Some(vec![Do::Paste]),
            Key::Ctrl('a') if types => self.edit(Text::select_all),
            Key::Select(edit) if searching => self.edit(|text| text.select(edit)),
            Key::Left if searching => self.edit(|text| text.edit(Edit::Left)),
            Key::Right if searching => self.edit(|text| text.edit(Edit::Right)),
            Key::Home if searching => self.edit(|text| text.edit(Edit::Home)),
            Key::End if searching => self.edit(|text| text.edit(Edit::End)),
            Key::Delete if searching => self.edit(|text| text.edit(Edit::Delete)),
            _ => return None,
        }
        Some(Vec::new())
    }

    fn copy_picked(&mut self) -> Vec<Do> {
        if let View::Form(form) = &self.view {
            let text = form.texts[form.at].selected().map(Secret::new);
            let copy = text.map(|text| Do::Copy(text, form.at == PASSWORD));
            return Vec::from_iter(copy);
        }
        let search = self.list.search();
        if let (true, Some(text)) = (self.list.is_searching(), search.selected()) {
            return vec![Do::Copy(Secret::new(text), false)];
        }
        let Some((on, of)) = self.picked.as_ref().map(|p| (p.on, p.of.clone())) else {
            return Vec::new();
        };
        let Some((from, to)) = self.picked(on) else {
            return Vec::new();
        };
        // The agent's copy has what cannot be shown too, and outlives the window.
        let whole = (from, to) == (0, of.expose().chars().count());
        match on {
            On::Password if whole => return self.act(Act::Copy(Field::Password)),
            On::Code if whole => return self.act(Act::Copy(Field::Code)),
            _ => {}
        }
        let text = of.expose().chars().skip(from).take(to - from);
        let text: String = text.filter(|c| on != On::Code || *c != ' ').collect();
        let clears = matches!(on, On::Password | On::Code);
        vec![Do::Copy(Secret::new(&text), clears)]
    }

    fn pasted(&mut self, text: Result<Secret, String>) {
        match (text, &mut self.view) {
            (Err(why), _) => self.say(why),
            (Ok(text), View::Form(form)) => form.paste(text.expose()),
            (Ok(text), _) => self.edit(|to| to.paste(text.expose())),
        }
    }

    /// Something on it changes by itself with the next second.
    pub fn ticks(&self) -> bool {
        let code = || self.list.selected().is_some_and(|e| e.code.is_some());
        let timed = matches!(&self.status, Some((_, until)) if *until != Now::MAX);
        timed || (matches!(self.view, View::Logins | View::Delete) && code())
    }

    /// Whether letters are typed into something just now, and if that is a password.
    pub fn types(&self) -> Option<bool> {
        match &self.view {
            View::Logins if self.list.is_searching() => Some(false),
            View::Form(form) => Some(form.at == PASSWORD),
            _ => None,
        }
    }

    pub fn status(&self) -> String {
        if let Some((said, _)) = &self.status {
            return said.clone();
        }
        match &self.view {
            View::Gone(_) => String::new(),
            View::Locked(_) => format!("locked · {}", self.vault),
            View::Logins => format!("open · locks {}", choice(self.lock).0),
            View::Form(form) => match &form.of {
                None => "a new login".into(),
                Some(entry) if entry.bare => format!("editing {}", entry.title),
                Some(entry) => format!(
                    "editing {} · the old password is kept in its history",
                    entry.title
                ),
            },
            View::Delete => "KeePassXC can bring it back from the recycle bin".into(),
            View::Settings(_) => "the choice is made in config.toml".into(),
        }
    }

    fn say(&mut self, said: String) {
        self.status = Some((said, Now::MAX));
    }

    fn ask(&mut self, ask: Ask) -> Vec<Do> {
        if self.asks.contains(&ask) {
            return Vec::new();
        }
        let first = self.asks.is_empty();
        let said = Said::Want(ask.want());
        self.asks.push_back(ask);
        Vec::from_iter(first.then_some(Do::Say(said)))
    }

    pub fn on(&mut self, event: Event, now: Now) -> Vec<Do> {
        self.status.take_if(|(_, until)| *until <= now);
        let out = self.heard(event, now);
        let is_old = |picked: &Picked| {
            let says = self.says(picked.on, now);
            !matches!(self.view, View::Logins) || says.as_deref() != Some(picked.of.expose())
        };
        if self.picked.as_ref().is_some_and(is_old) {
            self.picked = None;
        }
        out
    }

    fn heard(&mut self, event: Event, now: Now) -> Vec<Do> {
        match event {
            Event::Told(told) => self.told(told, now),
            Event::Gone(why) => {
                self.forget();
                self.asks.clear();
                self.view = View::Gone(why);
                Vec::new()
            }
            Event::Key(key) => self.key(key),
            Event::Press(target) => {
                self.picked = None;
                self.press(target)
            }
            Event::PressNothing => {
                self.picked = None;
                Vec::new()
            }
            Event::Point(on, at, how) => {
                self.point(on, at, how, now);
                Vec::new()
            }
            Event::Pasted(text) => {
                self.pasted(text);
                Vec::new()
            }
            Event::Copied(done, clears) => {
                self.status = Some(match (done, clears) {
                    (Err(why), _) => (why, Now::MAX),
                    (Ok(()), false) => ("copied".into(), Now::MAX),
                    (Ok(()), true) => {
                        let clears = CLEARS.as_secs();
                        let says = format!("copied · the clipboard clears in {clears} s");
                        (says, now + clears)
                    }
                });
                Vec::new()
            }
            Event::Focus(focused) => {
                self.focused = focused;
                self.mind_the_sensor()
            }
            Event::Lock(lock) => {
                self.lock = lock;
                Vec::new()
            }
            Event::LineCopied(done) => {
                self.say(match done {
                    Ok(()) => "the line is copied · it goes under [vault] in config.toml".into(),
                    Err(why) => why,
                });
                Vec::new()
            }
            Event::Seen => self.fresh_code(now),
        }
    }

    /// The finger is asked for while the window has the keys, and left to
    /// others otherwise.
    fn mind_the_sensor(&mut self) -> Vec<Do> {
        let View::Locked(locked) = &self.view else {
            return Vec::new();
        };
        match self.focused {
            true => self.ask(Ask::Open),
            false if locked.waits && !locked.typing => vec![Do::Say(Said::Cancel)],
            false => Vec::new(),
        }
    }

    fn forget(&mut self) {
        (self.shown, self.code) = (None, None);
        self.list = List::default();
        self.status = None;
        self.view = closed();
    }

    fn told(&mut self, told: Told, now: Now) -> Vec<Do> {
        match told {
            Told::Welcome { .. } | Told::Asking { .. } => return Vec::new(),
            Told::Locked {
                shut,
                finger,
                misses,
                typing,
                pin,
                why,
            } => {
                self.status = None;
                self.view = View::Locked(Locked {
                    waits: true,
                    shut,
                    finger,
                    misses,
                    typing,
                    pin,
                    why,
                });
                return match self.focused {
                    true => Vec::new(),
                    false => self.mind_the_sensor(),
                };
            }
            Told::Shut => {
                self.forget();
                self.asks.truncate(1);
                return self.mind_the_sensor();
            }
            Told::Changed => return self.ask(Ask::List),
            _ => {}
        }
        let Some(ask) = self.asks.pop_front() else {
            return Vec::new();
        };
        let next = self.asks.front().map(|ask| Do::Say(Said::Want(ask.want())));
        let mut out = Vec::from_iter(next);
        out.extend(self.answered(ask, told, now));
        out
    }

    fn answered(&mut self, ask: Ask, told: Told, now: Now) -> Vec<Do> {
        let is_open = !matches!(self.view, View::Locked(_) | View::Gone(_));
        match (ask, told) {
            (Ask::Open, Told::Opened) => return self.ask(Ask::List),
            (Ask::Open, Told::Failed { said }) => {
                self.view = closed();
                // Asked again while the one before was still being taken back.
                if self.focused && said == TAKEN_BACK {
                    return self.ask(Ask::Open);
                }
                if said != TAKEN_BACK {
                    self.say(pwdxy::because(&said));
                }
            }
            (Ask::List, Told::Entries(entries)) => {
                let selected = |list: &List| list.selected().map(|e| (e.id.clone(), e.changed));
                let before = selected(&self.list);
                self.list.set(entries);
                let same = selected(&self.list) == before;
                if !same {
                    (self.shown, self.code) = (None, None);
                }
                if !is_open || (!same && matches!(self.view, View::Delete)) {
                    self.view = View::Logins;
                }
            }
            (Ask::List, Told::Failed { said }) if !is_open => self.say(pwdxy::because(&said)),
            // It locked since.
            _ if !is_open => {}
            (Ask::Password(id), Told::Given { text, .. }) if self.is_selected(&id) => {
                self.shown = Some(text);
            }
            (Ask::Code(id), Told::Given { text, left }) if self.is_selected(&id) => {
                self.code = Some(Code {
                    of: id,
                    text,
                    until: now + u64::from(left.unwrap_or(0).max(1)),
                });
            }
            (Ask::Edit(id), Told::Given { text, .. }) => {
                let entry = self.list.selected().filter(|e| e.id == id);
                if let (View::Logins, Some(entry)) = (&self.view, entry) {
                    let form = Form::of(entry.clone(), Some(text));
                    self.shown = None;
                    self.view = View::Form(Box::new(form));
                }
            }
            (Ask::Copy(_, field), Told::Copied { .. }) => {
                let until = match field.is_secret() {
                    true => now + CLEARS.as_secs(),
                    false => Now::MAX,
                };
                self.status = Some((pwdxy::copied(field), until));
            }
            (Ask::Generate, Told::Generated(text)) => {
                if let View::Form(form) = &mut self.view {
                    form.set_password(&text);
                }
            }
            (Ask::Save(want), Told::Done) => {
                (self.shown, self.code) = (None, None);
                self.view = View::Logins;
                self.say(match want {
                    Want::Add(_) => "added".into(),
                    _ => "saved".into(),
                });
                return self.ask(Ask::List);
            }
            (Ask::Delete(_), Told::Done) => {
                self.moved();
                self.view = View::Logins;
                self.say("deleted".into());
                return self.ask(Ask::List);
            }
            (ask, Told::Failed { said }) => {
                if let (Ask::Delete(_), View::Delete) = (&ask, &self.view) {
                    self.view = View::Logins;
                }
                if let (Ask::Save(_), View::Form(form)) = (&ask, &mut self.view) {
                    form.saving = false;
                }
                // One that cannot be had is not asked for again each second.
                if let Ask::Code(id) = ask {
                    self.code = Some(Code {
                        of: id,
                        text: Secret::new(""),
                        until: now + CLEARS.as_secs(),
                    });
                }
                self.say(pwdxy::because(&said));
            }
            _ => {}
        }
        Vec::new()
    }

    fn is_selected(&self, id: &str) -> bool {
        self.list.selected().is_some_and(|e| e.id == id)
    }

    fn fresh_code(&mut self, now: Now) -> Vec<Do> {
        let entry = match &self.view {
            View::Logins | View::Delete => self.list.selected().filter(|e| e.code.is_some()),
            _ => None,
        };
        match entry.map(|e| e.id.clone()) {
            Some(id) if self.code(now).is_none() => self.ask(Ask::Code(id)),
            _ => Vec::new(),
        }
    }

    fn moved(&mut self) {
        (self.shown, self.code, self.status) = (None, None, None);
    }

    fn press(&mut self, target: Target) -> Vec<Do> {
        match (target, &mut self.view) {
            (Target::Act(act), _) => return self.act(act),
            (Target::Row(id), View::Logins) => {
                if self.list.select(&id) {
                    self.moved();
                }
            }
            (Target::Search, View::Logins) => self.list.start_searching(),
            (Target::Field(at), View::Form(form)) => form.at = at.min(NAMES.len() - 1),
            (Target::Choice(at), View::Settings(picked)) => {
                *picked = at.min(CHOICES.len() - 1);
                self.status = None;
            }
            _ => {}
        }
        Vec::new()
    }

    fn key(&mut self, key: Key) -> Vec<Do> {
        if let Some(out) = self.selects(key) {
            return out;
        }
        let act = match (&mut self.view, key) {
            (View::Gone(_) | View::Locked(_), Key::Enter) => Act::Unlock,
            (View::Locked(_), Key::Char('p')) => Act::Unlock,
            (View::Delete, Key::Enter) => Act::Delete,
            (View::Delete, Key::Escape) => Act::Leave,
            (View::Delete, _) => return Vec::new(),
            (View::Gone(_) | View::Locked(_), Key::Escape | Key::Char('q')) => {
                return vec![Do::Close]
            }
            (View::Gone(_) | View::Locked(_), _) => return Vec::new(),
            (View::Logins, key) => match self.logins(key) {
                Some(act) => act,
                None => return Vec::new(),
            },
            (View::Form(form), key) => match form.key(key) {
                Pressed::Leave => Act::Leave,
                Pressed::Save => Act::Save,
                Pressed::Generate => Act::Generate,
                Pressed::Typed => return Vec::new(),
            },
            (View::Settings(at), key) => {
                let last = CHOICES.len() - 1;
                match key {
                    Key::Char('j') | Key::Down => *at = (*at + 1).min(last),
                    Key::Char('k') | Key::Up => *at = at.saturating_sub(1),
                    Key::Escape => return self.act(Act::Leave),
                    Key::Char('q') => return vec![Do::Close],
                    Key::Enter => return vec![Do::CopyLine(line(CHOICES[*at]).into())],
                    _ => return Vec::new(),
                }
                self.status = None;
                return Vec::new();
            }
        };
        self.act(act)
    }

    fn logins(&mut self, key: Key) -> Option<Act> {
        match self.list.key(key.in_a_list()?) {
            Took::Moved => self.moved(),
            Took::Yes => {}
            Took::No => {
                return Some(match key {
                    Key::Enter => Act::Copy(Field::Password),
                    Key::Char('s') => Act::Show,
                    Key::Char('u') => Act::Copy(Field::Username),
                    Key::Char('c') => Act::Copy(Field::Code),
                    Key::Char('o') => Act::Site,
                    Key::Char('e') => Act::Edit,
                    Key::Char('n') => Act::New,
                    Key::Char('d') => Act::Remove,
                    Key::Char(',') => Act::Settings,
                    Key::Char('l') => Act::Lock,
                    Key::Char('q') => Act::Close,
                    _ => return None,
                });
            }
        }
        None
    }

    fn act(&mut self, act: Act) -> Vec<Do> {
        let selected = self.list.selected();
        let id = selected.map(|e| e.id.clone());
        match (act, &mut self.view) {
            (Act::Close, _) => return vec![Do::Close],
            (Act::Unlock, View::Gone(_)) => return vec![Do::Restart],
            (Act::Unlock, View::Locked(locked)) => {
                if locked.typing {
                    return Vec::new();
                }
                self.status = None;
                let mut out = self.ask(Ask::Open);
                if self.asks.front() == Some(&Ask::Open) {
                    if let View::Locked(locked) = &mut self.view {
                        // The drawer takes the keys before the agent says so.
                        locked.typing = true;
                    }
                    out.push(Do::Say(Said::UsePassword));
                }
                return out;
            }
            (Act::Copy(field), View::Logins) => {
                let has = |e: &&Entry| field != Field::Code || e.code.is_some();
                if let Some(id) = selected.filter(has).map(|e| e.id.clone()) {
                    return self.ask(Ask::Copy(id, field));
                }
            }
            (Act::Show, View::Logins) => {
                if self.shown.take().is_none() {
                    return id.map_or_else(Vec::new, |id| self.ask(Ask::Password(id)));
                }
            }
            (Act::Site, View::Logins) => {
                let site = selected.map_or_else(String::new, |e| e.site.clone());
                if let Some(page) = page(&site) {
                    let place = site_host(&site).unwrap_or(&site);
                    self.say(format!("opening {place} in webxy"));
                    return vec![Do::Browse(page)];
                }
                self.say("this login has no page to open".into());
            }
            (Act::Edit, View::Logins) => {
                self.status = None;
                if let Some(entry) = selected.filter(|entry| entry.bare).cloned() {
                    self.moved();
                    self.view = View::Form(Box::new(Form::of(entry, None)));
                    return Vec::new();
                }
                return id.map_or_else(Vec::new, |id| self.ask(Ask::Edit(id)));
            }
            (Act::New, View::Logins) => {
                self.moved();
                self.view = View::Form(Box::default());
            }
            (Act::Remove, View::Logins) if id.is_some() => {
                self.status = None;
                self.view = View::Delete;
            }
            (Act::Delete, View::Delete) => {
                return id.map_or_else(Vec::new, |id| self.ask(Ask::Delete(id)));
            }
            (Act::Settings, View::Logins) => {
                self.moved();
                let at = CHOICES.iter().position(|c| *c == self.lock);
                self.view = View::Settings(at.unwrap_or(0));
            }
            (Act::Lock, View::Logins | View::Settings(_)) => {
                self.forget();
                return vec![Do::Say(Said::Lock)];
            }
            (Act::Generate, View::Form(form)) if !form.saving => return self.ask(Ask::Generate),
            (Act::Save, View::Form(form)) if !form.saving => {
                if form.is_unnamed() {
                    form.at = 0;
                    self.say("a login needs a name".into());
                    return Vec::new();
                }
                let Some(want) = form.want() else {
                    return self.act(Act::Leave);
                };
                form.saving = true;
                self.status = None;
                return self.ask(Ask::Save(want));
            }
            (Act::Leave, View::Form(_) | View::Delete | View::Settings(_)) => {
                self.status = None;
                self.view = View::Logins;
            }
            _ => {}
        }
        Vec::new()
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use webxy_vault::pwdxy::Fields;

    const LOCKED: Told = Told::Locked {
        shut: false,
        finger: Finger::Reading,
        misses: 0,
        typing: false,
        pin: false,
        why: None,
    };

    pub fn entries() -> Vec<Entry> {
        let entry = |title: &str, name: &str, site: &str| Entry {
            id: title.to_lowercase(),
            title: title.into(),
            name: name.into(),
            site: site.into(),
            changed: 1_794_657_600,
            ..Entry::default()
        };
        vec![
            entry("Fjellbanken", "ada", "fjellbanken.example"),
            Entry {
                code: Some(30),
                passkey: Some(1_794_657_600),
                ..entry("Havn Forge", "ada", "https://git.havn.example/login")
            },
            entry("Router", "admin", ""),
        ]
    }

    pub fn given(text: &str, left: Option<u32>) -> Told {
        let text = Secret::new(text);
        Told::Given { text, left }
    }

    pub fn opened() -> App {
        let mut app = App::new("~/ada.kdbx".into(), VaultLock::Day);
        app.on(Event::Focus(true), 0);
        app.on(Event::Told(LOCKED), 0);
        app.on(Event::Told(Told::Opened), 0);
        app.on(Event::Told(Told::Entries(entries())), 0);
        app
    }

    fn press(app: &mut App, keys: &str) -> Vec<Do> {
        let press = |c| app.on(Event::Key(Key::Char(c)), 0);
        keys.chars().flat_map(press).collect()
    }

    fn told(app: &mut App, told: Told) -> Vec<Do> {
        app.on(Event::Told(told), 0)
    }

    fn want(entry: &str, deed: Deed) -> Do {
        let entry = entry.into();
        Do::Say(Said::Want(Want::To { entry, deed }))
    }

    fn failed(said: &str) -> Told {
        Told::Failed { said: said.into() }
    }

    fn is_locked(app: &App) -> bool {
        matches!(app.view, View::Locked(_))
    }

    #[test]
    fn it_asks_for_the_finger_only_while_it_has_the_keys() {
        let mut app = App::new(String::new(), VaultLock::Day);
        let open = Do::Say(Said::Want(Want::Open));
        assert_eq!(app.on(Event::Focus(true), 0), std::slice::from_ref(&open));
        told(&mut app, LOCKED);
        assert_eq!(app.on(Event::Focus(false), 0), [Do::Say(Said::Cancel)]);
        assert_eq!(app.on(Event::Focus(true), 0), []);
        assert_eq!(
            told(&mut app, failed(TAKEN_BACK)),
            std::slice::from_ref(&open)
        );

        // The drawer takes the keys, and that is not somebody leaving.
        assert_eq!(
            app.on(Event::Key(Key::Enter), 0),
            [Do::Say(Said::UsePassword)]
        );
        assert_eq!(app.on(Event::Focus(false), 0), []);
        assert_eq!(
            told(&mut app, Told::Opened),
            [Do::Say(Said::Want(Want::List))]
        );
    }

    #[test]
    fn a_vault_that_locks_takes_everything_off_the_window() {
        for keys in ["js", "je", "n", ","] {
            let mut app = opened();
            press(&mut app, keys);
            told(&mut app, given("redden", None));
            app.on(Event::Seen, 0);
            told(&mut app, Told::Shut);
            assert!(is_locked(&app) && app.list.is_empty(), "{keys}");
            assert!(app.password().is_none() && app.code(0).is_none());
            // The answer to what was asked before it locked.
            told(&mut app, given("105746", Some(18)));
            assert!(is_locked(&app) && app.code(0).is_none());
        }
        let mut app = opened();
        assert_eq!(press(&mut app, "l"), [Do::Say(Said::Lock)]);
        assert!(is_locked(&app) && app.list.is_empty());
    }

    #[test]
    fn a_login_with_only_a_passkey_is_edited_with_no_password_to_ask_for() {
        let mut app = App::new("~/ada.kdbx".into(), VaultLock::Day);
        app.on(Event::Focus(true), 0);
        app.on(Event::Told(Told::Opened), 0);
        let only = Entry {
            bare: true,
            passkey: Some(1_794_657_600),
            ..entries().remove(0)
        };
        app.on(Event::Told(Told::Entries(vec![only])), 0);
        assert_eq!(press(&mut app, "e"), []);
        assert_eq!(app.status(), "editing Fjellbanken");
        app.on(Event::Key(Key::Tab), 0);
        app.on(Event::Key(Key::Tab), 0);
        press(&mut app, "s");
        let named = Deed::Change(Fields {
            title: Some("Fjellbankens".into()),
            ..Fields::default()
        });
        assert_eq!(
            app.on(Event::Key(Key::Ctrl('s')), 0),
            [want("fjellbanken", named)]
        );
    }

    fn copies(text: &str, clears: bool) -> [Do; 1] {
        [Do::Copy(Secret::new(text), clears)]
    }

    fn drag(app: &mut App, on: On, from: usize, to: usize) {
        app.on(Event::Point(on, from, Point::Press), 0);
        app.on(Event::Point(on, to, Point::Extend), 0);
    }

    const COPY: Event = Event::Key(Key::Ctrl('c'));

    #[test]
    fn what_a_login_shows_is_selected_with_the_mouse_and_copied() {
        let mut app = opened();
        assert_eq!(app.on(COPY, 0), []);
        drag(&mut app, On::Username, 3, 1);
        assert_eq!(app.picked(On::Username), Some((1, 3)));
        assert_eq!(app.on(COPY, 0), copies("da", false));
        app.on(Event::Point(On::Site, 4, Point::Twice), 0);
        assert_eq!(app.picked(On::Username), None, "one at a time");
        assert_eq!(app.on(COPY, 0), copies("fjellbanken.example", false));
        app.on(Event::PressNothing, 0);
        assert_eq!(app.on(COPY, 0), []);
        drag(&mut app, On::Username, 0, 1);
        app.on(Event::Press(Target::Row("router".into())), 0);
        assert_eq!(app.on(COPY, 0), []);
    }

    #[test]
    fn a_selected_password_is_a_password_on_the_clipboard_and_goes_when_it_is_hidden() {
        let mut app = opened();
        drag(&mut app, On::Password, 0, 3);
        assert_eq!(app.on(COPY, 0), [], "it is not shown");
        press(&mut app, "s");
        told(&mut app, given("redden", None));
        drag(&mut app, On::Password, 0, 3);
        assert_eq!(app.on(COPY, 0), copies("red", true));
        let all = want("fjellbanken", Deed::Copy(Field::Password));
        app.on(Event::Point(On::Password, 0, Point::Twice), 0);
        assert_eq!(app.on(COPY, 0), [all]);
        press(&mut app, "s");
        assert_eq!(app.picked(On::Password), None);
        assert_eq!(app.on(COPY, 0), []);
    }

    #[test]
    fn half_a_code_is_copied_without_its_gap_and_the_next_code_is_not_selected() {
        let mut app = opened();
        press(&mut app, "j");
        let code = |app: &mut App, text| {
            app.on(Event::Seen, 0);
            told(app, given(text, Some(30)));
        };
        code(&mut app, "105746");
        drag(&mut app, On::Code, 1, 5);
        assert_eq!(app.on(COPY, 0), copies("057", true));
        app.on(Event::Seen, 30);
        assert_eq!(app.picked(On::Code), None);
    }

    #[test]
    fn a_form_and_the_search_take_what_is_pasted_in_place_of_what_is_selected() {
        let mut app = opened();
        press(&mut app, "e");
        told(&mut app, given("redden", None));
        let ctrl = |app: &mut App, c| app.on(Event::Key(Key::Ctrl(c)), 0);
        ctrl(&mut app, 'a');
        assert_eq!(ctrl(&mut app, 'x'), copies("redden", true));
        assert_eq!(ctrl(&mut app, 'v'), [Do::Paste]);
        app.on(Event::Pasted(Ok(Secret::new("newden\n"))), 0);
        app.on(Event::Point(On::Field(1), 0, Point::Press), 0);
        app.on(Event::Point(On::Field(1), 2, Point::Extend), 0);
        assert_eq!(ctrl(&mut app, 'c'), copies("ad", false));
        app.on(Event::Pasted(Ok(Secret::new("lin"))), 0);
        let changed = Deed::Change(Fields {
            name: Some("lina".into()),
            password: Some(Secret::new("newden")),
            ..Fields::default()
        });
        assert_eq!(ctrl(&mut app, 's'), [want("fjellbanken", changed)]);

        let mut app = opened();
        assert_eq!(ctrl(&mut app, 'v'), [], "nothing is typed into");
        press(&mut app, "/x");
        ctrl(&mut app, 'a');
        app.on(Event::Pasted(Ok(Secret::new("router"))), 0);
        assert_eq!(app.list.selected().unwrap().title, "Router");
        app.on(Event::Pasted(Err("no".into())), 0);
        assert_eq!(app.status(), "no");
    }

    #[test]
    fn q_closes_the_window_wherever_no_text_is_typed_and_nothing_is_to_be_deleted() {
        let close = [Do::Close];
        assert_eq!(press(&mut opened(), "q"), close);
        assert_eq!(press(&mut opened(), ",q"), close);
        let mut app = opened();
        told(&mut app, Told::Shut);
        assert_eq!(press(&mut app, "q"), close);
        app.on(Event::Gone("away".into()), 0);
        assert_eq!(press(&mut app, "q"), close);
        for typed in ["/q", "nq", "dq"] {
            assert!(!press(&mut opened(), typed).contains(&Do::Close), "{typed}");
        }
    }

    #[test]
    fn a_change_from_another_device_shows_and_hides_what_it_made_old() {
        let list = Do::Say(Said::Want(Want::List));
        let show = |app: &mut App| {
            press(app, "s");
            told(app, given("redden", None));
            assert_eq!(told(app, Told::Changed), std::slice::from_ref(&list));
        };
        let mut app = opened();
        show(&mut app);
        told(&mut app, Told::Entries(entries()));
        assert_eq!(app.password(), Some("redden"), "it is as it was");

        show(&mut app);
        let mut newer = entries();
        newer[0].changed += 1;
        told(&mut app, Told::Entries(newer));
        assert_eq!(app.password(), None);

        press(&mut app, "s");
        told(&mut app, given("redden", None));
        press(&mut app, "d");
        told(&mut app, Told::Changed);
        told(&mut app, Told::Entries(entries()[1..].to_vec()));
        assert_eq!(app.password(), None);
        assert!(matches!(app.view, View::Logins), "nor is another deleted");
    }

    #[test]
    fn a_password_that_is_shown_goes_with_the_next_login() {
        let mut app = opened();
        let show = Deed::Show(Field::Password);
        assert_eq!(press(&mut app, "s"), [want("fjellbanken", show.clone())]);
        told(&mut app, given("redden", None));
        assert_eq!(app.password(), Some("redden"));
        press(&mut app, "j");
        assert_eq!(app.password(), None);

        // Nor does one show that comes too late.
        assert_eq!(press(&mut app, "s"), [want("havn forge", show)]);
        press(&mut app, "k");
        told(&mut app, given("too-late", None));
        assert_eq!(app.password(), None);

        press(&mut app, "s");
        told(&mut app, given("redden", None));
        press(&mut app, "s");
        assert_eq!(app.password(), None);
    }

    #[test]
    fn a_copy_is_the_agents_to_make_and_is_said_for_as_long_as_it_lasts() {
        let mut app = opened();
        let copy = want("fjellbanken", Deed::Copy(Field::Password));
        assert_eq!(app.on(Event::Key(Key::Enter), 0), [copy]);
        app.on(Event::Told(Told::Copied { clears: Some(30) }), 5);
        assert_eq!(
            app.status(),
            "password copied · the clipboard clears in 30 s"
        );
        app.on(Event::Seen, 34);
        assert!(app.ticks() && app.status().starts_with("password copied"));
        app.on(Event::Seen, 35);
        assert_eq!(app.status(), "open · locks after 24 hours");
        assert_eq!(press(&mut app, "c"), [], "it has no code");
    }

    #[test]
    fn the_code_of_the_selected_login_is_asked_for_as_each_runs_out() {
        let mut app = opened();
        assert_eq!(app.on(Event::Seen, 0), []);
        press(&mut app, "j");
        let code = want("havn forge", Deed::Show(Field::Code));
        assert_eq!(app.on(Event::Seen, 100), std::slice::from_ref(&code));
        assert_eq!(app.on(Event::Seen, 100), []);
        app.on(Event::Told(given("105746", Some(18))), 100);
        assert_eq!(app.code(101), Some(("105746", 17)));
        assert_eq!(app.on(Event::Seen, 117), []);
        assert_eq!(app.on(Event::Seen, 118), [code]);
        told(&mut app, failed("The vault said: no."));
        assert_eq!(app.on(Event::Seen, 1), []);
    }

    #[test]
    fn one_thing_is_asked_at_a_time() {
        let mut app = opened();
        press(&mut app, "j");
        assert_eq!(app.on(Event::Seen, 0).len(), 1);
        assert_eq!(press(&mut app, "s"), []);
        let next = told(&mut app, given("105746", Some(18)));
        assert_eq!(next, [want("havn forge", Deed::Show(Field::Password))]);
    }

    #[test]
    fn a_change_sends_what_changed_and_a_refusal_keeps_what_was_typed() {
        let mut app = opened();
        press(&mut app, "e");
        told(&mut app, given("redden", None));
        press(&mut app, "2");
        let save = app.on(Event::Key(Key::Ctrl('s')), 0);
        let [Do::Say(Said::Want(Want::To {
            deed: Deed::Change(fields),
            ..
        }))] = &save[..]
        else {
            panic!("{save:?}");
        };
        assert_eq!(fields.password, Some(Secret::new("redden2")));
        assert_eq!(
            (&fields.title, &fields.name, &fields.site),
            (&None, &None, &None)
        );
        told(&mut app, failed("The vault said: the file is read-only."));
        assert_eq!(app.status(), "the vault said: the file is read-only");
        assert_eq!(app.on(Event::Key(Key::Ctrl('s')), 0), save);
        let list = Do::Say(Said::Want(Want::List));
        assert_eq!(told(&mut app, Told::Done), [list]);
        assert!(matches!(app.view, View::Logins));

        press(&mut app, "e");
        told(&mut app, given("redden2", None));
        assert_eq!(app.on(Event::Key(Key::Ctrl('s')), 0), [], "nothing changed");
        assert!(matches!(app.view, View::Logins));
    }

    #[test]
    fn a_new_login_needs_a_name_and_can_have_a_password_made_up() {
        let mut app = opened();
        press(&mut app, "n");
        assert_eq!(app.on(Event::Key(Key::Ctrl('s')), 0), []);
        assert_eq!(app.status(), "a login needs a name");
        press(&mut app, "Harbour");
        let generate = Do::Say(Said::Want(Want::Generate));
        assert_eq!(app.on(Event::Key(Key::Ctrl('g')), 0), [generate]);
        told(&mut app, Told::Generated(Secret::new("made-up")));
        let save = app.on(Event::Key(Key::Ctrl('s')), 0);
        let [Do::Say(Said::Want(Want::Add(fields)))] = &save[..] else {
            panic!("{save:?}");
        };
        assert_eq!(fields.title.as_deref(), Some("Harbour"));
        assert_eq!(fields.password, Some(Secret::new("made-up")));
    }

    #[test]
    fn letters_typed_into_a_search_do_nothing_else() {
        let mut app = opened();
        assert_eq!(press(&mut app, "/slock"), []);
        assert_eq!(
            (app.list.search().text(), app.types()),
            ("slock", Some(false))
        );
        app.on(Event::Key(Key::Escape), 0);
        assert_eq!(app.types(), None);
    }

    #[test]
    fn the_config_file_is_never_written_and_its_line_is_copied() {
        let mut app = opened();
        press(&mut app, ",k");
        assert_eq!(app.status(), "the choice is made in config.toml");
        let line = Do::CopyLine("lock_after = \"10m\"".into());
        assert_eq!(app.on(Event::Key(Key::Enter), 0), [line]);
    }

    #[test]
    fn only_a_page_is_opened() {
        let page = |site| page(site);
        assert_eq!(page("a.test/x").as_deref(), Some("https://a.test/x"));
        assert_eq!(page("http://a.test").as_deref(), Some("http://a.test"));
        for odd in [
            "",
            "--proxy=x",
            "file:///etc/passwd",
            "a.test b",
            "https://",
        ] {
            assert_eq!(page(odd), None, "{odd}");
        }
    }

    #[test]
    fn with_no_agent_enter_starts_over() {
        let mut app = opened();
        app.on(Event::Gone("the vault stopped".into()), 0);
        assert!(app.list.is_empty());
        assert_eq!(app.on(Event::Key(Key::Enter), 0), [Do::Restart]);
    }

    #[test]
    fn a_login_is_deleted_after_a_yes_and_a_refusal_says_why() {
        let mut app = opened();
        let delete = |app: &App| {
            let entry = app.list.selected().unwrap().id.clone();
            let deed = Deed::Delete;
            vec![Do::Say(Said::Want(Want::To { entry, deed }))]
        };
        assert_eq!(app.on(Event::Key(Key::Char('d')), 0), []);
        assert_eq!(app.on(Event::Key(Key::Char('d')), 0), []);
        assert_eq!(app.on(Event::Key(Key::Escape), 0), []);
        assert!(matches!(app.view, View::Logins));

        app.on(Event::Key(Key::Char('d')), 0);
        let asked = app.on(Event::Key(Key::Enter), 0);
        assert_eq!(asked, delete(&app));
        let said = "The vault's recycle bin is off.".into();
        app.on(Event::Told(Told::Failed { said }), 0);
        assert!(matches!(app.view, View::Logins));
        assert_eq!(app.status(), "the vault's recycle bin is off");

        app.on(Event::Key(Key::Char('d')), 0);
        app.on(Event::Key(Key::Enter), 0);
        let out = app.on(Event::Told(Told::Done), 0);
        assert_eq!(out, [Do::Say(Said::Want(Want::List))]);
        assert_eq!(app.status(), "deleted");
    }
}
