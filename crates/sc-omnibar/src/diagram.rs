//! The ledger's map of what Enter does: the current workspace's strip, or the
//! whole stack. Built from [`Facts`] alone, so it never needs the compositor.

use crate::{Action, Facts, Side, Target};

#[derive(Clone, Debug, PartialEq)]
pub enum Diagram {
    /// One workspace's columns at their widths.
    Strip {
        workspace: usize,
        label: String,
        cells: Vec<Cell>,
    },
    /// Every workspace with windows, top to bottom.
    Stack(Vec<StackRow>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct StackRow {
    pub workspace: usize,
    /// Its name, or its number.
    pub label: String,
    /// The label is the one Enter gives it.
    pub renamed: bool,
    pub current: bool,
    pub selected: bool,
    pub cells: Vec<Cell>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub title: String,
    pub width: f32,
    /// The width before, when Enter changes it.
    pub from: Option<f32>,
    pub look: Look,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Plain,
    /// The window you're in.
    Here,
    /// The window Enter acts on.
    Lit,
    /// A column Enter will open.
    New,
}

/// `side` is where a new window opens; only [`Target::App`], [`Target::Url`]
/// and [`Target::File`] open one.
pub fn diagram(f: &Facts, target: &Target, side: Side) -> Diagram {
    match target {
        Target::App(id) => {
            let app = f.apps.iter().find(|a| &a.id == id);
            new_column(f, app.map_or(id.as_str(), |a| a.name.as_str()), side)
        }
        Target::Url(url) => new_column(f, url_host(url), side),
        Target::File(path) => {
            let name = path.trim_end_matches('/').rsplit('/').next();
            new_column(f, name.filter(|n| !n.is_empty()).unwrap_or(path), side)
        }
        Target::Window(id) => {
            let ws = f.windows.iter().find(|w| w.id == *id).map(|w| w.workspace);
            stack(f, Some(*id), ws)
        }
        Target::Workspace(ws) => {
            let col = f.row_focus.get(*ws).copied().unwrap_or(0);
            let lit = f
                .windows
                .iter()
                .find(|w| w.workspace == *ws && w.column == col)
                .map(|w| w.id);
            stack(f, lit, Some(*ws))
        }
        Target::Mode(_)
        | Target::Notice { .. }
        | Target::Notices(_)
        | Target::Attach(_)
        | Target::NewSession(_)
        | Target::AddHost(_)
        | Target::ForgetHost(_) => stack(f, None, None),
        Target::Detach | Target::End => stack(f, None, Some(f.workspace)),
        Target::Rename(to) => {
            let mut d = stack(f, None, Some(f.workspace));
            if let Diagram::Stack(rows) = &mut d {
                for r in rows.iter_mut().filter(|r| r.current) {
                    r.label = if to.is_empty() {
                        (r.workspace + 1).to_string()
                    } else {
                        to.clone()
                    };
                    r.renamed = true;
                }
            }
            d
        }
        Target::Action(Action::CycleColumnWidth) => {
            let mut cells = row(f, f.workspace, None);
            if let (Some(c), Some(to)) = (
                cells.iter_mut().find(|c| c.look == Look::Here),
                f.next_width,
            ) {
                c.from = Some(c.width);
                c.width = to;
                c.look = Look::Lit;
            }
            Diagram::Strip {
                workspace: f.workspace,
                label: f.label(f.workspace),
                cells,
            }
        }
        Target::Action(_) => stack(f, None, None),
    }
}

fn row(f: &Facts, ws: usize, lit: Option<u64>) -> Vec<Cell> {
    let mut windows: Vec<_> = f.windows.iter().filter(|w| w.workspace == ws).collect();
    windows.sort_by_key(|w| w.column);
    windows
        .into_iter()
        .map(|w| Cell {
            title: f
                .apps
                .iter()
                .find(|a| a.id == w.app_id)
                .map_or_else(|| w.title.clone(), |a| a.name.clone()),
            width: w.width,
            from: None,
            look: if Some(w.id) == lit {
                Look::Lit
            } else if Some(w.id) == f.focused {
                Look::Here
            } else {
                Look::Plain
            },
        })
        .collect()
}

fn stack(f: &Facts, lit: Option<u64>, selected: Option<usize>) -> Diagram {
    Diagram::Stack(
        (0..f.workspaces)
            .map(|ws| StackRow {
                workspace: ws,
                label: f.label(ws),
                renamed: false,
                current: ws == f.workspace,
                selected: selected == Some(ws),
                cells: row(f, ws, lit),
            })
            .filter(|r| r.current || r.selected || !r.cells.is_empty())
            .collect(),
    )
}

/// A column width as the ledger writes it: `1/2`, `2/3`, `full`.
pub fn fraction(w: f32) -> String {
    const NAMED: [(f32, &str); 6] = [
        (0.25, "1/4"),
        (1.0 / 3.0, "1/3"),
        (0.5, "1/2"),
        (2.0 / 3.0, "2/3"),
        (0.75, "3/4"),
        (1.0, "full"),
    ];
    NAMED
        .iter()
        .find(|(v, _)| (v - w).abs() < 1e-3)
        .map_or_else(|| format!("{:.0}%", w * 100.0), |(_, n)| n.to_string())
}

/// Your workspace's strip with a column for `name` opened on `side`.
fn new_column(f: &Facts, name: &str, side: Side) -> Diagram {
    let mut cells = row(f, f.workspace, None);
    let at = if cells.is_empty() {
        0
    } else {
        f.row_focus
            .get(f.workspace)
            .map_or(0, |&c| c + (side == Side::Right) as usize)
    };
    for c in &mut cells {
        if c.look == Look::Here {
            c.look = Look::Plain;
        }
    }
    cells.insert(
        at.min(cells.len()),
        Cell {
            title: name.to_string(),
            width: f.new_width,
            from: None,
            look: Look::New,
        },
    );
    Diagram::Strip {
        workspace: f.workspace,
        label: f.label(f.workspace),
        cells,
    }
}

fn url_host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split(['/', '?', '#']).next().unwrap_or(rest)
}
