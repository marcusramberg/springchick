# wlr-output-management on the DRM backend, with wlr-randr as the client:
# the connector is a head, its scale can be set and is remembered in
# state.toml, a setup with no head on is refused, and a client that looks
# like a Flatpak app is not offered the global at all.
#
# Run:  nix build .#checks.aarch64-linux.vm-outputs
{ self, pkgs }:

let
  inherit (import ./test-support.nix { inherit self pkgs; }) mkTest;
in
mkTest {
  name = "springchick-outputs";

  packages = [ pkgs.wlr-randr ];

  testScript = ''
    machine.wait_for_unit("multi-user.target")
    machine.wait_until_succeeds(
        "systemctl --user -M tester@.host is-active springchick.service", timeout=90
    )
    machine.wait_until_succeeds("ls /run/user/1000/springchick-*.lock", timeout=30)
    socket = machine.succeed(
        "basename $(ls /run/user/1000/springchick-*.lock) .lock"
    ).strip()

    def randr(args="", unit=None, ok=True):
        """wlr-randr in the session; its output, or its failure."""
        named = f"--unit={unit} " if unit else ""
        run = (
            "systemd-run --user -M tester@.host --collect --wait --pipe "
            f"{named}--setenv=WAYLAND_DISPLAY={socket} "
            f"${pkgs.wlr-randr}/bin/wlr-randr {args} 2>&1"
        )
        return machine.succeed(run) if ok else machine.fail(run)

    # 1. The connector is a head, on, at the configured scale.
    listed = randr()
    print(listed)
    assert "Virtual-1" in listed, listed
    assert "Enabled: yes" in listed, listed

    # 2. A scale is applied, and remembered for the screen.
    randr("--output Virtual-1 --scale 2")
    assert "Scale: 2.000000" in randr(), "the scale didn't take"
    machine.wait_until_succeeds(
        "grep -A2 '^\\[scales\\]' /home/tester/.config/springchick/state.toml | grep -F '= 2.0'",
        timeout=10,
    )

    # 3. Switching the only head off is refused, and it stays on.
    randr("--output Virtual-1 --off", ok=False)
    assert "Enabled: yes" in randr(), "the only head went off"

    # 4. A sandboxed client sees no output manager.
    hidden = randr(unit="app-flatpak-org.example.Sneaky-1", ok=False)
    print(hidden)
    assert "Virtual-1" not in hidden, "a Flatpak app was offered the output manager"

    machine.fail(
        "journalctl -b | grep -iE 'panicked at|SIGSEGV|SIGABRT|stack backtrace|segfault'"
    )
  '';
}
