use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use webxy_vault::wire::{Said, LONGEST};

/// Each and what nixpkgs' `wrapProgram` renames it to.
pub const WEBXY: [&str; 2] = ["webxy", ".webxy-wrapped"];
pub const SHELL: [&str; 2] = ["springchick", ".springchick-wrapped"];
const WRITE: Duration = Duration::from_secs(2);

fn is_client(exe: &Path, agent: &Path, names: &[&str]) -> bool {
    exe.parent().is_some()
        && exe.parent() == agent.parent()
        && names
            .iter()
            .any(|name| exe.file_name() == Some(name.as_ref()))
}

fn me() -> io::Result<u32> {
    Ok(fs::metadata("/proc/self")?.uid())
}

pub fn listen(runtime: &Path) -> Result<UnixListener, String> {
    let dir = runtime.join("webxy");
    let fail = |path: &Path, why: &dyn std::fmt::Display| format!("{}: {why}", path.display());
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Err(why) if why.kind() != io::ErrorKind::AlreadyExists => return Err(fail(&dir, &why)),
        _ => {}
    }
    let meta = fs::symlink_metadata(&dir).map_err(|e| fail(&dir, &e))?;
    let mine = me().map_err(|e| format!("/proc/self: {e}"))?;
    if !meta.is_dir() || meta.uid() != mine || meta.mode() & 0o077 != 0 {
        return Err(fail(&dir, &"is not a folder of this user's alone"));
    }
    let path = webxy_vault::socket(&dir);
    if UnixStream::connect(&path).is_ok() {
        return Err(fail(&path, &"another webxy-vaultd is running"));
    }
    match fs::remove_file(&path) {
        Err(why) if why.kind() != io::ErrorKind::NotFound => return Err(fail(&path, &why)),
        _ => {}
    }
    UnixListener::bind(&path).map_err(|e| fail(&path, &e))
}

fn exe_of(stream: &UnixStream) -> io::Result<PathBuf> {
    let peer = rustix::net::sockopt::socket_peercred(stream)?;
    if peer.uid.as_raw() != me()? {
        return Err(io::Error::other("another user"));
    }
    fs::read_link(format!("/proc/{}/exe", peer.pid.as_raw_nonzero()))
}

pub fn admit(stream: &UnixStream, agent: &Path, names: &[&str]) -> Result<(), String> {
    let exe = exe_of(stream).map_err(|e| e.to_string())?;
    if !is_client(&exe, agent, names) {
        return Err(format!(
            "{} is not the {} beside this agent",
            exe.display(),
            names[0]
        ));
    }
    stream
        .set_write_timeout(Some(WRITE))
        .map_err(|e| e.to_string())
}

pub fn hear(stream: UnixStream, mut each: impl FnMut(Said)) {
    let mut from = BufReader::new(stream);
    loop {
        let mut line = String::new();
        match from.by_ref().take(LONGEST as u64).read_line(&mut line) {
            Ok(1..) if line.ends_with('\n') => {}
            _ => return,
        }
        let Ok(said) = serde_json::from_str(&line) else {
            return;
        };
        each(said);
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::mpsc;
    use std::thread;

    use super::*;

    #[test]
    fn a_line_that_never_ends_is_given_up() {
        let (mut to, from) = UnixStream::pair().unwrap();
        let (ended, ends) = mpsc::channel();
        thread::spawn(move || {
            hear(from, |_| panic!("it read one"));
            ended.send(()).unwrap();
        });
        let _ = to.write_all(&vec![b' '; LONGEST + 1]);
        assert_eq!(ends.recv_timeout(Duration::from_secs(10)), Ok(()));
    }

    #[test]
    fn only_the_webxy_installed_beside_the_agent_may_ask() {
        let agent = Path::new("/nix/store/a/bin/webxy-vaultd");
        let may = |exe: &str| is_client(Path::new(exe), agent, &WEBXY);
        assert!(may("/nix/store/a/bin/webxy"));
        assert!(may("/nix/store/a/bin/.webxy-wrapped"));
        assert!(!may("/nix/store/b/bin/webxy"));
        assert!(!may("/nix/store/a/bin/webxy (deleted)"));
        assert!(!may("/nix/store/a/bin/webxy-proxy"));
        assert!(!may("/home/fox/webxy"));
        assert!(!may("/nix/store/a/bin/springchick"));
    }
}
