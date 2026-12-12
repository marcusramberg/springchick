//! The shape every drawer has. Tools fill it in, shells draw it: a tool sends
//! the whole [`Model`] every time something changes, and a shell sends back a
//! [`Message`] and never changes the model itself.
//!
//!
//! A tool is a small service of its own, one per user, and everything that
//! shows or drives it is a client on its socket: [`protocol`] is what they
//! say to each other, and a [`manifest`] is how a tool is found.

#![forbid(unsafe_code)]

pub mod manifest;
pub mod protocol;

use serde::{Deserialize, Serialize};

pub use manifest::Manifest;
pub use secrecy::{ExposeSecret, SecretString};

/// A drawer, and its rail icon's state as `I`. No hardware is no model: the
/// rail hides the icon and an open drawer closes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Model<I> {
    pub title: String,
    pub icon: I,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch: Option<Switch>,
    pub sections: Vec<Section>,
    pub verbs: Vec<Verb>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<Prompt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<Confirm>,
}

impl<I> Model<I> {
    pub fn rows(&self) -> impl Iterator<Item = &Row> {
        self.sections.iter().flat_map(|s| &s.rows)
    }

    pub fn row(&self, id: &str) -> Option<&Row> {
        self.rows().find(|r| r.id == id)
    }

    pub fn verb(&self, id: &str) -> Option<&Verb> {
        self.verbs.iter().find(|v| v.id == id)
    }

    /// The same drawer with its icon put another way, such as the JSON a
    /// shell that doesn't know the tool sees it as.
    pub fn map_icon<J>(self, icon: impl FnOnce(I) -> J) -> Model<J> {
        Model {
            title: self.title,
            icon: icon(self.icon),
            switch: self.switch,
            sections: self.sections,
            verbs: self.verbs,
            status: self.status,
            prompt: self.prompt,
            confirm: self.confirm,
        }
    }
}

/// The device and whether it is on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Switch {
    pub label: String,
    pub on: bool,
    /// Why the user can't flip it, such as `hardware switch`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Section {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<String>,
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    /// What a shell keeps its selection by.
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mark: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trailing: Option<String>,
    /// The `sub` line's; only [`Tone::Attention`] is drawn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
    /// The ids of the row-scoped verbs this row answers.
    pub verbs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verb {
    pub id: String,
    /// As the footer shows it: `j/k`, `↵`, `s`, `esc`.
    pub key: String,
    pub label: String,
    pub scope: Scope,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Drawer,
    Row,
}

/// One line about what just happened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
}

/// How serious, in the icons' colours: blue, amber, red.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    Progress,
    Attention,
    Failed,
}

/// A question under row `row`, answered with [`Message::Answer`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prompt {
    pub row: String,
    pub label: String,
    pub secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `verb` on `row` waits for its key a second time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Confirm {
    pub row: String,
    pub verb: String,
}

/// What a shell sends back.
#[derive(Clone, Debug)]
pub enum Message {
    /// A key or click. `row` is `None` for a verb whose scope is the drawer.
    Act { row: Option<String>, verb: String },
    /// The open prompt, submitted. The shell keeps no copy of `text`.
    Answer { row: String, text: SecretString },
    /// The open prompt or confirmation, dismissed.
    Cancel { row: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_spec_s_json() {
        let json = r#"{
            "title": "Wi-Fi",
            "icon": {"state": "connected", "strength": 92, "online": true},
            "switch": {"label": "wlan0", "on": true},
            "sections": [
                {"title": "known", "rows": [
                    {"id": "fjordnett-5G", "name": "fjordnett-5G", "sub": "connected · wpa3",
                     "mark": true, "trailing": "92%", "verbs": ["disconnect", "forget"]}
                ]},
                {"title": "nearby", "count": "1", "rows": [
                    {"id": "eduroam", "name": "eduroam", "verbs": []}
                ]}
            ],
            "verbs": [{"id": "scan", "key": "s", "label": "scan", "scope": "drawer"}],
            "status": {"text": "scanning", "tone": "progress"},
            "prompt": {"row": "eduroam", "label": "Password", "secret": true}
        }"#;
        let model: Model<serde_json::Value> = serde_json::from_str(json).unwrap();
        assert_eq!(model.rows().count(), 2);
        assert!(model.row("fjordnett-5G").unwrap().mark);
        assert!(!model.row("eduroam").unwrap().mark);
        assert_eq!(model.verb("scan").unwrap().scope, Scope::Drawer);
        assert_eq!(model.status.as_ref().unwrap().tone, Some(Tone::Progress));
        assert_eq!(model.confirm, None);
    }

    #[test]
    fn an_icon_can_be_put_another_way() {
        let model: Model<u8> = Model {
            title: "Wi-Fi".into(),
            icon: 3,
            switch: None,
            sections: vec![],
            verbs: vec![],
            status: None,
            prompt: None,
            confirm: None,
        };
        let json = model.clone().map_icon(serde_json::Value::from);
        assert_eq!(json.icon, serde_json::json!(3));
        assert_eq!(json.title, model.title);
    }

    #[test]
    fn leaves_out_what_is_not_set() {
        let model = Model {
            title: "Wi-Fi".into(),
            icon: (),
            switch: None,
            sections: vec![Section {
                title: None,
                count: None,
                rows: vec![Row {
                    id: "a".into(),
                    name: "a".into(),
                    ..Row::default()
                }],
            }],
            verbs: vec![],
            status: None,
            prompt: None,
            confirm: None,
        };
        assert_eq!(
            serde_json::to_string(&model).unwrap(),
            r#"{"title":"Wi-Fi","icon":null,"sections":[{"rows":[{"id":"a","name":"a","verbs":[]}]}],"verbs":[]}"#
        );
    }
}
