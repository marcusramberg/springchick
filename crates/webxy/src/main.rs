//! The client half of webxy: an engine that draws the page here and
//! keeps nothing once its window is closed. Every request goes to the
//! profile's proxy (`webxy-proxy`), which holds the cookies, and what sites
//! store in the engine is taken from the proxy when the window opens and
//! sent back when it closes.

#![forbid(unsafe_code)]

mod folder;
mod remote;

use std::cell::RefCell;
use std::io::Read;
use std::net::TcpStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};
use webkit::prelude::*;

const USAGE: &str = "\
usage: webxy [--proxy HOST:PORT] [--take] [ADDRESS]

A browser window whose profile lives on the proxy's machine. It draws the
page here and keeps no cookies of its own. What sites store in it comes from
the proxy when the window opens and goes back when it closes, so one window
has it at a time.

  --proxy  the profile's webxy-proxy (default: $WEBXY_PROXY, or 127.0.0.1:7298).
           With neither given, the profile is this machine's: if no proxy is
           running here, one is started and left running.
  --take   take the site storage from a window that has it elsewhere; what
           that window stored since it opened is then not kept
";

/// Set for the process that draws the window: the engine's data folder, or
/// nothing when the storage is not this window's to keep.
const DATA: &str = "WEBXY_DATA";
const NOTICE: &str = "WEBXY_NOTICE";
const VERSION: &str = "x-storage-version";
const HOLD_EVERY: u32 = 30;
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;

const HOME: &str = "about:blank";
const LOCAL: &str = "127.0.0.1:7298";

struct Args {
    proxy: String,
    local: bool,
    take: bool,
    address: Option<String>,
}

fn args() -> Result<Args, String> {
    let named = std::env::var("WEBXY_PROXY").ok().filter(|p| !p.is_empty());
    let mut out = Args {
        local: named.is_none(),
        proxy: named.unwrap_or_else(|| LOCAL.to_owned()),
        take: false,
        address: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--proxy" => {
                out.proxy = it.next().ok_or("--proxy needs a value")?;
                out.local = false;
            }
            "--take" => out.take = true,
            "-h" | "--help" => return Err(String::new()),
            other if other.starts_with('-') => return Err(format!("unknown argument {other}")),
            other => out.address = Some(other.to_owned()),
        }
    }
    out.proxy = out
        .proxy
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_owned();
    Ok(out)
}

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("webxy")
}

fn name(text: &str) -> String {
    text.trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Starts this machine's proxy if none is running, and leaves it running for
/// the windows that come after.
fn start_local() -> Result<(), String> {
    if TcpStream::connect(LOCAL).is_ok() {
        return Ok(());
    }
    let beside = std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name("webxy-proxy"))
        .filter(|path| path.exists());
    let program = beside.unwrap_or_else(|| PathBuf::from("webxy-proxy"));
    let dir = runtime_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let log = std::fs::File::create(dir.join("proxy.log")).map_err(|e| e.to_string())?;
    Command::new(&program)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .process_group(0)
        .spawn()
        .map_err(|e| format!("{}: {e}", program.display()))?;
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if TcpStream::connect(LOCAL).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(format!(
        "this machine's proxy did not start; see {}",
        dir.join("proxy.log").display()
    ))
}

/// The proxy's own certificate authority, asked of the proxy in the clear.
fn authority(proxy: &str) -> Result<String, String> {
    let answer = remote::ask(proxy, "GET", "/ca.pem", &[])?;
    let pem = String::from_utf8_lossy(&answer.body).into_owned();
    if answer.status != 200 || !pem.contains("-----BEGIN CERTIFICATE-----") {
        return Err(format!("{proxy} is not a webxy proxy"));
    }
    Ok(pem)
}

/// The engine's network process reads its trusted authorities from these.
fn trust(pem: &str, proxy: &str) -> Result<(), String> {
    let dir = runtime_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{}.pem", name(proxy)));
    std::fs::write(&path, pem).map_err(|e| e.to_string())?;
    std::env::set_var("NIX_SSL_CERT_FILE", &path);
    std::env::set_var("SSL_CERT_FILE", &path);
    Ok(())
}

/// Who this window is to the proxy: the machine and the process.
fn holder() -> String {
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    format!("{}-{}", name(&host), std::process::id())
}

/// The process group in a line of `/proc/PID/stat`.
fn group_of(stat: &str) -> Option<u32> {
    let after = &stat[stat.rfind(')')? + 1..];
    after.split_whitespace().nth(2)?.parse().ok()
}

fn group_lives(group: u32) -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    entries.flatten().any(|entry| {
        std::fs::read_to_string(entry.path().join("stat"))
            .ok()
            .and_then(|stat| group_of(&stat))
            == Some(group)
    })
}

/// What the storage this window took is, and where it is unpacked.
struct Taken {
    version: u64,
    data: PathBuf,
}

fn take(proxy: &str, holder: &str, force: bool, work: &Path) -> Result<Taken, String> {
    let force = if force { "&force=1" } else { "" };
    let answer = remote::ask(
        proxy,
        "POST",
        &format!("/storage/take?holder={holder}{force}"),
        &[],
    )?;
    match answer.status {
        200 => {
            let version = answer
                .header(VERSION)
                .and_then(|v| v.parse().ok())
                .ok_or("the proxy did not say which storage it sent")?;
            let data = work.join("data");
            folder::unpack(&answer.body, &data).map_err(|e| e.to_string())?;
            Ok(Taken { version, data })
        }
        409 => Err(format!(
            "Site storage is in use by {}.",
            answer.text().trim_start_matches("held ")
        )),
        _ => Err("This proxy keeps no site storage.".to_owned()),
    }
}

fn put_back(proxy: &str, holder: &str, taken: &Taken) -> Result<(), String> {
    let packed = folder::pack(&taken.data).map_err(|e| e.to_string())?;
    let answer = remote::ask(
        proxy,
        "PUT",
        &format!("/storage?holder={holder}&base={}", taken.version),
        &packed,
    )?;
    if answer.status == 200 {
        Ok(())
    } else {
        Err(answer.text())
    }
}

/// The process the user started: it takes the storage out, runs the window
/// as a child, and puts the storage back once the engine has let go of it.
fn keep(args: &Args) -> ExitCode {
    let ready = if args.local { start_local() } else { Ok(()) };
    if let Err(why) = ready
        .and_then(|()| authority(&args.proxy))
        .and_then(|pem| trust(&pem, &args.proxy))
    {
        eprintln!("webxy: {why}");
        return ExitCode::FAILURE;
    }
    let holder = holder();
    let work = runtime_dir().join(&holder);
    let taken = take(&args.proxy, &holder, args.take, &work);
    let notice = taken
        .as_ref()
        .err()
        .map(|why| format!("{why} What sites store in this window is not kept."));
    if let Some(notice) = &notice {
        eprintln!("webxy: {notice}");
    }

    let Ok(exe) = std::env::current_exe() else {
        eprintln!("webxy: cannot find itself to open the window");
        return ExitCode::FAILURE;
    };
    let data = taken
        .as_ref()
        .map(|t| t.data.as_os_str())
        .unwrap_or_default();
    let child = Command::new(exe)
        .args(std::env::args_os().skip(1))
        .env(DATA, data)
        .env(NOTICE, notice.unwrap_or_default())
        .stdin(Stdio::piped())
        .process_group(0)
        .spawn();
    let child = match child {
        Ok(child) => child,
        Err(why) => {
            eprintln!("webxy: the window did not open: {why}");
            return ExitCode::FAILURE;
        }
    };
    let group = child.id();
    let ok = wait(child, taken.is_ok().then_some((&args.proxy, &holder)));

    if let Ok(taken) = &taken {
        let until = Instant::now() + Duration::from_secs(5);
        while group_lives(group) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        if let Err(why) = put_back(&args.proxy, &holder, taken) {
            eprintln!("webxy: what sites stored in this window was not kept: {why}");
        }
        let _ = remote::ask(
            &args.proxy,
            "POST",
            &format!("/storage/release?holder={holder}"),
            &[],
        );
    }
    let _ = std::fs::remove_dir_all(&work);
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Runs until the window's process ends, telling the proxy this window still
/// has the storage. A signal to stop closes the window first.
fn wait(child: Child, held: Option<(&String, &String)>) -> bool {
    let child = Rc::new(RefCell::new(child));
    let ok = Rc::new(RefCell::new(false));
    let main_loop = glib::MainLoop::new(None, false);
    for signal in [SIGINT, SIGTERM] {
        glib::unix_signal_add_local(
            signal,
            glib::clone!(
                #[strong]
                child,
                move || {
                    child.borrow_mut().stdin.take();
                    glib::ControlFlow::Continue
                }
            ),
        );
    }
    glib::timeout_add_local(
        Duration::from_millis(200),
        glib::clone!(
            #[strong]
            child,
            #[strong]
            ok,
            #[strong]
            main_loop,
            move || match child.borrow_mut().try_wait() {
                Ok(None) => glib::ControlFlow::Continue,
                ended => {
                    *ok.borrow_mut() = ended.is_ok_and(|s| s.is_some_and(|s| s.success()));
                    main_loop.quit();
                    glib::ControlFlow::Break
                }
            }
        ),
    );
    if let Some((proxy, holder)) = held {
        let (proxy, holder) = (proxy.clone(), holder.clone());
        glib::timeout_add_seconds_local(HOLD_EVERY, move || {
            match remote::ask(
                &proxy,
                "POST",
                &format!("/storage/hold?holder={holder}"),
                &[],
            ) {
                Ok(answer) if answer.status == 409 => {
                    eprintln!(
                        "webxy: another window took the site storage ({}); \
                         what this one stores is not kept",
                        answer.text()
                    );
                    glib::ControlFlow::Break
                }
                _ => glib::ControlFlow::Continue,
            }
        });
    }
    main_loop.run();
    let ok = *ok.borrow();
    ok
}

/// What typing into the address field means: an address, or a search.
fn destination(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() {
        return None;
    }
    if typed.starts_with("about:") {
        return Some(typed.to_owned());
    }
    Some(sc_omnibar::as_url(typed).unwrap_or_else(|| {
        let query: String = glib::Uri::escape_string(typed, None, true).into();
        format!("https://duckduckgo.com/?q={query}")
    }))
}

fn main() -> ExitCode {
    let args = match args() {
        Ok(args) => args,
        Err(why) if why.is_empty() => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(why) => {
            eprintln!("webxy: {why}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let Some(data) = std::env::var_os(DATA) else {
        return keep(&args);
    };
    let data = data.into_string().ok().filter(|d| !d.is_empty());
    let notice = std::env::var(NOTICE).ok().filter(|n| !n.is_empty());

    std::thread::spawn(|| {
        let _ = std::io::stdin().lock().read_to_end(&mut Vec::new());
        glib::idle_add_once(|| {
            if let Some(app) = gio::Application::default() {
                app.quit();
            }
        });
    });

    glib::set_prgname(Some("webxy"));
    let app = gtk::Application::builder()
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let Args { proxy, address, .. } = args;
    app.connect_activate(move |app| {
        window(
            app,
            &proxy,
            address.as_deref(),
            data.as_deref(),
            notice.as_deref(),
        )
    });
    if app.run_with_args::<&str>(&[]) == glib::ExitCode::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn window(
    app: &gtk::Application,
    proxy: &str,
    address: Option<&str>,
    data: Option<&str>,
    notice: Option<&str>,
) {
    let session = match data {
        Some(data) => {
            let cache = Path::new(data).with_file_name("cache");
            webkit::NetworkSession::new(Some(data), cache.to_str())
        }
        None => webkit::NetworkSession::new_ephemeral(),
    };
    let settings = webkit::NetworkProxySettings::new(Some(&format!("http://{proxy}")), &[]);
    session.set_proxy_settings(webkit::NetworkProxyMode::Custom, Some(&settings));
    let view = webkit::WebView::builder()
        .network_session(&session)
        .vexpand(true)
        .hexpand(true)
        .build();

    let button = |icon: &str, tip: &str| {
        gtk::Button::builder()
            .icon_name(icon)
            .tooltip_text(tip)
            .has_frame(false)
            .build()
    };
    let back = button("go-previous-symbolic", "Back");
    let forward = button("go-next-symbolic", "Forward");
    let reload = button("view-refresh-symbolic", "Reload");
    let field = gtk::Entry::builder()
        .hexpand(true)
        .placeholder_text("Address or search")
        .input_purpose(gtk::InputPurpose::Url)
        .build();

    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    bar.set_margin_top(4);
    bar.set_margin_bottom(4);
    bar.set_margin_start(6);
    bar.set_margin_end(6);
    bar.append(&back);
    bar.append(&forward);
    bar.append(&reload);
    bar.append(&field);

    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.append(&bar);
    if let Some(notice) = notice {
        let label = gtk::Label::builder()
            .label(notice)
            .wrap(true)
            .xalign(0.0)
            .margin_start(10)
            .margin_end(10)
            .margin_bottom(4)
            .build();
        label.add_css_class("dim-label");
        column.append(&label);
    }
    column.append(&view);

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Web")
        .default_width(1100)
        .default_height(800)
        .child(&column)
        .build();

    back.connect_clicked(glib::clone!(
        #[weak]
        view,
        move |_| view.go_back()
    ));
    forward.connect_clicked(glib::clone!(
        #[weak]
        view,
        move |_| view.go_forward()
    ));
    reload.connect_clicked(glib::clone!(
        #[weak]
        view,
        move |_| view.reload()
    ));
    field.connect_activate(glib::clone!(
        #[weak]
        view,
        move |field| {
            if let Some(to) = destination(&field.text()) {
                view.load_uri(&to);
                view.grab_focus();
            }
        }
    ));

    let steps = glib::clone!(
        #[weak]
        back,
        #[weak]
        forward,
        move |view: &webkit::WebView| {
            back.set_sensitive(view.can_go_back());
            forward.set_sensitive(view.can_go_forward());
        }
    );
    steps(&view);
    view.connect_uri_notify(glib::clone!(
        #[weak]
        field,
        move |view| {
            let uri = view.uri().unwrap_or_default();
            if !field.has_focus() {
                field.set_text(if uri == HOME { "" } else { &uri });
            }
            steps(view);
        }
    ));
    view.connect_load_changed(glib::clone!(
        #[weak]
        back,
        #[weak]
        forward,
        move |view, _| {
            back.set_sensitive(view.can_go_back());
            forward.set_sensitive(view.can_go_forward());
        }
    ));
    view.connect_title_notify(glib::clone!(
        #[weak]
        window,
        move |view| {
            let title = view.title().filter(|t| !t.is_empty());
            window.set_title(Some(title.as_deref().unwrap_or("Web")));
        }
    ));
    view.connect_load_failed_with_tls_errors(|view, uri, _, errors| {
        let page = format!(
            "<h2>This page is not coming through the profile's proxy</h2>\
             <p>{}</p><p>The connection was refused: {errors:?}.</p>",
            glib::markup_escape_text(uri)
        );
        view.load_alternate_html(&page, uri, None);
        true
    });

    let keys = gtk::ShortcutController::new();
    keys.set_scope(gtk::ShortcutScope::Global);
    let key = |trigger: &str, run: Box<dyn Fn() + 'static>| {
        keys.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string(trigger),
            Some(gtk::CallbackAction::new(move |_, _| {
                run();
                glib::Propagation::Stop
            })),
        ));
    };
    key(
        "<Control>l",
        Box::new(glib::clone!(
            #[weak]
            field,
            move || {
                field.grab_focus();
                field.select_region(0, -1);
            }
        )),
    );
    key(
        "<Alt>Left",
        Box::new(glib::clone!(
            #[weak]
            view,
            move || view.go_back()
        )),
    );
    key(
        "<Alt>Right",
        Box::new(glib::clone!(
            #[weak]
            view,
            move || view.go_forward()
        )),
    );
    key(
        "<Control>r",
        Box::new(glib::clone!(
            #[weak]
            view,
            move || view.reload()
        )),
    );
    window.add_controller(keys);

    match address.and_then(destination) {
        Some(to) => view.load_uri(&to),
        None => {
            view.load_uri(HOME);
            field.grab_focus();
        }
    }
    window.present();
}

#[cfg(test)]
mod tests {
    use super::{destination, group_of};

    #[test]
    fn a_process_group_is_read_past_a_name_with_spaces_and_brackets() {
        let stat = "4242 (Web (x) Content) S 4100 4101 4101 0 -1 4194560 1 0";
        assert_eq!(group_of(stat), Some(4101));
        assert_eq!(group_of("nonsense"), None);
    }

    #[test]
    fn an_address_is_gone_to_and_anything_else_is_searched_for() {
        assert_eq!(
            destination("example.com").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            destination(" http://localhost:8000/x ").as_deref(),
            Some("http://localhost:8000/x")
        );
        assert_eq!(
            destination("fjord weather").as_deref(),
            Some("https://duckduckgo.com/?q=fjord%20weather")
        );
        assert_eq!(destination("  "), None);
    }
}
