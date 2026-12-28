use std::path::PathBuf;
use std::sync::mpsc::Sender;

use sc_controls_model::{
    ExposeSecret, Model, Prompt, PromptKind, Row, Scope, SecretString, Section, Status, Tone, Verb,
};
use sc_controls_server::{Publisher, Server, Tool};
use webxy_vault::flow::{About, Asks, Event, Purpose, Question, Trouble};
use webxy_vault::names::{plain, short_host};
use webxy_vault::secret::Secret;
use webxy_vault::sync::{self, Side, View};
use webxy_vault::wire::Kind;

use crate::{door, Input};

const ID: &str = "org.springchick.vault";
const SOCKET: &str = "vault.sock";
const TITLE: &str = "Vault";
/// What a drawer has room for beside its margins.
const ROOM: usize = 32;

fn trouble(what: Trouble) -> String {
    match what {
        Trouble::Password => "That password is wrong.".into(),
        Trouble::Pin { left: 1 } => "That PIN is wrong. 1 try left.".into(),
        Trouble::Pin { left } => format!("That PIN is wrong. {left} tries left."),
        Trouble::PinOff => {
            "That PIN is wrong, and off after five tries. The vault password turns it on again."
                .into()
        }
        Trouble::NotAPin => "A PIN has six digits or more.".into(),
        Trouble::NotTheSame => "The two were not the same. Choose it again.".into(),
        Trouble::NotSaved => "The vault did not save it. Try again.".into(),
    }
}

fn asks_about(about: &About) -> (Row, &'static str) {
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
    let row = Row {
        name: short_host(&about.site, ROOM),
        sub: Some(format!("webxy: {doing}")),
        ..Row::default()
    };
    (row, enter)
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

fn changes(waiting: u32) -> Option<String> {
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
    let says = match changes(*waiting) {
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
    let status = (*view == View::Unrelated)
        .then(|| Status::new("The one you do not keep stays as a file.", None));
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
    let (row, label, enter, cancel) = match &asked.asks {
        Asks::Password(about) => {
            let (row, enter) = asks_about(about);
            (row, "Vault password", enter, None)
        }
        Asks::Pin(about) => {
            let (row, enter) = asks_about(about);
            (row, "PIN", enter, None)
        }
        Asks::NewPin { again } => {
            let row = Row {
                name: "Set a PIN for this device".into(),
                sub: Some("in place of the vault password".into()),
                ..Row::default()
            };
            let (label, enter) = match again {
                false => ("six digits or more", "next"),
                true => ("the same once more", "set PIN"),
            };
            (row, label, enter, Some("not now".into()))
        }
    };
    let id = asked.id.to_string();
    Model {
        title: TITLE.into(),
        sections: vec![Section {
            rows: vec![Row {
                id: id.clone(),
                ..row
            }],
            ..Section::default()
        }],
        prompt: (!asked.checking).then(|| Prompt {
            row: id,
            kind: match asked.asks {
                Asks::Password(_) => PromptKind::Text,
                Asks::Pin(_) | Asks::NewPin { .. } => PromptKind::Number,
            },
            label: label.into(),
            secret: true,
            enter: Some(enter.into()),
            cancel,
            error: asked.trouble.map(trouble),
            ..Prompt::default()
        }),
        status: asked
            .checking
            .then(|| Status::new("checking…", Some(Tone::Progress))),
        ..Model::default()
    }
}

struct Drawer(Sender<Input>);

impl Drawer {
    fn send(&self, row: &str, event: impl FnOnce(u32) -> Event) {
        if let Ok(id) = row.parse() {
            let _ = self.0.send(Input::Flow(event(id)));
        }
    }
}

impl Tool for Drawer {
    fn act(&self, _: Option<&str>, verb: &str) {
        let side = match verb {
            MINE => Side::Here,
            THEIRS => Side::There,
            _ => return,
        };
        let _ = self.0.send(Input::Sync(sync::Event::Keep(side)));
    }

    fn answer(&self, row: &str, text: SecretString) {
        if row == SERVER {
            let password = Secret::new(text.expose_secret());
            let _ = self.0.send(Input::Sync(sync::Event::Typed(password)));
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

pub fn serve(agent: PathBuf, back: Sender<Input>) -> std::io::Result<Publisher> {
    let server = Server::listen(ID, SOCKET)?.only(move |stream| {
        let admitted = door::admit(stream, &agent, &door::SHELL);
        if let Err(why) = &admitted {
            eprintln!("webxy-vaultd: the drawer turned away: {why}");
        }
        admitted.is_ok()
    });
    let publisher = server.publisher();
    publisher.publish(Some(&model(None)));
    std::thread::spawn(move || server.serve(Drawer(back)));
    Ok(publisher)
}

pub fn open(id: u32, back: Sender<Input>) {
    std::thread::spawn(move || {
        let said = sc_ipc::send(&format!("run drawer:{ID}"));
        if !said.as_deref().is_ok_and(sc_ipc::is_ok) {
            eprintln!("webxy-vaultd: springchick did not open the drawer: {said:?}");
            let _ = back.send(Input::Flow(Event::NoDrawer(id)));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked() -> Question {
        Question {
            id: 7,
            asks: Asks::Password(about()),
            trouble: None,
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

    #[test]
    fn the_drawer_says_who_asks_and_for_what() {
        for (asks, kind, label) in [
            (Asks::Password(about()), PromptKind::Text, "Vault password"),
            (Asks::Pin(about()), PromptKind::Number, "PIN"),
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
            shown(view, 0).prompt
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
            Drawer(tx.clone()).act(Some(SERVER), verb);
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
