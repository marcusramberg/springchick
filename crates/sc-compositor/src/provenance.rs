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

/// How long a Rex block's launch may claim its window: at login a
/// terminal's cold start outlasts the pulse.
pub const REX_CLAIM: std::time::Duration = std::time::Duration::from_secs(300);

/// A launch whose window hasn't mapped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    /// Its icon pulses.
    Pulsing,
    /// Nothing shows, and its window is still claimed when it comes.
    Quiet,
    /// Given up on.
    Over,
}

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

/// What a launch started `age` ago is waiting as, `rex` when its window is
/// to show a Rex block.
pub fn wait(age: std::time::Duration, child: Child, rex: bool) -> Wait {
    match child {
        Child::Failed => Wait::Over,
        Child::HandedOff if rex => Wait::Over,
        _ if age < PULSE => Wait::Pulsing,
        Child::HandedOff => Wait::Over,
        _ if rex && age < REX_CLAIM => Wait::Quiet,
        _ => Wait::Over,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launch_pulses_for_a_while_and_a_rex_block_s_is_claimed_long_after() {
        let second = std::time::Duration::from_secs(1);
        let running = Child::Running;
        assert_eq!(wait(second, running, false), Wait::Pulsing);
        assert_eq!(wait(second, running, true), Wait::Pulsing);
        assert_eq!(wait(PULSE, running, false), Wait::Over);
        assert_eq!(wait(PULSE, running, true), Wait::Quiet);
        assert_eq!(wait(REX_CLAIM - second, running, true), Wait::Quiet);
        assert_eq!(wait(REX_CLAIM, running, true), Wait::Over);
    }

    #[test]
    fn a_failed_launch_is_over_and_a_handed_off_one_pulses_on() {
        let second = std::time::Duration::from_secs(1);
        assert_eq!(wait(second, Child::Failed, false), Wait::Over);
        assert_eq!(wait(second, Child::Failed, true), Wait::Over);
        assert_eq!(wait(second, Child::HandedOff, false), Wait::Pulsing);
        assert_eq!(wait(PULSE, Child::HandedOff, false), Wait::Over);
        assert_eq!(wait(second, Child::HandedOff, true), Wait::Over);
        assert_eq!(wait(PULSE + second, Child::Failed, true), Wait::Over);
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
