# Columns: on a wide output a workspace's windows tile side by side next to
# the rail. A press focuses a column, the view scrolls to the focused one,
# widths cycle, and the rail's dots go to their workspace.
#
# Run:  nix build .#checks.aarch64-linux.vm-columns -L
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
  name = "springchick-columns";

  # 16:10, so `layout = "auto"` tiles columns.
  resolution = {
    width = 1280;
    height = 800;
    dpi = 1.0;
  };
  extraPythonPackages = p: [ p.pillow ];

  # A null sink gives wpctl something to turn up for the rail's meter.
  extraMachineConfig = {
    services.pipewire = {
      enable = true;
      wireplumber.enable = true;
      extraConfig.pipewire."10-null-sink"."context.objects" = [
        {
          factory = "adapter";
          args = {
            "factory.name" = "support.null-audio-sink";
            "node.name" = "null-sink";
            "media.class" = "Audio/Sink";
            "audio.position" = "FL,FR";
          };
        }
      ];
    };
  };


  packages = [
    pkgs.foot
    redApp
    greenApp
    blueApp
  ];

  testScript = ''
    import os
    import re
    import time

    from PIL import Image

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

    def columns():
        """{toplevel: (x, y, w, h)} of the tiled columns, and the focused one."""
        dbg("settle 3000")
        cols, front = {}, None
        for m in re.finditer(r"([*]?)([0-9]+)@(-?[0-9]+),(-?[0-9]+)[+]([0-9]+)x([0-9]+)", dbg("columns")):
            tid = int(m.group(2))
            cols[tid] = tuple(int(m.group(i)) for i in range(3, 7))
            if m.group(1):
                front = tid
        return cols, front

    def wait_columns(ids, front):
        machine.wait_until_succeeds(
            f"SPRINGCHICK_IPC_SOCK={IPC_SOCK} springchick ipc columns "
            f"| grep -q '[*]{front}@'",
            timeout=15,
        )
        cols, got = columns()
        assert (sorted(cols), got) == (ids, front), (cols, got)
        return cols

    RAIL, GAP, W = 32, 4, 1280

    launch("red", "cc0000")
    launch("green", "00aa00")
    launch("blue", "0000cc")

    # Half the area each; the view has scrolled just far enough for blue.
    cols = wait_columns([1, 2], 2)
    half = (W - RAIL - 3 * GAP) // 2
    assert cols[1][0] == RAIL + GAP, cols
    assert abs(cols[1][2] - half) <= 1 and abs(cols[2][2] - half) <= 1, cols
    assert cols[2][0] + cols[2][2] == W - GAP, cols
    machine.screenshot("01-green-blue")

    img = Image.open(
        os.path.join(os.environ.get("out", "."), "01-green-blue.png")
    ).convert("RGB")

    def at(x, y):
        return img.getpixel((x, y))

    def middle(rect):
        x, y, w, h = rect
        return at(x + w // 2, y + h // 2)

    # Both windows are drawn, each in its own column and sized to it: the
    # gap between them and the rail show neither.
    g, b = middle(cols[1]), middle(cols[2])
    assert g[1] > 80 and g[0] < 40 and g[2] < 40, f"green column shows {g}"
    assert b[2] > 150 and b[0] < 40 and b[1] < 40, f"blue column shows {b}"
    assert g[1] < 0xAA, f"the unfocused column is not dimmed: {g}"
    y = cols[1][1] + cols[1][3] // 2
    gap = at(cols[1][0] + cols[1][2] + GAP // 2, y)
    assert max(gap) < 80, f"a window spills into the gap: {gap}"
    assert max(at(RAIL // 2, 100)) < 80, "something covers the rail"
    # The rail's dots: this workspace and the empty one.
    lit = [yy for yy in range(56, 100) if max(at(RAIL // 2, yy)) > 100]
    assert lit, "no workspace dots on the rail"
    clock = [yy for yy in range(8, 48) if any(min(at(xx, yy)) > 100 for xx in range(4, RAIL - 4))]
    assert clock, "no clock on the rail"

    # Three fingers swipe the row as they do on a touchpad, the first of
    # them down on the other column: the focus goes one column their way.
    dbg("tswipe 640 400 840 400 1500 0 3")
    wait_columns([1, 2], 1)
    dbg("tswipe 500 400 300 400 1500 0 3")
    wait_columns([1, 2], 2)

    # A press on another column focuses it; nothing scrolls.
    x, y, w, h = cols[1]
    dbg(f"tap {x + w // 2} {y + h // 2}")
    wait_columns([1, 2], 1)
    assert workspaces() == "ok app *0 [1] 2 /", workspaces()

    # Stepping left scrolls only as far as red needs.
    dbg("action window-left")
    cols = wait_columns([0, 1], 0)
    assert cols[0][0] == RAIL + GAP, cols
    dbg("action window-left")  # the end of the row
    wait_columns([0, 1], 0)

    # Two thirds: green is pushed partly off the right edge.
    dbg("action cycle-column-width")
    machine.wait_until_succeeds(
        f"SPRINGCHICK_IPC_SOCK={IPC_SOCK} springchick ipc columns | grep -q '[*]0@36,[0-9]*+825x'",
        timeout=15,
    )
    machine.screenshot("02-red-two-thirds")

    dbg("tap 16 300")
    assert workspaces() == "ok app *[0] 1 2 /", workspaces()
    dbg("tap 16 86")
    assert workspaces().startswith("ok home ") and workspaces().endswith("*"), workspaces()
    machine.screenshot("03-empty-workspace")
    dbg("tap 16 66")
    wait_front("red")
    assert workspaces() == "ok app *[0] 1 2 /", workspaces()

    # A workspace below, by key; the rail tracks it.
    dbg("action move-window-down")
    cols = wait_columns([0], 0)
    assert workspaces() == "ok app [1] 2 / *[0] /", workspaces()
    dbg("action workspace-up")
    wait_columns([1, 2], 1)
    machine.screenshot("04-back-up")

    # Volume shows in the rail, not on the right edge.
    WPCTL = "runuser -u tester -- env XDG_RUNTIME_DIR=/run/user/1000 wpctl"
    machine.wait_until_succeeds(f"{WPCTL} get-volume @DEFAULT_SINK@ | grep -q Volume", timeout=30)
    machine.succeed(f"{WPCTL} set-volume @DEFAULT_SINK@ 0.4")
    dbg("action volume-up")
    # Inside the 1.5 s hold; `settle` would wait out the fade.
    time.sleep(0.4)
    machine.screenshot("05-rail-volume")
    shot = Image.open(os.path.join(machine.out_dir, "05-rail-volume.png")).convert("RGB")
    w, h = shot.size

    def rgb(x, y) -> tuple[int, ...]:
        px = shot.getpixel((x, y))
        assert isinstance(px, tuple)
        return px

    # The meter's lit fill, down the rail's middle (rail 32 px at dpi 1). It
    # stands on the topmost icon, wherever this machine's stack ends, and is
    # taller than any icon or digit.
    lit = longest = 0
    for y in range(h):
        lit = lit + 1 if min(rgb(16, y)) > 120 else 0
        longest = max(longest, lit)
    assert longest > 40, f"no rail meter: the longest lit run is {longest} px"
    edge = rgb(w - 30, int(h * 0.30))
    assert min(edge) < 200, f"the edge bar showed too: {edge}"
    machine.sleep(3)  # let it fade

    machine.fail(
        "journalctl -b | grep -iE 'panicked at|SIGSEGV|SIGABRT|stack backtrace|segfault'"
    )
  '';
}
