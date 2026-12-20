//! Which app opens a kind of file or link, as `mimeapps.list` says.

use std::ffi::OsString;
use std::path::PathBuf;

/// The ids of the apps `mimeapps.list` makes the default for `mime`, most
/// wanted first. The first one installed is the one to use.
pub fn defaults_for<S: Into<OsString>>(
    mime: &str,
    env: impl Fn(&'static str) -> Option<S>,
) -> Vec<String> {
    lists(env)
        .iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .flat_map(|contents| defaults_in(&contents, mime))
        .collect()
}

/// The user's config, the system's config, then each data dir's.
fn lists<S: Into<OsString>>(env: impl Fn(&'static str) -> Option<S>) -> Vec<PathBuf> {
    let configs: OsString = env("XDG_CONFIG_DIRS")
        .map(Into::into)
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/etc/xdg".into());
    let configs = std::env::split_paths(&configs).filter(|d| !d.as_os_str().is_empty());
    let data = sc_env::data_dirs(&env)
        .into_iter()
        .map(|d| d.join("applications"));
    sc_env::config_home(&env)
        .into_iter()
        .chain(configs)
        .chain(data)
        .map(|dir| dir.join("mimeapps.list"))
        .collect()
}

fn defaults_in(contents: &str, mime: &str) -> Vec<String> {
    let mut in_defaults = false;
    let mut found = Vec::new();
    for line in contents.lines().map(str::trim) {
        if line.starts_with('[') {
            in_defaults = line == "[Default Applications]";
            continue;
        }
        let Some((key, ids)) = line.split_once('=') else {
            continue;
        };
        if in_defaults && key.trim() == mime {
            found.extend(
                ids.split(';')
                    .map(str::trim)
                    .filter_map(|id| id.strip_suffix(".desktop"))
                    .map(str::to_string),
            );
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_defaults_count_in_their_order() {
        let list = "[Added Associations]\nx-scheme-handler/https=chat.desktop;\n\
            [Default Applications]\nx-scheme-handler/http=old.desktop\n\
            x-scheme-handler/https=wolf.desktop;fox.desktop;\n";
        assert_eq!(defaults_in(list, "x-scheme-handler/https"), ["wolf", "fox"]);
    }

    #[test]
    fn the_user_s_list_comes_before_the_system_s() {
        let home = tempfile::tempdir().unwrap();
        let system = tempfile::tempdir().unwrap();
        let list = |dir: &std::path::Path, id: &str| {
            let text = format!("[Default Applications]\nx-scheme-handler/https={id}.desktop\n");
            std::fs::write(dir.join("mimeapps.list"), text).unwrap();
        };
        list(home.path(), "mine");
        list(system.path(), "theirs");
        let (home, system) = (home.path().to_owned(), system.path().to_owned());
        let env = |key: &'static str| match key {
            "XDG_CONFIG_HOME" => Some(home.clone().into_os_string()),
            "XDG_CONFIG_DIRS" => Some(system.clone().into_os_string()),
            _ => None,
        };
        assert_eq!(
            defaults_for("x-scheme-handler/https", env),
            ["mine", "theirs"]
        );
    }
}
