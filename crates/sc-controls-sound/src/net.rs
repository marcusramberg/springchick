//! What PipeWire says, read out of pw-dump's objects: the outputs and
//! inputs, which is the default of each, the apps playing and who is
//! recording.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::dump::Dump;

const NODE: &str = "PipeWire:Interface:Node";
const LINK: &str = "PipeWire:Interface:Link";
const METADATA: &str = "PipeWire:Interface:Metadata";

/// WirePlumber's stand-in when there is no output at all.
const DUMMY: &str = "auto_null";

/// What PipeWire has, as the drawer shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// Every real output, in the order PipeWire made them.
    pub sinks: Vec<Device>,
    pub sources: Vec<Device>,
    /// `default.audio.sink` and `.source`, by node name.
    pub default_sink: Option<String>,
    pub default_source: Option<String>,
    /// Every stream playing to an output, by app.
    pub streams: Vec<Stream>,
    /// The apps capturing from an input or an output, by name.
    pub recording: Vec<String>,
}

impl Snapshot {
    /// The default output, when it is one of the real ones.
    pub fn sink(&self) -> Option<&Device> {
        let name = self.default_sink.as_deref()?;
        self.sinks.iter().find(|d| d.name == name)
    }

    pub fn source(&self) -> Option<&Device> {
        let name = self.default_source.as_deref()?;
        self.sources.iter().find(|d| d.name == name)
    }
}

/// An output or an input.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// PipeWire's id, which `wpctl` takes.
    pub id: u32,
    /// `node.name`, which stays the same from one start to the next.
    pub name: String,
    /// `node.description`: what the drawer calls it.
    pub label: String,
    /// On the cubic scale: 1 is 100%.
    pub volume: f32,
    pub muted: bool,
    pub place: Place,
}

/// Where a device's sound comes out or goes in.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    /// Part of the computer, through the route that is active:
    /// `speakers`, `headphones`.
    BuiltIn(Option<String>),
    Bluetooth {
        mode: Option<Mode>,
        /// `LDAC`, `mSBC`.
        codec: Option<String>,
    },
    /// A display's speakers: `HDMI` or `DisplayPort`, and the display's
    /// name.
    Display {
        port: &'static str,
        name: Option<String>,
    },
    Usb,
    /// A filter, a null sink: nothing you can hold.
    Virtual,
}

/// A Bluetooth headset's two modes, which WirePlumber switches between.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// A2DP: good sound, no microphone.
    Music,
    /// HFP or HSP: a microphone, and narrow sound.
    Calls,
}

/// An app's stream to an output.
#[derive(Clone, Debug, PartialEq)]
pub struct Stream {
    pub id: u32,
    /// `application.name`, or what the stream calls itself.
    pub app: String,
    pub volume: f32,
    pub muted: bool,
    /// The output it is linked to, by id.
    pub sink: Option<u32>,
}

fn props(object: &Value) -> &Value {
    &object["info"]["props"]
}

fn text<'a>(props: &'a Value, key: &str) -> Option<&'a str> {
    props.get(key)?.as_str().filter(|s| !s.is_empty())
}

/// A property as a number, written either way.
fn number(props: &Value, key: &str) -> Option<u64> {
    let value = props.get(key)?;
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
}

/// The volume and mute as WirePlumber's mixer has them: the channels'
/// average, on the cubic scale.
fn volume(node: &Value) -> (f32, bool) {
    let params = node["info"]["params"]["Props"].as_array();
    let props = params.and_then(|p| p.iter().find(|p| p.get("channelVolumes").is_some()));
    let Some(props) = props else {
        return (1.0, false);
    };
    let channels: Vec<f64> = props["channelVolumes"]
        .as_array()
        .map(|v| v.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    let linear = match channels.len() {
        0 => props["volume"].as_f64().unwrap_or(1.0),
        n => channels.iter().sum::<f64>() / n as f64,
    };
    let muted = props["mute"].as_bool().unwrap_or(false);
    (linear.max(0.0).cbrt() as f32, muted)
}

/// A Bluetooth codec's own spelling.
fn codec(name: &str) -> String {
    match name {
        "msbc" => "mSBC".into(),
        "sbc_xq" => "SBC-XQ".into(),
        "aptx" => "aptX".into(),
        "aptx_hd" => "aptX HD".into(),
        "aptx_ll" | "aptx_ll_duplex" => "aptX LL".into(),
        other => other.to_uppercase().replace('_', "-"),
    }
}

/// Where `node`'s sound goes, from its device and the route it is on.
fn place(dump: &Dump, node: &Value, input: bool) -> Place {
    let props = props(node);
    let device = number(props, "device.id").and_then(|id| dump.get(id));
    let device_props = device.map(|d| &d["info"]["props"]).unwrap_or(&Value::Null);
    let api = text(device_props, "device.api").or(text(props, "device.api"));
    let bluez = api == Some("bluez5") || text(props, "api.bluez5.address").is_some();
    if bluez {
        let profile = text(props, "api.bluez5.profile").unwrap_or("");
        let mode = if profile.starts_with("a2dp") || profile.starts_with("bap") {
            Some(Mode::Music)
        } else if ["headset", "hfp", "hsp"]
            .iter()
            .any(|p| profile.contains(p))
        {
            Some(Mode::Calls)
        } else {
            None
        };
        return Place::Bluetooth {
            mode,
            codec: text(props, "api.bluez5.codec").map(codec),
        };
    }
    let Some(device) = device else {
        return Place::Virtual;
    };
    // The route this node is on: its card's profile device, one way.
    let direction = if input { "Input" } else { "Output" };
    let at = number(props, "card.profile.device");
    let routes = device["info"]["params"]["Route"].as_array();
    let route = routes.and_then(|routes| {
        let ours =
            |r: &&Value| r["direction"].as_str() == Some(direction) && r["device"].as_u64() == at;
        routes.iter().find(ours).or_else(|| {
            routes
                .iter()
                .find(|r| r["direction"].as_str() == Some(direction))
        })
    });
    let said = |key: &str| route.and_then(|r| r[key].as_str()).unwrap_or("");
    let route_text = format!("{} {}", said("name"), said("description")).to_lowercase();
    if route_text.contains("hdmi") || route_text.contains("displayport") {
        let port = match (
            route_text.contains("hdmi"),
            route_text.contains("displayport"),
        ) {
            (false, true) => "DisplayPort",
            _ => "HDMI",
        };
        // ALSA names the display from its EDID in the node's nick.
        let nick = text(props, "node.nick").filter(|n| !n.to_lowercase().contains("hdmi"));
        return Place::Display {
            port,
            name: nick.map(String::from),
        };
    }
    if text(device_props, "device.bus") == Some("usb") {
        return Place::Usb;
    }
    let route = match route_text.as_str() {
        r if r.contains("headphone") => Some("headphones".to_string()),
        r if r.contains("headset") => Some("headset".into()),
        r if r.contains("speaker") => Some("speakers".into()),
        r if r.contains("mic") => Some("microphone".into()),
        r if r.contains("line") => Some("line".into()),
        _ => route
            .and_then(|r| r["description"].as_str())
            .map(str::to_lowercase),
    };
    Place::BuiltIn(route)
}

/// What an app calls itself, from its stream.
fn app(props: &Value) -> Option<String> {
    let name = text(props, "application.name")
        .or(text(props, "node.description"))
        .or(text(props, "node.name"))?;
    Some(name.to_string())
}

/// The default `sink` or `source`, by name: the one WirePlumber picked, or
/// with none picked, the one the user chose.
fn default(dump: &Dump, kind: &str) -> Option<String> {
    let defaults = dump.objects().find(|o| {
        o["type"].as_str() == Some(METADATA)
            && o["props"]["metadata.name"].as_str() == Some("default")
    })?;
    let entries = defaults["metadata"].as_array()?;
    let key = |key: String| entries.iter().find(|e| e["key"].as_str() == Some(&key));
    let entry = key(format!("default.audio.{kind}"))
        .or_else(|| key(format!("default.configured.audio.{kind}")))?;
    let value = &entry["value"];
    // Older WirePlumbers wrote the JSON as a string.
    let value = match value.as_str() {
        Some(json) => serde_json::from_str(json).unwrap_or(Value::Null),
        None => value.clone(),
    };
    value["name"].as_str().map(String::from)
}

/// Everything the drawer shows, from pw-dump's objects.
pub fn snapshot(dump: &Dump) -> Snapshot {
    let class_of = |o: &Value| text(props(o), "media.class").unwrap_or("").to_string();
    let nodes: BTreeMap<u32, &Value> = dump
        .objects()
        .filter(|o| o["type"].as_str() == Some(NODE))
        .filter_map(|o| Some((o["id"].as_u64()? as u32, o)))
        .collect();
    // Who feeds whom.
    let links: Vec<(u32, u32)> = dump
        .objects()
        .filter(|o| o["type"].as_str() == Some(LINK))
        .filter_map(|o| {
            let info = &o["info"];
            let from = info["output-node-id"].as_u64()? as u32;
            let to = info["input-node-id"].as_u64()? as u32;
            Some((from, to))
        })
        .collect();
    let device = |id: u32, node: &Value, input: bool| {
        let props = props(node);
        let name = text(props, "node.name")?.to_string();
        let (volume, muted) = volume(node);
        Some(Device {
            id,
            label: text(props, "node.description").unwrap_or(&name).to_string(),
            name,
            volume,
            muted,
            place: place(dump, node, input),
        })
    };
    let mut snapshot = Snapshot {
        default_sink: default(dump, "sink").filter(|n| n != DUMMY),
        default_source: default(dump, "source"),
        ..Snapshot::default()
    };
    for (&id, node) in &nodes {
        let props = props(node);
        let class = class_of(node);
        // A filter's own streams are its insides, not an app.
        let filter = props.get("node.link-group").is_some();
        match class.as_str() {
            "Audio/Sink" if text(props, "node.name") != Some(DUMMY) => {
                snapshot.sinks.extend(device(id, node, false));
            }
            "Audio/Source" | "Audio/Source/Virtual" => {
                snapshot.sources.extend(device(id, node, true));
            }
            "Stream/Output/Audio" if !filter && node["info"]["state"] == "running" => {
                let (volume, muted) = volume(node);
                let sink = links
                    .iter()
                    .filter(|(from, _)| *from == id)
                    .map(|(_, to)| *to)
                    .find(|to| nodes.get(to).is_some_and(|n| class_of(n) == "Audio/Sink"));
                snapshot.streams.extend(app(props).map(|app| Stream {
                    id,
                    app,
                    volume,
                    muted,
                    sink,
                }));
            }
            // Recording is what is linked, not what an app says: from an
            // input, or from an output's monitor, as screen recorders do.
            "Stream/Input/Audio" if !filter => {
                let fed = links.iter().any(|&(from, to)| {
                    to == id
                        && nodes.get(&from).is_some_and(|n| {
                            let class = class_of(n);
                            class.starts_with("Audio/Source") || class == "Audio/Sink"
                        })
                });
                if let Some(app) = app(props).filter(|_| fed) {
                    if !snapshot.recording.contains(&app) {
                        snapshot.recording.push(app);
                    }
                }
            }
            _ => {}
        }
    }
    snapshot
}

#[cfg(test)]
pub(crate) mod fixtures {
    use serde_json::{json, Value};

    /// A node as pw-dump writes one, with what the tool reads of it.
    pub fn node(id: u32, class: &str, name: &str, extra: Value) -> Value {
        let mut props = json!({"media.class": class, "node.name": name});
        if let (Some(props), Some(extra)) = (props.as_object_mut(), extra.as_object()) {
            props.extend(extra.clone());
        }
        json!({
            "id": id,
            "type": "PipeWire:Interface:Node",
            "info": {"state": "suspended", "props": props, "params": {}}
        })
    }

    /// The same, with a volume on the cubic scale and its mute.
    pub fn loud(mut node: Value, volume: f64, muted: bool) -> Value {
        let linear = volume.powi(3);
        node["info"]["params"]["Props"] = json!([
            {"volume": 1.0, "mute": muted, "channelVolumes": [linear, linear]},
            {"params": []}
        ]);
        node
    }

    pub fn running(mut node: Value) -> Value {
        node["info"]["state"] = json!("running");
        node
    }

    pub fn link(id: u32, from: u32, to: u32) -> Value {
        json!({"id": id, "type": "PipeWire:Interface:Link",
               "info": {"output-node-id": from, "input-node-id": to, "state": "active"}})
    }

    pub fn defaults(sink: &str, source: &str) -> Value {
        json!({"id": 33, "type": "PipeWire:Interface:Metadata",
        "props": {"metadata.name": "default"},
        "metadata": [
            {"subject": 0, "key": "default.audio.sink", "type": "Spa:String:JSON", "value": {"name": sink}},
            {"subject": 0, "key": "default.audio.source", "type": "Spa:String:JSON", "value": {"name": source}},
            {"subject": 0, "key": "default.configured.audio.sink", "type": "Spa:String:JSON", "value": {"name": "elsewhere"}}
        ]})
    }

    /// An ALSA card with its routes: `(index, direction, device, name,
    /// description)`.
    pub fn card(id: u32, bus: Option<&str>, routes: &[(u32, &str, u32, &str, &str)]) -> Value {
        let routes: Vec<Value> = routes
            .iter()
            .map(|(index, direction, device, name, description)| {
                json!({"index": index, "direction": direction, "device": device,
                       "name": name, "description": description})
            })
            .collect();
        let mut props = json!({"device.api": "alsa", "device.name": format!("alsa_card.{id}")});
        if let Some(bus) = bus {
            props["device.bus"] = json!(bus);
        }
        json!({"id": id, "type": "PipeWire:Interface:Device",
               "info": {"props": props, "params": {"Route": routes}}})
    }

    /// The Sound spec's desk: speakers on the built-in card, Bluetooth
    /// headphones, a display, a microphone, Firefox and Spotify playing.
    pub fn desk() -> Value {
        let alsa = |id: u32, class: &str, name: &str, description: &str, device: u32, at: u32| {
            node(
                id,
                class,
                name,
                json!({"node.description": description, "device.id": device,
                       "card.profile.device": at, "node.nick": description}),
            )
        };
        json!([
            card(40, None, &[
                (0, "Output", 1, "analog-output-speaker", "Speakers"),
                (1, "Input", 2, "analog-input-mic", "Microphone"),
            ]),
            card(41, None, &[(0, "Output", 3, "hdmi-output-0", "HDMI / DisplayPort")]),
            {"id": 42, "type": "PipeWire:Interface:Device",
             "info": {"props": {"device.api": "bluez5", "device.description": "WH-1000XM5"}, "params": {}}},
            loud(alsa(50, "Audio/Sink", "alsa_output.speaker", "Speakers", 40, 1), 0.58, false),
            loud(node(51, "Audio/Sink", "bluez_output.AC_80_0A.1", json!({
                "node.description": "WH-1000XM5", "device.id": 42,
                "api.bluez5.profile": "a2dp-sink", "api.bluez5.codec": "ldac"})), 0.45, false),
            loud(node(52, "Audio/Sink", "alsa_output.hdmi", json!({
                "node.description": "Built-in Audio Digital Stereo (HDMI)", "device.id": 41,
                "card.profile.device": 3, "node.nick": "LG 27UL850"})), 1.0, false),
            loud(alsa(53, "Audio/Source", "alsa_input.mic", "Built-in microphone", 40, 2), 0.7, false),
            running(loud(node(60, "Stream/Output/Audio", "firefox", json!({
                "application.name": "Firefox"})), 1.0, false)),
            running(loud(node(61, "Stream/Output/Audio", "spotify", json!({
                "application.name": "Spotify"})), 0.8, false)),
            link(70, 60, 50),
            link(71, 61, 50),
            defaults("alsa_output.speaker", "alsa_input.mic"),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;
    use serde_json::json;

    fn of(batch: Value) -> Snapshot {
        let mut dump = Dump::default();
        dump.apply(batch);
        snapshot(&dump)
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.0001
    }

    #[test]
    fn the_desk_has_its_outputs_input_and_apps() {
        let desk = of(desk());
        let names: Vec<&str> = desk.sinks.iter().map(|d| d.label.as_str()).collect();
        assert_eq!(
            names,
            [
                "Speakers",
                "WH-1000XM5",
                "Built-in Audio Digital Stereo (HDMI)"
            ]
        );
        assert_eq!(desk.sink().unwrap().name, "alsa_output.speaker");
        assert_eq!(desk.source().unwrap().label, "Built-in microphone");
        // On the cubic scale, as wpctl has it.
        assert!(near(desk.sinks[0].volume, 0.58));
        assert!(near(desk.sinks[1].volume, 0.45));
        let apps: Vec<(&str, Option<u32>)> = desk
            .streams
            .iter()
            .map(|s| (s.app.as_str(), s.sink))
            .collect();
        assert_eq!(apps, [("Firefox", Some(50)), ("Spotify", Some(50))]);
        assert!(desk.recording.is_empty());
    }

    #[test]
    fn a_device_says_where_its_sound_goes() {
        let here = of(desk());
        assert_eq!(here.sinks[0].place, Place::BuiltIn(Some("speakers".into())));
        assert_eq!(
            here.sinks[1].place,
            Place::Bluetooth {
                mode: Some(Mode::Music),
                codec: Some("LDAC".into())
            }
        );
        assert_eq!(
            here.sinks[2].place,
            Place::Display {
                port: "HDMI",
                name: Some("LG 27UL850".into())
            }
        );
        assert_eq!(
            here.sources[0].place,
            Place::BuiltIn(Some("microphone".into()))
        );
        // Headphones in the jack: the card's route changes, and the row with it.
        let mut batch = desk();
        batch[0] = card(
            40,
            None,
            &[(0, "Output", 1, "analog-output-headphones", "Headphones")],
        );
        assert_eq!(
            of(batch).sinks[0].place,
            Place::BuiltIn(Some("headphones".into()))
        );
        // A headset in calls, and a USB card, and a null sink.
        let calls = node(
            80,
            "Audio/Sink",
            "bluez_output.x.1",
            json!({
            "api.bluez5.address": "AC:80", "api.bluez5.profile": "headset-head-unit",
            "api.bluez5.codec": "msbc"}),
        );
        let usb = node(81, "Audio/Sink", "usb", json!({"device.id": 82}));
        let bare = node(83, "Audio/Sink", "null", json!({}));
        let places: Vec<Place> = of(json!([calls, usb, card(82, Some("usb"), &[]), bare]))
            .sinks
            .into_iter()
            .map(|d| d.place)
            .collect();
        assert_eq!(
            places,
            [
                Place::Bluetooth {
                    mode: Some(Mode::Calls),
                    codec: Some("mSBC".into())
                },
                Place::Usb,
                Place::Virtual
            ]
        );
    }

    #[test]
    fn the_dummy_output_is_no_output() {
        let batch = json!([
            node(
                90,
                "Audio/Sink",
                "auto_null",
                json!({"node.description": "Dummy Output"})
            ),
            defaults("auto_null", "none"),
        ]);
        let snapshot = of(batch);
        assert!(snapshot.sinks.is_empty());
        assert_eq!(snapshot.default_sink, None);
        assert_eq!(snapshot.sink(), None);
        // A default that names nothing there is none either.
        assert_eq!(snapshot.source(), None);
    }

    #[test]
    fn an_app_plays_only_while_its_stream_runs_and_a_filter_is_no_app() {
        let mut batch = desk();
        // Spotify paused, and a filter's own stream.
        batch[8]["info"]["state"] = json!("idle");
        let filter = running(node(
            62,
            "Stream/Output/Audio",
            "effect_output",
            json!({
            "node.link-group": "filter-chain-1", "application.name": "pipewire"}),
        ));
        batch.as_array_mut().unwrap().push(filter);
        let apps: Vec<String> = of(batch).streams.into_iter().map(|s| s.app).collect();
        assert_eq!(apps, ["Firefox"]);
    }

    #[test]
    fn recording_is_a_capture_linked_to_an_input_or_an_output_s_monitor() {
        let capture = |id: u32, app: &str| {
            node(
                id,
                "Stream/Input/Audio",
                app,
                json!({"application.name": app}),
            )
        };
        let mut batch = desk().as_array().unwrap().clone();
        batch.extend([
            capture(100, "Zoom"),
            link(101, 53, 100),
            // A screen recorder, from the speakers' monitor.
            capture(102, "OBS"),
            link(103, 50, 102),
            // One that says it records but is linked to nothing.
            capture(104, "Liar"),
            // A filter's capture is its insides.
            node(
                105,
                "Stream/Input/Audio",
                "echo",
                json!({"node.link-group": "ec", "application.name": "ec"}),
            ),
            link(106, 53, 105),
            // Zoom again, with a second stream.
            capture(107, "Zoom"),
            link(108, 53, 107),
        ]);
        assert_eq!(of(Value::Array(batch)).recording, ["Zoom", "OBS"]);
    }

    #[test]
    fn a_default_written_as_a_string_is_read_too() {
        let mut batch = desk();
        batch[11]["metadata"][0]["value"] = json!("{\"name\": \"bluez_output.AC_80_0A.1\"}");
        assert_eq!(of(batch).sink().unwrap().label, "WH-1000XM5");
    }

    #[test]
    fn with_no_default_picked_the_one_chosen_is_the_default() {
        let mut batch = desk();
        let chosen = json!({"subject": 0, "key": "default.configured.audio.sink",
                            "value": {"name": "alsa_output.hdmi"}});
        batch[11]["metadata"] = json!([chosen]);
        let snapshot = of(batch);
        assert_eq!(snapshot.default_sink.as_deref(), Some("alsa_output.hdmi"));
        assert_eq!(snapshot.default_source, None);
    }

    #[test]
    fn a_volume_is_the_channels_average_on_the_cubic_scale() {
        let mut lopsided = node(1, "Audio/Sink", "a", json!({}));
        lopsided["info"]["params"]["Props"] =
            json!([{"mute": true, "channelVolumes": [0.0, 0.25]}]);
        let (volume, muted) = super::volume(&lopsided);
        assert!(near(volume, 0.5) && muted);
        // Past 100%, as another app may set it.
        let (volume, _) = super::volume(&loud(node(2, "Audio/Sink", "b", json!({})), 1.2, false));
        assert!(near(volume, 1.2));
        // A node with no volume yet is at full.
        assert_eq!(
            super::volume(&node(3, "Audio/Sink", "c", json!({}))),
            (1.0, false)
        );
    }
}
