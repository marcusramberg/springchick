//! The tool as a state machine: what a shell's message or NetworkManager's
//! news changes, and the calls that follow. Nothing is done here; the calls
//! are handed back.

use std::collections::HashSet;

use sc_controls_model::{
    Confirm, ExposeSecret, Prompt, Row, Scope, SecretString, Section, Status, Switch, Tone, Verb,
};

use crate::net::{nets, Net, Security, Snapshot};
use crate::{Alert, Icon, Model, State};

/// A failure stays on the icon and the status line this long, ms, unless a
/// verb comes first.
const FAILED_MS: u64 = 10_000;
/// A second scan this soon after one does nothing.
const SCAN_MS: u64 = 10_000;

/// NetworkManager passes through needing secrets at the start of every
/// join, at once. This long into one, it is asking because they failed.
const ASKED_LATE_MS: u64 = 5_000;

/// `NM_DEVICE_STATE_REASON_*`.
const NO_SECRETS: u32 = 7;
const SUPPLICANT: std::ops::RangeInclusive<u32> = 8..=11;
const SSID_NOT_FOUND: u32 = 53;

/// What the status line says when polkit refuses.
pub const NOT_ALLOWED: &str = "not allowed to change Wi-Fi";

/// What to ask of NetworkManager. Networks go by SSID; whoever makes the
/// call knows their paths.
#[derive(Debug)]
pub enum Call {
    /// `WirelessEnabled`.
    Radio(bool),
    /// `Device.Wireless.RequestScan`.
    Scan,
    /// `ActivateConnection` on the saved profile.
    Activate { ssid: Vec<u8> },
    /// `AddAndActivateConnection2`, saved to disk as a system profile.
    Join {
        ssid: Vec<u8>,
        security: Security,
        psk: Option<SecretString>,
    },
    /// `Device.Disconnect`.
    Disconnect,
    /// `Settings.Connection.Delete` on the profile.
    Forget { ssid: Vec<u8> },
    /// The connectivity check's own address, in the browser.
    OpenPortal,
    /// The secret agent's answer to `GetSecrets`: the password, or
    /// `UserCanceled`.
    Secrets {
        ssid: Vec<u8>,
        psk: Option<SecretString>,
    },
}

/// News that a snapshot doesn't carry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The device's `StateChanged` to failed, and why.
    Failed { reason: u32 },
    /// The device's `StateChanged` to needing secrets, and why. Everyone
    /// watching hears this; only one agent is asked for them.
    NeedAuth { reason: u32 },
    /// polkit refused a call.
    Denied,
    /// NetworkManager asks the secret agent for a new password.
    SecretsWanted { ssid: Vec<u8> },
    /// `CancelGetSecrets`.
    SecretsWithdrawn,
    /// `LastScan` changed.
    Scanned,
}

#[derive(Default)]
pub struct Tool {
    snapshot: Option<Snapshot>,
    status: Option<Status>,
    /// When the failure on show happened.
    failed: Option<u64>,
    prompt: Option<Prompt>,
    confirm: Option<Confirm>,
    /// The network NetworkManager is waiting on a password for.
    agent: Option<Vec<u8>>,
    /// The network this tool is joining.
    joining: Option<Vec<u8>>,
    /// The network whose profile that attempt made.
    made: Option<Vec<u8>>,
    /// When that attempt began, and how often it has needed secrets since.
    joined: u64,
    asks: u32,
    /// The network whose password, just typed, was wrong: its profile is
    /// on its way out, and what NetworkManager asks about it is moot.
    rejected: Option<Vec<u8>>,
    /// The rows there were when the scan under way began.
    scanning: Option<HashSet<String>>,
    scanned: Option<u64>,
}

fn verbs() -> Vec<Verb> {
    [
        ("move", "j/k", "move", Scope::Drawer),
        ("connect", "↵", "connect", Scope::Row),
        ("disconnect", "↵", "disconnect", Scope::Row),
        ("sign-in", "o", "sign in", Scope::Row),
        ("forget", "d", "forget", Scope::Row),
        ("scan", "s", "scan", Scope::Drawer),
        ("radio", "t", "on/off", Scope::Drawer),
        ("close", "esc", "close", Scope::Drawer),
    ]
    .into_iter()
    .map(|(id, key, label, scope)| Verb {
        id: id.into(),
        key: key.into(),
        label: label.into(),
        scope,
        shell: None,
    })
    .collect()
}

fn status(text: impl Into<String>, tone: Option<Tone>) -> Option<Status> {
    Some(Status {
        text: text.into(),
        tone,
    })
}

impl Tool {
    /// The drawer and the icon, or nothing with no Wi-Fi device.
    pub fn model(&self) -> Option<Model> {
        let snapshot = self.snapshot.as_ref()?;
        let pick = |ids: &[&str]| -> Vec<Verb> {
            verbs()
                .into_iter()
                .filter(|v| ids.contains(&v.id.as_str()))
                .collect()
        };
        let nets = nets(snapshot);
        let connected = nets.iter().find(|n| n.active && snapshot.connected());
        let mut icon = if snapshot.hotspot {
            Icon::new(State::Hotspot)
        } else if !snapshot.on() {
            Icon::new(State::Off)
        } else if snapshot.connecting() {
            Icon::new(State::Connecting)
        } else if let Some(net) = connected {
            Icon {
                strength: Some(net.strength),
                online: Some(snapshot.online()),
                ..Icon::new(State::Connected)
            }
        } else {
            Icon::new(State::Searching)
        };
        if self.failed.is_some() {
            icon.status = Some(Alert::Failed);
        } else if self.agent.is_some() && self.prompt.is_some() {
            icon.status = Some(Alert::Attention);
        }
        let model = |switch: Switch, verbs, status| Model {
            title: "Wi-Fi".into(),
            absent: None,
            unlisted: false,
            icon,
            switch: Some(switch),
            sections: Vec::new(),
            verbs,
            status,
            prompt: None,
            confirm: None,
        };

        if snapshot.hotspot {
            return Some(model(
                Switch {
                    label: format!("{} · hotspot", snapshot.device),
                    on: true,
                    blocked: None,
                },
                pick(&["close"]),
                status(
                    format!(
                        "{} is running a hotspot. Stop it to see networks.",
                        snapshot.device
                    ),
                    Some(Tone::Attention),
                ),
            ));
        }
        if !snapshot.on() {
            let blocked = !snapshot.hardware_enabled;
            let says = if blocked {
                "Wi-Fi is blocked by the hardware switch."
            } else {
                "Wi-Fi is off."
            };
            return Some(model(
                Switch {
                    label: snapshot.device.clone(),
                    on: false,
                    blocked: blocked.then(|| "hardware switch".into()),
                },
                pick(&["radio", "close"]),
                self.status.clone().or_else(|| status(says, None)),
            ));
        }

        let row = |net: &Net| {
            let here = net.active && snapshot.connected();
            let (sub, tone) = if net.active && snapshot.connecting() {
                ("connecting".to_string(), None)
            } else if here && snapshot.portal() {
                ("sign in needed".to_string(), Some(Tone::Attention))
            } else if here && !snapshot.online() {
                (format!("no internet · {}", net.security.word()), None)
            } else if here {
                (format!("connected · {}", net.security.word()), None)
            } else {
                (net.security.word().to_string(), None)
            };
            let verbs: &[&str] = match (net.security.joinable(), here, net.saved) {
                (false, ..) => &[],
                (true, true, _) if snapshot.portal() => &["disconnect", "sign-in", "forget"],
                (true, true, _) => &["disconnect", "forget"],
                (true, false, true) => &["connect", "forget"],
                (true, false, false) => &["connect"],
            };
            Row {
                id: net.id.clone(),
                name: net.name.clone(),
                sub: Some(sub),
                mark: here,
                trailing: Some(format!("{}%", net.strength)),
                tone,
                verbs: verbs.iter().map(|v| v.to_string()).collect(),
                ..Row::default()
            }
        };
        let known: Vec<Row> = nets.iter().filter(|n| n.saved).map(row).collect();
        let nearby: Vec<Row> = nets.iter().filter(|n| !n.saved).map(row).collect();
        let mut sections = Vec::new();
        if !known.is_empty() {
            sections.push(Section {
                title: Some("known".into()),
                count: None,
                rows: known,
            });
        }
        if !nearby.is_empty() {
            sections.push(Section {
                title: Some("nearby".into()),
                count: Some(nearby.len().to_string()),
                rows: nearby,
            });
        }
        Some(Model {
            sections,
            prompt: self.prompt.clone(),
            confirm: self.confirm.clone(),
            ..model(
                Switch {
                    label: snapshot.device.clone(),
                    on: true,
                    blocked: None,
                },
                verbs(),
                self.status.clone(),
            )
        })
    }

    /// What NetworkManager says now; `None` with no wireless device, or no
    /// NetworkManager.
    pub fn snapshot(&mut self, snapshot: Option<Snapshot>, _now: u64) -> Vec<Call> {
        let before = self.snapshot.take();
        self.snapshot = snapshot;
        let mut calls = Vec::new();
        let Some(now) = &self.snapshot else {
            calls.extend(self.dismiss());
            *self = Tool::default();
            return calls;
        };
        let was_on = before.as_ref().is_some_and(Snapshot::on);
        if !now.on() {
            // Switched off, from here or anywhere: nothing stays open.
            if was_on {
                calls.extend(self.dismiss());
                (self.status, self.failed) = (None, None);
                (self.prompt, self.confirm) = (None, None);
                (self.joining, self.made, self.scanning) = (None, None, None);
            }
            return calls;
        }

        let on = |s: &Snapshot| s.active.clone().filter(|_| s.connected());
        let (here, there) = (on(now), before.as_ref().and_then(on));
        if let Some(ssid) = here.as_ref() {
            let name = crate::name(ssid);
            if self.joining.as_ref() == Some(ssid) {
                (self.joining, self.made) = (None, None);
                self.status = if now.portal() {
                    status(
                        format!("{name} wants you to sign in"),
                        Some(Tone::Attention),
                    )
                } else {
                    status(format!("connected to {name}"), None)
                };
            } else if here == there && before.as_ref().is_some_and(Snapshot::portal) && now.online()
            {
                self.status = status(format!("{name} is online"), None);
            }
        }
        calls
    }

    /// A key or click, at `now` ms on any clock that only runs forward.
    pub fn act(&mut self, row: Option<&str>, verb: &str, now: u64) -> Vec<Call> {
        let Some(snapshot) = self.snapshot.clone() else {
            return Vec::new();
        };
        let mut calls = Vec::new();
        let repeat = self
            .confirm
            .take()
            .is_some_and(|c| c.verb == verb && Some(c.row.as_str()) == row);
        if self.failed.take().is_some() {
            self.status = None;
        }
        self.rejected = None;
        if verb != "connect" {
            self.prompt = None;
            calls.extend(self.dismiss());
        }
        if snapshot.hotspot {
            return calls;
        }
        if verb == "radio" {
            if !snapshot.hardware_enabled {
                self.fail("Wi-Fi is blocked by the hardware switch.", now);
            } else {
                calls.push(Call::Radio(!snapshot.enabled));
                self.status = match snapshot.enabled {
                    true => None,
                    false => status("Wi-Fi is on", None),
                };
            }
            return calls;
        }
        if !snapshot.on() {
            return calls;
        }

        let nets = nets(&snapshot);
        let net = row.and_then(|id| nets.iter().find(|n| n.id == id));
        match (verb, net) {
            ("scan", _) => {
                if self.scanning.is_some() {
                } else if self.scanned.is_some_and(|at| now < at + SCAN_MS) {
                    self.status = status("scanned just now", None);
                } else {
                    self.scanning = Some(nets.iter().map(|n| n.id.clone()).collect());
                    self.status = status("scanning", Some(Tone::Progress));
                    calls.push(Call::Scan);
                }
            }
            ("connect", Some(net)) => {
                let ssid = net.ssid.clone();
                if !net.security.joinable() {
                    let says = match net.security {
                        Security::Enterprise => "uses 802.1X",
                        _ => "can't be joined from here",
                    };
                    self.fail(format!("{} {says}. Use nmcli for now.", net.name), now);
                } else if net.saved {
                    calls.extend(self.dismiss());
                    self.prompt = None;
                    calls.push(Call::Activate { ssid });
                    self.join(net, now);
                } else if net.security == Security::Open {
                    calls.extend(self.dismiss());
                    self.prompt = None;
                    calls.push(Call::Join {
                        ssid: ssid.clone(),
                        security: net.security,
                        psk: None,
                    });
                    self.join(net, now);
                    self.made = Some(ssid);
                } else {
                    calls.extend(self.dismiss());
                    self.prompt = Some(Prompt {
                        row: net.id.clone(),
                        label: format!("Password for {}", net.name),
                        secret: true,
                        error: None,
                        ..Prompt::default()
                    });
                    self.status = None;
                }
            }
            ("disconnect", Some(net)) => {
                calls.push(Call::Disconnect);
                self.joining = None;
                self.status = status(format!("disconnected from {}", net.name), None);
            }
            ("sign-in", Some(_)) => {
                calls.push(Call::OpenPortal);
                self.status = status("opened the sign-in page", Some(Tone::Progress));
            }
            ("forget", Some(net)) if net.saved => {
                if repeat {
                    calls.push(Call::Forget {
                        ssid: net.ssid.clone(),
                    });
                    self.status = status(format!("forgot {}", net.name), None);
                } else {
                    self.confirm = Some(Confirm {
                        row: net.id.clone(),
                        verb: verb.into(),
                        seconds: None,
                    });
                    self.status = status(
                        format!("press d again to forget {}", net.name),
                        Some(Tone::Attention),
                    );
                }
            }
            _ => {}
        }
        calls
    }

    /// The open prompt, submitted. The password goes into a call and nowhere
    /// else.
    pub fn answer(&mut self, row: &str, text: SecretString, now: u64) -> Vec<Call> {
        let Some(snapshot) = &self.snapshot else {
            return Vec::new();
        };
        let Some(prompt) = self.prompt.as_mut().filter(|p| p.row == row) else {
            return Vec::new();
        };
        let nets = nets(snapshot);
        let net = nets.iter().find(|n| n.id == row);
        let security = net.map_or(Security::Wpa2, |n| n.security);
        if !fits(security, text.expose_secret()) {
            prompt.error = Some("WPA passwords are 8 to 63 characters.".into());
            return Vec::new();
        }
        self.prompt = None;
        self.rejected = None;
        if let Some(ssid) = self.agent.take() {
            self.status = status(
                format!("connecting to {}", crate::name(&ssid)),
                Some(Tone::Progress),
            );
            self.joining = Some(ssid.clone());
            return vec![Call::Secrets {
                ssid,
                psk: Some(text),
            }];
        }
        let Some(net) = net else {
            return Vec::new();
        };
        let mut calls = Vec::new();
        // A saved profile whose password didn't do is replaced, not doubled.
        if net.saved {
            calls.push(Call::Forget {
                ssid: net.ssid.clone(),
            });
        }
        self.join(net, now);
        self.made = Some(net.ssid.clone());
        calls.push(Call::Join {
            ssid: net.ssid.clone(),
            security,
            psk: Some(text),
        });
        calls
    }

    /// Escape with a prompt or confirmation open, or the drawer closing on
    /// one.
    pub fn cancel(&mut self, _row: &str, _now: u64) -> Vec<Call> {
        let calls = self.dismiss().into_iter().collect();
        (self.prompt, self.confirm, self.status) = (None, None, None);
        calls
    }

    /// A drawer somewhere is on show, or none is any more. One that opens
    /// on a list gone stale gets a fresh one, with nothing said of it.
    pub fn visible(&mut self, open: bool, now: u64) -> Vec<Call> {
        let on = self.snapshot.as_ref().is_some_and(|s| s.on() && !s.hotspot);
        let fresh = self.scanned.is_some_and(|at| now < at + SCAN_MS);
        if !open || !on || fresh || self.scanning.is_some() {
            return Vec::new();
        }
        self.scanned = Some(now);
        vec![Call::Scan]
    }

    pub fn event(&mut self, event: Event, now: u64) -> Vec<Call> {
        let mut calls = Vec::new();
        match event {
            Event::Failed { reason } => {
                // Only an attempt made here: NetworkManager's own are its
                // to retry.
                let Some(ssid) = self.joining.take() else {
                    return calls;
                };
                let (id, name) = (crate::id(&ssid), crate::name(&ssid));
                let ask = |error: Option<&str>| Prompt {
                    row: id.clone(),
                    label: format!("Password for {name}"),
                    secret: true,
                    error: error.map(Into::into),
                    ..Prompt::default()
                };
                match reason {
                    NO_SECRETS => {
                        self.prompt = Some(ask(None));
                        self.status =
                            status(format!("{name} needs a password"), Some(Tone::Attention));
                    }
                    reason if SUPPLICANT.contains(&reason) => {
                        if self.made.as_ref() == Some(&ssid) {
                            calls.push(self.reject(ssid, now));
                        } else {
                            self.prompt = Some(ask(Some("That password didn't work.")));
                            self.fail(format!("wrong password for {name}"), now);
                        }
                    }
                    SSID_NOT_FOUND => self.fail(format!("{name} is out of range"), now),
                    reason => {
                        self.fail(format!("couldn't connect to {name} (reason {reason})"), now)
                    }
                }
            }
            Event::NeedAuth { reason } => {
                // With an agent to ask, NetworkManager asks again where it
                // would have failed, and it may be another program's agent
                // it asks. Needing secrets again for the profile this
                // attempt made means the password just typed was wrong.
                let Some(ssid) = self.joining.clone() else {
                    return calls;
                };
                self.asks += 1;
                let again = reason != 0 || self.asks > 1 || now >= self.joined + ASKED_LATE_MS;
                if again && self.made.as_ref() == Some(&ssid) {
                    calls.push(self.reject(ssid, now));
                }
            }
            Event::Denied => {
                (self.joining, self.scanning) = (None, None);
                self.fail(NOT_ALLOWED, now);
            }
            Event::SecretsWanted { ssid } => {
                calls.extend(self.dismiss());
                let name = crate::name(&ssid);
                // Asked about the profile this attempt made, or the one it
                // has just given up on: there is no better password here.
                let made =
                    self.joining.as_ref() == Some(&ssid) && self.made.as_ref() == Some(&ssid);
                if made || self.rejected.as_ref() == Some(&ssid) {
                    calls.push(Call::Secrets {
                        ssid: ssid.clone(),
                        psk: None,
                    });
                    if made {
                        calls.push(self.reject(ssid, now));
                    }
                    return calls;
                }
                self.prompt = Some(Prompt {
                    row: crate::id(&ssid),
                    label: format!("{name}'s password has changed. Enter the new one."),
                    secret: true,
                    error: None,
                    ..Prompt::default()
                });
                self.status = status(
                    format!("{name} needs a new password"),
                    Some(Tone::Attention),
                );
                self.agent = Some(ssid);
            }
            Event::SecretsWithdrawn => {
                if self.agent.take().is_some() {
                    (self.prompt, self.status) = (None, None);
                }
            }
            Event::Scanned => {
                let Some(before) = self.scanning.take() else {
                    return calls;
                };
                self.scanned = Some(now);
                let found = self.snapshot.as_ref().map_or(0, |s| {
                    nets(s).iter().filter(|n| !before.contains(&n.id)).count()
                });
                self.status = match found {
                    0 => status("no new networks", None),
                    1 => status("found 1 new network", None),
                    n => status(format!("found {n} new networks"), None),
                };
            }
        }
        calls
    }

    /// Lets a failure lapse. True when the model changed.
    pub fn tick(&mut self, now: u64) -> bool {
        if self.deadline().is_some_and(|at| now >= at) {
            (self.failed, self.status) = (None, None);
            return true;
        }
        false
    }

    /// When [`Tool::tick`] next has something to do.
    pub fn deadline(&self) -> Option<u64> {
        self.failed.map(|at| at + FAILED_MS)
    }

    fn join(&mut self, net: &Net, now: u64) {
        self.joining = Some(net.ssid.clone());
        (self.joined, self.asks) = (now, 0);
        self.status = status(format!("connecting to {}", net.name), Some(Tone::Progress));
    }

    /// The password typed for `ssid` was wrong: says so, asks again, and
    /// hands back the call that takes the profile it made away again. A
    /// wrong password is never saved.
    fn reject(&mut self, ssid: Vec<u8>, now: u64) -> Call {
        let name = crate::name(&ssid);
        (self.joining, self.made) = (None, None);
        self.prompt = Some(Prompt {
            row: crate::id(&ssid),
            label: format!("Password for {name}"),
            secret: true,
            error: Some("That password didn't work.".into()),
            ..Prompt::default()
        });
        self.fail(format!("wrong password for {name}"), now);
        self.rejected = Some(ssid.clone());
        Call::Forget { ssid }
    }

    fn fail(&mut self, text: impl Into<String>, now: u64) {
        self.status = status(text, Some(Tone::Failed));
        self.failed = Some(now);
    }

    /// Tells NetworkManager its question won't be answered.
    fn dismiss(&mut self) -> Option<Call> {
        let ssid = self.agent.take()?;
        Some(Call::Secrets { ssid, psk: None })
    }
}

/// A password NetworkManager would take: WPA-PSK is 8 to 63 characters or 64
/// hex digits, and SAE anything at all.
fn fits(security: Security, text: &str) -> bool {
    match security {
        Security::Wpa3 => !text.is_empty(),
        _ => {
            (8..=63).contains(&text.chars().count())
                || (text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::AccessPoint;

    const PSK: u32 = 0x188;
    const SAE: u32 = 0x488;
    const EAP: u32 = 0x288;

    fn ap(ssid: &str, strength: u8, rsn_flags: u32) -> AccessPoint {
        AccessPoint {
            ssid: ssid.into(),
            strength,
            flags: (rsn_flags != 0) as u32,
            wpa_flags: 0,
            rsn_flags,
        }
    }

    /// The spec's machine, at home.
    fn home() -> Snapshot {
        Snapshot {
            device: "wlan0".into(),
            enabled: true,
            hardware_enabled: true,
            hotspot: false,
            state: 100,
            connectivity: 4,
            active: Some(b"fjordnett-5G".to_vec()),
            access_points: vec![
                ap("Telenor-7F21", 47, PSK),
                ap("fjordnett", 81, PSK),
                ap("eduroam", 38, EAP),
                ap("fjordnett-5G", 92, SAE),
                ap("Kaffebrenneriet", 64, 0),
            ],
            saved: vec![b"fjordnett-5G".to_vec(), b"fjordnett".to_vec()],
        }
    }

    /// Nothing joined, and nothing being joined.
    fn idle() -> Snapshot {
        Snapshot {
            state: 30,
            active: None,
            ..home()
        }
    }

    fn tool(snapshot: Snapshot) -> Tool {
        let mut tool = Tool::default();
        assert!(tool.snapshot(Some(snapshot), 0).is_empty());
        tool
    }

    fn secret(text: &str) -> SecretString {
        SecretString::from(text.to_string())
    }

    /// The calls, as the spec's log has them.
    fn said(calls: &[Call]) -> Vec<String> {
        let name = |ssid: &[u8]| crate::name(ssid);
        calls
            .iter()
            .map(|call| match call {
                Call::Radio(on) => format!("WirelessEnabled = {on}"),
                Call::Scan => "RequestScan".into(),
                Call::Activate { ssid } => format!("Activate {}", name(ssid)),
                Call::Join { ssid, psk, .. } => match psk {
                    Some(psk) => format!("Join {} with {}", name(ssid), psk.expose_secret()),
                    None => format!("Join {}", name(ssid)),
                },
                Call::Disconnect => "Disconnect".into(),
                Call::Forget { ssid } => format!("Delete {}", name(ssid)),
                Call::OpenPortal => "OpenPortal".into(),
                Call::Secrets { ssid, psk } => match psk {
                    Some(psk) => format!("Secrets {} = {}", name(ssid), psk.expose_secret()),
                    None => format!("Secrets {} = UserCanceled", name(ssid)),
                },
            })
            .collect()
    }

    fn says(tool: &Tool) -> (String, Option<Tone>) {
        let status = tool.model().unwrap().status;
        status.map_or((String::new(), None), |s| (s.text, s.tone))
    }

    fn row(tool: &Tool, id: &str) -> Row {
        tool.model().unwrap().row(id).unwrap().clone()
    }

    #[test]
    fn at_home_the_model_is_the_spec_s() {
        let model = tool(home()).model().unwrap();
        let expected = serde_json::json!({
            "title": "Wi-Fi",
            "icon": {"state": "connected", "strength": 92, "online": true},
            "switch": {"label": "wlan0", "on": true},
            "sections": [
                {"title": "known", "rows": [
                    {"id": "fjordnett-5G", "name": "fjordnett-5G", "sub": "connected · wpa3",
                     "mark": true, "trailing": "92%", "verbs": ["disconnect", "forget"]},
                    {"id": "fjordnett", "name": "fjordnett", "sub": "wpa2",
                     "trailing": "81%", "verbs": ["connect", "forget"]},
                ]},
                {"title": "nearby", "count": "3", "rows": [
                    {"id": "Kaffebrenneriet", "name": "Kaffebrenneriet", "sub": "open",
                     "trailing": "64%", "verbs": ["connect"]},
                    {"id": "Telenor-7F21", "name": "Telenor-7F21", "sub": "wpa2",
                     "trailing": "47%", "verbs": ["connect"]},
                    {"id": "eduroam", "name": "eduroam",
                     "sub": "enterprise · not supported yet", "trailing": "38%", "verbs": []},
                ]},
            ],
            "verbs": [
                {"id": "move", "key": "j/k", "label": "move", "scope": "drawer"},
                {"id": "connect", "key": "↵", "label": "connect", "scope": "row"},
                {"id": "disconnect", "key": "↵", "label": "disconnect", "scope": "row"},
                {"id": "sign-in", "key": "o", "label": "sign in", "scope": "row"},
                {"id": "forget", "key": "d", "label": "forget", "scope": "row"},
                {"id": "scan", "key": "s", "label": "scan", "scope": "drawer"},
                {"id": "radio", "key": "t", "label": "on/off", "scope": "drawer"},
                {"id": "close", "key": "esc", "label": "close", "scope": "drawer"},
            ],
        });
        assert_eq!(serde_json::to_value(&model).unwrap(), expected);
    }

    #[test]
    fn no_device_is_no_model() {
        let mut tool = tool(home());
        tool.act(Some("fjordnett-5G"), "forget", 0);
        assert!(tool.snapshot(None, 0).is_empty());
        assert_eq!(tool.model(), None);
        assert!(tool.act(None, "radio", 0).is_empty());
        tool.snapshot(Some(home()), 0);
        assert_eq!(tool.model().unwrap().confirm, None);
    }

    #[test]
    fn off_there_is_only_the_switch() {
        let tool = tool(Snapshot {
            enabled: false,
            state: 20,
            active: None,
            ..home()
        });
        let model = tool.model().unwrap();
        assert_eq!(model.icon, Icon::new(State::Off));
        assert!(model.sections.is_empty());
        let switch = model.switch.as_ref().unwrap();
        assert_eq!((switch.on, &switch.blocked), (false, &None));
        let keys: Vec<_> = model.verbs.iter().map(|v| v.key.as_str()).collect();
        assert_eq!(keys, ["t", "esc"]);
        assert_eq!(says(&tool), ("Wi-Fi is off.".into(), None));
    }

    #[test]
    fn the_kill_switch_blocks_the_switch_and_t_says_why() {
        let mut tool = tool(Snapshot {
            hardware_enabled: false,
            state: 20,
            active: None,
            ..home()
        });
        let switch = tool.model().unwrap().switch.unwrap();
        assert_eq!(switch.blocked.as_deref(), Some("hardware switch"));
        assert!(!switch.on);
        assert_eq!(says(&tool).0, "Wi-Fi is blocked by the hardware switch.");
        assert!(tool.act(None, "radio", 0).is_empty());
        assert_eq!(
            says(&tool),
            (
                "Wi-Fi is blocked by the hardware switch.".into(),
                Some(Tone::Failed)
            )
        );
    }

    #[test]
    fn t_flips_the_radio_and_off_shuts_what_was_open() {
        let mut tool = tool(home());
        tool.act(Some("fjordnett"), "forget", 0);
        assert_eq!(
            said(&tool.act(None, "radio", 0)),
            ["WirelessEnabled = false"]
        );
        let off = Snapshot {
            enabled: false,
            state: 20,
            active: None,
            access_points: Vec::new(),
            ..home()
        };
        tool.snapshot(Some(off.clone()), 0);
        assert_eq!(says(&tool).0, "Wi-Fi is off.");
        assert_eq!(
            said(&tool.act(None, "radio", 0)),
            ["WirelessEnabled = true"]
        );
        // Keys for a list that isn't there do nothing.
        assert!(tool.act(None, "scan", 0).is_empty());
        tool.snapshot(Some(idle()), 0);
        assert_eq!(says(&tool).0, "Wi-Fi is on");
    }

    #[test]
    fn a_hotspot_says_so_and_lists_nothing() {
        let mut tool = tool(Snapshot {
            hotspot: true,
            active: None,
            ..home()
        });
        let model = tool.model().unwrap();
        assert_eq!(model.icon, Icon::new(State::Hotspot));
        assert_eq!(model.switch.unwrap().label, "wlan0 · hotspot");
        assert!(model.sections.is_empty());
        assert_eq!(model.verbs.len(), 1);
        assert_eq!(
            says(&tool),
            (
                "wlan0 is running a hotspot. Stop it to see networks.".into(),
                Some(Tone::Attention)
            )
        );
        assert!(tool.act(None, "radio", 0).is_empty());
    }

    #[test]
    fn the_icon_follows_the_device() {
        let icon = |s: Snapshot| tool(s).model().unwrap().icon;
        assert_eq!(icon(idle()), Icon::new(State::Searching));
        let joining = Snapshot {
            state: 50,
            ..home()
        };
        assert_eq!(icon(joining.clone()), Icon::new(State::Connecting));
        assert_eq!(
            row(&tool(joining), "fjordnett-5G").sub.unwrap(),
            "connecting"
        );
        for (connectivity, online) in [(0, true), (1, false), (2, false), (3, false), (4, true)] {
            let icon = icon(Snapshot {
                connectivity,
                ..home()
            });
            assert_eq!(icon.online, Some(online), "connectivity {connectivity}");
            assert_eq!((icon.state, icon.strength), (State::Connected, Some(92)));
        }
    }

    #[test]
    fn no_internet_and_a_sign_in_page_read_apart() {
        let limited = tool(Snapshot {
            connectivity: 3,
            ..home()
        });
        let row_ = row(&limited, "fjordnett-5G");
        assert_eq!(row_.sub.unwrap(), "no internet · wpa3");
        assert_eq!(row_.verbs, ["disconnect", "forget"]);

        let cafe = Snapshot {
            connectivity: 2,
            active: Some(b"Kaffebrenneriet".to_vec()),
            saved: vec![b"Kaffebrenneriet".to_vec()],
            ..home()
        };
        let mut portal = tool(cafe.clone());
        let row_ = row(&portal, "Kaffebrenneriet");
        assert_eq!(row_.sub.as_deref(), Some("sign in needed"));
        assert_eq!(row_.tone, Some(Tone::Attention));
        assert_eq!(row_.verbs, ["disconnect", "sign-in", "forget"]);
        assert_eq!(
            said(&portal.act(Some("Kaffebrenneriet"), "sign-in", 0)),
            ["OpenPortal"]
        );
        assert_eq!(
            says(&portal),
            ("opened the sign-in page".into(), Some(Tone::Progress))
        );
        portal.snapshot(
            Some(Snapshot {
                connectivity: 4,
                ..cafe
            }),
            0,
        );
        assert_eq!(says(&portal), ("Kaffebrenneriet is online".into(), None));
        assert_eq!(portal.model().unwrap().icon.online, Some(true));
    }

    #[test]
    fn a_saved_network_is_activated() {
        let mut tool = tool(home());
        assert_eq!(
            said(&tool.act(Some("fjordnett"), "connect", 0)),
            ["Activate fjordnett"]
        );
        assert_eq!(
            says(&tool),
            ("connecting to fjordnett".into(), Some(Tone::Progress))
        );
        tool.snapshot(
            Some(Snapshot {
                active: Some(b"fjordnett".to_vec()),
                ..home()
            }),
            0,
        );
        assert_eq!(says(&tool), ("connected to fjordnett".into(), None));
        assert!(row(&tool, "fjordnett").mark);
        assert_eq!(tool.model().unwrap().sections[0].rows[0].id, "fjordnett");
    }

    #[test]
    fn an_open_network_is_joined_and_its_sign_in_page_announced() {
        let mut tool = tool(home());
        assert_eq!(
            said(&tool.act(Some("Kaffebrenneriet"), "connect", 0)),
            ["Join Kaffebrenneriet"]
        );
        tool.snapshot(
            Some(Snapshot {
                connectivity: 2,
                active: Some(b"Kaffebrenneriet".to_vec()),
                saved: vec![b"Kaffebrenneriet".to_vec()],
                ..home()
            }),
            0,
        );
        assert_eq!(
            says(&tool),
            (
                "Kaffebrenneriet wants you to sign in".into(),
                Some(Tone::Attention)
            )
        );
    }

    #[test]
    fn a_secured_network_asks_then_joins_and_shows_up_as_known() {
        let mut tool = tool(home());
        assert!(tool.act(Some("Telenor-7F21"), "connect", 0).is_empty());
        let prompt = tool.model().unwrap().prompt.unwrap();
        assert_eq!(prompt.row, "Telenor-7F21");
        assert_eq!(prompt.label, "Password for Telenor-7F21");
        assert!(prompt.secret && prompt.error.is_none());

        assert!(tool.answer("Telenor-7F21", secret("short"), 0).is_empty());
        let error = tool.model().unwrap().prompt.unwrap().error;
        assert_eq!(
            error.as_deref(),
            Some("WPA passwords are 8 to 63 characters.")
        );

        assert_eq!(
            said(&tool.answer("Telenor-7F21", secret("fjordxy-fjordxy"), 0)),
            ["Join Telenor-7F21 with fjordxy-fjordxy"]
        );
        assert_eq!(tool.model().unwrap().prompt, None);
        tool.snapshot(
            Some(Snapshot {
                active: Some(b"Telenor-7F21".to_vec()),
                saved: vec![b"fjordnett".to_vec(), b"Telenor-7F21".to_vec()],
                ..home()
            }),
            0,
        );
        assert_eq!(says(&tool).0, "connected to Telenor-7F21");
        let model = tool.model().unwrap();
        assert_eq!(model.sections[0].rows[0].id, "Telenor-7F21");
        assert_eq!(model.sections[1].count.as_deref(), Some("3"));
    }

    #[test]
    fn a_password_is_as_long_as_its_network_takes() {
        assert!(!fits(Security::Wpa2, "1234567"));
        assert!(fits(Security::Wpa2, "12345678"));
        assert!(fits(Security::Wpa2, &"a".repeat(63)));
        assert!(!fits(Security::Wpa2, &"g".repeat(64)));
        assert!(fits(Security::Wpa2, &"aF09".repeat(16)));
        assert!(!fits(Security::Wpa2, &"a".repeat(65)));
        assert!(fits(Security::Wpa3, "short"));
        assert!(!fits(Security::Wpa3, ""));
    }

    #[test]
    fn a_wrong_password_is_never_saved() {
        let mut tool = tool(home());
        tool.act(Some("Telenor-7F21"), "connect", 0);
        tool.answer("Telenor-7F21", secret("not-the-one"), 0);
        tool.snapshot(
            Some(Snapshot {
                state: 60,
                active: Some(b"Telenor-7F21".to_vec()),
                saved: vec![b"fjordnett".to_vec(), b"Telenor-7F21".to_vec()],
                ..home()
            }),
            0,
        );
        assert_eq!(
            said(&tool.event(Event::Failed { reason: 8 }, 1_000)),
            ["Delete Telenor-7F21"]
        );
        assert_eq!(
            says(&tool),
            ("wrong password for Telenor-7F21".into(), Some(Tone::Failed))
        );
        let model = tool.model().unwrap();
        assert_eq!(model.icon.status, Some(Alert::Failed));
        let prompt = model.prompt.unwrap();
        assert_eq!(prompt.row, "Telenor-7F21");
        assert_eq!(prompt.error.as_deref(), Some("That password didn't work."));

        // The red goes after ten seconds; the question stays.
        assert_eq!(tool.deadline(), Some(11_000));
        assert!(!tool.tick(10_999));
        assert!(tool.tick(11_000));
        assert_eq!(tool.model().unwrap().icon.status, None);
        assert_eq!(says(&tool).0, "");
        assert!(tool.model().unwrap().prompt.is_some());
        assert!(!tool.tick(20_000));
    }

    #[test]
    fn asked_again_about_a_profile_it_just_made_the_password_was_wrong() {
        let mut tool = tool(home());
        tool.act(Some("Telenor-7F21"), "connect", 0);
        tool.answer("Telenor-7F21", secret("not-the-one"), 0);
        let wanted = Event::SecretsWanted {
            ssid: b"Telenor-7F21".to_vec(),
        };
        assert_eq!(
            said(&tool.event(wanted, 0)),
            ["Secrets Telenor-7F21 = UserCanceled", "Delete Telenor-7F21"]
        );
        assert_eq!(
            says(&tool),
            ("wrong password for Telenor-7F21".into(), Some(Tone::Failed))
        );
        let model = tool.model().unwrap();
        assert_eq!(model.icon.status, Some(Alert::Failed));
        let error = model.prompt.unwrap().error;
        assert_eq!(error.as_deref(), Some("That password didn't work."));
        // The failure NetworkManager then reports is the same one.
        assert!(tool.event(Event::Failed { reason: 7 }, 0).is_empty());
        assert_eq!(says(&tool).0, "wrong password for Telenor-7F21");

        // The next try is a new attempt.
        assert_eq!(
            said(&tool.answer("Telenor-7F21", secret("fjordxy-fjordxy"), 0)),
            ["Join Telenor-7F21 with fjordxy-fjordxy"]
        );
    }

    #[test]
    fn needing_secrets_again_is_a_wrong_password_whoever_is_asked() {
        let joining = || {
            let mut tool = tool(home());
            tool.act(Some("Telenor-7F21"), "connect", 1_000);
            tool.answer("Telenor-7F21", secret("not-the-one"), 1_000);
            tool
        };
        let wrong = |tool: &Tool| says(tool).0 == "wrong password for Telenor-7F21";
        let deleted = ["Delete Telenor-7F21"];

        // Every join needs its secrets once, at once, for no reason.
        let mut tool = joining();
        assert!(tool.event(Event::NeedAuth { reason: 0 }, 1_050).is_empty());
        assert!(!wrong(&tool));
        // The second time they were tried and didn't do.
        assert_eq!(
            said(&tool.event(Event::NeedAuth { reason: 0 }, 3_000)),
            deleted
        );
        assert!(wrong(&tool));
        let model = tool.model().unwrap();
        assert_eq!(model.icon.status, Some(Alert::Failed));
        let error = model.prompt.unwrap().error;
        assert_eq!(error.as_deref(), Some("That password didn't work."));
        // Asked about it after all, this tool has nothing better; and the
        // question going away again with the profile changes nothing.
        let wanted = Event::SecretsWanted {
            ssid: b"Telenor-7F21".to_vec(),
        };
        assert_eq!(
            said(&tool.event(wanted, 3_001)),
            ["Secrets Telenor-7F21 = UserCanceled"]
        );
        assert!(tool.event(Event::SecretsWithdrawn, 3_100).is_empty());
        assert!(tool.event(Event::Failed { reason: 7 }, 3_100).is_empty());
        assert!(wrong(&tool) && tool.model().unwrap().prompt.is_some());

        // NetworkManager says why,
        let mut tool = joining();
        assert_eq!(
            said(&tool.event(Event::NeedAuth { reason: 8 }, 1_050)),
            deleted
        );
        // or takes the 25 s an association may before it asks.
        let mut tool = joining();
        assert_eq!(
            said(&tool.event(Event::NeedAuth { reason: 0 }, 26_000)),
            deleted
        );
        assert!(wrong(&tool));
    }

    #[test]
    fn a_saved_profile_needing_secrets_is_the_agent_s_to_ask_about() {
        let mut tool = tool(idle());
        tool.act(Some("fjordnett"), "connect", 0);
        for at in [50, 30_000] {
            assert!(tool.event(Event::NeedAuth { reason: 0 }, at).is_empty());
        }
        assert_eq!(says(&tool).0, "connecting to fjordnett");
        // Nor is anything this tool isn't joining.
        let mut tool = self::tool(home());
        assert!(tool.event(Event::NeedAuth { reason: 8 }, 0).is_empty());
        assert_eq!(says(&tool).0, "");
    }

    #[test]
    fn a_new_password_for_a_saved_network_replaces_its_profile() {
        let mut tool = tool(idle());
        tool.act(Some("fjordnett"), "connect", 0);
        tool.event(Event::Failed { reason: 9 }, 0);
        assert!(tool.model().unwrap().prompt.is_some());
        assert_eq!(
            said(&tool.answer("fjordnett", secret("the-right-one"), 0)),
            ["Delete fjordnett", "Join fjordnett with the-right-one"]
        );
    }

    #[test]
    fn a_failure_that_is_not_this_tool_s_goes_unsaid() {
        let mut tool = tool(home());
        assert!(tool.event(Event::Failed { reason: 8 }, 0).is_empty());
        assert_eq!(says(&tool).0, "");
        assert_eq!(tool.model().unwrap().icon.status, None);
    }

    #[test]
    fn a_saved_profile_survives_its_own_wrong_password() {
        let mut tool = tool(idle());
        tool.act(Some("fjordnett"), "connect", 0);
        assert!(tool.event(Event::Failed { reason: 9 }, 0).is_empty());
        assert_eq!(says(&tool).0, "wrong password for fjordnett");
    }

    #[test]
    fn a_failed_connect_says_why() {
        let failed = |reason| {
            let mut tool = tool(idle());
            tool.act(Some("fjordnett"), "connect", 0);
            tool.event(Event::Failed { reason }, 0);
            (says(&tool), tool.model().unwrap())
        };
        let ((text, tone), model) = failed(7);
        assert_eq!(text, "fjordnett needs a password");
        assert_eq!(tone, Some(Tone::Attention));
        assert_eq!(model.prompt.unwrap().row, "fjordnett");
        assert_eq!(model.icon.status, None);

        let ((text, tone), model) = failed(53);
        assert_eq!(text, "fjordnett is out of range");
        assert_eq!(tone, Some(Tone::Failed));
        assert_eq!(
            (model.prompt, model.icon.status),
            (None, Some(Alert::Failed))
        );

        assert_eq!(failed(36).0 .0, "couldn't connect to fjordnett (reason 36)");
    }

    #[test]
    fn the_next_verb_clears_a_failure() {
        let mut tool = tool(idle());
        tool.act(Some("fjordnett"), "connect", 0);
        tool.event(Event::Failed { reason: 53 }, 0);
        tool.act(Some("fjordnett"), "forget", 1);
        assert_eq!(tool.model().unwrap().icon.status, None);
        assert_eq!(tool.deadline(), None);
    }

    #[test]
    fn polkit_s_no_is_said_plainly() {
        let mut tool = tool(home());
        tool.act(None, "scan", 0);
        tool.event(Event::Denied, 0);
        assert_eq!(
            says(&tool),
            ("not allowed to change Wi-Fi".into(), Some(Tone::Failed))
        );
        // Nothing is left waiting on the call that was refused.
        assert_eq!(said(&tool.act(None, "scan", 1)), ["RequestScan"]);
    }

    #[test]
    fn disconnecting_names_the_network() {
        let mut tool = tool(home());
        assert_eq!(
            said(&tool.act(Some("fjordnett-5G"), "disconnect", 0)),
            ["Disconnect"]
        );
        assert_eq!(says(&tool).0, "disconnected from fjordnett-5G");
    }

    #[test]
    fn d_once_only_asks_and_d_twice_forgets() {
        let mut tool = tool(home());
        assert!(tool.act(Some("fjordnett"), "forget", 0).is_empty());
        let model = tool.model().unwrap();
        let confirm = model.confirm.unwrap();
        assert_eq!(
            (confirm.row.as_str(), confirm.verb.as_str()),
            ("fjordnett", "forget")
        );
        assert_eq!(
            says(&tool),
            (
                "press d again to forget fjordnett".into(),
                Some(Tone::Attention)
            )
        );
        assert_eq!(
            said(&tool.act(Some("fjordnett"), "forget", 0)),
            ["Delete fjordnett"]
        );
        assert_eq!(says(&tool).0, "forgot fjordnett");
        assert_eq!(tool.model().unwrap().confirm, None);

        // The network moves to nearby.
        tool.snapshot(
            Some(Snapshot {
                saved: vec![b"fjordnett-5G".to_vec()],
                ..home()
            }),
            0,
        );
        let model = tool.model().unwrap();
        assert_eq!(model.sections[1].rows[0].id, "fjordnett");
        assert_eq!(model.sections[1].rows[0].verbs, ["connect"]);
    }

    #[test]
    fn a_confirmation_does_not_outlast_another_key_or_another_row() {
        let mut tool = tool(home());
        tool.act(Some("fjordnett"), "forget", 0);
        assert!(tool.cancel("fjordnett", 0).is_empty());
        assert_eq!(tool.model().unwrap().confirm, None);
        assert_eq!(says(&tool).0, "");
        assert!(tool.act(Some("fjordnett"), "forget", 0).is_empty());

        assert!(tool.act(Some("fjordnett-5G"), "forget", 0).is_empty());
        assert_eq!(tool.model().unwrap().confirm.unwrap().row, "fjordnett-5G");
        // A network nobody saved has nothing to forget.
        assert!(tool.act(Some("eduroam"), "forget", 0).is_empty());
        assert!(tool.act(Some("eduroam"), "forget", 0).is_empty());
        assert_eq!(tool.model().unwrap().confirm, None);
    }

    #[test]
    fn s_twice_in_a_row_scans_once() {
        let mut tool = tool(home());
        assert_eq!(said(&tool.act(None, "scan", 0)), ["RequestScan"]);
        assert_eq!(says(&tool), ("scanning".into(), Some(Tone::Progress)));
        assert!(tool.act(None, "scan", 100).is_empty());
        assert_eq!(says(&tool).0, "scanning");

        let mut found = home();
        found.access_points.push(ap("Fjellstua-gjest", 29, PSK));
        tool.snapshot(Some(found), 1_500);
        assert!(tool.event(Event::Scanned, 1_500).is_empty());
        assert_eq!(says(&tool), ("found 1 new network".into(), None));

        assert!(tool.act(None, "scan", 11_499).is_empty());
        assert_eq!(says(&tool).0, "scanned just now");
        assert_eq!(said(&tool.act(None, "scan", 11_500)), ["RequestScan"]);
        tool.event(Event::Scanned, 13_000);
        assert_eq!(says(&tool).0, "no new networks");
        // A scan NetworkManager ran on its own is not ours to report.
        tool.event(Event::Scanned, 60_000);
        assert_eq!(says(&tool).0, "no new networks");
    }

    #[test]
    fn a_drawer_that_opens_on_a_stale_list_gets_a_fresh_one() {
        let mut tool = tool(home());
        assert_eq!(said(&tool.visible(true, 0)), ["RequestScan"]);
        assert_eq!(says(&tool).0, "");
        // Not for every drawer that opens, nor when one closes.
        assert!(tool.visible(true, 5_000).is_empty());
        assert!(tool.visible(false, 60_000).is_empty());
        assert_eq!(said(&tool.visible(true, 60_000)), ["RequestScan"]);
        // The scan it started counts for `s` too, and reports nothing.
        tool.event(Event::Scanned, 61_000);
        assert_eq!(says(&tool).0, "");
        tool.act(None, "scan", 62_000);
        assert_eq!(says(&tool).0, "scanned just now");

        let mut off = self::tool(Snapshot {
            enabled: false,
            ..idle()
        });
        assert!(off.visible(true, 0).is_empty());
    }

    #[test]
    fn enterprise_networks_are_listed_but_not_joined() {
        let mut tool = tool(home());
        assert!(row(&tool, "eduroam").verbs.is_empty());
        assert!(tool.act(Some("eduroam"), "connect", 0).is_empty());
        assert_eq!(
            says(&tool),
            (
                "eduroam uses 802.1X. Use nmcli for now.".into(),
                Some(Tone::Failed)
            )
        );
    }

    #[test]
    fn a_changed_password_is_asked_for_even_with_the_drawer_closed() {
        let wanted = Event::SecretsWanted {
            ssid: b"fjordnett-5G".to_vec(),
        };
        let mut tool = tool(idle());
        assert!(tool.event(wanted.clone(), 0).is_empty());
        let model = tool.model().unwrap();
        assert_eq!(model.icon.status, Some(Alert::Attention));
        let prompt = model.prompt.unwrap();
        assert_eq!(prompt.row, "fjordnett-5G");
        assert_eq!(
            prompt.label,
            "fjordnett-5G's password has changed. Enter the new one."
        );
        assert_eq!(
            says(&tool),
            (
                "fjordnett-5G needs a new password".into(),
                Some(Tone::Attention)
            )
        );

        assert_eq!(
            said(&tool.answer("fjordnett-5G", secret("the-new-one"), 0)),
            ["Secrets fjordnett-5G = the-new-one"]
        );
        assert_eq!(tool.model().unwrap().icon.status, None);
        assert_eq!(says(&tool).0, "connecting to fjordnett-5G");
        tool.snapshot(Some(home()), 0);
        assert_eq!(says(&tool).0, "connected to fjordnett-5G");

        // Escape, another verb, the radio going off and NetworkManager itself
        // all end the question, and only the last without an answer owed.
        let cancelled = ["Secrets fjordnett-5G = UserCanceled"];
        tool.event(wanted.clone(), 0);
        assert_eq!(said(&tool.cancel("fjordnett-5G", 0)), cancelled);
        assert_eq!(tool.model().unwrap().prompt, None);
        tool.event(wanted.clone(), 0);
        assert_eq!(
            said(&tool.act(None, "scan", 0)),
            [cancelled[0], "RequestScan"]
        );
        tool.event(wanted.clone(), 0);
        let off = Snapshot {
            enabled: false,
            ..idle()
        };
        assert_eq!(said(&tool.snapshot(Some(off), 0)), cancelled);
        tool.snapshot(Some(idle()), 0);
        tool.event(wanted, 0);
        assert!(tool.event(Event::SecretsWithdrawn, 0).is_empty());
        assert_eq!(tool.model().unwrap().prompt, None);
        assert_eq!(says(&tool).0, "");
        assert!(tool.cancel("fjordnett-5G", 0).is_empty());
    }

    #[test]
    fn the_password_is_in_the_call_and_nowhere_else() {
        let mut tool = tool(home());
        tool.act(Some("Telenor-7F21"), "connect", 0);
        let calls = tool.answer("Telenor-7F21", secret("hunter2-hunter2"), 0);
        assert_eq!(calls.len(), 1);
        let seen = format!(
            "{calls:?} {:?} {}",
            tool.model(),
            serde_json::to_string(&tool.model()).unwrap()
        );
        assert!(!seen.contains("hunter2"), "{seen}");
        tool.event(Event::Failed { reason: 8 }, 0);
        let seen = format!("{:?}", tool.model());
        assert!(!seen.contains("hunter2"), "{seen}");
    }
}
