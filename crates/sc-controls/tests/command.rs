//! The `sc-controls` command against tools on real sockets: one made with
//! this repo's server, and the example that uses none of its code.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sc_controls_model::{ExposeSecret, SecretString};
use sc_controls_server::{Publisher, Server, Tool};
use serde_json::{json, Value};

/// A runtime and a data directory of its own for each test.
struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let home = std::env::temp_dir().join(format!("controls-cmd-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("data/springchick/controls")).unwrap();
        std::fs::create_dir_all(home.join("run/springchick/controls")).unwrap();
        Home(home)
    }

    fn manifest(&self, short: &str, id: &str, name: &str) -> PathBuf {
        let text = format!("id = \"{id}\"\nname = \"{name}\"\nsocket = \"{short}.sock\"\n");
        let file = self
            .0
            .join(format!("data/springchick/controls/{short}.toml"));
        std::fs::write(file, text).unwrap();
        self.0
            .join(format!("run/springchick/controls/{short}.sock"))
    }

    /// Runs `sc-controls ARGS` with `input` on its standard input.
    fn controls(&self, args: &[&str], input: &str) -> (i32, String, String) {
        use std::io::Write;
        let mut child = Command::new(env!("CARGO_BIN_EXE_sc-controls"))
            .args(args)
            .env("XDG_RUNTIME_DIR", self.0.join("run"))
            .env("XDG_DATA_HOME", self.0.join("data"))
            .env("XDG_DATA_DIRS", self.0.join("nowhere"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let Output {
            status,
            stdout,
            stderr,
        } = child.wait_with_output().unwrap();
        let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).trim_end().to_string();
        (status.code().unwrap_or(-1), text(stdout), text(stderr))
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A tool with one network to join, which wants a password and then to be
/// asked twice before it lets go again.
#[derive(Clone)]
struct Lamp {
    publisher: Publisher,
    state: Arc<Mutex<LampState>>,
}

#[derive(Default)]
struct LampState {
    joined: bool,
    prompt: Option<Option<&'static str>>,
    confirm: bool,
    status: Option<(String, Option<&'static str>)>,
}

impl Lamp {
    fn publish(&self) {
        let s = self.state.lock().unwrap();
        let verbs: &[&str] = if s.joined { &["drop"] } else { &["join"] };
        let mut model = json!({
            "title": "Lamp",
            "icon": null,
            "switch": {"label": "lamp0", "on": true},
            "sections": [{"title": "lamps", "rows": [
                {"id": "desk", "name": "desk", "mark": s.joined, "verbs": verbs},
                {"id": "shelf", "name": "shelf", "sub": "out of reach", "verbs": []},
            ]}],
            "verbs": [
                {"id": "join", "key": "↵", "label": "join", "scope": "row"},
                {"id": "drop", "key": "d", "label": "drop", "scope": "row"},
                {"id": "blink", "key": "b", "label": "blink", "scope": "drawer"},
                {"id": "power", "key": "t", "label": "on/off", "scope": "drawer"},
            ],
        });
        if let Some((text, tone)) = &s.status {
            model["status"] = json!({"text": text, "tone": tone});
        }
        if let Some(error) = &s.prompt {
            model["prompt"] = json!({"row": "desk", "label": "Password for desk", "secret": true, "error": error});
        }
        if s.confirm {
            model["confirm"] = json!({"row": "desk", "verb": "drop"});
        }
        self.publisher.publish(Some(&model));
    }

    fn set(&self, change: impl FnOnce(&mut LampState)) {
        change(&mut self.state.lock().unwrap());
        self.publish();
    }
}

impl Tool for Lamp {
    fn act(&self, _row: Option<&str>, verb: &str) {
        match verb {
            "join" => self.set(|s| s.prompt = Some(None)),
            "drop" if self.state.lock().unwrap().confirm => self.set(|s| {
                (s.confirm, s.joined) = (false, false);
                s.status = Some(("dropped desk".into(), None));
            }),
            "drop" => self.set(|s| {
                s.confirm = true;
                s.status = Some(("press d again to drop desk".into(), Some("attention")));
            }),
            // Says nothing and changes nothing.
            "blink" => {}
            _ => self.set(|s| {
                s.status = Some(("not allowed to change the lamp".into(), Some("failed")))
            }),
        }
    }

    fn answer(&self, _row: &str, text: SecretString) {
        match text.expose_secret() {
            "let-me-in" => {
                self.set(|s| {
                    s.prompt = None;
                    s.status = Some(("joining desk".into(), Some("progress")));
                });
                std::thread::sleep(Duration::from_millis(150));
                self.set(|s| {
                    s.joined = true;
                    s.status = Some(("joined desk".into(), None));
                });
            }
            "nearly" => self.set(|s| {
                s.prompt = Some(Some("That password didn't work."));
                s.status = Some(("wrong password for desk".into(), Some("failed")));
            }),
            _ => self.set(|s| s.prompt = Some(Some("Passwords are longer than that."))),
        }
    }

    fn cancel(&self, _row: &str) {
        self.set(|s| (s.prompt, s.confirm, s.status) = (None, false, None));
    }
}

fn lamp(path: &Path) -> Lamp {
    let server = Server::bind("org.example.lamp", path).unwrap();
    let lamp = Lamp {
        publisher: server.publisher(),
        state: Arc::default(),
    };
    lamp.publish();
    let tool = lamp.clone();
    std::thread::spawn(move || server.serve(tool));
    lamp
}

#[test]
fn it_lists_the_tools_and_finds_one_by_any_of_its_names() {
    let home = Home::new("names");
    let path = home.manifest("lamp", "org.example.lamp", "Lamp");
    home.manifest("absent", "org.example.absent", "Absent");
    let _lamp = lamp(&path);
    let (code, out, _) = home.controls(&[], "");
    assert_eq!(code, 0);
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        [
            "absent  org.example.absent  Absent  (no socket)",
            "lamp    org.example.lamp    Lamp"
        ]
    );
    for name in ["lamp", "org.example.lamp", "Lamp"] {
        let (code, out, _) = home.controls(&[name, "list"], "");
        assert_eq!(
            (code, out.as_str()),
            (0, "lamps\n  desk\n  shelf  out of reach")
        );
    }
    let (code, _, err) = home.controls(&["torch", "list"], "");
    assert_eq!(
        (code, err.as_str()),
        (2, "no tool torch: there is absent, lamp")
    );
    let (code, _, err) = home.controls(&["absent", "list"], "");
    assert_eq!(code, 1);
    assert!(err.starts_with("Absent isn't running: "), "{err}");
}

#[test]
fn a_verb_is_asked_answered_and_waited_on() {
    let home = Home::new("verbs");
    let lamp = lamp(&home.manifest("lamp", "org.example.lamp", "Lamp"));

    // A password too short is said so, and the question withdrawn.
    let (code, _, err) = home.controls(&["lamp", "join", "desk", "--password-stdin"], "no\n");
    assert_eq!((code, err.as_str()), (1, "Passwords are longer than that."));
    assert!(lamp.state.lock().unwrap().prompt.is_none());
    // A wrong one fails in the tool's own words.
    let (code, _, err) = home.controls(&["lamp", "join", "desk", "--password-stdin"], "nearly\n");
    assert_eq!((code, err.as_str()), (1, "wrong password for desk"));
    lamp.set(|s| (s.prompt, s.status) = (None, None));
    // The right one is waited on through what is in progress.
    let (code, out, _) =
        home.controls(&["lamp", "join", "desk", "--password-stdin"], "let-me-in\n");
    assert_eq!((code, out.as_str()), (0, "joined desk"));
    let (_, out, _) = home.controls(&["lamp", "list"], "");
    assert_eq!(out.lines().nth(1), Some("● desk"));

    // Asked for by name, a verb that wants confirming isn't asked twice.
    let (code, out, _) = home.controls(&["lamp", "drop", "desk"], "");
    assert_eq!((code, out.as_str()), (0, "dropped desk"));
    // One that changes nothing is done when it has been taken.
    let (code, out, err) = home.controls(&["lamp", "blink"], "");
    assert_eq!((code, out.as_str(), err.as_str()), (0, "", ""));
}

#[test]
fn what_cannot_be_done_is_said_before_or_by_the_tool() {
    let home = Home::new("refusals");
    let _lamp = lamp(&home.manifest("lamp", "org.example.lamp", "Lamp"));
    let usage = |args: &[&str]| home.controls(args, "");
    assert_eq!(usage(&["lamp", "dance"]).0, 2);
    assert_eq!(
        usage(&["lamp", "join"]),
        (2, String::new(), "join what? It takes a row".into())
    );
    assert_eq!(usage(&["lamp", "blink", "desk"]).0, 2);
    assert_eq!(
        usage(&["lamp", "join", "attic"]),
        (1, String::new(), "attic is not listed".into())
    );
    assert_eq!(
        usage(&["lamp", "drop", "desk"]).2,
        "desk doesn't take drop: it takes join"
    );
    assert_eq!(
        usage(&["lamp", "join", "shelf"]).2,
        "shelf doesn't take join: nothing can be done with it from here"
    );
    // A tool's refusal for want of permission is its own exit code.
    assert_eq!(
        usage(&["lamp", "off"]),
        (3, String::new(), "not allowed to change the lamp".into())
    );
    assert_eq!(usage(&["lamp", "on"]).0, 0);
    // And it says what it is.
    let (code, out, _) = usage(&["lamp", "describe"]);
    let described: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        (code, &described["id"], &described["v"]),
        (0, &json!("org.example.lamp"), &json!(1))
    );
}

/// The example tool, which uses none of this repo's code.
struct Python(Child);

impl Drop for Python {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_tool_with_none_of_our_code_is_a_tool() {
    let home = Home::new("python");
    let path = home.manifest("hello", "org.example.hello", "Hello");
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/hello-tool.py");
    let Ok(tool) = Command::new("python3").arg(script).arg(&path).spawn() else {
        eprintln!("no python3: skipped");
        return;
    };
    let _tool = Python(tool);
    for _ in 0..250 {
        if path.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let (code, out, err) = home.controls(&["hello", "list"], "");
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(
        out,
        "drinks 3\n● tea     a cup of tea\n  coffee  a cup of coffee\n  water   a cup of water"
    );
    let (code, out, _) = home.controls(&["hello", "pick", "coffee"], "");
    assert_eq!((code, out.as_str()), (0, "picked coffee"));
    let (_, out, _) = home.controls(&["hello", "list"], "");
    assert_eq!(out.lines().nth(2), Some("● coffee  a cup of coffee"));
    // Its switch, by the key every drawer flips one with.
    assert_eq!(home.controls(&["hello", "off"], "").0, 0);
    let (_, out, _) = home.controls(&["hello", "list"], "");
    assert_eq!(out, "the kettle is off");
    let (_, out, _) = home.controls(&["hello", "list", "--json"], "");
    let model: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(model["switch"]["on"], json!(false));
    assert_eq!(home.controls(&["hello", "on"], "").0, 0);
    // It says no in the protocol's words.
    let (code, _, err) = home.controls(&["hello", "pick", "wine"], "");
    assert_eq!((code, err.as_str()), (1, "wine is not listed"));
    let (code, out, _) = home.controls(&["hello", "describe"], "");
    let described: Value = serde_json::from_str(&out).unwrap();
    assert_eq!((code, &described["id"]), (0, &json!("org.example.hello")));
}

/// A tool whose rows have ids nobody would type, and a verb the drawer
/// does itself. It writes down what it is asked.
#[derive(Clone)]
struct Tailnet {
    publisher: Publisher,
    asked: Arc<Mutex<Vec<String>>>,
    /// There is no tailnet to show any more.
    gone: Arc<Mutex<bool>>,
}

impl Tool for Tailnet {
    fn act(&self, row: Option<&str>, verb: &str) {
        let row = row.unwrap_or("null");
        self.asked
            .lock()
            .unwrap()
            .push(format!("act({row}, {verb})"));
    }
    fn answer(&self, _row: &str, _text: SecretString) {}
    fn cancel(&self, _row: &str) {}
    fn visible(&self, open: bool) {
        self.asked.lock().unwrap().push(format!("visible({open})"));
        // The rows are only kept up while somebody looks.
        if open && !*self.gone.lock().unwrap() {
            self.publish("3/3");
        }
    }
}

impl Tailnet {
    fn publish(&self, count: &str) {
        let device = |id: &str, name: &str, address: &str| {
            json!({"id": id, "name": name, "trailing": "100.101.7.12",
                   "values": {"copy-address": address}, "verbs": ["copy-address"]})
        };
        self.publisher.publish(Some(&json!({
            "title": "Tailnet",
            "icon": null,
            "sections": [
                {"title": "exit node", "rows": [
                    {"id": "exit:none", "name": "none", "mark": true, "verbs": ["use"]},
                    {"id": "exit:nFx1", "name": "fox", "verbs": ["use"]},
                    {"id": "mv:NO", "name": "Norway", "sub": "2 cities",
                     "choice": {"options": ["best", "Oslo"], "index": 1},
                     "verbs": ["use"]},
                ]},
                {"title": "devices", "count": count, "rows": [
                    device("nFx1", "fox", "fox.tail3f2a.ts.net"),
                    device("nTw1", "twin", "twin.tail3f2a.ts.net"),
                    device("nTw2", "twin", "twin-1.tail3f2a.ts.net"),
                ]},
            ],
            "verbs": [
                {"id": "use", "key": "↵", "label": "use", "scope": "row"},
                {"id": "copy-address", "key": "↵", "label": "copy address", "scope": "row",
                 "shell": "copy"},
            ],
        })));
    }
}

#[test]
fn a_row_goes_by_its_name_and_a_verb_of_the_shell_s_is_said() {
    let home = Home::new("tailnet");
    let path = home.manifest("tailnet", "org.example.tailnet", "Tailnet");
    let server = Server::bind("org.example.tailnet", &path).unwrap();
    let tailnet = Tailnet {
        publisher: server.publisher(),
        asked: Arc::default(),
        gone: Arc::default(),
    };
    tailnet.publish("stale");
    let tool = tailnet.clone();
    std::thread::spawn(move || server.serve(tool));
    let asked = || std::mem::take(&mut *tailnet.asked.lock().unwrap());
    let acts = || -> Vec<String> {
        asked()
            .into_iter()
            .filter(|a| a.starts_with("act"))
            .collect()
    };

    // It looks before it lists, so what it lists is not what was last
    // sent when nobody did.
    let (code, out, _) = home.controls(&["tailnet", "list"], "");
    assert_eq!(code, 0);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[4], "devices 3/3");
    // A row's choice is what it ends in.
    assert_eq!(lines[3], "  Norway  2 cities  Oslo");
    assert!(asked().contains(&"visible(true)".to_string()));

    // Two rows are called fox, and one of them takes `use`.
    assert_eq!(home.controls(&["tailnet", "use", "fox"], "").0, 0);
    assert_eq!(acts(), ["act(exit:nFx1, use)"]);
    assert_eq!(home.controls(&["tailnet", "use", "exit:none"], "").0, 0);
    assert_eq!(acts(), ["act(exit:none, use)"]);

    // What the drawer would copy is printed, and the tool hears nothing.
    let (code, out, _) = home.controls(&["tailnet", "copy-address", "fox"], "");
    assert_eq!((code, out.as_str()), (0, "fox.tail3f2a.ts.net"));
    let (code, out, _) = home.controls(&["tailnet", "copy-address", "nTw2"], "");
    assert_eq!((code, out.as_str()), (0, "twin-1.tail3f2a.ts.net"));
    assert_eq!(acts(), Vec::<String>::new());

    // A name two rows share for the same verb doesn't say which.
    let (code, _, err) = home.controls(&["tailnet", "copy-address", "twin"], "");
    assert_eq!(code, 1);
    assert_eq!(
        err,
        "more than one row is called twin: use its id, from list --json"
    );
    let (code, _, err) = home.controls(&["tailnet", "use", "twin"], "");
    assert_eq!(
        (code, err.as_str()),
        (1, "twin doesn't take use: it takes copy-address")
    );
    assert_eq!(home.controls(&["tailnet", "use"], "").0, 2);

    // With nothing to show, it says why.
    *tailnet.gone.lock().unwrap() = true;
    tailnet.publisher.publish(Some(&json!({
        "title": "Tailnet", "absent": "tailscaled isn't running",
    })));
    let (code, out, err) = home.controls(&["tailnet", "list"], "");
    assert_eq!((code, out.as_str()), (1, ""));
    assert_eq!(err, "Tailnet: tailscaled isn't running");
    let (code, out, _) = home.controls(&["tailnet", "list", "--json"], "");
    assert_eq!(code, 0);
    let model: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(model["absent"], json!("tailscaled isn't running"));
}
