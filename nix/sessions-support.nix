# A desktop beside a real Rex server, for the checks of what a workspace and
# its session must agree on. `sessions.py` is what they drive it with.
{
  self,
  pkgs,
  rex,
}:

let
  inherit (import ./test-support.nix { inherit self pkgs; }) mkTest;
  rexPackage = rex.packages.${pkgs.stdenv.hostPlatform.system}.default;
  rexBin = "${rexPackage}/bin/rex";

  site = pkgs.runCommand "site" { } ''
    mkdir $out
    for page in one two three webxy springchick xdg-open rex browser; do
      echo "<title>$page</title><h1>$page</h1>" > $out/$page.html
    done
  '';

  # Says what a coding agent's terminal says, and runs each line it is given.
  agent = pkgs.writers.writePython3Bin "stand-in-agent" { } ''
    import subprocess
    import sys

    print("\033]7501;state=working:app=claude-code\033\\", end="", flush=True)
    for line in sys.stdin:
        subprocess.Popen(
            ["sh", "-c", line],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
  '';

  app =
    name:
    pkgs.makeDesktopItem {
      inherit name;
      desktopName = name;
      # `sleep` keeps the client mapped.
      exec = "${pkgs.foot}/bin/foot --app-id=${name} --title=${name} -e sleep 6000";
    };

  # `listen` is the address of the proxy the server's pages are browsed through.
  serve =
    { listen, flags }:
    let
      init = pkgs.writeText "init.lua" ''
        package.path = "/run/current-system/sw/share/springchick/rex/?.lua;" .. package.path
        rex.plugin { name = "wayland", module = "wayland" }
        rex.plugin {
          name = "web",
          command = { "${pkgs.springchick}/bin/webxy-block" },
          settings = { listen = "${listen}" },
        }
      '';
    in
    "${rexBin} server run --log-level warn --config ${init} ${flags}";

  # A machine with sessions, and the site its pages are read from.
  server = flags: {
    environment.systemPackages = [
      rexPackage
      agent
    ];
    systemd.services.site = {
      wantedBy = [ "multi-user.target" ];
      serviceConfig.ExecStart = "${pkgs.darkhttpd}/bin/darkhttpd ${site} --port 8000 --addr 127.0.0.1";
    };
    systemd.user.services.rex = {
      # A terminal's commands need the login PATH.
      enableDefaultPath = false;
      serviceConfig = {
        ExecStart = serve {
          listen = "127.0.0.1:7298";
          inherit flags;
        };
        ExecStartPost = "${pkgs.runtimeShell} -c 'until [ -S %t/rex/server.sock ]; do sleep 0.1; done'";
      };
    };
  };
in
{
  inherit serve server;

  mkSessionsTest =
    {
      name,
      testScript,
      serverFlags ? "",
      extraMachineConfig ? { },
      otherNodes ? { },
    }:
    mkTest {
      inherit name otherNodes;
      # 16:10, so `layout = "auto"` tiles columns.
      resolution = {
        width = 1280;
        height = 800;
        dpi = 1.0;
      };
      memorySize = 4096;
      cores = 4;
      packages = [
        pkgs.foot
      ]
      ++ map app [
        "red"
        "green"
        "blue"
      ];
      extraMachineConfig = {
        imports = [
          extraMachineConfig
          (server serverFlags)
        ];
        users.users.tester.password = "2580";
        programs.springchick.settings = {
          keybinds.binding = [
            {
              key = "Return";
              mods = [ "Super" ];
              command = "foot";
            }
          ];
        };
        systemd.user.services.springchick = {
          wants = [ "rex.service" ];
          after = [ "rex.service" ];
        };
      };
      testScript = builtins.readFile ./sessions.py + testScript;
    };
}
