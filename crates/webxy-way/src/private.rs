use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub enum Found {
    Ours,
    Tighten,
    Refuse(&'static str),
}

pub fn judge(is_dir: bool, owner: u32, me: u32, mode: u32) -> Found {
    if !is_dir {
        return Found::Refuse("is not a folder");
    }
    if owner != me {
        return Found::Refuse("belongs to another user");
    }
    match mode & 0o7777 {
        0o700 => Found::Ours,
        mode if mode & 0o022 == 0 => Found::Tighten,
        _ => Found::Refuse("is open to other users"),
    }
}

pub fn place(runtime: Option<PathBuf>, temp: PathBuf, me: u32) -> PathBuf {
    match runtime.filter(|dir| dir.is_absolute()) {
        Some(dir) => dir.join("webxy"),
        None => temp.join(format!("webxy-{me}")),
    }
}

fn me() -> io::Result<u32> {
    fs::metadata("/proc/self").map(|meta| meta.uid())
}

pub fn claim(dir: &Path) -> Result<(), String> {
    let fail = |why: &dyn std::fmt::Display| format!("{}: {why}", dir.display());
    match fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(fail(&err)),
    }
    let meta = fs::symlink_metadata(dir).map_err(|e| fail(&e))?;
    let me = me().map_err(|e| format!("/proc/self: {e}"))?;
    match judge(meta.is_dir(), meta.uid(), me, meta.mode()) {
        Found::Ours => Ok(()),
        Found::Tighten => {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).map_err(|e| fail(&e))
        }
        Found::Refuse(why) => Err(format!(
            "{} {why}; webxy keeps site storage there, so it will not use it",
            dir.display()
        )),
    }
}

pub fn runtime_dir() -> Result<PathBuf, String> {
    let me = me().map_err(|e| format!("/proc/self: {e}"))?;
    let dir = place(
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        std::env::temp_dir(),
        me,
    );
    claim(&dir)?;
    Ok(dir)
}

/// Where a host has the site storage it took: on disk, so that it is there to
/// put back after the machine was restarted.
pub fn storage_dir() -> Result<PathBuf, String> {
    let state = webxy_state::dir();
    fs::create_dir_all(&state).map_err(|e| format!("{}: {e}", state.display()))?;
    let dir = state.join("taken");
    claim(&dir)?;
    Ok(dir)
}

pub fn dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)
}

pub fn create(path: &Path) -> io::Result<fs::File> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

pub fn append(path: &Path, most: u64) -> io::Result<fs::File> {
    let file = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)?;
    if file.metadata()?.len() > most {
        file.set_len(0)?;
    }
    Ok(file)
}

pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    create(path)?.write_all(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_folder_of_this_user_alone_is_used() {
        assert_eq!(judge(true, 1000, 1000, 0o40700), Found::Ours);
        assert_eq!(judge(true, 1000, 1000, 0o40755), Found::Tighten);
        assert!(matches!(judge(true, 1000, 1000, 0o40777), Found::Refuse(_)));
        assert!(matches!(judge(true, 1000, 1000, 0o40770), Found::Refuse(_)));
        assert!(matches!(judge(true, 1001, 1000, 0o40700), Found::Refuse(_)));
        assert!(matches!(
            judge(false, 1000, 1000, 0o120777),
            Found::Refuse(_)
        ));
    }

    #[test]
    fn without_a_runtime_folder_the_place_is_named_for_the_user() {
        let temp = PathBuf::from("/tmp");
        assert_eq!(
            place(Some("/run/user/1000".into()), temp.clone(), 1000),
            PathBuf::from("/run/user/1000/webxy")
        );
        assert_eq!(
            place(None, temp.clone(), 1000),
            PathBuf::from("/tmp/webxy-1000")
        );
        assert_eq!(
            place(Some("relative".into()), temp, 1000),
            PathBuf::from("/tmp/webxy-1000")
        );
    }

    #[test]
    fn a_claimed_folder_is_private_and_a_planted_link_is_not_followed() {
        let base = std::env::temp_dir().join(format!("webxy-private-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        claim(&base).unwrap();
        let mode = |path: &Path| fs::symlink_metadata(path).unwrap().mode() & 0o7777;
        assert_eq!(mode(&base), 0o700);

        let loose = base.join("loose");
        fs::create_dir(&loose).unwrap();
        fs::set_permissions(&loose, fs::Permissions::from_mode(0o755)).unwrap();
        claim(&loose).unwrap();
        assert_eq!(mode(&loose), 0o700);
        fs::set_permissions(&loose, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(claim(&loose).is_err());

        let link = base.join("link");
        std::os::unix::fs::symlink(&loose, &link).unwrap();
        assert!(claim(&link).is_err());

        let target = base.join("target");
        fs::write(&target, b"theirs").unwrap();
        let file = base.join("file");
        std::os::unix::fs::symlink(&target, &file).unwrap();
        write(&file, b"ours").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"theirs");
        assert_eq!(fs::read(&file).unwrap(), b"ours");
        assert_eq!(mode(&file), 0o600);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_log_is_private_and_one_over_its_limit_is_started_over() {
        let base = std::env::temp_dir().join(format!("webxy-private-log-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        claim(&base).unwrap();
        let log = base.join("log");
        for line in [b"one\n", b"two\n"] {
            append(&log, 7).unwrap().write_all(line).unwrap();
        }
        let mode = fs::symlink_metadata(&log).unwrap().mode() & 0o7777;
        assert_eq!(mode, 0o600);
        assert_eq!(fs::read(&log).unwrap(), b"one\ntwo\n");
        append(&log, 7).unwrap().write_all(b"three\n").unwrap();
        assert_eq!(fs::read(&log).unwrap(), b"three\n");
        fs::remove_dir_all(&base).unwrap();
    }
}
