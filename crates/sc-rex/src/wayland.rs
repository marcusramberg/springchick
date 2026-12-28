//! The block of an app's window. The server is told which app it is and on
//! which machine, and never what the window shows. `share/wayland.lua` is
//! the server's half.

use serde_json::{json, Value};

use crate::proto::wayland::WINDOW;

/// What the server takes; a longer one is `bad_request`, as is one with a
/// control character.
const LABEL_MOST: usize = 128;

/// One run of a desktop, on one machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Desktop {
    host: String,
    run: String,
}

impl Desktop {
    /// This one; each call is another run.
    pub fn here() -> Desktop {
        let read = |path| std::fs::read_to_string(path).unwrap_or_default();
        let line = |path| read(path).trim().to_owned();
        Desktop {
            host: line("/proc/sys/kernel/hostname"),
            run: line("/proc/sys/kernel/random/uuid"),
        }
    }

    /// What `ask` goes by on a server that other desktops ask too.
    pub fn key(&self, ask: u64) -> String {
        format!("{}/{ask}", self.run)
    }

    /// The block for a window called `title` of `app`, whose desktop entry,
    /// if it has one, calls it `name`.
    pub fn block(&self, app: &str, name: Option<&str>, title: &str) -> Value {
        let mut options = json!({"host": self.host});
        for (key, value) in [("app", Some(app)), ("name", name)] {
            if let Some(value) = value.filter(|value| !value.is_empty()) {
                options[key] = json!(value);
            }
        }
        json!({"flavor": WINDOW, "label": label(title, app), "options": options})
    }
}

/// What an app's block says of its window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub app: String,
    /// What the app's desktop entry calls it, if it has one to open it from.
    pub name: Option<String>,
    /// Whether some desktop has the window. The plugin does not say in a
    /// server that has run since before it did.
    pub shown: Option<bool>,
}

impl Place {
    pub fn of(about: &Value) -> Place {
        Place {
            app: about["app"].as_str().unwrap_or_default().to_owned(),
            name: about["name"].as_str().map(str::to_owned),
            shown: about["shown"].as_bool(),
        }
    }
}

/// What the block of a window of `app` called `title` is called.
pub fn label(title: &str, app: &str) -> String {
    let line = |text: &str| -> String {
        let text = text.replace(char::is_control, " ");
        let cut: String = text.trim().chars().take(LABEL_MOST).collect();
        cut.trim_end().to_owned()
    };
    Some(line(title))
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| line(app))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fox() -> Desktop {
        Desktop {
            host: "fox".into(),
            run: "1".into(),
        }
    }

    #[test]
    fn a_window_s_block_says_its_app_what_that_is_called_and_its_machine() {
        let block = fox().block("org.gnome.Maps", Some("Maps"), "Oslo");
        let options = json!({"app": "org.gnome.Maps", "name": "Maps", "host": "fox"});
        assert_eq!(
            block,
            json!({"flavor": "org.fjordxy.wayland.window", "label": "Oslo", "options": options})
        );
    }

    #[test]
    fn a_program_with_no_desktop_entry_has_no_name_to_open_it_by() {
        let options = |app| fox().block(app, None, "x")["options"].clone();
        assert_eq!(options("xeyes"), json!({"app": "xeyes", "host": "fox"}));
        assert_eq!(options(""), json!({"host": "fox"}));
    }

    #[test]
    fn whether_a_window_is_there_is_not_guessed_when_its_block_does_not_say() {
        let shown = |about: Value| Place::of(&about).shown;
        assert_eq!(shown(json!({"app": "maps", "shown": true})), Some(true));
        assert_eq!(shown(json!({"app": "maps", "shown": false})), Some(false));
        assert_eq!(shown(json!({"app": "maps"})), None);
    }

    #[test]
    fn each_ask_of_each_desktop_has_a_key_of_its_own_that_the_server_takes() {
        let (here, again) = (Desktop::here(), Desktop::here());
        assert_ne!(here.key(7), here.key(8));
        assert_ne!(here.key(7), again.key(7));
        assert!((8..=128).contains(&here.key(u64::MAX).len()));
    }

    #[test]
    fn a_label_is_one_the_server_takes() {
        assert_eq!(label(" Oslo\n- Maps\t", "maps"), "Oslo - Maps");
        assert_eq!(label("å".repeat(200).as_str(), "maps").chars().count(), 128);
        assert_eq!(label("\u{7}", "maps"), "maps");
        assert_eq!(label("", "maps"), "maps");
    }
}
