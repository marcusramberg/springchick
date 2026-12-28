# What the person closes is gone, on the desktop and on the Rex server, and
# what they did not close comes back.
#
# Run:  nix build .#checks.x86_64-linux.vm-closing -L
{
  self,
  pkgs,
  rex,
}:

let
  inherit (import ./sessions-support.nix { inherit self pkgs rex; }) mkSessionsTest;
in
mkSessionsTest {
  name = "springchick-closing";

  extraMachineConfig.environment.systemPackages = [ pkgs.wlrctl ];

  testScript = ''
    with subtest("a page closed is gone, and nothing else is"):
        terminal("shell")
        page("one")
        page("two")
        close("one")
        stays(["shell", "two"])

    with subtest("so is a terminal with what it runs, whatever else is open"):
        terminal("other")
        type_in("shell", "sleep 4711")
        machine.wait_until_succeeds("pgrep -u tester -f 'sleep 4711'", timeout=20)
        close("shell")
        stays(["two", "other"])
        machine.fail("pgrep -u tester -f 'sleep 4711'")

    with subtest("so is an app"):
        app("red")
        close("red")
        stays(["two", "other"])

    with subtest("a terminal goes when its program ends, and stays to be read if that failed at once"):
        terminal("ending")
        type_in("ending", "exit 3")
        stays(["two", "other"])
        fails = shlex.quote("printf '\\033]2;failed\\007went wrong'; exit 3")
        opened("failed", lambda: rex(f"run -s {block('two')} -- sh -c {fails}"))
        stays(["two", "other", "failed"])
        close("failed")
        stays(["two", "other"])

    with subtest("so is what a taskbar closes"):
        terminal("listed")
        tester("WAYLAND_DISPLAY=springchick-0 wlrctl toplevel close title:listed")
        stays(["two", "other"])

    with subtest("a page closed before its window has come gets none"):
        made = desktop(f"page {SITE}/three.html")
        rex(f"block close {made}")
        stays(["two", "other"], seconds=8)

    with subtest("the last window of a workspace takes the session along"):
        carry("two", "down")
        agree(2)
        close("two")
        stays(["other"])

    with subtest("a session ended on the server takes every window of its workspace along"):
        terminal("ended")
        carry("ended", "down")
        focus("ended")
        app("red")
        app("blue")
        stays(["other"], ["ended", "red", "blue"])
        rex(f"kill {block('ended')}")
        stays(["other"])

    with subtest("another run of the desktop brings back what was open, and only that"):
        page("one")
        page("three")
        close("one")
        stays(["other"], ["three"])
        restart()

    with subtest("also after a run that was killed, and the place of an app"):
        app("green")
        was = sorted(workspaces())
        signal("springchick", "KILL")
        desktop_is_up()
        settle(f"back are {was}", lambda rows: sorted(rows) == was, 4)

    with subtest("another run of the desktop ends no program that was detached"):
        terminal("loose")
        type_in("loose", "sleep 4712")
        carry("loose", "down", "down")
        agree(3)
        for session in json.loads(rex("ls --json"))["sessions"]:
            ask = {"session_id": session["session_id"], "block_id": block("loose")}
            rex(f"api call session.detach_block {shlex.quote(json.dumps(ask))} || true")
        wait("its session has no window", lambda: [] in on_server())
        machine.succeed("systemctl --user -M tester@.host restart springchick.service")
        desktop_is_up()
        wait("the rest is back", lambda: len(workspaces()) == 2)
        time.sleep(4)
        machine.succeed("pgrep -u tester -f 'sleep 4712'")

    nothing_crashed()
  '';
}
