# What an app copied can be pasted after the app has gone to the background
# for longer than `freeze_delay_secs`.
#
# Run:  nix build .#checks.x86_64-linux.vm-clipboard-freeze -L
{ self, pkgs }:

let
  inherit (import ./test-support.nix { inherit self pkgs; }) mkTest;
  app =
    name: run:
    pkgs.makeDesktopItem {
      inherit name;
      desktopName = name;
      categories = [ "Utility" ];
      exec = "${pkgs.foot}/bin/foot --app-id=${name} -e ${run}";
    };
in
mkTest {
  name = "springchick-clipboard-freeze";
  packages = [
    pkgs.foot
    pkgs.wl-clipboard
    (app "holder" "${pkgs.wl-clipboard}/bin/wl-copy --foreground copied")
    (app "other" "sleep 6000")
  ];
  extraMachineConfig.programs.springchick.settings.resources.freeze_delay_secs = 5;

  testScript = ''
    machine.wait_for_unit("multi-user.target")
    machine.wait_until_succeeds(
        "systemctl --user -M tester@.host is-active springchick.service", timeout=90
    )
    sock = machine.succeed("basename $(ls /run/user/1000/springchick-*.lock) .lock").strip()
    IPC_SOCK = "/run/user/1000/springchick-ipc.sock"
    machine.wait_until_succeeds(f"ls {IPC_SOCK}", timeout=30)
    JOURNAL = "journalctl -b _SYSTEMD_USER_UNIT=springchick.service"
    PASTE = (
        f"su tester -c 'XDG_RUNTIME_DIR=/run/user/1000 WAYLAND_DISPLAY={sock} "
        "timeout 5 wl-paste -n'"
    )

    def dbg(line):
        return machine.succeed(f"SPRINGCHICK_IPC_SOCK={IPC_SOCK} springchick ipc {line}").strip()

    dbg("launch holder")
    machine.wait_until_succeeds(f"{PASTE} | grep -qx copied", timeout=30)
    print("PASTE while holder is in front:", machine.execute(PASTE))
    dbg("launch other")
    machine.sleep(25)
    print("FREEZES", machine.execute(f"{JOURNAL} | grep -E 'freeze|thaw|streaming'")[1])
    status, out = machine.execute(PASTE)
    print("PASTE after the delay:", status, repr(out))
    assert out == "copied", f"paste gave {out!r}, exit {status}"
  '';
}
