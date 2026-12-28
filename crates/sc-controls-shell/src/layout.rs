//! Where a drawer's parts sit, in logical px from its top left. The title,
//! switch, status line and keys stay put; only the rows scroll.

use sc_controls_model::{Marker, Model, PromptKind, Row, Tone};

/// The design's sizes.
pub mod metrics {
    pub const WIDTH: f32 = 312.0;
    pub const PAD: f32 = 10.0;
    pub const RADIUS: f32 = 4.0;
    /// From the rail to the drawer, and the nearest its top comes to the
    /// output's.
    pub const MARGIN: f32 = 8.0;

    /// Mono text and its line; the small print under and beside it.
    pub const TEXT: f32 = 12.5;
    pub const LINE: f32 = 17.5;
    pub const SMALL: f32 = 11.0;
    pub const SMALL_LINE: f32 = 15.4;

    /// Semibold sans, inset from the drawer's padding.
    pub const TITLE: f32 = 15.0;
    pub const TITLE_LINE: f32 = 19.5;
    pub const TITLE_TOP: f32 = 2.0;
    pub const TITLE_BOTTOM: f32 = 10.0;
    pub const INSET: f32 = 4.0;

    /// A section's heading, in sans.
    pub const SECTION: f32 = 12.0;
    pub const SECTION_LINE: f32 = 15.6;
    pub const SECTION_TOP: f32 = 10.0;
    pub const SECTION_BOTTOM: f32 = 4.0;

    pub const ROW_MIN: f32 = 30.0;
    /// A row a finger picks, and from a phone's edges to its drawer.
    pub const FINGER: f32 = 44.0;
    pub const PHONE_MARGIN: f32 = 18.0;
    pub const ROW_PAD_X: f32 = 6.0;
    pub const ROW_PAD_Y: f32 = 5.0;
    pub const ROW_GAP: f32 = 10.0;
    /// The column the connected row's dot is centred in.
    pub const MARK: f32 = 12.0;
    pub const MARK_DOT: f32 = 7.0;
    /// A hollow marker's outline.
    pub const MARK_RING: f32 = 1.5;
    /// A row's icon, before its name.
    pub const ICON: f32 = 14.0;
    pub const ICON_GAP: f32 = 6.0;

    pub const SWITCH_ROW: f32 = 32.0;
    pub const SWITCH_W: f32 = 34.0;
    pub const SWITCH_H: f32 = 20.0;
    pub const KNOB: f32 = 14.0;
    pub const KNOB_INSET: f32 = 3.0;
    pub const KNOB_RADIUS: f32 = 2.0;
    pub const BLOCKED_GAP: f32 = 6.0;
    /// A blocked switch, of its opacity.
    pub const BLOCKED: f32 = 0.45;

    /// The prompt hangs under its row's name, behind a rule down its left.
    pub const PROMPT_LEFT: f32 = 28.0;
    pub const PROMPT_TOP: f32 = 2.0;
    pub const PROMPT_BOTTOM: f32 = 6.0;
    pub const PROMPT_RULE: f32 = 2.0;
    pub const PROMPT_PAD_X: f32 = 8.0;
    pub const PROMPT_PAD_TOP: f32 = 6.0;
    pub const PROMPT_PAD_BOTTOM: f32 = 8.0;
    pub const PROMPT_GAP: f32 = 4.0;
    /// The finger's mark, with what to do beside it.
    pub const SENSOR: f32 = 44.0;
    pub const SENSOR_GAP: f32 = 12.0;
    pub const FIELD_H: f32 = 26.25;
    pub const FIELD_PAD_X: f32 = 6.0;
    pub const FIELD_RADIUS: f32 = 3.0;
    /// A code to compare or to type elsewhere, large, in place of a field.
    pub const CODE: f32 = 22.0;
    pub const CODE_LINE: f32 = 30.0;

    /// Digits for a finger to press, three to a line.
    pub const PAD_TOP: f32 = 10.0;
    pub const PAD_KEY: f32 = 56.0;
    pub const PAD_GAP: f32 = 8.0;
    pub const PAD_RADIUS: f32 = 4.0;
    pub const PAD_DIGIT: f32 = 20.0;
    pub const PAD_CANCEL_PAD_X: f32 = 12.0;
    /// Over the key that cancels, with a line in its middle.
    pub const PAD_FOOT: f32 = 14.0;

    pub const STATUS_TOP: f32 = 6.0;
    pub const STATUS_MIN: f32 = 16.0;
    pub const STATUS_INSET: f32 = 6.0;

    pub const KEYS_TOP: f32 = 8.0;
    pub const KEYS_PAD: f32 = 8.0;
    pub const KEYS_GAP_X: f32 = 12.0;
    pub const KEYS_GAP_Y: f32 = 2.0;

    /// The list fades over this much at an edge that cuts it, and keeps its
    /// selection this far inside.
    pub const FADE: f32 = 18.0;

    /// A row's choice: the chevrons either side of it, and their padding.
    pub const CHEVRONS: (&str, &str) = ("‹", "›");
    pub const CHEVRON_PAD: f32 = 3.0;

    /// A code under its row: white with a border of its own, under the
    /// row's name, with a few words beside it.
    pub const QR_TOP: f32 = 2.0;
    pub const QR_BOTTOM: f32 = 8.0;
    pub const QR: f32 = 120.0;
    pub const QR_PAD: f32 = 6.0;
    pub const QR_RADIUS: f32 = 3.0;
    pub const QR_GAP: f32 = 10.0;
    pub const QR_NOTE: f32 = 99.0;

    /// A row's own key, in a box at its end.
    pub const KEY_TEXT: f32 = 10.5;
    pub const KEY_LINE: f32 = 14.7;
    pub const KEY_MIN: f32 = 16.0;
    pub const KEY_PAD_X: f32 = 3.0;
    pub const KEY_RADIUS: f32 = 3.0;

    /// A level: its name, a meter under it, and its small print under
    /// that, on a line as tall as the name's.
    pub const METER_TOP: f32 = 6.0;
    pub const METER_H: f32 = 6.0;
    pub const METER_BOTTOM: f32 = 2.0;
    pub const METER_RADIUS: f32 = 2.0;
    /// A press this far above or below a slider's bar is on the bar.
    pub const SLIDER_REACH: f32 = 8.0;

    /// A series: a chart as wide as a row's text, drawn on `CHART` and
    /// scaled to fit, over the times at its two ends.
    pub const CHART: (f32, f32) = (280.0, 40.0);
    pub const CHART_PAD_TOP: f32 = 2.0;
    pub const CHART_PAD_BOTTOM: f32 = 4.0;
    pub const CHART_LINE: f32 = 1.5;
    pub const CHART_DOT: f32 = 2.5;
    pub const CHART_DASH: (f32, f32) = (2.0, 3.0);
    pub const AXIS: f32 = 10.0;
    pub const AXIS_LINE: f32 = 14.0;
    pub const AXIS_TOP: f32 = 2.0;
    pub const AXIS_NOW: &str = "now";
}

use metrics::*;

/// How wide mono text runs. The shell's font answers.
pub trait Measure {
    fn mono(&self, text: &str, size: f32) -> f32;
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }
}

/// What a point in or by the drawer is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hit {
    Row(String),
    /// A slider's bar, where a press or a drag sets the level:
    /// [`Layout::level_at`] says to what.
    Slider(String),
    Switch,
    /// One of a pad's, or a word that stands for one.
    Key(crate::Key),
    /// The drawer, where a click does nothing.
    Inside,
    Outside,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    pub title: String,
    pub switch: Option<SwitchRow>,
    /// The window the rows show through.
    pub list: Rect,
    /// How far down its content the list's top is.
    pub scroll: f32,
    /// The rows' whole height.
    pub content: f32,
    /// In the list's content: y is from the content's top, x from the drawer's left.
    pub items: Vec<Item>,
    pub status: StatusBlock,
    /// The hairline over the keys.
    pub rule: f32,
    pub keys: Vec<Hint>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SwitchRow {
    pub rect: Rect,
    pub label: String,
    pub blocked: Option<String>,
    /// Where the `blocked` note starts.
    pub blocked_x: f32,
    pub track: Rect,
    pub on: bool,
    /// How far over the knob is: 0 off, 1 on.
    pub knob: f32,
    pub hover: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Section {
        y: f32,
        title: String,
        count: Option<String>,
    },
    Row(RowBox),
    Meter(MeterBox),
    Chart(ChartBox),
    Prompt(PromptBox),
    Qr(QrBox),
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowBox {
    pub rect: Rect,
    pub id: String,
    /// Cut to fit, with an ellipsis.
    pub name: String,
    pub sub: Option<String>,
    pub tone: Option<Tone>,
    pub mark: bool,
    pub marker: Option<Marker>,
    /// Drawn before the name.
    pub icon: Option<String>,
    pub trailing: Option<String>,
    /// How long ago, over `trailing`.
    pub age: Option<String>,
    /// The option showing, between chevrons, in place of `trailing`.
    pub choice: Option<String>,
    /// Its choice is picked and not yet applied: drawn as waiting.
    pub pending: bool,
    /// Its own key and the box it is in, in place of `trailing`.
    pub key: Option<(String, Rect)>,
    /// What was just done to it, in place of any of them.
    pub flash: Option<&'static str>,
    /// There to be read: no highlight, and a press does nothing.
    pub info: bool,
    pub selected: bool,
    pub hover: bool,
}

/// A row that shows a level: a meter there to be read, or a slider.
#[derive(Clone, Debug, PartialEq)]
pub struct MeterBox {
    pub rect: Rect,
    pub id: String,
    pub name: String,
    pub trailing: Option<String>,
    /// The whole meter, of which `level` is filled.
    pub bar: Rect,
    /// From 0 to 1: a level past full is full.
    pub level: f32,
    pub grade: crate::Grade,
    pub sub: Option<String>,
    pub tone: Option<Tone>,
    /// Set from here: drawn in plain ink, not in the colour of its grade,
    /// and selectable like a row.
    pub slider: bool,
    /// Past full: the bar and the trailing text in amber.
    pub over: bool,
    /// Held but not heard: the fill faint.
    pub muted: bool,
    /// There to be read: no highlight, and a press does nothing.
    pub info: bool,
    pub selected: bool,
    pub hover: bool,
}

/// A row that shows a series: there to be read.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartBox {
    pub rect: Rect,
    pub id: String,
    /// Where the chart itself is drawn.
    pub plot: Rect,
    pub chart: crate::Chart,
    /// The top of the line under it, with a time at each end.
    pub axis: f32,
}

/// A code under its row.
#[derive(Clone, Debug, PartialEq)]
pub struct QrBox {
    /// The white square, padding and all.
    pub rect: Rect,
    pub code: crate::Qr,
    /// What to do with it, beside its foot.
    pub note: Vec<String>,
    pub note_x: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PromptBox {
    /// From the rule down its left.
    pub rect: Rect,
    pub label: Vec<String>,
    /// Where the text goes, for a prompt that is typed into.
    pub field: Option<Rect>,
    /// The digits to press, under the field.
    pub pad: Vec<PadKey>,
    /// How far down the rule goes: not past the key that cancels.
    pub rule: f32,
    /// Characters typed, each drawn as a dot.
    pub typed: usize,
    /// The code to compare or type elsewhere: its top left, and how many
    /// of its digits have been typed on the other device.
    pub code: Option<CodeLine>,
    /// The finger's mark, and the words beside it.
    pub sensor: Option<(Rect, String)>,
    pub error: Vec<String>,
    /// The keys, as words to tap.
    pub words: Vec<PadKey>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PadKey {
    pub rect: Rect,
    pub label: String,
    pub key: crate::Key,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CodeLine {
    pub x: f32,
    pub y: f32,
    pub text: String,
    /// Digits typed so far, from the left; `None` for a code to compare.
    pub entered: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StatusBlock {
    pub y: f32,
    pub lines: Vec<String>,
    pub tone: Option<Tone>,
}

/// A key and what it does, in the footer.
#[derive(Clone, Debug, PartialEq)]
pub struct Hint {
    pub x: f32,
    pub y: f32,
    pub key: String,
    pub label: String,
}

impl Layout {
    /// What is at a point, from the drawer's top left.
    pub fn hit(&self, x: f32, y: f32) -> Hit {
        if x < 0.0 || y < 0.0 || x >= self.width || y >= self.height {
            return Hit::Outside;
        }
        if self.switch.as_ref().is_some_and(|s| s.rect.contains(x, y)) {
            return Hit::Switch;
        }
        if self.list.contains(x, y) {
            let y = y - self.list.y + self.scroll;
            for item in &self.items {
                match item {
                    Item::Row(row) if row.rect.contains(x, y) && !row.info => {
                        return Hit::Row(row.id.clone());
                    }
                    Item::Meter(meter) if meter.rect.contains(x, y) && !meter.info => {
                        let bar = meter.bar;
                        let reach = Rect {
                            x: bar.x - SLIDER_REACH,
                            y: bar.y - SLIDER_REACH,
                            w: bar.w + 2.0 * SLIDER_REACH,
                            h: bar.h + 2.0 * SLIDER_REACH,
                        };
                        return match meter.slider && reach.contains(x, y) {
                            true => Hit::Slider(meter.id.clone()),
                            false => Hit::Row(meter.id.clone()),
                        };
                    }
                    Item::Prompt(prompt) => {
                        let on = |key: &&PadKey| key.rect.contains(x, y);
                        if let Some(key) = prompt.pad.iter().chain(&prompt.words).find(on) {
                            return Hit::Key(key.key);
                        }
                    }
                    _ => {}
                }
            }
        }
        Hit::Inside
    }

    /// The level a press or drag at `x` sets the slider `id` to: 0 at its
    /// bar's left to 1 at its right, in hundredths, and no further either way.
    pub fn level_at(&self, id: &str, x: f32) -> Option<f32> {
        self.items.iter().find_map(|item| match item {
            Item::Meter(meter) if meter.slider && meter.id == id => {
                let along = ((x - meter.bar.x) / meter.bar.w).clamp(0.0, 1.0);
                Some((along * 100.0).round() / 100.0)
            }
            _ => None,
        })
    }

    /// The list fades at its top, at its bottom: there is more that way.
    pub fn fades(&self) -> (bool, bool) {
        (
            self.scroll > 0.0,
            self.scroll + self.list.h < self.content - 1.0,
        )
    }
}

/// How a drawer is cut: this wide, and its rows and its switch at least
/// `row` tall.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fit {
    pub width: f32,
    pub row: f32,
    /// The keys along the foot, where there are keys to press.
    pub keys: bool,
    /// Digits are pressed on a pad in the drawer.
    pub pad: bool,
}

impl Fit {
    /// Beside a rail, for a cursor.
    pub const RAIL: Fit = Fit {
        width: WIDTH,
        row: ROW_MIN,
        keys: true,
        pad: false,
    };

    /// Across a phone `width` wide, for a finger; `keys` while it has a
    /// keyboard plugged in.
    pub fn phone(width: f32, keys: bool) -> Fit {
        Fit {
            width: (width - 2.0 * PHONE_MARGIN).max(WIDTH),
            row: FINGER,
            keys,
            pad: !keys,
        }
    }
}

/// What the shell knows that the model doesn't.
pub(crate) struct View<'a> {
    pub fit: Fit,
    pub selected: Option<&'a str>,
    pub hover: Option<&'a Hit>,
    pub typed: usize,
    pub scroll: f32,
    pub follow: bool,
    pub knob: f32,
    pub flash: Option<(&'a str, &'static str)>,
    /// Seconds since 1970, for how long ago a row's `since` was.
    pub now: u64,
    /// The slider under a finger and its level, drawn ahead of the tool.
    pub dragging: Option<(&'a str, f32)>,
}

/// How long ago `since` was at `now`, both in seconds since 1970.
pub fn ago(now: u64, since: u64) -> String {
    match now.saturating_sub(since) {
        0..10 => "now".into(),
        s @ 10..60 => format!("{s} s"),
        s @ 60..3600 => format!("{} min", s / 60),
        s @ 3600..86_400 => format!("{} h", s / 3600),
        86_400..172_800 => "yesterday".into(),
        s => format!("{} d", s / 86_400),
    }
}

pub(crate) fn layout<I>(
    model: &Model<I>,
    view: &View,
    measure: &dyn Measure,
    max_height: f32,
) -> Layout {
    let hints = crate::footer(model, view.selected);
    let inner = view.fit.width - 2.0 * PAD;
    let mut y = PAD + TITLE_TOP + TITLE_LINE + TITLE_BOTTOM;

    let switch = model.switch.as_ref().map(|s| {
        let tall = SWITCH_ROW.max(view.fit.row);
        let rect = Rect {
            x: PAD,
            y,
            w: inner,
            h: tall,
        };
        y += tall;
        SwitchRow {
            rect,
            label: s.label.clone(),
            blocked: s.blocked.as_ref().map(|why| format!("blocked: {why}")),
            blocked_x: PAD + ROW_PAD_X + measure.mono(&s.label, TEXT) + BLOCKED_GAP,
            track: Rect {
                x: rect.right() - ROW_PAD_X - SWITCH_W,
                y: rect.y + (tall - SWITCH_H) / 2.0,
                w: SWITCH_W,
                h: SWITCH_H,
            },
            on: s.on,
            knob: view.knob,
            hover: view.hover == Some(&Hit::Switch),
        }
    });
    let list_top = y;

    let mut items = Vec::new();
    let mut content = 0.0;
    // What the list keeps in view: the open prompt, or else the selection.
    let mut focus = None;
    let mut asked = false;
    // And with the selection, when there is room, what the selection can't
    // move to on either side of it: a heading, rows there only to be read.
    let mut beside: Option<(f32, f32)> = None;
    let mut quiet_from = 0.0;
    let mut trailing = false;
    for section in &model.sections {
        if let Some(title) = &section.title {
            content += SECTION_TOP;
            items.push(Item::Section {
                y: content,
                title: title.clone(),
                count: section.count.clone(),
            });
            content += SECTION_LINE + SECTION_BOTTOM;
        }
        for row in &section.rows {
            let top = content;
            let info = row.verbs.is_empty();
            let selected = !info && view.selected == Some(row.id.as_str()) && !asked;
            // A series is a chart, a level a meter, whatever else the row has.
            let item = if !row.series.is_empty() {
                Item::Chart(chart_box(row, content, view.fit.width))
            } else if let Some(level) = row.level {
                Item::Meter(meter_box(row, level, content, view, measure))
            } else {
                Item::Row(row_box(row, content, view, measure))
            };
            content = match &item {
                Item::Chart(boxed) => boxed.rect.bottom(),
                Item::Meter(boxed) => boxed.rect.bottom(),
                Item::Row(boxed) => boxed.rect.bottom(),
                _ => content,
            };
            items.push(item);
            trailing &= info;
            let pickable = !info;
            if let Some(code) = row.qr.as_deref().and_then(crate::Qr::new) {
                let boxed = qr_box(code, content, measure);
                content = boxed.rect.bottom() + QR_BOTTOM;
                items.push(Item::Qr(boxed));
            }
            // A row is in view with what hangs under it.
            if selected {
                focus = Some((top, content));
                beside = Some((quiet_from, content));
                trailing = true;
            } else if let Some((_, end)) = beside.as_mut().filter(|_| trailing) {
                *end = content;
            }
            if pickable {
                quiet_from = content;
            }
            if let Some(prompt) = model.prompt.as_ref().filter(|p| p.row == row.id) {
                let boxed = prompt_box(prompt, &hints, content, view, measure);
                focus = Some((boxed.rect.y, boxed.rect.bottom()));
                asked = true;
                content = boxed.rect.bottom() + PROMPT_BOTTOM;
                items.push(Item::Prompt(boxed));
            }
        }
    }
    // A question about a row that is not listed still has to be seen.
    if let Some(prompt) = model.prompt.as_ref().filter(|_| !asked) {
        let boxed = prompt_box(prompt, &hints, content, view, measure);
        focus = Some((boxed.rect.y, boxed.rect.bottom()));
        content = boxed.rect.bottom() + PROMPT_BOTTOM;
        items.push(Item::Prompt(boxed));
    }

    let status_width = inner - 2.0 * STATUS_INSET;
    let status_lines = match &model.status {
        Some(status) => wrap(measure, &status.text, SMALL, status_width),
        None => Vec::new(),
    };
    let status_h = (status_lines.len() as f32 * SMALL_LINE).max(STATUS_MIN);

    let mut keys = Vec::new();
    let (mut x, mut line) = (0.0, 0);
    for (key, label) in hints.into_iter().filter(|_| view.fit.keys) {
        let w = measure.mono(&format!("{key} {label}"), SMALL);
        if x > 0.0 && x + w > inner {
            x = 0.0;
            line += 1;
        }
        keys.push((x, line, key, label));
        x += w + KEYS_GAP_X;
    }
    let key_lines = keys.last().map_or(0, |k| k.1 + 1) as f32;
    let keys_h = key_lines * SMALL_LINE + (key_lines - 1.0).max(0.0) * KEYS_GAP_Y;

    // Without keys the drawer ends under its status.
    let foot = match keys.is_empty() {
        true => 0.0,
        false => KEYS_TOP + 1.0 + KEYS_PAD + keys_h,
    };
    let below = STATUS_TOP + status_h + foot + PAD;
    let list_h = content.min(max_height - list_top - below).max(0.0);
    let mut scroll = view.scroll;
    // What is beside the selection first, so that the selection has the
    // last word when both don't fit.
    let beside = beside.filter(|_| !asked);
    for (top, bottom) in [beside, focus].into_iter().flatten() {
        if !view.follow {
            break;
        }
        if top - FADE < scroll {
            scroll = top - FADE;
        } else if bottom + FADE > scroll + list_h {
            scroll = bottom + FADE - list_h;
        }
    }
    let scroll = scroll.clamp(0.0, (content - list_h).max(0.0));

    let status_y = list_top + list_h + STATUS_TOP;
    let rule = status_y + status_h + KEYS_TOP;
    let keys_y = rule + 1.0 + KEYS_PAD;
    Layout {
        width: view.fit.width,
        height: status_y + status_h + foot + PAD,
        title: model.title.clone(),
        switch,
        list: Rect {
            x: PAD,
            y: list_top,
            w: inner,
            h: list_h,
        },
        scroll,
        content,
        items,
        status: StatusBlock {
            y: status_y,
            lines: status_lines,
            tone: model.status.as_ref().and_then(|s| s.tone),
        },
        rule,
        keys: keys
            .into_iter()
            .map(|(x, line, key, label)| Hint {
                x: PAD + x,
                y: keys_y + line as f32 * (SMALL_LINE + KEYS_GAP_Y),
                key,
                label,
            })
            .collect(),
    }
}

fn row_box(row: &Row, y: f32, view: &View, measure: &dyn Measure) -> RowBox {
    let inner = view.fit.width - 2.0 * PAD;
    let lines = LINE + if row.sub.is_some() { SMALL_LINE } else { 0.0 };
    let flash = view
        .flash
        .filter(|(id, _)| *id == row.id)
        .map(|(_, says)| says);
    let choice = row.choice.as_ref().map(|c| c.shown().to_string());
    let rect = Rect {
        x: PAD,
        y,
        w: inner,
        h: (lines + 2.0 * ROW_PAD_Y).max(view.fit.row),
    };
    // The key's box: no narrower than tall, near enough, in a hairline.
    let key = row.key.as_ref().filter(|_| choice.is_none()).map(|key| {
        let w = (measure.mono(key, KEY_TEXT) + 2.0 * (KEY_PAD_X + 1.0)).max(KEY_MIN);
        let h = KEY_LINE + 2.0;
        let boxed = Rect {
            x: rect.right() - ROW_PAD_X - w,
            y: y + (rect.h - h) / 2.0,
            w,
            h,
        };
        (key.clone(), boxed)
    });
    // The row's end: the word just done, its choice, its key or trailing text.
    let small = |text: &str| measure.mono(text, SMALL);
    let age = row.since.map(|since| ago(view.now, since));
    let end = match (flash, &choice, &key, &row.trailing) {
        (Some(says), ..) => small(says),
        (None, Some(shown), ..) => {
            small(CHEVRONS.0) + small(shown) + small(CHEVRONS.1) + 4.0 * CHEVRON_PAD
        }
        (None, None, Some((_, boxed)), _) => boxed.w,
        (None, None, None, trailing) => {
            let trailing = trailing.as_deref().map_or(0.0, small);
            trailing.max(age.as_deref().map_or(0.0, small))
        }
    };
    let trailing = if end > 0.0 { ROW_GAP + end } else { 0.0 };
    let room = inner - 2.0 * ROW_PAD_X - MARK - ROW_GAP - trailing;
    let icon = if row.icon.is_some() {
        ICON + ICON_GAP
    } else {
        0.0
    };
    let info = row.verbs.is_empty();
    RowBox {
        rect,
        id: row.id.clone(),
        name: elide(measure, &row.name, TEXT, room - icon),
        sub: row.sub.as_ref().map(|s| elide(measure, s, SMALL, room)),
        tone: row.tone,
        mark: row.mark,
        marker: row.marker,
        icon: row.icon.clone(),
        trailing: row.trailing.clone(),
        age,
        pending: row.choice.as_ref().is_some_and(|c| c.pending()),
        choice,
        key,
        flash,
        info,
        selected: !info && view.selected == Some(row.id.as_str()),
        hover: !info && matches!(view.hover, Some(Hit::Row(id)) if *id == row.id),
    }
}

/// Where a row's text starts in a drawer `width` wide, and its width with
/// nothing at the row's end.
fn text_span(width: f32) -> (f32, f32) {
    let x = PAD + ROW_PAD_X + MARK + ROW_GAP;
    (x, width - PAD - ROW_PAD_X - x)
}

fn meter_box(row: &Row, level: f32, y: f32, view: &View, measure: &dyn Measure) -> MeterBox {
    let (x, w) = text_span(view.fit.width);
    let slider = row.is_slider();
    let info = row.verbs.is_empty();
    // Under a finger it is where the finger has it, and heard.
    let dragged = view
        .dragging
        .filter(|(id, _)| slider && *id == row.id)
        .map(|(_, level)| level);
    let level = dragged.unwrap_or(level);
    let muted = row.muted && dragged.is_none();
    let trailing_text = match (dragged, muted) {
        (Some(level), _) => Some(format!("{}%", (level * 100.0).round())),
        (None, true) => Some("muted".to_string()),
        (None, false) => row.trailing.clone(),
    };
    let trailing = trailing_text
        .as_deref()
        .map_or(0.0, |trailing| ROW_GAP + measure.mono(trailing, SMALL));
    let over = level > 1.0;
    let level = level.clamp(0.0, 1.0);
    let bar = Rect {
        x,
        y: y + ROW_PAD_Y + LINE + METER_TOP,
        w,
        h: METER_H,
    };
    let sub = if row.sub.is_some() { LINE } else { 0.0 };
    MeterBox {
        rect: Rect {
            x: PAD,
            y,
            w: view.fit.width - 2.0 * PAD,
            h: bar.bottom() + METER_BOTTOM + sub + ROW_PAD_Y - y,
        },
        id: row.id.clone(),
        name: elide(measure, &row.name, TEXT, w - trailing),
        trailing: trailing_text,
        bar,
        level,
        grade: crate::Grade::of(level),
        sub: row.sub.as_ref().map(|s| elide(measure, s, SMALL, w)),
        tone: row.tone,
        slider,
        over,
        muted,
        info,
        selected: !info && view.selected == Some(row.id.as_str()),
        hover: !info && matches!(view.hover, Some(Hit::Row(id) | Hit::Slider(id)) if *id == row.id),
    }
}

fn chart_box(row: &Row, y: f32, width: f32) -> ChartBox {
    let (x, w) = text_span(width);
    let plot = Rect {
        x,
        y: y + CHART_PAD_TOP,
        w,
        h: w * CHART.1 / CHART.0,
    };
    let axis = plot.bottom() + AXIS_TOP;
    ChartBox {
        rect: Rect {
            x: PAD,
            y,
            w: width - 2.0 * PAD,
            h: axis + AXIS_LINE + CHART_PAD_BOTTOM - y,
        },
        id: row.id.clone(),
        plot,
        chart: crate::Chart::new(&row.series),
        axis,
    }
}

fn qr_box(code: crate::Qr, y: f32, measure: &dyn Measure) -> QrBox {
    let side = QR + 2.0 * QR_PAD;
    let x = PAD + PROMPT_LEFT;
    QrBox {
        rect: Rect {
            x,
            y: y + QR_TOP,
            w: side,
            h: side,
        },
        code,
        note: wrap(measure, "scan to log in on a phone", SMALL, QR_NOTE),
        note_x: x + side + QR_GAP,
    }
}

fn prompt_box(
    prompt: &sc_controls_model::Prompt,
    hints: &[(String, String)],
    y: f32,
    view: &View,
    measure: &dyn Measure,
) -> PromptBox {
    let typed = view.typed;
    let padded = view.fit.pad && prompt.kind == PromptKind::Number;
    let x = PAD + if padded { INSET } else { PROMPT_LEFT };
    let w = view.fit.width - PAD - x;
    let text_w = w - PROMPT_RULE - 2.0 * PROMPT_PAD_X;
    let label = wrap(measure, &prompt.label, SMALL, text_w);
    let error = match &prompt.error {
        Some(error) => wrap(measure, error, SMALL, text_w),
        None => Vec::new(),
    };
    let top = y + PROMPT_TOP;
    let below = top + PROMPT_PAD_TOP + label.len() as f32 * SMALL_LINE;
    let left = x + PROMPT_RULE + PROMPT_PAD_X;
    let (mut bottom, mut field, mut code, mut sensor) = (below, None, None, None);
    let (mut pad, mut rule) = (Vec::new(), None);
    if prompt.kind.typed() {
        let at = below + PROMPT_GAP;
        field = Some(Rect {
            x: left,
            y: at,
            w: text_w,
            h: if padded { FINGER } else { FIELD_H },
        });
        bottom = at + field.map_or(0.0, |f: Rect| f.h);
    } else if prompt.kind == PromptKind::Finger {
        let mark = Rect {
            x: left,
            y: below + PROMPT_GAP,
            w: SENSOR,
            h: SENSOR,
        };
        bottom = mark.bottom();
        sensor = Some((mark, prompt.code.clone().unwrap_or_default()));
    } else if let Some(text) = &prompt.code {
        let at = below + PROMPT_GAP;
        code = Some(CodeLine {
            x: left,
            y: at,
            text: text.clone(),
            entered: match prompt.kind {
                PromptKind::Show => Some(prompt.entered.unwrap_or(0)),
                _ => None,
            },
        });
        bottom = at + CODE_LINE;
    }
    if !error.is_empty() {
        bottom += PROMPT_GAP + error.len() as f32 * SMALL_LINE;
    }
    let mut words = Vec::new();
    if prompt.kind == PromptKind::Finger && !view.fit.keys {
        let mut x = left;
        for (key, label) in hints {
            let key = match key.chars().next() {
                Some(c) if key.chars().count() == 1 => crate::Key::Char(c),
                _ => crate::Key::Escape,
            };
            let rect = Rect {
                x,
                y: bottom,
                w: measure.mono(label, TEXT) + 2.0 * PROMPT_PAD_X,
                h: view.fit.row,
            };
            x += rect.w;
            words.push(PadKey {
                rect,
                label: label.clone(),
                key,
            });
        }
        bottom += view.fit.row;
    }
    if padded {
        let cancel = prompt.cancel.as_deref().unwrap_or("cancel");
        pad = pad_keys(left, bottom + PAD_TOP, text_w, cancel, measure);
        rule = pad.iter().rev().nth(1).map(|key| key.rect.bottom());
        bottom = pad.last().map_or(bottom, |key| key.rect.bottom());
    }
    let rule = rule.unwrap_or(bottom) + PROMPT_PAD_BOTTOM - top;
    PromptBox {
        rect: Rect {
            x,
            y: top,
            w,
            h: bottom + PROMPT_PAD_BOTTOM - top,
        },
        label,
        field,
        pad,
        rule,
        typed,
        code,
        sensor,
        error,
        words,
    }
}

fn pad_keys(x: f32, y: f32, width: f32, cancel: &str, measure: &dyn Measure) -> Vec<PadKey> {
    use crate::Key;
    let w = (width - 2.0 * PAD_GAP) / 3.0;
    let digits = "123456789".chars().map(Key::Char);
    let last = [Key::Backspace, Key::Char('0'), Key::Enter];
    let mut keys: Vec<PadKey> = digits
        .chain(last)
        .enumerate()
        .map(|(at, key)| PadKey {
            rect: Rect {
                x: x + (at % 3) as f32 * (w + PAD_GAP),
                y: y + (at / 3) as f32 * (PAD_KEY + PAD_GAP),
                w,
                h: PAD_KEY,
            },
            label: match key {
                Key::Char(digit) => digit.into(),
                Key::Backspace => "delete".into(),
                _ => "OK".into(),
            },
            key,
        })
        .collect();
    let w = measure.mono(cancel, TEXT) + 2.0 * PAD_CANCEL_PAD_X;
    keys.push(PadKey {
        rect: Rect {
            x: x + width - w,
            y: y + 4.0 * PAD_KEY + 3.0 * PAD_GAP + PROMPT_PAD_BOTTOM + PAD_FOOT,
            w,
            h: FINGER,
        },
        label: cancel.into(),
        key: Key::Escape,
    });
    keys
}

/// `text` broken at spaces into lines within `width`; a longer word is split.
fn wrap(measure: &dyn Measure, text: &str, size: f32, width: f32) -> Vec<String> {
    let fits = |s: &str| measure.mono(s, size) <= width;
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let joined = if line.is_empty() {
            word.to_string()
        } else {
            format!("{line} {word}")
        };
        if fits(&joined) {
            line = joined;
            continue;
        }
        if !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        for c in word.chars() {
            line.push(c);
            if !fits(&line) && line.chars().count() > 1 {
                line.pop();
                lines.push(std::mem::replace(&mut line, c.to_string()));
            }
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// `text`, or as much of it as fits in `width` before an ellipsis.
pub(crate) fn elide(measure: &dyn Measure, text: &str, size: f32, width: f32) -> String {
    if measure.mono(text, size) <= width {
        return text.to_string();
    }
    let mut cut: String = text.to_string();
    while cut.pop().is_some() {
        let with = format!("{}…", cut.trim_end());
        if measure.mono(&with, size) <= width {
            return with;
        }
    }
    "…".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::*;
    use crate::{Key, Shell};
    use sc_controls_model::Status;
    use sc_controls_model::{ExposeSecret, Message};

    /// Plex Mono's advance, near enough.
    struct Mono;

    impl Measure for Mono {
        fn mono(&self, text: &str, size: f32) -> f32 {
            text.chars().count() as f32 * size * 0.6
        }
    }

    const TALL: f32 = 10_000.0;

    fn rows(layout: &Layout) -> Vec<&RowBox> {
        layout
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Row(row) => Some(row),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_drawer_that_fits_is_as_tall_as_what_is_in_it() {
        let m = model(1);
        let layout = Shell::default().layout(&m, &Mono, TALL);
        assert_eq!(layout.width, 312.0);
        // Two headings, and three rows of a name over a line of small print.
        let row = 5.0 + 17.5 + 15.4 + 5.0;
        assert!((layout.content - (2.0 * 29.6 + 3.0 * row)).abs() < 0.01);
        assert_eq!(layout.list.h, layout.content);
        assert_eq!(layout.list.y, 10.0 + 2.0 + 19.5 + 10.0 + 32.0);
        assert_eq!(layout.fades(), (false, false));
        // One line of status, a hairline, two lines of keys.
        let below = 6.0 + 16.0 + 8.0 + 1.0 + 8.0 + (15.4 + 2.0 + 15.4) + 10.0;
        assert!((layout.height - (layout.list.bottom() + below)).abs() < 0.01);
        assert!(rows(&layout)[0].selected && rows(&layout)[0].mark);
    }

    #[test]
    fn a_phone_s_drawer_is_as_wide_as_its_screen_allows_with_rows_a_finger_picks() {
        let mut shell = Shell::default();
        shell.fit = Fit::phone(390.0, false);
        let layout = shell.layout(&model(1), &Mono, TALL);
        assert_eq!(layout.width, 354.0);
        // No keys to press: it ends a padding under its line of status.
        assert!(layout.keys.is_empty());
        assert_eq!(layout.height, layout.status.y + 16.0 + 10.0);
        shell.fit = Fit::phone(390.0, true);
        assert!(!shell.layout(&model(1), &Mono, TALL).keys.is_empty());
        let switch = layout.switch.as_ref().unwrap();
        assert_eq!((switch.rect.w, switch.rect.h), (334.0, 44.0));
        assert_eq!(switch.track.right(), 344.0 - 6.0);
        assert!(rows(&layout)
            .iter()
            .all(|r| r.rect.h >= 44.0 && r.rect.w == 334.0));
        // No narrower than beside a rail, on a screen that is.
        assert_eq!(Fit::phone(320.0, false).width, Fit::RAIL.width);
    }

    #[test]
    fn a_row_says_how_long_ago_and_keeps_room_for_its_icon() {
        let mut m = model(0);
        let row = &mut m.sections[0].rows[0];
        row.name = "x".repeat(60);
        row.trailing = Some("fox · ws 4".into());
        row.since = Some(1_000_000);
        let mut shell = Shell::default();
        shell.at(1_000_040);
        let plain = rows(&shell.layout(&m, &Mono, TALL))[0].name.clone();
        assert_eq!(
            rows(&shell.layout(&m, &Mono, TALL))[0].age.as_deref(),
            Some("40 s")
        );
        m.sections[0].rows[0].icon = Some("codex".into());
        let iconed = rows(&shell.layout(&m, &Mono, TALL))[0].name.clone();
        assert!(iconed.chars().count() < plain.chars().count());
        shell.at(1_000_000 + 3 * 3600);
        assert_eq!(
            rows(&shell.layout(&m, &Mono, TALL))[0].age.as_deref(),
            Some("3 h")
        );
    }

    #[test]
    fn ages_are_said_the_short_way() {
        let said = |secs: u64| ago(100_000_000 + secs, 100_000_000);
        assert_eq!(
            [0, 9, 10, 59, 60, 3599, 3600, 86_399, 86_400, 172_800].map(said),
            [
                "now",
                "now",
                "10 s",
                "59 s",
                "1 min",
                "59 min",
                "1 h",
                "23 h",
                "yesterday",
                "2 d"
            ]
        );
        // A clock behind the tool's is now, not the future.
        assert_eq!(ago(5, 10), "now");
    }

    #[test]
    fn a_row_without_small_print_is_still_a_finger_tall() {
        let mut m = model(0);
        m.sections[0].rows[1].sub = None;
        let layout = Shell::default().layout(&m, &Mono, TALL);
        assert_eq!(rows(&layout)[1].rect.h, 30.0);
    }

    fn asks_digits() -> Model<()> {
        let mut m = model(1);
        m.prompt = Some(sc_controls_model::Prompt {
            kind: PromptKind::Number,
            cancel: Some("not now".into()),
            ..prompt("net-0", Some("That PIN is wrong."))
        });
        m
    }

    #[test]
    fn a_pin_is_pressed_in_a_phone_s_drawer() {
        let m = asks_digits();
        let mut shell = Shell::default();
        shell.fit = Fit::phone(390.0, false);
        let layout = shell.layout(&m, &Mono, TALL);
        let pad = layout.items.iter().find_map(|item| match item {
            Item::Prompt(prompt) => Some(prompt.pad.clone()),
            _ => None,
        });
        let pad = pad.unwrap();
        let mut press = |label: &str| {
            let key = pad.iter().find(|key| key.label == label).unwrap();
            assert!(key.rect.w >= FINGER && key.rect.h >= FINGER, "{label}");
            let (x, y) = (key.rect.x + 1.0, key.rect.y + 1.0);
            let hit = layout.hit(x, y - layout.scroll + layout.list.y);
            assert_eq!(hit, Hit::Key(key.key), "{label}");
            (shell.click(&m, &hit).messages, shell.typed())
        };
        for (typed, label) in ["1", "0", "9", "5"].into_iter().enumerate() {
            assert_eq!(press(label).1, typed + 1);
        }
        assert_eq!(press("delete").1, 3);
        match &press("OK").0[..] {
            [Message::Answer { row, text }] => {
                assert_eq!((row.as_str(), text.expose_secret()), ("net-0", "109"));
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(&press("not now").0[..], [Message::Cancel { .. }]));
    }

    #[test]
    fn there_is_no_pad_beside_keys_or_for_a_password() {
        let pads = |m: &Model<()>, fit| {
            let mut shell = Shell::default();
            shell.fit = fit;
            let layout = shell.layout(m, &Mono, TALL);
            let padded = |item: &Item| matches!(item, Item::Prompt(p) if !p.pad.is_empty());
            layout.items.iter().any(padded)
        };
        assert!(!pads(&asks_digits(), Fit::RAIL));
        assert!(!pads(&asks_digits(), Fit::phone(390.0, true)));
        let mut m = model(1);
        m.prompt = Some(prompt("net-0", None));
        assert!(!pads(&m, Fit::phone(390.0, false)));
    }

    #[test]
    fn a_drawer_with_no_rows_keeps_its_switch_status_and_keys() {
        let mut m = model(0);
        m.sections.clear();
        m.status = Some(Status {
            text: "Wi-Fi is off.".into(),
            tone: None,
        });
        let layout = Shell::default().layout(&m, &Mono, TALL);
        assert_eq!(layout.list.h, 0.0);
        assert_eq!(layout.status.lines, ["Wi-Fi is off."]);
        assert_eq!(
            layout.status.y,
            layout.switch.as_ref().unwrap().rect.bottom() + 6.0
        );
        let keys: Vec<&str> = layout.keys.iter().map(|k| k.key.as_str()).collect();
        assert_eq!(keys, ["s", "t", "esc"]);
    }

    #[test]
    fn thirty_networks_on_a_768_px_output_scroll_under_a_fixed_head_and_foot() {
        let m = model(28);
        let mut shell = Shell::default();
        let max = 768.0 - 2.0 * MARGIN;
        let first = shell.layout(&m, &Mono, max);
        assert_eq!(first.height, max);
        assert!(first.content > first.list.h);
        assert_eq!(first.fades(), (false, true));

        // j held down never takes the selection out of view.
        for step in 0..40 {
            shell.key(&m, Key::Char('j'));
            let layout = shell.layout(&m, &Mono, max);
            assert_eq!(layout.height, max);
            assert_eq!(layout.list, first.list);
            assert_eq!(layout.keys[0], first.keys[0]);
            let all = rows(&layout);
            let row = all.iter().find(|r| r.selected).unwrap();
            assert!(row.rect.y >= layout.scroll, "step {step}");
            assert!(
                row.rect.bottom() <= layout.scroll + layout.list.h,
                "step {step}"
            );
        }
        let last = shell.layout(&m, &Mono, max);
        assert_eq!(shell.selected(), Some("net-27"));
        assert_eq!(last.fades(), (true, false));
        assert_eq!(last.scroll, last.content - last.list.h);
    }

    #[test]
    fn a_scroll_by_hand_holds_until_the_selection_moves() {
        let m = model(28);
        let mut shell = Shell::default();
        shell.layout(&m, &Mono, 400.0);
        shell.scroll_by(200.0);
        assert_eq!(shell.layout(&m, &Mono, 400.0).scroll, 200.0);
        assert_eq!(shell.layout(&m, &Mono, 400.0).scroll, 200.0);
        shell.scroll_by(-1000.0);
        assert_eq!(shell.layout(&m, &Mono, 400.0).scroll, 0.0);
        shell.scroll_by(200.0);
        shell.key(&m, Key::Char('j'));
        let layout = shell.layout(&m, &Mono, 400.0);
        assert!(layout.scroll < 200.0);
    }

    #[test]
    fn the_prompt_opens_under_its_row_and_is_kept_in_view() {
        let mut m = model(28);
        let mut shell = Shell::default();
        shell.layout(&m, &Mono, 400.0);
        m.prompt = Some(prompt("net-20", Some("That password didn't work.")));
        shell.key(&m, Key::Char('a'));
        let layout = shell.layout(&m, &Mono, 400.0);
        let at = layout
            .items
            .iter()
            .position(|item| matches!(item, Item::Prompt(_)))
            .unwrap();
        let Item::Row(above) = &layout.items[at - 1] else {
            panic!("a prompt follows its row");
        };
        let Item::Prompt(prompt) = &layout.items[at] else {
            unreachable!()
        };
        assert_eq!(above.id, "net-20");
        assert_eq!(prompt.rect.y, above.rect.bottom() + 2.0);
        assert_eq!(prompt.rect.x, 10.0 + 28.0);
        assert_eq!(prompt.typed, 1);
        assert_eq!(prompt.label, ["Password for net-20"]);
        assert_eq!(prompt.error, ["That password didn't work."]);
        assert!(prompt.rect.y >= layout.scroll);
        assert!(prompt.rect.bottom() <= layout.scroll + layout.list.h);
        let keys: Vec<&str> = layout.keys.iter().map(|k| k.label.as_str()).collect();
        assert_eq!(keys, ["join", "cancel"]);
    }

    #[test]
    fn where_there_are_no_keys_a_finger_prompt_has_words_to_tap() {
        let mut m = model(1);
        m.prompt = Some(sc_controls_model::Prompt {
            kind: PromptKind::Finger,
            ..prompt("net-0", None)
        });
        let words = |keys| {
            let mut shell = Shell::default();
            shell.fit = Fit::phone(400.0, keys);
            let layout = shell.layout(&m, &Mono, TALL);
            let prompt = layout.items.iter().find_map(|item| match item {
                Item::Prompt(prompt) => Some(prompt.clone()),
                _ => None,
            });
            (layout, prompt.unwrap().words)
        };
        assert_eq!(words(true).1, []);
        let (layout, words) = words(false);
        let cancel = words.last().unwrap();
        assert_eq!((cancel.label.as_str(), cancel.rect.h), ("cancel", FINGER));
        let y = cancel.rect.y + layout.list.y - layout.scroll;
        let hit = layout.hit(cancel.rect.x + 1.0, y + 1.0);
        assert_eq!(hit, Hit::Key(Key::Escape));
    }

    #[test]
    fn a_prompt_for_a_row_that_is_not_listed_goes_last() {
        let mut m = model(1);
        m.prompt = Some(prompt("gone", None));
        let layout = Shell::default().layout(&m, &Mono, TALL);
        assert!(matches!(layout.items.last(), Some(Item::Prompt(_))));
    }

    #[test]
    fn long_text_wraps_and_long_names_are_cut() {
        let mut m = model(1);
        m.status = Some(Status {
            text: "wlan0 is running a hotspot. Stop it to see networks.".into(),
            tone: Some(Tone::Attention),
        });
        m.sections[0].rows[0].name = "a network with a name that goes on and on".into();
        let layout = Shell::default().layout(&m, &Mono, TALL);
        assert_eq!(
            layout.status.lines,
            ["wlan0 is running a hotspot. Stop it to see", "networks."]
        );
        let name = &rows(&layout)[0].name;
        assert!(name.ends_with('…') && name.len() < 41);
        assert!(
            Mono.mono(name, TEXT) <= 292.0 - 12.0 - 12.0 - 10.0 - 10.0 - Mono.mono("81%", SMALL)
        );

        assert_eq!(wrap(&Mono, "abcdefgh", 10.0, 18.0), ["abc", "def", "gh"]);
        assert_eq!(wrap(&Mono, "", 10.0, 18.0), Vec::<String>::new());
    }

    #[test]
    fn the_keys_wrap_onto_more_lines() {
        let m = model(1);
        let mut shell = Shell::default();
        let layout = shell.layout(&m, &Mono, TALL);
        // "j/k move", "↵ disconnect", "d forget", "s scan", "t radio", "esc close"
        assert_eq!(layout.keys[0].x, 10.0);
        let lines: Vec<f32> = layout.keys.iter().map(|k| k.y).collect();
        assert!(lines.windows(2).all(|w| w[1] >= w[0]));
        assert!(layout.keys.iter().all(|k| k.x < 302.0));
        let wide = {
            let mut m = model(1);
            for v in &mut m.verbs {
                v.label = format!("{} and then some more", v.label);
            }
            shell.layout(&m, &Mono, TALL)
        };
        assert!(wide.keys.last().unwrap().y > wide.keys[0].y);
        assert!(wide.height > layout.height);
    }

    #[test]
    fn a_point_is_on_a_row_the_switch_the_drawer_or_nothing() {
        let m = model(28);
        let mut shell = Shell::default();
        let layout = shell.layout(&m, &Mono, 400.0);
        let switch = layout.switch.as_ref().unwrap().rect;
        assert_eq!(layout.hit(switch.x + 1.0, switch.y + 1.0), Hit::Switch);
        assert_eq!(layout.hit(20.0, 12.0), Hit::Inside);
        assert_eq!(layout.hit(-1.0, 12.0), Hit::Outside);
        assert_eq!(layout.hit(20.0, layout.height), Hit::Outside);
        let first = rows(&layout)[0].rect;
        let at = |layout: &Layout, y: f32| layout.hit(20.0, layout.list.y + y);
        assert_eq!(at(&layout, first.y + 1.0), Hit::Row("home-5G".into()));
        // A heading is not a row, and a row scrolled away is not under the status line.
        assert_eq!(at(&layout, 1.0), Hit::Inside);
        assert_eq!(layout.hit(20.0, layout.status.y + 1.0), Hit::Inside);

        shell.scroll_by(first.h);
        let scrolled = shell.layout(&m, &Mono, 400.0);
        assert_eq!(at(&scrolled, first.y + 1.0), Hit::Row("home".into()));
        shell.hover(Some(Hit::Row("home".into())));
        let hovered = shell.layout(&m, &Mono, 400.0);
        assert!(rows(&hovered)[1].hover && !rows(&hovered)[0].hover);
    }

    #[test]
    fn a_row_ends_in_its_choice_or_the_word_for_what_was_just_done() {
        use sc_controls_model::{Choice, Row, Section, ShellVerb, Verb};
        let verb = |id: &str, key: &str, shell| Verb {
            id: id.into(),
            key: key.into(),
            label: id.into(),
            scope: sc_controls_model::Scope::Row,
            shell,
        };
        let long = "a name that would run under what the row ends in";
        let m: Model<()> = Model {
            title: "Tailscale".into(),
            sections: vec![Section {
                title: None,
                count: None,
                rows: vec![
                    Row {
                        id: "norway".into(),
                        name: long.into(),
                        choice: Some(Choice {
                            options: vec!["best".into(), "Stavanger".into()],
                            index: 1,
                            current: None,
                        }),
                        verbs: vec!["use".into()],
                        ..Row::default()
                    },
                    Row {
                        id: "fox".into(),
                        name: long.into(),
                        trailing: Some("100.101.7.12".into()),
                        values: [("copy".to_string(), "fox.ts.net".to_string())].into(),
                        verbs: vec!["copy".into()],
                        ..Row::default()
                    },
                    Row {
                        id: "nas".into(),
                        name: "nas".into(),
                        sub: Some("offline".into()),
                        ..Row::default()
                    },
                ],
            }],
            verbs: vec![
                verb("use", "u", None),
                verb("copy", "↵", Some(ShellVerb::Copy)),
            ],
            ..Model::default()
        };
        let mut shell = Shell::default();
        let layout = shell.layout(&m, &Mono, TALL);
        let all = rows(&layout);
        assert_eq!(all[0].choice.as_deref(), Some("Stavanger"));
        assert_eq!((all[1].choice.as_ref(), all[1].flash), (None, None));
        // The name makes room for what the row ends in.
        let room = |end: f32| 292.0 - 12.0 - 12.0 - 10.0 - 10.0 - end;
        let chevrons = 2.0 * Mono.mono("‹", SMALL) + 4.0 * CHEVRON_PAD;
        assert!(Mono.mono(&all[0].name, TEXT) <= room(Mono.mono("Stavanger", SMALL) + chevrons));
        assert!(Mono.mono(&all[1].name, TEXT) <= room(Mono.mono("100.101.7.12", SMALL)));
        let before = all[1].name.clone();

        // A row there to be read is never the selection, and can't be pressed.
        assert!(all[2].info && !all[2].selected && !all[0].info);
        let nas = all[2].rect;
        assert_eq!(layout.hit(20.0, layout.list.y + nas.y + 1.0), Hit::Inside);

        shell.key(&m, Key::Char('j'));
        shell.key(&m, Key::Enter);
        let layout = shell.layout(&m, &Mono, TALL);
        let all = rows(&layout);
        assert_eq!(all[1].flash, Some("copied"));
        // "copied" is shorter than the address, so more of the name shows.
        assert!(all[1].name.len() > before.len());
    }

    #[test]
    fn a_level_a_verb_sets_is_a_slider_and_a_choice_can_wait() {
        use sc_controls_model::{Choice, Row, Section};
        let slider = Row {
            id: "brightness".into(),
            name: "brightness".into(),
            level: Some(0.5),
            verbs: vec!["more".into()],
            ..Row::default()
        };
        let show = Row {
            id: "show".into(),
            name: "show on".into(),
            choice: Some(Choice {
                options: vec!["both".into(), "only LG".into()],
                index: 1,
                current: Some(0),
            }),
            verbs: vec!["apply".into()],
            ..Row::default()
        };
        let m: Model<()> = Model {
            title: "Displays".into(),
            sections: vec![Section {
                title: None,
                count: None,
                rows: vec![slider, show],
            }],
            ..Model::default()
        };
        let mut shell = Shell::default();
        let layout = shell.layout(&m, &Mono, TALL);
        let Item::Meter(meter) = &layout.items[0] else {
            panic!("a level is a meter");
        };
        assert!(meter.slider && meter.selected);
        let y = layout.list.y + meter.bar.y + meter.bar.h / 2.0;
        assert_eq!(
            layout.hit(meter.bar.x + 1.0, y),
            Hit::Slider("brightness".into())
        );
        let half = meter.bar.x + meter.bar.w / 2.0;
        assert_eq!(layout.level_at("brightness", half), Some(0.5));
        assert_eq!(layout.level_at("brightness", 0.0), Some(0.0));
        assert_eq!(layout.level_at("brightness", 1e4), Some(1.0));
        assert_eq!(layout.level_at("show", half), None);
        let all = rows(&layout);
        assert!(all[0].pending);
        assert_eq!(all[0].choice.as_deref(), Some("only LG"));
        // One to read is only a meter.
        let mut read = m.clone();
        read.sections[0].rows[0].verbs.clear();
        let layout = shell.layout(&read, &Mono, TALL);
        let Item::Meter(meter) = &layout.items[0] else {
            panic!("a level is a meter");
        };
        assert!(!meter.slider && !meter.selected);
    }

    #[test]
    fn a_level_is_a_meter_and_a_series_a_chart_both_only_to_be_read() {
        let mut m = battery();
        let charge = &mut m.sections[0].rows[0];
        charge.trailing = Some("64%".into());
        charge.sub = Some("3 h 10 min left".into());
        let mut shell = Shell::default();
        let layout = shell.layout(&m, &Mono, TALL);
        let Item::Meter(meter) = &layout.items[0] else {
            panic!("a level is a meter");
        };
        // Its name, the meter and its small print, under the rows' names.
        assert_eq!(meter.rect.h, 5.0 + 17.5 + 6.0 + 6.0 + 2.0 + 17.5 + 5.0);
        assert_eq!((meter.bar.x, meter.bar.w), (38.0, 258.0));
        assert_eq!(meter.bar.y, 5.0 + 17.5 + 6.0);
        assert_eq!((meter.level, meter.grade), (0.64, crate::Grade::Good));
        assert_eq!(meter.sub.as_deref(), Some("3 h 10 min left"));

        let Item::Chart(chart) = &layout.items[1] else {
            panic!("a series is a chart");
        };
        assert_eq!(chart.rect.y, meter.rect.bottom());
        assert_eq!((chart.plot.x, chart.plot.w), (38.0, 258.0));
        assert!((chart.plot.h - 258.0 * 40.0 / 280.0).abs() < 0.001);
        assert_eq!(chart.plot.y, chart.rect.y + 2.0);
        assert_eq!(chart.axis, chart.plot.bottom() + 2.0);
        assert_eq!(chart.rect.bottom(), chart.axis + 14.0 + 4.0);
        assert_eq!(chart.chart.points.len(), 2);

        // Neither is the selection, and a press on one does nothing.
        assert_eq!(shell.selected(), Some("power-saver"));
        let at = |y: f32| layout.hit(60.0, layout.list.y + y);
        assert_eq!(at(meter.rect.y + 8.0), Hit::Inside);
        assert_eq!(at(chart.rect.y + 8.0), Hit::Inside);
        let first = rows(&layout)[0];
        assert_eq!(first.rect.y, chart.rect.bottom());
        assert_eq!(at(first.rect.y + 8.0), Hit::Row("power-saver".into()));

        // Without small print a meter is that much shorter; past full is full.
        m.sections[0].rows[0].sub = None;
        m.sections[0].rows[0].level = Some(1.4);
        let layout = shell.layout(&m, &Mono, TALL);
        let Item::Meter(meter) = &layout.items[0] else {
            unreachable!()
        };
        assert_eq!(meter.rect.h, 5.0 + 17.5 + 6.0 + 6.0 + 2.0 + 5.0);
        assert_eq!(meter.level, 1.0);
    }

    #[test]
    fn a_row_s_key_is_in_a_box_at_its_end_unless_it_has_a_choice() {
        let mut m = battery();
        m.sections[0].rows[3].name = "a profile with a name that goes on and on".into();
        let layout = Shell::default().layout(&m, &Mono, TALL);
        let all = rows(&layout);
        let (key, boxed) = all[0].key.as_ref().unwrap();
        assert_eq!(key, "1");
        // A hairline round one character of small print, and its padding.
        assert_eq!((boxed.w, boxed.h), (16.0, 14.7 + 2.0));
        assert_eq!(boxed.right(), 312.0 - 10.0 - 6.0);
        assert_eq!(boxed.y + boxed.h / 2.0, all[0].rect.y + all[0].rect.h / 2.0);
        // The name makes room for it.
        assert!(all[1].name.ends_with('…'));
        assert!(Mono.mono(&all[1].name, TEXT) <= 292.0 - 12.0 - 12.0 - 10.0 - 10.0 - 16.0);
        // The choice has no key, and what is only read has neither.
        assert_eq!(all[3].choice.as_deref(), Some("off"));
        assert!(all[3].key.is_none() && all[4].key.is_none());

        // A longer key has a wider box, and a choice comes before a key.
        m.sections[0].rows[2].key = Some("F12".into());
        m.sections[0].rows[5].key = Some("9".into());
        let layout = Shell::default().layout(&m, &Mono, TALL);
        let all = rows(&layout);
        assert!(all[0].key.as_ref().unwrap().1.w > 16.0);
        assert!(all[3].key.is_none());
    }

    #[test]
    fn a_code_hangs_under_its_row_and_stays_in_view_with_it() {
        use sc_controls_model::{Row, Section, ShellVerb, Verb};
        let mut m = model(20);
        m.verbs.push(Verb {
            id: "open".into(),
            key: "o".into(),
            label: "open".into(),
            scope: sc_controls_model::Scope::Row,
            shell: Some(ShellVerb::Open),
        });
        m.sections.push(Section {
            title: None,
            count: None,
            rows: vec![Row {
                id: "login".into(),
                name: "login.tailscale.com/a/7f3c…".into(),
                qr: Some("https://login.tailscale.com/a/7f3c19a2b4e8".into()),
                verbs: vec!["open".into()],
                ..Row::default()
            }],
        });
        let mut shell = Shell::default();
        for _ in 0..30 {
            shell.key(&m, Key::Char('j'));
        }
        assert_eq!(shell.selected(), Some("login"));
        let layout = shell.layout(&m, &Mono, 500.0);
        let Some(Item::Qr(code)) = layout.items.last() else {
            panic!("the code comes after its row");
        };
        let Some(Item::Row(row)) = layout.items.iter().rev().nth(1) else {
            panic!("a row before it");
        };
        assert_eq!(row.id, "login");
        assert_eq!(code.rect.y, row.rect.bottom() + QR_TOP);
        assert_eq!((code.rect.w, code.rect.h), (132.0, 132.0));
        assert_eq!(code.rect.x, 10.0 + 28.0);
        assert_eq!(code.note, ["scan to log in", "on a phone"]);
        assert_eq!(layout.content, code.rect.bottom() + QR_BOTTOM);
        assert!(row.rect.y >= layout.scroll);
        assert!(code.rect.bottom() <= layout.scroll + layout.list.h);
    }
}
