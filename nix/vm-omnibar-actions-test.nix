# The omnibar's actions, by the names `springchick run` and the shell
# completion know them: Enter on `lock` locks the session, and `power off`
# takes Enter twice before logind turns the machine off.
#
# Run:  nix build .#checks.aarch64-linux.vm-omnibar-actions -L
{ self, pkgs }:

let
  inherit (import ./test-support.nix { inherit self pkgs; }) mkTest;
in
mkTest {
  name = "springchick-omnibar-actions";

  # 16:10, as vm-omnibar.
  resolution = {
    width = 1280;
    height = 800;
    dpi = 1.0;
  };

  packages = [ pkgs.foot ];

  # sc-bar's lock screen answers `lock`.
  extraMachineConfig =
    { lib, ... }:
    {
      programs.springchick.bar.enable = lib.mkForce true;
      security.soteria.enable = lib.mkForce true;
      users.users.tester.password = "2580";
    };

  testScript = ''
    machine.wait_for_unit("multi-user.target")
    machine.wait_until_succeeds(
        "systemctl --user -M tester@.host is-active springchick.service", timeout=90
    )
    IPC_SOCK = "/run/user/1000/springchick-ipc.sock"
    machine.wait_until_succeeds(f"ls {IPC_SOCK}", timeout=30)
    IPC = f"SPRINGCHICK_IPC_SOCK={IPC_SOCK} springchick ipc"
    machine.wait_until_succeeds(f"{IPC} layers | grep -q 'ns=bar '", timeout=30)

    JOURNAL = "journalctl -b _SYSTEMD_USER_UNIT=springchick.service"

    def dbg(line):
        return machine.succeed(f"{IPC} {line}").strip()

    def count(what):
        return int(machine.succeed(f"{JOURNAL} | grep -c '{what}' || true").strip())

    def wait_count(what, n):
        try:
            machine.wait_until_succeeds(f"test $({JOURNAL} | grep -c '{what}') -ge {n}", timeout=60)
        except Exception:
            fired = machine.succeed(f"{JOURNAL} | grep -E 'keybinding|session' || true")
            raise Exception(f"no {what!r} (x{n}) in:\n{fired}")

    def pick(name):
        dbg("run omnibar")
        for c in name:
            dbg("key space" if c == " " else f"key {c}")

    # One list of names: the completion offers the new ones with the
    # omnibar's word for them, and the socket takes them.
    names = machine.succeed("springchick --bpaf-complete-rev=9 run ''")
    for name in ["lock\tlock", "power-off\tpower off", "sleep\tsleep", "restart\trestart", "volume-up"]:
        assert name in names.splitlines(), f"{name!r} not in {names!r}"
    dbg("run clear-notices")
    machine.fail(f"{IPC} run no-such-action")

    # A window, so the omnibar an empty wide screen opens is closed.
    machine.succeed(
        "systemd-run --user -M tester@.host --collect"
        " --setenv=WAYLAND_DISPLAY=$(basename $(ls /run/user/1000/springchick-*.lock) .lock)"
        " $(command -v foot) -e sleep 6000"
    )
    machine.wait_until_succeeds(f"{IPC} workspaces | grep -qF 'ok app '", timeout=30)

    # Enter on an action runs it, as its binding would.
    pick("lock")
    dbg("settle 3000")
    machine.screenshot("01-lock-row")
    dbg("key Return")
    wait_count('keybinding fired.*"lock"', 1)
    wait_count("session locked$", 1)
    machine.succeed("loginctl unlock-sessions")
    wait_count("session unlocked", 1)

    # The first Enter on `power off` only asks.
    pick("power off")
    dbg("key Return")
    dbg("settle 3000")
    machine.sleep(3)
    machine.screenshot("02-enter-again")
    assert count('keybinding fired.*"power-off"') == 0, "one Enter powered off"

    # Typing takes it back: Enter is the first again.
    dbg("key BackSpace")
    dbg("key f")
    dbg("key Return")
    machine.sleep(3)
    assert count('keybinding fired.*"power-off"') == 0, "Enter after typing powered off"

    machine.fail(
        "journalctl -b | grep -iE 'panicked at|SIGSEGV|SIGABRT|stack backtrace|segfault'"
    )

    # The second one means it.
    machine.execute(f"{IPC} key Return >&2 &")
    machine.wait_for_shutdown()
  '';
}
