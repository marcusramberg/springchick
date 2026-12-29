# A block whose plugin is gone is a window that says so, whatever drew it, so
# that it can be seen and closed.
#
# Run:  nix build .#checks.x86_64-linux.vm-orphans -L
{
  self,
  pkgs,
  rex,
}:

let
  inherit (import ./sessions-support.nix { inherit self pkgs rex; }) mkSessionsTest;
  rexBin = "${rex.packages.${pkgs.stdenv.hostPlatform.system}.default}/bin/rex";
  drawn = pkgs.writeTextDir "drawn.lua" ''
    rex.block_type {
      name = "com.example.drawn.window", title = "Drawn", options = { type = "object" },
      create = function(self) self:set_title("drawn") end,
      draw = function(self, frame) frame:print(1, 1, "drawn by its plugin") end,
    }
  '';
  # The plugin of pages by another name, so that springchick knows no `ui` of
  # its blocks.
  strange = pkgs.writeShellScript "strange" ''
    PATH=${pkgs.gnused}/bin:${pkgs.coreutils}/bin:$PATH
    in=''${REX_PLUGIN_PIPES%,*} out=''${REX_PLUGIN_PIPES#*,}
    made=$(mktemp -d)
    mkfifo "$made/in" "$made/out"
    eval "exec 8<&$in 9>&$out"
    sed -u 's/com\.example\.strange/org.fjordxy.web/g' <&8 >"$made/in" &
    sed -u 's/org\.fjordxy\.web/com.example.strange/g' <"$made/out" >&9 &
    REX_PLUGIN_PIPES=6,7 exec ${pkgs.springchick}/bin/webxy-block 6<"$made/in" 7>"$made/out" 8<&- 9>&-
  '';
  init =
    plugins:
    pkgs.writeText "init.lua" ''
      package.path = "/run/current-system/sw/share/springchick/rex/?.lua;${drawn}/?.lua;" .. package.path
      rex.plugin { name = "wayland", module = "wayland" }
      ${plugins}
    '';
  whole = init ''
    rex.plugin { name = "drawn", module = "drawn" }
    rex.plugin { name = "strange", command = { "${strange}" }, settings = { listen = "127.0.0.1:7299" } }
  '';
in
mkSessionsTest {
  name = "springchick-orphans";
  extraMachineConfig = {
    systemd.user.services.rex.serviceConfig.ExecStart =
      pkgs.lib.mkForce "${rexBin} server run --log-level info --config /var/lib/rexinit/init.lua";
    systemd.tmpfiles.rules = [
      "d /var/lib/rexinit 0755 root root -"
      "L /var/lib/rexinit/init.lua - - - - ${whole}"
    ];
  };

  testScript = ''
    WITH, WITHOUT = "${whole}", "${init ""}"

    def plugins(init):
        machine.succeed(f"ln -sfn {init} /var/lib/rexinit/init.lua")
        rex("config reload")

    def runs_again(unit):
        machine.succeed(f"systemctl --user -M tester@.host restart {unit}.service")

    def looked_for():
        log = "journalctl -b _SYSTEMD_USER_UNIT=rex.service"
        return int(machine.succeed(f"{log} | grep -c netapi_method=session.list_blocks || true"))

    def titles():
        return sorted(w.title for w in on_desktop())

    def new(kind):
        return rex(f"block new -b {block('shell')} -s {block('shell')} com.example.{kind}")

    terminal("shell")
    opened("drawn", lambda: new("drawn.window"))
    new("strange.page")
    time.sleep(3)
    assert titles() == ["drawn", "shell"], titles()

    with subtest("a block that no window stood for has one once its plugin is gone"):
        plugins(WITHOUT)
        wait("a window for it", lambda: titles() == ["drawn", "page", "shell"])

    with subtest("after a restart each says what it was, and is not looked for over and over"):
        runs_again("rex")
        time.sleep(3)
        runs_again("springchick")
        desktop_is_up()
        wait("both", lambda: {"window", "page"} < set(titles()) and len(titles()) == 3)
        time.sleep(5)
        before = looked_for()
        time.sleep(10)
        assert looked_for() == before, f"{looked_for() - before} times in 10 s"
        machine.screenshot("orphans")

    with subtest("each is as before once its plugin is back"):
        plugins(WITH)
        wait("drawn again, and no window", lambda: "drawn" in titles() and len(titles()) == 2)

    with subtest("closed by hand they are gone, and their session ends"):
        plugins(WITHOUT)
        # A block that had a window, and lost it as its plugin came back, gets
        # another only from the next springchick.
        runs_again("springchick")
        desktop_is_up()
        wait("both again", lambda: {"window", "page"} < set(titles()))
        for title in titles():
            close(title)
            wait(f"{title} goes", lambda: not has(title))
        wait("no session is left", lambda: not ids())
  '';
}
