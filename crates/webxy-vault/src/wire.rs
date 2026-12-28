//! What webxy and the agent say to each other, a line of JSON each. One
//! connection carries one request, and closing it takes the request back.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::secret::Secret;

/// The most bytes that one line may have.
pub const LONGEST: usize = 256 * 1024;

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
    /// As an entry of its own, and not into the one that was named.
    Apart,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub name: String,
    /// What the vault calls the entry.
    pub title: String,
    /// The host its password is for, where that is not the page's own.
    #[serde(default)]
    pub host: String,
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
        /// The entry that a new one goes into: a login's for a passkey, a
        /// passkey's for a login.
        joins: Option<Account>,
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
        /// The login whose password it takes the place of.
        known: Option<Account>,
        /// The passkey whose entry it goes into.
        joins: Option<Account>,
        locked: bool,
        typing: bool,
    },
    /// What the page asked for cannot be, which it is told when the person has
    /// seen why.
    Cannot {
        what: Kind,
        site: String,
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

/// None for what the agent would not read to its end: how long a request is, a
/// page decides.
pub fn asks(said: &Said) -> Option<String> {
    Some(line(said)).filter(|line| line.len() <= LONGEST)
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

    #[test]
    fn a_request_longer_than_the_agent_reads_is_not_sent() {
        let fill = |long: usize| {
            asks(&Said::Fill {
                origin: "a".repeat(long),
            })
        };
        let room = LONGEST - fill(0).unwrap().len();
        assert_eq!(fill(room).unwrap().len(), LONGEST);
        assert_eq!(fill(room + 1), None);
    }
}
