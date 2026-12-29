# The windows of another machine's apps are placeholders here: seen where they
# are, and used only there.
#
# Run:  nix build .#checks.x86_64-linux.vm-two-desktops -L
{
  self,
  pkgs,
  rex,
}:

let
  inherit (import ./sessions-support.nix { inherit self pkgs rex; }) fox mkSessionsTest;
in
mkSessionsTest {
  name = "springchick-two-desktops";
  desktops = [
    "machine"
    "fox"
  ];
  serverFlags = fox.flags;

  extraMachineConfig = {
    imports = [ fox.here ];
    users.users.tester.linger = true;
  };
  otherNodes.fox = fox.there;

  testScript = ''
    def far(cmd):
        with on(fox):
            return rex(cmd)

    def has_keyboard():
        """On the screen, as on a phone."""
        return re.search(r"ns=osk .* excl=[1-9]", desktop("layers")) is not None

    fox.wait_for_unit("tls.service")
    with on(fox):
        desktop_is_up()
        terminal("away")
        app("red")
        desktop("rename alpha")
        stays(["away", "red"])
    servers.append(far)
    terminal("near")
    desktop("host-add fox")
    attach("alpha")

    with subtest("a window there is a placeholder here, and the terminal is in front"):
        stays(["near"], ["away", "red"])
        assert says("red") == ["red window on fox"], says("red")
        assert front() == "away", front()

    with subtest("it can be neither used nor closed from here"):
        wait("a keyboard for the terminal", has_keyboard)
        focus("red")
        wait("none for the placeholder", lambda: not has_keyboard())
        desktop("key Return")
        desktop("run close-app")
        stays(["near"], ["away", "red"])
        with on(fox):
            stays(["away", "red"])

    with subtest("one that opens there is here where it is there, behind"):
        focus("away")
        with on(fox):
            focus("away")
            app("blue")
        stays(["near"], ["away", "blue", "red"])
        assert front() == "away", front()

    with subtest("so is that of a command typed in the terminal there"):
        green = "foot --app-id=green --title=green -e sleep 6000 &"
        opened("green", lambda: type_in("away", green, far))
        stays(["near"], ["away", "green", "blue", "red"])
        with on(fox):
            stays(["away", "green", "blue", "red"])
        assert front() == "away", front()

    with subtest("moved on either, it is moved on both"):
        with on(fox):
            focus("red")
            desktop("run move-window-left")
        stays(["near"], ["away", "green", "red", "blue"])
        focus("away")
        desktop("run move-window-right")
        with on(fox):
            stays(["green", "away", "red", "blue"])
        desktop("run move-window-left")

    with subtest("a terminal has the size of the desktop in use, also after the other reconnects"):
        def owner():
            return json.loads(far(f"block call -b {block('away')} size '{{}}'")).get("owner")

        def termxys():
            def here(client):
                named = client["info"].get("name") == "termxy"
                return named and client["connection_state"] == "connected"

            clients = json.loads(far("client ls --json"))["clients"]
            return len([c for c in clients if here(c)])

        def comes_to_it():
            focus("red")
            focus("away")

        with on(fox):
            comes_to_it()
        time.sleep(2)
        there = owner()
        comes_to_it()
        wait("it is taken here", lambda: owner() not in [None, there])
        here = owner()
        with on(fox):
            comes_to_it()
        wait("it is taken there", lambda: owner() == there)
        both = termxys()
        fox.succeed("systemctl stop tls")
        wait("this desktop is away", lambda: termxys() == 1, 90)
        fox.succeed("systemctl start tls")
        wait("it is back", lambda: termxys() == both, 90)
        time.sleep(5)
        assert owner() == there, "the reconnect took it"
        desktop("key a")
        wait("it is taken by typing here", lambda: owner() == here)
        desktop("key BackSpace")

    with subtest("closed there, or by a client of the server, it is gone from both"):
        with on(fox):
            close("blue")
        stays(["near"], ["away", "green", "red"])
        far(f"block close {block('green')}")
        with on(fox):
            stays(["away", "red"])
        stays(["near"], ["away", "red"])

    with subtest("once that desktop stops, its windows were there, and open nowhere else"):
        with on(fox):
            app("green")
        # greetd would start it again.
        fox.succeed("systemctl stop greetd")
        fox.succeed("systemctl --user -M tester@.host stop springchick.service")
        was = "was here, on fox On fox, press Enter or here to open it again."
        wait("they were there", lambda: says("red") + says("green") == [f"red {was}", f"green {was}"])
        focus("red")
        desktop("key Return")
        stays(["near"], ["away", "red", "green"])

    with subtest("a place there may be closed from here"):
        desktop("run close-app")
        stays(["near"], ["away", "green"])

    with subtest("opened again there, it is a window there again"):
        fox.succeed("systemctl start greetd")
        with on(fox):
            desktop_is_up()
            stays(["away", "green"])
            focus("green")
            desktop("key Return")
        wait("it is back", lambda: says("green") == ["green window on fox"])
        stays(["near"], ["away", "green"])

    nothing_crashed()
    with on(fox):
        nothing_crashed()
  '';
}
