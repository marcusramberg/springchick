//! The environment, the clock and a process's parents, read one way for
//! every crate. Only `std`, so anything may depend on it.
//!
//! What reads the environment takes it as `env`: `std::env::var_os`, or a
//! test's closure.

#![forbid(unsafe_code)]

mod touch;
pub use touch::has_touchscreen;

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// `key`'s value; an empty one is none, as the XDG spec has it.
pub fn set<S: Into<OsString>>(
    env: &impl Fn(&'static str) -> Option<S>,
    key: &'static str,
) -> Option<OsString> {
    env(key).map(Into::into).filter(|value| !value.is_empty())
}

/// `$key`, else `rest` under `$HOME`.
fn home_dir<S: Into<OsString>>(
    env: &impl Fn(&'static str) -> Option<S>,
    key: &'static str,
    rest: &str,
) -> Option<PathBuf> {
    let dir = set(env, key).map(PathBuf::from);
    dir.or_else(|| Some(PathBuf::from(set(env, "HOME")?).join(rest)))
}

/// The XDG data directories, the user's own first.
pub fn data_dirs<S: Into<OsString>>(env: impl Fn(&'static str) -> Option<S>) -> Vec<PathBuf> {
    let system = set(&env, "XDG_DATA_DIRS").unwrap_or("/usr/local/share:/usr/share".into());
    let system = std::env::split_paths(&system).filter(|dir| !dir.as_os_str().is_empty());
    let home = home_dir(&env, "XDG_DATA_HOME", ".local/share");
    home.into_iter().chain(system).collect()
}

/// `$XDG_CONFIG_HOME`, else `~/.config`.
pub fn config_home<S: Into<OsString>>(env: impl Fn(&'static str) -> Option<S>) -> Option<PathBuf> {
    home_dir(&env, "XDG_CONFIG_HOME", ".config")
}

/// `$XDG_STATE_HOME`, else `~/.local/state`.
pub fn state_home<S: Into<OsString>>(env: impl Fn(&'static str) -> Option<S>) -> Option<PathBuf> {
    home_dir(&env, "XDG_STATE_HOME", ".local/state")
}

/// `$XDG_RUNTIME_DIR`.
pub fn runtime_dir<S: Into<OsString>>(env: impl Fn(&'static str) -> Option<S>) -> Option<PathBuf> {
    set(&env, "XDG_RUNTIME_DIR").map(PathBuf::from)
}

/// [`runtime_dir`], else `/tmp`: a socket's two ends must agree on it,
/// whatever `TMPDIR` each of them has.
pub fn runtime_dir_or_tmp<S: Into<OsString>>(env: impl Fn(&'static str) -> Option<S>) -> PathBuf {
    runtime_dir(env).unwrap_or_else(|| "/tmp".into())
}

/// How long an activation token is good, and a launch waits for its window.
pub const TOKEN_LIFE: Duration = Duration::from_secs(120);

/// What carries a launch's activation token, the one to go by first.
pub const LAUNCH: [&str; 2] = ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"];

/// What a process was started with as `key`, by its `/proc/<pid>/environ`.
/// An empty value is none.
pub fn started_with<'a>(environ: &'a [u8], key: &str) -> Option<&'a str> {
    environ
        .split(|byte| *byte == 0)
        .filter_map(|var| std::str::from_utf8(var).ok())
        .find_map(|var| var.strip_prefix(key)?.strip_prefix('='))
        .filter(|value| !value.is_empty())
}

/// The activation token a process was started with, by its `environ`.
pub fn launch_token(environ: &[u8]) -> Option<&str> {
    LAUNCH.iter().find_map(|key| started_with(environ, key))
}

/// Seconds since 1970.
pub fn unix_secs() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs())
}

/// `program` as a shell finds it: a path as it is, a name in `PATH`. Only
/// an executable file counts.
pub fn which<S: Into<OsString>>(
    program: &str,
    env: impl Fn(&'static str) -> Option<S>,
) -> Option<PathBuf> {
    let executable = |path: &PathBuf| {
        let file = std::fs::metadata(path);
        file.is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
    };
    if program.is_empty() || program.contains('/') {
        return Some(PathBuf::from(program)).filter(executable);
    }
    let path = env("PATH")?.into();
    let mut found = std::env::split_paths(&path).map(|dir| dir.join(program));
    found.find(executable)
}

/// The `PPid` of a `/proc/<pid>/status`.
fn ppid(status: &str) -> Option<u32> {
    let line = status.lines().find_map(|line| line.strip_prefix("PPid:"))?;
    line.trim().parse().ok()
}

/// [`ancestors`], over any way of finding a parent.
fn walk(pid: u32, max: usize, parent: impl Fn(u32) -> Option<u32>) -> Vec<u32> {
    let up = |pid| parent(pid).filter(|&up| up > 1);
    std::iter::successors(up(pid), |&at| up(at))
        .take(max)
        .collect()
}

/// `pid`'s parents, the nearest first and at most `max`. Stops before pid 1,
/// which every process comes from.
pub fn ancestors(pid: u32, max: usize) -> Vec<u32> {
    let status = |pid| std::fs::read_to_string(format!("/proc/{pid}/status"));
    walk(pid, max, |pid| ppid(&status(pid).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<&'a str> {
        move |key| vars.iter().find(|(name, _)| *name == key).map(|var| var.1)
    }

    #[test]
    fn the_data_directories_are_the_user_s_then_the_system_s() {
        let dirs = data_dirs(env(&[
            ("HOME", "/home/me"),
            ("XDG_DATA_DIRS", "/a/share::/b/share"),
        ]));
        assert_eq!(
            dirs,
            ["/home/me/.local/share", "/a/share", "/b/share"].map(PathBuf::from)
        );
        let dirs = data_dirs(env(&[("XDG_DATA_HOME", "/data"), ("HOME", "/home/me")]));
        assert_eq!(
            dirs,
            ["/data", "/usr/local/share", "/usr/share"].map(PathBuf::from)
        );
    }

    #[test]
    fn what_a_process_was_started_with_is_read_by_its_whole_name() {
        let environ = b"HOME=/home/me\0REX_BLOCK=block:01a2\0PATH=/bin\0";
        assert_eq!(started_with(environ, "REX_BLOCK"), Some("block:01a2"));
        assert_eq!(started_with(environ, "REX"), None);
        assert_eq!(
            started_with(b"REX_BLOCKS=x\0REX_BLOCK=\0", "REX_BLOCK"),
            None
        );
        assert_eq!(started_with(b"", "REX_BLOCK"), None);
    }

    #[test]
    fn a_launch_s_token_is_the_activation_token_else_the_startup_id() {
        let both = b"DESKTOP_STARTUP_ID=old\0XDG_ACTIVATION_TOKEN=tok =\"odd\"\0";
        assert_eq!(launch_token(both), Some("tok =\"odd\""));
        assert_eq!(
            launch_token(b"DESKTOP_STARTUP_ID=sn-7\0A=b\0"),
            Some("sn-7")
        );
        let empty = b"XDG_ACTIVATION_TOKEN=\0DESKTOP_STARTUP_ID=sn-7\0";
        assert_eq!(launch_token(empty), Some("sn-7"));
        let others = b"MY_XDG_ACTIVATION_TOKEN=x\0XDG_ACTIVATION_TOKENS=y\0";
        assert_eq!(launch_token(others), None);
    }

    #[test]
    fn an_empty_variable_is_an_unset_one() {
        let dirs = data_dirs(env(&[
            ("XDG_DATA_HOME", ""),
            ("XDG_DATA_DIRS", ""),
            ("HOME", "/home/me"),
        ]));
        assert_eq!(
            dirs,
            ["/home/me/.local/share", "/usr/local/share", "/usr/share"].map(PathBuf::from)
        );
        let dirs = data_dirs(env(&[("HOME", ""), ("XDG_DATA_DIRS", "/a")]));
        assert_eq!(dirs, [PathBuf::from("/a")]);
    }

    #[test]
    fn a_home_directory_is_its_variable_or_else_under_home() {
        let home = [("HOME", "/home/me")];
        let both = [("HOME", "/home/me"), ("XDG_CONFIG_HOME", "/cfg")];
        let empty = [("HOME", "/home/me"), ("XDG_CONFIG_HOME", "")];
        assert_eq!(config_home(env(&both)), Some("/cfg".into()));
        assert_eq!(config_home(env(&home)), Some("/home/me/.config".into()));
        assert_eq!(config_home(env(&empty)), Some("/home/me/.config".into()));
        assert_eq!(config_home(env(&[])), None);
        let state = [("HOME", "/home/me"), ("XDG_STATE_HOME", "/state")];
        assert_eq!(state_home(env(&state)), Some("/state".into()));
        assert_eq!(state_home(env(&home)), Some("/home/me/.local/state".into()));
    }

    #[test]
    fn the_runtime_directory_is_tmp_only_when_asked_for() {
        let set = env(&[("XDG_RUNTIME_DIR", "/run/me"), ("TMPDIR", "/var/tmp")]);
        let unset = env(&[("TMPDIR", "/var/tmp")]);
        assert_eq!(runtime_dir(&set), Some("/run/me".into()));
        assert_eq!(runtime_dir(&unset), None);
        assert_eq!(runtime_dir_or_tmp(&set), PathBuf::from("/run/me"));
        assert_eq!(runtime_dir_or_tmp(&unset), PathBuf::from("/tmp"));
        let empty = env(&[("XDG_RUNTIME_DIR", "")]);
        assert_eq!(runtime_dir(&empty), None);
        assert_eq!(runtime_dir_or_tmp(&empty), PathBuf::from("/tmp"));
    }

    #[test]
    fn the_clock_counts_from_1970() {
        // 2023 at the least, and not milliseconds.
        assert!((1_700_000_000..100_000_000_000).contains(&unix_secs()));
    }

    #[test]
    fn a_program_is_the_first_executable_of_its_name_on_the_path() {
        let root = std::env::temp_dir().join(format!("sc-env-which-{}", std::process::id()));
        let file = |name: &str, mode: u32| {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            path
        };
        file("a/tool", 0o644);
        std::fs::create_dir_all(root.join("b/tool")).unwrap();
        let tool = file("c/tool", 0o755);
        file("d/tool", 0o755);
        let path = ["a", "b", "c", "d"].map(|dir| root.join(dir));
        let path = std::env::join_paths(path).unwrap();
        let env = |key: &str| (key == "PATH").then(|| path.clone());

        assert_eq!(which("tool", env), Some(tool.clone()));
        assert_eq!(which("other", env), None);
        assert_eq!(which("", env), None);
        assert_eq!(which("tool", |_| None::<OsString>), None);
        // A path is not looked for, only looked at.
        assert_eq!(
            which(tool.to_str().unwrap(), |_| None::<OsString>),
            Some(tool)
        );
        assert_eq!(which(root.join("a/tool").to_str().unwrap(), env), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_parent_comes_from_the_status_file() {
        let status = "Name:\tfoot\nUmask:\t0022\nTgid:\t42\nPid:\t42\nPPid:\t17\nTracerPid:\t0\n";
        assert_eq!(ppid(status), Some(17));
        assert_eq!(ppid("Name:\tfoot\nPid:\t42\n"), None);
        assert_eq!(ppid(""), None);
        assert!(!ancestors(std::process::id(), 16).is_empty());
    }

    #[test]
    fn the_walk_up_stops_at_the_limit_at_init_and_at_a_process_that_is_gone() {
        let tree = |links: &'static [(u32, u32)]| {
            move |pid| links.iter().find(|link| link.0 == pid).map(|link| link.1)
        };
        let long = tree(&[(10, 9), (9, 8), (8, 7), (7, 6), (6, 5)]);
        assert_eq!(walk(10, 3, long), [9, 8, 7]);
        assert_eq!(walk(10, 6, long), [9, 8, 7, 6, 5]);
        assert_eq!(walk(10, 6, tree(&[(10, 9), (9, 1)])), [9]);
        assert_eq!(walk(10, 6, tree(&[(10, 0)])), [0u32; 0]);
    }
}
