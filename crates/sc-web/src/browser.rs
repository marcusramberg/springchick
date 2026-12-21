//! The browser a web block is shown in: one LibreWolf process per block,
//! each with a profile of its own, in kiosk mode.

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

pub fn command(profile: &Path, url: &str) -> Vec<String> {
    let profile = profile.to_string_lossy();
    [
        BROWSER,
        "--new-instance",
        "--profile",
        &profile,
        "--kiosk",
        url,
    ]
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
    fn the_browser_runs_alone_on_the_profile_in_kiosk_mode() {
        let words = command(Path::new("/state/web/01a2"), "http://localhost:4000");
        assert_eq!(
            words.join(" "),
            "librewolf --new-instance --profile /state/web/01a2 --kiosk http://localhost:4000"
        );
    }
}
