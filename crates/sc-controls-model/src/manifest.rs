//! How a tool is found: a manifest in `springchick/controls/` under the XDG
//! data directories, springchick's own tools' beside anyone else's.
//!
//! ```toml
//! id = "org.springchick.wifi"
//! name = "Wi-Fi"
//! socket = "wifi.sock"
//! icon = "wifi.svg"
//! ```

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Under each data directory, and under the runtime directory for the
/// sockets.
const DIR: &str = "springchick/controls";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Manifest {
    /// Reverse-DNS, such as `org.springchick.wifi`.
    pub id: String,
    /// As a person reads it: `Wi-Fi`.
    pub name: String,
    /// The socket's file name in [`socket_dir`].
    pub socket: String,
    /// An SVG mask beside the manifest, for the rail.
    #[serde(default)]
    pub icon: Option<String>,
    /// Where the manifest was found.
    #[serde(skip)]
    pub dir: PathBuf,
}

impl Manifest {
    /// A manifest's text, when it says what a manifest must: a reverse-DNS
    /// id, a name, and a socket that is a file name and nothing more.
    pub fn parse(text: &str) -> Option<Manifest> {
        let manifest: Manifest = toml::from_str(text).ok()?;
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        let id = manifest.id.split('.').collect::<Vec<_>>();
        let id_ok = id.len() >= 2
            && id
                .iter()
                .all(|part| !part.is_empty() && part.chars().all(plain));
        let socket = manifest.socket.strip_suffix(".sock")?;
        let socket_ok = !socket.is_empty() && socket.chars().all(|c| plain(c) || c == '.');
        (id_ok && socket_ok && !manifest.name.trim().is_empty()).then_some(manifest)
    }

    /// Where the tool listens.
    pub fn socket_path(&self) -> PathBuf {
        socket_dir().join(&self.socket)
    }

    /// The icon's file, when the manifest names one.
    pub fn icon_path(&self) -> Option<PathBuf> {
        let icon = self.icon.as_ref()?;
        let named = Path::new(icon).file_name()?;
        Some(self.dir.join(named))
    }

    /// What a command line calls it: its socket's name without the
    /// ending, `wifi`.
    pub fn short(&self) -> &str {
        self.socket.strip_suffix(".sock").unwrap_or(&self.socket)
    }

    /// `name` is this tool, by id, short name or its name as read.
    pub fn is(&self, name: &str) -> bool {
        self.id == name || self.short() == name || self.name.eq_ignore_ascii_case(name)
    }
}

/// `$XDG_RUNTIME_DIR/springchick/controls`, where every tool's socket is.
pub fn socket_dir() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    runtime.unwrap_or_else(std::env::temp_dir).join(DIR)
}

/// The data directories, the user's own first.
fn data_dirs(env: impl Fn(&str) -> Option<String>) -> Vec<PathBuf> {
    let set = |key: &str| env(key).filter(|value| !value.is_empty());
    let home = set("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| set("HOME").map(|home| PathBuf::from(home).join(".local/share")));
    let system = set("XDG_DATA_DIRS").unwrap_or("/usr/local/share:/usr/share".into());
    let system = system
        .split(':')
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from);
    home.into_iter().chain(system.collect::<Vec<_>>()).collect()
}

/// The manifests in `dirs`, by id. One found earlier stands in for a later
/// one of the same id, as a user's file does for the system's.
fn found(dirs: &[PathBuf]) -> Vec<Manifest> {
    let mut manifests: Vec<Manifest> = Vec::new();
    for dir in dirs {
        let dir = dir.join(DIR);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        files.sort();
        for file in files
            .iter()
            .filter(|f| f.extension().is_some_and(|e| e == "toml"))
        {
            let text = std::fs::read_to_string(file).unwrap_or_default();
            let Some(manifest) = Manifest::parse(&text) else {
                continue;
            };
            if !manifests.iter().any(|m| m.id == manifest.id) {
                manifests.push(Manifest {
                    dir: dir.clone(),
                    ..manifest
                });
            }
        }
    }
    manifests.sort_by(|a, b| a.id.cmp(&b.id));
    manifests
}

/// Every tool installed, by id.
pub fn manifests() -> Vec<Manifest> {
    found(&data_dirs(|key| std::env::var(key).ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIFI: &str = "id = \"org.springchick.wifi\"\nname = \"Wi-Fi\"\nsocket = \"wifi.sock\"\nicon = \"wifi.svg\"\n";

    #[test]
    fn a_manifest_says_who_the_tool_is_and_where_it_listens() {
        let wifi = Manifest::parse(WIFI).unwrap();
        assert_eq!(wifi.id, "org.springchick.wifi");
        assert_eq!(wifi.name, "Wi-Fi");
        assert_eq!(wifi.short(), "wifi");
        assert!(wifi
            .socket_path()
            .ends_with("springchick/controls/wifi.sock"));
        for name in ["wifi", "org.springchick.wifi", "wi-fi", "Wi-Fi"] {
            assert!(wifi.is(name), "{name}");
        }
        assert!(!wifi.is("bluetooth"));
        // The icon is optional.
        let bare =
            Manifest::parse("id = \"org.example.mpd\"\nname = \"mpd\"\nsocket = \"mpd.sock\"\n");
        assert_eq!(bare.unwrap().icon_path(), None);
    }

    #[test]
    fn one_that_could_lead_elsewhere_is_not_a_manifest() {
        let with = |key: &str, value: &str| {
            let line = format!("{key} = \"{value}\"");
            let text: Vec<&str> = WIFI
                .lines()
                .map(|l| if l.starts_with(key) { line.as_str() } else { l })
                .collect();
            Manifest::parse(&text.join("\n"))
        };
        assert!(with("socket", "../wifi.sock").is_none());
        assert!(with("socket", "/run/wifi.sock").is_none());
        assert!(with("socket", "wifi").is_none());
        assert!(with("socket", ".sock").is_none());
        assert!(with("id", "wifi").is_none());
        assert!(with("id", "org..wifi").is_none());
        assert!(with("id", "org.springchick/wifi").is_none());
        assert!(with("name", " ").is_none());
        assert!(Manifest::parse("id = 3").is_none());
        // And an icon is looked for beside the manifest, wherever it points.
        let mut wifi = with("icon", "../../etc/wifi.svg").unwrap();
        wifi.dir = PathBuf::from("/share/springchick/controls");
        assert_eq!(
            wifi.icon_path(),
            Some(PathBuf::from("/share/springchick/controls/wifi.svg"))
        );
    }

    #[test]
    fn the_data_directories_are_the_user_s_then_the_system_s() {
        let env = |key: &str| match key {
            "HOME" => Some("/home/me".to_string()),
            "XDG_DATA_DIRS" => Some("/a/share::/b/share".to_string()),
            _ => None,
        };
        let dirs = data_dirs(env);
        assert_eq!(
            dirs,
            ["/home/me/.local/share", "/a/share", "/b/share"].map(PathBuf::from)
        );
        let dirs = data_dirs(|key| (key == "XDG_DATA_HOME").then(|| "/data".to_string()));
        assert_eq!(
            dirs,
            ["/data", "/usr/local/share", "/usr/share"].map(PathBuf::from)
        );
    }

    #[test]
    fn tools_are_found_once_each_and_a_user_s_manifest_wins() {
        let root = std::env::temp_dir().join(format!("controls-manifests-{}", std::process::id()));
        let (user, system) = (root.join("user"), root.join("system"));
        for dir in [&user, &system] {
            std::fs::create_dir_all(dir.join(DIR)).unwrap();
        }
        let write = |dir: &Path, file: &str, text: &str| {
            std::fs::write(dir.join(DIR).join(file), text).unwrap();
        };
        write(&system, "wifi.toml", WIFI);
        write(
            &system,
            "mpd.toml",
            "id = \"org.example.mpd\"\nname = \"mpd\"\nsocket = \"mpd.sock\"\n",
        );
        write(&system, "broken.toml", "id = \"nonsense\"");
        write(&system, "notes.txt", WIFI);
        write(&user, "wifi.toml", &WIFI.replace("Wi-Fi", "My Wi-Fi"));

        let manifests = found(&[user.clone(), system.clone(), root.join("missing")]);
        let seen: Vec<(&str, &str)> = manifests
            .iter()
            .map(|m| (m.id.as_str(), m.name.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                ("org.example.mpd", "mpd"),
                ("org.springchick.wifi", "My Wi-Fi")
            ]
        );
        assert_eq!(manifests[1].dir, user.join(DIR));
        assert_eq!(
            manifests[1].icon_path(),
            Some(user.join(DIR).join("wifi.svg"))
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
