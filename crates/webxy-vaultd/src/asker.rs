//! Which program started a command, from the kernel and not from the command.

use std::fs;
use std::path::Path;

const SHELLS: [&str; 9] = [
    "fish", "bash", "zsh", "sh", "dash", "nu", "ksh", "tcsh", "xonsh",
];
const FURTHEST: usize = 32;

/// `fish in foot`: what started it, and the program that is in.
fn said(chain: &[String]) -> Option<String> {
    let (first, rest) = chain.split_first()?;
    let is_shell = |name: &String| SHELLS.contains(&name.as_str());
    let within = rest.iter().find(|name| !is_shell(name));
    Some(match within.filter(|_| is_shell(first)) {
        Some(within) => format!("{first} in {within}"),
        None => first.clone(),
    })
}

fn name(pid: u32) -> Option<String> {
    let exe = fs::read_link(format!("/proc/{pid}/exe")).ok();
    let exe = exe.as_deref().and_then(Path::file_name);
    let comm = || fs::read_to_string(format!("/proc/{pid}/comm")).ok();
    let name = match exe {
        Some(exe) => exe.to_string_lossy().into_owned(),
        None => comm()?.trim_end().to_owned(),
    };
    Some(unwrapped(&name).to_owned())
}

/// Without what nixpkgs' `wrapProgram` puts around a name.
fn unwrapped(name: &str) -> &str {
    let name = name.trim_end_matches(" (deleted)");
    name.strip_prefix('.')
        .and_then(|inner| inner.strip_suffix("-wrapped"))
        .unwrap_or(name)
}

fn parent(pid: u32) -> Option<u32> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let line = status.lines().find_map(|line| line.strip_prefix("PPid:"))?;
    line.trim().parse().ok().filter(|parent| *parent > 1)
}

pub fn of(pid: u32) -> String {
    let above = std::iter::successors(parent(pid), |pid| parent(*pid));
    let chain: Vec<String> = above
        .take(FURTHEST)
        .map_while(name)
        .take_while(|name| name != "systemd")
        .collect();
    said(&chain).unwrap_or_else(|| "a program that has ended".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_named_by_what_started_it_and_where_that_is() {
        for (chain, by) in [
            (&["fish", "foot"][..], Some("fish in foot")),
            (&["bash", "claude", "fish", "foot"], Some("bash in claude")),
            (&["bash", "fish", "rex"], Some("bash in rex")),
            (&["claude", "fish", "foot"], Some("claude")),
            (&["fish"], Some("fish")),
            (&[], None),
        ] {
            let chain: Vec<String> = chain.iter().map(|name| (*name).into()).collect();
            assert_eq!(said(&chain).as_deref(), by);
        }
        assert_eq!(unwrapped(".foot-wrapped"), "foot");
        assert_eq!(unwrapped(".hidden"), ".hidden");
    }

    #[test]
    fn this_test_was_started_by_something() {
        assert!(!of(std::process::id()).is_empty());
    }
}
