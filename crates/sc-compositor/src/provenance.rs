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

/// How long a new window of a client that draws for several launches waits
/// for its token; it comes with the window, so only one that has none waits
/// this out.
pub const TOKEN_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// What a new window is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Claim {
    /// This launch's, by its index.
    Launch(usize),
    /// Not known until its token comes: it is registered then.
    Wait,
    /// No launch's.
    Unclaimed,
}

/// Which launch a new window belongs to. `token` is the launch whose
/// activation token the window presented, and `ancestor` the nearest launch
/// among its client's ancestors ([`match_ancestry`]).
///
/// The token always says. Without one the ancestor does, unless the client
/// is `shared`: one process that draws the windows of several launches
/// (every web block's page), whose ancestry names only the launch that
/// started it. Its window waits for its token; `waited` out, it is
/// nobody's, and never the ancestor's. Not even the one shared launch still
/// without a window has it: such a process also opens windows no launch
/// asked for (a dialog, its own new window, a link another program opened),
/// and one of those would take the block of a page still on its way, whose
/// own window then found its launch gone.
pub fn claim(token: Option<usize>, ancestor: Option<usize>, shared: bool, waited: bool) -> Claim {
    match (token, shared, waited) {
        (Some(launch), _, _) => Claim::Launch(launch),
        (None, false, _) => ancestor.map_or(Claim::Unclaimed, Claim::Launch),
        (None, true, false) => Claim::Wait,
        (None, true, true) => Claim::Unclaimed,
    }
}

/// Whether `token`, presented for a window that waits for its token, is the
/// one it waits for: a launch's. GTK presents one of its own making first
/// when its client has the focus, which names no launch and ends no wait.
pub fn awaited<'a>(mut launches: impl Iterator<Item = &'a str>, token: &str) -> bool {
    launches.any(|launch| launch == token)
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

/// How long after it opens a window may still move to the origin its token
/// names.
pub const REHOME: std::time::Duration = std::time::Duration::from_secs(5);

/// A window opened `age` ago beside `guess`, its client's own window, whose
/// token then names `origin`: `Some` of what it joins right of, behind, or
/// `None` to come forward, when it is to move; `forward` while the user is
/// in `origin`.
pub fn rehome(
    guess: Option<usize>,
    origin: usize,
    age: std::time::Duration,
    forward: bool,
) -> Option<Option<usize>> {
    let moves = guess.is_some_and(|g| g != origin) && age <= REHOME;
    moves.then(|| (!forward).then_some(origin))
}

/// How long a launch's icon pulses for a window that hasn't come.
pub const PULSE: std::time::Duration = std::time::Duration::from_secs(10);

/// Where a launch's child is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Child {
    Running,
    /// Exited cleanly: a single-instance app may have passed the launch to
    /// its running process, which opens the window.
    HandedOff,
    Failed,
}

impl Child {
    pub fn of(child: &mut std::process::Child) -> Self {
        match child.try_wait() {
            Ok(None) => Child::Running,
            Ok(Some(status)) if status.success() => Child::HandedOff,
            _ => Child::Failed,
        }
    }
}

/// Whether a launch started `age` ago is given up on.
pub fn over(age: std::time::Duration, child: Child) -> bool {
    child == Child::Failed || age >= PULSE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launch_is_over_when_it_failed_or_its_pulse_ran_out() {
        let second = std::time::Duration::from_secs(1);
        assert!(!over(second, Child::Running));
        assert!(over(PULSE, Child::Running));
        assert!(over(second, Child::Failed));
        assert!(!over(second, Child::HandedOff));
        assert!(over(PULSE, Child::HandedOff));
    }

    #[test]
    fn a_token_names_the_launch_whatever_process_drew_the_window() {
        // Launch 1's token, from the process launch 0 started.
        assert_eq!(claim(Some(1), Some(0), true, false), Claim::Launch(1));
        assert_eq!(claim(Some(1), Some(0), false, false), Claim::Launch(1));
        assert_eq!(claim(Some(1), None, true, true), Claim::Launch(1));
    }

    #[test]
    fn a_window_of_one_launch_s_own_process_is_its_ancestor_s() {
        // What a terminal, or any app, gets: no waiting.
        assert_eq!(claim(None, Some(0), false, false), Claim::Launch(0));
        assert_eq!(claim(None, None, false, false), Claim::Unclaimed);
        assert_eq!(claim(None, Some(0), false, true), Claim::Launch(0));
    }

    #[test]
    fn a_window_of_a_process_shared_by_launches_waits_for_its_token() {
        assert_eq!(claim(None, Some(0), true, false), Claim::Wait);
    }

    #[test]
    fn a_window_whose_token_never_came_takes_no_page_s_block() {
        // A dialog of the page host, its Ctrl+N window, or a plain `webxy`
        // that joined it, while one page (launch 0, which started the host)
        // is still on its way: not that page's window, whose own comes with
        // its token.
        assert_eq!(claim(None, Some(0), true, true), Claim::Unclaimed);
        assert_eq!(claim(None, None, true, true), Claim::Unclaimed);
        assert_eq!(claim(Some(0), Some(0), true, true), Claim::Launch(0));
    }

    #[test]
    fn a_waiting_window_s_token_is_a_launch_s_and_never_the_client_s_own() {
        let launches = ["launch-a", "launch-b"];
        assert!(awaited(launches.into_iter(), "launch-b"));
        // What GTK made for itself, presented before the launch's.
        assert!(!awaited(launches.into_iter(), "gtk-own"));
        assert!(!awaited([].into_iter(), "launch-a"));
    }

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

    #[test]
    fn a_window_beside_its_own_client_s_moves_to_the_origin_its_token_names() {
        let soon = std::time::Duration::from_millis(300);
        assert_eq!(rehome(Some(37), 41, soon, true), Some(None));
        assert_eq!(rehome(Some(37), 41, soon, false), Some(Some(41)));
        assert_eq!(rehome(Some(41), 41, soon, true), None, "already there");
        assert_eq!(rehome(None, 41, soon, true), None, "not placed by a guess");
        assert_eq!(rehome(Some(37), 41, REHOME * 2, true), None, "long open");
    }
}
