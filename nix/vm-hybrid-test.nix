# Hybrid: `layout = "hybrid"` turns the whole shell with the device, a deck
# while the panel is held upright and columns while it is held on its side.
#
# No accelerometer in the VM; the `orientation` ipc verb feeds the same
# `set_device_orientation` path.
#
# Run:  nix build .#checks.aarch64-linux.vm-hybrid -L
{ self, pkgs }:

let
  inherit (import ./test-support.nix { inherit self pkgs; }) mkTest phone;
in
mkTest {
  name = "springchick-hybrid";

  packages = [ pkgs.foot ];
  extraMachineConfig.programs.springchick.settings.main.layout = "hybrid";

  testScript = ''
    import re

    machine.wait_for_unit("multi-user.target")
    machine.wait_until_succeeds(
        "systemctl --user -M tester@.host is-active springchick.service", timeout=90
    )
    sock = machine.succeed("basename $(ls /run/user/1000/springchick-*.lock) .lock").strip()
    IPC_SOCK = "/run/user/1000/springchick-ipc.sock"
    machine.wait_until_succeeds(f"ls {IPC_SOCK}", timeout=30)

    JOURNAL = "journalctl -b _SYSTEMD_USER_UNIT=springchick.service"
    W, H = ${toString phone.width}, ${toString phone.height}

    def ipc(line):
        return machine.succeed(
            f"SPRINGCHICK_IPC_SOCK={IPC_SOCK} springchick ipc {line}"
        ).strip()

    def count(pattern):
        return int(machine.succeed(f"{JOURNAL} | grep -cF '{pattern}' || true").strip())

    def launch(name, tid):
        machine.succeed(
            f"systemd-run --user -M tester@.host --collect --unit=app-{name} "
            f"--setenv=WAYLAND_DISPLAY={sock} $(command -v foot) --app-id={name} -e sleep 6000"
        )
        machine.wait_until_succeeds(
            f"{JOURNAL} "
            r"""| grep -oE 'state changed to App \{ toplevel: [0-9]+' """
            f"| tail -1 | grep -qE 'toplevel: {tid}$'",
            timeout=25,
        )

    def columns():
        """{toplevel: (x, y, w, h)} of the tiled columns."""
        ipc("settle 3000")
        return {
            int(m.group(1)): tuple(int(m.group(i)) for i in range(2, 6))
            for m in re.finditer(
                r"[*]?([0-9]+)@(-?[0-9]+),(-?[0-9]+)[+]([0-9]+)x([0-9]+)", ipc("columns")
            )
        }

    assert "enabled" in ipc("rotation"), "hybrid did not turn rotate_ui on"

    launch("one", 0)
    launch("two", 1)
    machine.screenshot("00-upright-deck")
    assert columns() == {}, "an upright phone tiles columns"

    ipc("orientation left-up")
    machine.wait_until_succeeds(f"{JOURNAL} | grep -qF 'rotation LeftUp'", timeout=30)
    machine.wait_until_succeeds(
        f"SPRINGCHICK_IPC_SOCK={IPC_SOCK} springchick ipc columns | grep -q '[*]1@'",
        timeout=15,
    )
    machine.sleep(2)
    machine.screenshot("01-on-its-side-columns")
    cols = columns()
    assert sorted(cols) == [0, 1], cols
    for tid, (x, y, w, h) in cols.items():
        assert 0 <= x and x + w <= H and 0 <= y and y + h <= W, (
            f"column {tid} at {(x, y, w, h)} is not inside the turned view {(H, W)}"
        )
        assert w <= H // 2, f"column {tid} is {w} wide, more than half of {H}"

    before = count("rotation None")
    ipc("orientation normal")
    machine.wait_until_succeeds(
        f"[ $({JOURNAL} | grep -cF 'rotation None') -gt {before} ]", timeout=30
    )
    machine.sleep(2)
    machine.screenshot("02-upright-again")
    assert columns() == {}, "back upright, the columns stayed"

    # The rotation lock keeps the shell upright, so it stays a deck.
    seen = count("rotation LeftUp")
    ipc("rotation disable")
    ipc("orientation left-up")
    machine.sleep(3)
    assert count("rotation LeftUp") == seen, "the locked shell turned"
    assert columns() == {}, "the locked shell tiles columns"

    machine.fail(
        "journalctl -b | grep -iE 'panicked at|SIGSEGV|SIGABRT|stack backtrace|segfault'"
    )
  '';
}
