//! Which session's block each window is, and where a block's window goes in
//! its workspace. Pure: rows are workspaces, each one session.

use std::collections::{HashMap, HashSet};

use crate::sessions::Window;
use crate::view::Kind;

/// The block a window shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub session: String,
    pub block: String,
    pub kind: Kind,
}

/// A workspace: the session it is, if any yet, and its windows.
pub struct Row<'a> {
    pub session: Option<&'a str>,
    pub windows: &'a [Window],
}

/// What a workspace lacks for all its windows to be one session's blocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Want {
    /// A session for workspace `row`, on the server of session `with`, whose
    /// blocks went there; on this machine's with none.
    Session { row: usize, with: Option<String> },
    /// A block for the window, in the session.
    Block(Window, String),
    /// The window's block, moved into the session.
    Move(Window, String),
    /// The window rid of its block, which is another workspace's or was lost.
    Drop(Window),
}

/// What `rows` want, whose windows show `shown`. `held` says whether the
/// block is still where that says it is.
pub fn wants(
    rows: &[Row],
    shown: &HashMap<Window, Shown>,
    held: impl Fn(&Shown) -> bool,
) -> Vec<Want> {
    let mut wants = Vec::new();
    let mut placed = HashSet::new();
    for (at, row) in rows.iter().enumerate() {
        let (mut with, mut lacks) = (None, false);
        for &window in row.windows {
            placed.insert(window);
            let session = row.session.map(str::to_owned);
            let Some(shows) = shown.get(&window) else {
                lacks = true;
                wants.extend(session.map(|session| Want::Block(window, session)));
                continue;
            };
            let home = row.session == Some(shows.session.as_str());
            match (shows.kind.portable(), held(shows)) {
                (false, held) if !home || !held => {
                    lacks = true;
                    wants.push(Want::Drop(window));
                    wants.extend(session.map(|session| Want::Block(window, session)));
                }
                (true, true) if !home => {
                    lacks = true;
                    with.get_or_insert_with(|| shows.session.clone());
                    wants.extend(session.map(|session| Want::Move(window, session)));
                }
                _ => {}
            }
        }
        if lacks && row.session.is_none() {
            wants.push(Want::Session { row: at, with });
        }
    }
    let loose =
        |(window, shows): &(&Window, &Shown)| !shows.kind.portable() && !placed.contains(*window);
    let mut loose: Vec<Window> = shown.iter().filter(loose).map(|(w, _)| *w).collect();
    loose.sort_unstable();
    wants.extend(loose.into_iter().map(Want::Drop));
    wants
}

/// Whether a window may go to a workspace. Each is given by its server: the
/// one that keeps the window's block, for a block that stays with it, and
/// the one of the workspace's session.
pub fn may_go(window: Option<&str>, workspace: Option<&str>) -> bool {
    window.is_none() || workspace.is_none() || window == workspace
}

/// Where `mine` goes among its session's blocks already in the row
/// (`(column, block)`, left to right) so the row reads in `order`. `None`
/// with no sibling to go by.
pub fn block_slot(order: &[String], mine: &str, siblings: &[(usize, &str)]) -> Option<usize> {
    let at = |block: &str| order.iter().position(|b| b == block);
    let me = at(mine)?;
    let after = siblings.iter().find(|(_, b)| at(b).is_some_and(|i| i > me));
    match after {
        Some(&(column, _)) => Some(column),
        None => siblings.last().map(|&(column, _)| column + 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shows(session: &str, kind: Kind) -> Shown {
        Shown {
            session: session.into(),
            block: "block:1".into(),
            kind,
        }
    }

    fn row<'a>(session: Option<&'a str>, windows: &'a [Window]) -> Row<'a> {
        Row { session, windows }
    }

    #[test]
    fn a_window_with_no_block_gets_one_in_its_workspace_s_session() {
        let rows = [row(Some("a"), &[1, 2]), row(None, &[3])];
        let shown = HashMap::from([(1, shows("a", Kind::Terminal))]);
        let session = Want::Session { row: 1, with: None };
        assert_eq!(
            wants(&rows, &shown, |_| true),
            [Want::Block(2, "a".into()), session]
        );
    }

    #[test]
    fn a_workspace_whose_windows_are_all_its_session_s_blocks_wants_nothing() {
        let shown = HashMap::from([
            (1, shows("a", Kind::Terminal)),
            (2, shows("a", Kind::Web)),
            (3, shows("a", Kind::Wayland)),
        ]);
        let rows = [row(Some("a"), &[1, 2, 3]), row(None, &[])];
        assert!(wants(&rows, &shown, |_| true).is_empty());
    }

    #[test]
    fn a_block_follows_its_window_to_another_workspace_and_a_wayland_one_is_made_anew() {
        let shown = HashMap::from([
            (1, shows("a", Kind::Terminal)),
            (3, shows("a", Kind::Wayland)),
        ]);
        assert_eq!(
            wants(&[row(Some("b"), &[1, 3])], &shown, |_| true),
            [
                Want::Move(1, "b".into()),
                Want::Drop(3),
                Want::Block(3, "b".into())
            ]
        );
    }

    #[test]
    fn a_new_workspace_s_session_is_on_the_server_of_the_blocks_that_went_there() {
        let shown = HashMap::from([(2, shows("a", Kind::Web)), (3, shows("b", Kind::Wayland))]);
        let with = Some("a".to_owned());
        assert_eq!(
            wants(&[row(None, &[3, 2])], &shown, |_| true),
            [Want::Drop(3), Want::Session { row: 0, with }]
        );
    }

    #[test]
    fn a_block_its_session_lost_is_made_anew_only_where_the_window_lives_without_it() {
        let shown = HashMap::from([
            (1, shows("a", Kind::Terminal)),
            (2, shows("a", Kind::Web)),
            (3, shows("a", Kind::Wayland)),
        ]);
        let rows = [row(Some("a"), &[1, 2, 3])];
        let anew = [Want::Drop(3), Want::Block(3, "a".into())];
        assert_eq!(wants(&rows, &shown, |_| false), anew);
    }

    #[test]
    fn no_session_is_made_for_a_terminal_whose_block_is_gone() {
        let shown = HashMap::from([(1, shows("a", Kind::Terminal))]);
        assert!(wants(&[row(None, &[1])], &shown, |_| false).is_empty());
    }

    #[test]
    fn a_window_on_no_workspace_has_no_block_unless_it_is_the_block_s_own() {
        let shown = HashMap::from([
            (1, shows("a", Kind::Terminal)),
            (4, shows("a", Kind::Wayland)),
            (3, shows("a", Kind::Wayland)),
        ]);
        assert_eq!(wants(&[], &shown, |_| true), [Want::Drop(3), Want::Drop(4)]);
    }

    #[test]
    fn a_terminal_goes_only_where_its_server_can_keep_it_and_an_app_s_window_anywhere() {
        assert!(may_go(Some("fox"), Some("fox")));
        assert!(may_go(Some("fox"), None));
        assert!(!may_go(Some("fox"), Some("here")));
        assert!(may_go(None, Some("fox")));
        assert!(may_go(None, None));
    }

    #[test]
    fn a_block_lands_where_the_session_has_it() {
        let order: Vec<String> = ["a", "b", "c", "d"].map(String::from).into();
        // Alone, it stays where it opened.
        assert_eq!(block_slot(&order, "b", &[]), None);
        // `c` is in column 2: `b` goes before it, `d` after it.
        assert_eq!(block_slot(&order, "b", &[(2, "c")]), Some(2));
        assert_eq!(block_slot(&order, "d", &[(2, "c")]), Some(3));
        // Between two, behind a window that is no block of the session.
        assert_eq!(block_slot(&order, "b", &[(0, "a"), (2, "d")]), Some(2));
        assert_eq!(block_slot(&order, "zzz", &[(0, "a")]), None);
    }
}
