//! The omnibar's model: a field, what it finds, and for the selected row what
//! Enter will do. No drawing and no Wayland; the compositor feeds it a
//! [`Facts`] snapshot and runs the [`Target`] it hands back.

#![forbid(unsafe_code)]

mod field;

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
}

/// What the omnibar can know about the session, taken when it opens.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    pub apps: Vec<App>,
    /// Front-most first: an app's row names the first of its windows.
    pub windows: Vec<Window>,
    pub workspaces: usize,
    pub workspace: usize,
    pub focused: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Overview,
    CycleWidth,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// Focuses the app's window if it has one, else launches it.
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
    pub fn word(self) -> &'static str {
        match self {
            Kind::App => "app",
            Kind::Window => "window",
            Kind::Workspace => "workspace",
            Kind::Action => "action",
        }
    }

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
    /// What that means here, in words.
    pub effect: String,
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
    Enter,
    Escape,
}

#[derive(Debug, Default)]
pub struct Omnibar {
    pub field: Field,
    facts: Facts,
    rows: Vec<Row>,
    cursor: usize,
}

impl Omnibar {
    pub fn open(&mut self, facts: Facts) {
        self.field = Field::default();
        self.facts = facts;
        self.cursor = 0;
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
        self.refresh();
    }

    pub fn select(&mut self, i: usize) {
        self.cursor = i.min(self.rows.len().saturating_sub(1));
    }

    pub fn key(&mut self, key: Key) -> Option<Outcome> {
        match key {
            Key::Up => self.select(self.selected().saturating_sub(1)),
            Key::Down => self.select(self.selected() + 1),
            Key::Escape => return Some(Outcome::Close),
            Key::Enter => return self.current().map(|r| Outcome::Run(r.target.clone())),
        }
        None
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
    let here = f
        .focused
        .and_then(|id| f.windows.iter().find(|w| w.id == id))
        .map(|w| {
            f.apps
                .iter()
                .find(|a| a.id == w.app_id)
                .map_or_else(|| w.title.clone(), |a| a.name.clone())
        })
        .unwrap_or_else(|| "the focused column".into());
    let mut rows = Vec::new();
    for a in &f.apps {
        let open = f.windows.iter().find(|w| w.app_id == a.id);
        let (verb, effect) = match open {
            Some(w) => (
                "focus",
                format!(
                    "its open window, {}, on workspace {}",
                    w.title,
                    w.workspace + 1
                ),
            ),
            None => ("open", format!("a new column right of {here}")),
        };
        rows.push(row(
            Kind::App,
            &a.name,
            "",
            verb,
            effect,
            Target::App(a.id.clone()),
            a.frecency,
        ));
    }
    for w in &f.windows {
        let columns = f
            .windows
            .iter()
            .filter(|o| o.workspace == w.workspace)
            .count();
        let effect = format!(
            "column {} of {columns} on workspace {}",
            w.column + 1,
            w.workspace + 1
        );
        let meta = format!("on {}", w.workspace + 1);
        rows.push(row(
            Kind::Window,
            &w.title,
            &meta,
            "focus",
            effect,
            Target::Window(w.id),
            0.0,
        ));
    }
    for ws in 0..f.workspaces {
        let n = f.windows.iter().filter(|w| w.workspace == ws).count();
        let name = format!("workspace {}", ws + 1);
        let meta = format!("{n} windows");
        let effect = if ws == f.workspace {
            "you are here".to_string()
        } else {
            "back to where you left it".to_string()
        };
        rows.push(row(
            Kind::Workspace,
            &name,
            &meta,
            "go to",
            effect,
            Target::Workspace(ws),
            0.0,
        ));
    }
    rows.push(row(
        Kind::Action,
        "overview",
        "",
        "open",
        "every workspace and window".into(),
        Target::Act(Act::Overview),
        0.0,
    ));
    rows.push(row(
        Kind::Action,
        "cycle column width",
        "",
        "run",
        format!("{here} goes to the next width"),
        Target::Act(Act::CycleWidth),
        0.0,
    ));
    rows
}

fn row(
    kind: Kind,
    name: &str,
    meta: &str,
    verb: &'static str,
    effect: String,
    target: Target,
    score: f64,
) -> Row {
    Row {
        kind,
        group: kind.group(),
        name: name.to_string(),
        meta: meta.to_string(),
        hits: Vec::new(),
        verb,
        effect,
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
        }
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
    fn an_app_with_a_window_says_it_focuses_it() {
        let rows = search(&facts(), "telegram");
        assert_eq!(rows[0].verb, "focus");
        assert_eq!(rows[0].effect, "its open window, chat, on workspace 3");
        let rows = search(&facts(), "yazi");
        assert_eq!(rows[0].verb, "open");
        assert_eq!(rows[0].effect, "a new column right of LibreWolf");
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
        assert_eq!(rows[0].effect, "column 2 of 2 on workspace 1");
    }
}
