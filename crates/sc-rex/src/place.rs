//! Where a block's window goes among the workspaces, and which windows may
//! join it there. Pure: rows are workspaces, each its windows left to right.

use std::collections::{HashMap, HashSet};

use crate::sessions::{Window, HERE};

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

/// Whether one of `windows` is in `remote`, other machines' blocks.
pub fn is_remote_workspace(windows: &[Window], remote: &HashSet<Window>) -> bool {
    windows.iter().any(|w| remote.contains(w))
}

/// Where a window that is no block opens: in view, unless that is remote.
pub fn local_opening(rows: &[&[Window]], current: usize, remote: &HashSet<Window>) -> usize {
    if is_remote_workspace(rows[current], remote) {
        rows.len() - 1
    } else {
        current
    }
}

/// The `blocks` on another machine; an unknown session counts as this one's.
pub fn remote_blocks<'a>(
    blocks: &HashMap<Window, (String, String)>,
    host_of: impl Fn(&str) -> Option<&'a str>,
) -> HashSet<Window> {
    blocks
        .iter()
        .filter(|(_, (s, _))| host_of(s).is_some_and(|h| h != HERE))
        .map(|(w, _)| *w)
        .collect()
}

/// Whether window `id` may be moved to a workspace of `windows`: a block
/// stays on its session's, and no other window joins a remote one.
pub fn may_move_to(
    id: Window,
    windows: &[Window],
    blocks: &HashMap<Window, (String, String)>,
    remote: &HashSet<Window>,
) -> bool {
    !blocks.contains_key(&id) && !is_remote_workspace(windows, remote)
}

/// Whether window `id` keeps a session on `host` off its workspace: a block
/// does, as no workspace holds two sessions, and any window keeps out a
/// remote one, whose workspace holds only its blocks.
pub fn shuts_out(id: Window, host: &str, blocks: &HashMap<Window, (String, String)>) -> bool {
    host != HERE || blocks.contains_key(&id)
}

/// The nearest workspace `dy` away from `current` that holds another session
/// on `mine`'s server and none of `mine`'s blocks, and that session.
pub fn block_target<'a>(
    rows: &[&[Window]],
    current: usize,
    dy: i32,
    mine: &str,
    session_of: impl Fn(Window) -> Option<(&'a str, &'a str)>,
) -> Option<(usize, &'a str)> {
    let (_, endpoint) = rows[current].iter().find_map(|w| {
        let (s, e) = session_of(*w)?;
        (s == mine).then_some((s, e))
    })?;
    let target = |row: usize| {
        let sessions: Vec<(&str, &str)> = rows[row].iter().filter_map(|w| session_of(*w)).collect();
        if sessions.iter().any(|(s, _)| *s == mine) {
            return None;
        }
        let (to, _) = sessions.into_iter().find(|(_, e)| *e == endpoint)?;
        Some((row, to))
    };
    match dy.signum() {
        1 => (current + 1..rows.len()).find_map(target),
        -1 => (0..current).rev().find_map(target),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn a_workspace_with_a_remote_block_on_it_is_a_remote_session_s() {
        let remote = HashSet::from([4]);
        assert!(is_remote_workspace(&[4], &remote));
        assert!(is_remote_workspace(&[1, 4], &remote));
        assert!(!is_remote_workspace(&[1, 2], &remote));
        assert!(!is_remote_workspace(&[], &remote));
        assert!(!is_remote_workspace(&[4], &HashSet::new()));
    }

    #[test]
    fn a_window_launched_on_a_remote_session_s_workspace_opens_on_a_new_one() {
        let remote = HashSet::from([4]);
        let rows: [&[Window]; 4] = [&[1], &[4, 5], &[2], &[]];
        assert_eq!(local_opening(&rows, 0, &remote), 0);
        assert_eq!(local_opening(&rows, 1, &remote), 3);
        assert_eq!(local_opening(&rows, 3, &remote), 3);
        assert_eq!(local_opening(&rows, 1, &HashSet::new()), 1);
    }

    #[test]
    fn only_a_window_that_is_no_block_moves_and_never_onto_a_remote_session_s_workspace() {
        let blocks = HashMap::from([
            (4, ("session:fox".to_owned(), "b".to_owned())),
            (6, ("session:local".to_owned(), "c".to_owned())),
        ]);
        let remote = HashSet::from([4]);
        assert!(may_move_to(1, &[2], &blocks, &remote));
        assert!(may_move_to(1, &[], &blocks, &remote));
        assert!(may_move_to(1, &[6], &blocks, &remote));
        assert!(!may_move_to(1, &[4], &blocks, &remote));
        assert!(!may_move_to(1, &[5, 4], &blocks, &remote));
        assert!(!may_move_to(4, &[2], &blocks, &remote));
        assert!(!may_move_to(6, &[], &blocks, &remote));
    }

    #[test]
    fn a_session_here_joins_windows_that_are_no_blocks_and_a_remote_one_joins_none() {
        let blocks = HashMap::from([(4, ("session:local".to_owned(), "b".to_owned()))]);
        assert!(!shuts_out(1, HERE, &blocks));
        assert!(shuts_out(4, HERE, &blocks));
        assert!(shuts_out(1, "fox", &blocks));
        assert!(shuts_out(4, "fox", &blocks));
    }

    #[test]
    fn only_blocks_of_a_session_on_another_machine_are_remote() {
        let blocks = HashMap::from([
            (4, ("session:fox".to_owned(), "b".to_owned())),
            (6, ("session:local".to_owned(), "c".to_owned())),
            (7, ("session:unknown".to_owned(), "d".to_owned())),
        ]);
        let hosts = HashMap::from([("session:fox", "fox"), ("session:local", HERE)]);
        let remote = remote_blocks(&blocks, |s| hosts.get(s).copied());
        assert_eq!(remote, HashSet::from([4]));
    }

    #[test]
    fn a_block_moves_to_the_nearest_other_session_on_its_server() {
        let rows: Vec<&[Window]> = vec![&[10], &[20], &[30], &[40], &[41, 50], &[51], &[]];
        let session_of = |w: Window| match w {
            10 => Some(("b", "here")),
            30 => Some(("r", "fox")),
            40 | 41 => Some(("a", "here")),
            50 | 51 => Some(("c", "here")),
            _ => None,
        };
        assert_eq!(block_target(&rows, 3, -1, "a", session_of), Some((0, "b")));
        assert_eq!(
            block_target(&rows, 3, 1, "a", session_of),
            Some((5, "c")),
            "past a row it shares"
        );
        assert_eq!(block_target(&rows, 0, -1, "b", session_of), None);
        assert_eq!(block_target(&rows, 2, 1, "r", session_of), None);
        assert_eq!(
            block_target(&rows, 1, 1, "a", session_of),
            None,
            "no block of it in view"
        );
    }
}
