use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Instant;

use gtk::glib;
use gtk::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};
use webkit::prelude::*;
use webxy_vault::refusal::{NOT_ALLOWED, SECURITY};
use webxy_vault::secret::Secret;
use webxy_vault::wire::{asks, line, Ask, Said, Told};

use crate::wire::Window;

mod drawer;
mod forms;
mod marks;

pub use drawer::Panel;
use forms::{Forms, Heard};
use marks::Marks;

const WORLD: &str = "webxy";
const HANDLER: &str = "passkeys";
const LOGINS: &str = "logins";
const PAGE: &str = include_str!("vault/page.js");
const RELAY: &str = include_str!("vault/relay.js");
const FORMS: &str = include_str!("vault/forms.js");

const NO_AGENT: &str = "The vault is not running. Start webxy-vaultd and try again.";
const AGENT_GONE: &str = "The vault stopped. Start webxy-vaultd and try again.";
const ABORT: &str = "AbortError";

#[derive(Deserialize)]
struct Message {
    mark: String,
    id: u64,
    ask: Option<Ask>,
}

#[derive(Deserialize)]
struct Form {
    mark: String,
    said: Heard,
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

/// The vault's own words are for the person: they may hold a path, or say
/// which passkeys there are.
fn refused(name: &str) -> String {
    json!({"name": name, "said": "The passkey was not used."}).to_string()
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
    marks: Marks,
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
    if let Some(open) = open {
        let _ = open.to.shutdown(Shutdown::Both);
        match &open.back {
            Back::Page {
                reply: to, context, ..
            } => reply(to, context, said),
            Back::Fill { .. } | Back::Offer => {}
        }
    }
    if let Some(panel) = panel.filter(Panel::is_open) {
        let held = panel.has_keyboard();
        panel.hide();
        if let Some(view) = panel.view.upgrade().filter(|_| held) {
            view.grab_focus();
        }
    }
}

/// A page that is refused the whole screen goes on as if it had it.
pub fn keep_small(view: &webkit::WebView) {
    let leave = "document.exitFullscreen()";
    view.evaluate_javascript(
        leave,
        Some(WORLD),
        None,
        gtk::gio::Cancellable::NONE,
        |_| {},
    );
}

pub fn is_asking(window: Window) -> bool {
    ALL.with_borrow(|all| all.open.contains_key(&window))
}

fn cancel(window: Window) {
    close(window, &refused(NOT_ALLOWED));
}

fn panel(window: Window) -> Option<Panel> {
    ALL.with_borrow(|all| all.panels.get(&window).cloned())
}

pub fn closed(window: Window) {
    close(window, &refused(NOT_ALLOWED));
    ALL.with_borrow_mut(|all| {
        all.panels.remove(&window);
        all.forms.remove(&window);
        all.marks.forget(window);
    });
}

pub fn serves(window: Window) -> bool {
    ALL.with_borrow(|all| all.panels.contains_key(&window))
}

/// Gives the page that `view` now shows a mark, in the world that the page cannot reach.
fn mark(window: Window, view: &webkit::WebView) {
    let mut random = [0; 16];
    let read = File::open("/dev/urandom").and_then(|mut from| from.read_exact(&mut random));
    let mark = ALL.with_borrow_mut(|all| {
        all.marks.forget(window);
        // Without one the page is told so, and refused: its script waits for a mark.
        read.map_or(String::new(), |()| all.marks.give(window, random))
    });
    let given = glib::VariantDict::new(None);
    given.insert("mark", mark);
    view.call_async_javascript_function(
        // The relay may come after this.
        "globalThis.webxyMark = mark; globalThis.webxyMarked?.()",
        Some(&given.end()),
        Some(WORLD),
        None,
        None::<&gtk::gio::Cancellable>,
        |_| {},
    );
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
            close(window, &refused(&name));
            if show {
                crate::show_asked(window, &said);
            }
        }
        None => {
            close(window, &refused(NOT_ALLOWED));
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
        let drawer = drawer::drawer(open.told.as_ref()?)?;
        Some((all.panels.get(&window)?.clone(), drawer))
    });
    if let Some((panel, drawer)) = now {
        panel.show(drawer);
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

/// The keys for the key button. In a drawer that is open they are for the keyboard.
pub fn keys(window: Window) {
    match panel(window).filter(Panel::is_open) {
        Some(panel) => panel.take_keyboard(),
        None => fill(window),
    }
}

fn fill(window: Window) {
    let origin = ALL.with_borrow(|all| Some(all.forms.get(&window)?.origin()?.to_owned()));
    if let Some(origin) = origin {
        let said = Said::Fill {
            origin: origin.clone(),
        };
        ask(window, &said, Back::Fill { origin });
    }
}

fn heard_form(said: &str) {
    let Ok(Form { mark, said: heard }) = serde_json::from_str(said) else {
        return;
    };
    let Some(window) = ALL.with_borrow(|all| all.marks.window(&mark)) else {
        return;
    };
    let now = Instant::now();
    let login = ALL.with_borrow_mut(|all| {
        let forms = all.forms.entry(window).or_default();
        match heard {
            Heard::Fields(there) => {
                if let Some(panel) = all.panels.get(&window) {
                    panel.fields(there);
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

fn not_asked(back: Back) {
    if let Back::Page {
        reply: to, context, ..
    } = back
    {
        reply(&to, &context, &refused(NOT_ALLOWED));
    }
}

fn site(window: Window) -> Option<String> {
    origin(&panel(window)?.view.upgrade()?.uri()?)
}

fn ask(window: Window, said: &Said, back: Back) {
    let (Some(line), Some(panel)) = (asks(said), panel(window)) else {
        return not_asked(back);
    };
    let asked_on = site(window);
    panel.with_bar(move || {
        if site(window) == asked_on {
            send(window, &line, back);
        } else {
            not_asked(back);
        }
    });
}

fn send(window: Window, line: &str, back: Back) {
    let stream = socket().and_then(|path| UnixStream::connect(path).ok());
    let Some((mut stream, hears)) = stream.and_then(|s| Some((s.try_clone().ok()?, s))) else {
        if !matches!(back, Back::Offer) {
            crate::show_asked(window, NO_AGENT);
        }
        return not_asked(back);
    };
    close(window, &refused(ABORT));
    crate::show_asked(window, "");
    let _ = stream.write_all(line.as_bytes());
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

fn heard(said: &str, to: &webkit::ScriptMessageReply, context: webkit::javascriptcore::Context) {
    let Ok(message) = serde_json::from_str::<Message>(said) else {
        return reply(to, &context, &refused(NOT_ALLOWED));
    };
    let from = ALL.with_borrow(|all| {
        let window = all.marks.window(&message.mark)?;
        Some((window, all.panels.get(&window)?.view.upgrade()?))
    });
    let Some((window, view)) = from else {
        return reply(to, &context, &refused(NOT_ALLOWED));
    };
    let Some(asked) = message.ask else {
        let current = ALL.with_borrow(|all| match all.open.get(&window)?.back {
            Back::Page { id, .. } => Some(id),
            _ => None,
        });
        if current == Some(message.id) {
            close(window, &refused(ABORT));
        }
        return reply(to, &context, &Value::Null.to_string());
    };
    if origin(&view.uri().unwrap_or_default()).as_deref() != Some(asked.origin.as_str()) {
        return reply(to, &context, &refused(SECURITY));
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
pub fn serve(scripts: &webkit::UserContentManager) -> bool {
    if !socket().is_some_and(|path| UnixStream::connect(path).is_ok()) {
        return false;
    }
    // Frames are left without: the vault signs that nothing framed the page.
    let (top, start) = (
        webkit::UserContentInjectedFrames::TopFrame,
        webkit::UserScriptInjectionTime::Start,
    );
    if !scripts.register_script_message_handler_with_reply(HANDLER, Some(WORLD)) {
        return false;
    }
    if !scripts.register_script_message_handler(LOGINS, Some(WORLD)) {
        return false;
    }
    for script in [RELAY, FORMS] {
        let script = webkit::UserScript::for_world(script, top, start, WORLD, &[], &[]);
        scripts.add_script(&script);
    }
    scripts.add_script(&webkit::UserScript::new(PAGE, top, start, &[], &[]));
    scripts.connect_script_message_with_reply_received(Some(HANDLER), |_, said, to| {
        if let Some(context) = said.context() {
            heard(&said.to_str(), to, context);
        }
        true
    });
    scripts.connect_script_message_received(Some(LOGINS), |_, said| {
        heard_form(&said.to_str());
    });
    true
}

pub fn install(window: Window, view: &webkit::WebView, panel: Panel) {
    panel.view.set(Some(view));
    view.connect_load_changed(move |view, event| {
        if event != webkit::LoadEvent::Committed {
            return;
        }
        mark(window, view);
        let offered = ALL.with_borrow_mut(|all| {
            let now = origin(&view.uri().unwrap_or_default());
            all.forms.entry(window).or_default().went_to(now);
            if let Some(panel) = all.panels.get(&window) {
                panel.fields(false);
            }
            let open = all.open.get(&window);
            open.is_some_and(|open| matches!(open.back, Back::Offer))
        });
        // Signing in often goes on to other pages.
        if !offered {
            close(window, &refused(ABORT));
        }
    });
    panel.key().connect_clicked(move |_| {
        if ALL.with_borrow(|all| all.open.contains_key(&window)) {
            cancel(window);
        } else {
            fill(window);
        }
    });
    ALL.with_borrow_mut(|all| all.panels.insert(window, panel));
}

#[cfg(test)]
mod tests {
    use super::*;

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
