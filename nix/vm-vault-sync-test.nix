# The shared copy of the vault as the module sets it up: a server that nobody
# is logged in to, and a new device that has no vault yet. What two devices do
# to each other's is tried in `crates/webxy-vaultd/trial/sync.py`.
#
# Run:  nix build .#checks.x86_64-linux.vm-vault-sync -L
{
  self,
  pkgs,
  rex,
}:

let
  inherit (import ./sessions-support.nix { inherit self pkgs rex; }) mkSessionsTest;
  rexPackage = rex.packages.${pkgs.stdenv.hostPlatform.system}.default;
in
mkSessionsTest {
  name = "springchick-vault-sync";

  extraMachineConfig.programs.springchick.vault = {
    enable = true;
    server = "http://far:7300";
  };

  otherNodes.far = {
    imports = [ self.nixosModules.springchick ];
    programs.springchick.webxy-proxy.enable = true;
    environment.systemPackages = [
      rexPackage
      pkgs.keepassxc
    ];
    networking.firewall.allowedTCPPorts = [ 7300 ];
    # `rex cp` leaves 2 GiB free or does nothing.
    virtualisation.diskSize = 4096;
    users.users.tester = {
      isNormalUser = true;
      linger = true;
    };
    systemd.user.services.rex = {
      wantedBy = [ "default.target" ];
      unitConfig.ConditionUser = "!@system";
      enableDefaultPath = false;
      serviceConfig.ExecStart = "${rexPackage}/bin/rex server run --config ${pkgs.writeText "init.lua" ""} --listen http://0.0.0.0:7300 --allow-anonymous --state-dir %h/rex";
    };
  };

  testScript = builtins.readFile ./vault.py + ''
    STATE = "/home/tester/.local/state/webxy"
    COPIES = f"{STATE}/vault/default"

    def is_newest(number: int) -> None:
        """What another device would have sent."""
        far.succeed(f"runuser -l tester -c 'umask 077; mkdir -p {COPIES}; cp /tmp/vault.kdbx {COPIES}/{number}.kdbx'")

    far.wait_for_open_port(7300)
    far.wait_for_open_port(7298)
    new_vault(far, "/tmp/vault.kdbx")
    new_login(far, "/tmp/vault.kdbx", "Bank", "one")
    is_newest(1)

    machine.wait_until_succeeds(AGENT.format("is-active"), timeout=90)
    machine.succeed(AGENT.format("restart"))
    with subtest("a new device gets the vault before any password, for its user alone"):
        machine.wait_until_succeeds(f"test -s {VAULT}", timeout=40)
        ours, theirs = (
            node.succeed(f"sha256sum < {path}")
            for node, path in ((machine, VAULT), (far, f"{COPIES}/1.kdbx"))
        )
        assert ours == theirs, (ours, theirs)
        assert machine.succeed(f"stat -c '%a %U' {VAULT}").split() == ["600", "tester"]

    with subtest("it is a device of its own there"):
        listed = far.succeed("su tester -c 'webxy-proxy device ls'")
        assert len(listed.splitlines()) == 1 and "machine" in listed, listed

    with subtest("the drawer closes when it is answered, though the server has a line in it"):
        opened("Passwords", lambda: desktop("open pwdxy-window"))
        open_vault()
        open_site("one")

    with subtest("a login that another device saved comes into the window's list"):
        new_login(far, "/tmp/vault.kdbx", "Shop", "two")
        is_newest(9)
        # Opening the screen has the agent ask the server, and the window list again.
        unlocks()
        wait("it is in the vault", lambda: "Shop" in tester("timeout 5 pwdxy list || true"), 60)
        focus("Passwords")
        desktop("key j")
        open_site("two")

    nothing_crashed()
  '';
}
