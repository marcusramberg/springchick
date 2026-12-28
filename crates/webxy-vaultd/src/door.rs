use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::de::DeserializeOwned;
use webxy_vault::wire::LONGEST;

use crate::asker;

/// Each and what nixpkgs' `wrapProgram` renames it to.
const WEBXY: [&str; 2] = ["webxy", ".webxy-wrapped"];
const TERMINAL: [&str; 2] = ["pwdxy", ".pwdxy-wrapped"];
const WINDOW: [&str; 2] = ["pwdxy-window", ".pwdxy-window-wrapped"];
const SHELL: [&str; 2] = ["springchick", ".springchick-wrapped"];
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

#[derive(Debug, PartialEq, Eq)]
pub enum Caller {
    Webxy,
    /// And what started it.
    Terminal(String),
    /// It only asks for the agent to start one: whoever started this one
    /// could have put code of their own into it.
    Window,
}

fn caller(exe: &Path, agent: &Path, by: impl FnOnce() -> String) -> Option<Caller> {
    if is_client(exe, agent, &WEBXY) {
        return Some(Caller::Webxy);
    }
    if is_client(exe, agent, &TERMINAL) {
        return Some(Caller::Terminal(by()));
    }
    is_client(exe, agent, &WINDOW).then_some(Caller::Window)
}

fn exe_of(stream: &UnixStream) -> io::Result<(u32, PathBuf)> {
    let peer = rustix::net::sockopt::socket_peercred(stream)?;
    if peer.uid.as_raw() != me()? {
        return Err(io::Error::other("another user"));
    }
    let pid = peer.pid.as_raw_nonzero();
    Ok((
        pid.get().unsigned_abs(),
        fs::read_link(format!("/proc/{pid}/exe"))?,
    ))
}

pub fn bounded(stream: &UnixStream) -> Result<(), String> {
    stream
        .set_write_timeout(Some(WRITE))
        .map_err(|e| e.to_string())
}

pub fn admit(stream: &UnixStream, agent: &Path) -> Result<Caller, String> {
    let (pid, exe) = exe_of(stream).map_err(|e| e.to_string())?;
    let caller = caller(&exe, agent, || asker::of(pid)).ok_or_else(|| {
        let exe = exe.display();
        format!("{exe} is not the webxy, pwdxy or pwdxy-window beside this agent")
    })?;
    bounded(stream).map(|()| caller)
}

pub fn admit_shell(stream: &UnixStream, agent: &Path) -> Result<(), String> {
    let (_, exe) = exe_of(stream).map_err(|e| e.to_string())?;
    if !is_client(&exe, agent, &SHELL) {
        let exe = exe.display();
        return Err(format!("{exe} is not the springchick beside this agent"));
    }
    bounded(stream)
}

pub fn hear<S: DeserializeOwned>(stream: UnixStream, mut each: impl FnMut(S)) {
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

    use serde_json::Value;

    use super::*;

    #[test]
    fn a_line_that_never_ends_is_given_up() {
        let (mut to, from) = UnixStream::pair().unwrap();
        let (ended, ends) = mpsc::channel();
        thread::spawn(move || {
            hear(from, |_: Value| panic!("it read one"));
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

    #[test]
    fn a_caller_is_known_by_its_program_and_no_caller_has_the_window_s_freedom() {
        let agent = Path::new("/nix/store/a/bin/webxy-vaultd");
        let who = |exe: &str| caller(Path::new(exe), agent, || "fish".into());
        let terminal = Some(Caller::Terminal("fish".into()));
        assert_eq!(who("/nix/store/a/bin/pwdxy"), terminal);
        assert_eq!(who("/nix/store/a/bin/pwdxy-window"), Some(Caller::Window));
        let wrapped = who("/nix/store/a/bin/.pwdxy-window-wrapped");
        assert_eq!(wrapped, Some(Caller::Window));
        assert_eq!(who("/nix/store/b/bin/pwdxy-window"), None);
        assert_eq!(who("/nix/store/a/bin/webxy"), Some(Caller::Webxy));
    }
}
