# The vault's agent as the module sets it up: it starts with the session, finds
# its core and springchick's drawer, and turns strangers away. The Passwords
# window is a block among the others.
#
# Run:  nix build .#checks.x86_64-linux.vm-vault -L
{
  self,
  pkgs,
  rex,
}:

let
  inherit (import ./sessions-support.nix { inherit self pkgs rex; }) mkSessionsTest;
in
mkSessionsTest {
  name = "springchick-vault";

  extraMachineConfig = {
    programs.springchick.vault.enable = true;
    environment.systemPackages = [
      pkgs.keepassxc
      pkgs.socat
      pkgs.wl-clipboard
    ];
  };

  testScript = builtins.readFile ./vault.py + ''
    def refused(command: str) -> None:
        run = f"export XDG_RUNTIME_DIR={RUN}; {command}"
        machine.fail(f"runuser -l tester -c {shlex.quote(run)}")

    def turned_away() -> int:
        journal = machine.succeed("journalctl -b _SYSTEMD_USER_UNIT=webxy-vaultd.service")
        return journal.count("turned away")

    with subtest("it starts once there is a vault"):
        machine.fail(AGENT.format("is-active"))
        new_vault(machine, VAULT)
        new_login(machine, VAULT, "Bank", "one")
        machine.succeed(AGENT.format("start"))
        machine.wait_until_succeeds(f"test -S {RUN}/webxy/vault.sock", timeout=20)
        machine.succeed("pgrep -f '[w]ebxy-vault-core'")

    with subtest("strangers get no answer, and springchick is none"):
        asked = shlex.quote('{"fill":{"origin":"https://a.test"}}')
        for sock in ("webxy/vault.sock", "springchick/controls/vault.sock"):
            machine.succeed(f"test -S {RUN}/{sock}")
            said = tester(f"echo {asked} | timeout 5 socat -t3 - UNIX-CONNECT:{RUN}/{sock} || true")
            assert said == "", f"{sock} answered a stranger: {said}"
        assert turned_away() == 2
        desktop("run drawer:org.springchick.vault")
        for name in ("webxy-vaultd", "webxy-vault-core"):
            pid = machine.succeed(f"pgrep -o -f '[/]{name}'").strip()
            refused(f"head -c1 /proc/{pid}/environ")

    with subtest("a locked vault is asked for in the drawer, where nobody answers"):
        refused("timeout 3 pwdxy show Bank")
        assert turned_away() == 2
        # It stays, as someone may be in the middle of the password.
        desktop("key Escape")

    with subtest("the window opens it, and a password copied there is on the clipboard"):
        opened("Passwords", lambda: desktop("open pwdxy-window"))
        open_vault()
        desktop("key Return")
        paste = "WAYLAND_DISPLAY=springchick-0 timeout 5 wl-paste -n || true"
        wait("it is copied", lambda: tester(paste) == "redden")

    with subtest("a login's site is a page beside the window"):
        open_site("one")

    with subtest("the window is the agent's child, and outlives it"):
        pid = machine.succeed(WINDOW).strip()
        refused(f"head -c1 /proc/{pid}/environ")
        cgroup = machine.succeed(f"cat /proc/{pid}/cgroup")
        assert "pwdxy-window.scope" in cgroup, cgroup
        machine.succeed(AGENT.format("restart"))
        machine.wait_until_succeeds(f"test -S {RUN}/webxy/vault.sock", timeout=20)
        assert machine.succeed(WINDOW).strip() == pid

    with subtest("the agent ends with its core, and comes back"):
        machine.succeed("pkill -KILL -f '[/]webxy-vault-core'")
        machine.wait_until_succeeds("pgrep -f '[/]webxy-vault-core'", timeout=30)

    nothing_crashed()

    with subtest("a login that was saved is there after a power cut"):
        machine.wait_until_succeeds(f"test -S {RUN}/webxy/vault.sock", timeout=20)
        tester("pwdxy add Shop --generate > /tmp/added 2>&1 &")
        give_password()
        wait("it is saved", lambda: tester("tail -n 1 /tmp/added") == "added")
        machines_qemu[0].crash()
        machine.start()
        keepassxc(machine, "show", f"{VAULT} Shop")

    with subtest("after another login it knows the display, and the window opens from its place"):
        desktop_is_up()
        machine.wait_until_succeeds(f"test -S {RUN}/webxy/vault.sock", timeout=30)
        focus("Passwords")
        desktop("key Return")
        pid = machine.wait_until_succeeds(WINDOW, timeout=30).strip()
        stays(["Passwords"])
        machine.succeed(f"tr '\\0' '\\n' < /proc/{pid}/environ | grep -q '^PATH=.*/run/current-system/sw/bin'")

    nothing_crashed()
  '';
}
