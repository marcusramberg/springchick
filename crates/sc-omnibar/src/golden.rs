//! Golden files for fjordxy-web's port of the omnibar: rows and plans for
//! its sample facts, written to `$SC_WRITE_GOLDEN/omnibar.json`.

use serde_json::{json, Value};

use crate::*;

const NOW: u64 = 1_800_000_000;

fn sample() -> Facts {
    let app = |id: &str, name: &str, frecency| App {
        id: id.into(),
        name: name.into(),
        frecency,
    };
    let win = |id, title: &str, app_id: &str, workspace, column, width| Window {
        id,
        title: title.into(),
        app_id: app_id.into(),
        workspace,
        column,
        width,
    };
    let session = |id: &str, name: &str, host: &str, attached, blocks, workspace| Session {
        id: id.into(),
        name: name.into(),
        host: host.into(),
        blocks,
        attached,
        workspace,
    };
    let notice = |id, kind, source: &str, title: &str, body: &str, mins: u64, read| Notice {
        id,
        kind,
        source: source.into(),
        title: title.into(),
        body: body.into(),
        at: NOW - mins * 60,
        read,
        ..Notice::default()
    };
    let strings = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
    Facts {
        apps: vec![
            app("firefox", "Firefox", 40.0),
            app("ghostty", "Ghostty", 34.0),
            app("zed", "Zed", 22.0),
            app("files", "Files", 6.0),
            app("signal", "Signal", 9.0),
            app("spotify", "Spotify", 12.0),
            app("prism", "Prism Launcher", 1.0),
            app("gimp", "GIMP", 0.5),
        ],
        windows: vec![
            win(1, "omnibar.rs — springchick", "zed", 0, 0, 2.0 / 3.0),
            win(2, "~/src/springchick", "ghostty", 0, 1, 1.0 / 3.0),
            win(3, "fjordxy/web — Rail", "firefox", 1, 0, 1.0),
            win(4, "Spotify", "spotify", 2, 0, 0.5),
            win(5, "cargo test --workspace", "ghostty", 3, 0, 1.0),
        ],
        workspaces: 5,
        workspace: 0,
        focused: Some(1),
        row_focus: vec![0; 5],
        new_width: 0.5,
        next_width: None,
        names: strings(&["code", "web", "", "build", ""]),
        used: strings(&["mail", "music", "notes"]),
        notices: vec![
            Notice {
                app: Some("signal".into()),
                alt: Some("Reply".into()),
                ..notice(
                    1,
                    Source::Notification,
                    "Signal",
                    "Marcus",
                    "pushed the rail fix, can you look?",
                    4,
                    false,
                )
            },
            Notice {
                app: Some("signal".into()),
                alt: Some("Reply".into()),
                ..notice(
                    2,
                    Source::Notification,
                    "Signal",
                    "Ingrid",
                    "lunch at 12?",
                    60,
                    true,
                )
            },
            Notice {
                path: Some("~/Pictures/rail.png".into()),
                ..notice(
                    3,
                    Source::Screenshot,
                    "screenshots",
                    "region 640×400",
                    "~/Pictures/rail.png",
                    22,
                    false,
                )
            },
            notice(
                4,
                Source::Clip,
                "copies",
                "ssh://git@code.bas.es:443/fjordxy/web.git",
                "",
                120,
                true,
            ),
        ],
        now: NOW,
        sessions: vec![
            session("fox/build", "build", "fox", true, 1, Some(3)),
            session("here/notes", "notes", "here", false, 2, None),
            session("meow/logs", "logs", "meow", false, 1, None),
            session("fox/train", "train", "fox", false, 3, None),
        ],
        keys: vec![
            (Action::ToggleFullscreen, "Super+f".into()),
            (Action::MoveWindowUp, "Super+Shift+K".into()),
            (Action::MoveWindowDown, "Super+Shift+J".into()),
            (Action::MoveWindowLeft, "Super+Shift+H".into()),
            (Action::MoveWindowRight, "Super+Shift+L".into()),
            (Action::Screenshot, "Print".into()),
        ],
        held: None,
        drawers: Vec::new(),
    }
}

const CASES: &[(Mode, &str, bool)] = &[
    (Mode::Launch, "", false),
    (Mode::Launch, "f", false),
    (Mode::Launch, "fi", false),
    (Mode::Launch, "gh", false),
    (Mode::Launch, "sp", false),
    (Mode::Launch, "spot", false),
    (Mode::Launch, "work", false),
    (Mode::Launch, "web", false),
    (Mode::Launch, "code", false),
    (Mode::Launch, "build", false),
    (Mode::Launch, "move", false),
    (Mode::Launch, "screen", false),
    (Mode::Launch, "clear", false),
    (Mode::Launch, "notes", false),
    (Mode::Launch, "fox", false),
    (Mode::Launch, "attach", false),
    (Mode::Launch, "over", false),
    (Mode::Launch, "zzz", false),
    (Mode::Overview, "", false),
    (Mode::Overview, "code", false),
    (Mode::Overview, "zed", false),
    (Mode::Overview, "ghostty", false),
    (Mode::Overview, "sp", false),
    (Mode::Overview, "build", false),
    (Mode::Overview, "rail", false),
    (Mode::Overview, "zzz", false),
    (Mode::Rename, "code", true),
    (Mode::Rename, "", false),
    (Mode::Rename, "m", false),
    (Mode::Rename, "mu", false),
    (Mode::Rename, "web", false),
    (Mode::Rename, "zed", false),
    (Mode::Rename, "Notes", false),
    (Mode::Notices, "", false),
    (Mode::Notices, "signal", false),
    (Mode::Notices, "marcus", false),
    (Mode::Notices, "lunch", false),
    (Mode::Notices, "rail", false),
    (Mode::Notices, "git", false),
    (Mode::Notices, "zzz", false),
    (Mode::Attach, "", false),
    (Mode::Attach, "n", false),
    (Mode::Attach, "fox", false),
    (Mode::Attach, "log", false),
    (Mode::Attach, "zzz", false),
];

fn target(t: &Target) -> Value {
    match t {
        Target::App(id) => json!({ "to": "app", "id": id }),
        Target::Window(id) => json!({ "to": "window", "id": id }),
        Target::Workspace(ws) => json!({ "to": "workspace", "ws": ws }),
        Target::Action(a) => {
            let label = sc_config::ACTIONS.iter().find(|n| n.action == *a);
            json!({ "to": "action", "name": label.map_or(a.name(), |n| n.label) })
        }
        Target::Mode(m) => json!({ "to": "mode", "mode": m.word() }),
        Target::Rename(name) => json!({ "to": "rename", "name": name }),
        Target::Notice { id, alt } => json!({ "to": "notice", "id": id, "alt": alt }),
        Target::Notices(ids) => json!({ "to": "notices", "ids": ids }),
        Target::Attach(id) => json!({ "to": "attach", "id": id }),
        Target::Detach => json!({ "to": "detach" }),
        Target::End => json!({ "to": "end" }),
        Target::Undo => json!({ "to": "undo" }),
    }
}

fn plan(p: Option<Plan>) -> Value {
    let Some(p) = p else { return Value::Null };
    json!({
        "target": target(&p.target),
        "text": p.text.map(|t| json!({ "kind": t.kind, "title": t.title, "body": t.body })),
        "note": p.note.map(|n| json!({ "text": n.text, "warn": n.warn })),
        "hints": p.hints,
        "diagram": p.diagram.map(|d| format!("{d:?}")),
    })
}

fn case(mode: Mode, query: &str, untouched: bool) -> Value {
    let f = sample();
    let rows = match mode {
        Mode::Launch => search(&f, query),
        Mode::Overview => overview(&f, query),
        Mode::Rename => names(&f, query, untouched),
        Mode::Notices => notices::rows(&f, query),
        Mode::Attach => sessions(&f, query),
    };
    let mut bar = Omnibar::default();
    bar.open(f, mode, false);
    if !untouched {
        bar.field.clear();
        bar.field.insert(query);
    }
    bar.edited();
    assert_eq!(bar.field.text(), query);
    let rows: Vec<Value> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let plan = if r.kind == Kind::Header {
                Value::Null
            } else {
                bar.select(i);
                plan(bar.plan())
            };
            json!({
                "kind": format!("{:?}", r.kind).to_lowercase(),
                "group": r.group,
                "name": r.name,
                "meta": r.meta,
                "verb": r.verb,
                "hits": r.hits,
                "target": target(&r.target),
                "unread": r.unread,
                "plan": plan,
            })
        })
        .collect();
    json!({ "mode": mode.word(), "query": query, "untouched": untouched, "rows": rows })
}

#[test]
fn golden() {
    let cases: Vec<Value> = CASES.iter().map(|&(m, q, u)| case(m, q, u)).collect();
    let Ok(dir) = std::env::var("SC_WRITE_GOLDEN") else {
        return;
    };
    let path = std::path::Path::new(&dir).join("omnibar.json");
    let text = serde_json::to_string_pretty(&json!({ "now": NOW, "cases": cases })).unwrap();
    std::fs::write(&path, text + "\n").unwrap();
}
