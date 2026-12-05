//! The omnibar's model: a field, what it finds, and for the selected row what
//! Enter will do. No drawing and no Wayland; the compositor feeds it a
//! [`Facts`] snapshot and runs the [`Target`] it hands back.

#![forbid(unsafe_code)]

mod diagram;
mod field;

pub use diagram::{fraction, Cell, Diagram, Look, StackRow};
pub use field::Field;

/// Rows an empty field lists: the most used apps.
pub const RECENT: usize = 6;
/// Rows a query lists, which is also the sheet's height.
pub const ROWS: usize = 9;

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
    pub frecency: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub id: u64,
    pub title: String,
    pub app_id: String,
    pub workspace: usize,
    pub column: usize,
    /// Of the output's width.
    pub width: f32,
}

/// What the omnibar can know about the session, taken when it opens.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    pub apps: Vec<App>,
    pub windows: Vec<Window>,
    pub workspaces: usize,
    pub workspace: usize,
    pub focused: Option<u64>,
    /// Each workspace's focused column.
    pub row_focus: Vec<usize>,
    /// A new column's width.
    pub new_width: f32,
    /// The focused column's next preset width.
    pub next_width: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Overview,
    CycleWidth,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// Opens a new window of the app.
    App(String),
    Window(u64),
    Workspace(usize),
    Act(Act),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    App,
    Window,
    Workspace,
    Action,
}

impl Kind {
    fn group(self) -> &'static str {
        match self {
            Kind::App => "apps",
            Kind::Window => "windows",
            Kind::Workspace => "spaces",
            Kind::Action => "actions",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub kind: Kind,
    /// Shown on a group's first row only.
    pub group: &'static str,
    pub name: String,
    pub meta: String,
    /// Char indices of `name` the query matched.
    pub hits: Vec<usize>,
    /// What Enter does, as a verb: "open", "focus", "go to", "run".
    pub verb: &'static str,
    pub target: Target,
    score: f64,
}

/// `Some` when the omnibar wants something done.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Close,
    Run(Target),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    /// On an app, the next of its open windows; elsewhere, down.
    Tab,
    BackTab,
    Enter,
    Escape,
}

/// What Enter will do, drawn as a map, with the keys that change it.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub target: Target,
    pub diagram: Diagram,
    pub hints: Vec<(&'static str, String)>,
}

#[derive(Debug, Default)]
pub struct Omnibar {
    pub field: Field,
    facts: Facts,
    rows: Vec<Row>,
    cursor: usize,
    /// On an app row, which of its windows Tab has picked; `None` opens a new one.
    instance: Option<usize>,
}

impl Omnibar {
    pub fn open(&mut self, facts: Facts) {
        self.field = Field::default();
        self.facts = facts;
        self.cursor = 0;
        self.instance = None;
        self.refresh();
    }

    pub fn facts(&self) -> &Facts {
        &self.facts
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn selected(&self) -> usize {
        self.cursor.min(self.rows.len().saturating_sub(1))
    }

    /// The selected app's open windows, nearest first: this workspace, then
    /// outward.
    fn instances(&self) -> Vec<&Window> {
        let Some(Target::App(id)) = self.current().map(|r| &r.target) else {
            return Vec::new();
        };
        let here = self.facts.workspace;
        let mut found: Vec<&Window> = self
            .facts
            .windows
            .iter()
            .filter(|w| &w.app_id == id)
            .collect();
        found.sort_by_key(|w| (w.workspace.abs_diff(here), w.workspace, w.column));
        found
    }

    /// What Enter will do on the selected row, as the ledger shows it.
    pub fn plan(&self) -> Option<Plan> {
        let r = self.current()?;
        let f = &self.facts;
        let mut plan = Plan {
            target: r.target.clone(),
            diagram: diagram::diagram(f, &r.target),
            hints: vec![("enter", r.verb.to_string())],
        };
        let windows = self.instances();
        if let Some(w) = self.instance.and_then(|i| windows.get(i)) {
            plan.target = Target::Window(w.id);
            plan.diagram = diagram::diagram(f, &plan.target);
            plan.hints = vec![("enter", "focus".into())];
        }
        if !windows.is_empty() {
            let tab = if self.instance.is_some_and(|i| i + 1 >= windows.len()) {
                "a new one".to_string()
            } else if self.instance.is_some() {
                "next window".to_string()
            } else {
                plural(windows.len(), "window")
            };
            plan.hints.push(("tab", tab));
        }
        plan.hints.push(("esc", "close".into()));
        Some(plan)
    }

    pub fn current(&self) -> Option<&Row> {
        self.rows.get(self.selected())
    }

    /// For each row, whether it is the first of its group.
    pub fn firsts(&self) -> impl Iterator<Item = bool> + '_ {
        let rows = &self.rows;
        (0..rows.len()).map(move |i| i == 0 || rows[i - 1].group != rows[i].group)
    }

    /// The focused workspace, counted from 1, and how many there are.
    pub fn session(&self) -> (usize, usize) {
        (self.facts.workspace + 1, self.facts.workspaces.max(1))
    }

    /// The field changed: search again from the top.
    pub fn edited(&mut self) {
        self.cursor = 0;
        self.instance = None;
        self.refresh();
    }

    pub fn select(&mut self, i: usize) {
        self.cursor = i.min(self.rows.len().saturating_sub(1));
        self.instance = None;
    }

    pub fn key(&mut self, key: Key) -> Option<Outcome> {
        let is_app = matches!(self.current().map(|r| r.kind), Some(Kind::App));
        match key {
            Key::Up => self.select(self.selected().saturating_sub(1)),
            Key::Down => self.select(self.selected() + 1),
            Key::Tab if is_app => self.step_instance(1),
            Key::BackTab if is_app => self.step_instance(-1),
            Key::Tab => self.select(self.selected() + 1),
            Key::BackTab => self.select(self.selected().saturating_sub(1)),
            Key::Escape => return Some(Outcome::Close),
            Key::Enter => return self.plan().map(|p| Outcome::Run(p.target)),
        }
        None
    }

    /// Through the app's windows and back round to a new one.
    fn step_instance(&mut self, by: isize) {
        let n = self.instances().len();
        if n == 0 {
            return;
        }
        let slots = n as isize + 1;
        let at = self.instance.map_or(0, |i| i as isize + 1);
        let next = (at + by).rem_euclid(slots);
        self.instance = (next > 0).then(|| next as usize - 1);
    }

    fn refresh(&mut self) {
        self.rows = search(&self.facts, self.field.text());
    }
}

/// Grouped by kind, groups in the order of their best row, so the top hit
/// always comes first.
pub fn search(facts: &Facts, query: &str) -> Vec<Row> {
    let q = query.trim().to_lowercase();
    let all = everything(facts);
    if q.is_empty() {
        let mut apps: Vec<Row> = all.into_iter().filter(|r| r.kind == Kind::App).collect();
        best_first(&mut apps);
        apps.truncate(RECENT);
        for r in &mut apps {
            r.group = "recent";
        }
        return apps;
    }
    let mut found: Vec<Row> = all
        .into_iter()
        .filter_map(|mut r| {
            let m = sc_catalog::scored(&q, &r.name, r.score)?;
            r.score = m.score;
            r.hits = m.hits;
            Some(r)
        })
        .collect();
    best_first(&mut found);
    found.truncate(ROWS);
    let mut order: Vec<Kind> = Vec::new();
    for r in &found {
        if !order.contains(&r.kind) {
            order.push(r.kind);
        }
    }
    order
        .into_iter()
        .flat_map(|k| found.iter().filter(move |r| r.kind == k).cloned())
        .collect()
}

fn best_first(rows: &mut [Row]) {
    rows.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.name.cmp(&b.name))
    });
}

fn everything(f: &Facts) -> Vec<Row> {
    let mut rows = Vec::new();
    for a in &f.apps {
        let open = f.windows.iter().filter(|w| w.app_id == a.id).count();
        let meta = if open == 0 {
            String::new()
        } else {
            plural(open, "window")
        };
        rows.push(row(
            Kind::App,
            &a.name,
            &meta,
            "open",
            Target::App(a.id.clone()),
            a.frecency,
        ));
    }
    for w in &f.windows {
        let meta = format!("on {}", w.workspace + 1);
        rows.push(row(
            Kind::Window,
            &w.title,
            &meta,
            "focus",
            Target::Window(w.id),
            0.0,
        ));
    }
    for ws in 0..f.workspaces {
        let n = f.windows.iter().filter(|w| w.workspace == ws).count();
        let name = format!("workspace {}", ws + 1);
        rows.push(row(
            Kind::Workspace,
            &name,
            &plural(n, "window"),
            "go to",
            Target::Workspace(ws),
            0.0,
        ));
    }
    rows.push(row(
        Kind::Action,
        "overview",
        "",
        "open",
        Target::Act(Act::Overview),
        0.0,
    ));
    rows.push(row(
        Kind::Action,
        "cycle column width",
        "",
        "run",
        Target::Act(Act::CycleWidth),
        0.0,
    ));
    rows
}

pub fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

fn row(kind: Kind, name: &str, meta: &str, verb: &'static str, target: Target, score: f64) -> Row {
    Row {
        kind,
        group: kind.group(),
        name: name.to_string(),
        meta: meta.to_string(),
        hits: Vec::new(),
        verb,
        target,
        score,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        let app = |id: &str, name: &str, frecency| App {
            id: id.into(),
            name: name.into(),
            frecency,
        };
        let win = |id, title: &str, app_id: &str, workspace, column| Window {
            id,
            title: title.into(),
            app_id: app_id.into(),
            workspace,
            column,
            width: 0.5,
        };
        Facts {
            apps: vec![
                app("com.mitchellh.ghostty", "Ghostty", 25.0),
                app("librewolf", "LibreWolf", 21.0),
                app("org.telegram.desktop", "Telegram", 8.0),
                app("firefox", "Firefox", 4.0),
                app("yazi", "Yazi", 0.0),
            ],
            windows: vec![
                win(1, "browser", "librewolf", 0, 0),
                win(2, "notes", "helix", 0, 1),
                win(3, "chat", "org.telegram.desktop", 2, 0),
            ],
            workspaces: 3,
            workspace: 0,
            focused: Some(1),
            row_focus: vec![0, 0, 0],
            new_width: 0.5,
            next_width: Some(2.0 / 3.0),
        }
    }

    fn looks(cells: &[Cell]) -> Vec<(&str, Look)> {
        cells.iter().map(|c| (c.title.as_str(), c.look)).collect()
    }

    #[test]
    fn opening_an_app_draws_its_new_column_right_of_yours() {
        let Diagram::Strip { workspace, cells } =
            diagram::diagram(&facts(), &Target::App("yazi".into()))
        else {
            panic!("not a strip");
        };
        assert_eq!(workspace, 0);
        assert_eq!(
            looks(&cells),
            [
                ("LibreWolf", Look::Plain),
                ("Yazi", Look::New),
                ("notes", Look::Plain)
            ]
        );
    }

    #[test]
    fn an_empty_workspace_gets_the_new_column_alone() {
        let mut f = facts();
        f.workspace = 1;
        f.focused = None;
        let Diagram::Strip { cells, .. } = diagram::diagram(&f, &Target::App("yazi".into())) else {
            panic!("not a strip");
        };
        assert_eq!(looks(&cells), [("Yazi", Look::New)]);
    }

    #[test]
    fn focusing_lights_the_window_in_the_stack() {
        let Diagram::Stack(rows) = diagram::diagram(&facts(), &Target::Window(3)) else {
            panic!("not a stack");
        };
        let ws: Vec<usize> = rows.iter().map(|r| r.workspace).collect();
        assert_eq!(ws, [0, 2]);
        assert!(rows[0].current);
        assert_eq!(
            looks(&rows[0].cells),
            [("LibreWolf", Look::Here), ("notes", Look::Plain)]
        );
        assert_eq!(looks(&rows[1].cells), [("Telegram", Look::Lit)]);
    }

    #[test]
    fn going_to_an_empty_workspace_still_draws_its_row() {
        let Diagram::Stack(rows) = diagram::diagram(&facts(), &Target::Workspace(1)) else {
            panic!("not a stack");
        };
        let sel: Vec<(usize, bool)> = rows.iter().map(|r| (r.workspace, r.selected)).collect();
        assert_eq!(sel, [(0, false), (1, true), (2, false)]);
    }

    #[test]
    fn cycling_width_shows_the_column_before_and_after() {
        let Diagram::Strip { cells, .. } =
            diagram::diagram(&facts(), &Target::Act(Act::CycleWidth))
        else {
            panic!("not a strip");
        };
        assert_eq!(cells[0].look, Look::Lit);
        assert_eq!(cells[0].from, Some(0.5));
        assert_eq!(fraction(cells[0].width), "2/3");
        assert_eq!(fraction(cells[0].from.unwrap()), "1/2");
        assert_eq!(fraction(0.4), "40%");
    }

    fn names(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn an_empty_field_lists_the_most_used_apps() {
        let rows = search(&facts(), "");
        assert_eq!(
            names(&rows),
            ["Ghostty", "LibreWolf", "Telegram", "Firefox", "Yazi"]
        );
        assert!(rows.iter().all(|r| r.group == "recent"));
    }

    #[test]
    fn a_query_groups_by_kind_with_the_top_hit_first() {
        let rows = search(&facts(), "e");
        assert_eq!(rows[0].kind, Kind::App);
        let mut runs: Vec<&str> = rows.iter().map(|r| r.group).collect();
        runs.dedup();
        let mut groups = runs.clone();
        groups.sort();
        groups.dedup();
        assert_eq!(runs.len(), groups.len(), "{runs:?}");
        assert!(runs.len() > 1);
        assert!(rows.len() <= ROWS);
    }

    #[test]
    fn enter_on_an_app_opens_a_new_window_even_with_one_open() {
        let rows = search(&facts(), "telegram");
        assert_eq!(rows[0].verb, "open");
        assert_eq!(rows[0].meta, "1 window");
        let mut o = Omnibar::default();
        o.open(facts());
        o.field.insert("telegram");
        o.edited();
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Run(Target::App("org.telegram.desktop".into())))
        );
    }

    #[test]
    fn tab_walks_an_apps_windows_nearest_first_then_back_to_new() {
        let mut f = facts();
        f.workspace = 2;
        f.windows.push(Window {
            id: 4,
            title: "mail".into(),
            app_id: "librewolf".into(),
            workspace: 2,
            column: 1,
            width: 0.5,
        });
        let mut o = Omnibar::default();
        o.open(f);
        o.field.insert("librewolf");
        o.edited();
        let hints = |o: &Omnibar| o.plan().unwrap().hints[1].1.clone();
        let enter = |o: &Omnibar| o.plan().unwrap().hints[0].1.clone();
        assert_eq!(hints(&o), "2 windows");
        o.key(Key::Tab);
        assert_eq!(o.plan().unwrap().target, Target::Window(4));
        assert_eq!(enter(&o), "focus");
        assert_eq!(hints(&o), "next window");
        o.key(Key::Tab);
        assert_eq!(o.plan().unwrap().target, Target::Window(1));
        assert_eq!(hints(&o), "a new one");
        o.key(Key::Tab);
        assert_eq!(enter(&o), "open");
        o.key(Key::BackTab);
        assert_eq!(o.key(Key::Enter), Some(Outcome::Run(Target::Window(1))));
    }

    #[test]
    fn tab_off_an_app_moves_down_and_resets_the_pick() {
        let mut o = Omnibar::default();
        o.open(facts());
        o.field.insert("o");
        o.edited();
        let first_non_app = o.rows().iter().position(|r| r.kind != Kind::App).unwrap();
        o.select(first_non_app);
        o.key(Key::Tab);
        assert_eq!(o.selected(), first_non_app + 1);
        let mut o = Omnibar::default();
        o.open(facts());
        o.key(Key::Down);
        assert_eq!(o.current().unwrap().name, "LibreWolf");
        o.key(Key::Tab);
        assert!(matches!(o.plan().unwrap().target, Target::Window(_)));
        o.key(Key::Down);
        o.key(Key::Up);
        assert!(matches!(o.plan().unwrap().target, Target::App(_)));
    }

    #[test]
    fn nothing_matches_letters_out_of_order() {
        assert!(search(&facts(), "zq").is_empty());
    }

    #[test]
    fn keys_move_the_cursor_within_the_rows_and_enter_runs_it() {
        let mut o = Omnibar::default();
        o.open(facts());
        assert_eq!(o.key(Key::Up), None);
        assert_eq!(o.selected(), 0);
        for _ in 0..20 {
            o.key(Key::Down);
        }
        assert_eq!(o.selected(), 4);
        assert_eq!(
            o.key(Key::Enter),
            Some(Outcome::Run(Target::App("yazi".into())))
        );
        assert_eq!(o.key(Key::Escape), Some(Outcome::Close));
    }

    #[test]
    fn typing_starts_from_the_top_again() {
        let mut o = Omnibar::default();
        o.open(facts());
        o.key(Key::Down);
        o.field.insert("w");
        o.edited();
        assert_eq!(o.selected(), 0);
        assert_eq!(o.session(), (1, 3));
    }

    #[test]
    fn a_window_row_focuses_that_window() {
        let rows = search(&facts(), "notes");
        assert_eq!(rows[0].target, Target::Window(2));
    }
}
