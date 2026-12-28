# The shared copy of the vault as the module sets it up: a server that nobody
# is logged in to, and a new device that has no vault yet. What the two say to
# each other is tried in `crates/webxy-vaultd/trial/sync.py`.
#
# Run:  nix build .#checks.x86_64-linux.vm-vault-sync -L
{
  self,
  pkgs,
  rex,
}:

let
  inherit (import ./test-support.nix { inherit self pkgs; }) mkTest;
  rexPackage = rex.packages.${pkgs.stdenv.hostPlatform.system}.default;
in
mkTest {
  name = "springchick-vault-sync";
  packages = [ rexPackage ];

  extraMachineConfig.programs.springchick.vault = {
    enable = true;
    server = "http://far:7300";
  };

  extraNodes.far = {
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

  testScript = ''
    STATE = "/home/tester/.local/state/webxy"
    VAULT = "/home/tester/Passwords.kdbx"
    AGENT = "systemctl --user -M tester@.host {} webxy-vaultd.service"

    far.wait_for_open_port(7300)
    far.wait_for_open_port(7298)
    far.succeed(
        f"su tester -c 'umask 077; mkdir -p {STATE}/vault/default;"
        " printf \"throwaway\\nthrowaway\\n\" | keepassxc-cli db-create -p /tmp/1.kdbx;"
        f" mv /tmp/1.kdbx {STATE}/vault/default/1.kdbx'"
    )

    machine.wait_until_succeeds(AGENT.format("is-active"), timeout=90)
    machine.succeed(AGENT.format("restart"))
    with subtest("a new device gets the vault before any password, for its user alone"):
        machine.wait_until_succeeds(f"test -s {VAULT}", timeout=40)
        ours, theirs = (
            node.succeed(f"sha256sum < {path}")
            for node, path in ((machine, VAULT), (far, f"{STATE}/vault/default/1.kdbx"))
        )
        assert ours == theirs, (ours, theirs)
        assert machine.succeed(f"stat -c '%a %U' {VAULT}").split() == ["600", "tester"]

    with subtest("it is a device of its own there"):
        listed = far.succeed("su tester -c 'webxy-proxy device ls'")
        assert len(listed.splitlines()) == 1 and "machine" in listed, listed
  '';
}
