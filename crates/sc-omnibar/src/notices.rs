//! The notices mode: what sc-notices keeps, a group per source, the newest
//! group first. Each group opens with a header row.

use crate::{diagram, plural, row, Facts, Kind, Note, Plan, Row, Side, Target, Text};

/// What a notice is: something an app said, or something kept for later.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Source {
    #[default]
    Notification,
    Screenshot,
    Clip,
}

impl Source {
    /// One of them, and how many, as a group's header counts them.
    fn count(self, n: usize) -> String {
        match (self, n) {
            (Source::Clip, 1) => "1 copy".into(),
            (Source::Clip, n) => format!("{n} copies"),
            (Source::Screenshot, n) => plural(n, "screenshot"),
            (Source::Notification, n) => plural(n, "notice"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Notice {
    pub id: u32,
    pub kind: Source,
    /// Who it's from, as people read it: its group.
    pub source: String,
    pub title: String,
    pub body: String,
    /// Unix seconds.
    pub at: u64,
    pub read: bool,
    /// From an earlier session: it can only be read and dismissed.
    pub earlier: bool,
    /// The window it came from, or its app's.
    pub window: Option<u64>,
    /// The app to open when it has no window.
    pub app: Option<String>,
    /// The label of the first action besides the default, while its app
    /// can still hear it.
    pub alt: Option<String>,
    /// A screenshot's file, when it was saved.
    pub path: Option<String>,
    /// It has a thumbnail.
    pub thumb: bool,
}

impl Notice {
    /// Where Enter takes you, if anywhere.
    pub fn goes(&self) -> Option<Target> {
        if self.earlier || self.kind != Source::Notification {
            return None;
        }
        self.window
            .map(Target::Window)
            .or_else(|| self.app.clone().map(Target::App))
    }
}

/// How long ago, as the list's meta column says it.
pub fn ago(now: u64, at: u64) -> String {
    let m = now.saturating_sub(at) / 60;
    match m {
        0 => "now".into(),
        1..60 => format!("{m}m"),
        60..2880 => format!("{}h", m / 60),
        _ => format!("{}d", m / 1440),
    }
}

/// Every notice the query finds, by title, source or body.
pub fn rows(f: &Facts, query: &str) -> Vec<Row> {
    let q = query.trim().to_lowercase();
    let mut found: Vec<(&Notice, Vec<usize>)> = f
        .notices
        .iter()
        .filter_map(|n| {
            if q.is_empty() {
                return Some((n, Vec::new()));
            }
            if let Some(m) = sc_catalog::scored(&q, &n.title, 0.0) {
                return Some((n, m.hits));
            }
            [&n.source, &n.body]
                .iter()
                .any(|t| t.to_lowercase().contains(&q) || sc_catalog::scored(&q, t, 0.0).is_some())
                .then_some((n, Vec::new()))
        })
        .collect();
    found.sort_by(|a, b| b.0.at.cmp(&a.0.at).then(b.0.id.cmp(&a.0.id)));
    let mut order: Vec<&str> = Vec::new();
    for (n, _) in &found {
        if !order.contains(&n.source.as_str()) {
            order.push(&n.source);
        }
    }
    let mut out = Vec::new();
    for source in order {
        let group: Vec<_> = found.iter().filter(|(n, _)| n.source == source).collect();
        let unread = group.iter().filter(|(n, _)| !n.read).count();
        let mut name = group[0].0.kind.count(group.len());
        if unread > 0 {
            name.push_str(&format!(", {unread} unread"));
        }
        let ids = group.iter().map(|(n, _)| n.id).collect();
        let mut header = row(Kind::Header, &name, "", "", Target::Notices(ids), 0.0);
        header.group = source.to_string();
        out.push(header);
        for (n, hits) in group {
            let meta = if n.earlier {
                "earlier".to_string()
            } else {
                ago(f.now, n.at)
            };
            let title = if n.title.is_empty() {
                n.body.lines().next().unwrap_or_default()
            } else {
                &n.title
            };
            let mut r = row(
                Kind::Notice,
                title,
                &meta,
                "",
                Target::Notice {
                    id: n.id,
                    alt: false,
                },
                0.0,
            );
            r.group = source.to_string();
            r.hits = hits.clone();
            r.unread = !n.read;
            out.push(r);
        }
    }
    out
}

/// What Enter does on it, if anything: copy a kept thing, or go where a
/// notification came from.
pub fn enters(n: &Notice) -> bool {
    n.kind != Source::Notification || n.goes().is_some()
}

/// What Shift+Enter does on it: a notification's other action, or opening
/// a saved screenshot.
pub fn alt_label(n: &Notice) -> Option<String> {
    match n.kind {
        Source::Notification if !n.earlier => n.alt.as_ref().map(|a| a.to_lowercase()),
        Source::Screenshot => n.path.as_ref().map(|_| "open".to_string()),
        _ => None,
    }
}

/// What the ledger says about a notice or a group.
pub fn plan(f: &Facts, target: &Target) -> Option<Plan> {
    match target {
        Target::Notice { id, .. } => {
            let n = f.notices.iter().find(|n| n.id == *id)?;
            let when = if n.earlier {
                "earlier".to_string()
            } else {
                ago(f.now, n.at)
            };
            let goes = n.goes();
            let mut hints = Vec::new();
            let note = match &goes {
                _ if n.kind != Source::Notification => {
                    hints.push(("enter", "copy".to_string()));
                    None
                }
                _ if n.earlier => Some("From an earlier session: there's nothing to open."),
                None => Some("Nothing to open."),
                Some(Target::Window(_)) => {
                    hints.push(("enter", "focus".to_string()));
                    None
                }
                Some(_) => {
                    hints.push(("enter", "open".to_string()));
                    None
                }
            };
            if let Some(alt) = alt_label(n) {
                hints.push(("shift+enter", alt));
            }
            hints.push(("ctrl+d", "dismiss".into()));
            hints.push(("esc", "close".into()));
            Some(Plan {
                target: target.clone(),
                diagram: goes.map(|t| diagram::diagram(f, &t, Side::Right)),
                note: note.map(|text| Note {
                    text: text.into(),
                    warn: false,
                }),
                hints,
                text: Some(Text {
                    kind: format!("{} · {when}", n.source),
                    title: n.title.clone(),
                    body: n.body.clone(),
                }),
                thumb: n.thumb.then_some(n.id),
            })
        }
        Target::Notices(ids) => {
            let source = f
                .notices
                .iter()
                .find(|n| ids.contains(&n.id))
                .map_or(String::new(), |n| n.source.clone());
            Some(Plan {
                target: target.clone(),
                diagram: None,
                note: None,
                hints: vec![
                    ("ctrl+d", format!("dismiss {}", plural(ids.len(), "notice"))),
                    ("esc", "close".into()),
                ],
                text: Some(Text {
                    kind: "group".into(),
                    title: source,
                    body: String::new(),
                }),
                thumb: None,
            })
        }
        _ => None,
    }
}
