//! A tool and its clients, over a real socket.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sc_controls_client::{connect, CallError, Client, Event};
use sc_controls_model::protocol::{Call, Code, Error, Found, Then};
use sc_controls_model::{ExposeSecret, Message, SecretString, Session};
use sc_controls_server::{Asker, Publisher, Server, Tool};
use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(5);
/// Long enough for news that was going to come to have come.
const QUIET: Duration = Duration::from_millis(200);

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

/// A tool that answers the omnibar, and keeps who asked what.
#[derive(Clone, Default)]
struct Searcher(Arc<Mutex<Vec<(String, Asker)>>>);

impl Searcher {
    fn asked(&self) -> Vec<(String, Asker)> {
        self.0.lock().unwrap().clone()
    }
}

fn found(id: &str) -> Found {
    Found {
        id: id.into(),
        name: id.into(),
        meta: None,
        verb: None,
        note: None,
        confirm: false,
    }
}

impl Tool for Searcher {
    fn act(&self, _row: Option<&str>, _verb: &str) {}
    fn answer(&self, _row: &str, _text: SecretString) {}
    fn cancel(&self, _row: &str) {}
    fn searches(&self) -> bool {
        true
    }
    /// Answers `twice` in two lots and `hold` not at all; anything else
    /// with one row named for it.
    fn query(&self, asker: Asker, text: &str, _limit: usize) {
        match text {
            "twice" => {
                asker.results(vec![found("first")], true);
                asker.results(vec![found("second")], false);
            }
            "hold" => {}
            text => {
                asker.results(vec![found(text)], false);
            }
        }
        self.0.lock().unwrap().push((text.into(), asker));
    }
    fn pick(&self, id: &str, _text: &str) -> Result<Option<Then>, Error> {
        match id {
            "drawer" => Ok(Some(Then::Drawer)),
            "plain" => Ok(None),
            id => Err(Error::new(Code::UnknownRow, format!("no row {id:?}"))),
        }
    }
}

/// A searching tool on a socket of its own.
fn searcher(name: &str) -> (PathBuf, Searcher) {
    let dir = std::env::temp_dir().join(format!("controls-{}-{name}", std::process::id()));
    let server = Server::bind("org.example.search", &dir.join("tool.sock")).unwrap();
    let searcher = Searcher::default();
    let tool = searcher.clone();
    std::thread::spawn(move || server.serve(tool));
    (dir.join("tool.sock"), searcher)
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

#[test]
fn rows_go_to_the_client_that_asked_and_to_nobody_else() {
    let (path, _searcher) = searcher("results");
    let (asking, asked) = client(&path);
    let (_other, unasked) = client(&path);
    asking.query(7, "firef", 3);
    assert_eq!(
        asked.recv_timeout(WAIT).unwrap(),
        Event::Results {
            seq: 7,
            rows: vec![found("firef")],
            more: false
        }
    );
    assert!(unasked.recv_timeout(QUIET).is_err());
}

#[test]
fn a_tool_may_answer_one_query_in_two_lots() {
    let (path, _searcher) = searcher("lots");
    let (client, events) = client(&path);
    client.query(1, "twice", 5);
    let lot = |row: &str, more| Event::Results {
        seq: 1,
        rows: vec![found(row)],
        more,
    };
    assert_eq!(events.recv_timeout(WAIT).unwrap(), lot("first", true));
    assert_eq!(events.recv_timeout(WAIT).unwrap(), lot("second", false));
}

#[test]
fn a_newer_query_takes_the_place_of_an_older_one() {
    let (path, searcher) = searcher("newer");
    let (client, events) = client(&path);
    client.query(1, "hold", 5);
    client.query(2, "hold", 5);
    client.query(3, "", 0);
    // The call after them has been answered, so they have all been heard.
    client.describe().unwrap();
    let asked = searcher.asked();
    assert_eq!(asked.len(), 2);
    assert!(asked.iter().all(|(_, asker)| !asker.current()));
    assert!(!asked[0].1.results(vec![found("late")], false));
    assert!(!asked[1].1.results(vec![found("later")], false));
    assert!(events.recv_timeout(QUIET).is_err());

    client.query(4, "hold", 5);
    client.describe().unwrap();
    let asker = searcher.asked().pop().unwrap().1;
    assert!(asker.current());
    assert!(asker.results(vec![found("now")], false));
    assert_eq!(
        events.recv_timeout(WAIT).unwrap(),
        Event::Results {
            seq: 4,
            rows: vec![found("now")],
            more: false
        }
    );
}

#[test]
fn a_tool_that_does_not_search_refuses_a_query_and_a_pick() {
    let (path, _publisher, _heard) = tool("refuses");
    let (client, events) = client(&path);
    client.query(5, "firef", 3);
    match events.recv_timeout(WAIT).unwrap() {
        Event::Refused { seq, error } => {
            assert_eq!(seq, 5);
            assert_eq!(error.code, Code::MethodNotFound);
        }
        other => panic!("{other:?}"),
    }
    client.pick("pkg:firefox", "firef");
    match events.recv_timeout(WAIT).unwrap() {
        Event::Picked(Err(error)) => assert_eq!(error.code, Code::MethodNotFound),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_pick_is_answered_with_what_the_tool_asks_of_the_shell() {
    let (path, _searcher) = searcher("pick");
    let (client, events) = client(&path);
    client.pick("drawer", "x");
    assert_eq!(
        events.recv_timeout(WAIT).unwrap(),
        Event::Picked(Ok(Some(Then::Drawer)))
    );
    client.pick("plain", "x");
    assert_eq!(events.recv_timeout(WAIT).unwrap(), Event::Picked(Ok(None)));
    client.pick("nowhere", "x");
    match events.recv_timeout(WAIT).unwrap() {
        Event::Picked(Err(error)) => assert_eq!(error.code, Code::UnknownRow),
        other => panic!("{other:?}"),
    }
}

#[test]
fn describe_lists_query_and_pick_for_a_tool_that_searches() {
    let (path, _searcher) = searcher("describes");
    let (client, _events) = client(&path);
    let described = client.describe().unwrap();
    assert!(described["methods"]["query"].is_object());
    assert!(described["methods"]["pick"].is_object());

    let (path, _publisher, _heard) = tool("describes-not");
    let (client, _events) = self::client(&path);
    let described = client.describe().unwrap();
    assert!(described["methods"]["query"].is_null());
    assert!(described["methods"]["pick"].is_null());
}
