# Workspaces: windows move between rows by key action and by hold-and-drag,
# the switcher pages rows, zooms out to the overview, closes by the cross and
# mirrors with `side = "left"`.
#
# Run:  nix build .#checks.aarch64-linux.vm-workspaces -L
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
  name = "springchick-workspaces";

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

    def expect(want):
        machine.wait_until_succeeds(
            f"SPRINGCHICK_IPC_SOCK={IPC_SOCK} springchick ipc workspaces | grep -qxF '{want}'",
            timeout=15,
        )
        # The model answers before the springs land; the next touch aims at
        # where things come to rest.
        dbg("settle 3000")

    def open_switcher():
        dbg("swipe 360 1418 360 1026 800")
        dbg("settle 3000")
        assert workspaces().startswith("ok switcher "), workspaces()

    launch("red", "cc0000")
    launch("green", "00aa00")
    launch("blue", "0000cc")
    expect("ok app *0 1 [2] /")

    # Keys: carry blue down to a new workspace, then step back up.
    dbg("action move-window-down")
    expect("ok app 0 [1] / *[2] /")
    wait_front("blue")
    dbg("action workspace-up")
    wait_front("green")
    expect("ok app *0 [1] / [2] /")
    # The step showed the minimap.
    assert "minimap" in dbg("busy"), dbg("busy")
    machine.screenshot("01-minimap")
    dbg("action workspace-2")
    wait_front("blue")
    dbg("action workspace-9")  # past the end: the empty workspace is Home
    expect("ok home 0 [1] / [2] / *")
    dbg("action workspace-1")
    wait_front("green")

    # Physical px on the 720x1440 phone profile: the front card spans
    # x 230..677, y 273..1167.
    open_switcher()
    machine.screenshot("02-deck-with-row-peeks")

    # A vertical drag pages one workspace, also when it starts on a card.
    dbg("swipe 360 800 360 400 300")
    expect("ok switcher 0 [1] / *[2] /")
    machine.screenshot("03-paged-down")
    dbg("swipe 360 400 360 800 300")
    expect("ok switcher *0 [1] / [2] /")

    # A sideways drag scrolls the deck: one card is 0.42 of the width.
    dbg("swipe 300 720 610 720 600")
    expect("ok switcher *[0] 1 / [2] /")
    dbg("swipe 610 720 300 720 600")
    expect("ok switcher *0 [1] / [2] /")

    # The dots open the overview; a card there opens straight away.
    dbg("tap 700 720")
    expect("ok overview *0 [1] / [2] /")
    machine.screenshot("04-overview")
    dbg("tap 158 701")  # blue: second strip, first column
    wait_front("blue")
    expect("ok app 0 [1] / *[2] /")

    # Overview again; tapping a strip beside its cards enters that workspace.
    open_switcher()
    dbg("tap 700 720")
    expect("ok overview 0 [1] / *[2] /")
    dbg("tap 600 273")
    expect("ok switcher *0 [1] / [2] /")

    # Hold a card, then drag it onto the workspace below.
    dbg("down 453 720")
    machine.sleep(1)
    dbg("move 453 900")
    dbg("move 453 1300")
    machine.screenshot("05-carrying-green")
    dbg("up")
    expect("ok switcher [0] / *2 [1] /")
    # And onto the empty workspace's outline, which makes a new one.
    dbg("down 453 720")
    machine.sleep(1)
    dbg("move 453 900")
    dbg("move 453 1300")
    dbg("up")
    expect("ok switcher [0] / [2] / *[1] /")
    machine.screenshot("06-moved-to-new-workspace")

    # The cross on the front card's title row closes it; its emptied
    # workspace goes away.
    dbg("tap 618 201")
    expect("ok switcher [0] / [2] / *")
    machine.wait_until_fails("systemctl --user -M tester@.host is-active app-green.service")

    # side = "left" mirrors the deck: the cross is now at the card's left.
    machine.succeed("mkdir -p /home/tester/.config/springchick")
    machine.succeed(
        "printf '[main]\\ndpi = 2.0\\nside = \"left\"\\n' > /home/tester/.config/springchick/config.toml"
    )
    machine.succeed("chown -R tester:users /home/tester/.config")
    dbg("reload")
    dbg("swipe 360 400 360 800 300")
    expect("ok switcher [0] / *[2] /")
    machine.screenshot("07-mirrored")
    dbg("tap 102 201")
    # Blue's workspace is gone, which leaves the view on the empty one.
    expect("ok switcher [0] / *")
    dbg("swipe 360 400 360 800 300")
    expect("ok switcher *[0] /")
    dbg("tap 102 201")
    expect("ok home *")

    machine.fail(
        "journalctl -b | grep -iE 'panicked at|SIGSEGV|SIGABRT|stack backtrace|segfault'"
    )
  '';
}
