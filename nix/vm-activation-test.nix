# xdg-activation policy with a real GTK4 app: a window that presents itself
# from the background (what a chat app does on a new message) stays where it
# is; the app in front may still raise another window (a link click).
#
# Run:  nix build .#checks.aarch64-linux.vm-activation -L
{ self, pkgs }:

let
  inherit (import ./test-support.nix { inherit self pkgs; }) mkTest;

  # One typelib dir, so bare python3 + pygobject can load GTK4 without
  # wrapGAppsHook.
  giEnv = pkgs.buildEnv {
    name = "gtk4-gi-typelibs";
    paths = [
      pkgs.gtk4
      pkgs.glib.out
      pkgs.pango.out
      pkgs.gdk-pixbuf
      pkgs.graphene
      pkgs.harfbuzz
      pkgs.gobject-introspection
    ];
  };

  pythonEnv = pkgs.python3.withPackages (ps: [ ps.pygobject3 ]);

  # Two windows; SIGUSR1 presents the first, which is how GTK asks for
  # activation. SIGUSR2 opens one of the entry One, then one of the entry
  # Other, and each says so a while after, as LibreOffice's one process does.
  pingPy = pkgs.writeText "gtk-ping-demo.py" ''
    import signal
    import gi
    gi.require_version("Gtk", "4.0")
    gi.require_version("GdkWayland", "4.0")
    from gi.repository import GdkWayland, Gtk, GLib  # noqa: F401

    def on_activate(app):
        first = Gtk.ApplicationWindow(application=app, title="ping-first")
        first.present()

        def open_second():
            Gtk.ApplicationWindow(application=app, title="ping-second").present()
            return False

        # After the first has mapped, so the toplevel ids are in this order.
        GLib.timeout_add(3000, open_second)

        def ping():
            first.present()
            return True

        entries = iter(["org.springchick.One", "org.springchick.Other"])

        def open_next():
            entry = next(entries)
            window = Gtk.ApplicationWindow(application=app, title=entry)

            def say():
                window.get_surface().set_application_id(entry)
                return False

            window.connect("map", lambda _: GLib.timeout_add(150, say))
            window.present()
            return True

        GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR1, ping)
        GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR2, open_next)

    app = Gtk.Application(application_id="org.springchick.PingDemo")
    app.connect("activate", on_activate)
    app.run(None)
  '';

  gtkPingApp = pkgs.writeShellApplication {
    name = "gtk-ping-demo";
    runtimeInputs = [ pythonEnv ];
    text = ''
      export GI_TYPELIB_PATH="${giEnv}/lib/girepository-1.0"
      export GDK_BACKEND=wayland
      # The cairo renderer is reliable over llvmpipe.
      export GSK_RENDERER=cairo
      exec python3 ${pingPy}
    '';
  };

  entry =
    name:
    pkgs.makeDesktopItem {
      name = "org.springchick.${name}";
      desktopName = name;
      exec = "systemctl --user kill -s USR2 gtk-ping.service";
    };
in
mkTest {
  name = "springchick-activation";

  packages = [
    pkgs.foot
    gtkPingApp
    (entry "One")
    (entry "Other")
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
    REFUSED = "activation token refused"

    def dbg(line):
        return machine.succeed(
            f"SPRINGCHICK_IPC_SOCK={IPC_SOCK} springchick ipc {line}"
        ).strip()

    def wait_front(tid):
        machine.wait_until_succeeds(
            f"{JOURNAL} "
            r"""| grep -oE 'state changed to App \{ toplevel: [0-9]+' """
            f"| tail -1 | grep -qE 'toplevel: {tid}$'",
            timeout=40,
        )

    def workspaces():
        dbg("settle 3000")
        return dbg("workspaces")

    def refusals():
        return int(machine.succeed(f"{JOURNAL} | grep -cF '{REFUSED}' || true").strip())

    def ping():
        machine.succeed("systemctl --user -M tester@.host kill -s USR1 gtk-ping.service")

    # Toplevels 0 and 1 are the GTK app's windows, 2 is foot, in front.
    machine.succeed(
        f"systemd-run --user -M tester@.host --collect --unit=gtk-ping "
        f"--setenv=WAYLAND_DISPLAY={sock} $(command -v gtk-ping-demo)"
    )
    wait_front(1)
    machine.succeed(
        f"systemd-run --user -M tester@.host --collect --unit=front "
        f"--setenv=WAYLAND_DISPLAY={sock} $(command -v foot) -e sleep 6000"
    )
    wait_front(2)
    assert workspaces() == "ok app *0 1 [2] /", workspaces()

    # From the background: refused, and foot stays in front.
    # (GTK already asked once at startup, for a window not yet mapped.)
    before = refusals()
    ping()
    machine.wait_until_succeeds(
        f"test $({JOURNAL} | grep -cF '{REFUSED}') -gt {before}", timeout=30
    )
    assert workspaces() == "ok app *0 1 [2] /", workspaces()
    machine.screenshot("01-background-ping-ignored")

    # Quick-switch to the app's second window: now it is the app in front,
    # and may raise its first.
    dbg("swipe 360 1418 608 1418 500")
    wait_front(1)
    before = refusals()
    ping()
    wait_front(0)
    assert workspaces() == "ok app *[0] 1 2 /", workspaces()
    assert refusals() == before, refusals()
    machine.screenshot("02-front-app-raised-its-window")

    # Launched with another app in front, each comes forward as what it is.
    for tid, name in [(3, "org.springchick.One"), (4, "org.springchick.Other")]:
        dbg("focus 2")
        wait_front(2)
        dbg(f"open {name}")
        wait_front(tid)
        front = [line for line in dbg("windows").splitlines() if f"*{tid} " in line]
        assert front and f" {name} " in front[0], dbg("windows")

    machine.fail(
        "journalctl -b | grep -iE 'panicked at|SIGSEGV|SIGABRT|stack backtrace|segfault'"
    )
  '';
}
