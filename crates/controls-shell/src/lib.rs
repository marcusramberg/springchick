//! A shell's half of a drawer, with no drawing in it: the selection, the
//! keys, the text being typed and where everything sits. A shell feeds it
//! each [`Model`] and its input, sends on the [`Message`]s it hands back, and
//! paints the [`Layout`].

#![forbid(unsafe_code)]

mod ease;
mod layout;

use controls_model::{Message, Model, Row, Scope, SecretString};
use zeroize::Zeroize;

pub use ease::{cubic_bezier, ease, ease_out};
pub use layout::{
    metrics, Hint, Hit, Item, Layout, Measure, PromptBox, Rect, RowBox, StatusBlock, SwitchRow,
};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Escape,
    Up,
    Down,
    Backspace,
}

/// What a key or click came to.
#[derive(Debug, Default)]
pub struct Outcome {
    /// For the tool, in order.
    pub messages: Vec<Message>,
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
        }
    }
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
            .and_then(|id| model.rows().position(|r| &r.id == id));
        let index = found.unwrap_or(self.index);
        let count = model.rows().count();
        let index = index.min(count.saturating_sub(1));
        let selected = model.rows().nth(index).map(|r| r.id.clone());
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
            match key {
                Key::Enter => out.messages.push(Message::Answer {
                    row,
                    text: self.take_typed(),
                }),
                Key::Escape => {
                    self.typed.zeroize();
                    out.messages.push(Message::Cancel { row });
                }
                Key::Backspace => {
                    self.typed.pop();
                }
                Key::Char(c) if !c.is_control() => self.push(c),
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

        let count = model.rows().count();
        let row = model.rows().nth(self.index);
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
            Key::Enter => out.messages.extend(primary(model, row)),
            Key::Char(c) => {
                let verb = model.verbs.iter().find(|v| v.key != ENTER && is(&v.key, c));
                match (verb, row) {
                    (Some(v), _) if v.scope == Scope::Drawer => out.messages.push(Message::Act {
                        row: None,
                        verb: v.id.clone(),
                    }),
                    (Some(v), Some(row)) if row.verbs.contains(&v.id) => {
                        out.messages.push(Message::Act {
                            row: Some(row.id.clone()),
                            verb: v.id.clone(),
                        })
                    }
                    _ => out.handled = false,
                }
            }
            _ => out.handled = false,
        }
        out
    }

    /// A click or tap at `hit`.
    pub fn click<I>(&mut self, model: &Model<I>, hit: &Hit) -> Outcome {
        self.sync(model);
        let mut out = Outcome {
            handled: true,
            ..Outcome::default()
        };
        match hit {
            Hit::Row(id) => {
                if let Some(index) = model.rows().position(|r| &r.id == id) {
                    self.select(model, index);
                    out.messages.extend(primary(model, model.rows().nth(index)));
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
        self.typed.zeroize();
        let row = match (&model.prompt, &model.confirm) {
            (Some(prompt), _) => Some(&prompt.row),
            (None, Some(confirm)) => Some(&confirm.row),
            (None, None) => None,
        };
        row.map(|row| Message::Cancel { row: row.clone() })
            .into_iter()
            .collect()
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
        self.age < ENTER_SECS || knob.is_some_and(|knob| knob != target)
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
            selected: self.selected.as_deref(),
            hover: self.hover.as_ref(),
            typed: self.typed(),
            scroll: self.scroll,
            follow: self.follow,
            knob,
        };
        let layout = layout::layout(model, &view, measure, max_height);
        self.scroll = layout.scroll;
        self.follow = false;
        layout
    }

    fn select<I>(&mut self, model: &Model<I>, index: usize) {
        if let Some(row) = model.rows().nth(index).or_else(|| model.rows().last()) {
            self.index = model
                .rows()
                .position(|r| r.id == row.id)
                .unwrap_or_default();
            self.selected = Some(row.id.clone());
            self.follow = true;
        }
    }

    /// One more character, without the buffer leaving a copy behind when it
    /// has to grow.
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

/// What Enter or a click does to `row`.
fn primary<I>(model: &Model<I>, row: Option<&Row>) -> Option<Message> {
    let row = row?;
    let verb = row
        .verbs
        .iter()
        .find(|id| model.verb(id).is_some_and(|v| v.key == ENTER))?;
    Some(Message::Act {
        row: Some(row.id.clone()),
        verb: verb.clone(),
    })
}

/// The footer's keys: the drawer's verbs and the selected row's, or the
/// field's while a prompt is open.
pub fn footer<I>(model: &Model<I>, selected: Option<&str>) -> Vec<(String, String)> {
    if model.prompt.is_some() {
        return vec![
            (ENTER.into(), "join".into()),
            ("esc".into(), "cancel".into()),
        ];
    }
    let row = selected.and_then(|id| model.row(id));
    let any = model.rows().next().is_some();
    model
        .verbs
        .iter()
        .filter(|v| match v.scope {
            Scope::Drawer => v.id != "move" || any,
            Scope::Row => row.is_some_and(|r| r.verbs.contains(&v.id)),
        })
        .map(|v| (v.key.clone(), v.label.clone()))
        .collect()
}

#[cfg(test)]
pub(crate) mod fixtures {
    use controls_model::{Confirm, Model, Prompt, Row, Scope, Section, Switch, Verb};

    pub fn verb(id: &str, key: &str, scope: Scope) -> Verb {
        Verb {
            id: id.into(),
            key: key.into(),
            label: id.into(),
            scope,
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

    pub fn prompt(row: &str, error: Option<&str>) -> Prompt {
        Prompt {
            row: row.into(),
            label: format!("Password for {row}"),
            secret: true,
            error: error.map(Into::into),
        }
    }

    pub fn confirm(row: &str) -> Confirm {
        Confirm {
            row: row.into(),
            verb: "forget".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;
    use controls_model::ExposeSecret;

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
}
