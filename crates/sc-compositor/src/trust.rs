//! Which clients may see the privileged globals: wlr-output-management,
//! for now. A client is trusted unless it is sandboxed. springchick offers
//! no `security-context-v1`, so a Flatpak or snap app connects straight to
//! the socket like anything else; what gives it away is where its process
//! lives. Only the compositor's own user can reach the socket at all.

use std::os::fd::AsFd;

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
pub fn trusted(stream: &impl AsFd) -> bool {
    let Ok(cred) = rustix::net::sockopt::socket_peercred(stream) else {
        return false;
    };
    let pid = cred.pid.as_raw_nonzero().get();
    let Ok(cgroup) = std::fs::read_to_string(format!("/proc/{pid}/cgroup")) else {
        return false;
    };
    let flatpak_info = std::path::Path::new(&format!("/proc/{pid}/root/.flatpak-info")).exists();
    !sandboxed(&cgroup, flatpak_info)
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
    fn our_own_process_is_trusted() {
        let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
        // Unless the tests themselves run in a sandbox.
        let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        if !sandboxed(&cgroup, std::path::Path::new("/.flatpak-info").exists()) {
            assert!(trusted(&a));
        }
    }
}
