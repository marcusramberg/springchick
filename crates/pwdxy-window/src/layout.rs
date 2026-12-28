//! Where everything is, in logical px.

use chrono::{Local, TimeZone};
use pwdxy::form::{Form, Text, NAMES, PASSWORD};
use sc_controls_shell::metrics::*;
use sc_controls_shell::{elide, wrap, Measure, Rect, RowBox};
use sc_controls_skia::parts::{field_start, Align};
use webxy_vault::names::{site_host, visible};
use webxy_vault::pwdxy::{Entry, Field};
use webxy_vault::wire::Finger;

use crate::app::{choice, line, Act, App, Locked, Now, On, Target, View, CHOICES};

/// From here on the login is beside the list.
const WIDE: f32 = 700.0;
const DETAIL: f32 = 640.0;
/// From the hairline between the two to each.
const BETWEEN: f32 = 12.0;
/// A phone's window is narrower than this.
const PHONE: f32 = 500.0;
const PHONE_BAR: f32 = 56.0;
const PHONE_PAD: f32 = 12.0;
const PHONE_WORD: f32 = 8.0;

const FACT_LEFT: f32 = 28.0;
const FACT_LABEL: f32 = 104.0;
const PHONE_LABEL: f32 = 96.0;
const ACTS_GAP: f32 = 12.0;
const LABEL_GAP: f32 = 3.0;
const FIELD_GAP: f32 = 8.0;
const HIDDEN: &str = "••••••••••••••••";
const PHONE_HIDDEN: &str = "•••••••••";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ink {
    Fg,
    Muted,
    Primary,
    Red,
    Blue,
    Hairline,
    /// Beside the facts of the selected login.
    Off,
    /// Behind what is selected of a text.
    Picked,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Face {
    Text,
    Small,
    Section,
    Title,
}

impl Face {
    pub fn metrics(self) -> (f32, f32) {
        match self {
            Face::Text => (TEXT, LINE),
            Face::Small => (SMALL, SMALL_LINE),
            Face::Section => (SECTION, SECTION_LINE),
            Face::Title => (TITLE, TITLE_LINE),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    Text {
        face: Face,
        says: String,
        at: (f32, f32),
        ink: Ink,
        align: Align,
    },
    Row(Box<RowBox>),
    Fill(Rect, Ink),
    Field {
        rect: Rect,
        says: String,
        /// What is left of the caret, where the keys go.
        before: Option<String>,
        /// What is left of the selection, and what is left of its end.
        picked: Option<[String; 2]>,
        /// What its right end keeps for something else.
        kept: f32,
    },
    Key(String, Rect),
    Sensor(Rect, String),
    /// What follows shows inside this alone, until the next.
    Clip(Option<Rect>),
}

pub struct Scroll {
    pub at: f32,
    /// What was selected or typed into moves into sight.
    pub follow: bool,
}

/// Where a text is that can be selected.
pub struct Words {
    pub on: On,
    rect: Rect,
    /// Of its first line.
    at: (f32, f32),
    lines: Vec<String>,
    /// How many characters it has, with those that its line has no room for.
    whole: usize,
}

impl Words {
    /// After which of its characters is nearest.
    pub fn nearest(&self, measure: &dyn Measure, x: f32, y: f32) -> usize {
        let last = self.lines.len().saturating_sub(1);
        let line = (((y - self.at.1) / LINE).max(0.0) as usize).min(last);
        let before: usize = self.lines[..line].iter().map(|l| l.chars().count()).sum();
        let chars: Vec<char> = self.lines[line].chars().collect();
        let wide = |n: usize| measure.mono(&chars[..n].iter().collect::<String>(), TEXT);
        let (mut low, mut high) = (0, chars.len());
        while low < high {
            let middle = (low + high) / 2;
            match self.at.0 + (wide(middle) + wide(middle + 1)) / 2.0 < x {
                true => low = middle + 1,
                false => high = middle,
            }
        }
        match (line, low) == (last, chars.len()) {
            true => self.whole,
            false => before + low,
        }
    }
}

#[derive(Default)]
pub struct Picture {
    pub pieces: Vec<Piece>,
    hits: Vec<(Rect, Target)>,
    words: Vec<Words>,
    pub phone: bool,
}

impl Picture {
    /// What was laid out last lies on top.
    pub fn hit(&self, x: f32, y: f32) -> Option<&Target> {
        let mut hits = self.hits.iter().rev();
        hits.find(|(rect, _)| rect.contains(x, y)).map(|(_, t)| t)
    }

    /// The text that is there to be selected, with no button over it.
    pub fn words(&self, x: f32, y: f32) -> Option<&Words> {
        let act = matches!(self.hit(x, y), Some(Target::Act(_)));
        let mut words = self.words.iter().filter(|_| !act);
        words.find(|words| words.rect.contains(x, y))
    }

    pub fn words_on(&self, on: On) -> Option<&Words> {
        self.words.iter().find(|words| words.on == on)
    }

    fn text(&mut self, face: Face, says: impl Into<String>, at: (f32, f32), ink: Ink) {
        self.pieces.push(Piece::Text {
            face,
            says: says.into(),
            at,
            ink,
            align: Align::Start,
        });
    }

    fn right(&mut self, face: Face, says: impl Into<String>, at: (f32, f32), ink: Ink) {
        self.pieces.push(Piece::Text {
            face,
            says: says.into(),
            at,
            ink,
            align: Align::End,
        });
    }
}

pub struct Sheet<'a> {
    pub measure: &'a dyn Measure,
    pub size: (f32, f32),
    pub touch: bool,
    pub now: Now,
}

/// Lays out down a column, from `y` on.
struct Column<'a> {
    sheet: &'a Sheet<'a>,
    out: Picture,
    x: f32,
    w: f32,
    y: f32,
    /// What is to be in sight, from its top to its foot.
    sight: Option<(f32, f32)>,
}

pub fn layout(app: &App, sheet: &Sheet, scroll: &mut Scroll) -> Picture {
    let (width, height) = sheet.size;
    let phone = sheet.touch && width < PHONE;
    let pad = if phone { PHONE_PAD } else { PAD };
    let mut foot = Column::new(sheet, pad, width - 2.0 * pad, phone);
    let top_of_foot = match phone {
        true => foot.phone_foot(app, height),
        false => foot.foot(app, height),
    };
    let foot = foot.out;

    let mut body = Column::new(sheet, pad, width - 2.0 * pad, phone);
    if let View::Gone(_) | View::Locked(_) = &app.view {
        body.locked(app, top_of_foot);
        body.out.absorb(foot);
        return body.out;
    }
    body.y = pad;
    let wide = !phone && width >= WIDE;
    let whole = body.w;
    if wide {
        body.w = WIDTH - BETWEEN - 1.0;
    }
    // What stays while the rest scrolls.
    let title = match &app.view {
        View::Settings(_) => "Settings",
        _ => "Passwords",
    };
    body.title(title, app);
    let logins = match &app.view {
        View::Form(form) => wide || form.of.is_some(),
        view => matches!(view, View::Logins | View::Delete),
    };
    if logins && !phone {
        body.search(app);
    }
    if logins {
        let found = app.list.found().count();
        body.section("logins", Some(found.to_string()));
    }
    let start = body.y;
    let view = Rect {
        x: 0.0,
        y: start,
        w: if wide { pad + body.w } else { width },
        h: (top_of_foot - start).max(0.0),
    };
    body.out.pieces.push(Piece::Clip(Some(view)));
    let before = (body.out.hits.len(), body.out.words.len());
    match &app.view {
        View::Settings(at) => body.settings(app, *at),
        View::Form(form) if !logins => {
            body.section("new login", None);
            body.form(form, 0.0);
        }
        _ => body.logins(app, !wide),
    }
    let over = (body.y - start - view.h).max(0.0);
    if let Some((top, bottom)) = body.sight.filter(|_| scroll.follow) {
        let (top, bottom) = (top - start, bottom - start);
        scroll.at = scroll.at.max(bottom - view.h).min(top);
    }
    scroll.at = scroll.at.clamp(0.0, over);
    scroll.follow = false;
    body.out.shift(before, scroll.at, view);
    body.out.pieces.push(Piece::Clip(None));

    if wide {
        let line = Rect {
            x: pad + WIDTH - 1.0,
            y: pad,
            w: 1.0,
            h: top_of_foot - pad,
        };
        body.out.pieces.push(Piece::Fill(line, Ink::Hairline));
        let mut beside = Column::new(sheet, pad + WIDTH + BETWEEN, 0.0, phone);
        beside.w = (whole - WIDTH - BETWEEN).min(DETAIL);
        beside.y = pad;
        match (&app.view, app.list.selected()) {
            (View::Form(form), _) => {
                let name = match &form.of {
                    Some(entry) => visible(&entry.title),
                    None => "New login".into(),
                };
                beside.heading(&name);
                beside.form(form, 0.0);
            }
            (View::Logins | View::Delete, Some(entry)) => beside.detail(app, entry),
            _ => {}
        }
        body.out.absorb(beside.out);
    }
    body.out.absorb(foot);
    body.out
}

impl Picture {
    fn absorb(&mut self, other: Picture) {
        self.pieces.extend(other.pieces);
        self.hits.extend(other.hits);
        self.words.extend(other.words);
    }

    /// Moves what was laid out in `view` up by `by`: its pieces are those
    /// after the clip, its hits and its words those from these on.
    fn shift(&mut self, (hits, words): (usize, usize), by: f32, view: Rect) {
        let clip = Piece::Clip(Some(view));
        let after = self.pieces.iter().rposition(|p| *p == clip);
        for piece in &mut self.pieces[after.map_or(0, |i| i + 1)..] {
            match piece {
                Piece::Text { at, .. } => at.1 -= by,
                Piece::Row(row) => row.rect.y -= by,
                Piece::Fill(rect, _) | Piece::Key(_, rect) | Piece::Sensor(rect, _) => rect.y -= by,
                Piece::Field { rect, .. } => rect.y -= by,
                Piece::Clip(_) => {}
            }
        }
        let words = self.words[words..].iter_mut().map(|words| {
            words.at.1 -= by;
            &mut words.rect
        });
        let hits = self.hits[hits..].iter_mut().map(|(rect, _)| rect);
        for rect in hits.chain(words) {
            let bottom = (rect.bottom() - by).min(view.bottom());
            rect.y = (rect.y - by).max(view.y);
            rect.h = (bottom - rect.y).max(0.0);
        }
    }
}

pub fn date(unix: i64) -> String {
    let then = Local.timestamp_opt(unix, 0).single();
    then.map_or_else(String::new, |t| t.format("%-d %b %Y").to_string())
}

/// `105 746`, as such codes are read out.
pub fn in_halves(code: &str) -> String {
    match code.len() {
        6 | 8 if code.is_ascii() => {
            let (a, b) = code.split_at(code.len() / 2);
            format!("{a} {b}")
        }
        _ => code.into(),
    }
}

/// One of a login's facts, and what can be done with it.
struct Fact {
    label: &'static str,
    /// Broken into as many lines as it takes, and not cut.
    whole: bool,
    says: String,
    /// To select it by, and what is selected.
    on: Option<(On, Option<(usize, usize)>)>,
    left: Option<String>,
    acts: Vec<(&'static str, &'static str, Act)>,
}

fn fact(label: &'static str, says: String) -> Fact {
    Fact {
        label,
        whole: false,
        says,
        on: None,
        left: None,
        acts: Vec::new(),
    }
}

impl<'a> Column<'a> {
    fn new(sheet: &'a Sheet<'a>, x: f32, w: f32, phone: bool) -> Self {
        Self {
            sheet,
            out: Picture {
                phone,
                ..Picture::default()
            },
            x,
            w,
            y: 0.0,
            sight: None,
        }
    }

    fn wide(&self, text: &str, size: f32) -> f32 {
        self.sheet.measure.mono(text, size)
    }

    fn cut(&self, text: &str, size: f32, w: f32) -> String {
        elide(self.sheet.measure, &visible(text), size, w)
    }

    fn row_min(&self) -> f32 {
        match self.out.phone {
            true => FINGER,
            false => ROW_MIN,
        }
    }

    fn heading(&mut self, says: &str) {
        self.y += TITLE_TOP;
        let says = self.cut(says, TITLE, self.w - 2.0 * INSET);
        let at = (self.x + INSET, self.y);
        self.out.text(Face::Title, says, at, Ink::Fg);
        self.y += TITLE_LINE + TITLE_BOTTOM;
    }

    fn title(&mut self, says: &str, app: &App) {
        if !self.out.phone {
            return self.heading(says);
        }
        self.y -= PHONE_PAD - 4.0;
        let at = (self.x + INSET, self.y + (FINGER - TITLE_LINE) / 2.0);
        self.out.text(Face::Title, says, at, Ink::Fg);
        if let View::Logins = app.view {
            self.word("settings", Act::Settings, self.x + self.w, self.y, Ink::Fg);
        }
        self.y += FINGER;
    }

    /// Ends at `right`, for a finger. Says where it starts.
    fn word(&mut self, says: &str, act: Act, right: f32, y: f32, ink: Ink) -> f32 {
        let pad = if ink == Ink::Fg {
            PHONE_PAD
        } else {
            PHONE_WORD
        };
        let w = self.wide(says, TEXT) + 2.0 * pad;
        let rect = Rect {
            x: right - w,
            y,
            w,
            h: FINGER,
        };
        let at = (rect.x + pad, y + (FINGER - LINE) / 2.0);
        self.out.text(Face::Text, says, at, ink);
        self.out.hits.push((rect, Target::Act(act)));
        rect.x
    }

    fn search(&mut self, app: &App) {
        let rect = Rect {
            x: self.x + INSET,
            y: self.y,
            w: self.w - 2.0 * INSET,
            h: FIELD_H,
        };
        self.search_in(app, rect);
        self.y += FIELD_H;
    }

    fn search_in(&mut self, app: &App, rect: Rect) {
        let search = app.list.search();
        self.typed(On::Search, rect, search, app.list.is_searching(), 0.0);
        if search.text().is_empty() {
            let at = (rect.x + 1.0 + FIELD_PAD_X, rect.y + (rect.h - LINE) / 2.0);
            self.out.text(Face::Text, "search", at, Ink::Muted);
        }
        self.out.hits.push((rect, Target::Search));
    }

    /// `on`: the keys go there.
    fn typed(&mut self, which: On, rect: Rect, text: &Text, on: bool, kept: f32) {
        let says = visible(text.text());
        let before = on.then(|| visible(text.before()));
        let run = before
            .as_ref()
            .map_or(0.0, |before| self.wide(before, TEXT));
        self.out.words.push(Words {
            on: which,
            rect,
            at: (field_start(rect, run, kept), rect.y + (rect.h - LINE) / 2.0),
            whole: says.chars().count(),
            lines: vec![says.clone()],
        });
        let picked = text.picked().filter(|_| on);
        self.out.pieces.push(Piece::Field {
            rect,
            says,
            before,
            picked: picked.map(|ends| ends.map(visible)),
            kept,
        });
    }

    fn section(&mut self, says: &str, count: Option<String>) {
        self.y += SECTION_TOP;
        let (left, right) = (self.x + INSET, self.x + self.w - INSET);
        self.out
            .text(Face::Section, says, (left, self.y), Ink::Muted);
        if let Some(count) = count {
            self.out
                .right(Face::Section, count, (right, self.y), Ink::Muted);
        }
        self.y += SECTION_LINE + SECTION_BOTTOM;
    }

    fn row(&mut self, name: &str, sub: &str, trailing: &str, selected: bool, target: Target) {
        let left = ROW_PAD_X + MARK + ROW_GAP;
        let end = self.wide(trailing, SMALL);
        let gap = if trailing.is_empty() { 0.0 } else { ROW_GAP };
        let room = self.w - left - ROW_PAD_X - end - gap;
        let lines = LINE + SMALL_LINE;
        let rect = Rect {
            x: self.x,
            y: self.y,
            w: self.w,
            h: (lines + 2.0 * ROW_PAD_Y).max(self.row_min()),
        };
        self.out.pieces.push(Piece::Row(Box::new(RowBox {
            rect,
            id: String::new(),
            name: self.cut(name, TEXT, room),
            sub: Some(self.cut(sub, SMALL, room)),
            tone: None,
            mark: false,
            marker: None,
            icon: None,
            trailing: (!trailing.is_empty()).then(|| trailing.into()),
            age: None,
            choice: None,
            pending: false,
            key: None,
            flash: None,
            info: false,
            selected,
            hover: false,
        })));
        self.out.hits.push((rect, target));
        self.y += rect.h;
        if selected {
            self.sight = Some((rect.y, self.y));
        }
    }

    fn logins(&mut self, app: &App, in_place: bool) {
        for entry in app.list.found() {
            let on = app.list.is_selected(entry);
            let target = Target::Row(entry.id.clone());
            self.row(&entry.title, &entry.name, &entry.kinds(), on, target);
            if let (View::Form(form), true) = (&app.view, on && in_place) {
                self.form(form, PROMPT_LEFT);
            } else if on && in_place {
                self.behind_a_rule(PROMPT_LEFT, Ink::Off, |column| {
                    column.facts(app, entry);
                    if entry.passkey.is_some() && !column.out.phone {
                        let made = entry.passkey.map_or_else(String::new, date);
                        column.fact(fact("passkey", format!("made {made}")));
                    }
                    if let (View::Logins, true) = (&app.view, column.out.phone) {
                        let (right, y) = (column.x + column.w, column.y);
                        let left = column.word("edit", Act::Edit, right, y, Ink::Fg);
                        column.word("delete", Act::Remove, left - PROMPT_GAP, y, Ink::Fg);
                        column.y += FINGER;
                    }
                });
                self.delete(app, entry, PROMPT_LEFT);
            }
        }
        if app.list.found().next().is_none() {
            let says = match app.list.is_empty() {
                true => "No logins yet.",
                false => "No login matches.",
            };
            let at = (self.x + ROW_PAD_X, self.y + ROW_PAD_X);
            self.out.text(Face::Small, says, at, Ink::Muted);
        }
    }

    /// What belongs to the row above it. It is in sight with its row.
    fn behind_a_rule(&mut self, left: f32, ink: Ink, inside: impl FnOnce(&mut Self)) {
        self.y += PROMPT_TOP;
        let (x, w, top) = (self.x, self.w, self.y);
        let row = self.sight.take();
        self.x += left + PROMPT_RULE;
        self.w -= left + PROMPT_RULE;
        inside(self);
        (self.x, self.w) = (x, w);
        let rule = Rect {
            x: x + left,
            y: top,
            w: PROMPT_RULE,
            h: self.y - top,
        };
        self.out.pieces.push(Piece::Fill(rule, ink));
        self.y += PROMPT_BOTTOM;
        let whole = row.map(|(from, _)| (from, self.y));
        self.sight = self.sight.or(whole);
    }

    fn detail(&mut self, app: &App, entry: &Entry) {
        self.heading(&entry.title);
        self.section("login", None);
        self.facts(app, entry);
        if let Some(made) = entry.passkey {
            self.section("passkey", None);
            self.fact(fact("made", date(made)));
        }
        self.section("history", None);
        self.fact(fact("changed", date(entry.changed)));
        self.delete(app, entry, 0.0);
    }

    fn delete(&mut self, app: &App, entry: &Entry, left: f32) {
        let View::Delete = app.view else {
            return;
        };
        self.behind_a_rule(left, Ink::Blue, |column| {
            column.x += PROMPT_PAD_X;
            column.w -= 2.0 * PROMPT_PAD_X;
            column.y += PROMPT_PAD_TOP;
            let asks = format!("delete {}?", visible(&entry.title));
            column.says(&asks, Face::Small, Ink::Muted);
            column.y += LABEL_GAP;
            column.says(pwdxy::deleted(entry), Face::Text, Ink::Fg);
            column.y += PROMPT_PAD_BOTTOM;
        });
    }

    fn code_label(&self) -> &'static str {
        match self.out.phone {
            true => "code",
            false => "one-time code",
        }
    }

    fn facts(&mut self, app: &App, entry: &Entry) {
        let on = |on: On| Some((on, app.picked(on)));
        let (show, says) = match app.password() {
            Some(password) => ("hide", visible(password)),
            None if self.out.phone => ("show", PHONE_HIDDEN.into()),
            None => ("show", HIDDEN.into()),
        };
        self.fact(match entry.bare {
            true => fact("password", "none".into()),
            false => Fact {
                whole: app.password().is_some(),
                on: app.password().and_then(|_| on(On::Password)),
                acts: vec![
                    (show, "s", Act::Show),
                    ("copy", "↵", Act::Copy(Field::Password)),
                ],
                ..fact("password", says)
            },
        });
        self.fact(Fact {
            acts: vec![("copy", "u", Act::Copy(Field::Username))],
            on: on(On::Username),
            ..fact("username", entry.name.clone())
        });
        if entry.code.is_some() {
            let code = app
                .code(self.sheet.now)
                .filter(|(text, _)| !text.is_empty());
            let says = code.map_or_else(|| "••• •••".into(), |(text, _)| in_halves(text));
            self.fact(Fact {
                on: code.and_then(|_| on(On::Code)),
                left: code.map(|(_, left)| format!("{left} s")),
                acts: vec![("copy", "c", Act::Copy(Field::Code))],
                ..fact(self.code_label(), says)
            });
        }
        if !entry.site.is_empty() {
            self.fact(Fact {
                acts: vec![("open", "o", Act::Site)],
                on: on(On::Site),
                ..fact(
                    "site",
                    site_host(&entry.site).unwrap_or(&entry.site).to_owned(),
                )
            });
        }
    }

    fn fact(&mut self, fact: Fact) {
        let phone = self.out.phone;
        let (pad_x, label) = match phone {
            true => (0.0, PHONE_LABEL),
            false => (ROW_PAD_X, FACT_LABEL),
        };
        let x = self.x + FACT_LEFT;
        let from = x + label + ROW_GAP;
        let mut right = self.x + self.w - pad_x;
        let top = self.y;
        for (n, (says, key, act)) in fact.acts.iter().rev().enumerate() {
            if phone {
                right = self.word(says, *act, right, top, Ink::Primary);
                continue;
            }
            right -= if n == 0 { 0.0 } else { ACTS_GAP };
            right = self.keyed(says, key, *act, right, top + ROW_MIN / 2.0);
        }
        if let Some(left) = &fact.left {
            let gap = if phone { 0.0 } else { ROW_GAP };
            let at = (right - gap, top + (self.row_min() - SMALL_LINE) / 2.0);
            self.out.right(Face::Small, left.clone(), at, Ink::Muted);
            right -= gap + self.wide(left, SMALL);
        }
        let room = right - ROW_GAP - from;
        let lines = match fact.whole {
            true => broken(self.sheet.measure, &fact.says, room),
            false => vec![self.cut(&fact.says, TEXT, room)],
        };
        let first = top + (self.row_min() - LINE) / 2.0;
        self.out
            .text(Face::Text, fact.label, (x, first), Ink::Muted);
        let more = (lines.len().max(1) - 1) as f32 * LINE;
        if let Some((on, picked)) = fact.on.filter(|_| !fact.says.is_empty()) {
            self.picked(&lines, picked, (from, first));
            self.out.words.push(Words {
                on,
                // A drag from its first letter often begins a little before it.
                rect: Rect {
                    x: from - ROW_GAP,
                    y: top,
                    w: room.max(0.0) + ROW_GAP,
                    h: self.row_min() + more,
                },
                at: (from, first),
                lines: lines.clone(),
                whole: visible(&fact.says).chars().count(),
            });
        }
        for (n, line) in lines.into_iter().enumerate() {
            let at = (from, first + n as f32 * LINE);
            self.out.text(Face::Text, line, at, Ink::Fg);
        }
        self.y += self.row_min() + more;
    }

    /// Behind what is selected of these lines.
    fn picked(&mut self, lines: &[String], picked: Option<(usize, usize)>, (x, y): (f32, f32)) {
        let Some((from, to)) = picked else {
            return;
        };
        let mut before = 0;
        for (n, line) in lines.iter().enumerate() {
            let chars: Vec<char> = line.chars().collect();
            let within = |at: usize| at.clamp(before, before + chars.len()) - before;
            let wide = |at: usize| self.wide(&chars[..at].iter().collect::<String>(), TEXT);
            let (left, right) = (wide(within(from)), wide(within(to)));
            before += chars.len();
            if left < right {
                let rect = Rect {
                    x: x + left,
                    y: y + n as f32 * LINE,
                    w: right - left,
                    h: LINE,
                };
                self.out.pieces.push(Piece::Fill(rect, Ink::Picked));
            }
        }
    }

    /// `copy ↵`, ending at `right`. Says where it starts.
    fn keyed(&mut self, says: &str, key: &str, act: Act, right: f32, middle: f32) -> f32 {
        let boxed = (self.wide(key, KEY_TEXT) + 2.0 * (KEY_PAD_X + 1.0)).max(KEY_MIN);
        let says = format!("{says} ");
        let x = right - boxed - self.wide(&says, SMALL);
        let at = (x, middle - SMALL_LINE / 2.0);
        self.out.text(Face::Small, says, at, Ink::Muted);
        let h = KEY_LINE + 2.0;
        let rect = Rect {
            x: right - boxed,
            y: middle - h / 2.0,
            w: boxed,
            h,
        };
        self.out.pieces.push(Piece::Key(key.into(), rect));
        let press = Rect {
            x,
            y: middle - ROW_MIN / 2.0,
            w: right - x,
            h: ROW_MIN,
        };
        self.out.hits.push((press, Target::Act(act)));
        x
    }

    fn form(&mut self, form: &Form, left: f32) {
        self.behind_a_rule(left, Ink::Blue, |column| {
            column.x += PROMPT_PAD_X;
            column.w -= 2.0 * PROMPT_PAD_X;
            column.y += PROMPT_PAD_TOP;
            for at in 0..NAMES.len() {
                column.field(form, at);
            }
            if let Some(entry) = &form.of {
                let kept = [
                    (column.code_label(), entry.code.is_some()),
                    ("passkey", entry.passkey.is_some()),
                ];
                column.x -= FACT_LEFT;
                column.w += FACT_LEFT;
                for (label, _) in kept.into_iter().filter(|(_, has)| *has) {
                    column.fact(fact(label, "kept as it is".into()));
                }
            }
            column.y += PROMPT_GAP;
        });
    }

    fn field(&mut self, form: &Form, at: usize) {
        let top = self.y;
        self.out
            .text(Face::Small, NAMES[at], (self.x, top), Ink::Muted);
        self.y += SMALL_LINE + LABEL_GAP;
        let on = form.at == at;
        let rect = Rect {
            x: self.x,
            y: self.y,
            w: self.w,
            h: if self.out.phone { FINGER } else { FIELD_H },
        };
        self.out.hits.push((rect, Target::Field(at)));
        // Laid out here, and drawn over the field.
        let mut over = Vec::new();
        let mut kept = 0.0;
        if at == PASSWORD && on {
            let (from, right) = (self.out.pieces.len(), rect.right() - FIELD_PAD_X);
            let left = match self.out.phone {
                true => self.word("new one", Act::Generate, rect.right(), rect.y, Ink::Primary),
                false => {
                    let middle = rect.y + rect.h / 2.0;
                    self.keyed("new one", "ctrl g", Act::Generate, right, middle)
                }
            };
            over = self.out.pieces.split_off(from);
            kept = right - left;
        }
        self.typed(On::Field(at), rect, &form.texts[at], on, kept);
        self.out.pieces.extend(over);
        self.y += rect.h + FIELD_GAP;
        if on {
            self.sight = Some((top, self.y));
        }
    }

    fn settings(&mut self, app: &App, at: usize) {
        self.section("lock the vault", None);
        for (n, lock) in CHOICES.into_iter().enumerate() {
            let (name, sub) = choice(lock);
            self.row(name, sub, "", n == at, Target::Choice(n));
            if let Some(Piece::Row(row)) = self.out.pieces.last_mut() {
                row.mark = lock == app.lock;
            }
            if n != at {
                continue;
            }
            self.behind_a_rule(PROMPT_LEFT, Ink::Off, |column| {
                let x = column.x + PROMPT_PAD_X;
                column.y += PROMPT_PAD_TOP;
                let says = "the line for it, under [vault]";
                column
                    .out
                    .text(Face::Small, says, (x, column.y), Ink::Muted);
                column.y += SMALL_LINE + LABEL_GAP;
                let at = (x, column.y);
                column.out.text(Face::Text, line(lock), at, Ink::Fg);
                column.y += LINE + PROMPT_PAD_TOP;
            });
        }
        let says = "after a restart it always needs the vault password";
        self.y += PROMPT_PAD_TOP;
        for line in wrap(self.sheet.measure, says, SMALL, self.w - 2.0 * ROW_PAD_X) {
            let at = (self.x + ROW_PAD_X, self.y);
            self.out.text(Face::Small, line, at, Ink::Muted);
            self.y += SMALL_LINE;
        }
    }

    /// In the middle of what is over the foot.
    fn locked(&mut self, app: &App, foot: f32) {
        let w = WIDTH.min(self.w);
        self.x += (self.w - w) / 2.0;
        self.w = w;
        let height = 150.0;
        self.y = ((foot - height) / 2.0).max(PAD);
        self.heading("Passwords");
        self.behind_a_rule(INSET, Ink::Blue, |column| {
            column.x += PROMPT_PAD_X;
            column.w -= 2.0 * PROMPT_PAD_X;
            column.y += PROMPT_PAD_TOP;
            match &app.view {
                View::Gone(why) => column.says(why, Face::Text, Ink::Fg),
                View::Locked(locked) => column.lock(locked),
                _ => {}
            }
            column.y += PROMPT_PAD_BOTTOM - PROMPT_GAP;
        });
    }

    fn says(&mut self, says: &str, face: Face, ink: Ink) {
        let (size, height) = face.metrics();
        for line in wrap(self.sheet.measure, says, size, self.w) {
            self.out.text(face, line, (self.x, self.y), ink);
            self.y += height;
        }
    }

    fn lock(&mut self, locked: &Locked) {
        let why = locked.why.as_deref().filter(|_| !locked.typing);
        self.says(why.unwrap_or("locked"), Face::Small, Ink::Muted);
        self.y += LABEL_GAP + PROMPT_GAP;
        let other = if locked.pin { "PIN" } else { "vault password" };
        let top = self.y;
        if locked.typing {
            self.says("Type it in the Vault drawer", Face::Text, Ink::Fg);
        } else if !locked.takes_a_finger() {
            self.says(&format!("It takes the {other}"), Face::Text, Ink::Fg);
        } else {
            let mark = Rect {
                x: self.x,
                y: self.y,
                w: SENSOR,
                h: SENSOR,
            };
            self.out
                .pieces
                .push(Piece::Sensor(mark, "Touch the sensor".into()));
            self.y += SENSOR + PROMPT_GAP;
        }
        let tries = if locked.misses == 1 { "try" } else { "tries" };
        match locked.finger {
            Finger::Missed => {
                let says = format!("Not this finger · {} {tries}", locked.misses);
                self.says(&says, Face::Small, Ink::Red);
            }
            Finger::Unclear => self.says("Not read well", Face::Small, Ink::Red),
            Finger::Reading | Finger::Off => {}
        }
        let press = Rect {
            x: self.x,
            y: top,
            w: self.w,
            h: self.y - top,
        };
        self.out.hits.push((press, Target::Act(Act::Unlock)));
    }

    /// The status over the keys. Says where it starts.
    fn foot(&mut self, app: &App, height: f32) -> f32 {
        let keys: &[(&str, &str, Option<Act>)] = match &app.view {
            View::Gone(_) => &[
                ("↵", "try again", Some(Act::Unlock)),
                ("q", "close", Some(Act::Close)),
            ],
            View::Locked(locked) if locked.takes_a_finger() => &[
                match locked.pin {
                    true => ("p", "use the PIN", Some(Act::Unlock)),
                    false => ("p", "use the password", Some(Act::Unlock)),
                },
                ("q", "close", Some(Act::Close)),
            ],
            View::Locked(_) => &[
                ("↵", "unlock", Some(Act::Unlock)),
                ("q", "close", Some(Act::Close)),
            ],
            View::Logins => &[
                ("j/k", "move", None),
                ("↵", "copy password", Some(Act::Copy(Field::Password))),
                ("/", "search", None),
                ("e", "edit", Some(Act::Edit)),
                ("n", "new", Some(Act::New)),
                ("d", "delete", Some(Act::Remove)),
                (",", "settings", Some(Act::Settings)),
                ("l", "lock", Some(Act::Lock)),
                ("q", "close", Some(Act::Close)),
            ],
            View::Form(_) => &[
                ("tab", "next", None),
                ("ctrl s", "save", Some(Act::Save)),
                ("esc", "leave as it was", Some(Act::Leave)),
            ],
            View::Delete => &[
                ("↵", "delete", Some(Act::Delete)),
                ("esc", "keep it", Some(Act::Leave)),
            ],
            View::Settings(_) => &[
                ("j/k", "move", None),
                ("↵", "copy the line", None),
                ("esc", "back to the logins", Some(Act::Leave)),
            ],
        };
        let right = self.x + self.w;
        let (mut x, mut line) = (self.x, 0.0);
        let mut placed = Vec::new();
        for (key, says, act) in keys {
            let w = self.wide(&format!("{key} {says}"), SMALL);
            if x > self.x && x + w > right {
                (x, line) = (self.x, line + 1.0);
            }
            placed.push((x, line, w, *key, *says, *act));
            x += w + KEYS_GAP_X;
        }
        let step = SMALL_LINE + KEYS_GAP_Y;
        let keys_y = height - PAD - SMALL_LINE - line * step;
        for (x, line, w, key, says, act) in placed {
            let y = keys_y + line * step;
            self.out.text(Face::Small, key, (x, y), Ink::Fg);
            let after = x + self.wide(&format!("{key} "), SMALL);
            self.out.text(Face::Small, says, (after, y), Ink::Muted);
            let press = Rect {
                x,
                y: y - KEYS_GAP_Y / 2.0,
                w,
                h: step,
            };
            self.out
                .hits
                .extend(act.map(|act| (press, Target::Act(act))));
        }
        let rule = Rect {
            x: self.x,
            y: keys_y - KEYS_PAD - 1.0,
            w: self.w,
            h: 1.0,
        };
        self.out.pieces.push(Piece::Fill(rule, Ink::Hairline));
        self.status(app, rule.y - KEYS_TOP)
    }

    /// Ends at `bottom`. Says where what is over it ends.
    fn status(&mut self, app: &App, bottom: f32) -> f32 {
        let room = self.w - 2.0 * STATUS_INSET;
        let lines = wrap(self.sheet.measure, &visible(&app.status()), SMALL, room);
        let height = (lines.len() as f32 * SMALL_LINE).max(STATUS_MIN);
        let top = bottom - height;
        for (n, line) in lines.into_iter().enumerate() {
            let at = (self.x + STATUS_INSET, top + n as f32 * SMALL_LINE);
            self.out.text(Face::Small, line, at, Ink::Muted);
        }
        top - STATUS_TOP
    }

    /// The search and the words where a thumb is.
    fn phone_foot(&mut self, app: &App, height: f32) -> f32 {
        let bar = height - PHONE_BAR;
        let rule = Rect {
            x: 0.0,
            y: bar,
            w: self.sheet.size.0,
            h: 1.0,
        };
        self.out.pieces.push(Piece::Fill(rule, Ink::Hairline));
        let y = bar + (PHONE_BAR - FINGER) / 2.0;
        let words: &[(&str, Act, Ink)] = match &app.view {
            View::Gone(_) => &[("try again", Act::Unlock, Ink::Fg)],
            View::Locked(Locked { typing: true, .. }) => &[],
            View::Locked(Locked { shut: true, .. }) => &[("unlock", Act::Unlock, Ink::Primary)],
            View::Locked(Locked { pin: true, .. }) => &[("use the PIN", Act::Unlock, Ink::Fg)],
            View::Locked(_) => &[("use the vault password", Act::Unlock, Ink::Fg)],
            View::Logins => &[("new", Act::New, Ink::Fg), ("lock", Act::Lock, Ink::Fg)],
            View::Form(_) => &[
                ("leave", Act::Leave, Ink::Fg),
                ("save", Act::Save, Ink::Primary),
            ],
            View::Delete => &[
                ("keep it", Act::Leave, Ink::Fg),
                ("delete", Act::Delete, Ink::Primary),
            ],
            View::Settings(_) => &[("back", Act::Leave, Ink::Fg)],
        };
        let mut right = self.x + self.w;
        for (says, act, ink) in words.iter().rev() {
            right = self.word(says, *act, right, y, *ink) - PROMPT_GAP;
        }
        if let View::Logins = app.view {
            let rect = Rect {
                x: self.x + INSET,
                y,
                w: right - INSET - self.x - INSET,
                h: FINGER,
            };
            self.search_in(app, rect);
        }
        self.status(app, bar - STATUS_TOP)
    }
}

/// `text` in lines that fit in `w`, broken anywhere: a password has no words.
fn broken(measure: &dyn Measure, text: &str, w: f32) -> Vec<String> {
    let mut lines = vec![String::new()];
    for c in text.chars() {
        let line = lines.last_mut().expect("one line");
        line.push(c);
        if measure.mono(line, TEXT) > w && line.chars().count() > 1 {
            line.pop();
            lines.push(c.into());
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{given, opened};
    use crate::app::{Event, Point};
    use pwdxy::form::Key;
    use webxy_vault::pwdxy::Told;

    struct Mono;

    impl Measure for Mono {
        fn mono(&self, text: &str, size: f32) -> f32 {
            text.chars().count() as f32 * size * 0.6
        }
    }

    fn picture(app: &App, size: (f32, f32), touch: bool) -> Picture {
        let mut scroll = Scroll {
            at: 0.0,
            follow: true,
        };
        scrolled(app, size, touch, &mut scroll)
    }

    fn scrolled(app: &App, size: (f32, f32), touch: bool, scroll: &mut Scroll) -> Picture {
        let sheet = Sheet {
            measure: &Mono,
            size,
            touch,
            now: 100,
        };
        layout(app, &sheet, scroll)
    }

    fn says(picture: &Picture) -> String {
        let says = picture.pieces.iter().filter_map(|piece| match piece {
            Piece::Text { says, .. } | Piece::Field { says, .. } => Some(says.clone()),
            Piece::Row(row) => Some(row.name.clone()),
            _ => None,
        });
        says.collect::<Vec<_>>().join("\n")
    }

    fn act(picture: &Picture, act: Act) -> Rect {
        let found = picture.hits.iter().find(|(_, t)| *t == Target::Act(act));
        found.unwrap_or_else(|| panic!("no {act:?}")).0
    }

    const COLUMN: (f32, f32) = (480.0, 640.0);
    const PANES: (f32, f32) = (1200.0, 800.0);
    const HAND: (f32, f32) = (390.0, 844.0);
    const CHAR: f32 = TEXT * 0.6;

    #[test]
    fn a_text_is_pressed_between_its_nearest_characters_and_dragged_past_its_ends() {
        let app = at_the_forge();
        let picture = picture(&app, PANES, false);
        let words = picture.words_on(On::Username).unwrap();
        let (x, y) = (words.at.0, words.at.1 + 1.0);
        for x in [x - 4.0, x + 1.0] {
            assert_eq!(picture.words(x, y).unwrap().on, On::Username);
        }
        for (dx, at) in [
            (-50.0, 0),
            (0.4, 0),
            (0.6, 1),
            (1.4, 1),
            (1.6, 2),
            (90.0, 3),
        ] {
            assert_eq!(words.nearest(&Mono, x + dx * CHAR, y), at, "{dx}");
        }
        let copy = act(&picture, Act::Copy(Field::Username));
        assert!(picture.words(copy.x + 1.0, copy.y + 1.0).is_none());
    }

    #[test]
    fn what_is_selected_of_a_text_is_marked_on_each_of_its_lines() {
        let mut app = at_the_forge();
        app.on(Event::Key(Key::Char('s')), 100);
        app.on(Event::Told(given(&"x".repeat(200), None)), 100);
        let before = picture(&app, COLUMN, false);
        let words = before.words_on(On::Password).unwrap();
        let line = words.lines[0].chars().count();
        assert!(words.lines.len() > 2 && words.whole == 200);
        let below = words.at.1 + 1.5 * LINE;
        let there = words.nearest(&Mono, words.at.0 + 2.0 * CHAR, below);
        assert_eq!(there, line + 2);

        app.on(Event::Point(On::Password, line - 1, Point::Press), 100);
        app.on(Event::Point(On::Password, there, Point::Extend), 100);
        let after = picture(&app, COLUMN, false);
        let marked = after.pieces.iter().filter_map(|piece| match piece {
            Piece::Fill(rect, Ink::Picked) => Some((rect.w / CHAR).round()),
            _ => None,
        });
        assert_eq!(marked.collect::<Vec<_>>(), [1.0, 2.0]);
    }

    #[test]
    fn a_text_that_is_cut_short_is_selected_whole() {
        let mut app = opened();
        let mut long = crate::app::tests::entries().remove(0);
        long.name = "ada".repeat(60);
        app.on(Event::Told(Told::Changed), 100);
        app.on(Event::Told(Told::Entries(vec![long])), 100);
        let picture = picture(&app, COLUMN, false);
        let words = picture.words_on(On::Username).unwrap();
        assert!(words.lines[0].ends_with('…'));
        assert_eq!(words.nearest(&Mono, 9999.0, words.at.1), 180);
    }

    fn at_the_forge() -> App {
        let mut app = opened();
        app.on(Event::Key(Key::Char('j')), 100);
        app.on(Event::Seen, 100);
        app.on(Event::Told(given("105746", Some(18))), 100);
        app
    }

    #[test]
    fn everything_drawn_is_inside_the_window_at_every_size() {
        for (size, touch) in [
            (COLUMN, false),
            (PANES, false),
            (HAND, true),
            ((330.0, 420.0), false),
        ] {
            for keys in ["", "s", "e", "n", "d", ",", "/"] {
                let mut app = at_the_forge();
                for c in keys.chars() {
                    app.on(Event::Key(Key::Char(c)), 100);
                    app.on(Event::Told(given(&"long-password".repeat(9), None)), 100);
                }
                let picture = picture(&app, size, touch);
                for piece in &picture.pieces {
                    let (x, right) = match piece {
                        Piece::Text {
                            face: Face::Title | Face::Section,
                            at,
                            ..
                        } => (at.0, at.0),
                        Piece::Text {
                            face,
                            says,
                            at,
                            align,
                            ..
                        } => {
                            let w = Mono.mono(says, face.metrics().0);
                            match align {
                                Align::End => (at.0 - w, at.0),
                                _ => (at.0, at.0 + w),
                            }
                        }
                        Piece::Row(row) => (row.rect.x, row.rect.right()),
                        Piece::Field { rect, .. }
                        | Piece::Fill(rect, _)
                        | Piece::Key(_, rect)
                        | Piece::Sensor(rect, _) => (rect.x, rect.right()),
                        Piece::Clip(_) => continue,
                    };
                    let inside = x >= -0.1 && right <= size.0 + 0.1;
                    assert!(inside, "{size:?} {keys:?}: {piece:?}");
                }
            }
        }
    }

    #[test]
    fn a_login_opens_in_place_in_a_column_and_beside_the_list_with_room() {
        let app = at_the_forge();
        let one = picture(&app, COLUMN, false);
        assert!(says(&one).contains("105 746") && says(&one).contains("made "));
        assert!(!says(&one).contains("history"));
        assert!(act(&one, Act::Show).y < 300.0);
        let two = picture(&app, PANES, false);
        assert!(says(&two).contains("history") && says(&two).contains("18 s"));
        assert!(act(&two, Act::Show).x > PAD + WIDTH);
    }

    #[test]
    fn a_password_is_dots_until_it_is_asked_for_and_then_all_of_it() {
        let mut app = at_the_forge();
        let password = "long-password".repeat(9);
        for size in [COLUMN, PANES, HAND] {
            assert!(says(&picture(&app, size, size == HAND)).contains(PHONE_HIDDEN));
        }
        app.on(Event::Key(Key::Char('s')), 100);
        app.on(Event::Told(given(&password, None)), 100);
        for size in [COLUMN, HAND] {
            let shown = says(&picture(&app, size, size == HAND)).replace('\n', "");
            assert!(shown.contains(&password), "{size:?}");
        }
    }

    #[test]
    fn on_a_phone_everything_to_press_is_as_large_as_a_finger() {
        let app = at_the_forge();
        let picture = picture(&app, HAND, true);
        assert!(picture.phone);
        for (rect, target) in &picture.hits {
            assert!(rect.h >= FINGER, "{target:?}: {rect:?}");
        }
        for word in [Act::New, Act::Lock, Act::Settings, Act::Copy(Field::Code)] {
            act(&picture, word);
        }
    }

    #[test]
    fn the_selected_login_scrolls_into_sight_and_none_is_pressed_through_the_foot() {
        let mut app = opened();
        let many = (0..40).map(|n| Entry {
            id: n.to_string(),
            title: format!("login {n}"),
            ..Entry::default()
        });
        app.list.set(many.collect());
        let mut scroll = Scroll {
            at: 0.0,
            follow: true,
        };
        for _ in 0..39 {
            app.on(Event::Key(Key::Down), 0);
        }
        let picture = scrolled(&app, COLUMN, false, &mut scroll);
        assert!(scroll.at > 0.0);
        let copy = act(&picture, Act::Copy(Field::Username));
        assert!(copy.bottom() < COLUMN.1 - 50.0, "{copy:?}");
        let lock = act(&picture, Act::Lock);
        let hit = picture.hit(lock.x + 1.0, lock.y + 1.0);
        assert_eq!(hit, Some(&Target::Act(Act::Lock)));
        for y in 0..60 {
            let hit = picture.hit(60.0, y as f32);
            assert!(!matches!(hit, Some(Target::Row(_))), "{y}: {hit:?}");
        }
    }

    #[test]
    fn a_vault_no_finger_opens_does_not_ask_for_one() {
        let locked = |shut, finger, pin| {
            let mut app = opened();
            app.on(Event::Told(Told::Shut), 0);
            let told = Told::Locked {
                shut,
                finger,
                misses: 1,
                typing: false,
                pin,
                why: shut.then(|| "vault password, once".into()),
            };
            app.on(Event::Told(told), 0);
            let picture = picture(&app, COLUMN, false);
            let sensor = |p: &Piece| matches!(p, Piece::Sensor(..));
            (picture.pieces.iter().any(sensor), says(&picture))
        };
        assert!(locked(false, Finger::Reading, false).0);
        let (sensor, says) = locked(false, Finger::Missed, false);
        assert!(sensor && says.contains("Not this finger · 1 try"));
        let (sensor, says) = locked(true, Finger::Off, false);
        assert!(!sensor && says.contains("It takes the vault password"));
        assert!(says.contains("vault password, once"), "{says}");
        assert!(locked(false, Finger::Off, true)
            .1
            .contains("It takes the PIN"));
    }

    #[test]
    fn a_name_from_the_vault_cannot_turn_the_text_round() {
        let mut app = opened();
        app.list.set(vec![Entry {
            id: "1".into(),
            title: "bank\u{202e}gro.live".into(),
            ..Entry::default()
        }]);
        assert!(!says(&picture(&app, PANES, false)).contains('\u{202e}'));
    }

    #[test]
    fn deleting_is_asked_under_the_login_and_a_phone_has_words_for_it() {
        for (size, touch) in [(COLUMN, false), (PANES, false), (HAND, true)] {
            let mut app = at_the_forge();
            if touch {
                act(&picture(&app, size, touch), Act::Edit);
            }
            let word = act(&picture(&app, size, touch), Act::Remove);
            assert!(word.h >= if touch { FINGER } else { 0.0 });
            app.on(Event::Press(Target::Act(Act::Remove)), 100);
            let asked = picture(&app, size, touch);
            assert!(says(&asked).contains("delete Havn Forge?"));
            assert!(says(&asked).contains("recycle bin"));
            act(&asked, Act::Delete);
            act(&asked, Act::Leave);
        }
    }
}
