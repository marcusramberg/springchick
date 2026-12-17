# A phone with no client behind its rail: the bar's strip is kept clear, a
# notice drops in as the shell's own banner and a tap reads it in the
# omnibar, and the Switches drawer opens from the recents' toolbar and turns
# the radios off.
#
# Run:  nix build .#checks.aarch64-linux.vm-switches -L
{ self, pkgs }:

let
  inherit (import ./test-support.nix { inherit self pkgs; }) mkTest;
in
mkTest {
  name = "springchick-switches";

  packages = [
    pkgs.foot
    pkgs.libnotify
  ];
  homePages = [ [ "foot" ] ];

  extraMachineConfig = {
    # A radio for airplane mode to turn off.
    networking.networkmanager.enable = true;
    boot.kernelModules = [ "mac80211_hwsim" ];
  };

  testScript = ''
    import re

    machine.wait_for_unit("multi-user.target")
    machine.wait_until_succeeds(
        "systemctl --user -M tester@.host is-active springchick.service", timeout=90
    )
    IPC_SOCK = "/run/user/1000/springchick-ipc.sock"
    IPC = f"SPRINGCHICK_IPC_SOCK={IPC_SOCK} springchick ipc"
    JOURNAL = "journalctl -b _SYSTEMD_USER_UNIT=springchick.service"
    TESTER = "su - tester -c 'XDG_RUNTIME_DIR=/run/user/1000 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus"
    machine.wait_until_succeeds(f"ls {IPC_SOCK}", timeout=30)

    def dbg(line):
        return machine.succeed(f"{IPC} {line}").strip()

    def wait(line, pattern, timeout=30):
        try:
            machine.wait_until_succeeds(f"{IPC} {line} | grep -qE '{pattern}'", timeout=timeout)
        except Exception:
            raise Exception(f"{line}: want {pattern!r}, got {dbg(line)!r}")

    def record(name):
        """Where the foot has `name`, and whether it is starred."""
        m = re.search(rf"(\*?)(\d+),(\d+)\+(\d+)x(\d+) {name}$", dbg("foot"), re.M)
        assert m is not None, dbg("foot")
        x, y, w, h = (int(g) for g in m.groups()[1:])
        return m.group(1) == "*", (x + w // 2, y + h // 2)

    def tap(name):
        _, (x, y) = record(name)
        dbg(f"tap {x} {y}")

    # The rail's 36 logical px at dpi 2 are kept clear with no surface there.
    wait("layers", "usable=0,72")
    assert "ns=bar" not in dbg("layers"), dbg("layers")

    # A notification drops in as a banner under the rail, and a tap on it
    # opens the omnibar at its notice.
    machine.succeed(
        TESTER + " notify-send -a foot -h string:desktop-entry:foot"
        " \"Ada Lovelace\" \"Shall we meet at the engine at four?\"'"
    )
    machine.wait_until_succeeds(f"{JOURNAL} | grep -qF 'notice banner'", timeout=30)
    machine.sleep(1)
    machine.screenshot("banner")
    dbg("tap 360 110")
    wait("sheet", "^ok notices ")
    wait("sheet", "Ada Lovelace")
    machine.screenshot("notices")
    dbg("omnibar close")
    wait("sheet", "^ok closed")

    # The handle under Home's foot opens the recents, whose toolbar has the
    # switches once their tool has said there is something to switch.
    wait("foot", "^ok rest ")
    tap("handle")
    wait("foot", "^ok toolbar ")
    wait("foot", " switches$")
    tap("switches")
    wait("foot", "^[*][0-9,+x]+ switches$")
    dbg("settle 3000")
    machine.screenshot("switches")

    # The first row is airplane mode, and Return flips the row selected.
    RADIO = "nmcli -t radio wifi"
    machine.succeed(f"{RADIO} | grep -qx enabled")
    dbg("key Return")
    machine.wait_until_succeeds(f"{RADIO} | grep -qx disabled", timeout=30)
    listed = machine.succeed(TESTER + " sc-controls switches list'")
    assert re.search(r"airplane mode.*\bon\b", listed), listed
    # Nothing went wrong on the way: the drawer has no line saying so.
    said = machine.succeed(TESTER + " sc-controls switches list --json'")
    assert '"status"' not in said, said
    dbg("settle 3000")
    machine.screenshot("airplane")

    # And from a terminal, as any tool's verbs are.
    machine.succeed(TESTER + " sc-controls switches toggle airplane'")
    machine.wait_until_succeeds(f"{RADIO} | grep -qx enabled", timeout=30)

    # The pad puts its drawer away, and the handle goes Home.
    tap("switches")
    wait("foot", "^[0-9,+x]+ switches$")
    tap("handle")
    wait("foot", "^ok rest ")

    # Nothing above may leave the compositor drawing frames for ever.
    machine.wait_until_succeeds(f"{IPC} busy | grep -q idle", timeout=30)

    machine.fail(
        "journalctl -b | grep -iE 'panicked at|SIGSEGV|SIGABRT|stack backtrace|segfault'"
    )
  '';
}
