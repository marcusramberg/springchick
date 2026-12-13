//! The tool itself, with no PipeWire in it: what PipeWire last said and
//! what the user has asked for since, made into a [`Model`]. Time is passed
//! in, in milliseconds.

use std::collections::{BTreeMap, VecDeque};

use sc_controls_model::{
    Row, Scope, Section, Status, Tone, Verb, LESS, LESS_FINE, MORE, MORE_FINE, MUTE,
};

use crate::net::{Mode, Place, Snapshot};
use crate::{Icon, Model};

const TITLE: &str = "Sound";
/// A line about what just happened stays this long.
const LAPSE: u64 = 10_000;
/// The shells are sent a model at most this often, and always the last.
const APART: u64 = 50;
/// A level or mute asked for is shown over what PipeWire says until it
/// says the same, or for this long.
const WANTED: u64 = 1_500;
/// Names come from properties any client can set: this much of one is
/// shown.
const NAME: usize = 40;
/// What `h` and `l` step by, and `H` and `L`.
const STEP: f32 = 0.05;
const FINE: f32 = 0.01;

/// The rows that aren't devices.
const VOLUME: &str = "volume";
const MIC: &str = "mic";
const APP: &str = "app:";
/// Outputs and inputs go by their node names under these, so that no
/// name a client gives a device can be another row's id.
const OUT: &str = "out:";
const IN: &str = "in:";
const USE: &str = "use";
const SLIDER: [&str; 5] = [LESS, MORE, LESS_FINE, MORE_FINE, MUTE];

/// What to ask of WirePlumber, through `wpctl`.
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    /// mixer-api's volume of a node, on the cubic scale.
    Volume {
        node: u32,
        level: f32,
    },
    Mute {
        node: u32,
        on: bool,
    },
    /// default-nodes-api's configured default, for the node's kind.
    Default {
        node: u32,
    },
}

/// How a call went, when it didn't.
pub enum Event {
    Failed(Call),
}

/// Puts `call` in line behind those waiting. A volume for a node that
/// already has one waiting takes its place: while a slider is dragged only
/// the latest level matters.
pub fn queue(pending: &mut VecDeque<Call>, call: Call) {
    if let Call::Volume { node, .. } = call {
        let same = |c: &&mut Call| matches!(c, Call::Volume { node: n, .. } if *n == node);
        if let Some(waiting) = pending.iter_mut().find(same) {
            *waiting = call;
            return;
        }
    }
    pending.push_back(call);
}

fn round(level: f32) -> f32 {
    (level * 100.0).round() / 100.0
}

/// A level stepped by `verb`: 5% for `less` and `more`, 1% for the fine
/// ones. Up stops at 100%, and a level already past it stays where another
/// app put it; down from there comes 5% at a time.
pub fn step(level: f32, verb: &str) -> f32 {
    let level = round(level);
    let (by, up) = match verb {
        LESS => (STEP, false),
        MORE => (STEP, true),
        LESS_FINE => (FINE, false),
        MORE_FINE => (FINE, true),
        _ => return level,
    };
    match up {
        true if level >= 1.0 => level,
        true => round((level + by).min(1.0)),
        false => round((level - by).max(0.0)),
    }
}

/// A name as it is shown: no control characters, and no longer than
/// [`NAME`].
fn clean(text: &str) -> String {
    let shown = text.chars().filter(|c| !c.is_control()).take(NAME);
    shown.collect::<String>().trim().to_string()
}

fn percent(level: f32) -> String {
    format!("{}%", (level * 100.0).round() as i64)
}

/// A device's small print: where its sound goes.
fn place(place: &Place) -> Option<String> {
    let text = match place {
        Place::BuiltIn(Some(route)) => format!("built-in · {}", clean(route)),
        Place::BuiltIn(None) => "built-in".into(),
        Place::Bluetooth { mode, codec } => {
            let mode = mode.map(|mode| match mode {
                Mode::Music => "music",
                Mode::Calls => "calls",
            });
            match (mode, codec) {
                (Some(mode), Some(codec)) => format!("Bluetooth · {mode} ({})", clean(codec)),
                (Some(mode), None) => format!("Bluetooth · {mode}"),
                (None, Some(codec)) => format!("Bluetooth · {}", clean(codec)),
                (None, None) => "Bluetooth".into(),
            }
        }
        Place::Display {
            port,
            name: Some(name),
        } => format!("{port} · {}", clean(name)),
        Place::Display { port, name: None } => port.to_string(),
        Place::Usb => "USB".into(),
        Place::Virtual => return None,
    };
    Some(text)
}

/// Who is recording, for under the microphone.
fn recording(apps: &[String]) -> Option<String> {
    let apps: Vec<String> = apps.iter().map(|a| clean(a)).collect();
    match apps.as_slice() {
        [] => None,
        [one] => Some(format!("{one} is recording")),
        [one, two] => Some(format!("{one} and {two} are recording")),
        [one, rest @ ..] => Some(format!("{one} and {} others are recording", rest.len())),
    }
}

/// The verbs `sections` have a use for, in the order the footer shows them.
fn verbs(sections: &[Section]) -> Vec<Verb> {
    use Scope::{Drawer, Row};
    let rows = || sections.iter().flat_map(|s| &s.rows);
    let any = rows().any(|r| !r.verbs.is_empty());
    [
        ("move", "j/k", "move", Drawer),
        (LESS, "h", "", Row),
        (MORE, "l", "volume", Row),
        (LESS_FINE, "H", "", Row),
        (MORE_FINE, "L", "1%", Row),
        (MUTE, "m", "mute", Row),
        (USE, "↵", "use", Row),
        ("close", "esc", "close", Drawer),
    ]
    .into_iter()
    .filter(|(id, _, _, scope)| match (scope, *id) {
        (Drawer, "move") => any,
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

/// What PipeWire has said.
enum Said {
    /// Nothing yet.
    Unknown,
    /// It isn't running.
    Stopped,
    /// There is no PipeWire to ask.
    Missing,
    Up(Snapshot),
}

struct Note {
    status: Status,
    until: u64,
}

/// A level or mute asked for and not heard back yet.
#[derive(Clone, Copy, Debug, Default)]
struct Wanted {
    level: Option<f32>,
    muted: Option<bool>,
    until: u64,
}

pub struct Tool {
    said: Said,
    note: Option<Note>,
    wanted: BTreeMap<u32, Wanted>,
    /// The default output that has just gone, and until when the next one
    /// is news.
    went: Option<(String, u64)>,
    /// The model the shells have, when they were sent it, and when they
    /// are owed the next.
    sent: Option<Model>,
    sent_at: u64,
    owed: Option<u64>,
}

impl Default for Tool {
    fn default() -> Self {
        Tool {
            said: Said::Unknown,
            note: None,
            wanted: BTreeMap::new(),
            went: None,
            sent: None,
            sent_at: 0,
            owed: None,
        }
    }
}

impl Tool {
    /// Takes in what PipeWire says now: `None` when it isn't running. A
    /// default output that has gone is said, with where the sound went.
    pub fn snapshot(&mut self, said: Option<Snapshot>, now: u64) {
        let Some(snapshot) = said else {
            self.said = Said::Stopped;
            self.wanted.clear();
            self.went = None;
            return;
        };
        let before = match &self.said {
            Said::Up(before) => before.sink().map(|d| (d.name.clone(), clean(&d.label))),
            _ => None,
        };
        if let Some((name, label)) = before {
            if !snapshot.sinks.iter().any(|d| d.name == name) {
                self.say(format!("{label} went away."), None, now);
                self.went = Some((label, now + LAPSE));
            }
        }
        // WirePlumber picks where the sound goes next, sometimes a moment
        // after: the line says so once it has.
        let went = self.went.as_ref().filter(|(_, until)| now < *until);
        if let (Some((label, _)), Some(next)) = (went, snapshot.sink()) {
            let text = format!("{label} went away. Sound is on {}.", clean(&next.label));
            self.say(text, None, now);
            self.went = None;
        }
        self.wanted.retain(|&node, wanted| {
            let heard = snapshot
                .sinks
                .iter()
                .chain(&snapshot.sources)
                .find(|d| d.id == node)
                .map(|d| (d.volume, d.muted))
                .or_else(|| {
                    let stream = snapshot.streams.iter().find(|s| s.id == node);
                    stream.map(|s| (s.volume, s.muted))
                });
            let Some((volume, muted)) = heard else {
                return false;
            };
            let level = wanted
                .level
                .is_some_and(|l| (round(volume) - l).abs() > 0.005);
            let mute = wanted.muted.is_some_and(|m| m != muted);
            level || mute
        });
        self.said = Said::Up(snapshot);
    }

    /// There is no PipeWire to ask: `pw-dump` isn't installed.
    pub fn missing(&mut self) {
        self.said = Said::Missing;
        self.wanted.clear();
    }

    /// A key or click. `row` is `None` for a verb whose scope is the drawer.
    pub fn act(&mut self, row: Option<&str>, verb: &str, now: u64) -> Vec<Call> {
        self.note = None;
        self.went = None;
        let (Some(row), Said::Up(snapshot)) = (row, &self.said) else {
            return Vec::new();
        };
        match verb {
            LESS | MORE | LESS_FINE | MORE_FINE => {
                let up = verb == MORE || verb == MORE_FINE;
                let mut calls = Vec::new();
                for (node, level, muted) in self.targets(row) {
                    if up && round(level) >= 1.0 {
                        self.say("keys stop at 100%".into(), None, now);
                    }
                    calls.extend(self.level(node, level, step(level, verb), muted, now));
                }
                calls
            }
            MUTE => {
                let targets = self.targets(row);
                let on = !targets.iter().all(|(_, _, muted)| *muted);
                let calls = targets.iter().map(|&(node, ..)| {
                    let wanted = self.wanted.entry(node).or_default();
                    wanted.muted = Some(on);
                    wanted.until = now + WANTED;
                    Call::Mute { node, on }
                });
                calls.collect()
            }
            USE => {
                let output = row.strip_prefix(OUT);
                if let Some(sink) = snapshot.sinks.iter().find(|d| Some(&*d.name) == output) {
                    let call = Call::Default { node: sink.id };
                    let text = format!("sound is on {}", clean(&sink.label));
                    self.say(text, None, now);
                    return vec![call];
                }
                let input = row.strip_prefix(IN);
                let source = snapshot.sources.iter().find(|d| Some(&*d.name) == input);
                source
                    .map(|d| Call::Default { node: d.id })
                    .into_iter()
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// A slider dragged to `level`, from 0 to 1.
    pub fn set(&mut self, row: &str, level: f32, now: u64) -> Vec<Call> {
        self.note = None;
        let to = round(level.clamp(0.0, 1.0));
        let targets = self.targets(row);
        let calls = targets
            .into_iter()
            .flat_map(|(node, level, muted)| self.level(node, level, to, muted, now));
        calls.collect::<Vec<_>>()
    }

    pub fn event(&mut self, event: Event, now: u64) {
        let Event::Failed(call) = event;
        let (node, text) = match call {
            Call::Volume { node, .. } => (Some(node), "couldn't change the volume"),
            Call::Mute { node, on: true } => (Some(node), "couldn't mute"),
            Call::Mute { node, on: false } => (Some(node), "couldn't unmute"),
            Call::Default { .. } => (None, "couldn't change the default"),
        };
        // What PipeWire says is what is.
        if let Some(node) = node {
            self.wanted.remove(&node);
        }
        self.say(text.into(), Some(Tone::Failed), now);
    }

    /// Lets time pass: a line that has been read goes, and so does a level
    /// PipeWire never took.
    pub fn tick(&mut self, now: u64) {
        if self.note.as_ref().is_some_and(|n| now >= n.until) {
            self.note = None;
        }
        self.wanted.retain(|_, wanted| now < wanted.until);
        if self.went.as_ref().is_some_and(|(_, until)| now >= *until) {
            self.went = None;
        }
    }

    /// When [`Tool::tick`] or [`Tool::news`] next has something to do.
    pub fn deadline(&self) -> Option<u64> {
        let note = self.note.as_ref().map(|n| n.until);
        let wanted = self.wanted.values().map(|w| w.until).min();
        let went = self.went.as_ref().map(|(_, until)| *until);
        [note, wanted, went, self.owed].into_iter().flatten().min()
    }

    /// The model, when the shells should be sent it: whenever it changes,
    /// but no more often than every [`APART`], and then the latest.
    pub fn news(&mut self, now: u64) -> Option<Model> {
        let model = self.model()?;
        if self.sent.as_ref() == Some(&model) {
            self.owed = None;
            return None;
        }
        let due = self.sent_at + APART;
        if self.sent.is_some() && now < due {
            self.owed = Some(due);
            return None;
        }
        self.sent = Some(model.clone());
        self.sent_at = now;
        self.owed = None;
        Some(model)
    }

    fn say(&mut self, text: String, tone: Option<Tone>, now: u64) {
        self.note = Some(Note {
            status: Status { text, tone },
            until: now + LAPSE,
        });
    }

    /// A node's level and mute: what was asked for, ahead of PipeWire.
    fn heard(&self, node: u32, volume: f32, muted: bool) -> (f32, bool) {
        let wanted = self.wanted.get(&node).copied().unwrap_or_default();
        (
            wanted.level.unwrap_or(volume),
            wanted.muted.unwrap_or(muted),
        )
    }

    /// The nodes a slider's row moves, each with its level and mute.
    fn targets(&self, row: &str) -> Vec<(u32, f32, bool)> {
        let Said::Up(snapshot) = &self.said else {
            return Vec::new();
        };
        let with = |node: u32, volume: f32, muted: bool| {
            let (level, muted) = self.heard(node, volume, muted);
            (node, level, muted)
        };
        match row {
            VOLUME => snapshot.sink().map(|d| with(d.id, d.volume, d.muted)),
            MIC => snapshot.source().map(|d| with(d.id, d.volume, d.muted)),
            _ => {
                let Some(app) = row.strip_prefix(APP) else {
                    return Vec::new();
                };
                let streams = snapshot.streams.iter().filter(|s| s.app == app);
                return streams.map(|s| with(s.id, s.volume, s.muted)).collect();
            }
        }
        .into_iter()
        .collect()
    }

    /// Moves `node` from `level` to `to`, which unmutes it.
    fn level(&mut self, node: u32, level: f32, to: f32, muted: bool, now: u64) -> Vec<Call> {
        let mut calls = Vec::new();
        let wanted = self.wanted.entry(node).or_default();
        wanted.until = now + WANTED;
        if (to - round(level)).abs() > 0.001 {
            wanted.level = Some(to);
            calls.push(Call::Volume { node, level: to });
        }
        if muted {
            wanted.muted = Some(false);
            calls.push(Call::Mute { node, on: false });
        }
        calls
    }

    /// A slider's row.
    fn slider(&self, id: &str, name: &str, node: u32, volume: f32, muted: bool) -> Row {
        let (level, muted) = self.heard(node, volume, muted);
        Row {
            id: id.into(),
            name: name.into(),
            level: Some(level),
            muted,
            trailing: Some(match muted {
                true => "muted".into(),
                false => percent(level),
            }),
            verbs: SLIDER.map(String::from).to_vec(),
            ..Row::default()
        }
    }

    /// The drawer, and the rail icon with it: nothing until PipeWire has
    /// said anything.
    pub fn model(&self) -> Option<Model> {
        let snapshot = match &self.said {
            Said::Unknown => return None,
            Said::Stopped => return Some(Model::absent(TITLE, "PipeWire isn't running")),
            Said::Missing => {
                return Some(Model {
                    unlisted: true,
                    ..Model::absent(TITLE, "PipeWire isn't installed")
                })
            }
            Said::Up(snapshot) => snapshot,
        };
        let default = snapshot.sink();
        let mut sections = Vec::new();

        if let Some(sink) = default {
            let row = Row {
                sub: Some(clean(&sink.label)),
                ..self.slider(VOLUME, "volume", sink.id, sink.volume, sink.muted)
            };
            sections.push(Section {
                title: None,
                count: None,
                rows: vec![row],
            });
        }

        if !snapshot.sinks.is_empty() {
            let rows = snapshot.sinks.iter().map(|d| Row {
                id: format!("{OUT}{}", d.name),
                name: clean(&d.label),
                sub: place(&d.place),
                mark: default.is_some_and(|s| s.id == d.id),
                verbs: vec![USE.into()],
                ..Row::default()
            });
            sections.push(Section {
                title: Some("output".into()),
                count: None,
                rows: rows.collect(),
            });
        }

        let recording = recording(&snapshot.recording);
        let tone = recording.as_ref().map(|_| Tone::Attention);
        let mut inputs = Vec::new();
        match snapshot.source() {
            Some(source) => inputs.push(Row {
                sub: recording.or(Some(clean(&source.label))),
                tone,
                ..self.slider(MIC, "microphone", source.id, source.volume, source.muted)
            }),
            // Recording an output, with no input to speak of.
            None if recording.is_some() => inputs.push(Row {
                id: "recording".into(),
                name: "recording".into(),
                sub: recording,
                tone,
                ..Row::default()
            }),
            None => {}
        }
        if snapshot.sources.len() > 1 {
            let mark = snapshot.source().map(|d| d.id);
            inputs.extend(snapshot.sources.iter().map(|d| Row {
                id: format!("{IN}{}", d.name),
                name: clean(&d.label),
                sub: place(&d.place),
                mark: mark == Some(d.id),
                verbs: vec![USE.into()],
                ..Row::default()
            }));
        }
        if !inputs.is_empty() {
            sections.push(Section {
                title: Some("input".into()),
                count: None,
                rows: inputs,
            });
        }

        // An app with several streams is one row: the first stream's level,
        // and muted when all of them are.
        let mut apps: Vec<(&str, Vec<&crate::net::Stream>)> = Vec::new();
        for stream in &snapshot.streams {
            match apps.iter_mut().find(|(app, _)| *app == stream.app) {
                Some((_, streams)) => streams.push(stream),
                None => apps.push((&stream.app, vec![stream])),
            }
        }
        if !apps.is_empty() {
            let rows = apps.iter().map(|(app, streams)| {
                let first = streams[0];
                let muted = streams
                    .iter()
                    .all(|s| self.heard(s.id, s.volume, s.muted).1);
                let to = first
                    .sink
                    .and_then(|id| snapshot.sinks.iter().find(|d| d.id == id))
                    .or(default);
                Row {
                    sub: to.map(|d| format!("to {}", clean(&d.label))),
                    ..self.slider(
                        &format!("{APP}{app}"),
                        &clean(app),
                        first.id,
                        first.volume,
                        muted,
                    )
                }
            });
            sections.push(Section {
                title: Some("apps".into()),
                count: Some(apps.len().to_string()),
                rows: rows.collect(),
            });
        }

        let failed = self
            .note
            .as_ref()
            .is_some_and(|n| n.status.tone == Some(Tone::Failed));
        let icon = match default {
            Some(sink) => {
                let (volume, muted) = self.heard(sink.id, sink.volume, sink.muted);
                let status = match () {
                    _ if failed => Some(Tone::Failed),
                    _ if round(volume) > 1.0 => Some(Tone::Attention),
                    _ => None,
                };
                Icon {
                    volume,
                    muted,
                    status,
                }
            }
            None => Icon {
                volume: 0.0,
                muted: true,
                status: failed.then_some(Tone::Failed),
            },
        };
        let status = match (&self.note, default) {
            (Some(note), _) => Some(note.status.clone()),
            (None, None) => Some(Status {
                text: "no output device".into(),
                tone: Some(Tone::Attention),
            }),
            (None, Some(_)) => None,
        };
        Some(Model {
            title: TITLE.into(),
            icon: Some(icon),
            verbs: verbs(&sections),
            sections,
            status,
            ..Model::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dump::Dump;
    use crate::net::fixtures::*;
    use crate::net::snapshot;
    use serde_json::{json, Value};

    const T: u64 = 1_000_000;

    fn of(batch: Value) -> Snapshot {
        let mut dump = Dump::default();
        dump.apply(batch);
        snapshot(&dump)
    }

    fn tool(batch: Value) -> Tool {
        let mut tool = Tool::default();
        tool.snapshot(Some(of(batch)), T);
        tool
    }

    fn model(tool: &Tool) -> Model {
        tool.model().expect("PipeWire has said something")
    }

    /// The batch with the object `id` changed by `change`.
    fn with(mut batch: Value, id: u64, change: impl FnOnce(&mut Value)) -> Value {
        let objects = batch.as_array_mut().unwrap();
        let object = objects.iter_mut().find(|o| o["id"] == id).unwrap();
        change(object);
        batch
    }

    fn volume(level: f64, muted: bool) -> impl FnOnce(&mut Value) {
        move |node: &mut Value| *node = loud(node.clone(), level, muted)
    }

    fn row<'a>(model: &'a Model, id: &str) -> &'a Row {
        model.row(id).unwrap_or_else(|| panic!("no row {id}"))
    }

    fn titles(model: &Model) -> Vec<Option<&str>> {
        model.sections.iter().map(|s| s.title.as_deref()).collect()
    }

    #[test]
    fn a_step_is_five_or_one_percent_and_up_stops_at_100() {
        assert_eq!(step(0.58, MORE), 0.63);
        assert_eq!(step(0.58, LESS), 0.53);
        assert_eq!(step(0.58, MORE_FINE), 0.59);
        assert_eq!(step(0.58, LESS_FINE), 0.57);
        assert_eq!(step(0.98, MORE), 1.0);
        assert_eq!(step(0.995, MORE_FINE), 1.0);
        assert_eq!(step(1.0, MORE), 1.0);
        assert_eq!(step(1.0, MORE_FINE), 1.0);
        // Past 100%, keys don't go higher, and come down 5% at a time.
        assert_eq!(step(1.2, MORE), 1.2);
        assert_eq!(step(1.2, LESS), 1.15);
        assert_eq!(step(0.03, LESS), 0.0);
        assert_eq!(step(0.0, LESS_FINE), 0.0);
        // A level a hair off its hundredth is stepped from the hundredth.
        assert_eq!(step(0.579_999, MORE), 0.63);
        assert_eq!(step(0.5, "use"), 0.5);
    }

    #[test]
    fn the_desk_is_a_volume_its_outputs_the_microphone_and_the_apps() {
        let m = model(&tool(desk()));
        assert_eq!(m.title, "Sound");
        assert_eq!(
            titles(&m),
            [None, Some("output"), Some("input"), Some("apps")]
        );
        let volume = row(&m, "volume");
        assert_eq!(volume.name, "volume");
        assert_eq!(volume.sub.as_deref(), Some("Speakers"));
        assert!(volume.is_slider() && !volume.muted);
        assert!((volume.level.unwrap() - 0.58).abs() < 0.001);
        assert_eq!(volume.trailing.as_deref(), Some("58%"));

        let outputs: Vec<(&str, Option<&str>, bool)> = m.sections[1]
            .rows
            .iter()
            .map(|r| (r.name.as_str(), r.sub.as_deref(), r.mark))
            .collect();
        assert_eq!(
            outputs,
            [
                ("Speakers", Some("built-in · speakers"), true),
                ("WH-1000XM5", Some("Bluetooth · music (LDAC)"), false),
                (
                    "Built-in Audio Digital Stereo (HDMI)",
                    Some("HDMI · LG 27UL850"),
                    false
                ),
            ]
        );
        assert!(m.sections[1].rows.iter().all(|r| r.verbs == ["use"]));

        // One input: the microphone, and no list of one.
        let mic = row(&m, "mic");
        assert_eq!(
            (mic.name.as_str(), mic.sub.as_deref()),
            ("microphone", Some("Built-in microphone"))
        );
        assert_eq!(mic.tone, None);
        assert_eq!(m.sections[2].rows.len(), 1);

        assert_eq!(m.sections[3].count.as_deref(), Some("2"));
        let firefox = row(&m, "app:Firefox");
        assert_eq!(
            (firefox.name.as_str(), firefox.sub.as_deref()),
            ("Firefox", Some("to Speakers"))
        );
        assert_eq!(row(&m, "app:Spotify").trailing.as_deref(), Some("80%"));

        let verbs: Vec<(&str, &str)> = m
            .verbs
            .iter()
            .map(|v| (v.id.as_str(), v.key.as_str()))
            .collect();
        assert_eq!(
            verbs,
            [
                ("move", "j/k"),
                ("less", "h"),
                ("more", "l"),
                ("less-fine", "H"),
                ("more-fine", "L"),
                ("mute", "m"),
                ("use", "↵"),
                ("close", "esc")
            ]
        );
        assert_eq!(m.status, None);
        assert_eq!(
            m.icon,
            Some(Icon {
                volume: m.row("volume").unwrap().level.unwrap(),
                muted: false,
                status: None
            })
        );
    }

    #[test]
    fn bluetooth_headphones_say_their_mode_and_the_apps_follow_them() {
        let batch = with(desk(), 33, |d| {
            *d = defaults("bluez_output.AC_80_0A.1", "alsa_input.mic")
        });
        let batch = with(batch, 70, |l| *l = link(70, 60, 51));
        let m = model(&tool(batch));
        assert_eq!(row(&m, "volume").sub.as_deref(), Some("WH-1000XM5"));
        assert!(row(&m, "out:bluez_output.AC_80_0A.1").mark);
        assert_eq!(row(&m, "app:Firefox").sub.as_deref(), Some("to WH-1000XM5"));
        // Joining a call: WirePlumber switches it to calls, and the row follows.
        let batch = with(desk(), 51, |n| {
            n["info"]["props"]["api.bluez5.profile"] = json!("headset-head-unit");
            n["info"]["props"]["api.bluez5.codec"] = json!("msbc");
        });
        let m = model(&tool(batch));
        assert_eq!(
            row(&m, "out:bluez_output.AC_80_0A.1").sub.as_deref(),
            Some("Bluetooth · calls (mSBC)")
        );
    }

    #[test]
    fn headphones_in_the_jack_change_the_speakers_row_without_a_click() {
        let mut tool = tool(desk());
        let batch = with(desk(), 40, |c| {
            *c = card(
                40,
                None,
                &[(0, "Output", 1, "analog-output-headphones", "Headphones")],
            );
        });
        tool.snapshot(Some(of(batch)), T + 10);
        let m = model(&tool);
        assert_eq!(
            row(&m, "out:alsa_output.speaker").sub.as_deref(),
            Some("built-in · headphones")
        );
    }

    #[test]
    fn with_nothing_playing_there_is_no_apps_section() {
        let batch = with(desk(), 60, |s| s["info"]["state"] = json!("idle"));
        let batch = with(batch, 61, |s| s["info"]["state"] = json!("paused"));
        let m = model(&tool(batch));
        assert_eq!(titles(&m), [None, Some("output"), Some("input")]);
        assert!(m.rows().all(|r| !r.id.starts_with("app:")));
    }

    #[test]
    fn an_app_with_two_streams_is_one_row_that_moves_both() {
        let mut batch = desk().as_array().unwrap().clone();
        batch.push(running(loud(
            node(
                62,
                "Stream/Output/Audio",
                "firefox-2",
                json!({
            "application.name": "Firefox"}),
            ),
            0.4,
            true,
        )));
        let mut tool = tool(Value::Array(batch));
        let m = model(&tool);
        assert_eq!(m.sections[3].count.as_deref(), Some("2"));
        let firefox = row(&m, "app:Firefox");
        // The first stream's level, and not muted while one of them isn't.
        assert_eq!(firefox.trailing.as_deref(), Some("100%"));
        assert!(!firefox.muted);
        let calls = tool.set("app:Firefox", 0.5, T);
        assert_eq!(
            calls,
            [
                Call::Volume {
                    node: 60,
                    level: 0.5
                },
                Call::Volume {
                    node: 62,
                    level: 0.5
                },
                Call::Mute {
                    node: 62,
                    on: false
                }
            ]
        );
        assert_eq!(
            tool.act(Some("app:Firefox"), MUTE, T),
            [
                Call::Mute { node: 60, on: true },
                Call::Mute { node: 62, on: true }
            ]
        );
    }

    #[test]
    fn recording_shows_under_the_microphone_and_not_on_the_icon() {
        let mut batch = desk().as_array().unwrap().clone();
        batch.extend([
            node(
                100,
                "Stream/Input/Audio",
                "zoom",
                json!({"application.name": "Zoom"}),
            ),
            link(101, 53, 100),
        ]);
        let m = model(&tool(Value::Array(batch.clone())));
        let mic = row(&m, "mic");
        assert_eq!(mic.sub.as_deref(), Some("Zoom is recording"));
        assert_eq!(mic.tone, Some(Tone::Attention));
        assert_eq!(m.icon.unwrap().status, None);
        // A screen recorder too, from the speakers' monitor.
        batch.extend([
            node(
                102,
                "Stream/Input/Audio",
                "obs",
                json!({"application.name": "OBS"}),
            ),
            link(103, 50, 102),
        ]);
        let m = model(&tool(Value::Array(batch.clone())));
        assert_eq!(
            row(&m, "mic").sub.as_deref(),
            Some("Zoom and OBS are recording")
        );
        batch.extend([
            node(
                104,
                "Stream/Input/Audio",
                "arecord",
                json!({"application.name": "arecord"}),
            ),
            link(105, 53, 104),
        ]);
        let m = model(&tool(Value::Array(batch)));
        assert_eq!(
            row(&m, "mic").sub.as_deref(),
            Some("Zoom and 2 others are recording")
        );
    }

    #[test]
    fn several_inputs_are_listed_under_the_microphone_with_the_default_marked() {
        let mut batch = desk().as_array().unwrap().clone();
        batch.push(loud(
            node(
                54,
                "Audio/Source",
                "bluez_input.AC_80_0A.0",
                json!({
            "node.description": "WH-1000XM5", "api.bluez5.address": "AC:80",
            "api.bluez5.profile": "headset-head-unit", "api.bluez5.codec": "msbc"}),
            ),
            0.8,
            false,
        ));
        let mut tool = tool(Value::Array(batch));
        let m = model(&tool);
        let ids: Vec<&str> = m.sections[2].rows.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            ["mic", "in:alsa_input.mic", "in:bluez_input.AC_80_0A.0"]
        );
        assert!(row(&m, "in:alsa_input.mic").mark);
        assert_eq!(
            row(&m, "in:bluez_input.AC_80_0A.0").sub.as_deref(),
            Some("Bluetooth · calls (mSBC)")
        );
        assert_eq!(
            tool.act(Some("in:bluez_input.AC_80_0A.0"), USE, T),
            [Call::Default { node: 54 }]
        );
        // An input made the default says nothing of where the sound is.
        assert_eq!(model(&tool).status, None);
    }

    #[test]
    fn with_only_the_dummy_output_there_is_no_volume_and_the_drawer_says_so() {
        let batch = json!([
            node(
                90,
                "Audio/Sink",
                "auto_null",
                json!({"node.description": "Dummy Output"})
            ),
            loud(
                node(
                    53,
                    "Audio/Source",
                    "alsa_input.mic",
                    json!({"node.description": "Mic"})
                ),
                0.7,
                false
            ),
            running(loud(
                node(
                    60,
                    "Stream/Output/Audio",
                    "firefox",
                    json!({"application.name": "Firefox"})
                ),
                1.0,
                false
            )),
            defaults("auto_null", "alsa_input.mic"),
        ]);
        let m = model(&tool(batch));
        assert!(m.row("volume").is_none() && m.row("auto_null").is_none());
        // Inputs and apps still show.
        assert_eq!(titles(&m), [Some("input"), Some("apps")]);
        assert_eq!(row(&m, "app:Firefox").sub, None);
        let status = m.status.unwrap();
        assert_eq!(
            (status.text.as_str(), status.tone),
            ("no output device", Some(Tone::Attention))
        );
        assert_eq!(
            m.icon,
            Some(Icon {
                volume: 0.0,
                muted: true,
                status: None
            })
        );
    }

    #[test]
    fn without_pipewire_there_is_nothing_and_it_says_why() {
        let mut tool = Tool::default();
        // Nothing to say before PipeWire has been asked.
        assert_eq!(tool.model(), None);
        assert_eq!(tool.news(T), None);
        tool.snapshot(None, T);
        let m = model(&tool);
        assert_eq!(m.absent.as_deref(), Some("PipeWire isn't running"));
        assert!(!m.unlisted && m.icon.is_none() && m.sections.is_empty());
        // Started again, it is back with no restart.
        tool.snapshot(Some(of(desk())), T);
        assert!(model(&tool).absent.is_none());
        tool.missing();
        let m = model(&tool);
        assert_eq!(m.absent.as_deref(), Some("PipeWire isn't installed"));
        assert!(m.unlisted);
    }

    #[test]
    fn a_device_named_like_another_row_is_still_only_itself() {
        // A client can call its sink anything, even `volume`.
        let mut batch = desk().as_array().unwrap().clone();
        for (id, name) in [(55, "volume"), (56, "mic"), (57, "app:Firefox")] {
            batch.push(loud(node(id, "Audio/Sink", name, json!({})), 0.2, false));
        }
        let mut tool = tool(Value::Array(batch));
        let m = model(&tool);
        let ids: Vec<&str> = m.rows().map(|r| r.id.as_str()).collect();
        let unique: std::collections::BTreeSet<&str> = ids.iter().copied().collect();
        assert_eq!(unique.len(), ids.len(), "{ids:?}");
        // The volume row is still the default output, and the sink is a
        // row of its own to use.
        assert_eq!(row(&m, "volume").sub.as_deref(), Some("Speakers"));
        assert_eq!(row(&m, "out:volume").verbs, ["use"]);
        assert_eq!(
            tool.act(Some("volume"), MORE, T),
            [Call::Volume {
                node: 50,
                level: 0.63
            }]
        );
        assert_eq!(
            tool.act(Some("out:volume"), USE, T),
            [Call::Default { node: 55 }]
        );
        // And a bare node name is no row.
        assert!(tool.act(Some("alsa_output.speaker"), USE, T).is_empty());
    }

    #[test]
    fn names_are_plain_text_cut_to_40() {
        let long = format!("Firefox\u{1b}[31m {}", "very ".repeat(20));
        let batch = with(desk(), 60, |s| {
            s["info"]["props"]["application.name"] = json!(long)
        });
        let m = model(&tool(batch));
        let app = m.sections[3]
            .rows
            .iter()
            .find(|r| r.name.starts_with("Firefox"))
            .unwrap();
        assert!(app.name.chars().count() <= 40, "{}", app.name);
        assert!(!app.name.chars().any(char::is_control));
    }

    #[test]
    fn a_step_unmutes_stops_at_100_and_is_shown_before_pipewire_says_it() {
        let mut tool = tool(desk());
        assert_eq!(
            tool.act(Some("volume"), MORE, T),
            [Call::Volume {
                node: 50,
                level: 0.63
            }]
        );
        // Shown at once, and a second press steps from there.
        assert_eq!(
            row(&model(&tool), "volume").trailing.as_deref(),
            Some("63%")
        );
        assert_eq!(
            tool.act(Some("volume"), MORE, T + 20),
            [Call::Volume {
                node: 50,
                level: 0.68
            }]
        );
        // PipeWire says something else in between: the level asked for stands.
        tool.snapshot(Some(of(desk())), T + 30);
        assert_eq!(
            row(&model(&tool), "volume").trailing.as_deref(),
            Some("68%")
        );
        // And once it says the same, it is what PipeWire says again.
        tool.snapshot(Some(of(with(desk(), 50, volume(0.68, false)))), T + 40);
        assert!(tool.wanted.is_empty());
        // A level never taken goes back to what PipeWire says, in time.
        tool.act(Some("volume"), LESS, T + 50);
        assert_eq!(
            row(&model(&tool), "volume").trailing.as_deref(),
            Some("63%")
        );
        assert_eq!(tool.deadline(), Some(T + 50 + WANTED));
        tool.tick(T + 50 + WANTED);
        assert_eq!(
            row(&model(&tool), "volume").trailing.as_deref(),
            Some("68%")
        );

        // Muted, a step unmutes; at 100% it only unmutes, and says why.
        let mut tool = self::tool(with(desk(), 50, volume(1.0, true)));
        let m = model(&tool);
        assert_eq!(row(&m, "volume").trailing.as_deref(), Some("muted"));
        assert!(m.icon.unwrap().muted);
        assert_eq!(
            tool.act(Some("volume"), MORE, T),
            [Call::Mute {
                node: 50,
                on: false
            }]
        );
        let m = model(&tool);
        assert_eq!(m.status.as_ref().unwrap().text, "keys stop at 100%");
        assert!(!row(&m, "volume").muted);
        assert_eq!(tool.act(Some("volume"), MORE_FINE, T), Vec::<Call>::new());
        assert_eq!(
            tool.act(Some("volume"), LESS_FINE, T),
            [Call::Volume {
                node: 50,
                level: 0.99
            }]
        );
    }

    #[test]
    fn another_app_s_120_percent_is_amber_and_h_brings_it_to_115() {
        let mut tool = tool(with(desk(), 50, volume(1.2, false)));
        let m = model(&tool);
        assert_eq!(m.icon.unwrap().status, Some(Tone::Attention));
        assert_eq!(row(&m, "volume").trailing.as_deref(), Some("120%"));
        // No status text for it.
        assert_eq!(m.status, None);
        assert!(tool.act(Some("volume"), MORE, T).is_empty());
        assert_eq!(
            tool.act(Some("volume"), LESS, T),
            [Call::Volume {
                node: 50,
                level: 1.15
            }]
        );
        assert_eq!(model(&tool).icon.unwrap().status, Some(Tone::Attention));
    }

    #[test]
    fn m_mutes_and_unmutes_the_output_the_microphone_or_an_app() {
        let mut tool = tool(desk());
        assert_eq!(
            tool.act(Some("volume"), MUTE, T),
            [Call::Mute { node: 50, on: true }]
        );
        assert!(row(&model(&tool), "volume").muted);
        assert_eq!(
            tool.act(Some("volume"), MUTE, T),
            [Call::Mute {
                node: 50,
                on: false
            }]
        );
        assert_eq!(
            tool.act(Some("mic"), MUTE, T),
            [Call::Mute { node: 53, on: true }]
        );
        assert_eq!(
            tool.act(Some("app:Spotify"), MUTE, T),
            [Call::Mute { node: 61, on: true }]
        );
        // What isn't a slider has nothing to mute, and nothing is a row it isn't.
        assert!(tool
            .act(Some("out:alsa_output.speaker"), MUTE, T)
            .is_empty());
        assert!(tool.act(Some("app:Nobody"), MORE, T).is_empty());
        assert!(tool.act(None, MORE, T).is_empty());
    }

    #[test]
    fn enter_on_an_output_makes_it_the_default() {
        let mut tool = tool(desk());
        assert_eq!(
            tool.act(Some("out:bluez_output.AC_80_0A.1"), USE, T),
            [Call::Default { node: 51 }]
        );
        assert_eq!(model(&tool).status.unwrap().text, "sound is on WH-1000XM5");
        tool.tick(T + LAPSE);
        assert_eq!(model(&tool).status, None);
    }

    #[test]
    fn a_drag_sets_the_level_from_0_to_100_and_unmutes() {
        let mut tool = tool(with(desk(), 53, volume(0.7, true)));
        assert_eq!(
            tool.set("mic", 0.333, T),
            [
                Call::Volume {
                    node: 53,
                    level: 0.33
                },
                Call::Mute {
                    node: 53,
                    on: false
                }
            ]
        );
        assert_eq!(
            tool.set("volume", 1.5, T),
            [Call::Volume {
                node: 50,
                level: 1.0
            }]
        );
        assert_eq!(
            tool.set("volume", -1.0, T),
            [Call::Volume {
                node: 50,
                level: 0.0
            }]
        );
        assert!(tool.set("out:alsa_output.speaker", 0.5, T).is_empty());
    }

    #[test]
    fn the_default_output_going_says_where_the_sound_went() {
        let bt = with(desk(), 33, |d| {
            *d = defaults("bluez_output.AC_80_0A.1", "alsa_input.mic")
        });
        let mut tool = tool(bt.clone());
        // The headphones walk away, and WirePlumber says the speakers next.
        let gone: Vec<Value> = bt
            .as_array()
            .unwrap()
            .iter()
            .filter(|o| o["id"] != 51)
            .cloned()
            .collect();
        let mut fallback = Value::Array(gone.clone());
        fallback = with(fallback, 33, |d| {
            *d = defaults("alsa_output.speaker", "alsa_input.mic")
        });
        tool.snapshot(Some(of(fallback.clone())), T);
        let status = model(&tool).status.unwrap();
        assert_eq!(status.text, "WH-1000XM5 went away. Sound is on Speakers.");
        assert_eq!(status.tone, None);

        // When the default moves a moment after, the line waits for it.
        let mut tool = self::tool(bt);
        tool.snapshot(Some(of(Value::Array(gone))), T);
        assert_eq!(model(&tool).status.unwrap().text, "WH-1000XM5 went away.");
        tool.snapshot(Some(of(fallback.clone())), T + 100);
        assert_eq!(
            model(&tool).status.unwrap().text,
            "WH-1000XM5 went away. Sound is on Speakers."
        );
        // An output that isn't the default comes and goes unsaid.
        let mut tool = self::tool(desk());
        tool.snapshot(Some(of(fallback)), T);
        assert_eq!(model(&tool).status, None);
    }

    #[test]
    fn a_change_that_came_to_nothing_is_red_on_the_icon_and_said() {
        let mut tool = tool(desk());
        let calls = tool.act(Some("volume"), MORE, T);
        tool.event(Event::Failed(calls[0].clone()), T);
        let m = model(&tool);
        assert_eq!(m.icon.unwrap().status, Some(Tone::Failed));
        let status = m.status.clone().unwrap();
        assert_eq!(
            (status.text.as_str(), status.tone),
            ("couldn't change the volume", Some(Tone::Failed))
        );
        // What PipeWire says is shown again.
        assert_eq!(row(&m, "volume").trailing.as_deref(), Some("58%"));
        // The next key clears it.
        tool.act(Some("volume"), LESS, T);
        assert_eq!(model(&tool).icon.unwrap().status, None);
    }

    #[test]
    fn the_shells_are_sent_a_model_at_most_every_50_ms_and_the_last_one() {
        let mut tool = tool(desk());
        assert!(tool.news(T).is_some());
        // Nothing new is no news.
        assert_eq!(tool.news(T + 10), None);
        assert_eq!(tool.deadline(), None);
        tool.act(Some("volume"), MORE, T + 10);
        assert_eq!(tool.news(T + 10), None);
        tool.act(Some("volume"), MORE, T + 20);
        assert_eq!(tool.news(T + 20), None);
        assert_eq!(tool.deadline(), Some(T + 50));
        let sent = tool.news(T + 50).unwrap();
        assert_eq!(row(&sent, "volume").trailing.as_deref(), Some("68%"));
        assert_eq!(tool.news(T + 60), None);
    }

    #[test]
    fn a_volume_waiting_to_be_set_is_replaced_by_the_next() {
        let mut pending = VecDeque::new();
        queue(
            &mut pending,
            Call::Volume {
                node: 50,
                level: 0.4,
            },
        );
        queue(
            &mut pending,
            Call::Mute {
                node: 50,
                on: false,
            },
        );
        queue(
            &mut pending,
            Call::Volume {
                node: 53,
                level: 0.2,
            },
        );
        queue(
            &mut pending,
            Call::Volume {
                node: 50,
                level: 0.45,
            },
        );
        queue(
            &mut pending,
            Call::Volume {
                node: 50,
                level: 0.5,
            },
        );
        queue(&mut pending, Call::Default { node: 51 });
        assert_eq!(
            Vec::from(pending),
            [
                Call::Volume {
                    node: 50,
                    level: 0.5
                },
                Call::Mute {
                    node: 50,
                    on: false
                },
                Call::Volume {
                    node: 53,
                    level: 0.2
                },
                Call::Default { node: 51 }
            ]
        );
    }
}
