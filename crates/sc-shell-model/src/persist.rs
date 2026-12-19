//! `state.toml`: atomic save, tolerant load.

use crate::{AppId, ShellModel};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// `springchick/state.toml` in the XDG config home, or in `/tmp` when
/// there is neither that nor a home.
pub fn state_path() -> PathBuf {
    let config_home = sc_env::config_home(std::env::var_os).unwrap_or_else(|| "/tmp".into());
    config_home.join("springchick/state.toml")
}

/// The file as written. A build from when Home had a dock reads none of a
/// file that lacks one, and would save an empty Home over it.
#[derive(Serialize)]
struct Saved<'a> {
    dock: [AppId; 0],
    #[serde(flatten)]
    model: &'a ShellModel,
}

pub fn save(model: &ShellModel, path: &Path) -> std::io::Result<()> {
    let s = toml::to_string_pretty(&Saved { dock: [], model }).expect("serialize model");
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_file_name(format!(
        "{}.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("state.toml")
    ));
    std::fs::write(&tmp, s)?;
    std::fs::rename(&tmp, path)
}

/// What a file from when Home had a dock still holds.
#[derive(Default, Deserialize)]
struct Docked {
    #[serde(default)]
    dock: Vec<AppId>,
}

/// A dock an older file kept goes onto the pages' first free cells.
pub fn load(path: &Path) -> std::io::Result<ShellModel> {
    match std::fs::read_to_string(path) {
        Ok(s) => {
            let mut model: ShellModel = toml::from_str(&s).unwrap_or_default();
            let old: Docked = toml::from_str(&s).unwrap_or_default();
            for app in old.dock {
                if !app.is_empty() && !model.pages.iter().flatten().any(|a| *a == app) {
                    model.place(app);
                }
            }
            Ok(model)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ShellModel::default()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("springchick/state.toml");
        let mut m = ShellModel::default();
        m.place("org.gnome.Maps".into());
        save(&m, &path).unwrap();
        let back = load(&path).unwrap();
        assert_eq!(m.pages, back.pages);
    }

    #[test]
    fn round_trips_each_screen_s_scale() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("springchick/state.toml");
        let mut m = ShellModel::default();
        m.frecency.record_launch("org.gnome.Maps", 12345);
        m.scales.insert("LG|LG 27UL850|905NTAB1C123".into(), 1.25);
        m.locked_workspaces = vec!["mail".into(), String::new()];
        m.rex_hosts_moved = vec!["fox.x.ts.net:7297".into()];
        save(&m, &path).unwrap();
        let back = load(&path).unwrap();
        assert_eq!(back.scales, m.scales);
        assert_eq!(back.locked_workspaces, m.locked_workspaces);
        assert_eq!(back.rex_hosts_moved, m.rex_hosts_moved);
        // A file from before there were scales still loads.
        std::fs::write(&path, "dock = []\n").unwrap();
        assert!(load(&path).unwrap().scales.is_empty());
        assert!(load(&path).unwrap().locked_workspaces.is_empty());
        assert!(load(&path).unwrap().rex_hosts_moved.is_empty());
    }

    #[test]
    fn an_older_file_s_rex_hosts_stay_until_they_are_moved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.toml");
        std::fs::write(&path, "rex_hosts = [\"fox.x.ts.net:7297\", \"mtop\"]\n").unwrap();
        let mut m = load(&path).unwrap();
        assert_eq!(m.rex_hosts, ["fox.x.ts.net:7297", "mtop"]);
        save(&m, &path).unwrap();
        assert_eq!(load(&path).unwrap().rex_hosts, m.rex_hosts);
        assert!(m.rex_host_moved("fox.x.ts.net:7297", &[]));
        assert!(m.rex_host_moved("mtop", &[]));
        save(&m, &path).unwrap();
        assert!(!std::fs::read_to_string(&path)
            .unwrap()
            .contains("rex_hosts"));
    }

    #[test]
    fn missing_file_yields_default() {
        let dir = tempfile::tempdir().unwrap();
        let m = load(&dir.path().join("nope.toml")).unwrap();
        assert_eq!(m, ShellModel::default());
    }

    #[test]
    fn round_trips_frecency() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("springchick/state.toml");
        let mut m = ShellModel::default();
        m.frecency.record_launch("org.gnome.Maps", 12345);
        save(&m, &path).unwrap();
        let back = load(&path).unwrap();
        assert_eq!(m.frecency, back.frecency);
        assert!(back.pages.is_empty());
    }

    #[test]
    fn save_is_atomic_and_leaves_final_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("springchick/state.toml");
        let mut m = ShellModel::default();
        m.place("org.gnome.Console".into());
        save(&m, &path).unwrap();
        assert!(path.exists());
        assert!(!path.with_file_name("state.toml.tmp").exists());
        let back = load(&path).unwrap();
        assert_eq!(m.pages, back.pages);
    }

    #[test]
    fn an_older_file_s_dock_lands_on_the_first_free_cells() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.toml");
        std::fs::write(
            &path,
            "dock = [\"\", \"org.gnome.Console\", \"org.gnome.Maps\"]\n\
             pages = [[\"\", \"org.gnome.Maps\"]]\n",
        )
        .unwrap();
        let m = load(&path).unwrap();
        assert!(m.frecency.apps.is_empty());
        assert_eq!(m.pages, vec![vec!["org.gnome.Console", "org.gnome.Maps"]]);
        // Saved, the dock is empty and nothing is placed twice.
        save(&m, &path).unwrap();
        assert_eq!(load(&path).unwrap(), m);
    }

    #[test]
    fn a_build_with_a_dock_still_reads_what_is_saved() {
        #[derive(Deserialize)]
        struct WithDock {
            dock: Vec<AppId>,
            pages: Vec<Vec<AppId>>,
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.toml");
        let mut m = ShellModel::default();
        m.place("org.gnome.Maps".into());
        m.frecency.record_launch("org.gnome.Maps", 12345);
        m.scales.insert("LG|LG 27UL850|905NTAB1C123".into(), 1.25);
        save(&m, &path).unwrap();
        let old: WithDock = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(old.dock.is_empty());
        assert_eq!(old.pages, m.pages);
    }
}
