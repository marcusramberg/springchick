//! Which launch a mapped toplevel belongs to, and which window it came from. The client `app_id` is useless
//! for this (`Terminal=true` apps report `foot`, PWAs report the runner), so
//! we match the xdg-activation token, then the client's process ancestry.

/// Covers `foot -e sh -c 'exec app'` (three links); short enough that an
/// unrelated client can't reach a launch through the session leader.
pub const MAX_DEPTH: usize = 6;

/// `[pid, parent, …]`, with at most [`MAX_DEPTH`] parents.
pub fn ancestry(pid: u32) -> Vec<u32> {
    let mut chain = vec![pid];
    chain.extend(sc_env::ancestors(pid, MAX_DEPTH));
    chain
}

/// Index into `launch_pids` of the nearest ancestor launch, so a terminal
/// launching an editor doesn't claim the editor's window.
pub fn match_ancestry(launch_pids: &[u32], chain: &[u32]) -> Option<usize> {
    chain
        .iter()
        .find_map(|pid| launch_pids.iter().position(|lp| lp == pid))
}

/// The window a client's new window came from, among `windows` (each with
/// its client's pid, the one to prefer first): one of the client's own,
/// else the Rex block's its environment names, else the nearest ancestor's.
/// `chain` is [`ancestry`] of the client.
pub fn origin(chain: &[u32], windows: &[(usize, u32)], rex_block: Option<usize>) -> Option<usize> {
    let of = |pid: &u32| windows.iter().find(|(_, p)| p == pid).map(|(w, _)| *w);
    let (own, parents) = chain.split_first()?;
    of(own)
        .or(rex_block)
        .or_else(|| parents.iter().find_map(of))
}

/// The Rex block a process's environment (`/proc/<pid>/environ`) names.
pub fn rex_block(environ: &[u8]) -> Option<&str> {
    environ
        .split(|&b| b == 0)
        .find_map(|var| var.strip_prefix(b"REX_BLOCK="))
        .and_then(|v| std::str::from_utf8(v).ok())
        .filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_client_s_own_window_comes_before_its_block_and_parents() {
        let windows = [(1, 300), (2, 400), (3, 400)];
        assert_eq!(origin(&[400, 300], &windows, Some(7)), Some(2));
        assert_eq!(origin(&[500, 300], &windows, Some(7)), Some(7));
        assert_eq!(origin(&[500, 600, 300], &windows, None), Some(1));
        assert_eq!(origin(&[500, 600], &windows, None), None);
        assert_eq!(origin(&[], &windows, Some(7)), None);
    }

    #[test]
    fn the_rex_block_is_read_from_the_environment() {
        let env = b"HOME=/home/me\0REX_BLOCK=block:01a2\0PATH=/bin\0";
        assert_eq!(rex_block(env), Some("block:01a2"));
        assert_eq!(rex_block(b"REX_BLOCKS=x\0REX_BLOCK=\0"), None);
        assert_eq!(rex_block(b""), None);
    }

    #[test]
    fn a_chain_starts_with_the_process_itself() {
        let chain = ancestry(std::process::id());
        assert_eq!(chain[0], std::process::id());
        assert!(chain.len() <= 1 + MAX_DEPTH);
    }

    #[test]
    fn direct_child_matches() {
        assert_eq!(match_ancestry(&[100, 200], &[200]), Some(1));
    }

    #[test]
    fn grandchild_matches_through_ancestry() {
        assert_eq!(match_ancestry(&[100], &[400, 300, 100]), Some(0));
    }

    #[test]
    fn nearest_launch_ancestor_wins() {
        assert_eq!(match_ancestry(&[100, 300], &[400, 300, 100]), Some(1));
    }

    #[test]
    fn unrelated_client_matches_nothing() {
        assert_eq!(match_ancestry(&[100, 200], &[400, 300]), None);
    }

    #[test]
    fn no_launches_matches_nothing() {
        assert_eq!(match_ancestry(&[], &[400, 300]), None);
    }
}
