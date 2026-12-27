use std::path::PathBuf;
use std::sync::mpsc::Sender;

use sc_controls_model::{ExposeSecret, Model, Prompt, Row, SecretString, Section, Status, Tone};
use sc_controls_server::{Publisher, Server, Tool};
use webxy_vault::flow::{Event, Purpose, Question};
use webxy_vault::names::{plain, short_host};
use webxy_vault::secret::Secret;
use webxy_vault::wire::Kind;

use crate::{door, Input};

const ID: &str = "org.springchick.vault";
const SOCKET: &str = "vault.sock";
const TITLE: &str = "Vault";
/// What a drawer has room for beside its margins.
const ROOM: usize = 32;

/// springchick closes a drawer whose tool has nothing to show.
pub fn model(question: Option<&Question>) -> Model<()> {
    let Some(asked) = question else {
        return Model {
            unlisted: true,
            ..Model::absent(TITLE, "nothing is asking for the vault's password")
        };
    };
    let row = asked.id.to_string();
    let name = asked.account.as_deref().map(plain);
    let (doing, enter) = match (asked.purpose, &name) {
        (Purpose::Passkey(Kind::Get), Some(name)) => (format!("sign in as {name}"), "sign in"),
        (Purpose::Passkey(Kind::Get), None) => ("sign in".into(), "sign in"),
        (Purpose::Passkey(Kind::Create), None) => ("make a passkey".into(), "make passkey"),
        (Purpose::Passkey(Kind::Create), Some(_)) => ("replace your passkey".into(), "replace"),
        (Purpose::Fill, _) => ("fill in your login".into(), "fill in"),
        (Purpose::Save, Some(name)) => (format!("save the password for {name}"), "save"),
        (Purpose::Save, None) => ("save the password".into(), "save"),
    };
    let who = format!("webxy: {doing}");
    Model {
        title: TITLE.into(),
        sections: vec![Section {
            rows: vec![Row {
                id: row.clone(),
                name: short_host(&asked.site, ROOM),
                sub: Some(who),
                ..Row::default()
            }],
            ..Section::default()
        }],
        prompt: (!asked.checking).then(|| Prompt {
            row,
            label: "Vault password".into(),
            secret: true,
            enter: Some(enter.into()),
            error: asked.wrong.then(|| "That password is wrong.".into()),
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
            purpose: Purpose::Passkey(Kind::Get),
            site: "a.test".into(),
            account: Some("fox".into()),
            wrong: false,
            checking: false,
        }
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
