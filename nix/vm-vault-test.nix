# The vault's agent as the module sets it up: it starts with the session, finds
# its core and springchick's drawer, and turns strangers away.
#
# Run:  nix build .#checks.x86_64-linux.vm-vault -L
{ self, pkgs }:

let
  inherit (import ./test-support.nix { inherit self pkgs; }) mkTest;
in
mkTest {
  name = "springchick-vault";
  packages = [
    pkgs.keepassxc
    pkgs.socat
  ];

  extraMachineConfig = {
    programs.springchick.vault.enable = true;
  };

  testScript = ''
    machine.wait_for_unit("multi-user.target")
    machine.wait_until_succeeds(
        "systemctl --user -M tester@.host is-active springchick.service", timeout=90
    )
    CTL = "systemctl --user -M tester@.host"
    RUN = "/run/user/1000"

    def tester(command):
        return f"su tester -c 'export XDG_RUNTIME_DIR={RUN}; {command}'"

    machine.fail(f"{CTL} is-active webxy-vaultd.service")
    machine.succeed(tester("printf \"throwaway\\nthrowaway\\n\" | keepassxc-cli db-create -p ~/Passwords.kdbx"))
    machine.succeed(f"{CTL} start webxy-vaultd.service")
    machine.wait_until_succeeds(f"test -S {RUN}/webxy/vault.sock", timeout=20)
    machine.succeed("pgrep -f '[w]ebxy-vault-core'")

    asked = "{\\\"fill\\\":{\\\"origin\\\":\\\"https://a.test\\\"}}"
    for sock in ("webxy/vault.sock", "springchick/controls/vault.sock"):
        machine.succeed(f"test -S {RUN}/{sock}")
        said = machine.succeed(tester(f"echo \"{asked}\" | timeout 5 socat -t3 - UNIX-CONNECT:{RUN}/{sock} || true"))
        assert said.strip() == "", f"{sock} answered a stranger: {said}"
    journal = machine.succeed("journalctl -b _SYSTEMD_USER_UNIT=webxy-vaultd.service")
    assert journal.count("turned away") == 2, journal

    # springchick itself is no stranger: it holds the drawer's socket open.
    IPC = f"SPRINGCHICK_IPC_SOCK={RUN}/springchick-ipc.sock springchick"
    said = machine.succeed(f"{IPC} ipc run drawer:org.springchick.vault")
    assert said.startswith("ok"), said

    for name in ("webxy-vaultd", "webxy-vault-core"):
        pid = machine.succeed(f"pgrep -o -f '[/]{name}'").strip()
        machine.fail(tester(f"head -c1 /proc/{pid}/environ"))

    machine.succeed("test -e /run/current-system/sw/share/applications/pwdxy-window.desktop")
    # A locked vault is asked for in the drawer, where nobody answers.
    machine.fail(tester("timeout 3 pwdxy show nothing"))
    journal = machine.succeed("journalctl -b _SYSTEMD_USER_UNIT=webxy-vaultd.service")
    assert journal.count("turned away") == 2, journal

    # The window is the agent's child, and outlives it.
    machine.succeed(f"{IPC} open pwdxy-window")
    WINDOW = "pgrep -f 'pwdxy-windo[w] --connected'"
    machine.wait_until_succeeds(WINDOW, timeout=30)
    machine.wait_until_succeeds(f"{IPC} windows | grep -q Passwords", timeout=30)
    pid = machine.succeed(WINDOW).strip()
    machine.fail(tester(f"head -c1 /proc/{pid}/environ"))
    cgroup = machine.succeed(f"cat /proc/{pid}/cgroup")
    assert "pwdxy-window.scope" in cgroup, cgroup
    machine.succeed(f"{CTL} restart webxy-vaultd.service")
    machine.wait_until_succeeds(f"test -S {RUN}/webxy/vault.sock", timeout=20)
    assert machine.succeed(WINDOW).strip() == pid

    # It ends with its core, and comes back.
    machine.succeed("pkill -KILL -f '[/]webxy-vault-core'")
    machine.wait_until_succeeds("pgrep -f '[/]webxy-vault-core'", timeout=30)

    # A login with the vault there: the agent comes up knowing the display.
    machine.shutdown()
    machine.start()
    machine.wait_until_succeeds(f"{CTL} is-active springchick.service", timeout=90)
    machine.wait_until_succeeds(f"test -S {RUN}/webxy/vault.sock", timeout=30)
    machine.succeed(f"{IPC} open pwdxy-window")
    machine.wait_until_succeeds(f"{IPC} windows | grep -q Passwords", timeout=30)
    pid = machine.succeed(WINDOW).strip()
    machine.succeed(f"tr '\\0' '\\n' < /proc/{pid}/environ | grep -q '^PATH=.*/run/current-system/sw/bin'")
  '';
}
