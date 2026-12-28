//! Starts the Passwords window, on a connection of the agent's own.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::Duration;

use dbus::arg::{RefArg, Variant};
use dbus::blocking::Connection;
use webxy_vault::pwdxy::{Opens, NO_CODE};

const TOKEN: &str = "XDG_ACTIVATION_TOKEN";
const LONGEST: usize = 256;

/// The environment is the agent's: whoever could write that has the agent
/// already. Nothing in it comes from who asks but the token.
fn command(agent: &Path, asked: &Opens) -> Command {
    let mut window = Command::new(agent.with_file_name("pwdxy-window"));
    window.arg("--connected");
    if asked.touch {
        window.arg("--touch");
    }
    for own in [TOKEN, "DESKTOP_STARTUP_ID", "REX_BLOCK"] {
        window.env_remove(own);
    }
    window.envs(NO_CODE);
    let fits = |t: &&String| t.len() <= LONGEST && t.chars().all(|c| c.is_ascii_graphic());
    if let Some(token) = asked.token.as_ref().filter(fits) {
        window.env(TOKEN, token);
    }
    window
}

/// Out of the agent's own cgroup, or it would end with the agent. By its name
/// springchick thaws one that it left frozen.
fn scope(pid: u32) -> Result<(), dbus::Error> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let name = format!(
        "springchick-{}-{count}-pwdxy-window.scope",
        std::process::id()
    );
    type Properties = Vec<(&'static str, Variant<Box<dyn RefArg>>)>;
    let properties: Properties = vec![
        ("PIDs", Variant(Box::new(vec![pid]))),
        ("Slice", Variant(Box::new("app.slice".to_owned()))),
        (
            "CollectMode",
            Variant(Box::new("inactive-or-failed".to_owned())),
        ),
    ];
    let others: Vec<(&str, Properties)> = Vec::new();
    let bus = Connection::new_session()?;
    let to = "org.freedesktop.systemd1";
    let systemd = bus.with_proxy(to, "/org/freedesktop/systemd1", Duration::from_secs(5));
    let (_,): (dbus::Path,) = systemd.method_call(
        "org.freedesktop.systemd1.Manager",
        "StartTransientUnit",
        (name, "fail", properties, others),
    )?;
    Ok(())
}

pub fn start(agent: &Path, asked: &Opens) -> io::Result<UnixStream> {
    let (ours, its) = UnixStream::pair()?;
    let mut child = command(agent, asked)
        .stdin(Stdio::from(OwnedFd::from(its)))
        .process_group(0)
        .spawn()?;
    thread::spawn(move || {
        if let Err(why) = scope(child.id()) {
            eprintln!("webxy-vaultd: the window has no scope of its own: {why}");
        }
        child.wait()
    });
    Ok(ours)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(token: &str) -> Option<String> {
        let asked = Opens {
            token: Some(token.into()),
            touch: true,
        };
        let window = command(Path::new("/a/bin/webxy-vaultd"), &asked);
        assert_eq!(window.get_program(), "/a/bin/pwdxy-window");
        assert!(window.get_args().eq(["--connected", "--touch"]));
        let set = window.get_envs().filter_map(|(name, to)| Some((name, to?)));
        let mut set = set.filter(|(name, _)| NO_CODE.iter().all(|(code, _)| name != code));
        let (name, token) = set.next()?;
        assert_eq!((name.to_str(), set.next()), (Some(TOKEN), None));
        Some(token.to_string_lossy().into_owned())
    }

    #[test]
    fn a_window_takes_no_code_from_the_user_s_folders() {
        let window = command(Path::new("/a/bin/webxy-vaultd"), &Opens::default());
        for (name, is) in NO_CODE {
            let set = (name.as_ref(), Some(is.as_ref()));
            assert!(window.get_envs().any(|own| own == set), "{name}");
        }
    }

    #[test]
    fn who_asks_for_a_window_gives_it_a_token_and_nothing_else() {
        assert_eq!(token("aB3").as_deref(), Some("aB3"));
        for odd in ["a b", "a\nb", "a\0", "\u{e6}", &"x".repeat(300)] {
            assert_eq!(token(odd), None, "{odd:?}");
        }
    }
}
