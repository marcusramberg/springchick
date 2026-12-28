use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, glib};
use sc_fingerprint::ridges::{RIDGES, SQUEEZE};
use webxy_vault::names::{host, plain, short_host};
use webxy_vault::wire::{Account, Finger, Kind, Purpose, Said, Told};

use crate::chrome;
use crate::wire::Window;

/// What the title has room for beside its words.
const HOST: usize = 27;
const WIDTH: i32 = 312;
/// A window under this gets the drawer as a sheet at its foot.
const SHEET: i32 = 480;
const MARK: i32 = 44;
const SAVE: &str = "Save this login?";
const UPDATE: &str = "Update the password?";
/// A page opened it, maybe in the middle of a word.
const DEAF: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Enter,
    P,
    Escape,
    Move,
}

impl Key {
    fn name(self) -> &'static str {
        match self {
            Key::Enter => "↵",
            Key::P => "p",
            Key::Escape => "esc",
            Key::Move => "j/k",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Does {
    Say(Said),
    /// The row that is selected.
    Choose,
    Move,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Act {
    key: Key,
    label: &'static str,
    does: Does,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    id: String,
    name: String,
    sub: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Prompt {
    asks: String,
    finger: bool,
    says: &'static str,
    wrong: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Drawer {
    title: String,
    section: Option<&'static str>,
    fields: Vec<(&'static str, String)>,
    rows: Vec<Row>,
    note: Option<String>,
    prompt: Option<Prompt>,
    acts: Vec<Act>,
    /// Nobody asked for it: it leaves the keyboard where it is.
    offer: bool,
    busy: bool,
}

impl Drawer {
    fn does(&self, key: Key, since: Duration) -> Option<Does> {
        if since < DEAF && key != Key::Escape {
            return None;
        }
        let act = self.acts.iter().find(|act| act.key == key);
        act.map(|act| act.does.clone())
    }
}

fn act(key: Key, label: &'static str, does: Does) -> Act {
    Act { key, label, does }
}

fn cancel(label: &'static str) -> Act {
    act(Key::Escape, label, Does::Cancel)
}

fn row(account: &Account, sub: Option<String>) -> Row {
    let name = plain(&account.name);
    Row {
        id: account.id.clone(),
        name: if name.is_empty() {
            "no name".into()
        } else {
            name
        },
        sub,
    }
}

/// The entry's title, where it says more than the site does.
fn entry(title: &str, site: &str) -> Option<String> {
    let host = site.split(':').next().unwrap_or(site);
    let title = plain(title);
    let own = title.is_empty() || title == host || title == format!("{host} (Passkey)");
    (!own).then_some(title)
}

fn typed_elsewhere(asks: &'static str, typing: bool) -> Prompt {
    Prompt {
        asks: asks.into(),
        says: if typing {
            "Type it in the Vault drawer."
        } else {
            "Typed in the Vault drawer, never here."
        },
        ..Prompt::default()
    }
}

fn choosing(
    title: String,
    section: &'static str,
    site: &str,
    accounts: &[Account],
    label: &'static str,
) -> Drawer {
    Drawer {
        title,
        section: Some(section),
        rows: accounts
            .iter()
            .map(|a| row(a, entry(&a.title, site)))
            .collect(),
        acts: vec![
            act(Key::Move, "choose", Does::Move),
            act(Key::Enter, label, Does::Choose),
            cancel("cancel"),
        ],
        ..Drawer::default()
    }
}

pub fn drawer(told: &Told) -> Option<Drawer> {
    let use_password = |key| act(key, "use the password", Does::Say(Said::UsePassword));
    Some(match told {
        Told::Unlock { origin, typing } => Drawer {
            title: short_host(host(origin), HOST),
            prompt: Some(typed_elsewhere(
                "locked, and needs the vault password",
                *typing,
            )),
            acts: vec![use_password(Key::Enter), cancel("cancel")],
            ..Drawer::default()
        },
        Told::Approve {
            what,
            site,
            accounts,
            chosen,
            name,
            joins,
            verified,
            finger,
            misses,
            pin,
            typing,
        } => {
            let use_it = |key| match pin {
                true => act(key, "use the PIN", Does::Say(Said::UsePassword)),
                false => use_password(key),
            };
            let short = short_host(site, HOST);
            let account = accounts.iter().find(|a| a.id == *chosen);
            if (what, account) == (&Purpose::Passkey(Kind::Get), None) {
                let title = format!("Sign in to {short}?");
                return Some(choosing(title, "passkeys", site, accounts, "use"));
            }
            let new = Account {
                id: String::new(),
                name: name.clone(),
                title: String::new(),
            };
            let titled = account.and_then(|a| entry(&a.title, site));
            let joins = joins.as_ref().map(|login| match entry(login, site) {
                Some(login) => format!("it goes into “{login}”"),
                None => "it goes into your login here".into(),
            });
            let (title, section, sub, asks, yes) = match (what, account) {
                (Purpose::Passkey(Kind::Get), _) => (
                    format!("Sign in to {short}?"),
                    Some("passkeys"),
                    titled,
                    "webxy asks to use this passkey".into(),
                    "sign in",
                ),
                (Purpose::Passkey(Kind::Create), None) => (
                    "Make a passkey?".into(),
                    None,
                    Some(short),
                    joins
                        .clone()
                        .unwrap_or_else(|| "it is kept in your vault".into()),
                    "make it",
                ),
                (Purpose::Passkey(Kind::Create), Some(_)) => (
                    "Replace your passkey?".into(),
                    None,
                    Some(short),
                    "the one you have stops working".into(),
                    "replace",
                ),
                (Purpose::Fill, account) => (
                    short,
                    Some("logins"),
                    titled,
                    match account.map(|a| plain(&a.name)).unwrap_or_default() {
                        name if name.is_empty() => "locked, and needed to fill it in".into(),
                        name => format!("locked, and needed to fill {name}"),
                    },
                    "fill in",
                ),
                (Purpose::Save, None) => (
                    SAVE.into(),
                    None,
                    Some(short),
                    "locked, and needed to save it".into(),
                    "save",
                ),
                (Purpose::Save, Some(_)) => (
                    UPDATE.into(),
                    None,
                    Some(short),
                    "locked, and needed to update it".into(),
                    "update",
                ),
            };
            let (prompt, first) = if *verified {
                (None, act(Key::Enter, yes, Does::Say(Said::Approve)))
            } else if *typing || *finger == Finger::Off {
                let prompt = typed_elsewhere(
                    match pin {
                        true => "it needs the vault's PIN",
                        false => "it needs the vault password",
                    },
                    *typing,
                );
                (Some(prompt), use_it(Key::Enter))
            } else {
                let tries = if *misses == 1 { "try" } else { "tries" };
                let prompt = Prompt {
                    asks,
                    finger: true,
                    says: "Touch the sensor",
                    wrong: match finger {
                        Finger::Missed => Some(format!("Not this finger · {misses} {tries}")),
                        Finger::Unclear => Some("Not read well".into()),
                        _ => None,
                    },
                };
                (Some(prompt), use_it(Key::P))
            };
            Drawer {
                title,
                section,
                rows: vec![row(account.unwrap_or(&new), sub)],
                note: joins.filter(|_| *verified),
                prompt,
                acts: vec![first, cancel("cancel")],
                ..Drawer::default()
            }
        }
        Told::Accounts { site, accounts } => {
            choosing(short_host(site, HOST), "logins", site, accounts, "fill in")
        }
        Told::Offer {
            site,
            name,
            known,
            joins,
            locked,
            typing,
        } => {
            let name = plain(name);
            let yes = |label| {
                let said = if *locked {
                    Said::UsePassword
                } else {
                    Said::Approve
                };
                vec![act(Key::Enter, label, Does::Say(said)), cancel("not now")]
            };
            if *known {
                let account = Account {
                    id: String::new(),
                    name,
                    title: String::new(),
                };
                return Some(Drawer {
                    title: UPDATE.into(),
                    rows: vec![row(&account, Some(short_host(site, HOST)))],
                    note: Some(
                        "It differs from the saved one. The old one is kept in its history.".into(),
                    ),
                    acts: yes("update"),
                    offer: true,
                    ..Drawer::default()
                });
            }
            let mut fields = vec![("site", site.clone())];
            if !name.is_empty() {
                fields.push(("username", name));
            }
            // As many dots whatever its length.
            fields.push(("password", "•".repeat(12)));
            Drawer {
                title: SAVE.into(),
                fields,
                note: match (locked, typing) {
                    (_, true) => Some("Type the vault password in the Vault drawer.".into()),
                    (true, false) => Some("It needs the vault password.".into()),
                    _ => joins.then(|| "It goes into the entry of your passkey.".into()),
                },
                acts: yes("save"),
                offer: true,
                ..Drawer::default()
            }
        }
        Told::Working => Drawer {
            title: "Asking the vault…".into(),
            acts: vec![cancel("cancel")],
            busy: true,
            ..Drawer::default()
        },
        Told::Done { .. } | Told::Login { .. } | Told::Saved | Told::Failed { .. } => return None,
    })
}

struct State {
    shown: Option<Drawer>,
    opened: Instant,
    row: usize,
    /// The page has a login to fill in.
    fields: bool,
}

#[derive(Clone)]
pub struct Panel {
    window: Window,
    over: gtk::Overlay,
    scrim: gtk::Box,
    all: gtk::Box,
    /// Joins the key button to the drawer, over the line between them.
    joint: gtk::Box,
    key: gtk::Button,
    sheet: Rc<Cell<bool>>,
    state: Rc<RefCell<State>>,
    pub view: glib::WeakRef<webkit::WebView>,
}

fn label(text: &str, class: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes([class])
        .build()
}

fn mark() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(MARK)
        .content_height(MARK)
        .css_classes(["webxy-mark"])
        .build();
    area.set_draw_func(|area, cr, _, _| {
        let part = f64::from;
        let colour = area.color();
        cr.set_source_rgba(
            part(colour.red()),
            part(colour.green()),
            part(colour.blue()),
            part(colour.alpha()),
        );
        let size = f64::from(MARK);
        let scale = size / 52.0;
        cr.translate(size / 2.0, size / 2.0 + 9.0 * scale);
        cr.scale(scale, scale);
        cr.set_line_width(2.0);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        for (radius, from, to) in RIDGES {
            let _ = cr.save();
            cr.scale(part(SQUEEZE), 1.0);
            cr.new_sub_path();
            cr.arc(
                0.0,
                0.0,
                part(radius),
                part(from).to_radians(),
                part(to).to_radians(),
            );
            let _ = cr.restore();
        }
        let _ = cr.stroke();
    });
    area
}

fn flat(child: &impl IsA<gtk::Widget>, classes: &[&str]) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(child)
        .has_frame(false)
        // A press on an offer leaves the keyboard with the page.
        .focus_on_click(false)
        .build();
    button.set_css_classes(classes);
    button
}

impl Panel {
    pub fn new(window: Window, column: &impl IsA<gtk::Widget>) -> Self {
        let boxed = |class: &str| {
            let one = gtk::Box::new(gtk::Orientation::Vertical, 0);
            one.add_css_class(class);
            one.set_visible(false);
            one
        };
        let all = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .accessible_role(gtk::AccessibleRole::Dialog)
            .focusable(true)
            .visible(false)
            .css_classes(["webxy-drawer"])
            .build();
        let panel = Self {
            window,
            over: gtk::Overlay::builder().child(column).build(),
            scrim: boxed("webxy-scrim"),
            all,
            joint: boxed("webxy-joint"),
            key: chrome::button(chrome::Icon::Key, "Fill in the login"),
            sheet: Rc::default(),
            state: Rc::new(RefCell::new(State {
                shown: None,
                opened: Instant::now(),
                row: 0,
                fields: false,
            })),
            view: glib::WeakRef::new(),
        };
        panel.key.set_visible(false);
        for one in [&panel.scrim, &panel.all, &panel.joint] {
            panel.over.add_overlay(one);
        }
        panel.place();
        panel.listen();
        panel
    }

    pub fn widget(&self) -> &gtk::Overlay {
        &self.over
    }

    /// For the address bar, shown on a page with a login to fill in, and while the drawer is open.
    pub fn key(&self) -> &gtk::Button {
        &self.key
    }

    fn place(&self) {
        let (scrim, joint) = (self.scrim.downgrade(), self.joint.downgrade());
        let (key, sheet) = (self.key.downgrade(), self.sheet.clone());
        let window = self.window;
        self.over.connect_get_child_position(move |over, child| {
            let (width, height) = (over.width(), over.height());
            if sheet.replace(width < SHEET) != (width < SHEET) {
                glib::idle_add_local_once(move || again(window));
            }
            if scrim.upgrade().is_some_and(|s| s == *child) {
                return Some(gdk::Rectangle::new(0, 0, width, height));
            }
            let top = chrome::BAR - (chrome::BAR - chrome::CONTROL) / 2;
            if joint.upgrade().is_some_and(|j| j == *child) {
                let at = key.upgrade()?.compute_bounds(over)?;
                let (x, wide) = (at.x() as i32, at.width() as i32);
                return Some(gdk::Rectangle::new(x, top - 1, wide, 2));
            }
            let side = if sheet.get() { 18 } else { chrome::END };
            let wide = (width - 2 * side).max(1);
            let wide = if sheet.get() { wide } else { wide.min(WIDTH) };
            let (_, tall, ..) = child.measure(gtk::Orientation::Vertical, wide);
            // In a low window the foot stays in sight and the rest scrolls.
            let (y, tall) = if sheet.get() {
                let tall = tall.min(height - 28 - chrome::GAP).max(1);
                (height - tall - 28, tall)
            } else {
                (top, tall.min(height - top - chrome::GAP).max(1))
            };
            Some(gdk::Rectangle::new(width - side - wide, y, wide, tall))
        });
    }

    fn listen(&self) {
        let window = self.window;
        let press = gtk::GestureClick::new();
        let state = self.state.clone();
        press.connect_released(move |_, _, _, _| {
            // The second tap of a double tap on the page.
            if state.borrow().opened.elapsed() >= DEAF {
                super::cancel(window);
            }
        });
        self.scrim.add_controller(press);

        let keyboard = gtk::EventControllerFocus::new();
        keyboard.connect_contains_focus_notify(move |_| {
            glib::idle_add_local_once(move || again(window));
        });
        self.all.add_controller(keyboard);

        let keys = gtk::EventControllerKey::new();
        let state = self.state.clone();
        keys.connect_key_pressed(move |_, key, _, held| {
            let with = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK;
            if held.intersects(with) {
                return glib::Propagation::Proceed;
            }
            let (key, step) = match key {
                gdk::Key::Escape => (Key::Escape, 0),
                gdk::Key::Return | gdk::Key::KP_Enter => (Key::Enter, 0),
                gdk::Key::p | gdk::Key::P => (Key::P, 0),
                gdk::Key::j | gdk::Key::Down => (Key::Move, 1),
                gdk::Key::k | gdk::Key::Up => (Key::Move, -1),
                _ => return glib::Propagation::Proceed,
            };
            let does = {
                let mut state = state.borrow_mut();
                let since = state.opened.elapsed();
                let does = state.shown.as_ref().and_then(|now| now.does(key, since));
                if does == Some(Does::Move) {
                    let rows = state.shown.as_ref().map_or(0, |now| now.rows.len());
                    let to = state.row.saturating_add_signed(step);
                    state.row = to.min(rows.saturating_sub(1));
                }
                does
            };
            if let Some(does) = does {
                perform(&state, window, &does);
            }
            glib::Propagation::Stop
        });
        self.all.add_controller(keys);
    }

    pub fn fields(&self, there: bool) {
        self.state.borrow_mut().fields = there;
        self.key.set_visible(there || self.is_open());
    }

    pub fn is_open(&self) -> bool {
        self.all.is_visible()
    }

    pub fn has_keyboard(&self) -> bool {
        let focus = self.all.root().and_then(|root| root.focus());
        focus.is_some_and(|focus| focus == self.all || focus.is_ancestor(&self.all))
    }

    pub fn take_keyboard(&self) {
        // `grab_focus` on a box is for its first child.
        if let Some(root) = self.all.root() {
            root.set_focus(Some(&self.all));
        }
    }

    pub fn hide(&self) {
        let fields = {
            let mut state = self.state.borrow_mut();
            state.shown = None;
            state.fields
        };
        for one in [&self.all, &self.scrim, &self.joint] {
            one.set_visible(false);
        }
        self.key.remove_css_class("open");
        self.key.set_visible(fields);
    }

    pub fn show(&self, mut now: Drawer) {
        let keyboard = {
            let mut state = self.state.borrow_mut();
            let before = state.shown.take();
            if let (true, Some(before)) = (now.busy, &before) {
                // What was asked stays in sight while the vault answers.
                now = Drawer {
                    busy: true,
                    acts: now.acts,
                    ..before.clone()
                };
            }
            let fresh = before.as_ref().is_none_or(|b| b.offer != now.offer);
            if fresh {
                state.opened = Instant::now();
            }
            if before.is_none_or(|b| b.rows != now.rows) {
                state.row = 0;
            }
            let keyboard = !now.offer;
            state.shown = Some(now);
            keyboard
        };
        self.all.set_visible(true);
        if keyboard {
            self.take_keyboard();
        }
        self.render();
    }

    fn render(&self) {
        let state = self.state.borrow();
        let Some(now) = &state.shown else {
            return;
        };
        let (window, sheet, keyed) = (self.window, self.sheet.get(), self.has_keyboard());
        let selected = state.row;
        // The focus may be on a word that is about to go.
        if keyed {
            self.take_keyboard();
        }
        while let Some(old) = self.all.first_child() {
            self.all.remove(&old);
        }
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        self.all
            .update_property(&[gtk::accessible::Property::Label(&now.title)]);
        body.append(&label(&now.title, "webxy-title"));
        if let Some(section) = now.section {
            body.append(&label(section, "webxy-section"));
        }
        for (name, text) in &now.fields {
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            line.add_css_class("webxy-line");
            let name = label(name, "webxy-name");
            name.set_width_request(84);
            // The end of a host says whose it is.
            let text = gtk::Label::builder()
                .label(text)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::Start)
                .build();
            line.append(&name);
            line.append(&text);
            body.append(&line);
        }
        let choosing = now.acts.iter().any(|act| act.does == Does::Choose);
        for (at, row) in now.rows.iter().enumerate() {
            let words = gtk::Box::new(gtk::Orientation::Vertical, 0);
            words.set_valign(gtk::Align::Center);
            words.append(&label(&row.name, "webxy-account"));
            if let Some(sub) = &row.sub {
                words.append(&label(sub, "webxy-small"));
            }
            let mut classes = vec!["webxy-row"];
            if sheet {
                classes.push("finger");
            }
            if !choosing || at == selected {
                let soft = now.offer && !keyed;
                classes.push(if soft { "soft" } else { "chosen" });
            }
            let button = flat(&words, &classes);
            button.set_can_target(choosing);
            button.set_focusable(choosing);
            let all = self.state.clone();
            button.connect_clicked(move |_| {
                all.borrow_mut().row = at;
                perform(&all, window, &Does::Choose);
            });
            body.append(&button);
        }
        if let Some(note) = &now.note {
            body.append(&label(note, "webxy-note"));
        }
        if let Some(prompt) = &now.prompt {
            let ask = gtk::Box::new(gtk::Orientation::Vertical, 0);
            ask.add_css_class("webxy-prompt");
            ask.append(&label(&prompt.asks, "webxy-small"));
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            if prompt.finger {
                line.append(&mark());
            }
            let says = label(prompt.says, "webxy-says");
            says.set_hexpand(true);
            line.append(&says);
            ask.append(&line);
            if let Some(wrong) = &prompt.wrong {
                ask.append(&label(wrong, "webxy-wrong"));
            }
            body.append(&ask);
        }
        let scroll = gtk::ScrolledWindow::builder()
            .child(&body)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .vexpand(true)
            .focusable(false)
            .build();
        self.all.append(&scroll);
        self.all.append(&self.foot(now, sheet, keyed));

        self.scrim.set_visible(sheet && !now.offer);
        self.joint.set_visible(!sheet);
        self.key.set_visible(true);
        if sheet {
            self.key.remove_css_class("open");
        } else {
            self.key.add_css_class("open");
        }
        self.over.queue_allocate();
    }

    fn foot(&self, now: &Drawer, sheet: bool, keyed: bool) -> gtk::Box {
        let foot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        foot.add_css_class("webxy-foot");
        let window = self.window;
        let words = sheet || !keyed;
        let left = match (now.busy, now.offer, sheet) {
            (true, ..) => "asking the vault…",
            (false, true, false) => "ctrl shift l for keys",
            _ => "",
        };
        if words || now.busy {
            let left = label(left, "webxy-small");
            left.set_hexpand(true);
            foot.append(&left);
        }
        let mut acts: Vec<&Act> = now.acts.iter().collect();
        if words {
            acts.retain(|act| act.does != Does::Move);
            acts.sort_by_key(|act| act.key == Key::Enter);
        }
        for act in acts {
            let button = if words {
                let mut classes = vec!["webxy-word"];
                if sheet {
                    classes.push("finger");
                }
                if act.key == Key::Enter {
                    classes.push("yes");
                }
                let word = gtk::Label::builder()
                    .label(act.label)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .build();
                flat(&word, &classes)
            } else {
                let both = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                both.append(&label(act.key.name(), "webxy-key"));
                both.append(&label(act.label, "webxy-small"));
                flat(&both, &["webxy-hint"])
            };
            button.set_can_target(act.does != Does::Move);
            button.set_focusable(act.does != Does::Move);
            let (all, does) = (self.state.clone(), act.does.clone());
            button.connect_clicked(move |_| perform(&all, window, &does));
            foot.append(&button);
        }
        foot
    }
}

fn again(window: Window) {
    if let Some(panel) = super::panel(window) {
        panel.render();
    }
}

fn perform(state: &Rc<RefCell<State>>, window: Window, does: &Does) {
    match does {
        Does::Say(said) => super::tell(window, said),
        Does::Choose => {
            let chosen = {
                let state = state.borrow();
                let row = state.shown.as_ref().and_then(|now| now.rows.get(state.row));
                row.map(|row| row.id.clone())
            };
            if let Some(credential) = chosen {
                super::tell(window, &Said::Choose { credential });
            }
        }
        Does::Move => again(window),
        Does::Cancel => super::cancel(window),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approve(
        what: Purpose,
        names: &[&str],
        chosen: &str,
        finger: Finger,
        typing: bool,
    ) -> Drawer {
        let accounts = names.iter().map(|name| Account {
            id: (*name).into(),
            name: (*name).into(),
            title: format!("{name}'s"),
        });
        let told = Told::Approve {
            what,
            site: "a.test".into(),
            accounts: accounts.collect(),
            chosen: chosen.into(),
            name: "new".into(),
            joins: None,
            verified: false,
            finger,
            misses: 4,
            pin: false,
            typing,
        };
        drawer(&told).unwrap()
    }

    fn does(shown: &Drawer, key: Key) -> Option<Does> {
        shown.does(key, DEAF)
    }

    #[test]
    fn the_drawer_names_the_site_and_the_account() {
        let shown = |what, names: &[&str], chosen| {
            let shown = approve(what, names, chosen, Finger::Reading, false);
            (shown.title, shown.rows[0].name.clone())
        };
        let both = |title: &str, name: &str| (title.to_owned(), name.to_owned());
        assert_eq!(
            shown(Purpose::Passkey(Kind::Get), &["fox"], "fox"),
            both("Sign in to a.test?", "fox")
        );
        assert_eq!(
            shown(Purpose::Passkey(Kind::Create), &[], ""),
            both("Make a passkey?", "new")
        );
        assert_eq!(
            shown(Purpose::Passkey(Kind::Create), &["fox"], "fox"),
            both("Replace your passkey?", "fox")
        );
        let made = approve(
            Purpose::Passkey(Kind::Create),
            &[],
            "",
            Finger::Reading,
            false,
        );
        assert_eq!(made.rows[0].sub.as_deref(), Some("a.test"));
    }

    #[test]
    fn of_several_accounts_one_is_chosen_before_anything_else_is_offered() {
        let shown = approve(
            Purpose::Passkey(Kind::Get),
            &["fox", "hen"],
            "",
            Finger::Off,
            false,
        );
        assert_eq!(shown.rows.len(), 2);
        assert_eq!(does(&shown, Key::Enter), Some(Does::Choose));
        assert!(shown.prompt.is_none() && does(&shown, Key::P).is_none());
        let shown = approve(
            Purpose::Passkey(Kind::Get),
            &["fox", "hen"],
            "hen",
            Finger::Reading,
            false,
        );
        assert_eq!((shown.rows.len(), shown.rows[0].name.as_str()), (1, "hen"));
    }

    #[test]
    fn a_device_with_a_pin_is_asked_for_the_pin() {
        for (finger, key) in [(Finger::Off, Key::Enter), (Finger::Reading, Key::P)] {
            let told = Told::Approve {
                what: Purpose::Passkey(Kind::Get),
                site: "a.test".into(),
                accounts: vec![Account {
                    id: "fox".into(),
                    name: "fox".into(),
                    title: String::new(),
                }],
                chosen: "fox".into(),
                name: String::new(),
                joins: None,
                verified: false,
                finger,
                misses: 0,
                pin: true,
                typing: false,
            };
            let shown = drawer(&told).unwrap();
            let act = shown.acts.iter().find(|act| act.key == key).unwrap();
            assert_eq!(act.label, "use the PIN", "{finger:?}");
        }
    }

    #[test]
    fn before_a_finger_or_the_password_no_key_approves() {
        for what in [Purpose::Passkey(Kind::Get), Purpose::Fill, Purpose::Save] {
            for finger in [
                Finger::Off,
                Finger::Reading,
                Finger::Missed,
                Finger::Unclear,
            ] {
                for typing in [true, false] {
                    let shown = approve(what, &["fox"], "fox", finger, typing);
                    let said = |wanted: Said| {
                        let wanted = Does::Say(wanted);
                        shown.acts.iter().any(|act| act.does == wanted)
                    };
                    assert!(!said(Said::Approve), "{finger:?} {typing}");
                    assert!(said(Said::UsePassword), "{finger:?} {typing}");
                }
            }
        }
    }

    #[test]
    fn a_word_that_was_being_typed_as_it_opened_does_nothing() {
        let shown = approve(
            Purpose::Passkey(Kind::Get),
            &["fox"],
            "fox",
            Finger::Reading,
            false,
        );
        let early = DEAF - Duration::from_millis(1);
        assert_eq!(shown.does(Key::P, early), None);
        assert_eq!(shown.does(Key::P, DEAF), Some(Does::Say(Said::UsePassword)));
        assert_eq!(shown.does(Key::Escape, Duration::ZERO), Some(Does::Cancel));
    }

    #[test]
    fn a_locked_vault_says_what_the_finger_is_for() {
        let asks = |what, chosen| {
            let shown = approve(what, &["fox"], chosen, Finger::Reading, false);
            assert!(!shown.offer);
            (shown.title, shown.prompt.unwrap().asks)
        };
        let both = |title: &str, asks: &str| (title.to_owned(), asks.to_owned());
        assert_eq!(
            asks(Purpose::Fill, "fox"),
            both("a.test", "locked, and needed to fill fox")
        );
        assert_eq!(
            asks(Purpose::Save, ""),
            both(SAVE, "locked, and needed to save it")
        );
        assert_eq!(
            asks(Purpose::Save, "fox"),
            both(UPDATE, "locked, and needed to update it")
        );
    }

    #[test]
    fn an_entrys_title_is_shown_where_it_is_not_the_site_again() {
        let title = |title| entry(title, "a.test:8443");
        assert_eq!(title("Fox Forge").as_deref(), Some("Fox Forge"));
        for own in ["", "a.test", "a.test (Passkey)"] {
            assert_eq!(title(own), None);
        }
    }

    #[test]
    fn a_strange_finger_is_said_as_the_lock_screen_says_it() {
        let shown = approve(
            Purpose::Passkey(Kind::Get),
            &["fox"],
            "fox",
            Finger::Missed,
            false,
        );
        let wrong = shown.prompt.unwrap().wrong;
        assert_eq!(wrong.as_deref(), Some("Not this finger · 4 tries"));
    }

    #[test]
    fn an_offer_says_what_the_vault_would_change_and_never_takes_the_keyboard() {
        let offer = |name: &str, known, locked| {
            let told = Told::Offer {
                site: "a.test".into(),
                name: name.into(),
                known,
                joins: false,
                locked,
                typing: false,
            };
            let shown = drawer(&told).unwrap();
            assert!(shown.offer);
            shown
        };
        let new = offer("fox", false, false);
        assert_eq!(new.title, "Save this login?");
        assert_eq!(new.fields[1], ("username", "fox".to_owned()));
        assert_eq!(does(&new, Key::Enter), Some(Does::Say(Said::Approve)));
        let old = offer("fox", true, false);
        assert_eq!(old.title, "Update the password?");
        assert_eq!(old.rows[0].name, "fox");
        let shut = offer("", false, true);
        assert_eq!(shut.fields.len(), 2);
        assert_eq!(does(&shut, Key::Enter), Some(Does::Say(Said::UsePassword)));
    }

    #[test]
    fn the_entry_a_passkey_or_a_password_goes_into_is_named() {
        let made = |login: &str, verified| {
            let told = Told::Approve {
                what: Purpose::Passkey(Kind::Create),
                site: "a.test".into(),
                accounts: Vec::new(),
                chosen: String::new(),
                name: "fox".into(),
                joins: Some(login.into()),
                verified,
                finger: Finger::Reading,
                misses: 0,
                pin: false,
                typing: false,
            };
            let shown = drawer(&told).unwrap();
            shown.prompt.map(|p| p.asks).or(shown.note).unwrap()
        };
        for verified in [true, false] {
            assert_eq!(made("Fox Forge", verified), "it goes into “Fox Forge”");
            assert_eq!(made("a.test", verified), "it goes into your login here");
        }
        let told = Told::Offer {
            site: "a.test".into(),
            name: "fox".into(),
            known: false,
            joins: true,
            locked: false,
            typing: false,
        };
        assert_eq!(
            drawer(&told).unwrap().note.unwrap(),
            "It goes into the entry of your passkey."
        );
    }

    #[test]
    fn a_long_site_keeps_the_end_that_says_whose_it_is() {
        let told = Told::Unlock {
            origin: "https://login.of.a.bank.example.com.evil.test".into(),
            typing: false,
        };
        let title = drawer(&told).unwrap().title;
        assert!(title.starts_with('…') && title.ends_with("example.com.evil.test"));
    }
}
