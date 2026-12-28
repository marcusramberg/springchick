# Who opens a window decides where it goes: the person's comes forward, right
# of the window they are in; an agent's opens beside the agent and leaves the
# person where they are. By every way there is to open one.
#
# Run:  nix build .#checks.x86_64-linux.vm-agents -L
{
  self,
  pkgs,
  rex,
}:

let
  inherit (import ./sessions-support.nix { inherit self pkgs rex; }) mkSessionsTest;

  # A terminal's program that says its name.
  named = pkgs.writeShellScriptBin "named" ''
    printf '\033]2;%s\007' "$1"
    exec sleep 6000
  '';

  starts =
    name: script:
    pkgs.makeDesktopItem {
      inherit name;
      desktopName = name;
      exec = "${pkgs.writeShellScript name script}";
    };
  shows = title: "${pkgs.foot}/bin/foot --app-id=${title} --title=${title} -e sleep";
in
mkSessionsTest {
  name = "springchick-agents";

  # Who comes this way is nobody the desktop knows, as from another machine.
  serverFlags = "--extra-listen http://127.0.0.1:7301 --allow-anonymous";

  extraMachineConfig = {
    environment.systemPackages = [
      pkgs.xdg-utils
      pkgs.glib
      (pkgs.makeDesktopItem {
        name = "claims";
        desktopName = "claims";
        exec = "${pkgs.foot}/bin/foot --app-id=claims --title=claims -e sleep 6000";
        mimeTypes = [
          "application/pdf"
          "video/mp4"
          "text/html"
        ];
      })
      named
      (starts "slow" "sleep 12; exec ${shows "slow"} 6000")
      (starts "splashed" "${shows "splash"} 1; sleep 1; exec ${shows "splashed"} 6000")
    ];
    systemd.tmpfiles.rules = [
      "d /srv/files"
      "f /srv/files/file"
      "f /srv/files/typed"
      "f /srv/files/linked"
      "f /srv/files/opened - - - - words"
      "f /srv/files/gio - - - - words"
      "f /srv/files/secret 0600"
      "d /srv/folder"
      "f /home/tester/picked 0644 tester"
    ];
    xdg.mime.defaultApplications = {
      "x-scheme-handler/http" = "webxy.desktop";
      "image/png" = "claims.desktop";
    };
  };

  testScript = ''
    import base64
    import urllib.parse

    WAYS = {
        "webxy": "webxy {url}",
        "springchick": "springchick page {url}",
        "xdg-open": "xdg-open {url}",
        "rex": "rex open {url}",
        "browser": "$BROWSER {url}",
        "file": "springchick file /srv/files/file",
        "opened": "xdg-open /srv/files/opened",
        "gio": "gio open /srv/files/gio",
        "/srv/folder": "xdg-open /srv/folder",
        "green": "springchick open green",
        "program": "foot --title=program sleep 6000",
        "astray": "env -u REX_BLOCK foot --title=astray sleep 6000",
        "run": "rex run -- named run",
        "split": "rex split -- named split",
    }

    def by(who, way):
        """That one opens the window of that name, in that way. One with an
        address is a page of the session."""
        opened(way, lambda: type_in(who, WAYS[way].format(url=f"{SITE}/{way}.html")))
        assert is_page(way) == ("{url}" in WAYS[way]), sessions()

    def another(name):
        """A window of the one process that has all of these."""
        opened(name, lambda: background(f"footclient --title={name} sleep 6000"))

    def comes(name, where, before):
        """It is right of `where`, and the person still in `before`."""
        window(name)
        row = next(row for row in workspaces() if name in row)
        assert row[row.index(name) - 1] == where, row
        assert front() == before, front()

    with subtest("what the person opens is right of the window they are in, and in front"):
        terminal("shell")
        terminal("last")
        focus("shell")
        app("red")
        assert (workspaces(), front()) == ([["shell", "red", "last"]], "red"), workspaces()
        focus("shell")
        page("one")
        stays(["shell", "one", "red", "last"])
        assert front() == "one"
        close("last")

    with subtest("Rex's file browser is a window, and what is opened in it is right of it"):
        held = json.loads(rex("ls --json"))["sessions"][0]["session_id"]
        layout = {"block": {"flavor": "com.superlogical.fs.browser"}}
        ask = shlex.quote(json.dumps({"session_id": held, "layout": layout}))
        opened("/home/tester", lambda: rex(f"api call session.new_window {ask}"))
        focus("/home/tester")
        opened("picked", lambda: desktop("key Return"))
        stays(["shell", "one", "red", "/home/tester", "picked"])
        assert front() == "picked", front()
        close("picked")
        close("/home/tester")
        stays(["shell", "one", "red"])

    with subtest("a path typed in the omnibar or linked in a terminal opens as a block"):
        focus("shell")
        in_omnibar("/srv/files/typed")
        opened("typed", lambda: desktop("key Return"))
        links("shell", "/srv/files/linked")
        opened("linked", lambda: desktop("key s"))
        stays(["shell", "linked", "typed", "one", "red"], seconds=1)
        assert front() == "linked", front()
        close("linked")
        close("typed")

    with subtest("a folder opens in the file browser, and so does the home folder as Files"):
        focus("shell")
        in_omnibar("files")
        wait("Files is offered", lambda: re.search(r"^\*.*Files$", desktop("sheet"), re.M) is not None)
        opened("/home/tester", lambda: desktop("key Return"))
        asks = {
            "typed": lambda: (in_omnibar("/srv/folder"), desktop("key Return")),
            "pressed": lambda: (links("shell", "-d /srv/folder"), desktop("key s")),
            "said": lambda: type_in("shell", "springchick file /srv/folder"),
            "gio": lambda: type_in("shell", "gio open /srv/folder"),
        }
        for ask in asks.values():
            stays(["shell", "/home/tester", "one", "red"], seconds=1)
            focus("shell")
            opened("/srv/folder", ask)
            stays(["shell", "/srv/folder", "/home/tester", "one", "red"], seconds=1)
            assert (front(), flavors("/srv/folder")) == ("/srv/folder", [FILES]), front()
            close("/srv/folder")
        assert flavors("/home/tester") == [FILES]
        close("/home/tester")

    with subtest("every type of file opens in the viewer, though an app claims it"):
        machine.succeed("truncate -s 300M /srv/files/big.bin")
        texts = {
            "a.pdf": "%PDF-1.4",
            "a.svg": "<svg xmlns='http://www.w3.org/2000/svg'/>",
            "a.mp4": "\0\0\0\x20ftypisom",
            "a.html": "<!doctype html><title>a page</title>",
            "a.zzz": "\x01\x02\x03",
            "empty": "",
            "it's \"50%20\" of a.txt": "words",
        }
        for name, text in texts.items():
            told = shlex.quote(base64.b64encode(text.encode("latin-1")).decode())
            machine.succeed(f"echo {told} | base64 -d > {shlex.quote(f'/srv/files/{name}')}")
        for name in [*texts, "big.bin"]:
            path = f"/srv/files/{name}"
            uri = f"file://{urllib.parse.quote(path)}"
            for opener, what in [("xdg-open", path), ("xdg-open", uri), ("gio open", uri)]:
                focus("shell")
                command = f"{opener} {shlex.quote(what)}"
                opened(name, lambda: type_in("shell", command))
                assert (front(), flavors(name)) == (name, [VIEWER]), (command, front())
                close(name)
        opened("three", lambda: type_in("shell", f"gio open {SITE}/three.html"))
        assert is_page("three")
        close("three")

    with subtest("a type the person has an app of their own for is that app's"):
        for ask in ["xdg-mime query default", "gio mime"]:
            for kind, opener in [("image/png", "claims"), ("video/mp4", "springchick-files")]:
                first = tester(f"XDG_CURRENT_DESKTOP=springchick {ask} {kind}").splitlines()[0]
                assert first.endswith(f"{opener}.desktop"), first

    def told(why):
        desktop("omnibar notices")
        wait(why, lambda: why in desktop("sheet"))
        chord("Control_L", "d")
        wait(f"no more of {why}", lambda: why not in desktop("sheet"))
        desktop("omnibar close")

    with subtest("a file the server may not read opens nothing, and the desktop says why"):
        # Root may read it.
        here = "XDG_RUNTIME_DIR=/run/user/1000 WAYLAND_DISPLAY=springchick-0"
        machine.succeed(f"{here} XDG_CURRENT_DESKTOP=springchick xdg-open /srv/files/secret")
        told("permission denied")
        stays(["shell", "one", "red"])

    with subtest("a path that is not there opens nothing, says so, and leaves no session"):
        desktop(f"go {len(workspaces()) + 1}")
        said = tester("springchick file /srv/none 2>&1 || true")
        assert "no such file or directory" in said, said
        told("no such file or directory")
        stays(["shell", "one", "red"])

    for way in WAYS:
        with subtest(f"what they open from a shell with {way} too"):
            focus("shell")
            by("shell", way)
            stays(["shell", way, "one", "red"], seconds=1)
            assert front() == way, front()
            close(way)

    focus("one")
    agent("bot")

    for way in WAYS:
        for there in ["one", "bot"]:
            with subtest(f"what an agent opens with {way} is beside it, behind {there}"):
                focus(there)
                by("bot", way)
                stays(["shell", "one", "bot", way, "red"], seconds=1)
                assert front() == there, front()
                close(way)

    with subtest("a link it has to ask you for opens beside it, and in front if you stay"):
        for goes_on, before in [([], "two"), (["red"], "red")]:
            focus("one")
            type_in("bot", f"REX_SERVER=http://127.0.0.1:7301 rex open {SITE}/two.html")
            desktop("omnibar notices")
            wait("the question", lambda: "wants to open a link" in desktop("sheet"))
            assert workspaces() == [["shell", "one", "bot", "red"]], workspaces()
            opened("two", lambda: (chord("Shift_L", "Return"), *map(focus, goes_on)))
            stays(["shell", "one", "bot", "two", "red"], seconds=1)
            assert front() == before, front()
            assert is_page("two")
            close("two")
            desktop("omnibar notices")
            chord("Control_L", "d")
            wait("no question", lambda: "wants to open a link" not in desktop("sheet"))
            desktop("omnibar close")

    with subtest("an agent's app is the agent's though another window comes first"):
        focus("one")
        type_in("bot", "springchick open splashed")
        window("splash")
        comes("splashed", "bot", "one")
        close("splashed")

    with subtest("what a program in the background opens is beside its last window, behind"):
        background("foot --server")
        another("first")
        focus("one")
        time.sleep(6)
        another("second")
        comes("second", "first", "one")

    with subtest("also while something an agent started has yet to show a window"):
        type_in("bot", "springchick open slow")
        machine.wait_until_succeeds("pgrep -u tester -f 'sleep 12'", timeout=20)
        another("third")
        machine.succeed("pgrep -u tester -f 'sleep 12'")
        assert front() == "one", front()
        comes("slow", "bot", "one")
        close("slow")

    with subtest("what the person asked for comes behind once they have gone on"):
        focus("shell")
        desktop("open slow")
        focus("one")
        comes("slow", "shell", "one")
        close("slow")

    with subtest("what a terminal opens as it closes comes forward"):
        focus("shell")
        terminal("brief")
        type_in("brief", f"rex open {SITE}/three.html; exit")
        window("three")
        wait("the terminal is gone", lambda: not has("brief"))
        time.sleep(1)
        assert front() == "three", front()
        close("three")

    with subtest("what an agent opens after its terminal has closed leaves the omnibar alone"):
        focus("bot")
        type_in("bot", "setsid sh -c 'sleep 5; exec foot --title=late sleep 6000'")
        close("bot")
        desktop(f"go {len(workspaces()) + 1}")
        wait("the omnibar of an empty workspace", lambda: "closed" not in desktop("sheet"))
        window("late")
        time.sleep(1)
        assert (front(), "closed" in desktop("sheet")) == ("", False), front()

    with subtest("the browser opens on a page, and comes forward with the one that is open"):
        for name in ["one", "three"]:
            if has(name):
                close(name)
                wait(f"{name} is gone", lambda: not has(name))
        focus("shell")
        opened("Web", lambda: desktop("open webxy"))
        assert is_page("Web") and front() == "Web", front()
        focus("shell")
        held = ids()
        desktop("open webxy")
        wait("it is in front", lambda: front() == "Web")
        assert ids() == held, sessions()

    with subtest("a window that is told to be one is no page"):
        focus("shell")
        type_in("shell", f"webxy --window {SITE}/one.html")
        window("one")
        assert front() == "one", front()
        wait("its block is an app's", lambda: any("one" in names for names in sessions()))
        close("one")

    with subtest("a page asked for while the screen is locked is there when it is not"):
        desktop("run lock")
        machine.wait_until_succeeds("journalctl -b | grep -q 'session locked$'", timeout=60)
        opened("two", lambda: type_in("shell", f"webxy {SITE}/two.html"))
        assert is_page("two")

    nothing_crashed()
  '';
}
