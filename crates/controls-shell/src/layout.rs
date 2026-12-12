//! Where a drawer's parts sit, in logical px from its top left. The title,
//! switch, status line and keys stay put; only the rows scroll.

use controls_model::{Model, Row, Tone};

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
    pub const ROW_PAD_X: f32 = 6.0;
    pub const ROW_PAD_Y: f32 = 5.0;
    pub const ROW_GAP: f32 = 10.0;
    /// The column the connected row's dot is centred in.
    pub const MARK: f32 = 12.0;
    pub const MARK_DOT: f32 = 7.0;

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
    pub const FIELD_H: f32 = 26.25;
    pub const FIELD_PAD_X: f32 = 6.0;
    pub const FIELD_RADIUS: f32 = 3.0;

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
    Switch,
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
    Prompt(PromptBox),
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
    pub trailing: Option<String>,
    pub selected: bool,
    pub hover: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PromptBox {
    /// From the rule down its left.
    pub rect: Rect,
    pub label: Vec<String>,
    pub field: Rect,
    /// Characters typed, each drawn as a dot.
    pub typed: usize,
    pub error: Vec<String>,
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
                if let Item::Row(row) = item {
                    if row.rect.contains(x, y) {
                        return Hit::Row(row.id.clone());
                    }
                }
            }
        }
        Hit::Inside
    }

    /// The list fades at its top, at its bottom: there is more that way.
    pub fn fades(&self) -> (bool, bool) {
        (
            self.scroll > 0.0,
            self.scroll + self.list.h < self.content - 1.0,
        )
    }
}

/// What the shell knows that the model doesn't.
pub(crate) struct View<'a> {
    pub selected: Option<&'a str>,
    pub hover: Option<&'a Hit>,
    pub typed: usize,
    pub scroll: f32,
    pub follow: bool,
    pub knob: f32,
}

pub(crate) fn layout<I>(
    model: &Model<I>,
    view: &View,
    measure: &dyn Measure,
    max_height: f32,
) -> Layout {
    let inner = WIDTH - 2.0 * PAD;
    let mut y = PAD + TITLE_TOP + TITLE_LINE + TITLE_BOTTOM;

    let switch = model.switch.as_ref().map(|s| {
        let rect = Rect {
            x: PAD,
            y,
            w: inner,
            h: SWITCH_ROW,
        };
        y += SWITCH_ROW;
        SwitchRow {
            rect,
            label: s.label.clone(),
            blocked: s.blocked.as_ref().map(|why| format!("blocked: {why}")),
            blocked_x: PAD + ROW_PAD_X + measure.mono(&s.label, TEXT) + BLOCKED_GAP,
            track: Rect {
                x: rect.right() - ROW_PAD_X - SWITCH_W,
                y: rect.y + (SWITCH_ROW - SWITCH_H) / 2.0,
                w: SWITCH_W,
                h: SWITCH_H,
            },
            on: s.on,
            knob: view.knob,
            hover: view.hover == Some(&Hit::Switch),
        }
    });
    let list_top = y;

    // ---- the rows, in their own space
    let mut items = Vec::new();
    let mut content = 0.0;
    // What the list keeps in view: the open prompt, or else the selection.
    let mut focus = None;
    let mut asked = false;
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
            let boxed = row_box(row, content, view, measure);
            if boxed.selected && !asked {
                focus = Some((boxed.rect.y, boxed.rect.bottom()));
            }
            content = boxed.rect.bottom();
            items.push(Item::Row(boxed));
            if let Some(prompt) = model.prompt.as_ref().filter(|p| p.row == row.id) {
                let boxed = prompt_box(prompt, content, view.typed, measure);
                focus = Some((boxed.rect.y, boxed.rect.bottom()));
                asked = true;
                content = boxed.rect.bottom() + PROMPT_BOTTOM;
                items.push(Item::Prompt(boxed));
            }
        }
    }
    // A question about a row that is not listed still has to be seen.
    if let Some(prompt) = model.prompt.as_ref().filter(|_| !asked) {
        let boxed = prompt_box(prompt, content, view.typed, measure);
        focus = Some((boxed.rect.y, boxed.rect.bottom()));
        content = boxed.rect.bottom() + PROMPT_BOTTOM;
        items.push(Item::Prompt(boxed));
    }

    // ---- what stays put under them
    let status_width = inner - 2.0 * STATUS_INSET;
    let status_lines = match &model.status {
        Some(status) => wrap(measure, &status.text, SMALL, status_width),
        None => Vec::new(),
    };
    let status_h = (status_lines.len() as f32 * SMALL_LINE).max(STATUS_MIN);

    let mut keys = Vec::new();
    let (mut x, mut line) = (0.0, 0);
    for (key, label) in crate::footer(model, view.selected) {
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

    let below = STATUS_TOP + status_h + KEYS_TOP + 1.0 + KEYS_PAD + keys_h + PAD;
    let list_h = content.min(max_height - list_top - below).max(0.0);
    let mut scroll = view.scroll;
    if let Some((top, bottom)) = focus.filter(|_| view.follow) {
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
        width: WIDTH,
        height: keys_y + keys_h + PAD,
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
    let inner = WIDTH - 2.0 * PAD;
    let lines = LINE + if row.sub.is_some() { SMALL_LINE } else { 0.0 };
    let trailing = row
        .trailing
        .as_ref()
        .map_or(0.0, |t| ROW_GAP + measure.mono(t, SMALL));
    let room = inner - 2.0 * ROW_PAD_X - MARK - ROW_GAP - trailing;
    RowBox {
        rect: Rect {
            x: PAD,
            y,
            w: inner,
            h: (lines + 2.0 * ROW_PAD_Y).max(ROW_MIN),
        },
        id: row.id.clone(),
        name: elide(measure, &row.name, TEXT, room),
        sub: row.sub.as_ref().map(|s| elide(measure, s, SMALL, room)),
        tone: row.tone,
        mark: row.mark,
        trailing: row.trailing.clone(),
        selected: view.selected == Some(row.id.as_str()),
        hover: matches!(view.hover, Some(Hit::Row(id)) if *id == row.id),
    }
}

fn prompt_box(
    prompt: &controls_model::Prompt,
    y: f32,
    typed: usize,
    measure: &dyn Measure,
) -> PromptBox {
    let x = PAD + PROMPT_LEFT;
    let w = WIDTH - PAD - x;
    let text_w = w - PROMPT_RULE - 2.0 * PROMPT_PAD_X;
    let label = wrap(measure, &prompt.label, SMALL, text_w);
    let error = match &prompt.error {
        Some(error) => wrap(measure, error, SMALL, text_w),
        None => Vec::new(),
    };
    let top = y + PROMPT_TOP;
    let field_y = top + PROMPT_PAD_TOP + label.len() as f32 * SMALL_LINE + PROMPT_GAP;
    let mut bottom = field_y + FIELD_H;
    if !error.is_empty() {
        bottom += PROMPT_GAP + error.len() as f32 * SMALL_LINE;
    }
    PromptBox {
        rect: Rect {
            x,
            y: top,
            w,
            h: bottom + PROMPT_PAD_BOTTOM - top,
        },
        label,
        field: Rect {
            x: x + PROMPT_RULE + PROMPT_PAD_X,
            y: field_y,
            w: text_w,
            h: FIELD_H,
        },
        typed,
        error,
    }
}

/// `text` on lines no wider than `width`, broken at spaces. A word too long
/// for a line is broken where it has to be.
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
fn elide(measure: &dyn Measure, text: &str, size: f32, width: f32) -> String {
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
    use controls_model::Status;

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
    fn a_row_without_small_print_is_still_a_finger_tall() {
        let mut m = model(0);
        m.sections[0].rows[1].sub = None;
        let layout = Shell::default().layout(&m, &Mono, TALL);
        assert_eq!(rows(&layout)[1].rect.h, 30.0);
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
}
