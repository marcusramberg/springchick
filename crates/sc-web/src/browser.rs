use std::path::{Path, PathBuf};

pub const BROWSER: &str = "librewolf";

const BLOCK: &str = "block:";
const APP: &str = "web-";

fn uuid(block: &str) -> Option<&str> {
    let id = block.strip_prefix(BLOCK)?;
    let safe = |c: char| c.is_ascii_alphanumeric() || c == '-';
    (!id.is_empty() && id.chars().all(safe)).then_some(id)
}

pub fn app_id(block: &str) -> Option<String> {
    uuid(block).map(|id| format!("{APP}{id}"))
}

pub fn block_of(app_id: &str) -> Option<String> {
    let id = app_id.strip_prefix(APP)?;
    let block = format!("{BLOCK}{id}");
    uuid(&block).is_some().then_some(block)
}

pub fn profile(state_home: &Path, block: &str) -> Option<PathBuf> {
    Some(state_home.join("springchick/web").join(uuid(block)?))
}

const USER_JS: &str = r#"user_pref("toolkit.legacyUserProfileCustomizations.stylesheets", true);
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("browser.aboutwelcome.enabled", false);
user_pref("browser.startup.homepage_override.mstone", "ignore");
user_pref("browser.sessionstore.resume_from_crash", false);
user_pref("browser.tabs.warnOnClose", false);
"#;

const USER_CHROME: &str = "#navigator-toolbox { visibility: collapse !important; }
:root { min-width: 0 !important; }
";

pub fn files(profile: &Path) -> [(PathBuf, &'static str); 2] {
    [
        (profile.join("user.js"), USER_JS),
        (profile.join("chrome/userChrome.css"), USER_CHROME),
    ]
}

pub const PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);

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
    }

    #[test]
    fn a_launch_that_is_not_a_web_block_s_is_left_to_the_other_rules() {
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
