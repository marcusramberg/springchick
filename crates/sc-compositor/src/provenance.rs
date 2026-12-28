//! Which launch a mapped toplevel belongs to, and which window it came
//! from. The client `app_id` is useless for this (`Terminal=true` apps
//! report `foot`, PWAs report the runner), so we match the xdg-activation
//! token, then the client's process ancestry, and go by the app only when
//! neither says ([`app_of`]).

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

/// A busy webxy names a window's page long after it opened the window.
const TOKEN_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether a window that has come without its token `age` ago is still kept
/// back for it: some page that was launched has no window yet.
pub fn waits(age: std::time::Duration, awaited: bool) -> bool {
    awaited && age < TOKEN_WAIT
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Claim {
    Launch(usize),
    Wait,
    Unclaimed,
}

pub fn claim(token: Option<usize>, ancestor: Option<usize>, shared: bool, waited: bool) -> Claim {
    match (token, shared, waited) {
        (Some(launch), _, _) => Claim::Launch(launch),
        (None, false, _) => ancestor.map_or(Claim::Unclaimed, Claim::Launch),
        (None, true, false) => Claim::Wait,
        (None, true, true) => Claim::Unclaimed,
    }
}

/// The app whose launch a window with no token is for. LibreOffice and Waydroid
/// open a launch's window from the process that runs already, and drop its
/// token. The window `says` it is an app the catalog has, if any, and came
/// `from` a window of an app, of the same process or not.
pub fn app_of<'a>(says: Option<&'a str>, from: Option<(&'a str, bool)>) -> Option<&'a str> {
    match from {
        Some((_, false)) => None,
        Some((app, true)) => says.or(Some(app)),
        None => says,
    }
}

/// GTK presents a token of its own making first when its client has the focus.
pub fn awaited<'a>(mut launches: impl Iterator<Item = &'a str>, token: &str) -> bool {
    launches.any(|launch| launch == token)
}

/// Where a process's new window came from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Origin {
    #[default]
    Unknown,
    Window(usize),
    /// A Rex block. Whether it has a window here can change before the new
    /// one comes.
    Block(String),
}

/// The Rex block that the first process of `chain` ([`ancestry`]) runs in, by
/// the block `of` each: its own, else its nearest parent's. And the processes
/// as far as that block goes, or all of them with none.
pub fn inside(chain: Vec<u32>, of: impl Fn(u32) -> Option<String>) -> (Vec<u32>, Option<String>) {
    let (mut inside, mut block) = (Vec::new(), None);
    for pid in chain {
        let its = of(pid);
        if block.is_some() && its != block {
            break;
        }
        block = its;
        inside.push(pid);
    }
    (inside, block)
}

/// Among `windows`, each with its client's pid and the one to prefer first:
/// one of the client itself, else its nearest ancestor's in `chain`
/// ([`inside`]), else the Rex `block` they run in.
pub fn origin(chain: &[u32], windows: &[(usize, u32)], block: Option<String>) -> Origin {
    let of = |pid: &u32| windows.iter().find(|(_, p)| p == pid).map(|(w, _)| *w);
    match (chain.iter().find_map(of), block) {
        (Some(window), _) => Origin::Window(window),
        (None, Some(block)) => Origin::Block(block),
        (None, None) => Origin::Unknown,
    }
}

fn environ(pid: u32) -> Option<Vec<u8>> {
    std::fs::read(format!("/proc/{pid}/environ")).ok()
}

/// The activation token process `pid` was started with.
pub fn token_of(pid: u32) -> Option<String> {
    sc_env::launch_token(&environ(pid)?).map(str::to_owned)
}

/// Whether two processes run one program, by its name.
pub fn same_program(a: u32, b: u32) -> bool {
    let name = |pid: u32| std::fs::read(format!("/proc/{pid}/comm")).ok();
    name(a).is_some_and(|a| name(b) == Some(a))
}

pub fn is_running(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

/// The Rex block process `pid` runs in. The desktop's own, when it was
/// started in one, is every launched app's too and says nothing.
pub fn block_of(pid: u32) -> Option<String> {
    let environ = environ(pid)?;
    let ours = std::env::var("REX_BLOCK").ok();
    let block = sc_env::started_with(&environ, "REX_BLOCK");
    let block = block.filter(|block| Some(*block) != ours.as_deref())?;
    Some(block.to_owned())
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

/// Whether a launch started `age` ago is given up on. A web `page`'s process
/// is there for as long as its window may come.
pub fn over(age: std::time::Duration, child: Child, page: bool) -> bool {
    let ended = child == Child::Failed || (page && child == Child::HandedOff);
    ended || age >= sc_env::TOKEN_LIFE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launch_lives_as_long_as_its_token_unless_it_failed() {
        for page in [false, true] {
            assert!(!over(PULSE, Child::Running, page), "its icon rests by then");
            assert!(over(sc_env::TOKEN_LIFE, Child::Running, page));
            assert!(over(PULSE, Child::Failed, page));
        }
        assert!(!over(PULSE, Child::HandedOff, false));
        assert!(over(sc_env::TOKEN_LIFE, Child::HandedOff, false));
    }

    #[test]
    fn a_page_s_launch_ends_with_its_process() {
        assert!(over(PULSE, Child::HandedOff, true));
    }

    #[test]
    fn a_token_names_the_launch_whatever_process_drew_the_window() {
        assert_eq!(claim(Some(1), Some(0), true, false), Claim::Launch(1));
        assert_eq!(claim(Some(1), Some(0), false, false), Claim::Launch(1));
        assert_eq!(claim(Some(1), None, true, true), Claim::Launch(1));
    }

    #[test]
    fn a_window_of_one_launch_s_own_process_is_its_ancestor_s() {
        assert_eq!(claim(None, Some(0), false, false), Claim::Launch(0));
        assert_eq!(claim(None, None, false, false), Claim::Unclaimed);
        assert_eq!(claim(None, Some(0), false, true), Claim::Launch(0));
    }

    #[test]
    fn a_window_of_a_process_shared_by_launches_waits_for_its_token() {
        assert_eq!(claim(None, Some(0), true, false), Claim::Wait);
    }

    #[test]
    fn a_window_of_a_shared_process_whose_token_never_came_is_nobody_s_not_its_ancestor_s() {
        assert_eq!(claim(None, Some(0), true, true), Claim::Unclaimed);
        assert_eq!(claim(None, None, true, true), Claim::Unclaimed);
        assert_eq!(claim(Some(0), Some(0), true, true), Claim::Launch(0));
    }

    #[test]
    fn a_window_waits_for_its_token_only_while_a_page_has_no_window() {
        let busy = std::time::Duration::from_secs(1);
        assert!(waits(busy, true));
        assert!(!waits(busy, false));
        assert!(!waits(TOKEN_WAIT, true), "that page may never have one");
    }

    #[test]
    fn a_running_process_opens_the_window_of_the_app_it_says_or_of_the_one_it_was() {
        let last = Some(("writer", true));
        assert_eq!(app_of(Some("calc"), last), Some("calc"));
        assert_eq!(app_of(None, last), Some("writer"));
        assert_eq!(app_of(Some("calc"), None), Some("calc"));
        assert_eq!(app_of(None, None), None);
    }

    #[test]
    fn a_window_opened_from_another_app_s_is_no_launch_s_whatever_it_says_it_is() {
        assert_eq!(app_of(Some("calc"), Some(("rex", false))), None);
    }

    #[test]
    fn a_waiting_window_s_token_is_a_launch_s_and_never_the_client_s_own() {
        let launches = ["launch-a", "launch-b"];
        assert!(awaited(launches.into_iter(), "launch-b"));
        assert!(!awaited(launches.into_iter(), "gtk-own"));
        assert!(!awaited([].into_iter(), "launch-a"));
    }

    #[test]
    fn a_window_comes_from_its_own_client_s_then_the_nearest_parent_s() {
        let windows = [(1, 300), (2, 400), (3, 400)];
        assert_eq!(origin(&[400, 300], &windows, None), Origin::Window(2));
        assert_eq!(origin(&[500, 600, 300], &windows, None), Origin::Window(1));
        assert_eq!(origin(&[500, 600], &windows, None), Origin::Unknown);
        assert_eq!(origin(&[], &windows, None), Origin::Unknown);
    }

    #[test]
    fn a_window_from_a_block_s_shell_comes_from_the_block_wherever_that_is_shown() {
        let windows = [(1, 300)];
        let block = || Some("block:a".to_owned());
        let from = Origin::Block("block:a".to_owned());
        assert_eq!(origin(&[500], &windows, block()), from);
        assert_eq!(
            origin(&[500, 300], &windows, block()),
            Origin::Window(1),
            "an editor started in the block has terminals of its own"
        );
    }

    #[test]
    fn a_process_s_parents_count_as_far_as_its_block_goes() {
        let of = |pid: u32| match pid {
            500 | 400 => Some("block:a".to_owned()),
            300 => Some("block:b".to_owned()),
            _ => None,
        };
        let a = || Some("block:a".to_owned());
        assert_eq!(inside(vec![500, 400, 300, 1], of), (vec![500, 400], a()));
        assert_eq!(inside(vec![500, 400], of), (vec![500, 400], a()));
        assert_eq!(inside(vec![200, 1], of), (vec![200, 1], None), "in none");
    }

    #[test]
    fn a_process_that_names_no_block_runs_in_its_nearest_parent_s() {
        let of = |pid: u32| match pid {
            400 | 300 => Some(format!("block:{pid}")),
            _ => None,
        };
        let (inside, block) = inside(vec![600, 500, 400, 300], of);
        assert_eq!(block.as_deref(), Some("block:400"));
        assert_eq!(inside, [600, 500, 400]);
    }

    /// A child has its program's name and environment a moment after `spawn`
    /// returns, and surely once it has answered.
    fn cat(token: Option<&str>) -> std::process::Child {
        use std::io::{Read, Write};
        use std::process::{Command, Stdio};
        let mut cat = Command::new("cat");
        for key in sc_env::LAUNCH {
            cat.env_remove(key);
        }
        cat.envs(token.map(|token| (sc_env::LAUNCH[0], token)));
        let pipe = Stdio::piped;
        let mut child = cat.stdin(pipe()).stdout(pipe()).spawn().unwrap();
        child.stdin.as_mut().unwrap().write_all(b"?").unwrap();
        child.stdout.as_mut().unwrap().read_exact(&mut [0]).unwrap();
        child
    }

    #[test]
    fn a_process_s_token_is_the_one_it_was_started_with() {
        let (mut launched, mut other) = (cat(Some("tok")), cat(None));
        assert_eq!(token_of(launched.id()).as_deref(), Some("tok"));
        assert_eq!(token_of(other.id()), None);
        launched.wait().unwrap();
        other.wait().unwrap();
        assert_eq!(token_of(launched.id()), None, "it is not there any more");
    }

    #[test]
    fn a_program_is_the_same_in_every_process_that_runs_it() {
        let (mut a, mut b) = (cat(None), cat(None));
        let (one, other) = (a.id(), b.id());
        assert!(same_program(one, other));
        assert!(!same_program(one, std::process::id()));
        a.wait().unwrap();
        b.wait().unwrap();
        assert!(!same_program(one, other), "neither is there any more");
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
