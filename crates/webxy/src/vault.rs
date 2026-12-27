use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::f64::consts::TAU;
use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use gtk::glib;
use gtk::prelude::*;
use sc_config::Theme;
use sc_fingerprint::ridges::{RIDGES, SQUEEZE};
use serde::Deserialize;
use serde_json::{json, Value};
use webkit::prelude::*;
use webxy_vault::names::{host, plain};
use webxy_vault::secret::Secret;
use webxy_vault::wire::{line, Account, Ask, Finger, Kind, Said, Told};

use crate::chrome;
use crate::wire::Window;

mod forms;

use forms::{Forms, Heard};

const WORLD: &str = "webxy";
const HANDLER: &str = "passkeys";
const LOGINS: &str = "logins";
const PAGE: &str = include_str!("vault/page.js");
const RELAY: &str = include_str!("vault/relay.js");
const FORMS: &str = include_str!("vault/forms.js");

const NO_AGENT: &str = "The vault is not running. Start webxy-vaultd and try again.";
const AGENT_GONE: &str = "The vault stopped. Start webxy-vaultd and try again.";

#[derive(Deserialize)]
struct Message {
    id: u64,
    ask: Option<Ask>,
}

/// The origin of the address the window shows, as `location.origin` says it.
fn origin(uri: &str) -> Option<String> {
    let uri = glib::Uri::parse(uri, glib::UriFlags::NON_DNS).ok()?;
    let (scheme, host) = (uri.scheme(), uri.host().filter(|h| !h.is_empty())?);
    let usual = match scheme.as_str() {
        "https" => 443,
        "http" => 80,
        _ => return None,
    };
    Some(match uri.port() {
        -1 => format!("{scheme}://{host}"),
        port if port == usual => format!("{scheme}://{host}"),
        port => format!("{scheme}://{host}:{port}"),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Picture {
    Key,
    Finger,
    Missed,
}

#[derive(Debug, PartialEq, Eq)]
struct Strip {
    picture: Picture,
    title: String,
    detail: &'static str,
    /// To choose from: the credential and the name.
    accounts: Vec<(String, String)>,
    /// The green button, and what it says to the agent.
    yes: Option<(&'static str, Said)>,
    use_password: bool,
    no: &'static str,
    /// Nobody asked for it: it leaves the focus where it is.
    offer: bool,
}

fn named(accounts: &[Account]) -> Vec<(String, String)> {
    let button = |a: &Account| match plain(&a.name) {
        name if name.is_empty() => "no name".to_owned(),
        name => name,
    };
    accounts.iter().map(|a| (a.id.clone(), button(a))).collect()
}

fn strip(told: &Told) -> Option<Strip> {
    const NEEDS: &str = "Needs the vault password.";
    const TYPING: &str = "Type the password in the drawer.";
    let shut = |title| Strip {
        picture: Picture::Key,
        title,
        detail: "",
        accounts: Vec::new(),
        yes: None,
        use_password: false,
        no: "cancel",
        offer: false,
    };
    Some(match told {
        Told::Unlock { origin, typing } => Strip {
            detail: if *typing { TYPING } else { NEEDS },
            yes: Some(("unlock", Said::UsePassword)),
            ..shut(format!("Open the vault for {}?", host(origin)))
        },
        Told::Approve {
            kind,
            site,
            accounts,
            chosen,
            verified,
            finger,
            typing,
            ..
        } => {
            let account = accounts.iter().find(|a| a.id == *chosen);
            let (title, yes) = match (kind, account) {
                (Kind::Create, None) => (format!("Make a passkey for {site}?"), "make passkey"),
                (Kind::Create, Some(_)) => (format!("Replace your passkey for {site}?"), "replace"),
                (Kind::Get, Some(a)) => (
                    format!("Sign in to {site} as {}?", plain(&a.name)),
                    "sign in",
                ),
                (Kind::Get, None) => {
                    return Some(Strip {
                        accounts: named(accounts),
                        ..shut(format!("Sign in to {site} as"))
                    });
                }
            };
            if *verified {
                return Some(Strip {
                    yes: Some((yes, Said::Approve)),
                    ..shut(title)
                });
            }
            if *typing || *finger == Finger::Off {
                return Some(Strip {
                    detail: if *typing { TYPING } else { NEEDS },
                    yes: Some(("use password", Said::UsePassword)),
                    ..shut(title)
                });
            }
            Strip {
                picture: if *finger == Finger::Missed {
                    Picture::Missed
                } else {
                    Picture::Finger
                },
                detail: match finger {
                    Finger::Missed => "That finger isn’t enrolled. Try again.",
                    Finger::Unclear => "Not read well. Touch the sensor again.",
                    _ => "Touch the sensor.",
                },
                use_password: true,
                ..shut(title)
            }
        }
        Told::Accounts { site, accounts } => Strip {
            accounts: named(accounts),
            ..shut(format!("Fill in the login for {site} of"))
        },
        Told::Offer {
            site,
            name,
            known,
            locked,
            typing,
        } => {
            let name = plain(name);
            let title = match (known, name.is_empty()) {
                (true, true) => format!("Update the password for {site}?"),
                (true, false) => format!("Update the password for {name}?"),
                (false, true) => format!("Save the password for {site}?"),
                (false, false) => format!("Save {name} for {site}?"),
            };
            Strip {
                detail: match (known, locked, typing) {
                    (_, _, true) => TYPING,
                    (_, true, false) => NEEDS,
                    (true, ..) => "It differs from the saved one.",
                    _ => "",
                },
                yes: Some(match (known, locked) {
                    (_, true) => ("save", Said::UsePassword),
                    (true, false) => ("update", Said::Approve),
                    (false, false) => ("save", Said::Approve),
                }),
                no: "not now",
                offer: true,
                ..shut(title)
            }
        }
        Told::Working => shut("Asking the vault…".into()),
        Told::Done { .. } | Told::Login { .. } | Told::Saved | Told::Failed { .. } => return None,
    })
}

fn refused(name: &str, said: &str) -> String {
    json!({"name": name, "said": said}).to_string()
}

/// Below this the buttons go under the words.
const NARROW: i32 = 640;
const PICTURE: i32 = 28;

#[derive(Clone)]
pub struct Panel {
    all: gtk::Box,
    picture: gtk::DrawingArea,
    shown: Rc<Cell<Picture>>,
    words: gtk::Label,
    muted: u32,
    accounts: gtk::Box,
    row: gtk::Box,
    use_password: gtk::Button,
    yes: gtk::Button,
    no: gtk::Button,
    key: gtk::Button,
    view: glib::WeakRef<webkit::WebView>,
}

fn draw(picture: Picture, cr: &gtk::cairo::Context, colour: &gtk::gdk::RGBA) {
    let part = f64::from;
    cr.set_source_rgba(
        part(colour.red()),
        part(colour.green()),
        part(colour.blue()),
        part(colour.alpha()),
    );
    cr.set_line_width(2.0);
    cr.set_line_cap(gtk::cairo::LineCap::Round);
    cr.set_line_join(gtk::cairo::LineJoin::Round);
    if picture == Picture::Key {
        cr.translate(5.0, 5.0);
        cr.scale(0.75, 0.75);
        cr.arc(15.5, 8.5, 5.5, 0.0, TAU);
        for line in [[(11.6, 12.4), (3.0, 21.0)], [(6.0, 18.0), (9.0, 21.0)]] {
            cr.move_to(line[0].0, line[0].1);
            cr.line_to(line[1].0, line[1].1);
        }
        let _ = cr.stroke();
        return;
    }
    cr.translate(14.0, 18.8);
    cr.scale(28.0 / 52.0, 28.0 / 52.0);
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
}

impl Panel {
    pub fn new(theme: &Theme) -> Self {
        let button = |text: &str, class: &str| {
            let button = gtk::Button::with_label(text);
            button.set_css_classes(&["webxy-strip-button", class]);
            button.set_valign(gtk::Align::End);
            button
        };
        let shown = Rc::new(Cell::new(Picture::Key));
        let picture = gtk::DrawingArea::builder()
            .content_width(PICTURE)
            .content_height(PICTURE)
            .valign(gtk::Align::Center)
            .css_classes(["webxy-strip-picture"])
            .build();
        let drawn = shown.clone();
        picture.set_draw_func(move |area, cr, _, _| draw(drawn.get(), cr, &area.color()));
        let panel = Self {
            all: gtk::Box::new(gtk::Orientation::Horizontal, 12),
            picture,
            shown,
            words: gtk::Label::builder()
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .natural_wrap_mode(gtk::NaturalWrapMode::None)
                .xalign(0.0)
                .hexpand(true)
                .build(),
            muted: theme.muted,
            accounts: gtk::Box::new(gtk::Orientation::Horizontal, 8),
            row: gtk::Box::new(gtk::Orientation::Horizontal, 8),
            use_password: button("use password", "flat"),
            yes: button("", "yes"),
            no: button("cancel", "plain"),
            key: chrome::button(chrome::Icon::Key, "Fill in the login"),
            view: glib::WeakRef::new(),
        };
        let said = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        said.append(&panel.picture);
        said.append(&panel.words);
        let row = &panel.row;
        row.set_valign(gtk::Align::Center);
        row.append(&panel.accounts);
        row.append(&panel.use_password);
        row.append(&panel.no);
        row.append(&panel.yes);
        panel.all.add_css_class("webxy-strip");
        panel.all.append(&said);
        panel.all.append(row);
        panel.all.set_visible(false);
        panel.key.set_visible(false);
        panel
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.all
    }

    /// For the address bar, shown on a page with a login to fill in.
    pub fn key(&self) -> &gtk::Button {
        &self.key
    }

    fn hide(&self) {
        self.all.set_visible(false);
    }

    fn show(&self, window: Window, strip: &Strip) {
        let narrow = self.all.parent().is_some_and(|p| p.width() < NARROW);
        let way = if narrow {
            gtk::Orientation::Vertical
        } else {
            gtk::Orientation::Horizontal
        };
        self.all.set_orientation(way);
        self.accounts.set_orientation(way);
        self.row.set_halign(if narrow {
            gtk::Align::End
        } else {
            gtk::Align::Fill
        });

        self.shown.set(strip.picture);
        self.picture.set_css_classes(match strip.picture {
            Picture::Key => &["webxy-strip-picture"],
            Picture::Finger => &["webxy-strip-picture", "finger"],
            Picture::Missed => &["webxy-strip-picture", "missed"],
        });
        self.picture.queue_draw();

        self.words
            .set_text(&format!("{} {}", strip.title, strip.detail));
        let [_, r, g, b] = self.muted.to_be_bytes().map(|c| u16::from(c) * 257);
        let mut muted = gtk::pango::AttrColor::new_foreground(r, g, b);
        muted.set_start_index(strip.title.len() as u32);
        let attributes = gtk::pango::AttrList::new();
        attributes.insert(muted);
        self.words.set_attributes(Some(&attributes));

        while let Some(old) = self.accounts.first_child() {
            self.accounts.remove(&old);
        }
        for (credential, name) in &strip.accounts {
            let button = gtk::Button::with_label(name);
            button.set_css_classes(&["webxy-strip-button", "plain"]);
            let credential = credential.clone();
            button.connect_clicked(move |_| {
                let credential = credential.clone();
                tell(window, &Said::Choose { credential });
            });
            self.accounts.append(&button);
        }
        self.accounts.set_visible(!strip.accounts.is_empty());
        self.use_password.set_visible(strip.use_password);
        self.yes.set_visible(strip.yes.is_some());
        self.yes
            .set_label(strip.yes.as_ref().map_or("", |(name, _)| name));
        self.no.set_label(strip.no);
        self.all.set_visible(true);
        if strip.offer {
            return;
        }
        if strip.yes.is_some() {
            self.yes.grab_focus();
        } else {
            self.no.grab_focus();
        }
    }
}

/// What waits for the vault's answer.
enum Back {
    Page {
        id: u64,
        reply: webkit::ScriptMessageReply,
        context: webkit::javascriptcore::Context,
    },
    Fill {
        origin: String,
    },
    Offer,
}

struct Open {
    serial: u64,
    to: UnixStream,
    back: Back,
    told: Option<Told>,
}

#[derive(Default)]
struct All {
    last: u64,
    panels: HashMap<Window, Panel>,
    open: HashMap<Window, Open>,
    forms: HashMap<Window, Forms>,
}

thread_local! {
    static ALL: RefCell<All> = RefCell::new(All::default());
}

fn socket() -> Option<PathBuf> {
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    Some(webxy_vault::socket(&runtime.join("webxy")))
}

fn reply(
    reply: &webkit::ScriptMessageReply,
    context: &webkit::javascriptcore::Context,
    said: &str,
) {
    reply.return_value(&webkit::javascriptcore::Value::new_string(
        context,
        Some(said),
    ));
}

fn close(window: Window, said: &str) {
    let (open, panel) =
        ALL.with_borrow_mut(|all| (all.open.remove(&window), all.panels.get(&window).cloned()));
    let mut offer = false;
    if let Some(open) = open {
        let _ = open.to.shutdown(Shutdown::Both);
        match &open.back {
            Back::Page {
                reply: to, context, ..
            } => reply(to, context, said),
            Back::Fill { .. } => {}
            Back::Offer => offer = true,
        }
    }
    if let Some(panel) = panel.filter(|panel| panel.all.is_visible()) {
        let held = panel
            .all
            .state_flags()
            .contains(gtk::StateFlags::FOCUS_WITHIN);
        panel.hide();
        if offer && !held {
            return;
        }
        if let Some(view) = panel.view.upgrade() {
            view.grab_focus();
        }
    }
}

pub fn closed(window: Window) {
    close(window, &refused("NotAllowedError", "The window closed."));
    ALL.with_borrow_mut(|all| {
        all.panels.remove(&window);
        all.forms.remove(&window);
    });
}

fn tell(window: Window, said: &Said) {
    ALL.with_borrow_mut(|all| {
        if let Some(open) = all.open.get_mut(&window) {
            let _ = open.to.write_all(line(said).as_bytes());
        }
    });
}

fn told(window: Window, serial: u64, told: Option<Told>) {
    let current = ALL.with_borrow(|all| all.open.get(&window).map(|open| open.serial));
    if current != Some(serial) {
        return;
    }
    match told {
        Some(Told::Done { response }) => close(window, &json!({"ok": response}).to_string()),
        Some(Told::Login { name, password }) => {
            let (view, origin) = ALL.with_borrow(|all| {
                let origin = match all.open.get(&window).map(|open| &open.back) {
                    Some(Back::Fill { origin }) => Some(origin.clone()),
                    _ => None,
                };
                let view = all.panels.get(&window).and_then(|p| p.view.upgrade());
                (view, origin)
            });
            close(window, "");
            if let (Some(view), Some(origin)) = (view, origin) {
                put(&view, &origin, &name, &password);
            }
        }
        Some(Told::Saved) => close(window, ""),
        Some(Told::Failed { name, said, show }) => {
            close(window, &refused(&name, &said));
            if show {
                crate::show_asked(window, &said);
            }
        }
        None => {
            close(window, &refused("NotAllowedError", AGENT_GONE));
            crate::show_asked(window, AGENT_GONE);
        }
        Some(shown) => {
            ALL.with_borrow_mut(|all| {
                if let Some(open) = all.open.get_mut(&window) {
                    open.told = Some(shown);
                }
            });
            show(window);
        }
    }
}

fn show(window: Window) {
    let now = ALL.with_borrow(|all| {
        let open = all.open.get(&window)?;
        let strip = strip(open.told.as_ref()?)?;
        Some((all.panels.get(&window)?.clone(), strip))
    });
    if let Some((panel, strip)) = now {
        panel.show(window, &strip);
    }
}

/// `webxyFill` looks at the page's address once more: the window may have gone
/// elsewhere meanwhile.
fn put(view: &webkit::WebView, origin: &str, name: &str, password: &Secret) {
    let given = glib::VariantDict::new(None);
    given.insert("site", origin);
    given.insert("name", name);
    given.insert("password", password.expose());
    view.call_async_javascript_function(
        "return webxyFill(site, name, password)",
        Some(&given.end()),
        Some(WORLD),
        None,
        None::<&gtk::gio::Cancellable>,
        |_| {},
    );
}

/// The key button, or its keys.
pub fn fill(window: Window) {
    let origin = ALL.with_borrow(|all| Some(all.forms.get(&window)?.origin()?.to_owned()));
    if let Some(origin) = origin {
        let said = Said::Fill {
            origin: origin.clone(),
        };
        ask(window, &said, Back::Fill { origin });
    }
}

fn heard_form(window: Window, said: &str) {
    let Ok(heard) = serde_json::from_str::<Heard>(said) else {
        return;
    };
    let now = Instant::now();
    let login = ALL.with_borrow_mut(|all| {
        let forms = all.forms.entry(window).or_default();
        match heard {
            Heard::Fields(there) => {
                if let Some(panel) = all.panels.get(&window) {
                    panel.key.set_visible(there);
                }
                None
            }
            Heard::Typed(login) => {
                forms.typed(login, now);
                None
            }
            Heard::Settled { asks } => forms.settled(asks, now),
        }
    });
    let busy = ALL.with_borrow(|all| {
        let open = all.open.get(&window);
        open.is_some_and(|open| !matches!(open.back, Back::Offer))
    });
    if let Some(login) = login.filter(|_| !busy) {
        ask(window, &Said::Save(login), Back::Offer);
    }
}

fn ask(window: Window, said: &Said, back: Back) {
    let stream = socket().and_then(|path| UnixStream::connect(path).ok());
    let Some((mut stream, hears)) = stream.and_then(|s| Some((s.try_clone().ok()?, s))) else {
        if let Back::Page {
            reply: to, context, ..
        } = &back
        {
            reply(to, context, &refused("NotAllowedError", NO_AGENT));
        }
        if !matches!(back, Back::Offer) {
            crate::show_asked(window, NO_AGENT);
        }
        return;
    };
    close(
        window,
        &refused("AbortError", "Another passkey was asked for."),
    );
    crate::show_asked(window, "");
    let _ = stream.write_all(line(said).as_bytes());
    let serial = ALL.with_borrow_mut(|all| {
        all.last += 1;
        let open = Open {
            serial: all.last,
            to: stream,
            back,
            told: None,
        };
        all.open.insert(window, open);
        all.last
    });
    std::thread::spawn(move || {
        for line in BufReader::new(hears).lines().map_while(Result::ok) {
            let Ok(said) = serde_json::from_str::<Told>(&line) else {
                break;
            };
            glib::idle_add_once(move || told(window, serial, Some(said)));
        }
        glib::idle_add_once(move || told(window, serial, None));
    });
}

fn heard(
    window: Window,
    view: &webkit::WebView,
    said: &str,
    to: &webkit::ScriptMessageReply,
    context: webkit::javascriptcore::Context,
) {
    let Ok(message) = serde_json::from_str::<Message>(said) else {
        let said = refused("NotAllowedError", "The request could not be read.");
        return reply(to, &context, &said);
    };
    let Some(asked) = message.ask else {
        let current = ALL.with_borrow(|all| match all.open.get(&window)?.back {
            Back::Page { id, .. } => Some(id),
            _ => None,
        });
        if current == Some(message.id) {
            close(window, &refused("AbortError", "The page took it back."));
        }
        return reply(to, &context, &Value::Null.to_string());
    };
    if origin(&view.uri().unwrap_or_default()).as_deref() != Some(asked.origin.as_str()) {
        let said = "The page that asked is not the one the window shows.";
        return reply(to, &context, &refused("SecurityError", said));
    }
    let back = Back::Page {
        id: message.id,
        reply: to.clone(),
        context,
    };
    ask(window, &Said::Ask(asked), back);
}

/// Pages are given passkeys, and their forms read, only where the vault's agent runs as the window
/// opens; without it they see an engine that has none.
pub fn install(
    window: Window,
    scripts: &webkit::UserContentManager,
    view: &webkit::WebView,
    panel: Panel,
) {
    if !socket().is_some_and(|path| UnixStream::connect(path).is_ok()) {
        return;
    }
    // Frames are left without: the vault signs that nothing framed the page.
    let (top, start) = (
        webkit::UserContentInjectedFrames::TopFrame,
        webkit::UserScriptInjectionTime::Start,
    );
    if !scripts.register_script_message_handler_with_reply(HANDLER, Some(WORLD)) {
        return;
    }
    if !scripts.register_script_message_handler(LOGINS, Some(WORLD)) {
        return;
    }
    for script in [RELAY, FORMS] {
        let script = webkit::UserScript::for_world(script, top, start, WORLD, &[], &[]);
        scripts.add_script(&script);
    }
    scripts.add_script(&webkit::UserScript::new(PAGE, top, start, &[], &[]));
    panel.view.set(Some(view));
    let shown = view.downgrade();
    scripts.connect_script_message_with_reply_received(Some(HANDLER), move |_, said, to| {
        if let (Some(view), Some(context)) = (shown.upgrade(), said.context()) {
            heard(window, &view, &said.to_str(), to, context);
        }
        true
    });
    scripts.connect_script_message_received(Some(LOGINS), move |_, said| {
        heard_form(window, &said.to_str());
    });
    view.connect_load_changed(move |view, event| {
        if event != webkit::LoadEvent::Committed {
            return;
        }
        let offered = ALL.with_borrow_mut(|all| {
            let now = origin(&view.uri().unwrap_or_default());
            all.forms.entry(window).or_default().went_to(now);
            if let Some(panel) = all.panels.get(&window) {
                panel.key.set_visible(false);
            }
            let open = all.open.get(&window);
            open.is_some_and(|open| matches!(open.back, Back::Offer))
        });
        // Signing in often goes on to other pages.
        if !offered {
            close(window, &refused("AbortError", "The page went away."));
        }
    });
    panel.key.connect_clicked(move |_| fill(window));

    panel.yes.connect_clicked(move |_| {
        let yes = ALL.with_borrow(|all| strip(all.open.get(&window)?.told.as_ref()?)?.yes);
        if let Some((_, said)) = yes {
            tell(window, &said);
        }
    });
    panel.no.connect_clicked(move |_| {
        close(window, &refused("NotAllowedError", "It was cancelled."));
    });
    panel
        .use_password
        .connect_clicked(move |_| tell(window, &Said::UsePassword));
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(move |_, key, _, _| {
        if key != gtk::gdk::Key::Escape {
            return glib::Propagation::Proceed;
        }
        close(window, &refused("NotAllowedError", "It was cancelled."));
        glib::Propagation::Stop
    });
    panel.all.add_controller(keys);
    ALL.with_borrow_mut(|all| all.panels.insert(window, panel));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approve(kind: Kind, names: &[&str], chosen: &str, finger: Finger, typing: bool) -> Strip {
        let accounts = names.iter().map(|name| Account {
            id: (*name).into(),
            name: (*name).into(),
        });
        let told = Told::Approve {
            kind,
            site: "a.test".into(),
            accounts: accounts.collect(),
            chosen: chosen.into(),
            name: "fox".into(),
            verified: false,
            finger,
            typing,
        };
        strip(&told).unwrap()
    }

    #[test]
    fn the_strip_names_the_site_and_who_signs_in() {
        let title = |kind, names: &[&str], chosen| {
            approve(kind, names, chosen, Finger::Reading, false).title
        };
        assert_eq!(
            title(Kind::Get, &["fox"], "fox"),
            "Sign in to a.test as fox?"
        );
        assert_eq!(title(Kind::Create, &[], ""), "Make a passkey for a.test?");
        assert_eq!(
            title(Kind::Create, &["fox"], "fox"),
            "Replace your passkey for a.test?"
        );
    }

    #[test]
    fn of_several_accounts_one_is_chosen_before_anything_else_is_offered() {
        let shown = approve(Kind::Get, &["fox", "hen"], "", Finger::Off, false);
        assert_eq!(shown.accounts.len(), 2);
        assert!(!shown.use_password && shown.yes.is_none());
        let shown = approve(Kind::Get, &["fox", "hen"], "hen", Finger::Reading, false);
        assert_eq!(shown.title, "Sign in to a.test as hen?");
        assert!(shown.accounts.is_empty());
    }

    #[test]
    fn before_a_finger_or_the_password_no_button_approves() {
        for finger in [
            Finger::Off,
            Finger::Reading,
            Finger::Missed,
            Finger::Unclear,
        ] {
            for typing in [true, false] {
                let shown = approve(Kind::Get, &["fox"], "fox", finger, typing);
                let said = shown.yes.map(|(_, said)| said);
                assert_ne!(said, Some(Said::Approve), "{finger:?} {typing}");
                assert!(shown.use_password || said == Some(Said::UsePassword));
            }
        }
    }

    #[test]
    fn an_offer_says_what_the_vault_would_change_and_never_takes_the_focus() {
        let offer = |name: &str, known, locked| {
            let told = Told::Offer {
                site: "a.test".into(),
                name: name.into(),
                known,
                locked,
                typing: false,
            };
            let strip = strip(&told).unwrap();
            assert!(strip.offer && strip.no == "not now");
            (strip.title, strip.yes.unwrap())
        };
        let save = ("Save fox for a.test?".to_owned(), ("save", Said::Approve));
        assert_eq!(offer("fox", false, false), save);
        let update = "Update the password for fox?".to_owned();
        assert_eq!(
            offer("fox", true, false),
            (update, ("update", Said::Approve))
        );
        let nameless = "Save the password for a.test?".to_owned();
        assert_eq!(
            offer("", false, true),
            (nameless, ("save", Said::UsePassword))
        );
    }

    #[test]
    fn an_origin_leaves_out_the_schemes_own_port_and_everything_after_the_host() {
        let of = |uri| origin(uri).unwrap_or_default();
        assert_eq!(of("https://a.test/x?y#z"), "https://a.test");
        assert_eq!(of("https://a.test:443/"), "https://a.test");
        assert_eq!(of("https://a.test:8443/"), "https://a.test:8443");
        assert_eq!(of("https://me@a.test/"), "https://a.test");
        assert_eq!(of("http://localhost:8000/"), "http://localhost:8000");
        assert_eq!(of("about:blank"), "");
        assert_eq!(of("file:///etc/passwd"), "");
    }
}
