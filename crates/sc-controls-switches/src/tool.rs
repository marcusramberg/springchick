//! The Switches tool, with no bus in it: what the system says comes in as a
//! [`Snapshot`], a flip goes out as a [`Call`], and time comes in as
//! milliseconds since 1970.

use sc_controls_model::tool::{ids, Note, Sent};
use sc_controls_model::{Row, Scope, Section, Tone, Verb};

use crate::{Icon, Model};

const TITLE: &str = "Switches";
/// A flip is shown done before the system says so, for this long at most,
/// in ms: a hotspot takes its seconds to come up.
const PENDING: u64 = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    /// No service of its own: on while every radio there is is off.
    Airplane,
    Mobile,
    /// Wi-Fi sharing the connection as an access point.
    Hotspot,
    Torch,
    /// On keeps the shell upright; off lets it turn with the device.
    RotationLock,
    /// feedbackd's profile: no sound or buzz for a key or a notice.
    Silent,
    Dark,
}

impl Switch {
    pub const ALL: [Switch; 7] = [
        Switch::Airplane,
        Switch::Mobile,
        Switch::Hotspot,
        Switch::Torch,
        Switch::RotationLock,
        Switch::Silent,
        Switch::Dark,
    ];

    /// Its row's id.
    pub fn id(self) -> &'static str {
        match self {
            Switch::Airplane => "airplane",
            Switch::Mobile => "mobile",
            Switch::Hotspot => "hotspot",
            Switch::Torch => "torch",
            Switch::RotationLock => "rotation",
            Switch::Silent => "silent",
            Switch::Dark => "dark",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Switch::Airplane => "airplane mode",
            Switch::Mobile => "mobile data",
            Switch::Hotspot => "hotspot",
            Switch::Torch => "torch",
            Switch::RotationLock => "rotation lock",
            Switch::Silent => "silent",
            Switch::Dark => "dark mode",
        }
    }

    fn of(id: &str) -> Option<Switch> {
        Switch::ALL.into_iter().find(|s| s.id() == id)
    }
}

/// Whether each switch is on, by `Switch as usize`. `None` for one this
/// machine has nothing behind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Snapshot(pub [Option<bool>; 7]);

impl Snapshot {
    pub fn get(&self, switch: Switch) -> Option<bool> {
        self.0[switch as usize]
    }

    pub fn set(&mut self, switch: Switch, on: Option<bool>) {
        self.0[switch as usize] = on;
    }
}

/// What the tool wants done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    Set(Switch, bool),
}

/// How a call went, when it didn't.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Failed(Call),
}

#[derive(Default)]
pub struct Tool {
    said: Snapshot,
    /// What each switch was flipped to and when, until the system says the
    /// same or [`PENDING`] is up.
    asked: [Option<(bool, u64)>; 7],
    note: Option<Note>,
    sent: Sent<Model>,
}

const RADIOS: [Switch; 3] = [Switch::Airplane, Switch::Mobile, Switch::Hotspot];
const DEVICE: [Switch; 4] = [
    Switch::Torch,
    Switch::RotationLock,
    Switch::Silent,
    Switch::Dark,
];

impl Tool {
    /// Takes in what the system says now.
    pub fn snapshot(&mut self, said: Snapshot) {
        self.said = said;
        for switch in Switch::ALL {
            let asked = &mut self.asked[switch as usize];
            if asked.is_some_and(|(on, _)| said.get(switch) != Some(!on)) {
                *asked = None;
            }
        }
    }

    /// A flip is on its way: the system is worth asking again soon.
    pub fn waiting(&self) -> bool {
        self.asked.iter().any(Option::is_some)
    }

    /// A switch as the drawer shows it: as asked, until the system catches up.
    fn on(&self, switch: Switch) -> Option<bool> {
        let said = self.said.get(switch)?;
        Some(self.asked[switch as usize].map_or(said, |(on, _)| on))
    }

    /// A key or click on `row`.
    pub fn act(&mut self, row: Option<&str>, verb: &str, now: u64) -> Vec<Call> {
        let switch = row.and_then(Switch::of);
        let (Some(switch), "toggle") = (switch, verb) else {
            return Vec::new();
        };
        let Some(on) = self.on(switch) else {
            return Vec::new();
        };
        self.asked[switch as usize] = Some((!on, now));
        self.note = None;
        vec![Call::Set(switch, !on)]
    }

    pub fn event(&mut self, event: Event, now: u64) {
        let Event::Failed(Call::Set(switch, on)) = event;
        self.asked[switch as usize] = None;
        let to = if on { "on" } else { "off" };
        let text = format!("couldn't turn {} {to}", switch.name());
        self.note = Some(Note::say(text, Some(Tone::Failed), now));
    }

    /// Lets time pass: a line that has been read goes, and so does a flip
    /// the system never took.
    pub fn tick(&mut self, now: u64) {
        if self.note.as_ref().is_some_and(|n| n.lapsed(now)) {
            self.note = None;
        }
        for asked in &mut self.asked {
            if asked.is_some_and(|(_, at)| now >= at + PENDING) {
                *asked = None;
            }
        }
    }

    /// When [`Tool::tick`] next has something to do.
    pub fn deadline(&self) -> Option<u64> {
        let note = self.note.as_ref().and_then(|n| n.until);
        let asked = self.asked.iter().flatten().map(|(_, at)| at + PENDING);
        asked.chain(note).min()
    }

    /// The model, when it differs from the one the shells have.
    pub fn news(&mut self) -> Option<Model> {
        self.sent.news(self.model())
    }

    pub fn model(&self) -> Model {
        let section = |title: &str, switches: &[Switch]| {
            let rows: Vec<Row> = switches.iter().filter_map(|s| self.row(*s)).collect();
            (!rows.is_empty()).then(|| Section::titled(title, rows))
        };
        let sections: Vec<Section> = [section("radios", &RADIOS), section("device", &DEVICE)]
            .into_iter()
            .flatten()
            .collect();
        if sections.is_empty() {
            return Model {
                unlisted: true,
                ..Model::absent(TITLE, "nothing to switch here")
            };
        }
        Model {
            title: TITLE.into(),
            icon: Some(Icon {}),
            sections,
            verbs: vec![
                Verb::new("move", "j/k", "move", Scope::Drawer),
                Verb::new("toggle", "↵", "on/off", Scope::Row),
                Verb::new("close", "esc", "close", Scope::Drawer),
            ],
            status: self.note.as_ref().map(|n| n.status.clone()),
            ..Model::default()
        }
    }

    fn row(&self, switch: Switch) -> Option<Row> {
        let on = self.on(switch)?;
        let waiting = self.asked[switch as usize].is_some();
        let (sub, tone) = match (switch, on, waiting) {
            (Switch::Hotspot, true, true) => (Some("starting"), Some(Tone::Progress)),
            (Switch::Hotspot, true, false) => (Some("sharing this connection over Wi-Fi"), None),
            (Switch::Airplane, true, _) => (Some("Wi-Fi, mobile and Bluetooth are off"), None),
            (Switch::RotationLock, true, _) => (Some("the screen stays upright"), None),
            _ => (None, None),
        };
        Some(Row {
            id: switch.id().into(),
            name: switch.name().into(),
            sub: sub.map(Into::into),
            mark: on,
            trailing: Some(if on { "on" } else { "off" }.into()),
            tone,
            verbs: ids(&["toggle"]),
            ..Row::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_700_000_000_000;

    fn phone() -> Snapshot {
        Snapshot([Some(false); 7])
    }

    fn tool(said: Snapshot) -> Tool {
        let mut tool = Tool::default();
        tool.snapshot(said);
        tool
    }

    fn row(model: &Model, switch: Switch) -> &Row {
        let id = switch.id();
        model.row(id).unwrap_or_else(|| panic!("no row {id}"))
    }

    fn toggle(tool: &mut Tool, switch: Switch) -> Vec<Call> {
        tool.act(Some(switch.id()), "toggle", NOW)
    }

    #[test]
    fn a_phone_has_its_radios_and_what_the_device_does() {
        let model = tool(phone()).model();
        assert_eq!(model.title, "Switches");
        assert_eq!(model.icon, Some(Icon {}));
        let titles: Vec<_> = model.sections.iter().map(|s| s.title.as_deref()).collect();
        assert_eq!(titles, [Some("radios"), Some("device")]);
        let names: Vec<&str> = model.rows().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "airplane mode",
                "mobile data",
                "hotspot",
                "torch",
                "rotation lock",
                "silent",
                "dark mode"
            ]
        );
        for row in model.rows() {
            assert_eq!(row.verbs, ["toggle"]);
            assert_eq!(row.trailing.as_deref(), Some("off"));
            assert!(!row.mark);
        }
        let keys: Vec<String> = model
            .verbs
            .iter()
            .map(|v| format!("{} {}", v.key, v.label))
            .collect();
        assert_eq!(keys, ["j/k move", "↵ on/off", "esc close"]);
    }

    #[test]
    fn what_the_machine_has_nothing_behind_is_left_out() {
        let mut said = Snapshot::default();
        said.set(Switch::Dark, Some(true));
        let model = tool(said).model();
        let titles: Vec<_> = model.sections.iter().map(|s| s.title.as_deref()).collect();
        assert_eq!(titles, [Some("device")]);
        assert_eq!(model.rows().count(), 1);
        assert!(row(&model, Switch::Dark).mark);

        let nothing = tool(Snapshot::default()).model();
        assert_eq!(nothing.absent.as_deref(), Some("nothing to switch here"));
        assert!(nothing.unlisted);
        assert_eq!(nothing.icon, None);
    }

    #[test]
    fn a_flip_shows_at_once_and_stays_once_the_system_says_the_same() {
        let mut tool = tool(phone());
        assert_eq!(
            toggle(&mut tool, Switch::Torch),
            [Call::Set(Switch::Torch, true)]
        );
        assert!(row(&tool.model(), Switch::Torch).mark);
        assert!(tool.waiting());
        // The system hasn't caught up: the drawer doesn't go back.
        tool.snapshot(phone());
        assert!(row(&tool.model(), Switch::Torch).mark);

        let mut lit = phone();
        lit.set(Switch::Torch, Some(true));
        tool.snapshot(lit);
        assert!(!tool.waiting());
        assert_eq!(
            row(&tool.model(), Switch::Torch).trailing.as_deref(),
            Some("on")
        );
        assert_eq!(
            toggle(&mut tool, Switch::Torch),
            [Call::Set(Switch::Torch, false)]
        );
    }

    #[test]
    fn a_flip_the_system_never_took_goes_back() {
        let mut tool = tool(phone());
        toggle(&mut tool, Switch::Mobile);
        assert_eq!(tool.deadline(), Some(NOW + PENDING));
        tool.tick(NOW + PENDING - 1);
        assert!(row(&tool.model(), Switch::Mobile).mark);
        tool.tick(NOW + PENDING);
        assert!(!row(&tool.model(), Switch::Mobile).mark);
        assert_eq!(tool.deadline(), None);
    }

    #[test]
    fn a_flip_that_failed_goes_back_and_says_so_for_a_while() {
        let mut tool = tool(phone());
        let calls = toggle(&mut tool, Switch::Hotspot);
        let waiting = tool.model();
        let hotspot = row(&waiting, Switch::Hotspot);
        assert_eq!(hotspot.sub.as_deref(), Some("starting"));
        assert_eq!(hotspot.tone, Some(Tone::Progress));

        tool.event(Event::Failed(calls[0]), NOW);
        let model = tool.model();
        assert!(!row(&model, Switch::Hotspot).mark);
        let status = model.status.expect("a status line");
        assert_eq!(status.text, "couldn't turn hotspot on");
        assert_eq!(status.tone, Some(Tone::Failed));
        tool.tick(NOW + sc_controls_model::tool::LAPSE);
        assert_eq!(tool.model().status, None);
    }

    #[test]
    fn only_a_switch_that_is_there_toggles() {
        let mut said = phone();
        said.set(Switch::Torch, None);
        let mut tool = tool(said);
        assert!(toggle(&mut tool, Switch::Torch).is_empty());
        assert!(tool.act(Some("nope"), "toggle", NOW).is_empty());
        assert!(tool.act(None, "toggle", NOW).is_empty());
        assert!(tool.act(Some("dark"), "use", NOW).is_empty());
        assert!(!tool.waiting());
    }

    #[test]
    fn what_is_on_says_what_that_means() {
        let mut said = phone();
        said.set(Switch::Airplane, Some(true));
        said.set(Switch::Hotspot, Some(true));
        said.set(Switch::RotationLock, Some(true));
        let model = tool(said).model();
        let sub = |switch| row(&model, switch).sub.clone().unwrap_or_default();
        assert_eq!(sub(Switch::Airplane), "Wi-Fi, mobile and Bluetooth are off");
        assert_eq!(sub(Switch::Hotspot), "sharing this connection over Wi-Fi");
        assert_eq!(sub(Switch::RotationLock), "the screen stays upright");
        assert_eq!(sub(Switch::Silent), "");
    }

    #[test]
    fn the_model_is_news_only_when_it_changed() {
        let mut tool = tool(phone());
        assert!(tool.news().is_some());
        assert!(tool.news().is_none());
        toggle(&mut tool, Switch::Dark);
        assert!(tool.news().is_some());
    }

    #[test]
    fn the_model_is_the_json_a_shell_reads() {
        let model = tool(phone()).model();
        let json = serde_json::to_value(&model).expect("a model is json");
        assert_eq!(json["icon"], serde_json::json!({}));
        assert_eq!(json["sections"][0]["rows"][0]["id"], "airplane");
    }
}
