# Two screens on one DRM device: vkms, set up through configfs on a kernel
# new enough to have it (linuxPackages_latest), scanned out on while
# rendering stays where it can. It covers what one screen can't: switching
# the main screen to another connector and back, the CRTCs changing hands,
# a mirror torn down, and unplugging the only screen on, which lights the
# other. vkms has no built-in panel and no lid, so those rules aren't here.
#
# Run:  nix build .#checks.aarch64-linux.vm-outputs-multi
{ self, pkgs }:

let
  inherit (import ./test-support.nix { inherit self pkgs; }) mkTest;
  vkms = "/sys/kernel/config/vkms/two";
in
mkTest {
  name = "springchick-outputs-multi";

  packages = [ pkgs.wlr-randr ];

  extraMachineConfig =
    { pkgs, ... }:
    {
      boot.kernelPackages = pkgs.linuxPackages_latest;
      boot.kernelModules = [ "vkms" ];
      boot.extraModprobeConfig = "options vkms create_default_dev=0";

      # Two CRTCs, each with its primary plane, two encoders that can drive
      # either, and a connector on each. Then a stable name for the card.
      systemd.services.vkms-two = {
        wantedBy = [ "multi-user.target" ];
        before = [
          "display-manager.service"
          "greetd.service"
        ];
        after = [
          "systemd-modules-load.service"
          "sys-kernel-config.mount"
        ];
        serviceConfig = {
          Type = "oneshot";
          RemainAfterExit = true;
        };
        script = ''
          set -eux
          until [ -d /sys/kernel/config/vkms ]; do sleep 0.2; done
          mkdir ${vkms}
          for i in 0 1; do
            mkdir ${vkms}/planes/plane$i ${vkms}/crtcs/crtc$i
            mkdir ${vkms}/encoders/encoder$i ${vkms}/connectors/connector$i
            echo 1 > ${vkms}/planes/plane$i/type
            ln -s ${vkms}/crtcs/crtc$i ${vkms}/planes/plane$i/possible_crtcs
          done
          for i in 0 1; do
            for c in 0 1; do
              ln -s ${vkms}/crtcs/crtc$c ${vkms}/encoders/encoder$i/possible_crtcs
            done
            ln -s ${vkms}/encoders/encoder$i ${vkms}/connectors/connector$i/possible_encoders
          done
          echo 1 > ${vkms}/enabled
          udevadm settle
          for card in /sys/class/drm/card*; do
            case "$(basename "$card")" in *-*) continue ;; esac
            case "$(readlink -f "$card/device")" in
              */faux/*) ln -sf "/dev/dri/$(basename "$card")" /run/vkms-card ;;
            esac
          done
          for _ in $(seq 50); do test -e /run/vkms-card && break; sleep 0.1; done
          test -e /run/vkms-card
          card=$(basename "$(readlink /run/vkms-card)")

          # configfs doesn't say which DRM connector is which: unplug each in
          # turn, reprobe (a sysfs `detect` sends no uevent), and note the
          # one that reads disconnected as /run/vkms/<its name>. springchick
          # hasn't started yet.
          mkdir -p /run/vkms
          for i in 0 1; do
            echo 2 > ${vkms}/connectors/connector$i/status
            for c in /sys/class/drm/$card-*; do
              echo detect > "$c/status"
              if [ "$(cat "$c/status")" = disconnected ]; then
                echo ${vkms}/connectors/connector$i > "/run/vkms/''${c##*/$card-}"
              fi
            done
            echo 1 > ${vkms}/connectors/connector$i/status
            for c in /sys/class/drm/$card-*; do echo detect > "$c/status"; done
          done
          ls -l /run/vkms
          test "$(ls /run/vkms | wc -l)" = 2
        '';
      };
      systemd.user.services.springchick.environment.SPRINGCHICK_DRM_CARD = "/run/vkms-card";
    };

  testScript = ''
    machine.wait_until_succeeds(
        "systemctl is-active vkms-two.service || systemctl is-failed vkms-two.service"
    )
    print(machine.execute("journalctl -b -u vkms-two.service")[1])
    machine.wait_for_unit("vkms-two.service")
    print(machine.succeed("for f in /sys/class/drm/card*-*/status; do echo $f $(cat $f); done"))
    machine.wait_until_succeeds(
        "systemctl --user -M tester@.host is-active springchick.service", timeout=90
    )
    machine.wait_until_succeeds("ls /run/user/1000/springchick-*.lock", timeout=30)
    socket = machine.succeed(
        "basename $(ls /run/user/1000/springchick-*.lock) .lock"
    ).strip()
    journal = "journalctl -b _SYSTEMD_USER_UNIT=springchick.service"

    def randr(args=""):
        out = machine.succeed(
            "systemd-run --user -M tester@.host --collect --wait --pipe "
            f"--setenv=WAYLAND_DISPLAY={socket} "
            f"${pkgs.wlr-randr}/bin/wlr-randr {args} 2>&1"
        )
        return out

    def heads():
        """Each head's name and whether it is on, in the order shown."""
        found, name = [], None
        for line in randr().splitlines():
            if line and not line.startswith(" "):
                name = line.split()[0]
            elif "Enabled:" in line and name:
                found.append((name, line.split()[-1] == "yes"))
        return found

    def main_is(name):
        machine.wait_until_succeeds(
            f"{journal} | grep 'main screen' | tail -1 | grep -F {name}", timeout=20
        )

    def wait_heads(want):
        machine.wait_until_succeeds(
            "systemd-run --user -M tester@.host --collect --wait --pipe "
            f"--setenv=WAYLAND_DISPLAY={socket} ${pkgs.wlr-randr}/bin/wlr-randr "
            f"| tr -d '\\n' | grep -E '{want}'",
            timeout=20,
        )

    # Scanning out on vkms: both of its connectors are heads, both on.
    shown = heads()
    print(shown)
    assert len(shown) == 2 and all(on for _, on in shown), shown
    first, second = shown[0][0], shown[1][0]

    # 1. The main screen off: the other is main, on its own CRTC.
    randr(f"--output {first} --off")
    main_is(second)
    assert heads() == [(first, False), (second, True)], heads()

    # 2. Back on: the first connector is main again, the second mirrors.
    randr(f"--output {first} --on")
    main_is(first)
    assert heads() == [(first, True), (second, True)], heads()

    # 3. The only screen on unplugged: the other comes back on its own.
    randr(f"--output {first} --off")
    main_is(second)
    unplug = f"$(cat /run/vkms/{second})/status"
    machine.succeed(f"echo 2 > {unplug}")
    machine.wait_until_succeeds(f"{journal} | grep -F 'the only screen on was unplugged'", timeout=20)
    main_is(first)
    assert heads() == [(first, True)], heads()

    # 4. Plugged in again, it mirrors at once.
    machine.succeed(f"echo 1 > {unplug}")
    wait_heads(f"{second}.*Enabled: yes")
    assert heads() == [(first, True), (second, True)], heads()

    # Frames kept going on every swapchain.
    machine.succeed("systemctl --user -M tester@.host is-active springchick.service")
    machine.fail(
        f"{journal} | grep -E 'queue_buffer failed|next_buffer failed|flips still pending|no screen would light'"
    )
    machine.fail(
        "journalctl -b | grep -iE 'panicked at|SIGSEGV|SIGABRT|stack backtrace|segfault'"
    )
  '';
}
