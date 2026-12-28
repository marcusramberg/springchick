use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

use sc_controls_model::{
    ExposeSecret, Model, Prompt, PromptKind, Row, Scope, SecretString, Section, Status, Tone, Verb,
};
use sc_controls_server::{Publisher, Server, Tool};
use webxy_vault::flow::{About, Asks, Event, Purpose, Question, Trouble, Who, PIN_OFF};
use webxy_vault::names::{plain, short_host, site_host};
use webxy_vault::pwdxy::{Deed, Fields, Want};
use webxy_vault::secret::Secret;
use webxy_vault::sync::{self, Side, View};
use webxy_vault::wire::{Finger, Kind};

use crate::{door, Input};

const ID: &str = "org.springchick.vault";
const SOCKET: &str = "vault.sock";
const TITLE: &str = "Vault";
/// What a drawer has room for beside its margins.
const ROOM: usize = 32;
const PASSWORD: &str = "password";
/// springchick waits this long for a tool, and then some.
const SHOWS_WITHIN: Duration = Duration::from_secs(5);

/// How a question reads.
struct Words {
    name: String,
    sub: String,
    /// What the finger is for.
    finger: String,
    /// And the password or the PIN, where that is not plain.
    typed: Option<String>,
    enter: &'static str,
}

fn webxy(about: &About) -> Words {
    let name = about.account.as_deref().map(plain);
    let (doing, enter) = match (about.purpose, &name) {
        (Purpose::Passkey(Kind::Get), Some(name)) => (format!("sign in as {name}"), "sign in"),
        (Purpose::Passkey(Kind::Get), None) => ("sign in".into(), "sign in"),
        (Purpose::Passkey(Kind::Create), None) => ("make a passkey".into(), "make passkey"),
        (Purpose::Passkey(Kind::Create), Some(_)) => ("replace your passkey".into(), "replace"),
        (Purpose::Fill, _) => ("fill in your login".into(), "fill in"),
        (Purpose::Save, Some(name)) => (format!("save the password for {name}"), "save"),
        (Purpose::Save, None) => ("save the password".into(), "save"),
    };
    Words {
        name: short_host(&about.site, ROOM),
        sub: format!("webxy: {doing}"),
        finger: String::new(),
        typed: None,
        enter,
    }
}

/// What is to change, with where the login will then be used.
fn changes(fields: &Fields) -> String {
    let to = |what: &str, text: &str| format!("its {what} to {}", plain(text));
    let site = |site: &String| match site_host(site) {
        Some(host) => to("site", &short_host(host, ROOM)),
        None => "its site to none".into(),
    };
    let changes = [
        (fields.password.is_some() || fields.generate).then(|| "its password".to_owned()),
        fields.site.as_ref().map(site),
        fields.name.as_ref().map(|name| to("username", name)),
        fields.title.as_ref().map(|title| to("name", title)),
    ];
    let changes: Vec<_> = changes.into_iter().flatten().collect();
    changes.join(", ")
}

fn terminal(entry: &str, want: &Want, by: &str) -> Words {
    let mut typed = "for a terminal".to_owned();
    let (deed, finger): (&'static str, String) = match want {
        Want::To { deed, .. } => match deed {
            Deed::Show(field) | Deed::Copy(field) => {
                let deed = match deed {
                    Deed::Copy(_) => "copy",
                    _ => "show",
                };
                (deed, format!("a terminal asks for this {field}"))
            }
            Deed::Change(fields) => {
                let changes = changes(fields);
                typed = format!("for a terminal to change {changes}");
                ("change", format!("a terminal asks to change {changes}"))
            }
            Deed::Delete => ("delete", "a terminal asks to delete this login".into()),
        },
        Want::Add(fields) => {
            let site = fields.site.as_deref().and_then(site_host);
            let whose = site.map_or_else(String::new, |host| {
                format!(" for {}", short_host(host, ROOM))
            });
            ("add", format!("a terminal asks to add this login{whose}"))
        }
        Want::List | Want::Open | Want::Generate => {
            ("open", "a terminal asks for the names in the vault".into())
        }
    };
    Words {
        name: match entry {
            "" => "The vault".into(),
            entry => plain(entry),
        },
        sub: format!("{deed} · started by {}", plain(by)),
        finger,
        typed: Some(typed),
        enter: deed,
    }
}

fn tries(count: u32) -> String {
    match count {
        1 => "1 try".into(),
        _ => format!("{count} tries"),
    }
}

fn wrong_finger(finger: Finger, misses: u32) -> Option<String> {
    match finger {
        Finger::Missed => Some(format!("Not this finger · {}", tries(misses))),
        Finger::Unclear => Some("Not read well".into()),
        Finger::Reading | Finger::Off => None,
    }
}

fn trouble(what: Trouble) -> String {
    match what {
        Trouble::Password(wrongs) => format!("Wrong password · {}", tries(wrongs)),
        Trouble::Pin(wrongs) => format!("Wrong PIN · {}", tries(wrongs)),
        Trouble::PinOff => format!("Wrong PIN · {PIN_OFF}"),
        Trouble::NotAPin => "A PIN has six digits or more.".into(),
        Trouble::NotTheSame => "The two were not the same. Choose it again.".into(),
        Trouble::NotSaved => "The vault did not save it. Try again.".into(),
    }
}

fn words(who: &Who) -> Words {
    match who {
        Who::Webxy(about) => webxy(about),
        Who::Window => Words {
            name: "Passwords".into(),
            sub: "open the vault".into(),
            finger: String::new(),
            typed: None,
            enter: "unlock",
        },
        Who::Terminal { entry, want, by } => terminal(entry, want, by),
    }
}

const SERVER: &str = "server";
const MINE: &str = "keep-mine";
const THEIRS: &str = "keep-theirs";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub server: String,
    pub view: View,
    pub waiting: u32,
}

fn waits(waiting: u32) -> Option<String> {
    match waiting {
        0 => None,
        1 => Some("1 change waits".into()),
        many => Some(format!("{many} changes wait")),
    }
}

fn lasting(minutes: u64) -> String {
    match minutes {
        0..2 => String::new(),
        2..120 => format!(" for {minutes} minutes"),
        120..2880 => format!(" for {} hours", minutes / 60),
        _ => format!(" for {} days", minutes / 1440),
    }
}

/// The vault and the server's copy of it.
pub fn server(shown: &Shown) -> Model<()> {
    let Shown {
        server,
        view,
        waiting,
    } = shown;
    let (says, tone) = match view {
        View::Fine => ("up to date".into(), None),
        View::Locked => ("not asked until the vault is open".into(), None),
        View::NoVault => ("no vault here or there yet".into(), Some(Tone::Attention)),
        View::Sending => ("sending…".into(), Some(Tone::Progress)),
        View::Merging => ("merging…".into(), Some(Tone::Progress)),
        View::Away { minutes, why } => (
            format!("no answer{}: {}", lasting(*minutes), plain(why)),
            Some(Tone::Attention),
        ),
        View::Trouble(why) => (why.clone(), Some(Tone::Failed)),
        View::OtherKey { .. } => (
            "The vault there has another password.".into(),
            Some(Tone::Attention),
        ),
        View::Unrelated => (
            "The vault there is not this one.".into(),
            Some(Tone::Attention),
        ),
    };
    let says = match waits(*waiting) {
        Some(changes) if *view == View::Fine => changes,
        Some(changes) => format!("{changes}: {says}"),
        None => says,
    };
    let prompt = match view {
        View::OtherKey {
            checking: false,
            wrongs,
            barred,
        } => Some(Prompt {
            row: SERVER.into(),
            label: format!("Vault password on {server}"),
            secret: true,
            enter: Some("merge".into()),
            error: match (barred, wrongs) {
                (true, _) => Some("Five wrong passwords. Wait a minute.".into()),
                (false, 0) => None,
                (false, _) => Some("That password is wrong.".into()),
            },
            ..Prompt::default()
        }),
        _ => None,
    };
    let verbs = match view {
        View::Unrelated => vec![
            Verb::new(MINE, "m", "keep this one", Scope::Row),
            Verb::new(THEIRS, "t", &format!("keep {server}'s"), Scope::Row),
        ],
        _ => Vec::new(),
    };
    let status = match view {
        View::Unrelated => Some("The one you do not keep stays as a file."),
        View::OtherKey { .. } => Some("Both then have the password that was set last."),
        _ => None,
    };
    let status = status.map(|text| Status::new(text, None));
    Model {
        title: TITLE.into(),
        status,
        sections: vec![Section {
            rows: vec![Row {
                id: SERVER.into(),
                name: server.clone(),
                sub: Some(says),
                tone,
                verbs: verbs.iter().map(|verb| verb.id.clone()).collect(),
                ..Row::default()
            }],
            ..Section::default()
        }],
        verbs,
        prompt,
        ..Model::default()
    }
}

/// springchick closes a drawer whose tool has nothing to show.
pub fn model(question: Option<&Question>) -> Model<()> {
    let Some(asked) = question else {
        return Model {
            unlisted: true,
            ..Model::absent(TITLE, "nothing is asking for the vault's password")
        };
    };
    let typed = |what: &str, words: &Words| Prompt {
        label: match &words.typed {
            Some(why) => format!("{what}, {why}"),
            None => what.into(),
        },
        secret: true,
        enter: Some(words.enter.into()),
        error: asked.trouble.map(trouble),
        ..Prompt::default()
    };
    let mut verbs = Vec::new();
    let (words, prompt) = match &asked.asks {
        Asks::Password(who) => {
            let words = words(who);
            let mut prompt = typed("Vault password", &words);
            // Said once, where the window alone asks.
            let why = asked.why.filter(|_| matches!(who, Who::Window));
            if let Some(why) = why.filter(|_| asked.trouble != Some(Trouble::PinOff)) {
                prompt.label = why.into();
            }
            (words, prompt)
        }
        Asks::Pin(who) => {
            let words = words(who);
            let prompt = Prompt {
                kind: PromptKind::Number,
                ..typed("PIN", &words)
            };
            (words, prompt)
        }
        Asks::Finger {
            who,
            finger,
            misses,
            pin,
        } => {
            let words = words(who);
            let other = match pin {
                true => "use the PIN",
                false => "use the password",
            };
            verbs.push(Verb::new(PASSWORD, "p", other, Scope::Row));
            let prompt = Prompt {
                kind: PromptKind::Finger,
                label: words.finger.clone(),
                code: Some("Touch the sensor".into()),
                error: wrong_finger(*finger, *misses),
                ..Prompt::default()
            };
            (words, prompt)
        }
        Asks::NewPin { again } => {
            let (label, enter) = match again {
                false => ("six digits or more", "next"),
                true => ("the same once more", "set PIN"),
            };
            let words = Words {
                name: "Set a PIN for this device".into(),
                sub: "in place of the vault password".into(),
                finger: String::new(),
                typed: None,
                enter,
            };
            let prompt = Prompt {
                kind: PromptKind::Number,
                cancel: Some("not now".into()),
                ..typed(label, &words)
            };
            (words, prompt)
        }
    };
    let id = asked.id.to_string();
    Model {
        title: TITLE.into(),
        sections: vec![Section {
            rows: vec![Row {
                id: id.clone(),
                name: words.name,
                sub: Some(words.sub),
                verbs: verbs.iter().map(|verb| verb.id.clone()).collect(),
                ..Row::default()
            }],
            ..Section::default()
        }],
        verbs,
        prompt: (!asked.checking).then_some(Prompt { row: id, ..prompt }),
        status: asked
            .checking
            .then(|| Status::new("checking…", Some(Tone::Progress))),
        ..Model::default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Showing {
    Question(Option<Question>),
    Server(Shown),
}

/// What the drawer shows: a question, or else the server.
pub struct Front {
    showing: Showing,
    /// springchick closes a drawer that has nothing to show, and until it
    /// has, the server's row would keep it open.
    closing: bool,
}

impl Default for Front {
    fn default() -> Self {
        Self {
            showing: Showing::Question(None),
            closing: false,
        }
    }
}

impl Front {
    /// The model, where it is another than before.
    pub fn next(
        &mut self,
        question: Option<Question>,
        server: Option<Shown>,
        is_up: bool,
    ) -> Option<Model<()>> {
        let ended = question.is_none() && matches!(self.showing, Showing::Question(Some(_)));
        self.closing = is_up && (self.closing || ended);
        let showing = match (question, server) {
            (None, Some(shown)) if !self.closing => Showing::Server(shown),
            (question, _) => Showing::Question(question),
        };
        if self.showing == showing {
            return None;
        }
        let model = match &showing {
            Showing::Question(question) => model(question.as_ref()),
            Showing::Server(shown) => self::server(shown),
        };
        self.showing = showing;
        Some(model)
    }
}

#[derive(Default)]
struct Seen {
    now: AtomicBool,
    times: AtomicU32,
}

struct Drawer {
    back: Sender<Input>,
    seen: Arc<Seen>,
}

impl Drawer {
    fn send(&self, row: &str, event: impl FnOnce(u32) -> Event) {
        if let Ok(id) = row.parse() {
            let _ = self.back.send(Input::Flow(event(id)));
        }
    }
}

impl Tool for Drawer {
    fn act(&self, row: Option<&str>, verb: &str) {
        let side = match (row, verb) {
            (Some(row), PASSWORD) => return self.send(row, Event::PickedPassword),
            (_, MINE) => Side::Here,
            (_, THEIRS) => Side::There,
            _ => return,
        };
        let _ = self.back.send(Input::Sync(sync::Event::Keep(side)));
    }

    fn visible(&self, open: bool) {
        self.seen.now.store(open, Ordering::SeqCst);
        self.seen.times.fetch_add(u32::from(open), Ordering::SeqCst);
        let _ = self.back.send(Input::Drawer(open));
    }

    fn answer(&self, row: &str, text: SecretString) {
        if row == SERVER {
            let password = Secret::new(text.expose_secret());
            let _ = self.back.send(Input::Sync(sync::Event::Typed(password)));
            return;
        }
        self.send(row, |id| {
            Event::Typed(id, Secret::new(text.expose_secret()))
        });
    }

    fn cancel(&self, row: &str) {
        self.send(row, Event::Dismissed);
    }
}

/// The tool's side of the drawer.
pub struct Panel {
    pub publisher: Publisher,
    back: Sender<Input>,
    seen: Arc<Seen>,
}

pub fn serve(agent: PathBuf, back: Sender<Input>) -> std::io::Result<Panel> {
    let server = Server::listen(ID, SOCKET)?.only(move |stream| {
        let admitted = door::admit_shell(stream, &agent);
        if let Err(why) = &admitted {
            eprintln!("webxy-vaultd: the drawer turned away: {why}");
        }
        admitted.is_ok()
    });
    let publisher = server.publisher();
    publisher.publish(Some(&model(None)));
    let seen = Arc::new(Seen::default());
    let drawer = Drawer {
        back: back.clone(),
        seen: seen.clone(),
    };
    std::thread::spawn(move || server.serve(drawer));
    Ok(Panel {
        publisher,
        back,
        seen,
    })
}

impl Panel {
    pub fn is_up(&self) -> bool {
        self.seen.now.load(Ordering::SeqCst)
    }

    pub fn open(&self, id: u32) {
        let back = self.back.clone();
        // The verb would close a drawer that is open.
        if self.is_up() {
            let _ = back.send(Input::Flow(Event::Drawer(id)));
            return;
        }
        let seen = self.seen.clone();
        let before = seen.times.load(Ordering::SeqCst);
        std::thread::spawn(move || {
            let said = sc_ipc::send(&format!("run drawer:{ID}"));
            if said.as_deref().is_ok_and(sc_ipc::is_ok) {
                std::thread::sleep(SHOWS_WITHIN);
                if seen.times.load(Ordering::SeqCst) != before {
                    return;
                }
            }
            eprintln!("webxy-vaultd: springchick did not open the drawer: {said:?}");
            let _ = back.send(Input::Flow(Event::NoDrawer(id)));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use webxy_vault::pwdxy::Field;

    fn asked() -> Question {
        Question {
            id: 7,
            asks: Asks::Password(Who::Webxy(about())),
            trouble: None,
            why: None,
            checking: false,
        }
    }

    fn about() -> About {
        About {
            purpose: Purpose::Passkey(Kind::Get),
            site: "a.test".into(),
            account: Some("fox".into()),
        }
    }

    fn by_terminal(want: Want) -> Question {
        Question {
            asks: Asks::Finger {
                who: who(want),
                finger: Finger::Reading,
                misses: 0,
                pin: false,
            },
            ..asked()
        }
    }

    fn who(want: Want) -> Who {
        Who::Terminal {
            entry: "Havn Forge".into(),
            want,
            by: "fish in foot".into(),
        }
    }

    fn to(deed: Deed) -> Want {
        let entry = "forge".into();
        Want::To { entry, deed }
    }

    #[test]
    fn for_a_terminal_the_drawer_names_the_login_the_deed_and_who_started_it() {
        let shown = model(Some(&by_terminal(to(Deed::Copy(Field::Password)))));
        let row = shown.rows().next().unwrap();
        assert_eq!(row.name, "Havn Forge");
        assert_eq!(row.sub.as_deref(), Some("copy · started by fish in foot"));
        let prompt = shown.prompt.unwrap();
        assert_eq!(prompt.kind, PromptKind::Finger);
        assert_eq!(prompt.label, "a terminal asks for this password");
        assert_eq!(shown.verbs[0].label, "use the password");

        let missed = Question {
            asks: Asks::Finger {
                who: who(to(Deed::Delete)),
                finger: Finger::Missed,
                misses: 1,
                pin: true,
            },
            ..asked()
        };
        let shown = model(Some(&missed));
        assert_eq!(shown.verbs[0].label, "use the PIN");
        let prompt = shown.prompt.unwrap();
        assert_eq!(prompt.error.as_deref(), Some("Not this finger · 1 try"));

        let typing = Question {
            asks: Asks::Password(who(to(Deed::Show(Field::Code)))),
            ..asked()
        };
        let shown = model(Some(&typing));
        let prompt = shown.prompt.unwrap();
        assert!(prompt.secret && shown.verbs.is_empty());
        assert_eq!(prompt.label, "Vault password, for a terminal");
        assert_eq!(prompt.enter.as_deref(), Some("show"));
    }

    #[test]
    fn wrong_tries_are_counted_up_as_the_lock_screen_does() {
        let said = [
            (Trouble::Password(1), "Wrong password · 1 try"),
            (Trouble::Pin(2), "Wrong PIN · 2 tries"),
            (
                Trouble::PinOff,
                "Wrong PIN · the PIN is off until you type the vault password",
            ),
        ];
        for (what, says) in said {
            assert_eq!(trouble(what), says);
        }
    }

    #[test]
    fn the_windows_password_is_asked_for_with_the_reason() {
        let label = |trouble| {
            let asked = Question {
                asks: Asks::Password(Who::Window),
                why: Some(PIN_OFF),
                trouble,
                ..asked()
            };
            model(Some(&asked)).prompt.unwrap().label
        };
        assert_eq!(label(None), PIN_OFF);
        assert_eq!(label(Some(Trouble::PinOff)), "Vault password");
    }

    #[test]
    fn a_change_says_where_the_login_will_be_used_and_never_its_password() {
        let fields = Fields {
            password: Some(Secret::new("swordfish")),
            site: Some("https://evil.test/bank.example".into()),
            ..Fields::default()
        };
        let change = to(Deed::Change(fields.clone()));
        let label = |asks| {
            let shown = model(Some(&Question { asks, ..asked() }));
            shown.prompt.unwrap().label
        };
        assert_eq!(
            model(Some(&by_terminal(change.clone())))
                .prompt
                .unwrap()
                .label,
            "a terminal asks to change its password, its site to evil.test"
        );
        assert_eq!(
            label(Asks::Pin(who(change))),
            "PIN, for a terminal to change its password, its site to evil.test"
        );
        let shown = model(Some(&by_terminal(Want::Add(fields)))).prompt.unwrap();
        assert_eq!(
            shown.label,
            "a terminal asks to add this login for evil.test"
        );
    }

    #[test]
    fn the_drawer_says_who_asks_and_for_what() {
        for (asks, kind, label) in [
            (
                Asks::Password(Who::Webxy(about())),
                PromptKind::Text,
                "Vault password",
            ),
            (Asks::Pin(Who::Webxy(about())), PromptKind::Number, "PIN"),
        ] {
            let shown = model(Some(&Question { asks, ..asked() }));
            let row = shown.rows().next().unwrap();
            assert_eq!(row.name, "a.test");
            assert_eq!(row.sub.as_deref(), Some("webxy: sign in as fox"));
            let prompt = shown.prompt.unwrap();
            assert_eq!((prompt.kind, prompt.label.as_str()), (kind, label));
            assert!(prompt.secret && prompt.row == "7" && prompt.error.is_none());
        }
    }

    fn shown(view: View, waiting: u32) -> Model<()> {
        server(&Shown {
            server: "fox".into(),
            view,
            waiting,
        })
    }

    #[test]
    fn a_drawer_closes_on_its_answer_before_it_shows_the_server_again() {
        let server = || {
            Some(Shown {
                server: "fox".into(),
                view: View::Fine,
                waiting: 0,
            })
        };
        let mut front = Front::default();
        let is_server =
            |model: Option<Model<()>>| model.unwrap().rows().next().unwrap().id == SERVER;
        assert!(is_server(front.next(None, server(), false)));
        assert!(front.next(None, server(), true).is_none(), "opened by hand");
        assert!(!is_server(front.next(Some(asked()), server(), true)));
        let answered = front.next(None, server(), true).unwrap();
        assert!(answered.absent.is_some(), "springchick closes it on this");
        assert!(front.next(None, server(), true).is_none(), "not closed yet");
        assert!(is_server(front.next(None, server(), false)));

        front.next(Some(asked()), server(), false);
        assert!(is_server(front.next(None, server(), false)), "never opened");
    }

    #[test]
    fn the_drawer_says_how_many_changes_wait_and_since_when_the_server_is_away() {
        let away = || View::Away {
            minutes: 25,
            why: "no route".into(),
        };
        for (view, waiting, says) in [
            (View::Fine, 0, "up to date"),
            (View::Fine, 1, "1 change waits"),
            (away(), 0, "no answer for 25 minutes: no route"),
            (
                away(),
                3,
                "3 changes wait: no answer for 25 minutes: no route",
            ),
            (View::Locked, 0, "not asked until the vault is open"),
        ] {
            let model = shown(view, waiting);
            let row = model.rows().next().unwrap();
            assert_eq!((row.name.as_str(), row.sub.as_deref()), ("fox", Some(says)));
            assert!(model.prompt.is_none() && model.verbs.is_empty() && model.absent.is_none());
        }
    }

    #[test]
    fn the_servers_password_is_asked_for_in_dots_and_never_while_one_is_tried() {
        let asks = |checking, wrongs, barred| {
            let view = View::OtherKey {
                checking,
                wrongs,
                barred,
            };
            let model = shown(view, 0);
            let status = model.status.unwrap().text;
            assert_eq!(status, "Both then have the password that was set last.");
            model.prompt
        };
        let first = asks(false, 0, false).unwrap();
        assert!(first.secret && first.error.is_none() && first.label.contains("fox"));
        assert!(asks(true, 0, false).is_none());
        assert_eq!(
            asks(false, 1, false).unwrap().error.as_deref(),
            Some("That password is wrong.")
        );
        assert_eq!(
            asks(false, 5, true).unwrap().error.as_deref(),
            Some("Five wrong passwords. Wait a minute.")
        );
    }

    #[test]
    fn of_two_vaults_the_drawer_says_which_is_kept_by_what_is_pressed() {
        let model = shown(View::Unrelated, 0);
        let verbs: Vec<_> = model.verbs.iter().map(|v| (&*v.id, &*v.label)).collect();
        assert_eq!(verbs, [(MINE, "keep this one"), (THEIRS, "keep fox's")]);
        assert_eq!(model.rows().next().unwrap().verbs, [MINE, THEIRS]);
        let status = model.status.unwrap().text;
        assert_eq!(status, "The one you do not keep stays as a file.");
        let (tx, rx) = std::sync::mpsc::channel();
        for (verb, side) in [(MINE, Side::Here), (THEIRS, Side::There)] {
            let drawer = Drawer {
                back: tx.clone(),
                seen: Arc::default(),
            };
            drawer.act(Some(SERVER), verb);
            let Ok(Input::Sync(sync::Event::Keep(kept))) = rx.try_recv() else {
                panic!("{verb} did nothing");
            };
            assert_eq!(kept, side);
        }
    }

    #[test]
    fn the_drawer_stays_while_a_password_is_checked_and_goes_when_none_is_wanted() {
        let checking = model(Some(&Question {
            checking: true,
            ..asked()
        }));
        assert!(checking.absent.is_none() && checking.prompt.is_none());
        assert!(model(None).absent.is_some() && model(None).unlisted);
    }
}
