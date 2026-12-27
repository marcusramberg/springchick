//! The shape every drawer has. Tools fill it in, shells draw it: a tool sends
//! the whole [`Model`] every time something changes, and a shell sends back a
//! [`Message`] and never changes the model itself.
//!
//! A tool is a small service of its own, one per user, and everything that
//! shows or drives it is a client on its socket: [`protocol`] is what they
//! say to each other, and a [`manifest`] is how a tool is found.

#![forbid(unsafe_code)]

pub mod manifest;
pub mod protocol;
pub mod tool;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub use manifest::Manifest;
pub use protocol::Session;
pub use secrecy::{ExposeSecret, SecretString};

/// A drawer, and its rail icon's state as `I`. No hardware is no model: the
/// rail hides the icon and an open drawer closes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Model<I> {
    pub title: String,
    /// Why there is nothing to show: `tailscaled isn't running`. The rail
    /// hides the icon, a drawer doesn't open, and a launcher gives the
    /// reason beside the tool's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absent: Option<String>,
    /// Absent, and not worth a launcher's row either: nothing is installed
    /// for the tool to control.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unlisted: bool,
    #[serde(default)]
    pub icon: I,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch: Option<Switch>,
    #[serde(default)]
    pub sections: Vec<Section>,
    #[serde(default)]
    pub verbs: Vec<Verb>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<Prompt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<Confirm>,
}

impl<I: Default> Model<I> {
    /// A tool with nothing to show, and why.
    pub fn absent(title: &str, reason: &str) -> Self {
        Model {
            title: title.into(),
            absent: Some(reason.into()),
            ..Model::default()
        }
    }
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
            absent: self.absent,
            unlisted: self.unlisted,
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

/// A slider's verbs: a step down and up, the same by a little, and muting.
/// The shell gives them `h`, `l`, `H`, `L` and `m` on a slider.
pub const LESS: &str = "less";
pub const MORE: &str = "more";
pub const LESS_FINE: &str = "less-fine";
pub const MORE_FINE: &str = "more-fine";
pub const MUTE: &str = "mute";

impl Row {
    /// A level that is set from here, not only read.
    pub fn is_slider(&self) -> bool {
        self.level.is_some() && self.verbs.iter().any(|v| v == LESS || v == MORE)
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

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Section {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<String>,
    pub rows: Vec<Row>,
}

impl Section {
    /// `rows` under `title`, with no count.
    pub fn titled(title: &str, rows: Vec<Row>) -> Self {
        Section {
            title: Some(title.into()),
            count: None,
            rows,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Row {
    /// What a shell keeps its selection by.
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mark: bool,
    /// A dot in place of `mark`: where the row runs and how it is doing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker: Option<Marker>,
    /// A name the tool's manifest maps to an icon, drawn before `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trailing: Option<String>,
    /// When something last happened, in seconds since 1970. A shell says
    /// how long ago over `trailing`, and keeps saying it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    /// The `sub` line's: amber for attention, red for failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
    /// How full, from 0 to 1, drawn as a meter under the name, and full in
    /// amber above 1. With the verbs [`LESS`] or [`MORE`] the row is a slider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<f32>,
    /// The level is held and not heard: drawn faint, with `muted` at the
    /// row's end, so that unmuting goes back to it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub muted: bool,
    /// How something went over time, drawn as a chart in place of the row.
    /// A shell draws only the time there are points for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub series: Vec<Point>,
    /// One of a few settings, stepped through in place of `trailing`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<Choice>,
    /// A key that picks this row from anywhere in the drawer, and does
    /// what Enter does on it: `1`. Drawn at the row's end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// What a shell verb copies or opens on this row, by the verb's id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, String>,
    /// Text a shell draws as a QR code under the row, black on white.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qr: Option<String>,
    /// The ids of the row-scoped verbs this row answers. A row with none
    /// is there to be read: the selection passes it by.
    #[serde(default)]
    pub verbs: Vec<String>,
}

/// A row's dot: round for this machine and square for another, in the
/// colour of its tone, and only an outline while that machine can't be
/// reached, in the colour of how long it has been.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marker {
    #[serde(default)]
    pub shape: Shape,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hollow: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shape {
    #[default]
    Round,
    Square,
}

/// One reading in a row's `series`, as `[time, percent, charging]`: when,
/// in seconds since 1970, how much of 100, and whether it was on its way up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Point(pub u64, pub f32, pub bool);

/// A row's setting: its options and the one showing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub options: Vec<String>,
    pub index: usize,
    /// The option in effect, for a choice too disruptive to make on every
    /// key: `h` and `l` only move `index`, and its Enter verb applies it.
    /// While the two differ a shell draws the choice as waiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<usize>,
}

impl Choice {
    /// The option showing.
    pub fn shown(&self) -> &str {
        self.options.get(self.index).map_or("", String::as_str)
    }

    /// Picked, and not yet applied.
    pub fn pending(&self) -> bool {
        self.current.is_some_and(|current| current != self.index)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verb {
    pub id: String,
    /// As the footer shows it: `j/k`, `↵`, `s`, `esc`.
    pub key: String,
    /// Empty for a verb the footer has no room to name.
    pub label: String,
    pub scope: Scope,
    /// The shell carries it out and tells the tool nothing: shells own the
    /// clipboard and the browser, and a tool might be on another machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<ShellVerb>,
}

impl Verb {
    /// One the tool carries out itself.
    pub fn new(id: &str, key: &str, label: &str, scope: Scope) -> Self {
        Verb {
            id: id.into(),
            key: key.into(),
            label: label.into(),
            scope,
            shell: None,
        }
    }
}

/// What a shell does with `row.values[verb.id]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShellVerb {
    /// Puts it on the clipboard.
    Copy,
    /// Opens it in the browser. Only an http(s) link is opened.
    Open,
    /// Goes to the place it names, such as a Rex block, and closes the
    /// drawer: the tool names it, the shell knows where it is.
    Focus,
}

impl ShellVerb {
    /// What the row says in place of its trailing text for a moment.
    pub fn done(self) -> &'static str {
        match self {
            ShellVerb::Copy => "copied",
            ShellVerb::Open => "opened",
            ShellVerb::Focus => "",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    #[default]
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

impl Status {
    pub fn new(text: impl Into<String>, tone: Option<Tone>) -> Self {
        Status {
            text: text.into(),
            tone,
        }
    }
}

/// How serious, in the icons' colours: blue, amber, red, and green for
/// what finished well.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tone {
    Progress,
    Attention,
    Failed,
    Done,
}

/// A question under row `row`, answered with [`Message::Answer`] or
/// dismissed with [`Message::Cancel`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prompt {
    pub row: String,
    /// How it is answered. A model that doesn't say asks for text.
    #[serde(default, skip_serializing_if = "PromptKind::is_text")]
    pub kind: PromptKind,
    pub label: String,
    /// The text is drawn as dots: a password.
    #[serde(default)]
    pub secret: bool,
    /// What Enter does, as the footer names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enter: Option<String>,
    /// And what Escape does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel: Option<String>,
    /// What to compare, or to type on the other device: `482 913`. A code
    /// is there to be seen; what is typed in answer never comes back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// How many of the code's digits have been typed on the other device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entered: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The ways a prompt asks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PromptKind {
    /// A field: Enter sends what was typed, Escape cancels.
    #[default]
    Text,
    /// A field that takes digits only.
    Number,
    /// A yes or no: Enter answers with nothing typed, Escape says no.
    Compare,
    /// Only to be read, such as a code to type elsewhere: Escape cancels.
    Show,
    /// A finger on the sensor, which the tool reads itself: `code` says so,
    /// and the row's verbs are the other ways to answer. Escape cancels.
    Finger,
}

impl PromptKind {
    pub fn is_text(&self) -> bool {
        *self == PromptKind::Text
    }

    /// The prompt has a field to type into.
    pub fn typed(self) -> bool {
        matches!(self, PromptKind::Text | PromptKind::Number)
    }
}

/// `verb` on `row` waits for its key a second time. With `seconds` it is
/// a change already made, kept with Enter (`verb`); Escape, the time
/// running out or the drawer closing sends `cancel`, and the tool goes back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Confirm {
    pub row: String,
    pub verb: String,
    /// How long is left before the tool goes back by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u32>,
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
    /// A slider dragged to `level`, from 0 to 1. A shell sends one at most
    /// every 50 ms while it moves and the last when it is let go, and the
    /// tool takes the latest.
    Set { row: String, level: f32 },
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
    fn a_prompt_asks_for_text_unless_it_says_otherwise() {
        let wifi: Prompt =
            serde_json::from_str(r#"{"row": "eduroam", "label": "Password", "secret": true}"#)
                .unwrap();
        assert_eq!((wifi.kind, wifi.secret), (PromptKind::Text, true));
        assert!(PromptKind::Text.typed() && PromptKind::Number.typed());
        assert!(!PromptKind::Compare.typed() && !PromptKind::Show.typed());
        // And goes out as it came in: no kind for text.
        assert_eq!(
            serde_json::to_string(&wifi).unwrap(),
            r#"{"row":"eduroam","label":"Password","secret":true}"#
        );
        let pixel: Prompt = serde_json::from_str(
            r#"{"row": "5C:3A:45:8E:21:F4", "kind": "show", "label": "Type this",
                "code": "291 604", "entered": 2}"#,
        )
        .unwrap();
        assert_eq!(pixel.kind, PromptKind::Show);
        assert_eq!(
            (pixel.code.as_deref(), pixel.entered, pixel.secret),
            (Some("291 604"), Some(2), false)
        );
        let out = serde_json::to_value(&pixel).unwrap();
        assert_eq!(out["kind"], "show");
        assert!(out.get("error").is_none());
    }

    #[test]
    fn a_section_a_verb_and_a_status_are_made_with_the_rest_left_out() {
        let section = Section::titled("known", vec![Row::default()]);
        assert_eq!(section.title.as_deref(), Some("known"));
        assert_eq!((section.count, section.rows.len()), (None, 1));
        let verb = Verb::new("scan", "s", "scan", Scope::Drawer);
        assert_eq!(
            serde_json::to_string(&verb).unwrap(),
            r#"{"id":"scan","key":"s","label":"scan","scope":"drawer"}"#
        );
        let status = Status::new("scanning", Some(Tone::Progress));
        assert_eq!(
            serde_json::to_string(&status).unwrap(),
            r#"{"text":"scanning","tone":"progress"}"#
        );
    }

    #[test]
    fn an_icon_can_be_put_another_way() {
        let model: Model<u8> = Model {
            title: "Wi-Fi".into(),
            icon: 3,
            ..Model::default()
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
            sections: vec![Section {
                title: None,
                count: None,
                rows: vec![Row {
                    id: "a".into(),
                    name: "a".into(),
                    ..Row::default()
                }],
            }],
            ..Model::default()
        };
        assert_eq!(
            serde_json::to_string(&model).unwrap(),
            r#"{"title":"Wi-Fi","icon":null,"sections":[{"rows":[{"id":"a","name":"a","verbs":[]}]}],"verbs":[]}"#
        );
    }

    #[test]
    fn a_tool_with_nothing_to_show_says_why() {
        let gone: Model<serde_json::Value> =
            serde_json::from_str(r#"{"title":"Tailscale","absent":"tailscaled isn't running"}"#)
                .unwrap();
        assert_eq!(gone.absent.as_deref(), Some("tailscaled isn't running"));
        assert!(!gone.unlisted && gone.sections.is_empty() && gone.verbs.is_empty());
        let none: Model<serde_json::Value> = serde_json::from_str(
            r#"{"title":"Tailscale","absent":"Tailscale isn't installed","unlisted":true}"#,
        )
        .unwrap();
        assert!(none.unlisted);
        let made: Model<()> = Model::absent("Tailscale", "tailscaled isn't running");
        assert_eq!(
            serde_json::to_string(&made).unwrap(),
            r#"{"title":"Tailscale","absent":"tailscaled isn't running","icon":null,"sections":[],"verbs":[]}"#
        );
    }

    #[test]
    fn a_row_can_carry_a_choice_values_and_a_code() {
        let json = r#"{
            "title": "Tailscale", "icon": null, "sections": [{"rows": [
                {"id": "mv:NO", "name": "Norway", "choice": {"options": ["best", "Oslo"], "index": 1},
                 "verbs": ["use", "shorter", "longer"]},
                {"id": "nFx1", "name": "fox", "values": {"copy-ip": "100.101.7.12"}, "verbs": ["copy-ip"]},
                {"id": "login", "name": "login.tailscale.com/a/…", "qr": "https://login.tailscale.com/a/1",
                 "verbs": ["open"]},
                {"id": "nas", "name": "nas", "sub": "offline"}
            ]}],
            "verbs": [
                {"id": "copy-ip", "key": "y", "label": "copy IP", "scope": "row", "shell": "copy"},
                {"id": "open", "key": "↵", "label": "open", "scope": "row", "shell": "open"},
                {"id": "shorter", "key": "h", "label": "", "scope": "row"}
            ]
        }"#;
        let model: Model<serde_json::Value> = serde_json::from_str(json).unwrap();
        assert_eq!(
            model.row("mv:NO").unwrap().choice.as_ref().unwrap().shown(),
            "Oslo"
        );
        assert_eq!(model.row("nFx1").unwrap().values["copy-ip"], "100.101.7.12");
        assert!(model.row("login").unwrap().qr.is_some());
        assert!(model.row("nas").unwrap().verbs.is_empty());
        assert_eq!(model.verb("copy-ip").unwrap().shell, Some(ShellVerb::Copy));
        assert_eq!(model.verb("open").unwrap().shell, Some(ShellVerb::Open));
        assert_eq!(model.verb("shorter").unwrap().shell, None);
        assert_eq!(
            (ShellVerb::Copy.done(), ShellVerb::Open.done()),
            ("copied", "opened")
        );
        let again: Model<serde_json::Value> =
            serde_json::from_str(&serde_json::to_string(&model).unwrap()).unwrap();
        assert_eq!(again, model);
    }

    #[test]
    fn a_row_can_carry_a_marker_an_icon_and_a_time() {
        let json = r#"{
            "title": "Agents", "icon": null, "sections": [{"title": "Needs you", "rows": [
                {"id": "fox/b2", "name": "fjordxy-web", "sub": "permission · Run cargo test?",
                 "tone": "attention", "marker": {"shape": "square", "tone": "attention", "hollow": true},
                 "icon": "codex", "since": 1797108340, "trailing": "fox · ws 4",
                 "values": {"focus": "block:1"}, "verbs": ["focus"]},
                {"id": "local/b9", "name": "controls", "marker": {"tone": "done"}, "verbs": ["focus"]}
            ]}],
            "verbs": [{"id": "focus", "key": "↵", "label": "go to terminal", "scope": "row", "shell": "focus"}]
        }"#;
        let model: Model<serde_json::Value> = serde_json::from_str(json).unwrap();
        let fox = model.row("fox/b2").unwrap();
        assert_eq!(
            fox.marker,
            Some(Marker {
                shape: Shape::Square,
                tone: Some(Tone::Attention),
                hollow: true
            })
        );
        assert_eq!(
            (fox.icon.as_deref(), fox.since),
            (Some("codex"), Some(1_797_108_340))
        );
        let here = model.row("local/b9").unwrap().marker.unwrap();
        assert_eq!(
            (here.shape, here.tone, here.hollow),
            (Shape::Round, Some(Tone::Done), false)
        );
        assert_eq!(model.verb("focus").unwrap().shell, Some(ShellVerb::Focus));
        let again: Model<serde_json::Value> =
            serde_json::from_str(&serde_json::to_string(&model).unwrap()).unwrap();
        assert_eq!(again, model);
    }

    #[test]
    fn a_choice_can_wait_to_be_applied_and_a_change_to_be_kept() {
        let json = r#"{
            "title": "Displays", "icon": null, "sections": [{"rows": [
                {"id": "show", "name": "show on", "choice": {"options": ["both", "only LG"], "index": 1, "current": 0},
                 "verbs": ["shorter", "longer", "apply"]},
                {"id": "scale", "name": "scale", "choice": {"options": ["1", "2"], "index": 1}, "verbs": []}
            ]}],
            "confirm": {"row": "show", "verb": "keep", "seconds": 12}
        }"#;
        let model: Model<serde_json::Value> = serde_json::from_str(json).unwrap();
        let show = model.row("show").unwrap().choice.as_ref().unwrap();
        assert!(show.pending());
        assert_eq!(show.current, Some(0));
        // A choice without `current` acts on every key.
        assert!(!model
            .row("scale")
            .unwrap()
            .choice
            .as_ref()
            .unwrap()
            .pending());
        assert_eq!(model.confirm.as_ref().unwrap().seconds, Some(12));
        let out = serde_json::to_value(&model).unwrap();
        assert!(out["sections"][0]["rows"][1]["choice"]
            .get("current")
            .is_none());
        let again: Model<serde_json::Value> = serde_json::from_value(out).unwrap();
        assert_eq!(again, model);
    }

    #[test]
    fn a_row_can_carry_a_level_a_series_and_a_key() {
        let json = r#"{
            "title": "Power", "icon": null, "sections": [{"rows": [
                {"id": "charge", "name": "charge", "level": 0.64, "trailing": "64%", "verbs": []},
                {"id": "history", "name": "history",
                 "series": [[1797000000, 66, false], [1797000900, 64.5, true]], "verbs": []},
                {"id": "balanced", "name": "balanced", "key": "2", "verbs": ["use"]}
            ]}]
        }"#;
        let model: Model<serde_json::Value> = serde_json::from_str(json).unwrap();
        assert_eq!(model.row("charge").unwrap().level, Some(0.64));
        assert_eq!(
            model.row("history").unwrap().series,
            [
                Point(1_797_000_000, 66.0, false),
                Point(1_797_000_900, 64.5, true)
            ]
        );
        assert_eq!(model.row("balanced").unwrap().key.as_deref(), Some("2"));
        // A point goes out as it came in: three values, not a map.
        let out = serde_json::to_value(&model).unwrap();
        assert_eq!(
            out["sections"][0]["rows"][1]["series"][1],
            serde_json::json!([1_797_000_900_u64, 64.5, true])
        );
        let charge = &out["sections"][0]["rows"][0];
        assert!(charge.get("series").is_none() && charge.get("key").is_none());
        assert!(charge.get("muted").is_none());
    }

    #[test]
    fn a_level_with_less_and_more_is_a_slider_and_can_be_muted() {
        let json = r#"{
            "title": "Sound", "icon": null, "sections": [{"rows": [
                {"id": "volume", "name": "volume", "level": 1.2, "muted": true, "trailing": "muted",
                 "verbs": ["less", "more", "less-fine", "more-fine", "mute"]},
                {"id": "charge", "name": "charge", "level": 0.64, "verbs": []},
                {"id": "speakers", "name": "Speakers", "verbs": ["use", "more"]}
            ]}]
        }"#;
        let model: Model<serde_json::Value> = serde_json::from_str(json).unwrap();
        let volume = model.row("volume").unwrap();
        assert!(volume.is_slider() && volume.muted);
        assert_eq!(volume.level, Some(1.2));
        assert!(!model.row("charge").unwrap().is_slider());
        // Without a level there is nothing to slide.
        assert!(!model.row("speakers").unwrap().is_slider());
        let again: Model<serde_json::Value> =
            serde_json::from_str(&serde_json::to_string(&model).unwrap()).unwrap();
        assert_eq!(again, model);
    }
}
