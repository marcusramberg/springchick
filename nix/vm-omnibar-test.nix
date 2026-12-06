# Omnibar: Enter opens the picked app right of the focused window, and
# Shift+Enter left of it. Shift that went to a capital asks for nothing.
#
# Run:  nix build .#checks.aarch64-linux.vm-omnibar -L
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
in
mkTest {
  name = "springchick-omnibar";

  # 16:10, so `layout = "auto"` tiles columns.
  resolution = {
    width = 1280;
    height = 800;
    dpi = 1.0;
  };

  packages = [
    pkgs.foot
    (colorApp "red" "cc0000")
    (colorApp "green" "00aa00")
    (colorApp "blue" "0000cc")
    (colorApp "gold" "ccaa00")
  ];

  testScript = ''
    machine.wait_for_unit("multi-user.target")
    machine.wait_until_succeeds(
        "systemctl --user -M tester@.host is-active springchick.service", timeout=90
    )
    IPC_SOCK = "/run/user/1000/springchick-ipc.sock"
    machine.wait_until_succeeds(f"ls {IPC_SOCK}", timeout=30)
    IPC = f"SPRINGCHICK_IPC_SOCK={IPC_SOCK} springchick ipc"

    def dbg(line):
        # Exits non-zero on an error reply, so succeed() asserts the verb was taken.
        return machine.succeed(f"{IPC} {line}").strip()

    def wait_workspaces(want):
        # Toplevel ids follow map order: red 0, green 1, blue 2, gold 3.
        try:
            machine.wait_until_succeeds(f"{IPC} workspaces | grep -qxF '{want}'", timeout=30)
        except Exception:
            raise Exception(f"want {want!r}, got {dbg('workspaces')!r}")

    def pick(name):
        dbg("action omnibar")
        for c in name:
            dbg(f"key {c}")

    # The first window also closes the omnibar an empty wide screen opens.
    dbg("launch red")
    wait_workspaces("ok app *[0] /")

    # Enter: right of yours.
    pick("green")
    dbg("key Return")
    wait_workspaces("ok app *0 [1] /")

    # Shift held on its own, then Enter: left of yours.
    pick("blue")
    dbg("keydown Shift_L")
    dbg("settle 3000")
    machine.screenshot("01-open-left")
    dbg("key Return")
    dbg("keyup Shift_L")
    wait_workspaces("ok app *0 [2] 1 /")

    # Shift that typed a capital is spent, though still down at Enter.
    dbg("action omnibar")
    dbg("keydown Shift_L")
    for c in "gold":
        dbg(f"key {c}")
    dbg("key Return")
    dbg("keyup Shift_L")
    wait_workspaces("ok app *0 2 [3] 1 /")
    machine.screenshot("02-gold-right-of-blue")

    machine.fail(
        "journalctl -b | grep -iE 'panicked at|SIGSEGV|SIGABRT|stack backtrace|segfault'"
    )
  '';
}
