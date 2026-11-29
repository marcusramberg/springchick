# Switcher order: three foot windows (red/green/blue) keep their spatial
# order. Quick-switch walks it and stops at the ends; picking a card in the
# switcher does not reorder it.
#
# Run:  nix build .#checks.aarch64-linux.vm-switcher -L
{ self, pkgs }:

let
  inherit (import ./test-support.nix { inherit self pkgs; }) mkTest;

  # .desktop stem == app_id so the catalog resolves it.
  colorApp =
    name: hex:
    pkgs.makeDesktopItem {
      inherit name;
      desktopName = name;
      # `sleep` keeps the client mapped.
      exec = "${pkgs.foot}/bin/foot --app-id=${name} -o colors-dark.background=${hex} -e sleep 6000";
    };

  redApp = colorApp "red" "cc0000";
  greenApp = colorApp "green" "00aa00";
  blueApp = colorApp "blue" "0000cc";
in
mkTest {
  name = "springchick-switcher";

  packages = [
    pkgs.foot
    redApp
    greenApp
    blueApp
  ];

  testScript = ''
    machine.wait_for_unit("multi-user.target")
    machine.wait_until_succeeds(
        "systemctl --user -M tester@.host is-active springchick.service", timeout=90
    )
    sock = machine.succeed("basename $(ls /run/user/1000/springchick-*.lock) .lock").strip()
    IPC_SOCK = "/run/user/1000/springchick-ipc.sock"
    machine.wait_until_succeeds(f"ls {IPC_SOCK}", timeout=30)

    JOURNAL = "journalctl -b _SYSTEMD_USER_UNIT=springchick.service"

    def dbg(line):
        # Exits non-zero on an error reply, so succeed() asserts the verb was taken.
        return machine.succeed(
            f"SPRINGCHICK_IPC_SOCK={IPC_SOCK} springchick ipc {line}"
        ).strip()

    # Toplevel ids follow map order and are stable across every path.
    TID = {"red": 0, "green": 1, "blue": 2}

    def launch(color, hexc):
        machine.succeed(
            f"systemd-run --user -M tester@.host --collect --unit=app-{color} "
            f"--setenv=WAYLAND_DISPLAY={sock} $(command -v foot) "
            f"--app-id={color} -o colors-dark.background={hexc} -e sleep 6000"
        )
        wait_front(color)  # each app maps to the foreground before the next

    def wait_front(color):
        # Wait for the newest `state changed to App` to be this toplevel.
        tid = TID[color]
        machine.wait_until_succeeds(
            f"{JOURNAL} "
            r"""| grep -oE 'state changed to App \{ toplevel: [0-9]+' """
            f"| tail -1 | grep -qE 'toplevel: {tid}$'",
            timeout=25,
        )

    def workspaces():
        dbg("settle 3000")
        return dbg("workspaces")

    # One workspace, in launch order: red green blue.
    launch("red", "cc0000")
    launch("green", "00aa00")
    launch("blue", "0000cc")
    wait_front("blue")
    machine.screenshot("01-launched-blue-front")
    assert workspaces() == "ok app *0 1 [2] /", workspaces()

    # Physical px on the 720x1440 phone profile.

    # Enter the switcher: slow bar swipe into the middle band (up_progress
    # ~0.27, below home, no flick). It opens on the app it came from.
    dbg("swipe 360 1418 360 1026 800")
    machine.wait_until_succeeds(f"{JOURNAL} | grep -qF 'state changed to Switcher'", timeout=15)
    machine.screenshot("02-switcher-deck")  # blue front, green and red fanned left
    assert workspaces() == "ok switcher *0 1 [2] /", workspaces()

    # Green's exposed strip; blue's front card starts at ~x=232.
    dbg("tap 163 720")
    wait_front("green")
    machine.screenshot("03-after-tap-green")
    # Opening a card never reorders the workspace.
    assert workspaces() == "ok app *0 [1] 2 /", workspaces()

    # Quick-switch walks the workspace spatially: swiping right brings in the
    # window on the left, and stops at the end of the row.
    dbg("swipe 360 1418 608 1418 500")
    wait_front("red")
    machine.screenshot("04-qs-red")
    dbg("swipe 360 1418 608 1418 500")
    assert workspaces() == "ok app *[0] 1 2 /", workspaces()

    dbg("swipe 360 1418 112 1418 500")
    wait_front("green")
    dbg("swipe 360 1418 112 1418 500")
    wait_front("blue")
    machine.screenshot("05-qs-blue")
    dbg("swipe 360 1418 112 1418 500")
    assert workspaces() == "ok app *0 1 [2] /", workspaces()

    machine.fail(
        "journalctl -b | grep -iE 'panicked at|SIGSEGV|SIGABRT|stack backtrace|segfault'"
    )
  '';
}
