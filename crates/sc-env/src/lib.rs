//! The environment and the clock, read one way for every crate. Only `std`,
//! so anything may depend on it.
//!
//! What reads the environment takes it as `env`: `std::env::var_os`, or a
//! test's closure.

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// `key`'s value; an empty one is none, as the XDG spec has it.
fn set<S: Into<OsString>>(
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
}
