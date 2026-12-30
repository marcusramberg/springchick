# sc-lock, the lock screen. A dark screen locks (`lock_on_blank`), a touch
# brings the pad up, a wrong PIN stays locked, the right one unlocks, a
# keyboard types the password too, and a locker killed while locked is
# started again with the lock in hand. With `rotate_ui` the lock screen turns
# with the device, and the pad's keys are where they show.
#
# Run:  nix build .#checks.aarch64-linux.vm-sc-lock -L
{ self, pkgs }:

let
  inherit (import ./test-support.nix { inherit self pkgs; }) mkTest;
in
mkTest {
  name = "springchick-sc-lock";

  extraMachineConfig =
    { lib, ... }:
    {
      security.soteria.enable = lib.mkForce true;
      programs.springchick.settings.main.lock_on_blank = true;
      users.users.tester.password = "2580";
    };

  testScript = ''
    machine.wait_for_unit("multi-user.target")
    machine.wait_until_succeeds(
        "systemctl --user -M tester@.host is-active springchick.service", timeout=90
    )
    IPC_SOCK = "/run/user/1000/springchick-ipc.sock"
    machine.wait_until_succeeds(f"ls {IPC_SOCK}", timeout=30)
    machine.wait_until_succeeds("systemctl --user -M tester@.host is-active polkit-soteria.service", timeout=30)

    JOURNAL = "journalctl -b _SYSTEMD_USER_UNIT=springchick.service"

    def dbg(line):
        return machine.succeed(
            f"SPRINGCHICK_IPC_SOCK={IPC_SOCK} springchick ipc {line}"
        ).strip()

    def count(what):
        return int(machine.succeed(f"{JOURNAL} | grep -c '{what}' || true").strip())

    def wait_count(what, n):
        machine.wait_until_succeeds(f"test $({JOURNAL} | grep -c '{what}') -ge {n}", timeout=60)

    def lockers():
        return int(machine.succeed("pgrep -fc '[s]c-lock' || true").strip())

    # The pad at 720x1440, dpi 2 (`Layout::keys`).
    KEYS = {"2": (360, 650), "5": (360, 778), "8": (360, 906), "0": (360, 1034), "ok": (579, 1034)}

    def enter(pin, keys=KEYS):
        # Anywhere: the pad comes up.
        dbg("tap 360 1300")
        machine.sleep(1)
        for key in [*pin, "ok"]:
            dbg("tap %d %d" % keys[key])
            machine.sleep(1)

    # The screen goes dark, and the session locks behind it.
    dbg("action toggle-display")
    wait_count("session locked", 1)
    dbg("action toggle-display")
    machine.sleep(2)
    machine.screenshot("lock")

    dbg("tap 360 1300")
    machine.sleep(1)
    machine.screenshot("pad")
    dbg("tap %d %d" % KEYS["2"])
    dbg("tap %d %d" % KEYS["ok"])
    # Past pam_unix's delay on a wrong one.
    machine.sleep(6)
    machine.screenshot("wrong")
    assert count("session unlocked") == 0, "a wrong PIN unlocked the session"

    enter("2580")
    wait_count("session unlocked", 1)
    machine.sleep(2)
    machine.screenshot("home")
    # One process is one lock.
    assert lockers() == 0, "sc-lock stayed after it unlocked"

    # Killed with the lock, the locker is started again and takes it up.
    machine.succeed("loginctl lock-sessions")
    wait_count("session locked", 2)
    machine.sleep(3)
    machine.succeed("pkill -KILL -f '[s]c-lock'")
    wait_count("session locked", 3)
    machine.sleep(2)
    assert count("session unlocked") == 1, "the session unlocked when the locker died"
    # A keyboard types the password.
    for ch in "2580":
        dbg(f"key {ch}")
    dbg("key Return")
    wait_count("session unlocked", 2)

    # The `lock` action, and asked twice there is still one locker.
    dbg("action lock")
    wait_count("session locked", 4)
    dbg("action lock")
    machine.succeed("loginctl lock-sessions")
    machine.sleep(3)
    assert lockers() == 1, f"{lockers()} lockers for one lock"
    # `loginctl unlock-session` is the way in for a password the pad can't type.
    machine.succeed("loginctl unlock-sessions")
    wait_count("session unlocked", 3)

    # The lock screen turns with a shell that turns. On its side the pad is
    # beside the clock; left-up maps physical (x, y) to view (1440 - y, x).
    TURNED = {"2": (168, 360), "5": (296, 360), "8": (424, 360), "0": (552, 360), "ok": (552, 141)}
    dbg("rotation enable")
    dbg("action lock")
    wait_count("session locked", 5)
    machine.sleep(2)
    dbg("orientation left-up")
    machine.wait_until_succeeds(
        f"SPRINGCHICK_IPC_SOCK={IPC_SOCK} springchick ipc layers | grep -q rotated=LeftUp",
        timeout=30,
    )
    machine.sleep(2)
    machine.screenshot("lock-turned")
    enter("2580", TURNED)
    wait_count("session unlocked", 4)
    machine.screenshot("home-turned")

    machine.fail(
        "journalctl -b | grep -iE 'panicked at|SIGSEGV|SIGABRT|stack backtrace|segfault'"
    )
  '';
}
