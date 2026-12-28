# The windows of apps go with the desktop or the machine, and leave their
# places, where the apps can be opened again.
#
# Run:  nix build .#checks.x86_64-linux.vm-places -L
{
  self,
  pkgs,
  rex,
}:

let
  inherit (import ./sessions-support.nix { inherit self pkgs rex; }) mkSessionsTest;
in
mkSessionsTest {
  name = "springchick-places";

  # Which goes first when the machine stops is chance. Here it is the apps.
  extraMachineConfig.systemd.user.services = pkgs.lib.genAttrs [ "springchick" "rex" ] (_: {
    serviceConfig.ExecStop = "${pkgs.coreutils}/bin/sleep 2";
  });

  testScript = ''
    HERE = "red window on machine"
    WAS_HERE = "red was here, on machine On machine, press Enter or here to open it again."

    def new(name):
        desktop(f"open {name} --new")

    def runs(name):
        return int(machine.succeed(f"pgrep -u tester -cf app-id={name} || true"))

    def tabs():
        """What Rex's own clients call the window of each block."""
        labels = {}
        for session in json.loads(rex("ls --json"))["sessions"]:
            ask = shlex.quote(json.dumps({"session_id": session["session_id"]}))
            for w in json.loads(rex(f"api call session.view {ask}"))["windows"]:
                labels[w["layers"][0]["blocks"][0]["block_id"]] = w["label"]
        return labels

    terminal("shell")
    app("red")
    app("blue")
    app("green")
    carry("green", "down")
    opened("red", lambda: new("red"))
    stays(["shell", "red", "blue"], ["green", "red"])
    assert tabs()[block("green")] == "green", tabs()
    close("blue")
    opened("unlisted", lambda: background("foot --app-id=unlisted --title=unlisted -e sleep 6000"))
    held = ids() - {block("unlisted")}

    with subtest("with the desktop back, nothing starts by itself"):
        machine.succeed("systemctl --user -M tester@.host restart springchick.service")
        desktop_is_up()
        stays(["shell", "red"], ["green", "red"])
        assert ids() == held, sessions()
        assert front() == "shell", front()
        assert (runs("red"), runs("green")) == (0, 0)
        assert says("red") == [WAS_HERE] * 2, says("red")

    with subtest("a password goes to the lock screen, and not to the place behind it"):
        focus("green")
        unlocks()
        assert (front(), runs("green")) == ("green", 0), front()
        focus("shell")

    with subtest("an app that comes back takes its place on the workspace in view"):
        new("red")
        wait("it is back", lambda: sorted(says("red")) == [WAS_HERE, HERE])
        stays(["shell", "red"], ["green", "red"])
        assert front() == "red", front()

    with subtest("but a new window of an app that is open is where you ask for it"):
        time.sleep(10)
        focus("shell")
        opened("red", lambda: new("red"))
        stays(["shell", "red", "red"], ["green", "red"])

    with subtest("opened from its place, it is there"):
        focus("green")
        desktop("key Return")
        wait("it is back", lambda: says("green") == ["green window on machine"])
        stays(["shell", "red", "red"], ["green", "red"])
        assert (front(), runs("green")) == ("green", 1), front()

    nothing_crashed()

    with subtest("the places outlast an ordinary shutdown, and are filled one by one"):
        held = ids()
        machine.shutdown()
        machine.start()
        desktop_is_up()
        wait("all are there", lambda: len(on_desktop()) == 5, 60)
        say_name("shell")
        stays(["shell", "red", "red"], ["green", "red"])
        assert ids() == held, sessions()
        for _ in range(3):
            new("red")
        wait("all are back", lambda: says("red") == [HERE] * 3)
        stays(["shell", "red", "red"], ["green", "red"])
        assert ids() == held, sessions()

    with subtest("a place that is closed is gone"):
        close("green")
        stays(["shell", "red", "red"], ["red"])
        restart()

    nothing_crashed()
  '';
}
