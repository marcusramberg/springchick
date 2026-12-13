//! Which clients may see the privileged globals: wlr-output-management,
//! for now. A client is trusted unless it is sandboxed. springchick offers
//! no `security-context-v1`, so a Flatpak or snap app connects straight to
//! the socket like anything else; what gives it away is where its process
//! lives. Only the compositor's own user can reach the socket at all.

use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};

/// Whether the process `pid` runs in a sandbox, from its cgroup and whether
/// Flatpak's marker file is in its root.
pub fn sandboxed(cgroup: &str, flatpak_info: bool) -> bool {
    flatpak_info
        || cgroup.lines().any(|line| {
            let path = line.rsplit(':').next().unwrap_or("");
            path.split('/')
                .any(|part| part.starts_with("app-flatpak-") || part.starts_with("snap."))
        })
}

/// A client on `stream` is trusted: its peer is a process we can see, and
/// not one in a sandbox. Anything that can't be told is not trusted.
///
/// The peer is held by a pidfd (`SO_PEERPIDFD`, Linux 6.5) while its
/// `/proc` entries are read, and must still be the same process after, so
/// a pid reused in between can't lend its cgroup. An older kernel has only
/// the pid the peer connected with.
pub fn trusted(stream: &impl AsFd) -> bool {
    match peer_pidfd(stream) {
        Ok(pidfd) => {
            let Some(pid) = pid_of(&pidfd) else {
                return false;
            };
            let verdict = judge(pid);
            verdict && pid_of(&pidfd) == Some(pid)
        }
        // Only a kernel without pidfds for peers gets the bare pid. Any
        // other failure, a peer gone already among them, is untrusted.
        Err(errno) if no_pidfds(errno) => match rustix::net::sockopt::socket_peercred(stream) {
            Ok(cred) => judge(cred.pid.as_raw_nonzero().get()),
            Err(_) => false,
        },
        Err(_) => false,
    }
}

/// Whether `getsockopt(SO_PEERPIDFD)` failed with `errno` because the
/// kernel doesn't have it.
fn no_pidfds(errno: i32) -> bool {
    errno == libc::ENOPROTOOPT
}

/// Whether the process `pid` is unsandboxed. A marker file that can't be
/// looked for counts as there.
fn judge(pid: i32) -> bool {
    let Ok(cgroup) = std::fs::read_to_string(format!("/proc/{pid}/cgroup")) else {
        return false;
    };
    let marker = std::path::PathBuf::from(format!("/proc/{pid}/root/.flatpak-info"));
    let flatpak_info = marker.try_exists().unwrap_or(true);
    !sandboxed(&cgroup, flatpak_info)
}

/// A pidfd for the peer of `stream`, or the errno of why not.
fn peer_pidfd(stream: &impl AsFd) -> Result<OwnedFd, i32> {
    let mut fd: libc::c_int = -1;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: `fd` and `len` are valid for the kernel to write an int to,
    // and the socket outlives the call.
    let got = unsafe {
        libc::getsockopt(
            stream.as_fd().as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERPIDFD,
            (&mut fd as *mut libc::c_int).cast(),
            &mut len,
        )
    };
    if got != 0 || fd < 0 {
        let errno = std::io::Error::last_os_error().raw_os_error();
        return Err(errno.unwrap_or(libc::EINVAL));
    }
    // SAFETY: on success the kernel handed us this new descriptor to own.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// The pid a pidfd stands for, while that process lives.
fn pid_of(pidfd: &OwnedFd) -> Option<i32> {
    let fdinfo =
        std::fs::read_to_string(format!("/proc/self/fdinfo/{}", pidfd.as_raw_fd())).ok()?;
    fdinfo_pid(&fdinfo)
}

/// The `Pid:` of a pidfd's fdinfo: -1 once the process has gone.
fn fdinfo_pid(fdinfo: &str) -> Option<i32> {
    let pid = fdinfo.lines().find_map(|l| l.strip_prefix("Pid:"))?;
    pid.trim().parse().ok().filter(|pid| *pid > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flatpak_or_snap_app_is_sandboxed() {
        let flatpak = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-flatpak-org.gnome.Maps-4242.scope\n";
        assert!(sandboxed(flatpak, false));
        let snap = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/snap.firefox.firefox-1234.scope\n";
        assert!(sandboxed(snap, false));
        // Flatpak's marker file says so whatever the cgroup.
        assert!(sandboxed("0::/\n", true));
    }

    #[test]
    fn the_tools_and_apps_springchick_starts_are_not() {
        let tool = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/sc-controls-displays.service\n";
        assert!(!sandboxed(tool, false));
        let launched = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-springchick-org.gnome.Console-77.scope\n";
        assert!(!sandboxed(launched, false));
        // cgroup v1 lines too.
        assert!(!sandboxed(
            "12:pids:/user.slice\n1:name=systemd:/user.slice\n",
            false
        ));
    }

    #[test]
    fn a_pidfd_s_process_is_known_while_it_lives() {
        assert_eq!(
            fdinfo_pid("pos:\t0\nflags:\t02000002\nPid:\t4242\n"),
            Some(4242)
        );
        assert_eq!(fdinfo_pid("pos:\t0\nPid:\t-1\n"), None);
        assert_eq!(fdinfo_pid("pos:\t0\n"), None);
    }

    #[test]
    fn only_a_kernel_without_peer_pidfds_falls_back_to_the_pid() {
        assert!(no_pidfds(libc::ENOPROTOOPT));
        // A peer that has exited, or anything else: untrusted, not a pid
        // that may belong to someone else by now.
        for errno in [libc::ESRCH, libc::EINVAL, libc::ENOTCONN, libc::EBADF] {
            assert!(!no_pidfds(errno), "{errno}");
        }
    }

    #[test]
    fn our_own_process_is_trusted() {
        let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
        // Unless the tests themselves run in a sandbox.
        let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        if !sandboxed(&cgroup, std::path::Path::new("/.flatpak-info").exists()) {
            assert!(trusted(&a));
        }
    }
}
