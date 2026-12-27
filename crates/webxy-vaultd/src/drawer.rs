use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

use sc_controls_model::{
    ExposeSecret, Model, Prompt, PromptKind, Row, Scope, SecretString, Section, Status, Tone, Verb,
};
use sc_controls_server::{Publisher, Server, Tool};
use webxy_vault::flow::{About, Event, Purpose, Question};
use webxy_vault::names::{plain, short_host, site_host};
use webxy_vault::pwdxy::{Deed, Fields, Want};
use webxy_vault::secret::Secret;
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
    label: String,
    password: &'static str,
    enter: &'static str,
}

fn webxy(purpose: Purpose, site: &str, account: Option<&str>) -> Words {
    let name = account.map(plain);
    let (doing, enter) = match (purpose, &name) {
        (Purpose::Passkey(Kind::Get), Some(name)) => (format!("sign in as {name}"), "sign in"),
        (Purpose::Passkey(Kind::Get), None) => ("sign in".into(), "sign in"),
        (Purpose::Passkey(Kind::Create), None) => ("make a passkey".into(), "make passkey"),
        (Purpose::Passkey(Kind::Create), Some(_)) => ("replace your passkey".into(), "replace"),
        (Purpose::Fill, _) => ("fill in your login".into(), "fill in"),
        (Purpose::Save, Some(name)) => (format!("save the password for {name}"), "save"),
        (Purpose::Save, None) => ("save the password".into(), "save"),
    };
    Words {
        name: short_host(site, ROOM),
        sub: format!("webxy: {doing}"),
        label: String::new(),
        password: "Vault password",
        enter,
    }
}

/// What is to change, with where the login will then be used.
fn changes(fields: &Fields) -> String {
    let to = |what: &str, text: &str| format!("its {what} to {}", plain(text));
    let site = |site: &String| to("site", &short_host(site_host(site), ROOM));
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
    let (deed, asks): (&'static str, String) = match want {
        Want::To { deed, .. } => match deed {
            Deed::Show(field) | Deed::Copy(field) => {
                let deed = match deed {
                    Deed::Copy(_) => "copy",
                    _ => "show",
                };
                (deed, format!("a terminal asks for this {}", field))
            }
            Deed::Change(fields) => {
                let changes = changes(fields);
                ("change", format!("a terminal asks to change {changes}"))
            }
            Deed::Delete => ("delete", "a terminal asks to delete this login".into()),
        },
        Want::Add(_) => ("add", "a terminal asks to add this login".into()),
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
        label: asks,
        password: "vault password, for a terminal",
        enter: deed,
    }
}

fn wrong_finger(finger: Finger, misses: u32) -> Option<String> {
    let tries = if misses == 1 { "try" } else { "tries" };
    match finger {
        Finger::Missed => Some(format!("Not this finger · {misses} {tries}")),
        Finger::Unclear => Some("Not read well".into()),
        Finger::Reading | Finger::Off => None,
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
    let row = asked.id.to_string();
    let words = match &asked.about {
        About::Webxy {
            purpose,
            site,
            account,
        } => webxy(*purpose, site, account.as_deref()),
        About::Window => Words {
            name: "Passwords".into(),
            sub: "open the vault".into(),
            label: String::new(),
            password: "Vault password",
            enter: "unlock",
        },
        About::Terminal { entry, want, by } => terminal(entry, want, by),
    };
    let prompt = match asked.finger {
        Some((finger, misses)) => Prompt {
            row: row.clone(),
            kind: PromptKind::Finger,
            label: words.label,
            code: Some("Touch the sensor".into()),
            error: wrong_finger(finger, misses),
            ..Prompt::default()
        },
        None => Prompt {
            row: row.clone(),
            label: words.password.into(),
            secret: true,
            enter: Some(words.enter.into()),
            error: asked.wrong.then(|| "That password is wrong.".into()),
            ..Prompt::default()
        },
    };
    let verbs = match asked.finger {
        Some(_) => vec![Verb::new(PASSWORD, "p", "use the password", Scope::Row)],
        None => Vec::new(),
    };
    Model {
        title: TITLE.into(),
        sections: vec![Section {
            rows: vec![Row {
                id: row,
                name: words.name,
                sub: Some(words.sub),
                verbs: verbs.iter().map(|verb| verb.id.clone()).collect(),
                ..Row::default()
            }],
            ..Section::default()
        }],
        verbs,
        prompt: (!asked.checking).then_some(prompt),
        status: asked
            .checking
            .then(|| Status::new("checking…", Some(Tone::Progress))),
        ..Model::default()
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
        if let (Some(row), PASSWORD) = (row, verb) {
            self.send(row, Event::PickedPassword);
        }
    }

    fn visible(&self, open: bool) {
        self.seen.now.store(open, Ordering::SeqCst);
        self.seen.times.fetch_add(u32::from(open), Ordering::SeqCst);
        let _ = self.back.send(Input::Drawer(open));
    }

    fn answer(&self, row: &str, text: SecretString) {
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
            about: About::Webxy {
                purpose: Purpose::Passkey(Kind::Get),
                site: "a.test".into(),
                account: Some("fox".into()),
            },
            wrong: false,
            checking: false,
            finger: None,
        }
    }

    fn by_terminal(want: Want) -> Question {
        Question {
            about: About::Terminal {
                entry: "Havn Forge".into(),
                want,
                by: "fish in foot".into(),
            },
            finger: Some((Finger::Reading, 0)),
            ..asked()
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
            finger: Some((Finger::Missed, 1)),
            ..by_terminal(to(Deed::Delete))
        };
        let prompt = model(Some(&missed)).prompt.unwrap();
        assert_eq!(prompt.error.as_deref(), Some("Not this finger · 1 try"));

        let typing = Question {
            finger: None,
            ..by_terminal(to(Deed::Show(Field::Code)))
        };
        let shown = model(Some(&typing));
        let prompt = shown.prompt.unwrap();
        assert!(prompt.secret && shown.verbs.is_empty());
        assert_eq!(prompt.label, "vault password, for a terminal");
        assert_eq!(prompt.enter.as_deref(), Some("show"));
    }

    #[test]
    fn a_change_says_where_the_login_will_be_used_and_never_its_password() {
        let fields = Fields {
            password: Some(Secret::new("swordfish")),
            site: Some("https://bank.example@evil.test/".into()),
            ..Fields::default()
        };
        let shown = model(Some(&by_terminal(to(Deed::Change(fields)))));
        let label = shown.prompt.unwrap().label;
        assert_eq!(
            label,
            "a terminal asks to change its password, its site to evil.test"
        );
    }

    #[test]
    fn the_drawer_says_who_asks_and_for_what() {
        let shown = model(Some(&asked()));
        let row = shown.rows().next().unwrap();
        assert_eq!(row.name, "a.test");
        assert_eq!(row.sub.as_deref(), Some("webxy: sign in as fox"));
        let prompt = shown.prompt.unwrap();
        assert!(prompt.secret && prompt.row == "7" && prompt.error.is_none());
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
