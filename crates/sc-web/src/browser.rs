//! The browser a web block is shown in: one LibreWolf process per block,
//! each with a profile of its own that hides the browser's chrome
//! ([`files`]), so the shell's band is the window's only chrome.
//!
//! Not `--kiosk`: it asks for the whole screen, which a web block's window
//! is not given, and LibreWolf 162 refused it stops painting once its
//! window has lost the focus and has it back.

use std::path::{Path, PathBuf};

pub const BROWSER: &str = "librewolf";

const BLOCK: &str = "block:";
const APP: &str = "web-";

/// A block's id without its kind, when it is safe as a file name.
fn uuid(block: &str) -> Option<&str> {
    let id = block.strip_prefix(BLOCK)?;
    let safe = |c: char| c.is_ascii_alphanumeric() || c == '-';
    (!id.is_empty() && id.chars().all(safe)).then_some(id)
}

/// What the block's window is a window of: its launch is named this, and
/// so is its scope.
pub fn app_id(block: &str) -> Option<String> {
    uuid(block).map(|id| format!("{APP}{id}"))
}

/// The block an [`app_id`] names.
pub fn block_of(app_id: &str) -> Option<String> {
    let id = app_id.strip_prefix(APP)?;
    let block = format!("{BLOCK}{id}");
    uuid(&block).is_some().then_some(block)
}

/// The block's own profile under the state directory, so that no two web
/// blocks share storage.
pub fn profile(state_home: &Path, block: &str) -> Option<PathBuf> {
    Some(state_home.join("springchick/web").join(uuid(block)?))
}

/// Lets the profile's stylesheet apply, and keeps a fresh profile from
/// opening anything but the page asked for.
const USER_JS: &str = r#"user_pref("toolkit.legacyUserProfileCustomizations.stylesheets", true);
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("browser.aboutwelcome.enabled", false);
user_pref("browser.startup.homepage_override.mstone", "ignore");
user_pref("browser.sessionstore.resume_from_crash", false);
user_pref("browser.tabs.warnOnClose", false);
"#;

/// No tabs, toolbar or menu bar, and no width the window won't go under.
const USER_CHROME: &str = "#navigator-toolbox { visibility: collapse !important; }
:root { min-width: 0 !important; }
";

/// The files a profile holds before its browser starts, each with what
/// it says.
pub fn files(profile: &Path) -> [(PathBuf, &'static str); 2] {
    [
        (profile.join("user.js"), USER_JS),
        (profile.join("chrome/userChrome.css"), USER_CHROME),
    ]
}

/// How long a browser may take to show its first window: a new profile
/// is slow to start.
pub const PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);

/// Whether a launch started `age` ago is given up on, when it is a web
/// block's (`web`); `None` for any other, which has its own rule.
pub fn over(web: bool, age: std::time::Duration, failed: bool) -> Option<bool> {
    web.then_some(failed || age >= PATIENCE)
}

pub fn command(profile: &Path, url: &str) -> Vec<String> {
    let profile = profile.to_string_lossy();
    [BROWSER, "--new-instance", "--profile", &profile, url]
        .map(str::to_owned)
        .to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: &str = "block:01a29601-1579-7de5-8239-becea79613f3";

    #[test]
    fn a_block_s_window_is_named_after_it_and_names_it_back() {
        let id = app_id(BLOCK).unwrap();
        assert_eq!(id, "web-01a29601-1579-7de5-8239-becea79613f3");
        assert_eq!(block_of(&id).as_deref(), Some(BLOCK));
        assert_eq!(block_of("librewolf"), None);
        assert_eq!(block_of("web-"), None);
    }

    #[test]
    fn each_block_has_a_profile_of_its_own() {
        let home = Path::new("/home/me/.local/state");
        assert_eq!(
            profile(home, BLOCK).unwrap(),
            home.join("springchick/web/01a29601-1579-7de5-8239-becea79613f3")
        );
    }

    #[test]
    fn an_id_that_is_no_file_name_has_no_profile() {
        let home = Path::new("/state");
        assert_eq!(profile(home, "block:../../etc"), None);
        assert_eq!(profile(home, "block:"), None);
        assert_eq!(profile(home, "session:01a2"), None);
        assert_eq!(app_id("block:a b"), None);
    }

    #[test]
    fn a_profile_hides_the_browser_s_own_chrome() {
        let [(prefs, js), (sheet, css)] = files(Path::new("/state/web/01a2"));
        assert_eq!(prefs, Path::new("/state/web/01a2/user.js"));
        assert!(js.contains("legacyUserProfileCustomizations.stylesheets\", true"));
        assert_eq!(sheet, Path::new("/state/web/01a2/chrome/userChrome.css"));
        assert!(css.starts_with("#navigator-toolbox"));
    }

    #[test]
    fn a_browser_is_waited_for_longer_than_an_app() {
        let secs = std::time::Duration::from_secs;
        assert_eq!(over(true, secs(20), false), Some(false));
        assert_eq!(over(true, secs(20), true), Some(true));
        assert_eq!(over(true, PATIENCE, false), Some(true));
        assert_eq!(over(false, PATIENCE, true), None);
    }

    #[test]
    fn the_browser_runs_alone_on_the_profile() {
        let words = command(Path::new("/state/web/01a2"), "http://localhost:4000");
        assert_eq!(
            words.join(" "),
            "librewolf --new-instance --profile /state/web/01a2 http://localhost:4000"
        );
    }
}
