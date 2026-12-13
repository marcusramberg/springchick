//! The tool against a tailscaled that isn't one: a socket that speaks as
//! much of the LocalAPI as the tool uses, and writes down what it is asked.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sc_controls_model::Tone;
use sc_controls_tailscale::{watch_at, Alert, Handle, Model, State, NOT_ALLOWED};
use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(5);
const URL: &str = "https://login.tailscale.com/a/7f3c19a2b4e8";

struct Daemon {
    backend: &'static str,
    want: bool,
    exit: String,
    lan: bool,
    operator: bool,
    fox_online: bool,
    profile: &'static str,
    /// Every request but the reads, as `METHOD path body`.
    asked: Vec<String>,
    /// And how many reads of the status there have been.
    reads: usize,
    bus: Vec<UnixStream>,
}

#[derive(Clone)]
struct Fake {
    socket: PathBuf,
    daemon: Arc<Mutex<Daemon>>,
}

fn chunk(out: &mut impl Write, text: &str) -> std::io::Result<()> {
    write!(out, "{:x}\r\n{text}\r\n", text.len())?;
    out.flush()
}

fn reply(out: &mut impl Write, status: &str, body: &str) {
    let head = format!("HTTP/1.1 {status}\r\nTransfer-Encoding: chunked\r\n\r\n");
    let _ = out.write_all(head.as_bytes());
    let _ = chunk(out, body);
    let _ = chunk(out, "");
}

impl Fake {
    fn start(name: &str) -> Fake {
        let dir = std::env::temp_dir().join(format!("controls-ts-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fake = Fake {
            socket: dir.join("tailscaled.sock"),
            daemon: Arc::new(Mutex::new(Daemon {
                backend: "Running",
                want: true,
                exit: String::new(),
                lan: false,
                operator: true,
                fox_online: true,
                profile: "a1",
                asked: Vec::new(),
                reads: 0,
                bus: Vec::new(),
            })),
        };
        fake.listen();
        fake
    }

    fn listen(&self) {
        let listener = UnixListener::bind(&self.socket).unwrap();
        let fake = self.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                // Gone: the socket was taken away under it.
                if !fake.socket.exists() {
                    return;
                }
                let fake = fake.clone();
                std::thread::spawn(move || fake.answer(stream));
            }
        });
    }

    /// tailscaled stops: its socket goes, and so does everyone on the bus.
    fn stop(&self) {
        std::fs::remove_file(&self.socket).unwrap();
        for stream in self.daemon.lock().unwrap().bus.drain(..) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        // Wake the listener so that it sees it has gone.
        let _ = UnixStream::connect(&self.socket);
    }

    fn change(&self, change: impl FnOnce(&mut Daemon), notify: Value) {
        let mut daemon = self.daemon.lock().unwrap();
        change(&mut daemon);
        let line = format!("{notify}\n");
        daemon.bus.retain_mut(|stream| chunk(stream, &line).is_ok());
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.daemon.lock().unwrap().asked)
    }

    fn reads(&self) -> usize {
        self.daemon.lock().unwrap().reads
    }

    /// Waits for the tool to be on the bus: what is said there before it
    /// is, is said to no one.
    fn heard(&self) {
        let by = Instant::now() + WAIT;
        while self.daemon.lock().unwrap().bus.is_empty() {
            assert!(Instant::now() < by, "no one came to listen on the bus");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn answer(&self, stream: UnixStream) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut out = stream;
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut words = line.split(' ');
        let (method, path) = (words.next().unwrap(), words.next().unwrap());
        let path = path.trim_start_matches("/localapi/v0/").to_string();
        let (mut length, mut ours) = (0, false);
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            let header = header.trim().to_ascii_lowercase();
            if header.is_empty() {
                break;
            }
            if let Some(value) = header.strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
            ours |= header == "sec-tailscale: localapi";
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let body = String::from_utf8(body).unwrap();
        if !ours {
            return reply(&mut out, "403 Forbidden", "missing header");
        }

        let mut daemon = self.daemon.lock().unwrap();
        if method != "GET" {
            daemon
                .asked
                .push(format!("{method} {path} {body}").trim().to_string());
        }
        let denied = |out: &mut UnixStream, what: &str| {
            reply(out, "403 Forbidden", &format!("{what} access denied\n"))
        };
        match (method, path.as_str()) {
            ("GET", "status") => {
                daemon.reads += 1;
                let peers = json!({
                    "nodekey:1": {
                        "ID": "nFx1", "HostName": "fox", "DNSName": "fox.tail3f2a.ts.net.",
                        "OS": "linux", "UserID": 1, "TailscaleIPs": ["100.101.7.12", "fd7a::1"],
                        "Online": daemon.fox_online, "Active": true, "CurAddr": "10.0.0.2:41641",
                        "Relay": "fra", "LastSeen": "0001-01-01T00:00:00Z", "ExitNodeOption": true,
                    },
                    "nodekey:2": {
                        "ID": "nNs4", "HostName": "nas", "DNSName": "nas.tail3f2a.ts.net.",
                        "OS": "linux", "UserID": 1, "TailscaleIPs": ["100.64.20.5"],
                        "Online": false, "LastSeen": "2026-12-09T10:00:00Z",
                    },
                });
                let status = json!({
                    "BackendState": daemon.backend,
                    "AuthURL": "",
                    "Health": null,
                    "MagicDNSSuffix": "tail3f2a.ts.net",
                    "Self": {"ID": "nMe0", "HostName": "arne-fw13",
                             "DNSName": "arne-fw13.tail3f2a.ts.net.", "UserID": 1},
                    "Peer": if daemon.backend == "Running" { peers } else { Value::Null },
                    "User": {"1": {"LoginName": "arne@example.com"}},
                });
                reply(&mut out, "200 OK", &status.to_string());
            }
            ("GET", "prefs") => {
                let prefs = json!({"WantRunning": daemon.want, "ExitNodeID": daemon.exit,
                                   "ExitNodeAllowLANAccess": daemon.lan});
                reply(&mut out, "200 OK", &prefs.to_string());
            }
            ("GET", "suggest-exit-node") => reply(&mut out, "200 OK", r#"{"ID":"nFx1"}"#),
            ("GET", "profiles/" | "profiles/current") if !daemon.operator => {
                denied(&mut out, "profiles")
            }
            ("GET", "profiles/") => {
                let profile = |id: &str, name: &str, tailnet: &str| json!({"ID": id, "Name": name, "NetworkProfile": {"MagicDNSName": tailnet}});
                let profiles = json!([
                    profile("a1", "personal", "tail3f2a.ts.net"),
                    profile("b2", "work", "acme-corp.ts.net"),
                ]);
                reply(&mut out, "200 OK", &profiles.to_string());
            }
            ("GET", "profiles/current") => reply(
                &mut out,
                "200 OK",
                &json!({"ID": daemon.profile}).to_string(),
            ),
            ("GET", bus) if bus.starts_with("watch-ipn-bus") => {
                let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
                out.write_all(head.as_bytes()).unwrap();
                chunk(&mut out, "{\"Version\":\"1.0\",\"State\":6,\"Prefs\":{}}\n").unwrap();
                daemon.bus.push(out);
            }
            (_, _) if !daemon.operator => denied(&mut out, "prefs write"),
            ("PATCH", "prefs") => {
                let prefs: Value = serde_json::from_str(&body).unwrap();
                if prefs["WantRunningSet"] == true {
                    daemon.want = prefs["WantRunning"].as_bool().unwrap();
                    daemon.backend = if daemon.want { "Running" } else { "Stopped" };
                }
                if prefs["ExitNodeIDSet"] == true {
                    daemon.exit = prefs["ExitNodeID"].as_str().unwrap().into();
                }
                if prefs["ExitNodeAllowLANAccessSet"] == true {
                    daemon.lan = prefs["ExitNodeAllowLANAccess"].as_bool().unwrap();
                }
                reply(&mut out, "200 OK", "{}");
                let line = "{\"Prefs\":{}}\n";
                daemon.bus.retain_mut(|stream| chunk(stream, line).is_ok());
            }
            ("POST", "login-interactive") => {
                reply(&mut out, "204 No Content", "");
                let line = format!("{}\n", json!({"BrowseToURL": URL}));
                daemon.bus.retain_mut(|stream| chunk(stream, &line).is_ok());
            }
            ("POST", "profiles/b2") => {
                daemon.profile = "b2";
                reply(&mut out, "204 No Content", "");
            }
            ("POST", "logout") => {
                daemon.backend = "NeedsLogin";
                daemon.want = false;
                reply(&mut out, "204 No Content", "");
            }
            _ => reply(&mut out, "404 Not Found", "no such thing\n"),
        }
    }
}

/// The tool, and the models it has sent.
struct Watched {
    tool: Handle,
    models: Receiver<Model>,
    last: Option<Model>,
}

impl Watched {
    fn start(fake: &Fake) -> Watched {
        let (send, models) = mpsc::channel();
        let tool = watch_at(&fake.socket, move |model| {
            let _ = send.send(model);
        });
        Watched {
            tool,
            models,
            last: None,
        }
    }

    /// The first model sent, from now or already, that `is` what is waited
    /// for.
    fn until(&mut self, what: &str, is: impl Fn(&Model) -> bool) -> Model {
        let by = Instant::now() + WAIT;
        loop {
            if let Some(model) = self.last.as_ref().filter(|m| is(m)) {
                return model.clone();
            }
            let left = by.saturating_duration_since(Instant::now());
            match self.models.recv_timeout(left) {
                Ok(model) => self.last = Some(model),
                Err(_) => panic!("no model in which {what}; the last was {:#?}", self.last),
            }
        }
    }

    /// No model comes for a while.
    fn quiet(&mut self, how_long: Duration) -> bool {
        self.models.recv_timeout(how_long).is_err()
    }
}

fn status(model: &Model) -> Option<(&str, Option<Tone>)> {
    model.status.as_ref().map(|s| (s.text.as_str(), s.tone))
}

fn names(model: &Model, title: &str) -> Vec<String> {
    let section = model
        .sections
        .iter()
        .find(|s| s.title.as_deref() == Some(title));
    let rows = section.map(|s| s.rows.iter());
    rows.into_iter().flatten().map(|r| r.name.clone()).collect()
}

#[test]
fn the_tailnet_is_read_and_an_exit_node_put_to_use() {
    let fake = Fake::start("exit");
    let mut watched = Watched::start(&fake);
    let model = watched.until("there is a tailnet", |m| m.icon.is_some());
    assert_eq!(model.switch.as_ref().unwrap().label, "arne-fw13");
    assert_eq!(model.icon.unwrap().state, State::Running);
    assert!(!model.icon.unwrap().exit_node);

    // The rows are whole once a drawer is open to show them.
    watched.tool.visible(true);
    let model = watched.until("the accounts are read", |m| !names(m, "account").is_empty());
    assert_eq!(names(&model, "exit node"), ["none", "fox"]);
    let fox = model.row("exit:nFx1").unwrap();
    assert_eq!(fox.sub.as_deref(), Some("suggested · linux · direct"));
    assert_eq!(names(&model, "devices"), ["fox", "nas"]);
    assert_eq!(
        model.row("nFx1").unwrap().values["copy-address"],
        "fox.tail3f2a.ts.net"
    );
    assert!(model
        .row("nNs4")
        .unwrap()
        .sub
        .as_ref()
        .unwrap()
        .starts_with("offline · seen "));
    assert_eq!(names(&model, "account"), ["personal", "work"]);

    watched.tool.act(Some("exit:nFx1"), "use");
    let model = watched.until("fox is in use", |m| m.icon.is_some_and(|i| i.exit_node));
    assert_eq!(status(&model), Some(("traffic goes out through fox", None)));
    assert!(model.row("exit:nFx1").unwrap().mark);
    let asked = fake.asked();
    assert_eq!(asked.len(), 1, "{asked:?}");
    let (call, prefs) = asked[0].split_at("PATCH prefs ".len());
    assert_eq!(call, "PATCH prefs ");
    let prefs: Value = serde_json::from_str(prefs).unwrap();
    assert_eq!(
        (&prefs["ExitNodeID"], &prefs["ExitNodeIDSet"]),
        (&json!("nFx1"), &json!(true))
    );

    // The local network is now a choice.
    watched.tool.act(Some("lan"), "toggle");
    watched.until("the local network is allowed", |m| {
        m.row("lan")
            .is_some_and(|r| r.choice.as_ref().unwrap().shown() == "allowed")
    });

    // The exit node goes offline behind the tool's back: the bus says so.
    fake.change(|d| d.fox_online = false, json!({"NetMap": {"Peers": []}}));
    let model = watched.until("the icon asks for attention", |m| {
        m.icon.is_some_and(|i| i.status == Some(Alert::Attention))
    });
    assert!(status(&model)
        .unwrap()
        .0
        .starts_with("fox is offline, so nothing gets out."));

    watched.tool.act(Some("exit:none"), "use");
    let model = watched.until("nothing is in use", |m| {
        m.icon.is_some_and(|i| !i.exit_node)
    });
    assert!(model.row("exit:none").unwrap().mark && model.row("lan").is_none());
}

#[test]
fn a_user_who_is_not_the_operator_is_told_how_to_become_it() {
    let fake = Fake::start("denied");
    fake.change(|d| d.operator = false, json!({}));
    let mut watched = Watched::start(&fake);
    watched.tool.visible(true);
    let model = watched.until("there are devices", |m| !names(m, "devices").is_empty());
    // The profiles can't be read either, and are done without.
    assert!(names(&model, "account").is_empty());

    watched.tool.act(None, "radio");
    let model = watched.until("it failed", |m| m.icon.is_some_and(|i| i.status.is_some()));
    assert_eq!(status(&model), Some((NOT_ALLOWED, Some(Tone::Failed))));
    assert_eq!(model.icon.unwrap().status, Some(Alert::Failed));
    assert!(model.switch.as_ref().unwrap().on);
    assert_eq!(fake.asked().len(), 1);
}

#[test]
fn the_switch_follows_tailscaled_whoever_flips_it() {
    let fake = Fake::start("switch");
    let mut watched = Watched::start(&fake);
    watched.until("it runs", |m| {
        m.icon.is_some_and(|i| i.state == State::Running)
    });

    watched.tool.act(None, "radio");
    let model = watched.until("it is off", |m| {
        m.icon.is_some_and(|i| i.state == State::Off)
    });
    assert!(!model.switch.as_ref().unwrap().on);
    assert_eq!(status(&model), Some(("Tailscale is off.", None)));
    let asked = fake.asked();
    let prefs: Value = serde_json::from_str(asked[0].trim_start_matches("PATCH prefs ")).unwrap();
    assert_eq!(prefs, json!({"WantRunning": false, "WantRunningSet": true}));

    // `tailscale up` in a terminal: only the bus says so.
    let from = Instant::now();
    fake.change(
        |d| (d.want, d.backend) = (true, "Starting"),
        json!({"State": 5}),
    );
    watched.until("it is starting", |m| {
        m.icon.is_some_and(|i| i.state == State::Starting)
    });
    // No sooner than a second after the read before, and not much later.
    assert!(
        from.elapsed() < Duration::from_millis(1500),
        "{:?}",
        from.elapsed()
    );
    fake.change(|d| d.backend = "Running", json!({"State": 6}));
    watched.until("it runs again", |m| {
        m.icon.is_some_and(|i| i.state == State::Running)
    });
}

#[test]
fn logging_in_is_a_link_from_the_bus_until_tailscaled_runs() {
    let fake = Fake::start("login");
    fake.change(|d| (d.want, d.backend) = (false, "NeedsLogin"), json!({}));
    let mut watched = Watched::start(&fake);
    let model = watched.until("it needs a login", |m| m.row("login").is_some());
    assert_eq!(model.icon.unwrap().state, State::NeedsLogin);
    assert_eq!(model.row("login").unwrap().verbs, ["login"]);

    // The link comes on the bus alone, and the first read can be done
    // before the tool is on it.
    fake.heard();
    watched.tool.act(Some("login"), "login");
    let model = watched.until("there is a link", |m| {
        m.row("login").is_some_and(|r| r.qr.is_some())
    });
    let row = model.row("login").unwrap();
    assert_eq!(
        (row.qr.as_deref(), row.values["open"].as_str()),
        (Some(URL), URL)
    );
    assert_eq!(fake.asked(), ["POST login-interactive"]);

    fake.change(
        |d| (d.want, d.backend) = (true, "Running"),
        json!({"State": 6}),
    );
    let model = watched.until("it runs", |m| {
        m.icon.is_some_and(|i| i.state == State::Running)
    });
    assert_eq!(status(&model), Some(("arne-fw13 is on your tailnet", None)));
    assert!(!serde_json::to_string(&model)
        .unwrap()
        .contains("login.tailscale.com"));
}

#[test]
fn another_account_is_switched_to_and_the_one_in_use_logged_out_of() {
    let fake = Fake::start("accounts");
    let mut watched = Watched::start(&fake);
    watched.tool.visible(true);
    watched.until("the accounts are read", |m| !names(m, "account").is_empty());

    watched.tool.act(Some("acct:b2"), "switch");
    let model = watched.until("work is in use", |m| {
        m.row("acct:b2").is_some_and(|r| r.mark)
    });
    assert_eq!(status(&model), Some(("switched to work", None)));
    assert_eq!(fake.asked(), ["POST profiles/b2"]);

    watched.tool.act(Some("acct:b2"), "logout");
    let model = watched.until("it asks again", |m| m.confirm.is_some());
    assert_eq!(
        status(&model),
        Some(("press d again to log out of work", Some(Tone::Attention)))
    );
    assert!(fake.asked().is_empty());
    watched.tool.act(Some("acct:b2"), "logout");
    watched.until("it is logged out", |m| m.row("login").is_some());
    assert_eq!(fake.asked(), ["POST logout"]);
}

#[test]
fn with_no_drawer_open_the_rows_are_nobody_s_news() {
    let fake = Fake::start("quiet");
    let mut watched = Watched::start(&fake);
    watched.until("it runs", |m| m.icon.is_some());
    assert!(watched.quiet(Duration::from_millis(300)));
    // A peer goes offline: it is read, and not passed on.
    let reads = fake.reads();
    fake.change(|d| d.fox_online = false, json!({"NetMap": {}}));
    assert!(watched.quiet(Duration::from_millis(1500)));
    assert!(fake.reads() > reads);
    // A drawer opens, and is answered only once the rows are up to date.
    watched.tool.visible(true);
    let model = watched
        .models
        .try_recv()
        .expect("the model came before the answer");
    let fox = model.row("nFx1").unwrap();
    assert!(
        fox.sub.as_ref().unwrap().starts_with("offline"),
        "{:?}",
        fox.sub
    );
}

#[test]
fn tailscaled_going_and_coming_back_is_followed() {
    let fake = Fake::start("gone");
    let mut watched = Watched::start(&fake);
    watched.until("it runs", |m| m.icon.is_some());

    fake.stop();
    let model = watched.until("it has gone", |m| m.absent.is_some());
    // The socket's directory is still there, so Tailscale is installed.
    assert_eq!(model.absent.as_deref(), Some("tailscaled isn't running"));
    assert!(model.icon.is_none() && model.sections.is_empty());

    fake.listen();
    watched.until("it is back", |m| {
        m.icon.is_some_and(|i| i.state == State::Running)
    });
}
