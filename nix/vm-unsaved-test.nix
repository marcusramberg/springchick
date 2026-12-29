# An app that is closed by hand may ask about unsaved work first: its window
# stays until it lets go of it, however it was closed.
#
# Run:  nix build .#checks.x86_64-linux.vm-unsaved -L
{
  self,
  pkgs,
  wide,
}:

let
  inherit (import ./test-support.nix { inherit self pkgs; }) mkTest;

  giEnv = pkgs.buildEnv {
    name = "gtk4-gi-typelibs";
    paths = [
      pkgs.gtk4 # Gtk/Gdk/Gsk/GdkWayland-4.0
      pkgs.glib.out # GLib/GObject/Gio-2.0 (typelibs live in the `out` output)
      pkgs.pango.out # Pango/PangoCairo-1.0 (typelibs live in the `out` output)
      pkgs.gdk-pixbuf # GdkPixbuf-2.0
      pkgs.graphene # Graphene-1.0
      pkgs.harfbuzz # HarfBuzz-0.0
      pkgs.gobject-introspection # cairo-1.0 and friends
    ];
  };

  pythonEnv = pkgs.python3.withPackages (ps: [ ps.pygobject3 ]);

  # A window that asks before it closes, as an editor does with unsaved work.
  unsaved = pkgs.writeText "unsaved.py" ''
    import gi
    gi.require_version("Gtk", "4.0")
    from gi.repository import Gtk

    def on_activate(app):
        win = Gtk.ApplicationWindow(application=app, title="unsaved")

        def ask(_):
            dlg = Gtk.Window(transient_for=win, modal=True, title="save")
            button = Gtk.Button(label="Cancel")
            button.connect("clicked", lambda _: dlg.close())
            dlg.set_child(button)
            dlg.present()
            return True

        win.connect("close-request", ask)
        win.present()

    app = Gtk.Application(application_id="org.example.Unsaved")
    app.connect("activate", on_activate)
    app.run(None)
  '';
  editor = pkgs.writeShellApplication {
    name = "editor";
    runtimeInputs = [ pythonEnv ];
    text = ''
      export GI_TYPELIB_PATH="${giEnv}/lib/girepository-1.0"
      export GDK_BACKEND=wayland GSK_RENDERER=cairo
      exec python3 ${unsaved}
    '';
  };
in
mkTest (
  {
    name = "springchick-unsaved";
    packages = [ pkgs.foot ];
    testScript = ''
      import re
      import time

      machine.wait_for_unit("multi-user.target")
      machine.wait_until_succeeds(
          "systemctl --user -M tester@.host is-active springchick.service", timeout=90
      )
      sock = machine.succeed("basename $(ls /run/user/1000/springchick-*.lock) .lock").strip()
      IPC = "SPRINGCHICK_IPC_SOCK=/run/user/1000/springchick-ipc.sock springchick"
      machine.wait_until_succeeds("ls /run/user/1000/springchick-ipc.sock", timeout=30)

      def desktop(verb):
          return machine.succeed(f"{IPC} {verb}").strip().removeprefix("ok").strip()

      def windows():
          rows = re.findall(r"^\s*\*?(\d+) \d+ \S+ ?(.*)$", desktop("windows"), re.M)
          return {title: id for id, title in rows}

      def run(unit, command):
          machine.succeed(
              f"systemd-run --user -M tester@.host --collect --unit={unit} "
              f"--setenv=WAYLAND_DISPLAY={sock} -- {command}"
          )

      def wait(what, holds):
          for _ in range(40):
              if holds():
                  return True
              time.sleep(0.5)
          print(f"NOTE never: {what}: {desktop('windows')!r}")
          return False

      def show(what):
          desktop("settle 3000")
          print(f"NOTE {what}: {windows()} {desktop('workspaces')}")
          machine.screenshot(what.replace(" ", "-"))

      lost = []

      def refuses(how, close):
          """The app is asked to close, asks in turn, and is told to stay."""
          if "unsaved" not in windows():
              run("again-" + how, "${editor}/bin/editor")
              wait("it is back", lambda: "unsaved" in windows())
          desktop(f"focus {windows()['unsaved']}")
          desktop("settle 3000")
          show(how + " before")
          close()
          if not wait("it asks", lambda: "save" in windows()):
              lost.append(how + ": the question")
              return
          machine.sleep(1)
          show(how + " asked")
          front = re.search(r"^\s*\*\d+ \d+ \S+ save$", desktop("windows"), re.M)
          if how == "key" and not (front and desktop("workspaces").startswith("app")):
              lost.append("key: the question in front")
          if "unsaved" not in windows():
              lost.append(how + ": the window as it asks")
          desktop(f"focus {windows()['save']}")
          desktop("settle 3000")
          desktop("key Return")
          wait("the question goes", lambda: "save" not in windows())
          machine.sleep(1)
          show(how + " cancelled")
          if "unsaved" not in windows():
              lost.append(how + ": the window for good")

      def cross():
          W, H = ${if wide then "1280, 800" else "720, 1440"}
          desktop(f"swipe {W // 2} {int(H * 0.985)} {W // 2} {int(H * 0.71)} 800")
          desktop("settle 3000")
          show("the switcher")
          # The cross over the card in front.
          desktop(f"tap {int(W * 0.86)} {int(H * 0.14)}")

      run("editor", "${editor}/bin/editor")
      assert wait("its window", lambda: "unsaved" in windows())
      refuses("key", lambda: desktop("run close-app"))
      ${if wide then "" else ''refuses("cross", cross)''}

      run("plain", "$(command -v foot) -T plain -e sleep 6000")
      wait("a plain window", lambda: "plain" in windows())
      desktop(f"focus {windows()['plain']}")
      desktop("settle 3000")
      desktop("run close-app")
      assert wait("a window that asks nothing goes", lambda: "plain" not in windows())
      show("plain closed")
      print(f"NOTE lost: {lost}")
      assert not lost, lost
    '';
  }
  // pkgs.lib.optionalAttrs wide {
    resolution = {
      width = 1280;
      height = 800;
      dpi = 1.0;
    };
  }
)
