# One page with a window on two machines: what is browsed in either is what
# both show.
#
# Run:  nix build .#checks.x86_64-linux.vm-one-page -L
{
  self,
  pkgs,
  rex,
}:

let
  inherit (import ./sessions-support.nix { inherit self pkgs rex; }) fox mkSessionsTest;

  site = pkgs.runCommand "pages" { } ''
    mkdir $out
    for page in one two three; do
      echo "<title>$page</title><h1>$page</h1>" > $out/$page.html
    done
    cat > $out/link.html <<'END'
    <title>link</title><a href="one.html" style="position: fixed; inset: 0">one</a>
    END
    cat > $out/form.html <<'END'
    <title>form</title><textarea autofocus style="position: fixed; inset: 0"></textarea>
    <script>
      addEventListener("input", () => (document.title = "form with words"));
      addEventListener("beforeunload", (event) => event.preventDefault());
    </script>
    END
    # Every engine lands somewhere of its own.
    cat > $out/apart.html <<'END'
    <script>
      history.replaceState(null, "", "?" + Math.random());
      document.title = "landed " + location.search;
    </script>
    END
  '';
in
mkSessionsTest {
  name = "springchick-one-page";
  desktops = [
    "machine"
    "fox"
  ];
  serverFlags = fox.flags;

  extraMachineConfig = {
    imports = [ fox.here ];
    virtualisation.qemu.options = [
      "-device qemu-xhci,id=xhci"
      "-device usb-mouse,bus=xhci.0"
    ];
  };
  otherNodes.fox = {
    imports = [ fox.there ];
    systemd.services.pages = {
      wantedBy = [ "multi-user.target" ];
      serviceConfig.ExecStart = "${pkgs.darkhttpd}/bin/darkhttpd ${site} --port 8001 --addr 127.0.0.1";
    };
  };

  testScript = ''
    def far(cmd):
        with on(fox):
            return rex(cmd)

    def page_title():
        titles = [w.title for w in on_desktop() if w.title not in ["near", "away"]]
        return titles[0] if titles else ""

    def shows(node, title, seconds=20):
        with on(node):
            wait(f"{node.name} shows {title}", lambda: page_title() == title, seconds)

    def both_show(title):
        for node in [machine, fox]:
            shows(node, title)

    def state():
        there = block("page")
        return json.loads(far(f"block call -s {there} -b {there} state '{{}}'"))

    def revision():
        return state()["revision"]

    def is_still(seconds):
        time.sleep(3)
        was = revision()
        time.sleep(seconds)
        assert revision() == was, f"{was}, then {revision()}"

    def types(text):
        named = {":": ["Shift_L", "semicolon"], "/": ["slash"], ".": ["period"]}
        for letter in text:
            chord(*named.get(letter, [letter]))

    def browses(node, name):
        """By its address field."""
        with on(node):
            focus(page_title())
            chord("Control_L", "l")
            types(f"127.0.0.1:8001/{name}.html")
            desktop("key Return")

    def goes(node, way):
        """From the address field: a page that has the keyboard keeps Alt+Left."""
        with on(node):
            focus(page_title())
            chord("Control_L", "l")
            chord("Alt_L", way)

    fox.wait_for_unit("tls.service")
    fox.wait_for_open_port(8001)
    with on(fox):
        desktop_is_up()
        terminal("away")
        desktop("rename alpha")
        opened("page", lambda: desktop("page about:blank"), titled=False)
    servers.append(far)
    terminal("near")
    desktop("host-add fox")
    attach("alpha")
    both_show("Web")

    with subtest("browsed on one, the other goes there, and stays behind what is in front"):
        with on(fox):
            focus("away")
        browses(machine, "one")
        both_show("one")
        with on(fox):
            assert front() == "away", front()
            fox.screenshot("followed")
        machine.screenshot("browsed")

    with subtest("and the other way"):
        browses(fox, "two")
        both_show("two")

    with subtest("back on one is back on the other, which has the same way forward"):
        browses(fox, "three")
        both_show("three")
        goes(machine, "Left")
        both_show("two")
        goes(fox, "Left")
        both_show("one")
        goes(machine, "Right")
        both_show("two")

    with subtest("with no one at either, the block stands still"):
        is_still(10)

    with subtest("two engines that land apart do not send each other on"):
        browses(machine, "apart")
        for node in [machine, fox]:
            with on(node):
                wait(f"{node.name} has landed", lambda: page_title().startswith("landed ?"))
        is_still(10)
        here = page_title()
        with on(fox):
            assert page_title().startswith("landed ?") and page_title() != here, here
        assert here.removeprefix("landed ") in state()["url"], (here, state())

    with subtest("an address half typed stays, and is gone to from there"):
        with on(fox):
            focus(page_title())
            chord("Control_L", "l")
            types("127.0.0.1:8001/th")
        browses(machine, "one")
        both_show("one")
        with on(fox):
            types("ree.html")
            desktop("key Return")
        both_show("three")

    with subtest("a tap and a click in a page that followed are of someone who uses it"):
        browses(machine, "link")
        both_show("link")
        with on(fox):
            focus("link")
            desktop("tap 960 500")
        both_show("one")
        browses(fox, "link")
        both_show("link")
        focus("link")
        assert isinstance(machine, QemuMachine)
        mice = machine.send_monitor_command("info mice").splitlines()
        usb = [m for m in mice if "#" in m and "absolute" not in m][-1]
        machine.send_monitor_command(f"mouse_set {usb.split('#')[1].split(':')[0]}")
        for step in ["200 200"] * 20 + ["-20 -20"] * 5:
            machine.send_monitor_command(f"mouse_move {step}")
            time.sleep(0.05)
        for button in ["1", "0"]:
            machine.send_monitor_command(f"mouse_button {button}")
            time.sleep(0.2)
        both_show("one")

    with subtest("a page that asks before it is left is left"):
        browses(machine, "form")
        both_show("form")
        with on(fox):
            focus("form")
            desktop("tap 960 500")
            types("abc")
            wait("the words are there", lambda: page_title() == "form with words")
        browses(machine, "two")
        both_show("two")

    with subtest("a window whose server was away goes where its page is by then"):
        fox.succeed("systemctl stop tls.service")
        time.sleep(3)
        browses(fox, "three")
        shows(fox, "three")
        time.sleep(3)
        assert page_title() == "two", page_title()
        fox.succeed("systemctl start tls.service")
        shows(machine, "three", 90)
        shows(fox, "three")
        is_still(10)

    nothing_crashed()
    with on(fox):
        nothing_crashed()
  '';
}
