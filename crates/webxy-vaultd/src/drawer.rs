use std::path::PathBuf;
use std::sync::mpsc::Sender;

use sc_controls_model::{
    ExposeSecret, Model, Prompt, PromptKind, Row, SecretString, Section, Status, Tone,
};
use sc_controls_server::{Publisher, Server, Tool};
use webxy_vault::flow::{About, Asks, Event, Purpose, Question, Trouble};
use webxy_vault::names::{plain, short_host};
use webxy_vault::secret::Secret;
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
    fn act(&self, _: Option<&str>, _: &str) {}

    fn answer(&self, row: &str, text: SecretString) {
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
