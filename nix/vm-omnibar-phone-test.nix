# The omnibar on a phone, by touch and the on-screen keyboard alone: a
# pull-down on Home opens it with the keyboard under it, the keys type into
# its field, a tap on a row opens the app and a second pick brings the same
# window back, the keyboard's return opens the first row, a tap on Home's
# foot opens it too, in the mode a swipe along it left there, and a touch
# below it puts it away. A finger held on an app's row lifts the app, to be
# dragged onto Home.
#
# Run:  nix build .#checks.aarch64-linux.vm-omnibar-phone -L
{ self, pkgs }:

let
  inherit (import ./test-support.nix { inherit self pkgs; }) mkTest phone;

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
  name = "springchick-omnibar-phone";

  packages = [
    pkgs.foot
    (colorApp "red" "cc0000")
    (colorApp "green" "00aa00")
    (colorApp "blue" "0000cc")
  ];
  # An icon, so Home is a page with empty space to pull down on.
  homePages = [ [ "blue" ] ];

  # QEMU's USB keyboard would count as one attached, and a phone with a
  # keyboard gets no keys on its screen.
  extraMachineConfig = {
    services.udev.extraRules = ''
      SUBSYSTEM=="input", ATTRS{name}=="QEMU QEMU USB Keyboard", ENV{LIBINPUT_IGNORE_DEVICE}="1"
    '';
  };

  testScript = ''
    import re

    IPC_SOCK = "/run/user/1000/springchick-ipc.sock"
    IPC = f"SPRINGCHICK_IPC_SOCK={IPC_SOCK} springchick ipc"
    USER = "systemctl --user -M tester@.host"
    W = ${toString phone.width}
    H = ${toString phone.height}
    DPI = ${toString phone.dpi}

    def dbg(line):
        return machine.succeed(f"{IPC} {line}").strip()

    def wait(line, pattern, timeout=30):
        try:
            machine.wait_until_succeeds(f"{IPC} {line} | grep -qE '{pattern}'", timeout=timeout)
        except Exception:
            raise Exception(f"{line}: want {pattern!r}, got {dbg(line)!r}")

    def sheet():
        """The sheet's mode, rect and field, then its rows; None when closed."""
        out = dbg("sheet")
        if out == "ok closed":
            return None
        # The command line prints a record a line.
        records = out[3:].splitlines()
        head = re.match(r"(\w+) (\d+),(\d+)\+(\d+)x(\d+) ?(.*)", records[0])
        assert head is not None, out
        rows = []
        for r in records[1:]:
            m = re.match(r"(\*?)(\d+),(\d+)\+(\d+)x(\d+) (\w+) (.*)", r)
            assert m is not None, r
            x, y, w, h = (int(m.group(i)) for i in range(2, 6))
            rows.append({"on": m.group(1) == "*", "rect": (x, y, w, h),
                         "kind": m.group(6), "name": m.group(7)})
        return {
            "mode": head.group(1),
            "rect": tuple(int(head.group(i)) for i in range(2, 6)),
            "field": head.group(6),
            "rows": rows,
        }

    def open_sheet():
        s = sheet()
        assert s is not None, "the omnibar is closed"
        return s

    def osk_layer():
        """The keyboard's layer surface in logical px, or None."""
        m = re.search(r"ns=osk layer=overlay geo=(\d+),(\d+)\+(\d+)x(\d+)", dbg("layers"))
        return tuple(int(g) for g in m.groups()) if m else None

    def wait_keyboard(up):
        wait("keyboard", "^ok up$" if up else "^ok down$")
        if up:
            wait("layers", "ns=osk layer=overlay geo=[0-9]")
        dbg("settle 5000")

    def wait_keyboard_gone():
        # On Home, where no text field holds it up: foot would, as a terminal does.
        wait_keyboard(False)
        machine.wait_until_fails(f"{IPC} layers | grep -q ns=osk", timeout=30)
        dbg("settle 5000")

    # Mirrored from crates/sc-osk/src/grid.rs: a bar 0.8 of a row over four
    # rows of keys, ten units wide inside 3px of padding, then the blank band
    # under the keys that sc_layout::bar_rect gives the pill.
    LETTERS = ["qwertyuiop", "asdfghjkl", "zxcvbnm"]
    BAND = int(H / DPI * 0.03)

    def tap_key(name):
        layer = osk_layer()
        assert layer is not None, "no keyboard to tap"
        x, y, w, h = layer
        row_h = (h - BAND) / 4.8
        bar_h = 0.8 * row_h
        avail = w - 6
        unit = avail / 10
        if name == "return":
            kx, ky = 3 + avail - 1.25 * unit, bar_h + 3.5 * row_h
        else:
            i = next(i for i, row in enumerate(LETTERS) if name in row)
            row = LETTERS[i]
            x0 = 3 + (avail - len(row) * unit) / 2
            kx, ky = x0 + (row.index(name) + 0.5) * unit, bar_h + (i + 0.5) * row_h
        dbg(f"tap {int((x + kx) * DPI)} {int((y + ky) * DPI)}")

    def type_keys(word):
        for c in word:
            tap_key(c)
        wait("sheet", f"^ok launch [0-9,+x]+ {word}$")
        dbg("settle 3000")

    def tap_row(s, name):
        row = next(r for r in s["rows"] if r["name"] == name)
        x, y, w, h = row["rect"]
        dbg(f"tap {x + w // 2} {y + h // 2}")

    def pull_down():
        # A finger on empty Home, dragged down a quarter of the screen.
        dbg(f"tswipe {W // 2} {int(H * 0.45)} {W // 2} {int(H * 0.70)} 300")
        wait("sheet", "^ok launch ")
        wait_keyboard(True)

    def go_home():
        # A flick up from the pill.
        dbg(f"tswipe {W // 2} {H - 12} {W // 2} {int(H * 0.3)} 150")
        wait("workspaces", "^ok home ")
        dbg("settle 5000")

    def shot(name):
        # A frame of now: the sheet's slide ends between two on llvmpipe.
        dbg(f"screenshot /tmp/{name}.png")
        machine.screenshot(name)

    def windows(app):
        return [w for w in dbg("windows")[3:].splitlines() if f" {app} " in w]

    # The restart that seeds Home leaves sc-osk exited: it ends cleanly with
    # its compositor, and its unit restarts only on failure. Caught in its
    # first roundtrip it panics instead, so the journal counts from here.
    since = machine.succeed("date '+%Y-%m-%d %H:%M:%S'").strip()
    machine.succeed(f"{USER} start sc-osk.service")
    machine.wait_until_succeeds("journalctl -b | grep -F 'springchick osk'", timeout=30)
    machine.fail("journalctl -b | grep -F 'no /dev/uinput'")
    dbg("settle 3000")
    assert dbg("keyboard") == "ok down"
    assert osk_layer() is None
    shot("01-home")
    assert dbg("workspaces").startswith("ok home"), dbg("workspaces")

    # Pulled down on Home: the omnibar, and the keyboard for it.
    pull_down()
    s = open_sheet()
    shot("02-pulled-down")
    assert s["field"] == "" and s["rows"], s
    sx, sy, sw, sh = s["rect"]
    layer = osk_layer()
    assert layer is not None
    keys_top = int(layer[1] * DPI)
    assert (sx, sw) == (0, W), f"the sheet has the screen's width: {s['rect']}"
    assert sy + sh <= keys_top, f"the sheet ends above the keys: {s['rect']} over {keys_top}"
    for row in s["rows"]:
        x, y, w, h = row["rect"]
        assert h >= 44 * DPI, f"a row is a finger high: {row}"
        assert w == W, f"a row has the width: {row}"
        assert y + h <= keys_top, f"a row is clear of the keys: {row}"

    # The keys type into its field, and the matches are listed best first.
    type_keys("re")
    s = open_sheet()
    shot("03-typed-re")
    apps = [r["name"] for r in s["rows"] if r["kind"] == "app"]
    assert apps == ["red", "green"], apps
    assert s["rows"][0]["name"] == "red" and s["rows"][0]["on"], s["rows"][0]
    assert all(r["rect"][1] + r["rect"][3] <= keys_top for r in s["rows"]), s

    # A tap on a row opens the app as the finger lifts, and the sheet goes.
    # The keyboard is the terminal's now: the shell asks for it no more.
    tap_row(s, "red")
    wait("windows", " red ")
    wait("workspaces", r"^ok app \*\[[0-9]+\] /")
    assert sheet() is None
    wait_keyboard(False)
    shot("04-red-open")
    assert len(windows("red")) == 1, dbg("windows")

    # Picked again, the same window comes back: a phone opens no second one.
    go_home()
    pull_down()
    type_keys("re")
    tap_row(open_sheet(), "red")
    wait("workspaces", "^ok app ")
    wait_keyboard(False)
    machine.sleep(3)
    assert len(windows("red")) == 1, dbg("windows")

    # The foot names the mode a tap opens the omnibar in, and a swipe along
    # its bar steps it: left for the next, right for the one before.
    go_home()
    wait("foot", "^ok rest launch .* 0[0-9]/0[0-9] unread=")
    rest = re.match(r"ok rest \w+ (\d+),(\d+)\+(\d+)x(\d+)", dbg("foot"))
    assert rest is not None, dbg("foot")
    # sc_config::style::foot: the bar is 56 high under a hairline.
    BAR_Y = int(rest.group(2)) + int((1 + 28) * DPI)
    dbg(f"swipe {int(W * 0.7)} {BAR_Y} {int(W * 0.3)} {BAR_Y} 200")
    wait("foot", "^ok rest overview ")
    dbg(f"tap {W // 2} {BAR_Y}")
    wait("sheet", "^ok overview ")
    dbg("omnibar close")
    wait("sheet", "^ok closed")
    dbg(f"swipe {int(W * 0.3)} {BAR_Y} {int(W * 0.7)} {BAR_Y} 200")
    wait("foot", "^ok rest launch ")
    shot("05-foot")
    # A tap on it opens the omnibar, and return runs the first row.
    dbg(f"tap {W // 2} {BAR_Y}")
    wait("sheet", "^ok launch ")
    wait_keyboard(True)
    type_keys("gre")
    shot("06-typed-gre")
    assert open_sheet()["rows"][0]["name"] == "green"
    tap_key("return")
    wait("windows", " green ")
    wait("workspaces", "^ok app ")
    assert sheet() is None
    wait_keyboard(False)
    shot("07-green-open")

    # Open once more and away without choosing: a touch below the sheet,
    # which under the keys is the pill's band.
    go_home()
    before = dbg("windows")
    pull_down()
    type_keys("b")
    shot("08-open-again")
    dbg(f"tap {W // 2} {H - 8}")
    wait("sheet", "^ok closed$")
    wait_keyboard_gone()
    shot("09-dismissed")
    assert dbg("windows") == before, f"{before!r} -> {dbg('windows')!r}"
    assert dbg("workspaces").startswith("ok home"), dbg("workspaces")

    # Nothing above may leave the compositor drawing frames for ever.
    wait("busy", "idle")

    # Held for half a second, an app's row is lifted off the sheet as its
    # icon, under the same finger: dragged onto blue's place and let go
    # there, it stays, before blue, and nothing opens.
    JOURNAL = "journalctl -b _SYSTEMD_USER_UNIT=springchick.service"
    place = re.search(r"icons=blue@(\d+),(\d+)", dbg("home"))
    assert place is not None, dbg("home")
    bx, by = int(place.group(1)), int(place.group(2))
    pull_down()
    type_keys("gre")
    row = next(r for r in open_sheet()["rows"] if r["name"] == "green")
    x, y, w, h = row["rect"]
    # At rest for 0.9 s, then five seconds on the way: long enough to be
    # caught half way.
    machine.succeed(
        f"({IPC} tswipe {x + w // 2} {y + h // 2} {bx} {by} 5000 900 > /tmp/drag.out 2>&1 &)"
    )
    machine.wait_until_succeeds(f"{JOURNAL} | grep -qF 'search drag lifted app_id=green'", timeout=15)
    machine.screenshot("10-mid-drag")
    assert sheet() is None, "the sheet closes as the app is lifted"
    machine.wait_until_succeeds("grep -q '^ok' /tmp/drag.out", timeout=30)
    machine.wait_until_succeeds(
        f"{JOURNAL} | grep -qE 'arrange drop app_id=green action=Reorder'", timeout=15
    )
    # Arranging wiggles the icons for as long as it lasts: nothing settles.
    machine.sleep(1)
    shot("11-dropped")
    home = dbg("home")
    assert "page0=green blue" in home.splitlines(), home
    assert f"green@{bx},{by}" in home, home
    assert "arrange=true" in home, home
    assert dbg("windows") == before, f"{before!r} -> {dbg('windows')!r}"
    assert dbg("workspaces").startswith("ok home"), dbg("workspaces")
    assert dbg("keyboard") == "ok down"

    # A still tap on empty Home ends the arranging. The icons a reorder
    # moved never quite settle (their springs stop a few float steps short,
    # as after any arrange drop), so that alone may keep frames coming.
    dbg(f"tap {W // 2} {int(H * 0.6)}")
    wait("home", "arrange=false")
    machine.sleep(2)
    wait("busy", "^ok (idle|grid-springs) ")
    assert sheet() is None

    machine.succeed(f"{USER} is-active sc-osk.service")
    machine.fail(
        f"journalctl -b --since '{since}'"
        " | grep -iE 'panicked at|SIGSEGV|SIGABRT|stack backtrace|segfault'"
    )
  '';
}
