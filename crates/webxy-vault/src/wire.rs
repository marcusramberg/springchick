//! What webxy and the agent say to each other, a line of JSON each. One
//! connection carries one request, and closing it takes the request back.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::secret::Secret;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Create,
    Get,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    Passkey(Kind),
    Fill,
    Save,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ask {
    pub kind: Kind,
    pub origin: String,
    pub public_key: Value,
}

/// What was typed into a site's form.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Login {
    pub origin: String,
    pub name: String,
    pub password: Secret,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Said {
    Ask(Ask),
    /// The key button was pressed.
    Fill {
        origin: String,
    },
    /// To be offered, not yet to be saved.
    Save(Login),
    Choose {
        credential: String,
    },
    /// The vault's password or its PIN is to be asked for, in springchick's
    /// drawer.
    UsePassword,
    Approve,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub name: String,
    /// What the vault calls the entry.
    pub title: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Finger {
    Off,
    Reading,
    Missed,
    Unclear,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Told {
    Unlock {
        origin: String,
        typing: bool,
    },
    Approve {
        what: Purpose,
        site: String,
        accounts: Vec<Account>,
        chosen: String,
        name: String,
        /// The login a new passkey goes into.
        joins: Option<String>,
        verified: bool,
        finger: Finger,
        /// Strange fingers since this was asked.
        misses: u32,
        /// The vault's PIN does in the password's place.
        pin: bool,
        typing: bool,
    },
    /// To choose the login from that is filled in.
    Accounts {
        site: String,
        accounts: Vec<Account>,
    },
    Offer {
        site: String,
        name: String,
        /// The vault has another password for this name.
        known: bool,
        /// It goes into the entry of a passkey.
        joins: bool,
        locked: bool,
        typing: bool,
    },
    Login {
        name: String,
        password: Secret,
    },
    /// Or there was nothing to save.
    Saved,
    Working,
    Done {
        response: Value,
    },
    Failed {
        name: String,
        said: String,
        show: bool,
    },
}

pub fn line<T: Serialize>(said: &T) -> String {
    let mut line = serde_json::to_string(said).unwrap_or_default();
    line.push('\n');
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_one_line_and_reads_back() {
        let said = Said::Ask(Ask {
            kind: Kind::Get,
            origin: "https://a.test".into(),
            public_key: serde_json::json!({"challenge": "a\nb"}),
        });
        let line = line(&said);
        assert_eq!(line.matches('\n').count(), 1);
        assert_eq!(serde_json::from_str::<Said>(&line).unwrap(), said);
    }
}
