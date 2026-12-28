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

  # A name and an authority of our own, for a server that is on no tailnet.
  certificates = pkgs.runCommand "certificates" { nativeBuildInputs = [ pkgs.openssl ]; } ''
    mkdir $out && cd $out
    key="-newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 36500"
    openssl req -x509 $key -keyout ca.key -out ca.pem -subj "/CN=the authority"
    openssl req -x509 $key -keyout fox.key -out fox.pem -subj "/CN=fox" \
      -CA ca.pem -CAkey ca.key \
      -addext subjectAltName=DNS:fox -addext basicConstraints=critical,CA:FALSE
  '';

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
    # Rex takes no file that would leave less than 2 GiB free.
    virtualisation.diskSize = 4096;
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

  # Another machine, `fox`, whose server a desktop reaches by that name: what
  # each of the two is, and the flags of the server there.
  fox = {
    flags = "--extra-listen http://127.0.0.1:7300 --allow-anonymous";
    here = {
      security.pki.certificateFiles = [ "${certificates}/ca.pem" ];
      environment.etc."environment.d/authority.conf".text = ''
        SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt
      '';
    };
    there = {
      systemd.services.tls = {
        wantedBy = [ "multi-user.target" ];
        serviceConfig.ExecStart = builtins.concatStringsSep "," [
          "${pkgs.socat}/bin/socat OPENSSL-LISTEN:443"
          "reuseaddr,fork,verify=0,cert=${certificates}/fox.pem,key=${certificates}/fox.key TCP:127.0.0.1:7300"
        ];
      };
      networking.firewall.allowedTCPPorts = [ 443 ];
    };
  };

  mkSessionsTest =
    {
      name,
      testScript,
      serverFlags ? "",
      extraPythonPackages ? (_: [ ]),
      extraMachineConfig ? { },
      desktops ? [ "machine" ],
      otherNodes ? { },
    }:
    mkTest {
      inherit
        name
        desktops
        otherNodes
        extraPythonPackages
        ;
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
