//! The tool itself, with no bus in it: what the system bus last said and
//! what the user has asked for since, made into a [`Model`]. Time is passed
//! in, in milliseconds since 1970: staying awake ends by the clock on the
//! wall.

use sc_controls_model::{Choice, Row, Scope, Section, Status, Tone, Verb};

use crate::net::{Battery, Inhibitor, Profiles, Snapshot, CHARGING, DISCHARGING, FULL};
use crate::{Icon, Model, State};

const TITLE: &str = "Battery";
/// A line about what just happened stays this long.
const LAPSE: u64 = 10_000;
/// With no drawer open, the charge alone is news at most this often.
const APART: u64 = 10_000;
/// Names and reasons come from any application on the bus: this much of
/// one is shown.
const NAME: usize = 40;
/// Below this, on battery, the drawer says what happens when it runs out.
const CRITICAL: f64 = 10.0;
/// And at this, on battery, staying awake ends.
const AWAKE_ENDS: f64 = 10.0;

/// How long to stay awake, as the row shows it and in minutes. The first
/// is off, and the last has no end.
const AWAKE: [(&str, Option<u64>); 6] = [
    ("off", Some(0)),
    ("30 min", Some(30)),
    ("1 h", Some(60)),
    ("2 h", Some(120)),
    ("4 h", Some(240)),
    ("until off", None),
];
/// The length Enter chooses until another has been used.
const AN_HOUR: usize = 2;

const PERFORMANCE: &str = "performance";

/// What to ask of the system bus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    /// power-profiles-daemon's `ActiveProfile`.
    Profile(String),
    /// Take logind's `block` inhibitor on `sleep`, and hold it.
    Inhibit,
    /// Let it go.
    Release,
}

/// How a call went, when it didn't.
pub enum Event {
    /// polkit said no.
    Denied(Call),
    /// It came to nothing for another reason.
    Failed(Call),
}

struct Note {
    status: Status,
    until: u64,
}

pub struct Tool {
    /// What the bus last said: nothing, with no UPower to ask.
    said: Option<Snapshot>,
    visible: bool,
    note: Option<Note>,
    /// Which of [`AWAKE`] is chosen.
    awake: usize,
    /// The one last used, which Enter goes back to.
    last: usize,
    /// When staying awake ends by itself.
    until: Option<u64>,
    /// The model the shells have, when they were sent it, and when they
    /// are owed the next.
    sent: Option<Model>,
    sent_at: u64,
    owed: Option<u64>,
}

impl Default for Tool {
    fn default() -> Self {
        Tool {
            said: None,
            visible: false,
            note: None,
            awake: 0,
            last: AN_HOUR,
            until: None,
            sent: None,
            sent_at: 0,
            owed: None,
        }
    }
}

fn clean(text: &str) -> String {
    let shown = text.chars().filter(|c| !c.is_control()).take(NAME);
    shown.collect::<String>().trim().to_string()
}

fn ids(verbs: &[&str]) -> Vec<String> {
    verbs.iter().map(|v| v.to_string()).collect()
}

/// `3 h 10 min`, and never `0 min`.
fn lasting(secs: u64) -> String {
    let minutes = ((secs + 30) / 60).max(1);
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// What the clock on the wall says at `at`, `offset` seconds east of UTC.
fn clock(at: u64, offset: i32) -> String {
    let secs = (at / 1000) as i64 + i64::from(offset);
    let minutes = secs.div_euclid(60).rem_euclid(24 * 60);
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

fn state(battery: &Battery) -> State {
    match battery.state {
        CHARGING => State::Charging,
        DISCHARGING => State::Discharging,
        // Full, held back, empty or not known: by whether it is plugged in.
        _ if battery.on_battery => State::Discharging,
        _ => State::Plugged,
    }
}

/// Why `profile` is held back, for after `the computer is`: no words for
/// a reason that has none here yet. Only performance ever is.
fn held_back(profiles: &Profiles, profile: &str) -> Option<&'static str> {
    match profiles.degraded.as_str() {
        _ if profile != PERFORMANCE => None,
        "" => None,
        "high-operating-temperature" => Some("too hot"),
        "lap-detected" => Some("on your lap"),
        _ => Some(""),
    }
}

/// Who asked for a profile, from its `ApplicationId`: `Steam` of
/// `com.valvesoftware.Steam`.
fn app(id: &str) -> String {
    let dotted = id.contains('.') && !id.contains(char::is_whitespace);
    let name = match id.rsplit('.').next() {
        Some(last) if dotted && !last.is_empty() => last,
        _ => id,
    };
    clean(name)
}

/// What another application holds against sleep, or else against the
/// screen going off: in full for a line of its own, and in short for after
/// another.
fn kept(inhibitors: &[Inhibitor]) -> Option<(String, String)> {
    let holds = |what: &str| {
        let held =
            |i: &&Inhibitor| i.what.split(':').any(|w| w == what) && !clean(&i.who).is_empty();
        inhibitors.iter().find(held)
    };
    let (inhibitor, does) = match (holds("sleep"), holds("idle")) {
        (Some(inhibitor), _) => (inhibitor, "is keeping it awake"),
        (None, Some(inhibitor)) => (inhibitor, "keeps the screen on"),
        (None, None) => return None,
    };
    let short = format!("{} {does}", clean(&inhibitor.who));
    let full = match clean(&inhibitor.why).as_str() {
        "" => short.clone(),
        why => format!("{short} ({why})"),
    };
    Some((full, short))
}

/// The verbs `sections` have a use for, in the order the footer shows them.
fn verbs(sections: &[Section]) -> Vec<Verb> {
    use Scope::{Drawer, Row};
    let rows = || sections.iter().flat_map(|s| &s.rows);
    let any = rows().any(|r| !r.verbs.is_empty());
    // The keys the profiles have, as one.
    let keys = match rows().filter(|r| r.key.is_some()).count() {
        0 => None,
        1 => Some("1".to_string()),
        n => Some(format!("1–{n}")),
    };
    [
        ("move", "j/k", "move", Drawer),
        ("use", "↵", "use", Row),
        ("toggle", "↵", "on/off", Row),
        ("shorter", "h", "", Row),
        ("longer", "l", "", Row),
        ("pick", keys.as_deref().unwrap_or(""), "profile", Drawer),
        ("close", "esc", "close", Drawer),
    ]
    .into_iter()
    .filter(|(id, _, _, scope)| match (scope, *id) {
        (Drawer, "move") => any,
        (Drawer, "pick") => keys.is_some(),
        (Drawer, _) => true,
        (Row, id) => rows().any(|r| r.verbs.iter().any(|v| v == id)),
    })
    .map(|(id, key, label, scope)| Verb {
        id: id.into(),
        key: key.into(),
        label: label.into(),
        scope,
        shell: None,
    })
    .collect()
}

impl Tool {
    /// Takes in what the system bus says now. Staying awake ends when the
    /// battery is nearly empty.
    pub fn snapshot(&mut self, said: Option<Snapshot>, now: u64) -> Vec<Call> {
        self.said = said;
        if self.awake == 0 {
            return Vec::new();
        }
        let battery = self.battery();
        let low =
            battery.is_some_and(|b| state(b) == State::Discharging && b.percent <= AWAKE_ENDS);
        // With no drawer there is nothing to turn it off from.
        if battery.is_some() && !low {
            return Vec::new();
        }
        self.awake = 0;
        self.until = None;
        if low {
            let text = format!("stopped staying awake at {AWAKE_ENDS}% battery");
            self.say(text, Some(Tone::Attention), now);
        }
        vec![Call::Release]
    }

    /// A key or click. `row` is `None` for a verb whose scope is the drawer.
    pub fn act(&mut self, row: Option<&str>, verb: &str, now: u64) -> Vec<Call> {
        self.note = None;
        if self.battery().is_none() {
            return Vec::new();
        }
        match (verb, row) {
            ("use", Some(profile)) => {
                let profiles = self.said.as_ref().and_then(|s| s.profiles.as_ref());
                let Some(profiles) = profiles.filter(|p| p.offered.iter().any(|o| o == profile))
                else {
                    return Vec::new();
                };
                let held = "performance is held back";
                let (text, tone) = match held_back(profiles, profile) {
                    Some("") => (held.to_string(), Some(Tone::Attention)),
                    Some(why) => {
                        let text = format!("{held} while the computer is {why}");
                        (text, Some(Tone::Attention))
                    }
                    None => (format!("profile: {}", clean(profile)), None),
                };
                self.say(text, tone, now);
                vec![Call::Profile(profile.into())]
            }
            ("toggle", Some("awake")) => self.stay(if self.awake > 0 { 0 } else { self.last }, now),
            ("shorter", Some("awake")) => self.stay(self.awake.saturating_sub(1), now),
            ("longer", Some("awake")) => self.stay(self.awake + 1, now),
            _ => Vec::new(),
        }
    }

    /// A drawer somewhere is on show, or none is any more.
    pub fn visible(&mut self, open: bool) {
        self.visible = open;
    }

    pub fn event(&mut self, event: Event, now: u64) {
        let (call, denied) = match event {
            Event::Denied(call) => (call, true),
            Event::Failed(call) => (call, false),
        };
        let text = match (call, denied) {
            (Call::Profile(_), true) => "not allowed to change the power profile",
            (Call::Profile(_), false) => "the power profile didn't change",
            (Call::Inhibit, _) => {
                self.awake = 0;
                self.until = None;
                match denied {
                    true => "not allowed to keep the computer awake",
                    false => "couldn't keep the computer awake",
                }
            }
            (Call::Release, _) => return,
        };
        self.say(text.into(), Some(Tone::Failed), now);
    }

    /// Lets time pass: a line that has been read goes, and staying awake
    /// ends when its time is up.
    pub fn tick(&mut self, now: u64) -> Vec<Call> {
        if self.note.as_ref().is_some_and(|n| now >= n.until) {
            self.note = None;
        }
        if self.until.is_some_and(|at| now >= at) {
            self.awake = 0;
            self.until = None;
            return vec![Call::Release];
        }
        Vec::new()
    }

    /// When [`Tool::tick`] or [`Tool::news`] next has something to do.
    pub fn deadline(&self) -> Option<u64> {
        let note = self.note.as_ref().map(|n| n.until);
        [note, self.until, self.owed].into_iter().flatten().min()
    }

    /// The model, when the shells should be sent it: at once when a drawer
    /// is open, or the icon's state, staying awake or the status line has
    /// changed, and otherwise, for the charge creeping, only every so often.
    pub fn news(&mut self, now: u64) -> Option<Model> {
        let model = self.model();
        let top = |m: &Model| {
            let icon = m.icon.map(|icon| (icon.state, icon.awake));
            (m.absent.clone(), icon, m.status.clone())
        };
        let due = self.sent_at + APART;
        let tell = match &self.sent {
            None => true,
            Some(sent) if *sent == model => {
                self.owed = None;
                return None;
            }
            Some(sent) => self.visible || top(sent) != top(&model) || now >= due,
        };
        self.owed = (!tell).then_some(due);
        tell.then(|| {
            self.sent = Some(model.clone());
            self.sent_at = now;
            model
        })
    }

    pub fn model(&self) -> Model {
        let Some(snapshot) = self.said.as_ref() else {
            return Model::absent(TITLE, "UPower isn't running");
        };
        // A desktop has no use for any of it.
        let Some(battery) = &snapshot.battery else {
            return Model {
                unlisted: true,
                ..Model::absent(TITLE, "no battery")
            };
        };
        let state = state(battery);
        let percent = battery.percent.clamp(0.0, 100.0);

        // ---- the charge, and how it got here
        let sub = match (state, battery.state) {
            (State::Discharging, _) if battery.to_empty > 0 => {
                format!("{} left", lasting(battery.to_empty))
            }
            (State::Discharging, _) => "on battery".to_string(),
            (State::Charging, _) if battery.to_full > 0 => {
                format!("full in {}", lasting(battery.to_full))
            }
            (State::Charging, _) => "charging".to_string(),
            (State::Plugged, FULL) => "full".to_string(),
            (State::Plugged, _) => "plugged in, not charging".to_string(),
        };
        let mut rows = vec![Row {
            id: "charge".into(),
            name: "charge".into(),
            sub: Some(sub),
            trailing: Some(format!("{}%", percent.round())),
            level: Some(percent as f32 / 100.0),
            ..Row::default()
        }];
        // One reading is no history.
        if snapshot.history.len() > 1 {
            rows.push(Row {
                id: "history".into(),
                name: "history".into(),
                series: snapshot.history.clone(),
                ..Row::default()
            });
        }
        let mut sections = vec![Section {
            rows,
            ..Section::default()
        }];

        if let Some(profiles) = snapshot.profiles.as_ref().filter(|p| !p.offered.is_empty()) {
            sections.push(Section {
                title: Some("profile".into()),
                count: None,
                rows: profile_rows(profiles),
            });
        }
        sections.push(Section {
            rows: vec![self.awake_row(snapshot)],
            ..Section::default()
        });
        if let Some(health) = battery.health.as_ref().filter(|h| h.design > 0.0) {
            sections.push(Section {
                title: Some("battery".into()),
                count: None,
                rows: vec![Row {
                    id: "health".into(),
                    name: "health".into(),
                    sub: Some(format!("{:.1} of {:.1} Wh", health.full, health.design)),
                    trailing: Some(format!("{}%", health.capacity.round())),
                    ..Row::default()
                }],
            });
        }

        // What happens when it runs out, while that is near.
        let nearly = state == State::Discharging && percent < CRITICAL;
        let warning = battery.critical.as_ref().filter(|_| nearly).and_then(|c| {
            let does = match c.action.as_str() {
                "HybridSleep" | "Hibernate" => "hibernates",
                "PowerOff" => "switches off",
                "Suspend" => "sleeps",
                _ => return None,
            };
            Some(Status {
                text: format!("At {}% the computer {does}.", c.percent.round()),
                tone: Some(Tone::Failed),
            })
        });
        Model {
            title: TITLE.into(),
            icon: Some(Icon {
                percent: percent.round() as u8,
                state,
                awake: self.awake > 0,
            }),
            verbs: verbs(&sections),
            sections,
            status: self.note.as_ref().map(|n| n.status.clone()).or(warning),
            ..Model::default()
        }
    }

    /// The row that keeps the computer awake, and says who else does.
    fn awake_row(&self, snapshot: &Snapshot) -> Row {
        let other = kept(&snapshot.inhibitors);
        let sub = match (self.awake, self.until) {
            (0, _) => other.map_or("sleeps as usual".to_string(), |(full, _)| full),
            (_, until) => {
                let until = match until {
                    Some(at) => format!("until {}", clock(at, snapshot.offset)),
                    None => "until you turn it off".to_string(),
                };
                match other {
                    Some((_, short)) => format!("{until} · {short}"),
                    None => until,
                }
            }
        };
        Row {
            id: "awake".into(),
            name: "stay awake".into(),
            sub: Some(sub),
            mark: self.awake > 0,
            choice: Some(Choice {
                options: AWAKE.iter().map(|(shown, _)| shown.to_string()).collect(),
                index: self.awake,
                current: None,
            }),
            verbs: ids(&["toggle", "shorter", "longer"]),
            ..Row::default()
        }
    }

    /// Stays awake for the length at `index` of [`AWAKE`], from now.
    fn stay(&mut self, index: usize, now: u64) -> Vec<Call> {
        let was = self.awake;
        let index = index.min(AWAKE.len() - 1);
        if index == was {
            return Vec::new();
        }
        let battery = self.battery();
        let low =
            battery.is_some_and(|b| state(b) == State::Discharging && b.percent <= AWAKE_ENDS);
        if index > 0 && low {
            let text = "the battery is too low to stay awake".to_string();
            self.say(text, Some(Tone::Attention), now);
            return Vec::new();
        }
        self.awake = index;
        self.until = AWAKE[index].1.filter(|_| index > 0);
        self.until = self.until.map(|minutes| now + minutes * 60_000);
        if index > 0 {
            self.last = index;
        }
        let offset = self.said.as_ref().map_or(0, |s| s.offset);
        let text = match (index, self.until) {
            (0, _) => "sleeps as usual again".to_string(),
            (_, Some(at)) => format!("staying awake until {}", clock(at, offset)),
            (_, None) => "staying awake until you turn it off".to_string(),
        };
        self.say(text, None, now);
        match (was, index) {
            (0, _) => vec![Call::Inhibit],
            (_, 0) => vec![Call::Release],
            // The same inhibitor, for another length.
            _ => Vec::new(),
        }
    }

    fn battery(&self) -> Option<&Battery> {
        self.said.as_ref()?.battery.as_ref()
    }

    fn say(&mut self, text: String, tone: Option<Tone>, now: u64) {
        self.note = Some(Note {
            status: Status { text, tone },
            until: now + LAPSE,
        });
    }
}

/// A row a profile, with a key each, and what holds one back or in place.
fn profile_rows(profiles: &Profiles) -> Vec<Row> {
    let rows = profiles.offered.iter().enumerate().map(|(i, profile)| {
        let held = held_back(profiles, profile);
        let hold = profiles.holds.iter().find(|h| &h.profile == profile);
        let sub = match (hold, held, profile.as_str()) {
            (Some(hold), ..) => Some(format!("asked for by {}", app(&hold.app))),
            (None, Some(""), _) => Some("held back".to_string()),
            (None, Some(why), _) => Some(format!("held back: {why}")),
            (None, None, "power-saver") => Some("slower and quieter, lasts longer".to_string()),
            (None, None, "balanced") => Some("the default".to_string()),
            (None, None, PERFORMANCE) => Some("faster, louder".to_string()),
            (None, None, _) => None,
        };
        Row {
            id: profile.clone(),
            name: clean(profile),
            sub,
            mark: *profile == profiles.active,
            tone: held.map(|_| Tone::Attention),
            key: (i < 9).then(|| (i + 1).to_string()),
            verbs: ids(&["use"]),
            ..Row::default()
        }
    });
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::{Critical, Health, Hold, PENDING};
    use sc_controls_model::Point;

    /// Two in the afternoon in Oslo, 12 December 2026.
    const NOW: u64 = 1_797_080_400_000;
    const OSLO: i32 = 3600;
    const MINUTE: u64 = 60_000;

    fn battery(percent: f64, state: u32) -> Battery {
        Battery {
            percent,
            state,
            on_battery: state == DISCHARGING,
            to_empty: if state == DISCHARGING { 11_400 } else { 0 },
            to_full: if state == CHARGING { 2_880 } else { 0 },
            health: Some(Health {
                capacity: 91.4,
                full: 52.1,
                design: 57.0,
            }),
            critical: Some(Critical {
                percent: 2.0,
                action: "HybridSleep".into(),
            }),
        }
    }

    fn ppd() -> Profiles {
        Profiles {
            active: "balanced".into(),
            offered: ids(&["power-saver", "balanced", "performance"]),
            degraded: String::new(),
            holds: Vec::new(),
        }
    }

    /// The spec's laptop: on battery at 64%.
    fn laptop() -> Snapshot {
        Snapshot {
            battery: Some(battery(64.0, DISCHARGING)),
            profiles: Some(ppd()),
            inhibitors: Vec::new(),
            history: vec![
                Point(NOW / 1000 - 1800, 70.0, false),
                Point(NOW / 1000 - 900, 67.0, false),
                Point(NOW / 1000, 64.0, false),
            ],
            offset: OSLO,
        }
    }

    fn with(battery: Battery) -> Snapshot {
        Snapshot {
            battery: Some(battery),
            ..laptop()
        }
    }

    fn tool(snapshot: Snapshot) -> Tool {
        let mut tool = Tool::default();
        tool.snapshot(Some(snapshot), NOW);
        tool
    }

    fn row<'a>(model: &'a Model, id: &str) -> &'a Row {
        model.row(id).unwrap_or_else(|| panic!("no row {id}"))
    }

    fn sub(model: &Model, id: &str) -> String {
        row(model, id).sub.clone().unwrap_or_default()
    }

    fn status(model: &Model) -> (&str, Option<Tone>) {
        let status = model.status.as_ref().expect("a status line");
        (status.text.as_str(), status.tone)
    }

    fn keys(model: &Model) -> Vec<String> {
        let keys = model.verbs.iter().map(|v| format!("{} {}", v.key, v.label));
        keys.collect()
    }

    fn inhibitor(what: &str, who: &str, why: &str) -> Inhibitor {
        Inhibitor {
            what: what.into(),
            who: who.into(),
            why: why.into(),
        }
    }

    #[test]
    fn a_laptop_is_its_charge_its_profiles_staying_awake_and_its_battery() {
        let model = tool(laptop()).model();
        assert_eq!(model.title, "Battery");
        assert_eq!(
            model.icon,
            Some(Icon {
                percent: 64,
                state: State::Discharging,
                awake: false,
            })
        );
        let titles: Vec<Option<&str>> = model.sections.iter().map(|s| s.title.as_deref()).collect();
        assert_eq!(titles, [None, Some("profile"), None, Some("battery")]);
        let ids: Vec<&str> = model.rows().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "charge",
                "history",
                "power-saver",
                "balanced",
                "performance",
                "awake",
                "health"
            ]
        );

        let charge = row(&model, "charge");
        assert_eq!(charge.level, Some(0.64));
        assert_eq!(charge.trailing.as_deref(), Some("64%"));
        assert_eq!(sub(&model, "charge"), "3 h 10 min left");
        assert_eq!(row(&model, "history").series.len(), 3);
        // What is only read has no verbs.
        for id in ["charge", "history", "health"] {
            assert!(row(&model, id).verbs.is_empty(), "{id}");
        }

        let subs = ["power-saver", "balanced", "performance"].map(|id| sub(&model, id));
        assert_eq!(
            subs,
            [
                "slower and quieter, lasts longer",
                "the default",
                "faster, louder"
            ]
        );
        let profiles: Vec<&Row> = model.sections[1].rows.iter().collect();
        let keyed: Vec<Option<&str>> = profiles.iter().map(|r| r.key.as_deref()).collect();
        assert_eq!(keyed, [Some("1"), Some("2"), Some("3")]);
        let marked: Vec<bool> = profiles.iter().map(|r| r.mark).collect();
        assert_eq!(marked, [false, true, false]);
        assert!(profiles.iter().all(|r| r.verbs == ["use"]));

        let awake = row(&model, "awake");
        assert_eq!(awake.name, "stay awake");
        assert_eq!(sub(&model, "awake"), "sleeps as usual");
        let choice = awake.choice.as_ref().unwrap();
        assert_eq!(
            choice.options,
            ["off", "30 min", "1 h", "2 h", "4 h", "until off"]
        );
        assert_eq!((choice.index, awake.mark), (0, false));
        assert_eq!(awake.verbs, ["toggle", "shorter", "longer"]);

        assert_eq!(sub(&model, "health"), "52.1 of 57.0 Wh");
        assert_eq!(row(&model, "health").trailing.as_deref(), Some("91%"));
        assert_eq!(
            keys(&model),
            [
                "j/k move",
                "↵ use",
                "↵ on/off",
                "h ",
                "l ",
                "1–3 profile",
                "esc close"
            ]
        );
        assert_eq!(model.status, None);
    }

    #[test]
    fn it_goes_out_as_the_spec_s_json() {
        let json = serde_json::to_value(tool(laptop()).model()).unwrap();
        assert_eq!(
            json["icon"],
            serde_json::json!({"percent": 64, "state": "discharging"})
        );
        assert_eq!(
            json["sections"][2]["rows"][0]["choice"]["options"][5],
            "until off"
        );
        assert_eq!(json["sections"][1]["rows"][0]["key"], "1");
        assert_eq!(json["sections"][0]["rows"][1]["series"][2][1], 64.0);
        let desktop = tool(Snapshot::default()).model();
        assert_eq!(
            serde_json::to_string(&desktop).unwrap(),
            r#"{"title":"Battery","absent":"no battery","unlisted":true,"icon":null,"sections":[],"verbs":[]}"#
        );
    }

    #[test]
    fn a_desktop_has_no_power_at_all_and_no_upower_is_said() {
        // Profiles and all, with no battery there is nothing to list.
        let desktop = tool(Snapshot {
            battery: None,
            ..laptop()
        });
        let model = desktop.model();
        assert_eq!(model.absent.as_deref(), Some("no battery"));
        assert!(model.unlisted && model.icon.is_none() && model.sections.is_empty());

        let model = Tool::default().model();
        assert_eq!(model.absent.as_deref(), Some("UPower isn't running"));
        assert!(!model.unlisted && model.icon.is_none());
    }

    #[test]
    fn the_charge_s_small_print_is_what_upower_knows_and_never_no_minutes() {
        let said = |battery: Battery| sub(&tool(with(battery)).model(), "charge");
        assert_eq!(said(battery(64.0, DISCHARGING)), "3 h 10 min left");
        let unknown = Battery {
            to_empty: 0,
            ..battery(64.0, DISCHARGING)
        };
        assert_eq!(said(unknown), "on battery");
        let nearly = Battery {
            to_empty: 12,
            ..battery(3.0, DISCHARGING)
        };
        assert_eq!(said(nearly), "1 min left");
        let hours = Battery {
            to_empty: 2 * 3600 + 20,
            ..battery(40.0, DISCHARGING)
        };
        assert_eq!(said(hours), "2 h left");
        assert_eq!(said(battery(64.0, CHARGING)), "full in 48 min");
        let unknown = Battery {
            to_full: 0,
            ..battery(64.0, CHARGING)
        };
        assert_eq!(said(unknown), "charging");
        assert_eq!(said(battery(80.0, PENDING)), "plugged in, not charging");
        assert_eq!(said(battery(100.0, FULL)), "full");
    }

    #[test]
    fn the_icon_s_state_is_charging_only_while_it_charges() {
        let icon = |battery: Battery| tool(with(battery)).model().icon.unwrap();
        assert_eq!(icon(battery(64.0, CHARGING)).state, State::Charging);
        assert_eq!(icon(battery(100.0, FULL)).state, State::Plugged);
        assert_eq!(icon(battery(80.0, PENDING)).state, State::Plugged);
        assert_eq!(icon(battery(64.0, DISCHARGING)).state, State::Discharging);
        // Full and just unplugged, before UPower says it is going down.
        let unplugged = Battery {
            on_battery: true,
            ..battery(100.0, FULL)
        };
        assert_eq!(icon(unplugged).state, State::Discharging);
        // A state with no name here goes by whether anything is plugged in.
        assert_eq!(icon(battery(50.0, 6)).state, State::Plugged);
        assert_eq!(icon(battery(63.6, DISCHARGING)).percent, 64);
        assert_eq!(icon(battery(104.0, FULL)).percent, 100);
    }

    #[test]
    fn nearly_empty_on_battery_says_what_happens_when_it_runs_out() {
        let model = tool(with(battery(6.0, DISCHARGING))).model();
        assert_eq!(
            status(&model),
            ("At 2% the computer hibernates.", Some(Tone::Failed))
        );
        // Not while it charges, and not at ten.
        assert_eq!(tool(with(battery(6.0, CHARGING))).model().status, None);
        assert_eq!(tool(with(battery(10.0, DISCHARGING))).model().status, None);
        let off = Battery {
            critical: Some(Critical {
                percent: 3.0,
                action: "PowerOff".into(),
            }),
            ..battery(6.0, DISCHARGING)
        };
        assert_eq!(
            status(&tool(with(off)).model()).0,
            "At 3% the computer switches off."
        );
        let ignored = Battery {
            critical: Some(Critical {
                percent: 2.0,
                action: "Ignore".into(),
            }),
            ..battery(6.0, DISCHARGING)
        };
        assert_eq!(tool(with(ignored)).model().status, None);
    }

    #[test]
    fn a_profile_is_used_by_its_name_and_said_so() {
        let mut tool = tool(laptop());
        assert_eq!(
            tool.act(Some("power-saver"), "use", NOW),
            [Call::Profile("power-saver".into())]
        );
        assert_eq!(status(&tool.model()), ("profile: power-saver", None));
        // The mark moves when power-profiles-daemon says it has.
        assert!(row(&tool.model(), "balanced").mark);
        tool.snapshot(
            Some(Snapshot {
                profiles: Some(Profiles {
                    active: "power-saver".into(),
                    ..ppd()
                }),
                ..laptop()
            }),
            NOW,
        );
        assert!(row(&tool.model(), "power-saver").mark);
        // The line goes when it has been read.
        assert_eq!(tool.deadline(), Some(NOW + LAPSE));
        tool.tick(NOW + LAPSE);
        assert_eq!(tool.model().status, None);
        // One this machine doesn't have is not asked for.
        assert!(tool.act(Some("turbo"), "use", NOW).is_empty());
        assert!(tool.act(Some("awake"), "use", NOW).is_empty());
        assert!(tool.act(None, "pick", NOW).is_empty());
    }

    #[test]
    fn only_the_profiles_this_machine_has_are_listed_and_none_without_the_daemon() {
        let two = Snapshot {
            profiles: Some(Profiles {
                offered: ids(&["power-saver", "balanced"]),
                ..ppd()
            }),
            ..laptop()
        };
        let model = tool(two).model();
        assert_eq!(model.sections[1].rows.len(), 2);
        assert!(keys(&model).contains(&"1–2 profile".to_string()));

        let none = Snapshot {
            profiles: None,
            ..laptop()
        };
        let mut tool = tool(none);
        let model = tool.model();
        let titles: Vec<Option<&str>> = model.sections.iter().map(|s| s.title.as_deref()).collect();
        assert_eq!(titles, [None, None, Some("battery")]);
        assert_eq!(
            keys(&model),
            ["j/k move", "↵ on/off", "h ", "l ", "esc close"]
        );
        assert!(tool.act(Some("balanced"), "use", NOW).is_empty());
        // And it comes back with it.
        tool.snapshot(Some(laptop()), NOW);
        assert_eq!(tool.model().sections[1].title.as_deref(), Some("profile"));
    }

    #[test]
    fn performance_held_back_says_why_and_is_still_there_to_choose() {
        let hot = |degraded: &str| Snapshot {
            profiles: Some(Profiles {
                degraded: degraded.into(),
                ..ppd()
            }),
            ..laptop()
        };
        let mut tool = tool(hot("high-operating-temperature"));
        let model = tool.model();
        assert_eq!(sub(&model, "performance"), "held back: too hot");
        assert_eq!(row(&model, "performance").tone, Some(Tone::Attention));
        assert_eq!(row(&model, "balanced").tone, None);
        assert_eq!(
            tool.act(Some("performance"), "use", NOW),
            [Call::Profile("performance".into())]
        );
        assert_eq!(
            status(&tool.model()),
            (
                "performance is held back while the computer is too hot",
                Some(Tone::Attention)
            )
        );
        // Another profile is not held back by it.
        tool.act(Some("balanced"), "use", NOW);
        assert_eq!(status(&tool.model()), ("profile: balanced", None));

        let lap = self::tool(hot("lap-detected")).model();
        assert_eq!(sub(&lap, "performance"), "held back: on your lap");
        // A reason with no words here yet is still said to be one.
        let mut other = self::tool(hot("something-new"));
        assert_eq!(sub(&other.model(), "performance"), "held back");
        other.act(Some("performance"), "use", NOW);
        assert_eq!(status(&other.model()).0, "performance is held back");
    }

    #[test]
    fn a_profile_an_application_holds_says_whose_it_is() {
        let held = Snapshot {
            profiles: Some(Profiles {
                active: "performance".into(),
                degraded: "high-operating-temperature".into(),
                holds: vec![Hold {
                    profile: "performance".into(),
                    app: "com.valvesoftware.Steam".into(),
                    reason: "game running".into(),
                }],
                ..ppd()
            }),
            ..laptop()
        };
        let mut tool = tool(held);
        let model = tool.model();
        assert_eq!(sub(&model, "performance"), "asked for by Steam");
        assert!(row(&model, "performance").mark);
        // Too hot as well: the row still asks for attention.
        assert_eq!(row(&model, "performance").tone, Some(Tone::Attention));
        // Choosing another is all it takes to let the hold go: that is
        // power-profiles-daemon's doing.
        assert_eq!(
            tool.act(Some("balanced"), "use", NOW),
            [Call::Profile("balanced".into())]
        );

        assert_eq!(app("org.mozilla.firefox"), "firefox");
        assert_eq!(app("Steam"), "Steam");
        assert_eq!(app("My App 2.0"), "My App 2.0");
        assert_eq!(app("trailing."), "trailing.");
    }

    #[test]
    fn enter_stays_awake_for_an_hour_and_again_turns_it_off() {
        let mut tool = tool(laptop());
        assert_eq!(tool.act(Some("awake"), "toggle", NOW), [Call::Inhibit]);
        let model = tool.model();
        let awake = row(&model, "awake");
        assert_eq!(awake.choice.as_ref().unwrap().shown(), "1 h");
        assert!(awake.mark && model.icon.unwrap().awake);
        // An hour after two, by the clock on the wall.
        assert_eq!(sub(&model, "awake"), "until 15:00");
        assert_eq!(status(&model), ("staying awake until 15:00", None));
        assert_eq!(tool.act(Some("awake"), "toggle", NOW), [Call::Release]);
        let model = tool.model();
        assert_eq!(sub(&model, "awake"), "sleeps as usual");
        assert_eq!(status(&model), ("sleeps as usual again", None));
        assert!(!model.icon.unwrap().awake);
    }

    #[test]
    fn h_and_l_step_through_the_lengths_on_the_one_inhibitor() {
        let mut tool = tool(laptop());
        let shown = |tool: &Tool| {
            let model = tool.model();
            let choice = row(&model, "awake").choice.clone().unwrap();
            (choice.shown().to_string(), sub(&model, "awake"))
        };
        // Shorter than off is off.
        assert!(tool.act(Some("awake"), "shorter", NOW).is_empty());
        assert_eq!(tool.model().status, None);
        assert_eq!(tool.act(Some("awake"), "longer", NOW), [Call::Inhibit]);
        assert_eq!(shown(&tool), ("30 min".into(), "until 14:30".into()));
        // A longer stay is the same inhibitor, timed again from now.
        let later = NOW + 10 * MINUTE;
        for (length, until) in [("1 h", "15:10"), ("2 h", "16:10"), ("4 h", "18:10")] {
            assert!(tool.act(Some("awake"), "longer", later).is_empty());
            assert_eq!(shown(&tool), (length.into(), format!("until {until}")));
        }
        assert!(tool.act(Some("awake"), "longer", later).is_empty());
        assert_eq!(
            shown(&tool),
            ("until off".into(), "until you turn it off".into())
        );
        assert_eq!(
            status(&tool.model()).0,
            "staying awake until you turn it off"
        );
        assert_eq!(tool.deadline(), Some(later + LAPSE));
        // Longer than that there is nothing.
        assert!(tool.act(Some("awake"), "longer", later).is_empty());
        assert_eq!(shown(&tool).0, "until off");
        // Off, and Enter goes back to the length last used.
        assert_eq!(tool.act(Some("awake"), "toggle", later), [Call::Release]);
        assert_eq!(tool.act(Some("awake"), "toggle", later), [Call::Inhibit]);
        assert_eq!(shown(&tool).0, "until off");
        for _ in 0..4 {
            tool.act(Some("awake"), "shorter", later);
        }
        assert_eq!(shown(&tool).0, "30 min");
        assert_eq!(tool.act(Some("awake"), "shorter", later), [Call::Release]);
        assert_eq!(tool.act(Some("awake"), "toggle", later), [Call::Inhibit]);
        assert_eq!(shown(&tool).0, "30 min");
    }

    #[test]
    fn staying_awake_ends_when_its_time_is_up() {
        let mut tool = tool(laptop());
        tool.act(Some("awake"), "toggle", NOW);
        assert!(tool.tick(NOW + 59 * MINUTE).is_empty());
        assert!(tool.model().icon.unwrap().awake);
        assert_eq!(tool.deadline(), Some(NOW + 60 * MINUTE));
        assert_eq!(tool.tick(NOW + 60 * MINUTE), [Call::Release]);
        let model = tool.model();
        assert!(!model.icon.unwrap().awake && !row(&model, "awake").mark);
        assert_eq!(sub(&model, "awake"), "sleeps as usual");
        assert_eq!(tool.deadline(), None);
        // Until off has no end.
        tool.act(Some("awake"), "shorter", NOW);
        for _ in 0..6 {
            tool.act(Some("awake"), "longer", NOW);
        }
        assert!(tool.tick(NOW + 10_000 * MINUTE).is_empty());
        assert!(tool.model().icon.unwrap().awake);
    }

    #[test]
    fn the_clock_is_the_one_on_the_wall_here() {
        assert_eq!(clock(NOW, OSLO), "14:00");
        assert_eq!(clock(NOW, 0), "13:00");
        assert_eq!(clock(NOW + 11 * 60 * MINUTE, OSLO), "01:00");
        assert_eq!(clock(NOW, -8 * 3600), "05:00");
        assert_eq!(clock(NOW + 42 * MINUTE, 5 * 3600 + 1800), "19:12");
    }

    #[test]
    fn on_battery_staying_awake_ends_at_ten_percent_and_says_so() {
        let mut tool = tool(laptop());
        tool.act(Some("awake"), "toggle", NOW);
        let down = |percent: f64| Some(with(battery(percent, DISCHARGING)));
        assert!(tool.snapshot(down(11.0), NOW).is_empty());
        assert_eq!(tool.snapshot(down(10.0), NOW), [Call::Release]);
        let model = tool.model();
        assert!(!model.icon.unwrap().awake);
        assert_eq!(
            status(&model),
            (
                "stopped staying awake at 10% battery",
                Some(Tone::Attention)
            )
        );
        // Nor does it start there.
        assert!(tool.act(Some("awake"), "toggle", NOW).is_empty());
        assert_eq!(
            status(&tool.model()),
            (
                "the battery is too low to stay awake",
                Some(Tone::Attention)
            )
        );
        assert_eq!(
            row(&tool.model(), "awake").choice.as_ref().unwrap().index,
            0
        );
        // At the wall it stays awake however little there is.
        tool.snapshot(Some(with(battery(4.0, CHARGING))), NOW);
        assert_eq!(tool.act(Some("awake"), "toggle", NOW), [Call::Inhibit]);
        assert!(tool
            .snapshot(Some(with(battery(5.0, CHARGING))), NOW)
            .is_empty());
        // With the battery gone there is no drawer to turn it off from.
        assert_eq!(
            tool.snapshot(Some(Snapshot::default()), NOW),
            [Call::Release]
        );
    }

    #[test]
    fn a_refusal_is_said_and_staying_awake_goes_back_to_off() {
        let mut tool = tool(laptop());
        let call = tool.act(Some("performance"), "use", NOW).remove(0);
        tool.event(Event::Denied(call.clone()), NOW);
        assert_eq!(
            status(&tool.model()),
            (
                "not allowed to change the power profile",
                Some(Tone::Failed)
            )
        );
        tool.event(Event::Failed(call), NOW);
        assert_eq!(status(&tool.model()).0, "the power profile didn't change");

        tool.act(Some("awake"), "toggle", NOW);
        tool.event(Event::Denied(Call::Inhibit), NOW);
        let model = tool.model();
        assert_eq!(
            status(&model),
            ("not allowed to keep the computer awake", Some(Tone::Failed))
        );
        let awake = row(&model, "awake");
        assert_eq!(awake.choice.as_ref().unwrap().index, 0);
        assert!(!awake.mark && !model.icon.unwrap().awake);
        assert_eq!(tool.deadline(), Some(NOW + LAPSE));

        tool.act(Some("awake"), "toggle", NOW);
        tool.event(Event::Failed(Call::Inhibit), NOW);
        assert_eq!(status(&tool.model()).0, "couldn't keep the computer awake");
        assert!(!tool.model().icon.unwrap().awake);
    }

    #[test]
    fn what_else_keeps_the_computer_awake_is_on_the_row() {
        let kept = |inhibitors: Vec<Inhibitor>| {
            tool(Snapshot {
                inhibitors,
                ..laptop()
            })
        };
        let video = inhibitor("idle", "Firefox", "playing video");
        let download = inhibitor("shutdown:sleep", "Steam", "downloading");
        assert_eq!(
            sub(&kept(vec![video.clone()]).model(), "awake"),
            "Firefox keeps the screen on (playing video)"
        );
        // Sleep comes before the screen.
        let mut both = kept(vec![video.clone(), download]);
        assert_eq!(
            sub(&both.model(), "awake"),
            "Steam is keeping it awake (downloading)"
        );
        // While staying awake from here, the other is said in short.
        both.act(Some("awake"), "toggle", NOW);
        assert_eq!(
            sub(&both.model(), "awake"),
            "until 15:00 · Steam is keeping it awake"
        );

        // What holds off something else is nothing to do with it.
        let lid = inhibitor("handle-lid-switch", "Dock", "docked");
        assert_eq!(sub(&kept(vec![lid]).model(), "awake"), "sleeps as usual");
        // Whatever an application calls itself is cut and cleaned.
        let long = "an application with a name that goes on for longer than anyone would read";
        let odd = inhibitor("sleep", long, "\u{1b}[31mred\n");
        assert_eq!(
            sub(&kept(vec![odd]).model(), "awake"),
            "an application with a name that goes on is keeping it awake ([31mred)"
        );
        let nameless = inhibitor("sleep", "", "why");
        assert_eq!(
            sub(&kept(vec![nameless, video]).model(), "awake"),
            "Firefox keeps the screen on (playing video)"
        );
    }

    #[test]
    fn with_no_drawer_open_the_charge_alone_is_news_only_every_so_often() {
        let mut tool = tool(laptop());
        assert!(tool.news(NOW).is_some());
        assert!(tool.news(NOW).is_none());
        let at = |percent: f64, state: u32| Some(with(battery(percent, state)));

        // A percent down a second later waits its turn.
        tool.snapshot(at(63.0, DISCHARGING), NOW + 1000);
        assert!(tool.news(NOW + 1000).is_none());
        assert_eq!(tool.deadline(), Some(NOW + APART));
        tool.snapshot(at(62.0, DISCHARGING), NOW + 5000);
        assert!(tool.news(NOW + 5000).is_none());
        let sent = tool.news(NOW + APART).expect("the charge, at last");
        assert_eq!(sent.icon.unwrap().percent, 62);
        assert_eq!(tool.deadline(), None);

        // Plugging in is said at once.
        let then = NOW + APART + 1000;
        tool.snapshot(at(62.0, CHARGING), then);
        assert_eq!(
            tool.news(then).unwrap().icon.unwrap().state,
            State::Charging
        );
        // So is staying awake, and what the status line says.
        tool.act(Some("awake"), "toggle", then + 1);
        assert!(tool.news(then + 1).unwrap().icon.unwrap().awake);
        tool.act(Some("balanced"), "use", then + 2);
        assert!(tool.news(then + 2).is_some());

        // A drawer on show is sent everything as it happens.
        tool.visible(true);
        tool.snapshot(at(63.0, CHARGING), then + 3);
        assert!(tool.news(then + 3).is_some());
        // A change that came and went is not owed.
        tool.visible(false);
        tool.snapshot(at(64.0, CHARGING), then + 4);
        assert!(tool.news(then + 4).is_none());
        tool.snapshot(at(63.0, CHARGING), then + 5);
        assert!(tool.news(then + 5).is_none());
        tool.tick(then + 2 + LAPSE);
        assert!(tool.news(then + 2 + LAPSE).is_some());
        assert_eq!(tool.deadline(), Some(NOW + APART + 1000 + 1 + 60 * MINUTE));
    }

    #[test]
    fn one_reading_is_no_history_and_a_battery_that_says_nothing_of_its_health_has_none() {
        let bare = Snapshot {
            battery: Some(Battery {
                health: None,
                ..battery(64.0, DISCHARGING)
            }),
            history: vec![Point(NOW / 1000, 64.0, false)],
            ..laptop()
        };
        let model = tool(bare).model();
        assert!(model.row("history").is_none() && model.row("health").is_none());
        let undesigned = Battery {
            health: Some(Health {
                capacity: 0.0,
                full: 0.0,
                design: 0.0,
            }),
            ..battery(64.0, DISCHARGING)
        };
        assert!(tool(with(undesigned)).model().row("health").is_none());
    }

    #[test]
    fn nothing_is_done_while_there_is_nothing_to_show() {
        let mut tool = Tool::default();
        assert!(tool.act(Some("awake"), "toggle", NOW).is_empty());
        assert!(tool.act(Some("balanced"), "use", NOW).is_empty());
        assert_eq!(tool.model().status, None);
    }
}
