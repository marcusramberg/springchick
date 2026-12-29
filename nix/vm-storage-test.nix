# What sites store, across a page's closing, a proxy that goes away and a
# restart of the machine. Rex is a system service, as services.rex of its own
# module makes it (After=user@, KillMode=mixed).
{
  self,
  pkgs,
  rex,
}:

let
  inherit (import ./sessions-support.nix { inherit self pkgs rex; }) mkSessionsTest serve;
  site = pkgs.runCommand "count" { } ''
    mkdir $out
    cat > $out/count.html <<'H'
    <title>none</title><script>
    localStorage.n = (+localStorage.n || 0) + 1;
    document.title = "seen" + localStorage.n;
    </script>
    H
  '';
in
mkSessionsTest {
  name = "springchick-storage";

  extraMachineConfig =
    { lib, ... }:
    {
      systemd.user.services.rex.enable = lib.mkForce false;
      systemd.services.rex = {
        wantedBy = [ "multi-user.target" ];
        wants = [ "user@1000.service" ];
        after = [ "user@1000.service" ];
        environment = {
          XDG_RUNTIME_DIR = "/run/user/1000";
          REX_RUNTIME_DIR = "/run/user/1000/rex";
          REX_CGROUP_DELEGATED = "1";
        };
        path = lib.mkForce [ "/run/current-system/sw" ];
        serviceConfig = {
          User = "tester";
          Group = "users";
          Type = "notify";
          NotifyAccess = "main";
          Delegate = true;
          DelegateSubgroup = "server";
          KillMode = "mixed";
          Restart = "always";
          RestartSec = "5s";
          ExecStart = serve {
            listen = "127.0.0.1:7298";
            flags = "";
          };
        };
      };
      systemd.services.count = {
        wantedBy = [ "multi-user.target" ];
        serviceConfig.ExecStart = "${pkgs.darkhttpd}/bin/darkhttpd ${site} --port 8001 --addr 127.0.0.1";
      };
      services.journald.storage = "persistent";
      users.users.tester.uid = 1000;
    };

  testScript = ''
    TAKEN = "/home/tester/.local/state/webxy/taken"

    def on_disk():
        return machine.execute(f"ls {TAKEN}")[1].split()

    COUNT = "http://127.0.0.1:8001/count.html"

    def seen():
        return [w.title for w in on_desktop() if w.title.startswith("seen")]

    def goes_to(shown, name):
        """The page goes there and loads, once what it needs is back."""

        def there():
            url = json.dumps({"url": f"{SITE}/{name}.html?{time.monotonic()}"})
            call = f"rex -S {SERVER} --autostart=false block call -s {shown} -b {shown} navigate"
            run = f"export XDG_RUNTIME_DIR=/run/user/1000; {call} {shlex.quote(url)}"
            machine.execute(f"runuser -l tester -c {shlex.quote(run)}")
            time.sleep(3)
            return name in [w.title for w in on_desktop()]

        wait(f"the page {name}", there, 90)

    terminal("shell")
    desktop(f"page {COUNT}")
    wait("the first visit", lambda: "seen1" in seen(), 60)
    time.sleep(3)
    close("seen1")
    wait("it is put back", lambda: not seen() and not on_disk(), 30)
    desktop(f"page {COUNT}")
    wait("the second visit", lambda: "seen2" in seen(), 60)
    time.sleep(3)

    with subtest("a restart of the machine with the page open keeps what it stored"):
        machine.shutdown()
        machine.start()
        machine.wait_for_unit("multi-user.target")
        desktop_is_up()
        wait("the third visit", lambda: "seen3" in seen(), 90)
        time.sleep(3)

    with subtest("so does a host that is killed, and the next one has the storage"):
        host = machine.succeed("pgrep -f '[.]webxy-wrapped --block'").split()[0]
        machine.succeed(f"kill -KILL {host}")
        wait("its window went", lambda: not seen(), 10)
        desktop(f"page {COUNT}")
        wait("the fourth visit", lambda: "seen4" in seen(), 60)

    with subtest("a page loads again once its plugin or its server is back"):
        shown = [b["block_id"] for s in on_server() for b in s if b["flavor"] == PAGE][-1]
        machine.succeed("pkill -KILL -x webxy-block")
        goes_to(shown, "three")
        machine.succeed("systemctl restart rex")
        goes_to(shown, "two")
  '';
}
