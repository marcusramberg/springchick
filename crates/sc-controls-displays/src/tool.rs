//! The tool itself, with no Wayland or D-Bus in it: the screens as the
//! compositor last said, the backlight, and what the user has picked since,
//! made into a [`Model`]. Time is passed in, in milliseconds: the keep
//! countdown runs by it.
//!
//! springchick mirrors, so the drawer only chooses which screens are on.
//! Which one is main follows `sc_heads`, as the compositor's does.

use sc_controls_model::{Choice, Confirm, Row, Scope, Section, Status, Tone, Verb};
use sc_heads::{edid, Head, Mode};

use crate::{Icon, Model};

const TITLE: &str = "Displays";
/// A switch of screens goes back by itself unless kept within this.
pub const KEEP_SECS: u64 = 15;
/// A line about what just happened stays this long.
const LAPSE: u64 = 10_000;
/// The scales offered for the main screen; the one it has is added when
/// it is none of these.
const SCALES: [f64; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];
/// One step of the brightness keys, and of them with Shift.
const STEP: f32 = 0.05;
const FINE: f32 = 0.01;

const BRIGHTNESS: &str = "brightness";
const SHOW: &str = "show";
const SCALE: &str = "scale";

/// A screen, as the compositor's wlr-output-management head says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Screen {
    /// The connector: `DP-3`.
    pub name: String,
    pub description: String,
    pub make: String,
    pub model: String,
    pub enabled: bool,
    pub mode: Option<Mode>,
    pub scale: f64,
}

impl Screen {
    pub fn builtin(&self) -> bool {
        sc_heads::is_builtin(&self.name)
    }

    /// As the drawer names it: `Built-in`, or what the screen says it is.
    pub fn shown(&self) -> String {
        if self.builtin() {
            return "Built-in".into();
        }
        let made = format!("{} {}", self.make, self.model);
        let names = [self.description.as_str(), made.trim(), self.name.as_str()];
        let shown = names
            .into_iter()
            .map(edid::clean)
            .find(|name| !name.is_empty());
        shown.unwrap_or_default()
    }

    fn head(&self) -> Head {
        Head {
            name: self.name.clone(),
            builtin: self.builtin(),
            ..Head::default()
        }
    }
}

/// What to ask of the compositor and logind.
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    /// A configuration: each screen on or off, and maybe one's scale.
    Apply {
        on: Vec<(String, bool)>,
        scale: Option<(String, f64)>,
    },
    /// The built-in backlight, from 0 to 1 on `sc_light`'s scale, whose 0
    /// is the panel's least and never black.
    Brightness(f32),
}

/// How a call went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The compositor applied the last configuration, or answered failed.
    Applied(bool),
}

/// A switch waiting to be kept.
#[derive(Clone, Debug, PartialEq)]
struct Keep {
    until: u64,
    /// The screens that were on before, to go back to.
    back: Vec<(String, bool)>,
    /// What going back says, when not that time ran out; `Some(None)` for
    /// nothing, the line there already saying enough.
    why: Option<Option<&'static str>>,
}

/// What the configuration in flight was for, to say how it went.
#[derive(Clone, Debug, PartialEq)]
enum Asked {
    /// Switching to the option shown as `.0`.
    Switch(String),
    Back,
    Scale(String, f64),
}

struct Note {
    status: Status,
    until: u64,
}

#[derive(Default)]
pub struct Tool {
    /// The screens: `None` before the compositor has been asked, and with
    /// one that has no wlr-output-management.
    screens: Option<Vec<Screen>>,
    /// The compositor has been tried, whatever it said.
    tried: bool,
    lid_closed: bool,
    /// The backlight's value, with one there.
    backlight: Option<f32>,
    /// The options picked with h/l and not yet applied.
    pick: Option<usize>,
    scale_pick: Option<usize>,
    keep: Option<Keep>,
    asked: Option<Asked>,
    failed: bool,
    note: Option<Note>,
    sent: Option<Model>,
}

fn ids(verbs: &[&str]) -> Vec<String> {
    verbs.iter().map(|v| v.to_string()).collect()
}

/// `3840×2160 @ 60 Hz`.
fn mode(mode: &Mode, rate: bool) -> String {
    let size = format!("{}×{}", mode.w, mode.h);
    match rate && mode.refresh > 0 {
        true => format!("{size} @ {} Hz", (mode.refresh as f32 / 1000.0).round()),
        false => size,
    }
}

/// `1.25`, `2`.
fn scale_text(scale: f64) -> String {
    let text = format!("{scale:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

impl Tool {
    /// The screens as the compositor says now, or `None` for one that
    /// won't say. A screen that was the only one on and has gone, with the
    /// built-in back, is worth a line.
    pub fn screens(&mut self, screens: Option<Vec<Screen>>, lid_closed: bool, now: u64) {
        self.tried = true;
        // No compositor: no answer is coming to what was asked of it.
        if screens.is_none() {
            self.asked = None;
        }
        let before = self.screens.take();
        self.lid_closed = lid_closed;
        if let (Some(before), Some(after)) = (&before, &screens) {
            let lit: Vec<&Screen> = before.iter().filter(|s| s.enabled).collect();
            let gone = match lit.as_slice() {
                [only] if !after.iter().any(|s| s.name == only.name) => Some(only),
                _ => None,
            };
            let rescued = gone.is_some();
            if let Some(gone) = gone {
                let back = after.iter().find(|s| s.enabled);
                let shown = match back {
                    Some(s) if s.builtin() => "the built-in screen".to_string(),
                    Some(s) => s.shown(),
                    None => "no screen".into(),
                };
                let text = format!("{} was unplugged. Showing on {shown}.", gone.shown());
                self.say(&text, Some(Tone::Attention), now);
            }
            // Screens come and go: what was picked from them is no more.
            let names = |s: &[Screen]| s.iter().map(|s| s.name.clone()).collect::<Vec<_>>();
            if names(before) != names(after) {
                self.pick = None;
                self.scale_pick = None;
                // A switch not yet kept isn't kept by a screen coming or
                // going: it goes back now, with what is still there.
                if let Some(keep) = &mut self.keep {
                    keep.until = now;
                    keep.why = Some(match rescued {
                        true => None,
                        false => Some("The screens changed, so it went back."),
                    });
                }
            }
        }
        self.screens = screens;
    }

    /// The backlight's value, or `None` without one.
    pub fn backlight(&mut self, value: Option<f32>) {
        self.backlight = value.map(|v| v.clamp(0.0, 1.0));
    }

    fn say(&mut self, text: &str, tone: Option<Tone>, now: u64) {
        self.note = Some(Note {
            status: Status {
                text: text.into(),
                tone,
            },
            until: now + LAPSE,
        });
    }

    /// The screens that can be on: the built-in drops out under a closed
    /// lid.
    fn available(&self) -> Vec<&Screen> {
        let screens = self.screens.as_deref().unwrap_or_default();
        let lidded = |s: &&Screen| s.builtin() && self.lid_closed;
        screens.iter().filter(|s| !lidded(s)).collect()
    }

    /// `both` or `all 3`, then `only` each, the built-in first.
    fn options(&self) -> Vec<String> {
        let available = self.available();
        if available.len() < 2 {
            return Vec::new();
        }
        let all = match available.len() {
            2 => "both".to_string(),
            n => format!("all {n}"),
        };
        let only = available.iter().map(|s| format!("only {}", s.shown()));
        std::iter::once(all).chain(only).collect()
    }

    /// Which option is in effect.
    fn current(&self) -> usize {
        let available = self.available();
        let on: Vec<usize> = (0..available.len())
            .filter(|&i| available[i].enabled)
            .collect();
        match on.as_slice() {
            [only] if available.len() > 1 => only + 1,
            _ => 0,
        }
    }

    /// Each screen on or off with option `index`.
    fn setup(&self, index: usize) -> Vec<(String, bool)> {
        let available = self.available();
        let screens = self.screens.as_deref().unwrap_or_default();
        screens
            .iter()
            .map(|s| {
                let at = available.iter().position(|a| a.name == s.name);
                let on = match (index, at) {
                    (_, None) => s.enabled,
                    (0, Some(_)) => true,
                    (i, Some(at)) => i == at + 1,
                };
                (s.name.clone(), on)
            })
            .collect()
    }

    fn now_on(&self) -> Vec<(String, bool)> {
        let screens = self.screens.as_deref().unwrap_or_default();
        screens
            .iter()
            .map(|s| (s.name.clone(), s.enabled))
            .collect()
    }

    fn main(&self) -> Option<&Screen> {
        let screens = self.screens.as_deref()?;
        let heads: Vec<Head> = screens
            .iter()
            .filter(|s| s.enabled)
            .map(Screen::head)
            .collect();
        let main = sc_heads::main_of(&heads)?;
        screens.iter().find(|s| s.name == main.name)
    }

    /// The scales offered, and which of them the main screen has.
    fn scales(&self) -> Option<(Vec<f64>, usize)> {
        let main = self.main()?;
        let mut scales = SCALES.to_vec();
        if !scales.iter().any(|s| (s - main.scale).abs() < 0.005) {
            scales.push(main.scale);
            scales.sort_by(f64::total_cmp);
        }
        let at = scales.iter().position(|s| (s - main.scale).abs() < 0.005)?;
        Some((scales, at))
    }

    /// A key or click. What to ask of the compositor and logind comes back.
    pub fn act(&mut self, row: Option<&str>, verb: &str, now: u64) -> Vec<Call> {
        self.failed = false;
        match (row, verb) {
            (_, "keep") if self.keep.is_some() => {
                self.keep = None;
                self.say("kept", None, now);
                Vec::new()
            }
            (Some(BRIGHTNESS), "less" | "more" | "less-fine" | "more-fine") => {
                let Some(value) = self.backlight else {
                    return Vec::new();
                };
                let step = if verb.ends_with("fine") { FINE } else { STEP };
                let step = if verb.starts_with("less") {
                    -step
                } else {
                    step
                };
                let next = ((value + step).clamp(0.0, 1.0) * 100.0).round() / 100.0;
                self.backlight = Some(next);
                if next <= 0.0 && step < 0.0 {
                    self.say("lowest brightness", None, now);
                }
                vec![Call::Brightness(next)]
            }
            (Some(SHOW), "shorter" | "longer") if self.keep.is_none() => {
                let n = self.options().len();
                if n == 0 {
                    return Vec::new();
                }
                let at = self.pick.unwrap_or(self.current());
                let next = if verb == "longer" { at + 1 } else { at + n - 1 } % n;
                self.pick = Some(next);
                Vec::new()
            }
            // One configuration at a time, so each answer is the one asked.
            (Some(SHOW | SCALE), "apply") if self.asked.is_some() => Vec::new(),
            (Some(SHOW), "apply") if self.keep.is_none() => {
                let current = self.current();
                let Some(pick) = self.pick.filter(|p| *p != current) else {
                    return Vec::new();
                };
                let options = self.options();
                let Some(option) = options.get(pick) else {
                    return Vec::new();
                };
                let setup = self.setup(pick);
                // A setup with the built-in on has it as main, and the person
                // switching is looking at it: it can't leave them blind, so
                // it isn't on a countdown. On a phone the rail goes with a
                // narrow panel main, and nothing could keep it anyway.
                // Under a closed lid the built-in is dark whatever it is
                // shown as (it may be lit as a fallback), so that is no proof.
                let lights_builtin =
                    !self.lid_closed && setup.iter().any(|(n, on)| *on && sc_heads::is_builtin(n));
                if !lights_builtin {
                    self.keep = Some(Keep {
                        until: now + KEEP_SECS * 1000,
                        back: self.now_on(),
                        why: None,
                    });
                }
                self.asked = Some(Asked::Switch(option.clone()));
                self.note = None;
                vec![Call::Apply {
                    on: setup,
                    scale: None,
                }]
            }
            (Some(SCALE), "shorter" | "longer") => {
                let Some((scales, at)) = self.scales() else {
                    return Vec::new();
                };
                let from = self.scale_pick.unwrap_or(at);
                let next = match verb {
                    "longer" => (from + 1).min(scales.len() - 1),
                    _ => from.saturating_sub(1),
                };
                self.scale_pick = Some(next);
                Vec::new()
            }
            (Some(SCALE), "apply") if self.keep.is_none() => {
                let main = self.main().map(|m| (m.name.clone(), m.shown()));
                let (Some((scales, at)), Some((name, shown))) = (self.scales(), main) else {
                    return Vec::new();
                };
                let pick = self.scale_pick.take().unwrap_or(at);
                if pick == at {
                    return Vec::new();
                }
                let scale = scales[pick];
                self.asked = Some(Asked::Scale(shown, scale));
                // A wrong scale is still readable: no countdown.
                vec![Call::Apply {
                    on: self.now_on(),
                    scale: Some((name, scale)),
                }]
            }
            _ => Vec::new(),
        }
    }

    /// A slider dragged to `level`.
    pub fn set(&mut self, row: &str, level: f32) -> Vec<Call> {
        if row != BRIGHTNESS || self.backlight.is_none() {
            return Vec::new();
        }
        let level = level.clamp(0.0, 1.0);
        self.backlight = Some(level);
        vec![Call::Brightness(level)]
    }

    /// The switch waiting to be kept is undone, as Escape or closing the
    /// drawer asks.
    pub fn cancel(&mut self, row: &str, now: u64) -> Vec<Call> {
        if row != SHOW {
            return Vec::new();
        }
        self.go_back("went back", now)
    }

    fn go_back(&mut self, why: &str, now: u64) -> Vec<Call> {
        let Some(keep) = self.keep.take() else {
            return Vec::new();
        };
        self.pick = None;
        self.asked = Some(Asked::Back);
        match keep.why {
            None => self.say(why, None, now),
            Some(Some(why)) => self.say(why, Some(Tone::Attention), now),
            Some(None) => {}
        }
        // Only screens still there can be named.
        let screens = self.screens.as_deref().unwrap_or_default();
        let on = keep
            .back
            .into_iter()
            .filter(|(name, _)| screens.iter().any(|s| &s.name == name))
            .collect();
        vec![Call::Apply { on, scale: None }]
    }

    /// Time has passed: a switch not kept goes back.
    pub fn tick(&mut self, now: u64) -> Vec<Call> {
        if self.note.as_ref().is_some_and(|n| now >= n.until) {
            self.note = None;
        }
        match &self.keep {
            Some(keep) if now >= keep.until => self.go_back("went back: not kept in time", now),
            _ => Vec::new(),
        }
    }

    /// When `tick` is next due: each second of the countdown, and when
    /// the line about what happened lapses.
    pub fn deadline(&self, now: u64) -> Option<u64> {
        let second = self.keep.as_ref().map(|k| {
            let left = k.until.saturating_sub(now);
            now + (left % 1000).max(1).min(left.max(1))
        });
        let lapse = self.note.as_ref().map(|n| n.until);
        [second, lapse].into_iter().flatten().min()
    }

    pub fn event(&mut self, event: Event, now: u64) {
        let Event::Applied(ok) = event;
        match (self.asked.take(), ok) {
            (Some(Asked::Switch(_)), true) => self.pick = None,
            (Some(Asked::Switch(option)), false) => {
                self.keep = None;
                self.pick = None;
                self.failed = true;
                let what = option.strip_prefix("only ").unwrap_or(&option).to_string();
                let text = match option.as_str() {
                    "both" => "The screens couldn't both be switched on".to_string(),
                    o if o.starts_with("all ") => {
                        "The screens couldn't all be switched on".to_string()
                    }
                    _ => format!("{what} couldn't be switched on"),
                };
                let text = format!("{text}. The compositor answered failed, and nothing changed.");
                self.say(&text, Some(Tone::Failed), now);
            }
            (Some(Asked::Scale(name, scale)), true) => {
                self.say(&format!("scale {} on {name}", scale_text(scale)), None, now);
            }
            (Some(Asked::Scale(name, _)), false) => {
                self.failed = true;
                let text = format!("The scale of {name} couldn't be changed.");
                self.say(&text, Some(Tone::Failed), now);
            }
            (Some(Asked::Back), false) => {
                self.failed = true;
                let text = "Couldn't go back. Pick the screens again.";
                self.say(text, Some(Tone::Failed), now);
            }
            _ => {}
        }
    }

    fn rows(&self, now: u64) -> (Vec<Section>, Option<Status>) {
        let mut top = Vec::new();
        let screens = self.screens.as_deref().unwrap_or_default();
        let builtin = screens.iter().find(|s| s.builtin());
        let main = self.main().map(|m| m.name.clone());
        if let Some(value) = self.backlight {
            let on = builtin.is_some_and(|b| b.enabled) && !self.lid_closed;
            let sub = match (on, builtin, self.screens.is_some()) {
                (false, Some(_), true) => "built-in is off",
                _ => "built-in",
            };
            top.push(Row {
                id: BRIGHTNESS.into(),
                name: "brightness".into(),
                sub: Some(sub.into()),
                level: Some(value),
                trailing: Some(format!("{}%", (value * 100.0).round())),
                verbs: ids(&["less", "more", "less-fine", "more-fine"]),
                ..Row::default()
            });
        }
        let options = self.options();
        if !options.is_empty() {
            let current = self.current();
            let index = self.pick.unwrap_or(current).min(options.len() - 1);
            let sub = if index != current {
                "↵ to switch"
            } else {
                "the same picture on each"
            };
            top.push(Row {
                id: SHOW.into(),
                name: "show on".into(),
                sub: Some(sub.into()),
                choice: Some(Choice {
                    options,
                    index,
                    current: Some(current),
                }),
                verbs: ids(&["shorter", "longer", "apply"]),
                ..Row::default()
            });
        }
        if let (Some((scales, at)), Some(main)) = (self.scales(), self.main()) {
            let index = self.scale_pick.unwrap_or(at);
            let sub = match index != at {
                true => "↵ to apply".to_string(),
                false => format!("for {}", main.shown()),
            };
            top.push(Row {
                id: SCALE.into(),
                name: "scale".into(),
                sub: Some(sub),
                choice: Some(Choice {
                    options: scales.into_iter().map(scale_text).collect(),
                    index,
                    current: Some(at),
                }),
                verbs: ids(&["shorter", "longer", "apply"]),
                ..Row::default()
            });
        }
        let mut sections = Vec::new();
        if !top.is_empty() {
            sections.push(Section {
                title: None,
                count: None,
                rows: top,
            });
        }
        if self.screens.is_some() {
            let rows = screens
                .iter()
                .map(|s| {
                    let lidded = s.builtin() && self.lid_closed;
                    let sub = match (s.enabled && !lidded, &s.mode) {
                        (false, _) if lidded => "off · lid closed".to_string(),
                        (false, _) => "off".into(),
                        (true, m) if main.as_ref() == Some(&s.name) => {
                            let at = m.as_ref().map(|m| format!(" · {}", mode(m, true)));
                            let scale = scale_text(s.scale);
                            format!("main{} · scale {scale}", at.unwrap_or_default())
                        }
                        (true, Some(m)) => format!("mirror · {}, letterboxed", mode(m, false)),
                        (true, None) => "mirror, letterboxed".into(),
                    };
                    Row {
                        id: s.name.clone(),
                        name: s.shown(),
                        sub: Some(sub),
                        mark: s.enabled && !lidded,
                        trailing: Some(s.name.clone()),
                        ..Row::default()
                    }
                })
                .collect();
            sections.push(Section {
                title: Some("screens".into()),
                count: None,
                rows,
            });
        }
        let status = match &self.keep {
            Some(keep) => {
                let left = keep.until.saturating_sub(now).div_ceil(1000);
                Some(Status {
                    text: format!("Keep this? ↵ keeps it. Going back in {left} s."),
                    tone: Some(Tone::Attention),
                })
            }
            None => self.note.as_ref().map(|n| n.status.clone()),
        };
        (sections, status)
    }

    pub fn model(&self, now: u64) -> Model {
        let screens = self.screens.as_deref();
        let count = screens.map_or(0, <[Screen]>::len);
        match (screens, self.backlight) {
            (None, None) if self.tried => {
                return Model::absent(TITLE, "this compositor doesn't let tools change screens");
            }
            (Some(_), None) if count < 2 => {
                let mut model = Model::absent(TITLE, "one screen");
                model.unlisted = true;
                return model;
            }
            _ => {}
        }
        let (sections, status) = self.rows(now);
        let confirm = self.keep.as_ref().map(|keep| Confirm {
            row: SHOW.into(),
            verb: "keep".into(),
            seconds: Some(keep.until.saturating_sub(now).div_ceil(1000) as u32),
        });
        let any = |id: &str| sections.iter().flat_map(|s| &s.rows).any(|r| r.id == id);
        let verbs = verbs(any(BRIGHTNESS), any(SHOW) || any(SCALE), confirm.is_some());
        let external = screens
            .unwrap_or_default()
            .iter()
            .any(|s| s.enabled && !s.builtin());
        let alert = match (self.failed, &self.keep) {
            (true, _) => Some(Tone::Failed),
            (false, Some(_)) => Some(Tone::Attention),
            _ => None,
        };
        Model {
            title: TITLE.into(),
            icon: Some(Icon {
                external,
                status: alert,
            }),
            sections,
            verbs,
            status,
            confirm,
            ..Model::default()
        }
    }

    /// The model, when it differs from the one last sent. Nothing until
    /// the compositor has been tried.
    pub fn news(&mut self, now: u64) -> Option<Model> {
        if !self.tried && self.backlight.is_none() {
            return None;
        }
        let model = self.model(now);
        (self.sent.as_ref() != Some(&model)).then(|| {
            self.sent = Some(model.clone());
            model
        })
    }
}

fn verbs(slider: bool, choice: bool, keeping: bool) -> Vec<Verb> {
    use Scope::{Drawer, Row};
    let verb = |id: &str, key: &str, label: &str, scope| Verb {
        id: id.into(),
        key: key.into(),
        label: label.into(),
        scope,
        shell: None,
    };
    let mut verbs = vec![verb("move", "j/k", "move", Drawer)];
    if slider {
        for (id, key) in [
            ("less", "h"),
            ("more", "l"),
            ("less-fine", "H"),
            ("more-fine", "L"),
        ] {
            verbs.push(verb(id, key, "", Row));
        }
    }
    if choice {
        verbs.push(verb("shorter", "h", "", Row));
        verbs.push(verb("longer", "l", "", Row));
        verbs.push(verb("apply", "↵", "apply", Row));
    }
    if keeping {
        verbs.push(verb("keep", "↵", "keep", Row));
    }
    verbs.push(verb("close", "esc", "close", Drawer));
    verbs
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn screen(name: &str, model: &str, w: i32, scale: f64) -> Screen {
        Screen {
            name: name.into(),
            description: if model.is_empty() {
                String::new()
            } else {
                model.into()
            },
            make: String::new(),
            model: model.into(),
            enabled: true,
            mode: Some(Mode {
                w,
                h: w * 9 / 16,
                refresh: 60_000,
            }),
            scale,
        }
    }

    pub fn builtin() -> Screen {
        Screen {
            mode: Some(Mode {
                w: 2256,
                h: 1504,
                refresh: 60_000,
            }),
            ..screen("eDP-1", "BOE 0x0BCA", 2256, 1.5)
        }
    }

    pub fn lg() -> Screen {
        screen("DP-3", "LG 27UL850", 3840, 2.0)
    }

    /// The laptop on its desk with the LG plugged in, both on.
    pub fn docked() -> Tool {
        let mut tool = Tool::default();
        tool.backlight(Some(0.6));
        tool.screens(Some(vec![builtin(), lg()]), false, 0);
        tool
    }

    fn row<'a>(model: &'a Model, id: &str) -> &'a Row {
        model.row(id).unwrap_or_else(|| panic!("no row {id}"))
    }

    fn choice(model: &Model, id: &str) -> Choice {
        row(model, id).choice.clone().unwrap()
    }

    fn sub(model: &Model, id: &str) -> String {
        row(model, id).sub.clone().unwrap_or_default()
    }

    /// The compositor did as asked.
    fn applied(tool: &mut Tool, calls: &[Call], now: u64) {
        let Some(Call::Apply { on, .. }) = calls.first() else {
            panic!("asked for nothing: {calls:?}");
        };
        let mut screens = tool.screens.clone().unwrap();
        for s in &mut screens {
            s.enabled = on.iter().any(|(n, o)| *n == s.name && *o);
        }
        tool.screens(Some(screens), tool.lid_closed, now);
        tool.event(Event::Applied(true), now);
    }

    #[test]
    fn docked_with_both_on_the_built_in_is_main_and_the_monitor_letterboxes() {
        let tool = docked();
        let m = tool.model(0);
        assert_eq!(
            choice(&m, "show"),
            Choice {
                options: vec![
                    "both".into(),
                    "only Built-in".into(),
                    "only LG 27UL850".into()
                ],
                index: 0,
                current: Some(0),
            }
        );
        assert_eq!(sub(&m, "eDP-1"), "main · 2256×1504 @ 60 Hz · scale 1.5");
        assert_eq!(sub(&m, "DP-3"), "mirror · 3840×2160, letterboxed");
        assert_eq!(row(&m, "DP-3").trailing.as_deref(), Some("DP-3"));
        assert!(row(&m, "DP-3").mark && row(&m, "eDP-1").mark);
        assert_eq!(sub(&m, "scale"), "for Built-in");
        assert_eq!(sub(&m, "brightness"), "built-in");
        assert_eq!(row(&m, "brightness").trailing.as_deref(), Some("60%"));
        assert_eq!(
            m.icon,
            Some(Icon {
                external: true,
                status: None
            })
        );
        assert!(m.confirm.is_none() && m.status.is_none());
    }

    #[test]
    fn three_screens_are_all_3_and_each_alone() {
        let mut tool = Tool::default();
        let dell = screen("DP-1", "Dell U2720Q", 3840, 2.0);
        tool.screens(Some(vec![builtin(), lg(), dell]), false, 0);
        let options = choice(&tool.model(0), "show").options;
        assert_eq!(
            options,
            [
                "all 3",
                "only Built-in",
                "only LG 27UL850",
                "only Dell U2720Q"
            ]
        );
    }

    #[test]
    fn on_a_desktop_the_first_connector_is_main() {
        let mut tool = Tool::default();
        let dell = screen("DP-1", "Dell U2720Q", 3840, 2.0);
        let benq = screen("HDMI-A-1", "BenQ GW2780", 1920, 1.0);
        tool.screens(Some(vec![dell, benq]), false, 0);
        let m = tool.model(0);
        assert!(sub(&m, "DP-1").starts_with("main"));
        assert_eq!(sub(&m, "HDMI-A-1"), "mirror · 1920×1080, letterboxed");
        assert!(m.row("brightness").is_none());
        assert_eq!(choice(&m, "show").options[0], "both");
    }

    #[test]
    fn h_and_l_only_pick_and_enter_switches() {
        let mut tool = docked();
        assert!(tool.act(Some("show"), "longer", 0).is_empty());
        assert!(tool.act(Some("show"), "longer", 0).is_empty());
        let m = tool.model(0);
        let picked = choice(&m, "show");
        assert_eq!((picked.index, picked.current), (2, Some(0)));
        assert!(picked.pending());
        assert_eq!(sub(&m, "show"), "↵ to switch");
        // It wraps round.
        tool.act(Some("show"), "longer", 0);
        assert_eq!(choice(&tool.model(0), "show").index, 0);
        tool.act(Some("show"), "shorter", 0);
        let calls = tool.act(Some("show"), "apply", 1000);
        assert_eq!(
            calls,
            [Call::Apply {
                on: vec![("eDP-1".into(), false), ("DP-3".into(), true)],
                scale: None
            }]
        );
    }

    #[test]
    fn a_switch_that_lights_the_built_in_needs_no_keeping() {
        // Back to both, or to the built-in alone: no countdown.
        for pick in ["longer", "shorter"] {
            let mut tool = switched();
            tool.act(Some("show"), "keep", 2000);
            tool.act(Some("show"), pick, 2000);
            let calls = tool.act(Some("show"), "apply", 2000);
            assert_eq!(calls.len(), 1);
            let m = tool.model(2000);
            assert!(m.confirm.is_none(), "{pick}");
            assert!(m.verb("keep").is_none());
            assert_ne!(m.icon.unwrap().status, Some(Tone::Attention));
            applied(&mut tool, &calls, 2000);
            assert!(tool.tick(30_000).is_empty());
        }
        // Switching the built-in off still waits to be kept.
        let m = switched().model(1000);
        assert!(m.confirm.is_some());
    }

    #[test]
    fn under_a_closed_lid_a_lit_built_in_doesn_t_spare_the_countdown() {
        // The monitors failed, so the built-in is lit as a fallback under
        // the lid, and dark: switching to a monitor must wait to be kept.
        let mut tool = Tool::default();
        let dell = screen("DP-1", "Dell U2720Q", 3840, 2.0);
        let mut off_lg = lg();
        off_lg.enabled = false;
        let mut off_dell = dell.clone();
        off_dell.enabled = false;
        tool.screens(Some(vec![builtin(), off_lg, off_dell]), true, 0);
        let options = choice(&tool.model(0), "show").options;
        assert_eq!(options, ["both", "only LG 27UL850", "only Dell U2720Q"]);
        tool.act(Some("show"), "shorter", 0);
        let calls = tool.act(Some("show"), "apply", 0);
        let Some(Call::Apply { on, .. }) = calls.first() else {
            panic!("asked for nothing");
        };
        assert!(on.contains(&("DP-1".to_string(), true)));
        assert!(tool.model(0).confirm.is_some());
    }

    #[test]
    fn enter_on_what_is_already_on_does_nothing() {
        let mut tool = docked();
        assert!(tool.act(Some("show"), "apply", 0).is_empty());
        tool.act(Some("show"), "longer", 0);
        tool.act(Some("show"), "shorter", 0);
        assert!(tool.act(Some("show"), "apply", 0).is_empty());
    }

    /// Only the LG, switched to and waiting to be kept.
    fn switched() -> Tool {
        let mut tool = docked();
        tool.act(Some("show"), "longer", 0);
        tool.act(Some("show"), "longer", 0);
        let calls = tool.act(Some("show"), "apply", 1000);
        applied(&mut tool, &calls, 1000);
        tool
    }

    #[test]
    fn a_switch_waits_15_s_to_be_kept_with_the_monitor_main() {
        let tool = switched();
        let m = tool.model(1000);
        assert_eq!(
            m.confirm,
            Some(Confirm {
                row: "show".into(),
                verb: "keep".into(),
                seconds: Some(15)
            })
        );
        let status = m.status.clone().unwrap();
        assert_eq!(status.text, "Keep this? ↵ keeps it. Going back in 15 s.");
        assert_eq!(status.tone, Some(Tone::Attention));
        assert_eq!(m.icon.unwrap().status, Some(Tone::Attention));
        assert!(m.verb("keep").is_some());
        assert_eq!(sub(&m, "eDP-1"), "off");
        assert!(sub(&m, "DP-3").starts_with("main · 3840×2160 @ 60 Hz · scale 2"));
        assert_eq!(sub(&m, "scale"), "for LG 27UL850");
        assert_eq!(sub(&m, "brightness"), "built-in is off");
        assert_eq!(choice(&m, "show").index, 2);
        assert_eq!(
            tool.model(4200).status.unwrap().text,
            "Keep this? ↵ keeps it. Going back in 12 s."
        );
    }

    #[test]
    fn doing_nothing_goes_back_by_itself() {
        let mut tool = switched();
        assert!(tool.tick(15_999).is_empty());
        assert_eq!(tool.deadline(15_500), Some(16_000));
        let calls = tool.tick(16_000);
        assert_eq!(
            calls,
            [Call::Apply {
                on: vec![("eDP-1".into(), true), ("DP-3".into(), true)],
                scale: None
            }]
        );
        applied(&mut tool, &calls, 16_000);
        let m = tool.model(16_000);
        assert!(m.confirm.is_none());
        assert_eq!(
            m.status.clone().unwrap().text,
            "went back: not kept in time"
        );
        assert_eq!(choice(&m, "show").index, 0);
    }

    #[test]
    fn enter_keeps_and_escape_or_closing_goes_back_at_once() {
        let mut tool = switched();
        assert!(tool.act(Some("show"), "keep", 2000).is_empty());
        let m = tool.model(2000);
        assert!(m.confirm.is_none() && m.verb("keep").is_none());
        assert_eq!(m.status.clone().unwrap().text, "kept");
        assert!(tool.tick(20_000).is_empty());

        let mut tool = switched();
        let calls = tool.cancel("show", 3000);
        assert_eq!(calls.len(), 1);
        assert_eq!(tool.model(3000).status.unwrap().text, "went back");
        // Said twice, it is nothing the second time.
        assert!(tool.cancel("show", 3000).is_empty());
    }

    #[test]
    fn while_waiting_to_be_kept_the_choice_doesn_t_move() {
        let mut tool = switched();
        assert!(tool.act(Some("show"), "longer", 2000).is_empty());
        assert!(tool.act(Some("show"), "apply", 2000).is_empty());
        assert_eq!(choice(&tool.model(2000), "show").index, 2);
    }

    #[test]
    fn a_switch_the_compositor_refuses_says_so_and_changes_nothing() {
        let mut tool = docked();
        tool.act(Some("show"), "longer", 0);
        tool.act(Some("show"), "longer", 0);
        tool.act(Some("show"), "apply", 0);
        tool.event(Event::Applied(false), 0);
        let m = tool.model(0);
        assert!(m.confirm.is_none());
        let status = m.status.clone().unwrap();
        assert_eq!(
            status.text,
            "LG 27UL850 couldn't be switched on. The compositor answered failed, and nothing changed."
        );
        assert_eq!(status.tone, Some(Tone::Failed));
        assert_eq!(m.icon.unwrap().status, Some(Tone::Failed));
        assert_eq!(choice(&m, "show").index, 0);
    }

    #[test]
    fn a_scale_is_picked_then_applied_with_no_countdown() {
        let mut tool = docked();
        tool.act(Some("scale"), "shorter", 0);
        let m = tool.model(0);
        let scale = choice(&m, "scale");
        assert_eq!(scale.options, ["1", "1.25", "1.5", "1.75", "2"]);
        assert_eq!((scale.index, scale.current), (1, Some(2)));
        assert_eq!(sub(&m, "scale"), "↵ to apply");
        let calls = tool.act(Some("scale"), "apply", 0);
        assert_eq!(
            calls,
            [Call::Apply {
                on: vec![("eDP-1".into(), true), ("DP-3".into(), true)],
                scale: Some(("eDP-1".into(), 1.25))
            }]
        );
        tool.event(Event::Applied(true), 0);
        let m = tool.model(0);
        assert!(m.confirm.is_none());
        assert_eq!(m.status.clone().unwrap().text, "scale 1.25 on Built-in");
        // Steps stop at the ends.
        for _ in 0..9 {
            tool.act(Some("scale"), "longer", 0);
        }
        assert_eq!(choice(&tool.model(0), "scale").index, 4);
    }

    #[test]
    fn a_scale_not_offered_is_added_where_it_belongs() {
        let mut tool = Tool::default();
        let mut phone = builtin();
        phone.scale = 3.0;
        tool.screens(Some(vec![phone, lg()]), false, 0);
        let scale = choice(&tool.model(0), "scale");
        assert_eq!(scale.options, ["1", "1.25", "1.5", "1.75", "2", "3"]);
        assert_eq!(scale.current, Some(5));
    }

    #[test]
    fn brightness_steps_by_5_and_1_and_stops_at_the_floor() {
        let mut tool = docked();
        assert_eq!(
            tool.act(Some("brightness"), "more", 0),
            [Call::Brightness(0.65)]
        );
        assert_eq!(
            tool.act(Some("brightness"), "less-fine", 0),
            [Call::Brightness(0.64)]
        );
        tool.backlight(Some(0.03));
        assert_eq!(
            tool.act(Some("brightness"), "less", 0),
            [Call::Brightness(0.0)]
        );
        assert_eq!(
            tool.act(Some("brightness"), "less", 0),
            [Call::Brightness(0.0)]
        );
        let m = tool.model(0);
        assert_eq!(m.status.clone().unwrap().text, "lowest brightness");
        assert_eq!(row(&m, "brightness").trailing.as_deref(), Some("0%"));
        tool.backlight(Some(1.0));
        assert_eq!(
            tool.act(Some("brightness"), "more", 0),
            [Call::Brightness(1.0)]
        );
    }

    #[test]
    fn a_dragged_slider_sets_the_brightness() {
        let mut tool = docked();
        assert_eq!(tool.set("brightness", 0.42), [Call::Brightness(0.42)]);
        assert_eq!(tool.set("brightness", 7.0), [Call::Brightness(1.0)]);
        assert!(tool.set("scale", 0.5).is_empty());
        let mut none = Tool::default();
        none.screens(Some(vec![builtin(), lg()]), false, 0);
        assert!(none.set("brightness", 0.5).is_empty());
    }

    #[test]
    fn with_the_lid_closed_the_built_in_is_off_and_out_of_the_choices() {
        let mut tool = Tool::default();
        tool.backlight(Some(0.6));
        let mut lidded = builtin();
        lidded.enabled = false;
        tool.screens(Some(vec![lidded, lg()]), true, 0);
        let m = tool.model(0);
        assert_eq!(sub(&m, "eDP-1"), "off · lid closed");
        assert!(!row(&m, "eDP-1").mark);
        // One screen to pick from is nothing to pick.
        assert!(m.row("show").is_none());
        assert!(sub(&m, "DP-3").starts_with("main"));
        assert_eq!(sub(&m, "brightness"), "built-in is off");
        // A third monitor gives a choice without the built-in.
        let dell = screen("DP-1", "Dell U2720Q", 3840, 2.0);
        let mut lidded = builtin();
        lidded.enabled = false;
        tool.screens(Some(vec![lidded, lg(), dell]), true, 0);
        let options = choice(&tool.model(0), "show").options;
        assert_eq!(options, ["both", "only LG 27UL850", "only Dell U2720Q"]);
        tool.act(Some("show"), "longer", 0);
        let calls = tool.act(Some("show"), "apply", 0);
        assert_eq!(
            calls,
            [Call::Apply {
                on: vec![
                    ("eDP-1".into(), false),
                    ("DP-3".into(), true),
                    ("DP-1".into(), false)
                ],
                scale: None
            }]
        );
    }

    #[test]
    fn a_monitor_plugged_in_mirrors_and_brings_the_choice() {
        let mut tool = Tool::default();
        tool.backlight(Some(0.6));
        tool.screens(Some(vec![builtin()]), false, 0);
        let m = tool.model(0);
        assert!(m.row("show").is_none());
        assert!(!m.icon.unwrap().external);
        tool.screens(Some(vec![builtin(), lg()]), false, 0);
        let m = tool.model(0);
        assert_eq!(choice(&m, "show").shown(), "both");
        assert!(m.icon.unwrap().external);
    }

    #[test]
    fn a_monitor_connected_and_off_still_offers_the_choice() {
        let mut tool = Tool::default();
        let mut off = lg();
        off.enabled = false;
        tool.screens(Some(vec![builtin(), off]), false, 0);
        let m = tool.model(0);
        assert_eq!(choice(&m, "show").shown(), "only Built-in");
        assert_eq!(sub(&m, "DP-3"), "off");
        assert!(!m.icon.unwrap().external);
    }

    #[test]
    fn unplugging_the_only_screen_on_says_the_built_in_is_back() {
        let mut tool = switched();
        tool.act(Some("show"), "keep", 2000);
        tool.screens(Some(vec![builtin()]), false, 3000);
        let m = tool.model(3000);
        let status = m.status.clone().unwrap();
        assert_eq!(
            status.text,
            "LG 27UL850 was unplugged. Showing on the built-in screen."
        );
        assert_eq!(status.tone, Some(Tone::Attention));
        // Unplugged mid-countdown, it goes back with what is still there,
        // and the line about the unplugging stays.
        let mut tool = switched();
        tool.screens(Some(vec![builtin()]), false, 3000);
        assert_eq!(
            tool.tick(3000),
            [Call::Apply {
                on: vec![("eDP-1".into(), true)],
                scale: None
            }]
        );
        let m = tool.model(3000);
        assert!(m.confirm.is_none());
        assert!(m
            .status
            .unwrap()
            .text
            .starts_with("LG 27UL850 was unplugged"));
        assert!(tool.tick(20_000).is_empty());
    }

    #[test]
    fn a_screen_plugged_in_mid_countdown_sends_the_switch_back_and_says_so() {
        let mut tool = switched();
        let mut off = builtin();
        off.enabled = false;
        let dell = screen("DP-1", "Dell U2720Q", 3840, 2.0);
        tool.screens(Some(vec![off, lg(), dell]), false, 4000);
        assert_eq!(tool.deadline(4000), Some(4001));
        let calls = tool.tick(4000);
        assert_eq!(
            calls,
            [Call::Apply {
                on: vec![("eDP-1".into(), true), ("DP-3".into(), true)],
                scale: None
            }]
        );
        let status = tool.model(4000).status.unwrap();
        assert_eq!(status.text, "The screens changed, so it went back.");
        assert_eq!(status.tone, Some(Tone::Attention));
    }

    #[test]
    fn one_configuration_is_in_flight_at_a_time() {
        let mut tool = docked();
        tool.act(Some("scale"), "shorter", 0);
        assert_eq!(tool.act(Some("scale"), "apply", 0).len(), 1);
        // Asked again before the answer: nothing, for scale or show.
        tool.act(Some("scale"), "shorter", 0);
        assert!(tool.act(Some("scale"), "apply", 0).is_empty());
        tool.act(Some("show"), "longer", 0);
        tool.act(Some("show"), "longer", 0);
        assert!(tool.act(Some("show"), "apply", 0).is_empty());
        tool.event(Event::Applied(true), 0);
        assert_eq!(tool.act(Some("show"), "apply", 0).len(), 1);
        // And no scale while a switch waits to be kept.
        tool.event(Event::Applied(true), 0);
        tool.act(Some("scale"), "shorter", 0);
        assert!(tool.act(Some("scale"), "apply", 0).is_empty());
        // A compositor gone answers nothing; asking is open again.
        let mut lost = docked();
        lost.act(Some("scale"), "shorter", 0);
        lost.act(Some("scale"), "apply", 0);
        lost.screens(None, false, 0);
        lost.screens(Some(vec![builtin(), lg()]), false, 0);
        lost.act(Some("scale"), "shorter", 0);
        assert_eq!(lost.act(Some("scale"), "apply", 0).len(), 1);
    }

    #[test]
    fn one_screen_and_no_backlight_is_absent_and_unlisted() {
        let mut tool = Tool::default();
        assert!(
            tool.news(0).is_none(),
            "nothing until the compositor is tried"
        );
        tool.screens(
            Some(vec![screen("DP-1", "Dell U2720Q", 3840, 2.0)]),
            false,
            0,
        );
        let m = tool.news(0).unwrap();
        assert_eq!(m.absent.as_deref(), Some("one screen"));
        assert!(m.unlisted);
        // A second monitor brings it back.
        let dell = screen("DP-1", "Dell U2720Q", 3840, 2.0);
        let benq = screen("HDMI-A-1", "BenQ GW2780", 1920, 1.0);
        tool.screens(Some(vec![dell, benq]), false, 0);
        assert!(tool.news(0).unwrap().absent.is_none());
        assert!(tool.news(0).is_none(), "the same model is no news");
    }

    #[test]
    fn no_output_management_and_no_backlight_is_absent_and_listed() {
        let mut tool = Tool::default();
        tool.screens(None, false, 0);
        let m = tool.model(0);
        assert_eq!(
            m.absent.as_deref(),
            Some("this compositor doesn't let tools change screens")
        );
        assert!(!m.unlisted);
        // With a backlight there is still the brightness to set.
        tool.backlight(Some(0.5));
        let m = tool.model(0);
        assert!(m.absent.is_none());
        assert_eq!(sub(&m, "brightness"), "built-in");
        assert!(m.row("show").is_none() && m.sections.len() == 1);
    }

    #[test]
    fn a_laptop_alone_has_brightness_and_its_scale() {
        let mut tool = Tool::default();
        tool.backlight(Some(0.6));
        tool.screens(Some(vec![builtin()]), false, 0);
        let m = tool.model(0);
        assert!(m.absent.is_none() && m.row("show").is_none());
        assert!(m.row("scale").is_some());
        assert!(m.row("brightness").is_some());
        assert_eq!(m.icon.unwrap(), Icon::default());
    }

    #[test]
    fn a_screen_s_name_is_plain_text_and_not_too_long() {
        let mut s = lg();
        s.description = format!("LG\u{7}{}", "x".repeat(80));
        assert_eq!(s.shown().len(), 40);
        s.description.clear();
        s.make = "GSM".into();
        s.model = "27UL850".into();
        assert_eq!(s.shown(), "GSM 27UL850");
        s.make.clear();
        s.model.clear();
        assert_eq!(s.shown(), "DP-3");
    }

    #[test]
    fn the_footer_s_verbs_follow_the_rows() {
        let tool = docked();
        let m = tool.model(0);
        let verbs: Vec<&str> = m.verbs.iter().map(|v| v.id.as_str()).collect();
        assert_eq!(
            verbs,
            [
                "move",
                "less",
                "more",
                "less-fine",
                "more-fine",
                "shorter",
                "longer",
                "apply",
                "close"
            ]
        );
    }
}
