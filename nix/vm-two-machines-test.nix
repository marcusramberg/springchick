# A session on another machine is a workspace here: it holds what its own
# server can open on any desktop, and the apps of this one open elsewhere.
#
# Run:  nix build .#checks.x86_64-linux.vm-two-machines -L
{
  self,
  pkgs,
  rex,
}:

let
  inherit (import ./sessions-support.nix { inherit self pkgs rex; }) mkSessionsTest server;

  # A name and an authority of our own, for a server that is on no tailnet.
  certificates = pkgs.runCommand "certificates" { nativeBuildInputs = [ pkgs.openssl ]; } ''
    mkdir $out && cd $out
    key="-newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 36500"
    openssl req -x509 $key -keyout ca.key -out ca.pem -subj "/CN=the authority"
    openssl req -x509 $key -keyout fox.key -out fox.pem -subj "/CN=fox" \
      -CA ca.pem -CAkey ca.key \
      -addext subjectAltName=DNS:fox -addext basicConstraints=critical,CA:FALSE
  '';

  # As a portal's file picker: a dialog of a process with no other window. It
  # asks the portals nothing itself, as they can hang while they start.
  asks = pkgs.writeShellScriptBin "asks" ''
    export GDK_DEBUG=no-portals ADW_DISABLE_PORTAL=1
    exec ${pkgs.zenity}/bin/zenity --entry --modal --title=asks --text=what
  '';
in
mkSessionsTest {
  name = "springchick-two-machines";

  extraMachineConfig = {
    environment.systemPackages = [
      asks
      (pkgs.makeDesktopItem {
        name = "listing";
        desktopName = "listing";
        exec = "sleep 6000";
        terminal = true;
      })
    ];
    security.pki.certificateFiles = [ "${certificates}/ca.pem" ];
    environment.etc."environment.d/authority.conf".text = ''
      SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt
    '';
  };

  otherNodes.fox = {
    imports = [ (server "--extra-listen http://127.0.0.1:7300 --allow-anonymous") ];
    environment = {
      systemPackages = [ pkgs.springchick ];
      pathsToLink = [ "/share/springchick" ];
    };
    users.users.tester = {
      isNormalUser = true;
      linger = true;
    };
    systemd.user.services.rex.wantedBy = [ "default.target" ];
    systemd.services.tls = {
      wantedBy = [ "multi-user.target" ];
      serviceConfig.ExecStart = builtins.concatStringsSep "," [
        "${pkgs.socat}/bin/socat OPENSSL-LISTEN:443"
        "reuseaddr,fork,verify=0,cert=${certificates}/fox.pem,key=${certificates}/fox.key TCP:127.0.0.1:7300"
      ];
    };
    networking.firewall.allowedTCPPorts = [ 443 ];
  };

  testScript = ''
    def far(cmd):
        run = f"export XDG_RUNTIME_DIR=/run/user/1000; rex --autostart=false {cmd}"
        return fox.succeed(f"runuser -l tester -c {shlex.quote(run)}").strip()

    def attach(name):
        desktop("omnibar")
        for letter in name:
            desktop(f"key {letter}")
        offered = rf"^\*\S+ session {name}$"
        wait(f"{name} is offered", lambda: re.search(offered, desktop("sheet"), re.M) is not None)
        desktop("key Return")

    def far_page(name):
        """By `webxy` typed in the terminal there."""
        opened(name, lambda: type_in("away", f"webxy {SITE}/{name}.html", far))
        assert is_page(name), sessions()

    def no_app_there():
        kinds = {block["flavor"] for session in held_by(far) for block in session}
        assert kinds <= {SHELL, PAGE}, kinds

    fox.wait_for_unit("tls.service")
    fox.wait_for_open_port(7300)
    servers.append(far)

    terminal("near")
    far("new alpha")
    blocks[held_by(far)[0][0]["block_id"]] = "away"
    desktop("host-add fox")
    attach("alpha")
    say_name("away", far)
    stays(["near"], ["away"])

    with subtest("an app asked for there opens on a new workspace below, and you go with it"):
        app("red")
        stays(["near"], ["away"], ["red"])
        assert front() == "red", front()
        no_app_there()

    with subtest("or on the next of this machine, right of the window you used last"):
        app("green")
        focus("red")
        focus("away")
        app("blue")
        stays(["near"], ["away"], ["red", "blue", "green"])
        assert front() == "blue", front()

    with subtest("and so does one that runs in a terminal"):
        focus("away")
        opened("listing", lambda: desktop("open listing"), titled=False)
        wait("four there", lambda: [len(row) for row in workspaces()] == [1, 1, 4])
        assert workspaces()[2][2] == next(w.title for w in on_desktop() if w.front), workspaces()
        no_app_there()
        desktop("run close-app")
        stays(["near"], ["away"], ["red", "blue", "green"])

    with subtest("an app can't be carried there, nor a terminal from there"):
        carry("green", "up")
        stays(["near", "green"], ["away"], ["red", "blue"])
        carry("green", "down")
        stays(["near"], ["away"], ["red", "blue", "green"])
        no_app_there()

    with subtest("a dialog opens where it is asked for, and is no block"):
        focus("away")
        background("asks")
        wait("the dialog", lambda: workspaces()[1] == ["away", "asks"])
        time.sleep(3)
        assert front() == "asks", front()
        assert sorted(sessions()) == [["away"], ["near"], ["red", "blue", "green"]], sessions()
        desktop("run close-app")
        stays(["near"], ["away"], ["red", "blue", "green"])

    with subtest("webxy typed there is a page of that session, right of the terminal"):
        focus("away")
        far_page("one")
        stays(["near"], ["away", "one"], ["red", "blue", "green"])
        assert front() == "one", front()
        follows_its_block("one", far)

    with subtest("it stays behind if you have gone on"):
        focus("near")
        far_page("two")
        stays(["near"], ["away", "two", "one"], ["red", "blue", "green"])
        assert front() == "near", front()
        close("two")

    with subtest("or if an agent there ran it"):
        works("away", far)
        focus("away")
        far_page("three")
        stays(["near"], ["away", "three", "one"], ["red", "blue", "green"])
        assert front() == "away", front()

    with subtest("let go of, it keeps what it has, and the apps stay"):
        desktop("omnibar")
        for letter in "detach":
            desktop(f"key {letter}")
        wait("that is offered", lambda: "action detach session" in desktop("sheet"))
        desktop("key Return")
        wait("its windows close", lambda: workspaces() == [["near"], ["red", "blue", "green"]])
        time.sleep(3)
        assert ["away", "three", "one"] in sessions(), sessions()

    nothing_crashed()
  '';
}
