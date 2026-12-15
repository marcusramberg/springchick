# Notices on a wide output: a notification from a terminal drops in as the
# banner, Super+N opens it in the ledger, the cursor reads it, and Enter
# keeps it there, read. Copies and screenshots are kept quietly, and Enter
# puts a copy back on the clipboard.
#
# Run:  nix build .#checks.x86_64-linux.vm-notices -L
{ self, pkgs }:

let
  inherit (import ./test-support.nix { inherit self pkgs; }) mkTest;
in
mkTest {
  name = "springchick-notices";

  resolution = {
    width = 1280;
    height = 800;
    dpi = 1.0;
  };

  packages = [
    pkgs.foot
    pkgs.libnotify
    pkgs.socat
    pkgs.wl-clipboard
  ];

  testScript = ''
    import json

    machine.wait_for_unit("multi-user.target")
    machine.wait_until_succeeds(
        "systemctl --user -M tester@.host is-active springchick.service", timeout=90
    )
    machine.wait_until_succeeds(
        "systemctl --user -M tester@.host is-active sc-notices.service", timeout=30
    )
    sock = machine.succeed("basename $(ls /run/user/1000/springchick-*.lock) .lock").strip()
    IPC_SOCK = "/run/user/1000/springchick-ipc.sock"
    machine.wait_until_succeeds(f"ls {IPC_SOCK}", timeout=30)

    def dbg(line):
        return machine.succeed(
            f"SPRINGCHICK_IPC_SOCK={IPC_SOCK} springchick ipc {line}"
        ).strip()

    def notices():
        out = machine.succeed(
            "echo '{\"op\":\"subscribe\"}'"
            " | socat -t1 - UNIX-CONNECT:/run/user/1000/sc-notices.sock | head -1"
        )
        return json.loads(out)["items"]

    # The notification comes from a shell inside the terminal's window.
    machine.succeed(
        f"systemd-run --user -M tester@.host --collect --unit=term "
        f"--setenv=WAYLAND_DISPLAY={sock} $(command -v foot) --app-id=foot "
        "-e sh -c 'sleep 3; notify-send -a ghostty \"nix build finished\""
        " \"fox built springchick in 14m 02s and copied it back.\"; sleep 6000'"
    )
    machine.wait_until_succeeds(
        "echo '{\"op\":\"subscribe\"}'"
        " | socat -t1 - UNIX-CONNECT:/run/user/1000/sc-notices.sock | grep -q 'nix build'",
        timeout=30,
    )
    machine.wait_until_succeeds(
        "journalctl -b _SYSTEMD_USER_UNIT=springchick.service | grep -q 'notice banner'",
        timeout=10,
    )
    machine.screenshot("banner")
    [item] = notices()
    assert item["live"] and not item["read"], item
    assert item["parents"], item

    # Super+N opens the banner's notice: the cursor landing on it reads it.
    dbg("action omnibar-notices")
    machine.sleep(1)
    machine.screenshot("ledger")
    machine.wait_until_succeeds(
        "echo '{\"op\":\"subscribe\"}'"
        " | socat -t1 - UNIX-CONNECT:/run/user/1000/sc-notices.sock | grep -q '\"read\":true'",
        timeout=10,
    )

    # Enter focuses the terminal and the notice stays, read.
    dbg("key Return")
    machine.sleep(1)
    [item] = notices()
    assert item["read"] and not item["live"], item

    # A second one waits in the ledger once its banner has gone.
    machine.succeed(
        "su - tester -c 'DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus"
        " notify-send -a Telegram Sigrid \"Are we still on for the fjord walk on Saturday?\"'"
    )
    machine.sleep(7)
    dbg("action omnibar-notices")
    machine.sleep(1)
    machine.screenshot("ledger-two")
    dbg("key Escape")

    # Copies and a screenshot are kept, quietly.
    def as_tester(cmd):
        return machine.succeed(
            f"su - tester -c 'WAYLAND_DISPLAY={sock} XDG_RUNTIME_DIR=/run/user/1000 {cmd}'"
        )

    def kinds():
        return [(i["kind"], i["title"]) for i in notices()]

    as_tester("wl-copy first")
    machine.wait_until_succeeds(
        "echo '{\"op\":\"subscribe\"}'"
        " | socat -t1 - UNIX-CONNECT:/run/user/1000/sc-notices.sock | grep -q '\"title\":\"first\"'",
        timeout=15,
    )
    as_tester("wl-copy second")
    machine.wait_until_succeeds(
        "echo '{\"op\":\"subscribe\"}'"
        " | socat -t1 - UNIX-CONNECT:/run/user/1000/sc-notices.sock | grep -q '\"title\":\"second\"'",
        timeout=15,
    )
    dbg("action screenshot")
    machine.wait_until_succeeds(
        "echo '{\"op\":\"subscribe\"}'"
        " | socat -t1 - UNIX-CONNECT:/run/user/1000/sc-notices.sock | grep -q '\"kind\":\"screenshot\"'",
        timeout=15,
    )
    got = kinds()
    assert got[:3] == [("screenshot", "Screenshot"), ("clip", "second"), ("clip", "first")], got
    shot = notices()[0]
    assert shot["read"] and shot["thumb"] and shot.get("path"), shot

    # The ledger opens on the screenshot, with its thumbnail.
    dbg("action omnibar-notices")
    machine.sleep(2)
    machine.screenshot("ledger-kept")

    # Down past the newer copy, as the cursor skips the clipboard's header:
    # Enter puts the older one back.
    for _ in range(2):
        dbg("key Down")
    dbg("key Return")
    machine.wait_until_succeeds(
        f"su - tester -c 'WAYLAND_DISPLAY={sock} XDG_RUNTIME_DIR=/run/user/1000 wl-paste -n' | grep -qx first",
        timeout=10,
    )

    machine.fail("journalctl -b | grep -iE 'panicked at|SIGSEGV|SIGABRT|stack backtrace'")
  '';
}
