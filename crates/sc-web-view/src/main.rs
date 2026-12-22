//! The client half of a web block: an engine that draws the page here and
//! keeps nothing. Every request goes to the profile's proxy (`sc-web-proxy`),
//! which holds the cookies.

#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};
use webkit::prelude::*;

const USAGE: &str = "\
usage: sc-web-view [--proxy HOST:PORT] [ADDRESS]

A browser window whose profile lives on the proxy's machine. It draws the
page here and keeps no cookies of its own.

  --proxy  the profile's sc-web-proxy (default: $SC_WEB_PROXY, or 127.0.0.1:7298)
";

const HOME: &str = "about:blank";

struct Args {
    proxy: String,
    address: Option<String>,
}

fn args() -> Result<Args, String> {
    let mut out = Args {
        proxy: std::env::var("SC_WEB_PROXY").unwrap_or_else(|_| "127.0.0.1:7298".to_owned()),
        address: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--proxy" => out.proxy = it.next().ok_or("--proxy needs a value")?,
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

/// The proxy's own certificate authority, asked of the proxy in the clear.
fn authority(proxy: &str) -> Result<String, String> {
    let mut stream = TcpStream::connect(proxy).map_err(|e| format!("{proxy}: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    stream
        .write_all(
            b"GET http://web-block.proxy/ca.pem HTTP/1.1\r\nHost: web-block.proxy\r\nConnection: close\r\n\r\n",
        )
        .map_err(|e| e.to_string())?;
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    let start = answer
        .find("-----BEGIN CERTIFICATE-----")
        .ok_or_else(|| format!("{proxy} is not a web block's proxy"))?;
    Ok(answer[start..].to_owned())
}

/// The engine's network process reads its trusted authorities from these.
fn trust(pem: &str, proxy: &str) -> Result<(), String> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("sc-web-view");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let name: String = proxy
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let path = dir.join(format!("{name}.pem"));
    std::fs::write(&path, pem).map_err(|e| e.to_string())?;
    std::env::set_var("NIX_SSL_CERT_FILE", &path);
    std::env::set_var("SSL_CERT_FILE", &path);
    Ok(())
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
            eprintln!("sc-web-view: {why}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if let Err(why) = authority(&args.proxy).and_then(|pem| trust(&pem, &args.proxy)) {
        eprintln!("sc-web-view: {why}");
        return ExitCode::FAILURE;
    }

    let app = gtk::Application::builder()
        .application_id("springchick.web")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let Args { proxy, address } = args;
    app.connect_activate(move |app| window(app, &proxy, address.as_deref()));
    if app.run_with_args::<&str>(&[]) == glib::ExitCode::SUCCESS {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn window(app: &gtk::Application, proxy: &str, address: Option<&str>) {
    let session = webkit::NetworkSession::new_ephemeral();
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
    use super::destination;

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
