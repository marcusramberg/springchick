//! What pwdxy and the agent say to each other, a line of JSON each. The agent
//! speaks first. A connection carries one request at a time, and closing it
//! takes the request back.

use std::fmt;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::secret::Secret;
use crate::wire::Finger;

/// How long a copied password stays on the clipboard.
pub const CLEARS: Duration = Duration::from_secs(30);

/// How a request ends that its own program took back.
pub const TAKEN_BACK: &str = "It was cancelled.";

/// Which program the agent is talking to, as the agent itself found it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    Window,
    Terminal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Password,
    Code,
    Username,
}

impl Field {
    pub fn is_secret(self) -> bool {
        self != Field::Username
    }
}

impl fmt::Display for Field {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Field::Password => "password",
            Field::Code => "code",
            Field::Username => "username",
        })
    }
}

/// A login as a list has it, which is without its password.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub title: String,
    pub name: String,
    pub site: String,
    /// It makes one-time codes, and each lasts this many seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<u32>,
    /// Since when it has its passkey, in seconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passkey: Option<i64>,
    /// Since when it has its password.
    pub changed: i64,
    /// It has none, as one with only a passkey.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bare: bool,
}

impl Entry {
    /// `passkey · code`, as a list says it.
    pub fn kinds(&self) -> String {
        let kinds = [
            self.passkey.is_some().then_some("passkey"),
            self.code.is_some().then_some("code"),
        ];
        kinds.into_iter().flatten().collect::<Vec<_>>().join(" · ")
    }

    /// What is left of the code that is good at `now`, in seconds since 1970.
    pub fn code_left(&self, now: u64) -> Option<u32> {
        let step = self.code.filter(|step| *step > 0)?;
        Some(step - (now % u64::from(step)) as u32)
    }

    pub fn matches(&self, search: &str) -> bool {
        let search = search.trim().to_lowercase();
        [&self.title, &self.name, &self.site]
            .iter()
            .any(|text| text.to_lowercase().contains(&search))
    }
}

/// What a login is to have. What is left out stays as it was.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fields {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<Secret>,
    /// The vault makes the password up.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub generate: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Deed {
    Show(Field),
    /// The agent puts it on the clipboard, so whoever asked never has it.
    Copy(Field),
    Change(Fields),
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Want {
    /// To see the vault open. For the window alone.
    Open,
    List,
    Add(Fields),
    /// To one login, by its id or its whole title.
    To {
        entry: String,
        deed: Deed,
    },
    /// A password that is made up and saved nowhere. For the window alone.
    Generate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Said {
    Want(Want),
    /// The vault's password is to be asked for, in springchick's drawer.
    UsePassword,
    Cancel,
    Lock,
}

/// Keeps GL in the window from code in the user's own folders: Vulkan's layers
/// and drivers, and shaders that Mesa has compiled.
pub const NO_CODE: [(&str, &str); 3] = [
    ("VK_LOADER_LAYERS_DISABLE", "~all~"),
    (
        "VK_DRIVER_FILES",
        "/etc/vulkan/icd.d:/run/opengl-driver/share/vulkan/icd.d:/usr/local/share/vulkan/icd.d:/usr/share/vulkan/icd.d",
    ),
    ("MESA_SHADER_CACHE_DISABLE", "true"),
];

/// All that a window says that the agent did not start: that it wants one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Opens {
    /// Names the window it was asked for in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub touch: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Told {
    /// Said when the agent has seen who called, and only then: from here on a
    /// program may shut its memory, which also hides which program it is.
    Welcome {
        vault: String,
    },
    /// To the window, which asks for the finger itself.
    Locked {
        /// No finger opens it: its password was not typed since the restart.
        shut: bool,
        finger: Finger,
        misses: u32,
        typing: bool,
        /// Its PIN does in the password's place.
        pin: bool,
        /// Why it takes the password, where there is a reason to give.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        why: Option<String>,
    },
    /// To a terminal, for which the drawer asks.
    Asking {
        password: bool,
    },
    Opened,
    Entries(Vec<Entry>),
    Given {
        text: Secret,
        /// How many seconds a code is good for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        left: Option<u32>,
    },
    Copied {
        /// The seconds until the clipboard is cleared.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        clears: Option<u64>,
    },
    Done,
    Generated(Secret),
    Failed {
        said: String,
    },
    /// The vault locked: what was shown of it is to go.
    Shut,
    /// To the window: the vault was saved, here or on another device.
    Changed,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::line;

    #[test]
    fn a_list_has_no_place_for_a_password() {
        let entry = r#"{"id":"1","title":"a","name":"b","site":"c","code":30,"changed":7,"password":"swordfish"}"#;
        let entry: Entry = serde_json::from_str(entry).unwrap();
        assert!(!line(&Told::Entries(vec![entry])).contains("swordfish"));
    }

    #[test]
    fn a_window_the_agent_did_not_start_can_only_ask_for_one() {
        let show = line(&Said::Want(Want::List));
        assert!(serde_json::from_str::<Opens>(&show).is_err());
        assert_eq!(
            serde_json::from_str::<Opens>("{}").ok(),
            Some(Opens::default())
        );
    }

    #[test]
    fn a_new_password_does_not_show_when_a_request_is_logged() {
        let fields = Fields {
            password: Some(Secret::new("swordfish")),
            ..Fields::default()
        };
        assert!(!format!("{:?}", Said::Want(Want::Add(fields))).contains("swordfish"));
    }

    #[test]
    fn a_search_looks_in_the_title_the_name_and_the_site() {
        let entry = Entry {
            title: "Havn Forge".into(),
            name: "ada".into(),
            site: "https://git.havn.example".into(),
            passkey: Some(1),
            code: Some(30),
            ..Entry::default()
        };
        for found in ["", "havn", "FORGE ", "Ada", "git."] {
            assert!(entry.matches(found), "{found}");
        }
        assert!(!entry.matches("router"));
        assert_eq!(entry.kinds(), "passkey · code");
        assert_eq!(
            (entry.code_left(60), entry.code_left(89)),
            (Some(30), Some(1))
        );
    }
}
