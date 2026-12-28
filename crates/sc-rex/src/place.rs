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
    /// terminals or pages went there; on this machine's with none.
    Session { row: usize, with: Option<String> },
    /// A block for the window, in the session.
    Block(Window, String),
    /// The window's block, moved into the session.
    Move(Window, String),
    /// The window rid of its block, which was lost, or is of a window on no
    /// workspace.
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
            if held(shows) {
                if !home {
                    lacks = true;
                    if shows.kind.portable() {
                        with.get_or_insert_with(|| shows.session.clone());
                    }
                    wants.extend(session.map(|session| Want::Move(window, session)));
                }
            } else if !shows.kind.portable() {
                lacks = true;
                wants.push(Want::Drop(window));
                wants.extend(session.map(|session| Want::Block(window, session)));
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

/// The machine a window or a workspace is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Machine<'a> {
    Here,
    /// By its Rex server's endpoint.
    Another(&'a str),
}

impl<'a> Machine<'a> {
    pub fn of(endpoint: &'a str) -> Machine<'a> {
        match crate::remote(endpoint) {
            Some(_) => Machine::Another(endpoint),
            None => Machine::Here,
        }
    }
}

/// Whether a window may go to a workspace, which is of no machine until
/// something is there.
pub fn may_go(window: Machine, workspace: Option<Machine>) -> bool {
    workspace.is_none_or(|on| on == window)
}

/// The workspace a window opens on that was asked for on the one at `from`.
pub fn opens_on(window: Machine, rows: &[Option<Machine>], from: usize) -> Option<usize> {
    (from..rows.len()).find(|row| may_go(window, rows[*row]))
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
    fn a_block_follows_its_window_to_another_workspace() {
        let shown = HashMap::from([
            (1, shows("a", Kind::Terminal)),
            (3, shows("a", Kind::Wayland)),
        ]);
        assert_eq!(
            wants(&[row(Some("b"), &[1, 3])], &shown, |_| true),
            [Want::Move(1, "b".into()), Want::Move(3, "b".into())]
        );
    }

    #[test]
    fn a_new_workspace_s_session_is_on_the_server_of_the_terminal_or_page_that_went_there() {
        let shown = HashMap::from([(2, shows("a", Kind::Web)), (3, shows("a", Kind::Wayland))]);
        let with = Some("a".to_owned());
        assert_eq!(
            wants(&[row(None, &[3, 2])], &shown, |_| true),
            [Want::Session { row: 0, with }]
        );
    }

    #[test]
    fn a_new_workspace_that_only_an_app_went_to_gets_its_session_as_with_a_new_app() {
        let shown = HashMap::from([(3, shows("a", Kind::Wayland))]);
        let of_new = wants(&[row(None, &[4])], &HashMap::new(), |_| true);
        assert_eq!(wants(&[row(None, &[3])], &shown, |_| true), of_new);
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

    const FOX: Machine = Machine::Another("https://fox.x.ts.net");
    const OWL: Machine = Machine::Another("https://owl.x.ts.net");

    #[test]
    fn a_window_goes_only_to_a_workspace_of_its_own_machine_or_of_none_yet() {
        for window in [Machine::Here, FOX] {
            assert!(may_go(window, Some(window)));
            assert!(may_go(window, None));
        }
        assert!(!may_go(FOX, Some(Machine::Here)), "nor a terminal here");
        assert!(!may_go(FOX, Some(OWL)));
        assert!(!may_go(Machine::Here, Some(FOX)), "nor an app there");
    }

    #[test]
    fn an_app_asked_for_on_another_machine_s_workspace_opens_on_the_next_of_this_one() {
        let rows = [
            Some(Machine::Here),
            Some(FOX),
            Some(OWL),
            Some(Machine::Here),
            None,
        ];
        let on = |from| opens_on(Machine::Here, &rows, from);
        assert_eq!(on(0), Some(0), "where it was asked for");
        assert_eq!((on(1), on(2)), (Some(3), Some(3)));
        assert_eq!(on(4), Some(4));
        let below = [Some(Machine::Here), Some(FOX), None];
        assert_eq!(opens_on(Machine::Here, &below, 1), Some(2), "a new one");
    }

    #[test]
    fn a_server_reached_by_its_socket_is_this_machine_s() {
        assert_eq!(Machine::of("/run/user/1000/rex/server.sock"), Machine::Here);
        assert_eq!(Machine::of("unix:///run/rex.sock"), Machine::Here);
        assert_eq!(Machine::of("https://fox.x.ts.net"), FOX);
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
