//! A tool and its clients, over a real socket.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sc_controls_client::{connect, CallError, Client, Event};
use sc_controls_model::protocol::{Call, Code};
use sc_controls_model::{ExposeSecret, Message, SecretString, Session};
use sc_controls_server::{Publisher, Server, Tool};
use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(5);

/// Writes down what it is asked.
#[derive(Clone, Default)]
struct Heard(Arc<Mutex<Vec<String>>>);

impl Heard {
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap())
    }

    fn note(&self, what: String) {
        self.0.lock().unwrap().push(what);
    }

    /// What was heard, once something has been.
    fn soon(&self) -> Vec<String> {
        for _ in 0..250 {
            let heard = self.take();
            if !heard.is_empty() {
                return heard;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Vec::new()
    }
}

impl Tool for Heard {
    fn act(&self, row: Option<&str>, verb: &str) {
        self.note(format!("act({}, {verb})", row.unwrap_or("null")));
    }
    fn answer(&self, row: &str, text: SecretString) {
        self.note(format!("answer({row}, {})", text.expose_secret()));
    }
    fn cancel(&self, row: &str) {
        self.note(format!("cancel({row})"));
    }
    fn visible(&self, open: bool) {
        self.note(format!("visible({open})"));
    }
    fn set(&self, row: &str, level: f32) {
        self.note(format!("set({row}, {level})"));
    }
    fn sessions(&self, sessions: Option<Vec<Session>>) {
        let ids = sessions.map(|all| all.into_iter().map(|s| s.id).collect::<Vec<_>>());
        self.note(format!("sessions({ids:?})"));
    }
}

fn model(status: &str) -> Value {
    json!({
        "title": "Wi-Fi",
        "icon": {"state": "connected"},
        "sections": [{"title": "known", "rows": [{"id": "fjordnett", "name": "fjordnett", "verbs": ["connect"]}]}],
        "verbs": [
            {"id": "connect", "key": "↵", "label": "connect", "scope": "row"},
            {"id": "scan", "key": "s", "label": "scan", "scope": "drawer"},
        ],
        "status": {"text": status},
    })
}

/// A tool on a socket of its own, and what it hears.
fn tool(name: &str) -> (PathBuf, Publisher, Heard) {
    let dir = std::env::temp_dir().join(format!("controls-{}-{name}", std::process::id()));
    let path = dir.join("tool.sock");
    let server = Server::bind("org.example.tool", &path).unwrap();
    let (publisher, heard) = (server.publisher(), Heard::default());
    let tool = heard.clone();
    std::thread::spawn(move || server.serve(tool));
    (path, publisher, heard)
}

fn client(path: &Path) -> (Client, Receiver<Event>) {
    let (tx, events) = mpsc::channel();
    let client = connect(path, move |event| {
        let _ = tx.send(event);
    })
    .unwrap();
    (client, events)
}

fn status(events: &Receiver<Event>) -> String {
    match events.recv_timeout(WAIT).unwrap() {
        Event::Model(Some(model)) => model.status.map(|s| s.text).unwrap_or_default(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn every_client_is_sent_the_model_and_any_of_them_can_act() {
    let (path, publisher, heard) = tool("shared");
    publisher.publish(Some(&model("one")));
    let (first, first_events) = client(&path);
    let (second, second_events) = client(&path);
    assert_eq!(status(&first_events), "one");
    assert_eq!(status(&second_events), "one");
    publisher.publish(Some(&model("two")));
    assert_eq!(status(&first_events), "two");
    assert_eq!(status(&second_events), "two");

    let act = |row: Option<&str>, verb: &str| Message::Act {
        row: row.map(Into::into),
        verb: verb.into(),
    };
    assert_eq!(first.tell(act(Some("fjordnett"), "connect")), Ok(()));
    assert_eq!(second.tell(act(None, "scan")), Ok(()));
    let answer = Message::Answer {
        row: "fjordnett".into(),
        text: SecretString::from("hunter2-hunter2".to_string()),
    };
    assert_eq!(second.tell(answer), Ok(()));
    second.send(Message::Cancel {
        row: "fjordnett".into(),
    });
    // Sent without waiting, so heard a moment later.
    let mut all = heard.take();
    while all.len() < 4 {
        let more = heard.soon();
        assert!(!more.is_empty(), "{all:?}");
        all.extend(more);
    }
    assert_eq!(
        all,
        [
            "act(fjordnett, connect)",
            "act(null, scan)",
            "answer(fjordnett, hunter2-hunter2)",
            "cancel(fjordnett)"
        ]
    );

    publisher.publish(None::<&Value>);
    assert_eq!(first_events.recv_timeout(WAIT).unwrap(), Event::Model(None));
}

#[test]
fn a_tool_says_what_was_wrong_with_a_call() {
    let (path, publisher, heard) = tool("errors");
    publisher.publish(Some(&model("one")));
    let (client, _events) = client(&path);
    let code = |result: Result<(), CallError>| match result {
        Err(CallError::Tool(error)) => error.code,
        other => panic!("{other:?}"),
    };
    let act = |row: Option<&str>, verb: &str| Message::Act {
        row: row.map(Into::into),
        verb: verb.into(),
    };
    assert_eq!(
        code(client.tell(act(Some("nowhere"), "connect"))),
        Code::UnknownRow
    );
    assert_eq!(
        code(client.tell(act(Some("fjordnett"), "dance"))),
        Code::BadRequest
    );
    let set = |row: &str| Message::Set {
        row: row.into(),
        level: 0.5,
    };
    assert_eq!(code(client.tell(set("nowhere"))), Code::UnknownRow);
    assert!(heard.take().is_empty());
    assert_eq!(client.tell(set("fjordnett")), Ok(()));
    assert_eq!(heard.soon(), ["set(fjordnett, 0.5)"]);
    let described = client.describe().unwrap();
    assert_eq!(described["id"], "org.example.tool");
    assert_eq!(described["v"], 1);
    assert!(described["methods"]["act"].is_object());
}

#[test]
fn a_tool_hears_when_its_drawer_is_on_show_anywhere() {
    let (path, _publisher, heard) = tool("visible");
    let (first, _a) = client(&path);
    let (second, _b) = client(&path);
    first.visible(true);
    assert_eq!(heard.soon(), ["visible(true)"]);
    // A second drawer open, or the first one of two closing, is no news.
    // Waited for: each client has a thread of its own at the tool, and the
    // first closing ahead of the second opening would be news twice.
    assert_eq!(second.show(true), Ok(()));
    first.visible(false);
    assert_eq!(first.call(&Call::Describe).map(|_| ()), Ok(()));
    assert_eq!(second.call(&Call::Describe).map(|_| ()), Ok(()));
    assert!(heard.take().is_empty());
    // A client that goes takes its drawer with it.
    drop(second);
    assert_eq!(heard.soon(), ["visible(false)"]);
}

#[test]
fn a_shell_s_sessions_outlast_another_client_s() {
    let session = |id: &str| Session {
        id: id.into(),
        server: "/run/user/1000/rex/server.sock".into(),
        host: None,
        place: None,
        link: Default::default(),
    };
    let (path, _publisher, heard) = tool("sessions");
    let (shell, _shell_events) = client(&path);
    shell.sessions(vec![session("mine")]);
    assert_eq!(heard.soon(), [r#"sessions(Some(["mine"]))"#]);

    let (idle, _idle_events) = client(&path);
    idle.describe().unwrap();
    drop(idle);
    let (other, _other_events) = client(&path);
    other.sessions(vec![session("theirs")]);
    assert_eq!(heard.soon(), [r#"sessions(Some(["theirs"]))"#]);
    drop(other);
    assert_eq!(heard.soon(), [r#"sessions(Some(["mine"]))"#]);

    drop(shell);
    assert_eq!(heard.soon(), ["sessions(None)"]);
}

#[test]
fn a_client_hears_when_the_socket_goes() {
    let dir = std::env::temp_dir().join(format!("controls-{}-gone", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("tool.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let (client, events) = client(&path);
    // A tool that takes the connection and then goes away.
    let (stream, _) = listener.accept().unwrap();
    drop(stream);
    match events.recv_timeout(WAIT).unwrap() {
        Event::Gone(reason) => assert!(!reason.is_empty()),
        other => panic!("{other:?}"),
    }
    assert_eq!(client.describe(), Err(CallError::Gone));
    drop(listener);
    std::fs::remove_file(&path).unwrap();
    assert!(connect(&path, |_| {}).is_err());
}

#[test]
fn a_socket_is_for_its_owner_alone_and_only_one_tool_holds_it() {
    use std::os::unix::fs::PermissionsExt;
    let (path, _publisher, _heard) = tool("mode");
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);
    let second = Server::bind("org.example.tool", &path);
    assert_eq!(
        second.err().map(|e| e.kind()),
        Some(std::io::ErrorKind::AddrInUse)
    );
}
