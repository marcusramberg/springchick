//! A shell's half of a drawer, with no drawing in it: the selection, the
//! keys, the text being typed and where everything sits. A shell feeds it
//! each [`Model`] and its input, sends on the [`Message`]s it hands back, and
//! paints the [`Layout`]. The clock's drawer, which has no tool, is in
//! [`clock`].

#![forbid(unsafe_code)]

mod chart;
pub mod clock;
mod ease;
mod layout;
mod qr;

use sc_controls_model::{
    Message, Model, PromptKind, Row, Scope, SecretString, ShellVerb, LESS, LESS_FINE, MORE,
    MORE_FINE, MUTE,
};
use zeroize::Zeroize;

pub use chart::{ninths, Chart, Grade};
pub use ease::{cubic_bezier, ease, ease_out};
pub use layout::{
    ago, elide, metrics, wrap, ChartBox, CodeLine, Fit, Hint, Hit, Item, Layout, Measure, MeterBox,
    PadKey, PromptBox, QrBox, Rect, RowBox, StatusBlock, SwitchRow,
};
pub use qr::Qr;

/// Only opening animates: the drawer slides this far in from the rail's
/// side over this long, fading up.
pub const ENTER_SECS: f32 = 0.18;
pub const ENTER_SLIDE: f32 = 24.0;
/// The desktop behind an open drawer, of its brightness.
pub const DESK_DIM: f32 = 0.6;
/// The switch's knob, from one side to the other.
const KNOB_SECS: f32 = 0.14;
/// Room for any WPA password without the buffer moving.
const TYPED: usize = 256;
/// How long a row says `copied` or `opened` in place of its trailing text.
pub const FLASH_SECS: f32 = 1.5;
/// A slider being dragged tells its tool no more often than this.
pub const SET_SECS: f32 = 0.05;

/// A slider under a finger: its level, and whether the tool has yet to hear it.
struct Slide {
    row: String,
    level: f32,
    held: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Escape,
    Up,
    Down,
    Backspace,
}

/// Something a verb leaves to the shell: its clipboard, its browser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellAction {
    pub verb: ShellVerb,
    /// What to copy, or the http(s) link to open.
    pub value: String,
}

/// What a key or click came to.
#[derive(Debug, Default)]
pub struct Outcome {
    /// For the tool, in order.
    pub messages: Vec<Message>,
    /// For the shell itself to do. The tool is told nothing of these.
    pub shell: Vec<ShellAction>,
    /// The drawer closes.
    pub close: bool,
    /// The key meant something here.
    pub handled: bool,
}

/// One open drawer. A drawer opened again starts from a new one.
pub struct Shell {
    selected: Option<String>,
    /// Where `selected` was, for when it goes.
    index: usize,
    typed: String,
    /// The prompt `typed` answers: its row and error.
    asked: Option<(String, Option<String>)>,
    scroll: f32,
    /// The list scrolls to its selection at the next layout.
    follow: bool,
    hover: Option<Hit>,
    age: f32,
    knob: Option<f32>,
    on: bool,
    /// The row a shell verb was just done on, its word, and the seconds left.
    flash: Option<(String, &'static str, f32)>,
    /// The time to say how long ago from, when not the clock's.
    now: Option<u64>,
    slide: Option<Slide>,
    /// When, by `age`, a slider's level was last sent.
    set_at: Option<f32>,
    /// How the drawer is cut where it is shown.
    pub fit: Fit,
}

impl Default for Shell {
    fn default() -> Self {
        Shell {
            selected: None,
            index: 0,
            typed: String::with_capacity(TYPED),
            asked: None,
            scroll: 0.0,
            follow: true,
            hover: None,
            age: 0.0,
            knob: None,
            on: false,
            flash: None,
            now: None,
            slide: None,
            set_at: None,
            fit: Fit::RAIL,
        }
    }
}

/// The rows the selection moves between: those with a verb.
fn pickable<I>(model: &Model<I>) -> impl Iterator<Item = &Row> {
    model.rows().filter(|row| !row.verbs.is_empty())
}

impl Drop for Shell {
    fn drop(&mut self) {
        self.typed.zeroize();
    }
}

impl Shell {
    /// Takes in a new model: the highlight stays on its row by id, and when
    /// that row is gone it moves to the row now in its place.
    pub fn sync<I>(&mut self, model: &Model<I>) {
        let found = self
            .selected
            .as_ref()
            .and_then(|id| pickable(model).position(|r| &r.id == id));
        let index = found.unwrap_or(self.index);
        let count = pickable(model).count();
        let index = index.min(count.saturating_sub(1));
        let selected = pickable(model).nth(index).map(|r| r.id.clone());
        if selected != self.selected || index != self.index {
            self.follow = true;
        }
        self.selected = selected;
        self.index = index;

        let asked = model
            .prompt
            .as_ref()
            .map(|p| (p.row.clone(), p.error.clone()));
        if asked != self.asked {
            self.typed.zeroize();
            self.follow = true;
            self.asked = asked;
        }

        self.on = model.switch.as_ref().is_some_and(|s| s.on);
        if self.knob.is_none() {
            self.knob = Some(if self.on { 1.0 } else { 0.0 });
        }
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// Characters typed into the open prompt.
    pub fn typed(&self) -> usize {
        self.typed.chars().count()
    }

    /// A key with no modifier held. While a prompt is open every key goes to
    /// its field.
    pub fn key<I>(&mut self, model: &Model<I>, key: Key) -> Outcome {
        self.sync(model);
        let mut out = Outcome {
            handled: true,
            ..Outcome::default()
        };
        if let Some(prompt) = &model.prompt {
            let row = prompt.row.clone();
            let kind = prompt.kind;
            match key {
                // A code to type elsewhere has nothing to send from here.
                Key::Enter if !matches!(kind, PromptKind::Show | PromptKind::Finger) => {
                    out.messages.push(Message::Answer {
                        row,
                        text: self.take_typed(),
                    })
                }
                Key::Escape => {
                    self.typed.zeroize();
                    out.messages.push(Message::Cancel { row });
                }
                Key::Backspace if kind.typed() => {
                    self.typed.pop();
                }
                Key::Char(c) if kind == PromptKind::Number && !c.is_ascii_digit() => {}
                Key::Char(c) if kind.typed() && !c.is_control() => self.push(c),
                Key::Char(c) if kind == PromptKind::Finger => {
                    let verb = other_ways(model, &row).find(|v| is(&v.key, c));
                    out.messages.extend(verb.map(|v| Message::Act {
                        row: Some(row.clone()),
                        verb: v.id.clone(),
                    }));
                }
                _ => {}
            }
            return out;
        }

        // A change already made takes only Enter (keep) and Escape (undo).
        if let Some(confirm) = model.confirm.as_ref().filter(|c| c.seconds.is_some()) {
            match key {
                Key::Enter => out.messages.push(Message::Act {
                    row: Some(confirm.row.clone()),
                    verb: confirm.verb.clone(),
                }),
                Key::Escape => out.messages.push(Message::Cancel {
                    row: confirm.row.clone(),
                }),
                _ => {}
            }
            return out;
        }

        // Only its own key, again, confirms.
        if let Some(confirm) = &model.confirm {
            let again = model.verb(&confirm.verb).map(|v| v.key.as_str());
            let repeats = matches!(key, Key::Char(c) if again.is_some_and(|key| is(key, c)));
            if !repeats && key != Key::Escape {
                out.messages.push(Message::Cancel {
                    row: confirm.row.clone(),
                });
            }
        }

        let count = pickable(model).count();
        let row = pickable(model).nth(self.index);
        match key {
            Key::Escape => match &model.confirm {
                Some(confirm) => out.messages.push(Message::Cancel {
                    row: confirm.row.clone(),
                }),
                None => out.close = true,
            },
            Key::Down | Key::Char('j') if count > 0 => self.select(model, self.index + 1),
            Key::Up | Key::Char('k') if count > 0 => {
                self.select(model, self.index.saturating_sub(1))
            }
            Key::Enter => {
                if let Some(verb) = primary(model, row) {
                    self.run(model, row, verb, &mut out);
                }
            }
            // A slider's keys are the same in every drawer.
            Key::Char(c) if slider_verb(row, c).is_some() => {
                if let Some(verb) = slider_verb(row, c) {
                    self.run(model, row, verb, &mut out);
                }
            }
            Key::Char(c) => {
                // Several verbs may share a key: the one this row answers.
                let answers = |v: &&sc_controls_model::Verb| match v.scope {
                    Scope::Drawer => true,
                    Scope::Row => row.is_some_and(|r| r.verbs.contains(&v.id)),
                };
                let typed = |v: &&sc_controls_model::Verb| v.key != ENTER && is(&v.key, c);
                // A row's own key picks it from anywhere, and is Enter on it.
                let keyed = |r: &Row| r.key.as_deref().is_some_and(|key| is(key, c));
                match model.verbs.iter().filter(typed).find(answers) {
                    Some(verb) => self.run(model, row, &verb.id, &mut out),
                    None => match pickable(model).position(keyed) {
                        Some(index) => {
                            self.select(model, index);
                            let row = pickable(model).nth(index);
                            if let Some(verb) = primary(model, row) {
                                self.run(model, row, verb, &mut out);
                            }
                        }
                        None => out.handled = false,
                    },
                }
            }
            _ => out.handled = false,
        }
        out
    }

    /// Does the verb `id`: a shell verb here, any other by telling the tool.
    fn run<I>(&mut self, model: &Model<I>, row: Option<&Row>, id: &str, out: &mut Outcome) {
        let Some(verb) = model.verb(id) else {
            return;
        };
        let row = row.filter(|_| verb.scope == Scope::Row);
        let Some(kind) = verb.shell else {
            return out.messages.push(Message::Act {
                row: row.map(|r| r.id.clone()),
                verb: verb.id.clone(),
            });
        };
        let Some((row, value)) = row.and_then(|r| Some((r, r.values.get(id)?))) else {
            return;
        };
        // Only a link to the web is opened, whatever a tool says.
        let web = value.starts_with("https://") || value.starts_with("http://");
        if kind == ShellVerb::Open && !web {
            return;
        }
        out.shell.push(ShellAction {
            verb: kind,
            value: value.clone(),
        });
        if kind == ShellVerb::Focus {
            out.close = true;
            return;
        }
        self.flash = Some((row.id.clone(), kind.done(), FLASH_SECS));
    }

    /// Says how long ago from `now`, seconds since 1970, in place of the
    /// clock: for a picture of a drawer at a given time.
    pub fn at(&mut self, now: u64) {
        self.now = Some(now);
    }

    /// A click or tap at `hit`.
    pub fn click<I>(&mut self, model: &Model<I>, hit: &Hit) -> Outcome {
        self.sync(model);
        let mut out = Outcome {
            handled: true,
            ..Outcome::default()
        };
        let keeping = model.confirm.as_ref().filter(|c| c.seconds.is_some());
        match hit {
            Hit::Key(key) => return self.key(model, *key),
            // While a change waits to be kept, a press on a row keeps it.
            Hit::Row(_) | Hit::Slider(_) if keeping.is_some() => {
                if let Some(confirm) = keeping {
                    out.messages.push(Message::Act {
                        row: Some(confirm.row.clone()),
                        verb: confirm.verb.clone(),
                    });
                }
            }
            Hit::Row(id) => {
                if let Some(index) = pickable(model).position(|r| &r.id == id) {
                    self.select(model, index);
                    let row = pickable(model).nth(index);
                    if let Some(verb) = primary(model, row) {
                        self.run(model, row, verb, &mut out);
                    }
                }
            }
            // The level is for `slide`, which has where along it.
            Hit::Slider(id) => {
                if let Some(index) = pickable(model).position(|r| &r.id == id) {
                    self.select(model, index);
                }
            }
            Hit::Switch => {
                let verb = model
                    .verbs
                    .iter()
                    .find(|v| v.scope == Scope::Drawer && v.key == SWITCH);
                out.messages.extend(verb.map(|v| Message::Act {
                    row: None,
                    verb: v.id.clone(),
                }));
            }
            Hit::Inside => {}
            Hit::Outside => {
                out.messages = self.close(model);
                out.close = true;
            }
        }
        out
    }

    /// The drawer is closing: what is still open is cancelled, and nothing
    /// typed is kept.
    pub fn close<I>(&mut self, model: &Model<I>) -> Vec<Message> {
        self.closing(model, true)
    }

    /// The drawer is going with nobody having closed it (the rail went, the
    /// screen locked): as [`Shell::close`], but a change waiting to be kept is
    /// left to its tool's clock.
    pub fn put_away<I>(&mut self, model: &Model<I>) -> Vec<Message> {
        self.closing(model, false)
    }

    fn closing<I>(&mut self, model: &Model<I>, by_hand: bool) -> Vec<Message> {
        self.typed.zeroize();
        let confirm = model
            .confirm
            .as_ref()
            .filter(|c| by_hand || c.seconds.is_none());
        let row = match (&model.prompt, confirm) {
            (Some(prompt), _) => Some(&prompt.row),
            (None, Some(confirm)) => Some(&confirm.row),
            (None, None) => None,
        };
        row.map(|row| Message::Cancel { row: row.clone() })
            .into_iter()
            .collect()
    }

    /// A press or drag on the slider `row`, at `level` ([`Layout::level_at`]).
    /// The tool hears [`Message::Set`] at most every [`SET_SECS`]; the rest
    /// waits for [`Shell::due`] or [`Shell::release`].
    pub fn slide<I>(&mut self, model: &Model<I>, row: &str, level: f32) -> Outcome {
        self.sync(model);
        let mut out = Outcome::default();
        // A change waiting to be kept or gone back on holds the drawer.
        if model.confirm.is_some() {
            return out;
        }
        let Some(index) = pickable(model).position(|r| r.id == row && r.is_slider()) else {
            return out;
        };
        self.select(model, index);
        out.handled = true;
        self.slide = Some(Slide {
            row: row.into(),
            level: level.clamp(0.0, 1.0),
            held: true,
        });
        out.messages = self.due();
        out
    }

    /// The finger lifted: the tool hears the level it was let go at, if
    /// it hasn't yet.
    pub fn release(&mut self) -> Outcome {
        let mut out = Outcome::default();
        if let Some(slide) = self.slide.take() {
            out.handled = true;
            if slide.held {
                self.set_at = Some(self.age);
                out.messages.push(Message::Set {
                    row: slide.row,
                    level: slide.level,
                });
            }
        }
        out
    }

    /// A slider's level held back while it was dragged, now that it may be
    /// sent: for the shell to send each frame.
    pub fn due(&mut self) -> Vec<Message> {
        let ready = self
            .set_at
            .is_none_or(|at| self.age - at >= SET_SECS - f32::EPSILON);
        match self.slide.as_mut().filter(|s| s.held && ready) {
            Some(slide) => {
                slide.held = false;
                self.set_at = Some(self.age);
                vec![Message::Set {
                    row: slide.row.clone(),
                    level: slide.level,
                }]
            }
            None => Vec::new(),
        }
    }

    /// The slider under a finger, and where it has it.
    pub fn sliding(&self) -> Option<(&str, f32)> {
        self.slide.as_ref().map(|s| (s.row.as_str(), s.level))
    }

    /// What the pointer is over.
    pub fn hover(&mut self, hit: Option<Hit>) {
        self.hover = hit;
    }

    /// A wheel or a finger on the list, logical px down its content.
    pub fn scroll_by(&mut self, dy: f32) {
        self.scroll += dy;
        self.follow = false;
    }

    /// Moves time on by `dt` seconds. True while something is still moving.
    pub fn tick(&mut self, dt: f32) -> bool {
        self.age += dt;
        let target = if self.on { 1.0 } else { 0.0 };
        // A drawer opens with its knob where it belongs.
        let knob = self.knob.map(|knob| {
            let step = dt / KNOB_SECS;
            if knob < target {
                (knob + step).min(target)
            } else {
                (knob - step).max(target)
            }
        });
        self.knob = knob;
        if let Some((_, _, left)) = &mut self.flash {
            *left -= dt;
            if *left <= 0.0 {
                self.flash = None;
            }
        }
        // And a slider's level waits for its turn to be sent.
        let held = self.slide.as_ref().is_some_and(|s| s.held);
        self.age < ENTER_SECS
            || knob.is_some_and(|knob| knob != target)
            || self.flash.is_some()
            || held
    }

    /// The row a shell verb was just done on, and what it says of it.
    pub fn flash(&self) -> Option<(&str, &'static str)> {
        self.flash
            .as_ref()
            .map(|(row, says, _)| (row.as_str(), *says))
    }

    /// How far the opening has come: its offset along x, and its opacity.
    pub fn entering(&self) -> (f32, f32) {
        let t = ease_out((self.age / ENTER_SECS).clamp(0.0, 1.0));
        (-ENTER_SLIDE * (1.0 - t), t)
    }

    /// Where everything sits, in a drawer no taller than `max_height`.
    pub fn layout<I>(
        &mut self,
        model: &Model<I>,
        measure: &dyn Measure,
        max_height: f32,
    ) -> Layout {
        self.sync(model);
        let knob = ease(self.knob.unwrap_or(0.0));
        let view = layout::View {
            fit: self.fit,
            selected: self.selected.as_deref(),
            hover: self.hover.as_ref(),
            typed: self.typed(),
            scroll: self.scroll,
            follow: self.follow,
            knob,
            flash: self.flash(),
            now: self.now.unwrap_or_else(sc_env::unix_secs),
            dragging: self.sliding(),
        };
        let layout = layout::layout(model, &view, measure, max_height);
        self.scroll = layout.scroll;
        self.follow = false;
        layout
    }

    fn select<I>(&mut self, model: &Model<I>, index: usize) {
        if let Some(row) = pickable(model)
            .nth(index)
            .or_else(|| pickable(model).last())
        {
            self.index = pickable(model)
                .position(|r| r.id == row.id)
                .unwrap_or_default();
            self.selected = Some(row.id.clone());
            self.follow = true;
        }
    }

    /// One more character; a buffer that has to grow leaves no copy behind.
    fn push(&mut self, c: char) {
        if self.typed.len() + c.len_utf8() > self.typed.capacity() {
            let mut bigger = String::with_capacity(self.typed.capacity().max(TYPED) * 2);
            bigger.push_str(&self.typed);
            self.typed.zeroize();
            self.typed = bigger;
        }
        self.typed.push(c);
    }

    /// The text typed, as the one copy there is.
    fn take_typed(&mut self) -> SecretString {
        // Exactly as long as it is, so boxing it moves nothing.
        let mut exact = String::with_capacity(self.typed.len());
        exact.push_str(&self.typed);
        self.typed.zeroize();
        SecretString::from(exact)
    }
}

/// The key every row's main verb has.
const ENTER: &str = "↵";
/// The key that flips the switch, in every drawer that has one.
const SWITCH: &str = "t";

/// `key`, as a model spells it, is the character `c`.
fn is(key: &str, c: char) -> bool {
    key == &*c.encode_utf8(&mut [0; 4])
}

/// The verb the slider `row` has on its own key `c`, if any.
fn slider_verb(row: Option<&Row>, c: char) -> Option<&'static str> {
    let row = row.filter(|row| row.is_slider())?;
    let verb = match c {
        'h' => LESS,
        'l' => MORE,
        'H' => LESS_FINE,
        'L' => MORE_FINE,
        'm' => MUTE,
        _ => return None,
    };
    row.verbs.iter().any(|v| v == verb).then_some(verb)
}

/// The verb Enter or a click does on `row`.
fn primary<'a, I>(model: &Model<I>, row: Option<&'a Row>) -> Option<&'a str> {
    let enters = |id: &&String| model.verb(id).is_some_and(|v| v.key == ENTER);
    row?.verbs.iter().find(enters).map(String::as_str)
}

/// What answers a prompt for a finger besides the finger.
fn other_ways<'a, I>(
    model: &'a Model<I>,
    row: &str,
) -> impl Iterator<Item = &'a sc_controls_model::Verb> {
    let verbs = model.row(row).map_or(&[][..], |row| &row.verbs);
    verbs.iter().filter_map(|id| model.verb(id))
}

/// The footer's keys: the drawer's verbs and the selected row's, or the
/// field's while a prompt is open.
pub fn footer<I>(model: &Model<I>, selected: Option<&str>) -> Vec<(String, String)> {
    if let Some(prompt) = &model.prompt {
        let pair = |enter: &str, esc: &str| match enter.is_empty() {
            true => vec![("esc".into(), esc.into())],
            false => vec![(ENTER.into(), enter.into()), ("esc".into(), esc.into())],
        };
        if let Some(enter) = &prompt.enter {
            return pair(enter, prompt.cancel.as_deref().unwrap_or("cancel"));
        }
        return match prompt.kind {
            // A password joins a network; anything else typed is sent.
            PromptKind::Text if prompt.secret => pair("join", "cancel"),
            PromptKind::Text | PromptKind::Number => pair("send", "cancel"),
            PromptKind::Compare => pair("yes", "no"),
            PromptKind::Show => pair("", "cancel"),
            PromptKind::Finger => {
                let mut keys: Vec<_> = other_ways(model, &prompt.row)
                    .map(|v| (v.key.clone(), v.label.clone()))
                    .collect();
                keys.extend(pair("", "cancel"));
                keys
            }
        };
    }
    if let Some(confirm) = model.confirm.as_ref().filter(|c| c.seconds.is_some()) {
        let keep = model
            .verb(&confirm.verb)
            .map(|v| v.label.as_str())
            .filter(|label| !label.is_empty())
            .unwrap_or("keep");
        return vec![
            (ENTER.into(), keep.into()),
            ("esc".into(), "go back".into()),
        ];
    }
    let row = selected.and_then(|id| model.row(id));
    let any = pickable(model).next().is_some();
    let stepping = [LESS, MORE, LESS_FINE, MORE_FINE];
    let mut keys: Vec<(String, String)> = model
        .verbs
        .iter()
        // A verb with no label has no room in the footer, and a slider's
        // steps are named as one below.
        .filter(|v| !v.label.is_empty() && !stepping.contains(&v.id.as_str()))
        .filter(|v| match v.scope {
            Scope::Drawer => v.id != "move" || any,
            Scope::Row => row.is_some_and(|r| r.verbs.contains(&v.id)),
        })
        .map(|v| (v.key.clone(), v.label.clone()))
        .collect();
    // A row's choice is stepped through with the same two keys everywhere;
    // one that waits for Enter is only picked from with them.
    if let Some(choice) = row.and_then(|r| r.choice.as_ref()) {
        let does = if choice.current.is_some() {
            "pick"
        } else {
            "change"
        };
        keys.insert(1.min(keys.len()), ("h/l".into(), does.into()));
    }
    // And a slider's: by what its tool calls a step up, or else `change`.
    if let Some(row) = row.filter(|r| r.is_slider()) {
        let named = |id: &str, or: &str| -> String {
            let label = model.verb(id).map(|v| v.label.as_str()).unwrap_or("");
            match label {
                "" => or.into(),
                label => label.into(),
            }
        };
        let mut steps = vec![("h/l".to_string(), named(MORE, "change"))];
        if row.verbs.iter().any(|v| v == LESS_FINE || v == MORE_FINE) {
            steps.push(("H/L".into(), named(MORE_FINE, "fine")));
        }
        let at = 1.min(keys.len());
        keys.splice(at..at, steps);
    }
    keys
}

#[cfg(test)]
pub(crate) mod fixtures {
    use sc_controls_model::{Confirm, Model, Prompt, Row, Scope, Section, Switch, Verb};

    pub fn verb(id: &str, key: &str, scope: Scope) -> Verb {
        Verb {
            id: id.into(),
            key: key.into(),
            label: id.into(),
            scope,
            shell: None,
        }
    }

    pub fn row(id: &str, verbs: &[&str]) -> Row {
        Row {
            id: id.into(),
            name: id.into(),
            sub: Some("wpa2".into()),
            trailing: Some("81%".into()),
            verbs: verbs.iter().map(|v| v.to_string()).collect(),
            ..Row::default()
        }
    }

    /// Two known networks, the first connected, and `nearby` more.
    pub fn model(nearby: usize) -> Model<()> {
        let known = vec![
            Row {
                mark: true,
                ..row("home-5G", &["disconnect", "forget"])
            },
            row("home", &["connect", "forget"]),
        ];
        let nearby: Vec<Row> = (0..nearby)
            .map(|i| row(&format!("net-{i}"), &["connect"]))
            .collect();
        Model {
            title: "Wi-Fi".into(),
            absent: None,
            unlisted: false,
            icon: (),
            switch: Some(Switch {
                label: "wlan0".into(),
                on: true,
                blocked: None,
            }),
            sections: vec![
                Section {
                    title: Some("known".into()),
                    count: None,
                    rows: known,
                },
                Section {
                    title: Some("nearby".into()),
                    count: Some(nearby.len().to_string()),
                    rows: nearby,
                },
            ],
            verbs: vec![
                verb("move", "j/k", Scope::Drawer),
                verb("connect", "↵", Scope::Row),
                verb("disconnect", "↵", Scope::Row),
                verb("forget", "d", Scope::Row),
                verb("scan", "s", Scope::Drawer),
                verb("radio", "t", Scope::Drawer),
                verb("close", "esc", Scope::Drawer),
            ],
            status: None,
            prompt: None,
            confirm: None,
        }
    }

    /// A drawer like Power's: a level, a series, keyed rows and a choice.
    pub fn battery() -> Model<()> {
        use sc_controls_model::{Choice, Point};
        let read = |id: &str| Row {
            id: id.into(),
            name: id.into(),
            ..Row::default()
        };
        let profile = |id: &str, key: &str| Row {
            key: Some(key.into()),
            verbs: vec!["use".into()],
            ..read(id)
        };
        Model {
            title: "Power".into(),
            sections: vec![sc_controls_model::Section {
                title: None,
                count: None,
                rows: vec![
                    Row {
                        level: Some(0.64),
                        ..read("charge")
                    },
                    Row {
                        series: vec![Point(0, 70.0, false), Point(900, 64.0, false)],
                        ..read("history")
                    },
                    profile("power-saver", "1"),
                    profile("balanced", "2"),
                    profile("performance", "3"),
                    Row {
                        choice: Some(Choice {
                            options: vec!["off".into(), "1 h".into()],
                            index: 0,
                            current: None,
                        }),
                        verbs: vec!["toggle".into(), "shorter".into(), "longer".into()],
                        ..read("awake")
                    },
                    read("health"),
                ],
            }],
            verbs: vec![
                verb("move", "j/k", Scope::Drawer),
                verb("use", "↵", Scope::Row),
                verb("toggle", "↵", Scope::Row),
                verb("shorter", "h", Scope::Row),
                verb("longer", "l", Scope::Row),
                verb("pick", "1–3", Scope::Drawer),
                verb("close", "esc", Scope::Drawer),
            ],
            ..Model::default()
        }
    }

    /// A drawer like Sound's: two sliders, an output and a meter to read.
    pub fn mixer() -> Model<()> {
        let slider = |id: &str, level: f32, verbs: &[&str]| Row {
            id: id.into(),
            name: id.into(),
            sub: Some("Speakers".into()),
            level: Some(level),
            trailing: Some(format!("{}%", (level * 100.0).round())),
            verbs: verbs.iter().map(|v| v.to_string()).collect(),
            ..Row::default()
        };
        let all = ["less", "more", "less-fine", "more-fine", "mute"];
        Model {
            title: "Sound".into(),
            sections: vec![Section {
                title: None,
                count: None,
                rows: vec![
                    slider("volume", 1.2, &all),
                    Row {
                        muted: true,
                        ..slider("mic", 0.7, &all)
                    },
                    Row {
                        verbs: vec!["use".into()],
                        level: None,
                        ..slider("speakers", 0.0, &[])
                    },
                    slider("coarse", 0.5, &["less", "more"]),
                    slider("battery", 0.3, &[]),
                ],
            }],
            verbs: vec![
                verb("move", "j/k", Scope::Drawer),
                Verb {
                    label: String::new(),
                    ..verb("less", "h", Scope::Row)
                },
                Verb {
                    label: "volume".into(),
                    ..verb("more", "l", Scope::Row)
                },
                Verb {
                    label: String::new(),
                    ..verb("less-fine", "H", Scope::Row)
                },
                Verb {
                    label: "1%".into(),
                    ..verb("more-fine", "L", Scope::Row)
                },
                verb("mute", "m", Scope::Row),
                verb("use", "↵", Scope::Row),
                verb("close", "esc", Scope::Drawer),
            ],
            ..Model::default()
        }
    }

    pub fn prompt(row: &str, error: Option<&str>) -> Prompt {
        Prompt {
            row: row.into(),
            label: format!("Password for {row}"),
            secret: true,
            error: error.map(Into::into),
            ..Prompt::default()
        }
    }

    pub fn confirm(row: &str) -> Confirm {
        Confirm {
            row: row.into(),
            verb: "forget".into(),
            seconds: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;
    use sc_controls_model::ExposeSecret;

    struct Fixed;

    impl Measure for Fixed {
        fn mono(&self, text: &str, size: f32) -> f32 {
            text.chars().count() as f32 * size * 0.6
        }
    }

    /// The messages, as the spec writes them.
    fn sent(out: &Outcome) -> Vec<String> {
        out.messages
            .iter()
            .map(|m| match m {
                Message::Act { row, verb } => match row {
                    Some(row) => format!("act({row}, {verb})"),
                    None => format!("act(null, {verb})"),
                },
                Message::Answer { row, text } => format!("answer({row}, {})", text.expose_secret()),
                Message::Cancel { row } => format!("cancel({row})"),
                Message::Set { row, level } => format!("set({row}, {level})"),
            })
            .collect()
    }

    #[test]
    fn starts_on_the_first_row_and_moves_within_the_list() {
        let m = model(1);
        let mut shell = Shell::default();
        shell.sync(&m);
        assert_eq!(shell.selected(), Some("home-5G"));
        assert!(shell.key(&m, Key::Char('k')).messages.is_empty());
        assert_eq!(shell.selected(), Some("home-5G"));
        shell.key(&m, Key::Char('j'));
        shell.key(&m, Key::Down);
        shell.key(&m, Key::Down);
        assert_eq!(shell.selected(), Some("net-0"));
        shell.key(&m, Key::Up);
        assert_eq!(shell.selected(), Some("home"));
    }

    #[test]
    fn a_scan_that_adds_rows_above_leaves_the_highlight_on_its_network() {
        let mut m = model(2);
        let mut shell = Shell::default();
        for _ in 0..3 {
            shell.key(&m, Key::Char('j'));
        }
        assert_eq!(shell.selected(), Some("net-1"));
        m.sections[1].rows.insert(0, row("stronger", &["connect"]));
        shell.sync(&m);
        assert_eq!(shell.selected(), Some("net-1"));
        shell.key(&m, Key::Char('k'));
        assert_eq!(shell.selected(), Some("net-0"));
    }

    #[test]
    fn a_row_that_goes_hands_the_highlight_to_the_row_in_its_place() {
        let mut m = model(3);
        let mut shell = Shell::default();
        for _ in 0..3 {
            shell.key(&m, Key::Char('j'));
        }
        assert_eq!(shell.selected(), Some("net-1"));
        m.sections[1].rows.remove(1);
        shell.sync(&m);
        assert_eq!(shell.selected(), Some("net-2"));
        m.sections[1].rows.clear();
        shell.sync(&m);
        assert_eq!(shell.selected(), Some("home"));
        m.sections.clear();
        shell.sync(&m);
        assert_eq!(shell.selected(), None);
    }

    #[test]
    fn enter_is_the_row_s_own_verb() {
        let m = model(1);
        let mut shell = Shell::default();
        assert_eq!(
            sent(&shell.key(&m, Key::Enter)),
            ["act(home-5G, disconnect)"]
        );
        shell.key(&m, Key::Char('j'));
        assert_eq!(sent(&shell.key(&m, Key::Enter)), ["act(home, connect)"]);
    }

    #[test]
    fn a_key_acts_on_the_drawer_or_on_a_row_that_answers_it() {
        let m = model(1);
        let mut shell = Shell::default();
        assert_eq!(sent(&shell.key(&m, Key::Char('s'))), ["act(null, scan)"]);
        assert_eq!(sent(&shell.key(&m, Key::Char('t'))), ["act(null, radio)"]);
        assert_eq!(
            sent(&shell.key(&m, Key::Char('d'))),
            ["act(home-5G, forget)"]
        );
        shell.key(&m, Key::Char('j'));
        shell.key(&m, Key::Char('j'));
        let out = shell.key(&m, Key::Char('d'));
        assert!(out.messages.is_empty() && !out.handled);
        assert!(!shell.key(&m, Key::Char('x')).handled);
    }

    #[test]
    fn only_the_same_key_confirms() {
        let mut m = model(1);
        m.confirm = Some(confirm("home-5G"));
        let mut shell = Shell::default();
        assert_eq!(
            sent(&shell.key(&m, Key::Char('d'))),
            ["act(home-5G, forget)"]
        );
        assert_eq!(
            sent(&shell.key(&m, Key::Char('s'))),
            ["cancel(home-5G)", "act(null, scan)"]
        );
        assert_eq!(sent(&shell.key(&m, Key::Char('j'))), ["cancel(home-5G)"]);
        let out = shell.key(&m, Key::Escape);
        assert_eq!(sent(&out), ["cancel(home-5G)"]);
        assert!(!out.close);
    }

    #[test]
    fn escape_closes_a_drawer_with_nothing_open() {
        let m = model(1);
        let out = Shell::default().key(&m, Key::Escape);
        assert!(out.close && out.messages.is_empty());
    }

    #[test]
    fn a_prompt_takes_every_key_and_keeps_no_copy() {
        let mut m = model(1);
        m.prompt = Some(prompt("net-0", None));
        let mut shell = Shell::default();
        for c in "sjkd t".chars() {
            let out = shell.key(&m, Key::Char(c));
            assert!(out.messages.is_empty() && out.handled);
        }
        assert_eq!(shell.selected(), Some("home-5G"));
        shell.key(&m, Key::Backspace);
        shell.key(&m, Key::Down);
        assert_eq!(shell.typed(), 5);
        assert_eq!(sent(&shell.key(&m, Key::Enter)), ["answer(net-0, sjkd )"]);
        assert_eq!(shell.typed(), 0);
    }

    #[test]
    fn a_prompt_that_comes_back_with_an_error_starts_empty() {
        let mut m = model(1);
        m.prompt = Some(prompt("net-0", None));
        let mut shell = Shell::default();
        shell.key(&m, Key::Char('a'));
        shell.sync(&m);
        assert_eq!(shell.typed(), 1);
        m.prompt = Some(prompt("net-0", Some("That password didn't work.")));
        shell.sync(&m);
        assert_eq!(shell.typed(), 0);
        shell.key(&m, Key::Char('b'));
        let out = shell.key(&m, Key::Escape);
        assert_eq!(sent(&out), ["cancel(net-0)"]);
        assert_eq!(shell.typed(), 0);
    }

    fn keys_of(m: &Model<()>) -> Vec<String> {
        footer(m, None)
            .into_iter()
            .map(|(key, label)| format!("{key} {label}"))
            .collect()
    }

    #[test]
    fn a_number_takes_digits_only() {
        let mut m = model(1);
        m.prompt = Some(sc_controls_model::Prompt {
            kind: PromptKind::Number,
            secret: false,
            ..prompt("net-0", None)
        });
        let mut shell = Shell::default();
        for c in "12a3-4".chars() {
            assert!(shell.key(&m, Key::Char(c)).messages.is_empty());
        }
        assert_eq!(shell.typed(), 4);
        assert_eq!(sent(&shell.key(&m, Key::Enter)), ["answer(net-0, 1234)"]);
        assert_eq!(keys_of(&m), ["↵ send", "esc cancel"]);
    }

    #[test]
    fn a_comparison_is_yes_with_enter_and_no_with_escape() {
        let mut m = model(1);
        m.prompt = Some(sc_controls_model::Prompt {
            kind: PromptKind::Compare,
            code: Some("482 913".into()),
            ..prompt("net-0", None)
        });
        let mut shell = Shell::default();
        // Nothing is typed into it, nor do the drawer's own keys do a thing.
        for c in "123sd".chars() {
            assert!(shell.key(&m, Key::Char(c)).messages.is_empty());
        }
        assert_eq!(shell.typed(), 0);
        assert_eq!(sent(&shell.key(&m, Key::Enter)), ["answer(net-0, )"]);
        assert_eq!(sent(&shell.key(&m, Key::Escape)), ["cancel(net-0)"]);
        assert_eq!(keys_of(&m), ["↵ yes", "esc no"]);
    }

    #[test]
    fn a_prompt_may_name_what_its_keys_do() {
        let mut m = fixtures::model(1);
        m.prompt = Some(sc_controls_model::Prompt {
            enter: Some("sign in".into()),
            cancel: Some("not now".into()),
            ..fixtures::prompt("a", None)
        });
        assert_eq!(keys_of(&m), ["↵ sign in", "esc not now"]);
    }

    #[test]
    fn a_code_to_type_elsewhere_can_only_be_cancelled() {
        let mut m = model(1);
        m.prompt = Some(sc_controls_model::Prompt {
            kind: PromptKind::Show,
            code: Some("291 604".into()),
            entered: Some(2),
            ..prompt("net-0", None)
        });
        let mut shell = Shell::default();
        assert!(shell.key(&m, Key::Enter).messages.is_empty());
        assert!(shell.key(&m, Key::Char('2')).messages.is_empty());
        assert_eq!(sent(&shell.key(&m, Key::Escape)), ["cancel(net-0)"]);
        assert_eq!(keys_of(&m), ["esc cancel"]);
        // The drawer closing on it cancels it as well.
        let closed = shell.close(&m);
        assert!(matches!(&closed[..], [Message::Cancel { row }] if row == "net-0"));
    }

    #[test]
    fn a_prompt_for_a_finger_has_its_rows_other_ways_and_escape() {
        let mut m = model(1);
        m.verbs.push(sc_controls_model::Verb::new(
            "password",
            "p",
            "use the password",
            Scope::Row,
        ));
        m.sections[0].rows[0].verbs = vec!["password".into()];
        let row = m.sections[0].rows[0].id.clone();
        m.prompt = Some(sc_controls_model::Prompt {
            kind: PromptKind::Finger,
            code: Some("Touch the sensor".into()),
            ..prompt(&row, None)
        });
        let mut shell = Shell::default();
        for key in [Key::Enter, Key::Char('d'), Key::Char('2')] {
            assert!(shell.key(&m, key).messages.is_empty());
        }
        let picked = [format!("act({row}, password)")];
        assert_eq!(sent(&shell.key(&m, Key::Char('p'))), picked);
        let tapped = shell.click(&m, &Hit::Key(Key::Char('p')));
        assert_eq!(sent(&tapped), picked);
        assert_eq!(keys_of(&m), ["p use the password", "esc cancel"]);
        let cancelled = shell.click(&m, &Hit::Key(Key::Escape));
        assert_eq!(sent(&cancelled), [format!("cancel({row})")]);
    }

    #[test]
    fn a_long_password_outgrows_its_buffer() {
        let mut m = model(1);
        m.prompt = Some(prompt("net-0", None));
        let mut shell = Shell::default();
        for _ in 0..TYPED + 1 {
            shell.key(&m, Key::Char('é'));
        }
        assert_eq!(shell.typed(), TYPED + 1);
    }

    #[test]
    fn a_click_selects_and_acts_and_one_outside_closes() {
        let mut m = model(1);
        let mut shell = Shell::default();
        let out = shell.click(&m, &Hit::Row("home".into()));
        assert_eq!(sent(&out), ["act(home, connect)"]);
        assert_eq!(shell.selected(), Some("home"));
        assert_eq!(sent(&shell.click(&m, &Hit::Switch)), ["act(null, radio)"]);
        assert!(shell.click(&m, &Hit::Inside).messages.is_empty());

        m.prompt = Some(prompt("net-0", None));
        shell.key(&m, Key::Char('a'));
        let out = shell.click(&m, &Hit::Outside);
        assert!(out.close);
        assert_eq!(sent(&out), ["cancel(net-0)"]);
        assert_eq!(shell.typed(), 0);
    }

    #[test]
    fn the_footer_is_the_drawer_s_verbs_and_the_row_s() {
        let keys = |m: &Model<()>, id| -> Vec<String> {
            footer(m, id).into_iter().map(|(key, _)| key).collect()
        };
        let mut m = model(1);
        assert_eq!(
            keys(&m, Some("home-5G")),
            ["j/k", "↵", "d", "s", "t", "esc"]
        );
        assert_eq!(footer(&m, Some("home-5G"))[1].1, "disconnect");
        assert_eq!(footer(&m, Some("home"))[1].1, "connect");
        assert_eq!(keys(&m, Some("net-0")), ["j/k", "↵", "s", "t", "esc"]);
        m.prompt = Some(prompt("net-0", None));
        assert_eq!(keys(&m, Some("net-0")), ["↵", "esc"]);
        m.prompt = None;
        m.sections.clear();
        assert_eq!(keys(&m, None), ["s", "t", "esc"]);
    }

    #[test]
    fn only_opening_and_the_knob_move() {
        let mut m = model(1);
        let mut shell = Shell::default();
        shell.sync(&m);
        assert_eq!(shell.entering(), (-ENTER_SLIDE, 0.0));
        assert!(shell.tick(ENTER_SECS / 2.0));
        let (dx, alpha) = shell.entering();
        assert!(dx > -ENTER_SLIDE / 2.0 && alpha > 0.5);
        assert!(!shell.tick(ENTER_SECS));
        assert_eq!(shell.entering(), (0.0, 1.0));

        m.switch.as_mut().unwrap().on = false;
        shell.sync(&m);
        assert!(shell.tick(KNOB_SECS / 2.0));
        assert!(!shell.tick(KNOB_SECS));
    }

    #[test]
    fn a_drawer_opens_with_its_knob_where_it_belongs() {
        let m = model(1);
        let mut shell = Shell::default();
        shell.tick(1.0);
        let layout = shell.layout(&m, &Fixed, 1000.0);
        let switch = layout.switch.unwrap();
        assert_eq!((switch.on, switch.knob), (true, 1.0));
    }

    /// A drawer like Tailscale's: rows to read, shell verbs, a choice, a link.
    fn tailnet() -> Model<()> {
        use sc_controls_model::{Choice, ShellVerb, Verb};
        let verb = |id: &str, key: &str, label: &str, scope, shell| Verb {
            id: id.into(),
            key: key.into(),
            label: label.into(),
            scope,
            shell,
        };
        let row = |id: &str, verbs: &[&str]| Row {
            id: id.into(),
            name: id.into(),
            verbs: verbs.iter().map(|v| v.to_string()).collect(),
            ..Row::default()
        };
        let values = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        Model {
            title: "Tailscale".into(),
            sections: vec![sc_controls_model::Section {
                title: None,
                count: None,
                rows: vec![
                    row("none", &["use"]),
                    row("nas", &[]),
                    Row {
                        choice: Some(Choice {
                            options: vec!["best".into(), "Oslo".into()],
                            index: 0,
                            current: None,
                        }),
                        ..row("norway", &["use", "shorter", "longer"])
                    },
                    Row {
                        trailing: Some("100.101.7.12".into()),
                        values: values(&[
                            ("copy-address", "fox.tail3f2a.ts.net"),
                            ("copy-ip", "100.101.7.12"),
                        ]),
                        ..row("fox", &["copy-address", "copy-ip"])
                    },
                    Row {
                        values: values(&[
                            ("open", "https://login.example/a/1"),
                            ("copy-link", "https://login.example/a/1"),
                        ]),
                        qr: Some("https://login.example/a/1".into()),
                        ..row("login", &["open", "copy-link"])
                    },
                    Row {
                        values: values(&[("open", "file:///etc/passwd")]),
                        ..row("odd", &["open"])
                    },
                ],
            }],
            verbs: vec![
                verb("move", "j/k", "move", Scope::Drawer, None),
                verb("use", "↵", "use", Scope::Row, None),
                verb("shorter", "h", "", Scope::Row, None),
                verb("longer", "l", "", Scope::Row, None),
                verb(
                    "copy-address",
                    "↵",
                    "copy address",
                    Scope::Row,
                    Some(ShellVerb::Copy),
                ),
                verb("copy-ip", "y", "copy IP", Scope::Row, Some(ShellVerb::Copy)),
                verb("open", "↵", "open", Scope::Row, Some(ShellVerb::Open)),
                verb(
                    "copy-link",
                    "y",
                    "copy link",
                    Scope::Row,
                    Some(ShellVerb::Copy),
                ),
                verb("close", "esc", "close", Scope::Drawer, None),
            ],
            ..Model::default()
        }
    }

    fn at(shell: &mut Shell, m: &Model<()>, id: &str) {
        for _ in 0..10 {
            if shell.selected() == Some(id) {
                return;
            }
            shell.key(m, Key::Char('j'));
        }
        panic!("{id} can't be reached");
    }

    #[test]
    fn the_selection_passes_by_a_row_that_is_only_to_be_read() {
        let m = tailnet();
        let mut shell = Shell::default();
        shell.sync(&m);
        assert_eq!(shell.selected(), Some("none"));
        shell.key(&m, Key::Char('j'));
        assert_eq!(shell.selected(), Some("norway"));
        shell.key(&m, Key::Char('k'));
        assert_eq!(shell.selected(), Some("none"));
        // Nor does a press on it do anything.
        let out = shell.click(&m, &Hit::Row("nas".into()));
        assert!(out.messages.is_empty() && out.shell.is_empty());
        assert_eq!(shell.selected(), Some("none"));
    }

    #[test]
    fn going_to_a_row_s_place_closes_the_drawer() {
        use sc_controls_model::ShellVerb;
        let mut m = model(0);
        m.verbs = vec![sc_controls_model::Verb {
            shell: Some(ShellVerb::Focus),
            ..verb("focus", ENTER, Scope::Row)
        }];
        for row in m.sections.iter_mut().flat_map(|s| &mut s.rows) {
            row.verbs = vec!["focus".into()];
            row.values
                .insert("focus".into(), format!("block:{}", row.id));
        }
        let mut shell = Shell::default();
        let first = pickable(&m).next().unwrap().id.clone();
        let out = shell.key(&m, Key::Enter);
        assert!(out.close && out.messages.is_empty());
        let went = ShellAction {
            verb: ShellVerb::Focus,
            value: format!("block:{first}"),
        };
        assert_eq!(out.shell, [went]);
        assert_eq!(shell.flash(), None);
    }

    #[test]
    fn a_shell_verb_is_done_here_and_the_tool_hears_nothing() {
        use sc_controls_model::ShellVerb;
        let m = tailnet();
        let mut shell = Shell::default();
        at(&mut shell, &m, "fox");
        let out = shell.key(&m, Key::Enter);
        assert!(out.messages.is_empty());
        let copied = |value: &str| ShellAction {
            verb: ShellVerb::Copy,
            value: value.into(),
        };
        assert_eq!(out.shell, [copied("fox.tail3f2a.ts.net")]);
        // The row says so for a moment.
        assert_eq!(shell.flash(), Some(("fox", "copied")));
        assert!(shell.tick(FLASH_SECS / 2.0));
        assert_eq!(shell.flash(), Some(("fox", "copied")));
        shell.tick(FLASH_SECS);
        assert_eq!(shell.flash(), None);

        // A key two verbs share is the one this row answers.
        assert_eq!(
            shell.key(&m, Key::Char('y')).shell,
            [copied("100.101.7.12")]
        );
        at(&mut shell, &m, "login");
        assert_eq!(
            shell.key(&m, Key::Char('y')).shell,
            [copied("https://login.example/a/1")]
        );
        let out = shell.key(&m, Key::Enter);
        assert_eq!(out.shell.len(), 1);
        assert_eq!(out.shell[0].verb, ShellVerb::Open);
        assert_eq!(shell.flash(), Some(("login", "opened")));
        // A click is Enter.
        let out = shell.click(&m, &Hit::Row("fox".into()));
        assert_eq!(out.shell, [copied("fox.tail3f2a.ts.net")]);
    }

    #[test]
    fn only_a_link_to_the_web_is_opened() {
        let m = tailnet();
        let mut shell = Shell::default();
        at(&mut shell, &m, "odd");
        let out = shell.key(&m, Key::Enter);
        assert!(out.shell.is_empty() && out.messages.is_empty());
        assert_eq!(shell.flash(), None);
    }

    #[test]
    fn a_choice_is_stepped_with_h_and_l_and_named_once_in_the_footer() {
        let m = tailnet();
        let mut shell = Shell::default();
        at(&mut shell, &m, "norway");
        assert_eq!(
            sent(&shell.key(&m, Key::Char('l'))),
            ["act(norway, longer)"]
        );
        assert_eq!(
            sent(&shell.key(&m, Key::Char('h'))),
            ["act(norway, shorter)"]
        );
        assert_eq!(sent(&shell.key(&m, Key::Enter)), ["act(norway, use)"]);
        let keys = |id| -> Vec<String> {
            footer(&m, Some(id))
                .into_iter()
                .map(|(key, label)| format!("{key} {label}"))
                .collect()
        };
        assert_eq!(
            keys("norway"),
            ["j/k move", "h/l change", "↵ use", "esc close"]
        );
        assert_eq!(
            keys("fox"),
            ["j/k move", "↵ copy address", "y copy IP", "esc close"]
        );
        // On another row h and l are nobody's.
        at(&mut shell, &m, "fox");
        assert!(!shell.key(&m, Key::Char('l')).handled);
    }

    #[test]
    fn a_row_s_own_key_picks_it_from_anywhere_and_is_enter_on_it() {
        let m = battery();
        let mut shell = Shell::default();
        shell.sync(&m);
        // What is only to be read is passed by: the first row is a profile.
        assert_eq!(shell.selected(), Some("power-saver"));
        let out = shell.key(&m, Key::Char('3'));
        assert_eq!(sent(&out), ["act(performance, use)"]);
        assert!(out.handled);
        assert_eq!(shell.selected(), Some("performance"));
        shell.key(&m, Key::Char('j'));
        assert_eq!(shell.selected(), Some("awake"));
        assert_eq!(sent(&shell.key(&m, Key::Enter)), ["act(awake, toggle)"]);
        assert_eq!(sent(&shell.key(&m, Key::Char('l'))), ["act(awake, longer)"]);
        // From the choice, a key goes back up to its row.
        assert_eq!(
            sent(&shell.key(&m, Key::Char('1'))),
            ["act(power-saver, use)"]
        );
        assert_eq!(shell.selected(), Some("power-saver"));
        // A key no row has is nobody's, as is the footer's name for the keys.
        assert!(!shell.key(&m, Key::Char('4')).handled);
        assert!(!shell.key(&m, Key::Char('–')).handled);
        // Below the choice there is only something to read.
        for _ in 0..5 {
            shell.key(&m, Key::Char('j'));
        }
        assert_eq!(shell.selected(), Some("awake"));
    }

    /// A drawer like Displays': a slider, a choice and a change to keep.
    fn screens() -> Model<()> {
        use sc_controls_model::{Choice, Confirm};
        let slider = Row {
            id: "brightness".into(),
            name: "brightness".into(),
            level: Some(0.6),
            verbs: ["less", "more", "less-fine", "more-fine"]
                .map(String::from)
                .to_vec(),
            ..Row::default()
        };
        let show = Row {
            id: "show".into(),
            name: "show on".into(),
            choice: Some(Choice {
                options: vec!["both".into(), "only Built-in".into(), "only LG".into()],
                index: 2,
                current: Some(0),
            }),
            verbs: ["shorter", "longer", "apply"].map(String::from).to_vec(),
            ..Row::default()
        };
        let label = |id: &str, key: &str, label: &str| sc_controls_model::Verb {
            label: label.into(),
            ..verb(id, key, Scope::Row)
        };
        Model {
            title: "Displays".into(),
            sections: vec![sc_controls_model::Section {
                title: None,
                count: None,
                rows: vec![slider, show],
            }],
            verbs: vec![
                verb("move", "j/k", Scope::Drawer),
                label("less", "h", ""),
                label("more", "l", ""),
                label("less-fine", "H", ""),
                label("more-fine", "L", ""),
                label("shorter", "h", ""),
                label("longer", "l", ""),
                label("apply", "↵", "switch"),
                label("keep", "↵", ""),
                verb("close", "esc", Scope::Drawer),
            ],
            confirm: None::<Confirm>,
            ..Model::default()
        }
    }

    fn keys(m: &Model<()>, id: Option<&str>) -> Vec<String> {
        footer(m, id)
            .into_iter()
            .map(|(key, label)| format!("{key} {label}"))
            .collect()
    }

    fn sent_all(messages: Vec<Message>) -> Vec<String> {
        sent(&Outcome {
            messages,
            ..Outcome::default()
        })
    }

    #[test]
    fn a_choice_that_waits_for_enter_is_picked_from_with_h_and_l() {
        let m = screens();
        let mut shell = Shell::default();
        at(&mut shell, &m, "show");
        assert_eq!(sent(&shell.key(&m, Key::Char('l'))), ["act(show, longer)"]);
        assert_eq!(sent(&shell.key(&m, Key::Enter)), ["act(show, apply)"]);
        assert_eq!(
            keys(&m, Some("show")),
            ["j/k move", "h/l pick", "↵ switch", "esc close"]
        );
    }

    #[test]
    fn a_change_waiting_to_be_kept_is_kept_with_enter_and_undone_otherwise() {
        let mut m = screens();
        m.confirm = Some(sc_controls_model::Confirm {
            row: "show".into(),
            verb: "keep".into(),
            seconds: Some(12),
        });
        let mut shell = Shell::default();
        assert_eq!(sent(&shell.key(&m, Key::Enter)), ["act(show, keep)"]);
        let esc = shell.key(&m, Key::Escape);
        assert_eq!(sent(&esc), ["cancel(show)"]);
        assert!(!esc.close);
        // Nothing else does anything meanwhile, not even moving.
        let j = shell.key(&m, Key::Char('j'));
        assert!(j.messages.is_empty() && j.handled);
        assert_eq!(shell.selected(), Some("brightness"));
        assert!(shell.slide(&m, "brightness", 0.2).messages.is_empty());
        // A press on a row keeps it; closing the drawer undoes it.
        let press = shell.click(&m, &Hit::Row("show".into()));
        assert_eq!(sent(&press), ["act(show, keep)"]);
        assert_eq!(sent_all(shell.close(&m)), ["cancel(show)"]);
        assert_eq!(keys(&m, Some("show")), ["↵ keep", "esc go back"]);
    }

    #[test]
    fn a_slider_is_selected_stepped_and_muted_with_its_own_keys() {
        let m = mixer();
        let mut shell = Shell::default();
        shell.sync(&m);
        assert_eq!(shell.selected(), Some("volume"));
        let keys = [('h', "less"), ('l', "more"), ('H', "less-fine")];
        for (key, verb) in keys.into_iter().chain([('L', "more-fine"), ('m', "mute")]) {
            assert_eq!(
                sent(&shell.key(&m, Key::Char(key))),
                [format!("act(volume, {verb})")]
            );
        }
        // Enter does nothing on a slider: it has no verb of that key.
        assert!(shell.key(&m, Key::Enter).messages.is_empty());
        shell.key(&m, Key::Char('j'));
        assert_eq!(sent(&shell.key(&m, Key::Char('l'))), ["act(mic, more)"]);
        // On an output h and l are nobody's, and Enter uses it.
        shell.key(&m, Key::Char('j'));
        assert_eq!(shell.selected(), Some("speakers"));
        assert!(!shell.key(&m, Key::Char('l')).handled);
        assert_eq!(sent(&shell.key(&m, Key::Enter)), ["act(speakers, use)"]);
        // No fine steps, no H and L; and a meter only to be read is passed by.
        shell.key(&m, Key::Char('j'));
        assert_eq!(shell.selected(), Some("coarse"));
        assert!(!shell.key(&m, Key::Char('L')).handled);
        assert_eq!(sent(&shell.key(&m, Key::Char('h'))), ["act(coarse, less)"]);
        shell.key(&m, Key::Char('j'));
        assert_eq!(shell.selected(), Some("coarse"));
    }

    #[test]
    fn a_slider_s_steps_are_named_once_in_the_footer() {
        let m = mixer();
        let keys = |id| -> Vec<String> {
            footer(&m, Some(id))
                .into_iter()
                .map(|(key, label)| format!("{key} {label}"))
                .collect()
        };
        assert_eq!(
            keys("volume"),
            ["j/k move", "h/l volume", "H/L 1%", "m mute", "esc close"]
        );
        assert_eq!(keys("speakers"), ["j/k move", "↵ use", "esc close"]);
        assert_eq!(keys("coarse"), ["j/k move", "h/l volume", "esc close"]);
        // A tool that names no step gets the word every drawer has.
        let mut plain = mixer();
        plain
            .verbs
            .retain(|v| v.id != "more" && v.id != "more-fine");
        let named: Vec<String> = footer(&plain, Some("volume"))
            .into_iter()
            .map(|(key, label)| format!("{key} {label}"))
            .collect();
        assert_eq!(named[1..3], ["h/l change", "H/L fine"]);
    }

    #[test]
    fn a_drag_tells_the_tool_at_most_every_50_ms_and_the_last_level_always() {
        let m = mixer();
        let mut shell = Shell::default();
        shell.key(&m, Key::Char('j'));
        // The first touch is sent at once, and selects its slider.
        let out = shell.slide(&m, "volume", 0.4);
        assert!(out.handled);
        assert_eq!(sent(&out), ["set(volume, 0.4)"]);
        assert_eq!(shell.selected(), Some("volume"));
        assert_eq!(shell.sliding(), Some(("volume", 0.4)));
        // Moves inside the 50 ms are held, and only the latest is kept.
        assert!(sent(&shell.slide(&m, "volume", 0.45)).is_empty());
        assert!(sent(&shell.slide(&m, "volume", 0.5)).is_empty());
        assert!(shell.tick(0.02));
        assert!(shell.due().is_empty());
        shell.tick(0.03);
        let due = Outcome {
            messages: shell.due(),
            ..Outcome::default()
        };
        assert_eq!(sent(&due), ["set(volume, 0.5)"]);
        assert!(shell.due().is_empty());
        // Let go before its turn, the level it was let go at is sent.
        shell.slide(&m, "volume", 0.6);
        assert_eq!(sent(&shell.release()), ["set(volume, 0.6)"]);
        assert_eq!(shell.sliding(), None);
        // And let go after it was sent, nothing more is.
        shell.tick(0.1);
        assert_eq!(sent(&shell.slide(&m, "volume", 0.7)), ["set(volume, 0.7)"]);
        assert!(shell.release().messages.is_empty());
        // Past either end is at that end, and what isn't a slider isn't slid.
        shell.tick(0.1);
        assert_eq!(sent(&shell.slide(&m, "volume", 1.3)), ["set(volume, 1)"]);
        shell.release();
        let out = shell.slide(&m, "battery", 0.5);
        assert!(!out.handled && out.messages.is_empty());
        assert!(!shell.slide(&m, "speakers", 0.5).handled);
    }

    #[test]
    fn two_seconds_of_dragging_is_forty_sets_and_the_last_wins() {
        let m = mixer();
        let mut shell = Shell::default();
        shell.tick(1.0);
        let mut sets = Vec::new();
        // A pointer that reports 125 times a second, a frame every 1/60 s.
        let mut frame = 0.0;
        for i in 0..250 {
            let level = (i as f32 / 250.0 * 100.0).round() / 100.0;
            sets.extend(shell.slide(&m, "volume", level).messages);
            shell.tick(0.008);
            frame += 0.008;
            if frame >= 1.0 / 60.0 {
                frame = 0.0;
                sets.extend(shell.due());
            }
        }
        sets.extend(shell.release().messages);
        assert!(sets.len() <= 41, "{} sets", sets.len());
        assert!(sets.len() >= 30, "{} sets", sets.len());
        let Some(Message::Set { level, .. }) = sets.last() else {
            panic!("a set");
        };
        assert_eq!(*level, 1.0);
    }

    #[test]
    fn a_slider_is_drawn_where_the_finger_has_it_and_says_so() {
        let m = mixer();
        let mut shell = Shell::default();
        let meters = |layout: &Layout| -> Vec<MeterBox> {
            let meters = layout.items.iter().filter_map(|item| match item {
                Item::Meter(meter) => Some(meter.clone()),
                _ => None,
            });
            meters.collect()
        };
        let layout = shell.layout(&m, &Fixed, 1000.0);
        let all = meters(&layout);
        // Past full: full, and amber; muted: faint, and saying so.
        assert!(all[0].slider && all[0].over && all[0].selected);
        assert_eq!(
            (all[0].level, all[0].trailing.as_deref()),
            (1.0, Some("120%"))
        );
        assert!(all[1].muted && !all[1].over);
        assert_eq!(
            (all[1].level, all[1].trailing.as_deref()),
            (0.7, Some("muted"))
        );
        assert!(!all[3].slider && all[3].info && !all[3].selected);
        shell.slide(&m, "mic", 0.25);
        let all = meters(&shell.layout(&m, &Fixed, 1000.0));
        assert!(!all[1].muted && all[1].selected);
        assert_eq!(
            (all[1].level, all[1].trailing.as_deref()),
            (0.25, Some("25%"))
        );
        shell.release();
        let all = meters(&shell.layout(&m, &Fixed, 1000.0));
        assert!(all[1].muted);
    }

    #[test]
    fn a_press_on_a_slider_s_bar_is_where_along_it() {
        let m = mixer();
        let mut shell = Shell::default();
        let layout = shell.layout(&m, &Fixed, 1000.0);
        let Some(Item::Meter(mic)) = layout.items.get(1) else {
            panic!("the mic is a slider");
        };
        let (bar, list) = (mic.bar, layout.list);
        let on = |x: f32, y: f32| layout.hit(x, list.y + y - layout.scroll);
        assert_eq!(on(bar.x + 1.0, bar.y + 2.0), Hit::Slider("mic".into()));
        // A little above it still is; its name is the row.
        assert_eq!(on(bar.x + 1.0, bar.y - 6.0), Hit::Slider("mic".into()));
        assert_eq!(on(bar.x + 1.0, mic.rect.y + 6.0), Hit::Row("mic".into()));
        // A meter only to be read is not pressed.
        let Some(Item::Meter(battery)) = layout.items.get(4) else {
            panic!("the battery is a meter");
        };
        assert_eq!(on(battery.bar.x + 1.0, battery.bar.y + 2.0), Hit::Inside);
        assert_eq!(layout.level_at("mic", bar.x), Some(0.0));
        assert_eq!(layout.level_at("mic", bar.x + bar.w / 4.0), Some(0.25));
        assert_eq!(layout.level_at("mic", bar.right() + 40.0), Some(1.0));
        assert_eq!(layout.level_at("mic", bar.x - 40.0), Some(0.0));
        assert_eq!(layout.level_at("battery", bar.x), None);
        // A press on the bar selects; the level is for slide.
        let out = shell.click(&m, &Hit::Slider("mic".into()));
        assert!(out.messages.is_empty());
        assert_eq!(shell.selected(), Some("mic"));
    }

    #[test]
    fn a_drawer_put_away_leaves_a_change_waiting_to_its_tool_s_clock() {
        let mut m = screens();
        m.confirm = Some(sc_controls_model::Confirm {
            row: "show".into(),
            verb: "keep".into(),
            seconds: Some(12),
        });
        assert!(Shell::default().put_away(&m).is_empty());
        // A plain confirmation and a prompt are cancelled all the same.
        let mut forget = model(1);
        forget.confirm = Some(confirm("home-5G"));
        assert_eq!(
            sent_all(Shell::default().put_away(&forget)),
            ["cancel(home-5G)"]
        );
        let mut asked = model(1);
        asked.prompt = Some(prompt("net-0", None));
        assert_eq!(
            sent_all(Shell::default().put_away(&asked)),
            ["cancel(net-0)"]
        );
    }

    #[test]
    fn a_verb_s_key_comes_before_a_row_s() {
        let mut m = battery();
        m.verbs.push(verb("scan", "2", Scope::Drawer));
        let mut shell = Shell::default();
        assert_eq!(sent(&shell.key(&m, Key::Char('2'))), ["act(null, scan)"]);
        assert_eq!(shell.selected(), Some("power-saver"));
    }
}
