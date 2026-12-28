# The machine that keeps the profiles and the vault need not run springchick.
{ config, lib, ... }:

let
  cfg = config.programs.springchick;
in
{
  options.programs.springchick.webxy-proxy.enable = lib.mkEnableOption ''
    webxy-proxy as a service of each user, so that this machine keeps the
    profiles of webxy and the shared copy of the vault for their other devices.
    It runs while the user is logged in: with
    `users.users.<name>.linger = true` it runs from the start'';

  config = lib.mkIf cfg.webxy-proxy.enable {
    environment.systemPackages = [ cfg.package ];
    systemd.user.services.webxy-proxy = {
      description = "webxy's profiles and vault, for this user's devices";
      wantedBy = [ "default.target" ];
      unitConfig.ConditionUser = "!@system";
      serviceConfig = {
        ExecStart = "${cfg.package}/bin/webxy-proxy";
        # A webxy may have started one, which holds the port until it ends.
        Restart = "always";
        RestartSec = 5;
      };
    };
  };
}
