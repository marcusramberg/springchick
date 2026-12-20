//! How a tool is found: a manifest in `springchick/controls/` under the XDG
//! data directories, springchick's own tools' beside anyone else's.

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Under each data directory, and under the runtime directory for sockets.
const DIR: &str = "springchick/controls";

/// The shortest query a provider is sent, unless its manifest says another.
pub const MIN: usize = 2;

/// The longest group, in characters.
pub const GROUP: usize = 16;

/// What a tool says of itself as a provider of the omnibar's results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Search {
    /// The label over its rows: lowercase, 1 to 16 characters.
    pub group: String,
    /// The shortest query it is sent, in characters.
    pub min: usize,
}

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
    /// Set when the tool answers the omnibar's queries.
    #[serde(skip)]
    pub search: Option<Search>,
    /// Where the manifest was found.
    #[serde(skip)]
    pub dir: PathBuf,
}

impl Manifest {
    /// A manifest's text, when it says what a manifest must: a reverse-DNS
    /// id, a name, and a socket that is a file name and nothing more.
    pub fn parse(text: &str) -> Option<Manifest> {
        let mut manifest: Manifest = toml::from_str(text).ok()?;
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        let id = manifest.id.split('.').collect::<Vec<_>>();
        let id_ok = id.len() >= 2
            && id
                .iter()
                .all(|part| !part.is_empty() && part.chars().all(plain));
        let socket = manifest.socket.strip_suffix(".sock")?;
        let socket_ok = !socket.is_empty() && socket.chars().all(|c| plain(c) || c == '.');
        if !(id_ok && socket_ok && !manifest.name.trim().is_empty()) {
            return None;
        }
        manifest.search = manifest.search_in(text);
        Some(manifest)
    }

    /// The `[search]` table of `text`, which is no search when it is not a
    /// table. A group that will not do is the short name.
    fn search_in(&self, text: &str) -> Option<Search> {
        #[derive(Deserialize)]
        struct Raw {
            search: Option<toml::Value>,
        }
        let Raw { search } = toml::from_str(text).ok()?;
        let toml::Value::Table(table) = search? else {
            return None;
        };
        let group = |text: &str| crate::tool::clean(text, usize::MAX).to_lowercase();
        let group = table
            .get("group")
            .and_then(toml::Value::as_str)
            .map(group)
            .filter(|group| (1..=GROUP).contains(&group.chars().count()))
            .unwrap_or_else(|| self.short().to_lowercase().chars().take(GROUP).collect());
        let min = match table.get("min").and_then(toml::Value::as_integer) {
            Some(min) => usize::try_from(min).unwrap_or(0).max(1),
            None => MIN,
        };
        Some(Search { group, min })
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

/// `$XDG_RUNTIME_DIR/springchick/controls` (or `/tmp`), where every tool's
/// socket is.
pub fn socket_dir() -> PathBuf {
    sc_env::runtime_dir_or_tmp(std::env::var_os).join(DIR)
}

/// The manifests in `dirs`, by id; the first found of an id stands for it.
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
    found(&sc_env::data_dirs(std::env::var_os))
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
        let bare =
            Manifest::parse("id = \"org.example.mpd\"\nname = \"mpd\"\nsocket = \"mpd.sock\"\n");
        assert_eq!(bare.unwrap().icon_path(), None);
    }

    fn searching(table: &str) -> Option<Search> {
        let text = format!("id = \"no.azf.fjordxy.apps\"\nname = \"Apps\"\nsocket = \"fjordxy-apps.sock\"\n{table}");
        Manifest::parse(&text).unwrap().search
    }

    fn search(group: &str, min: usize) -> Option<Search> {
        Some(Search {
            group: group.into(),
            min,
        })
    }

    #[test]
    fn a_manifest_may_say_it_answers_searches() {
        assert_eq!(Manifest::parse(WIFI).unwrap().search, None);
        assert_eq!(
            searching("[search]\ngroup = \"install\"\nmin = 3\n"),
            search("install", 3)
        );
        assert_eq!(searching("[search]\n"), search("fjordxy-apps", MIN));
    }

    #[test]
    fn a_group_that_will_not_do_is_the_short_name() {
        for group in ["\"\"", "\"abcdefghijklmnopq\"", "3", "\"\\u0007\""] {
            let table = format!("[search]\ngroup = {group}\n");
            assert_eq!(searching(&table), search("fjordxy-apps", MIN), "{group}");
        }
        let table = format!("[search]\ngroup = \"{}\"\n", "a".repeat(16));
        assert_eq!(searching(&table), search(&"a".repeat(16), MIN));
    }

    #[test]
    fn a_group_is_lowercase_and_has_no_control_characters() {
        assert_eq!(
            searching("[search]\ngroup = \"In\\tSt\\u0007all\"\n"),
            search("install", MIN)
        );
    }

    #[test]
    fn a_shortest_query_is_a_whole_number_of_at_least_one() {
        assert_eq!(searching("[search]\nmin = 0\n"), search("fjordxy-apps", 1));
        assert_eq!(searching("[search]\nmin = -4\n"), search("fjordxy-apps", 1));
        assert_eq!(
            searching("[search]\nmin = \"two\"\n"),
            search("fjordxy-apps", 2)
        );
        assert_eq!(searching("[search]\nmin = 1\n"), search("fjordxy-apps", 1));
    }

    #[test]
    fn a_search_that_is_not_a_table_leaves_a_plain_drawer() {
        let text = |value: &str| {
            format!(
                "search = {value}\nid = \"no.azf.apps\"\nname = \"Apps\"\nsocket = \"apps.sock\"\n"
            )
        };
        for value in ["\"yes\"", "3", "true", "[1]"] {
            assert_eq!(
                Manifest::parse(&text(value)).unwrap().search,
                None,
                "{value}"
            );
        }
    }

    #[test]
    fn keys_a_search_does_not_know_are_ignored() {
        assert_eq!(
            searching("[search]\ngroup = \"install\"\nkeyword = \"x\"\nalways = true\n"),
            search("install", MIN)
        );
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
