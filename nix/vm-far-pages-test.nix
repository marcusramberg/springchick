# Pages another machine's server keeps, all shown by the one webxy there is:
# what becomes of one, or of its session, is nothing to the others.
#
# Run:  nix build .#checks.x86_64-linux.vm-far-pages -L
{
  self,
  pkgs,
  rex,
}:

let
  inherit (import ./sessions-support.nix { inherit self pkgs rex; }) mkSessionsTest serve;
in
mkSessionsTest {
  name = "springchick-far-pages";

  extraMachineConfig.systemd.user.services.far = {
    wantedBy = [ "springchick.service" ];
    enableDefaultPath = false;
    environment.XDG_STATE_HOME = "%h/far";
    serviceConfig.ExecStart = serve {
      listen = "127.0.0.1:7398";
      flags = "--listen http://127.0.0.1:7300 --allow-anonymous --state-dir %h/far/rex";
    };
  };

  testScript = ''
    FAR = "http://127.0.0.1:7300"

    def far(cmd):
        return tester(f"rex -S {FAR} --autostart=false {cmd}")

    def far_page(name):
        """Of a session of its own there."""
        far(f"new {name}")
        options = shlex.quote(json.dumps({"url": f"{SITE}/{name}.html"}))
        made = far(f"block new -s {name} --json org.fjordxy.web.page {options}")
        blocks[json.loads(made)["block_ids"][0]] = name
        background(f"webxy --block {block(name)} --server {FAR}")
        wait(f"{name} is shown", lambda: name in [w.title for w in on_desktop()], 40)

    machine.wait_for_open_port(7300)

    with subtest("a page stays on the network when the session of an older one ends"):
        for name in ["one", "two"]:
            far_page(name)
            follows_its_block(name, far)
        far("kill one")
        wait("the window of one closes", lambda: workspaces() == [["two"]])
        time.sleep(3)
        follows_its_block("two", far)

    nothing_crashed()
  '';
}
