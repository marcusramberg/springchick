# Drag and drop between two ordinary apps in columns, with a real pointer: the
# file arrives, and a key, a lock, or an app that dies mid-drag leaves a pointer
# that can drag again.
#
# Run:  nix build .#checks.x86_64-linux.vm-drag -L
{ self, pkgs }:

let
  inherit (import ./test-support.nix { inherit self pkgs; }) mkTest;
in
mkTest {
  name = "springchick-drag";

  resolution = {
    width = 1280;
    height = 800;
    dpi = 1.0;
  };

  packages = [
    pkgs.dragon-drop
    pkgs.swaylock
  ];

  extraMachineConfig = {
    security.pam.services.swaylock = { };
    users.users.tester.password = "swordfish";
  };

  testScript = ''
    import re
    import time
    from typing import Any

    machine.wait_for_unit("multi-user.target")
    machine.wait_until_succeeds(
        "systemctl --user -M tester@.host is-active springchick.service", timeout=90
    )
    sock = machine.succeed("basename $(ls /run/user/1000/springchick-*.lock) .lock").strip()
    IPC = "SPRINGCHICK_IPC_SOCK=/run/user/1000/springchick-ipc.sock springchick ipc"
    machine.wait_until_succeeds("ls /run/user/1000/springchick-ipc.sock", timeout=30)
    JOURNAL = "journalctl -b _SYSTEMD_USER_UNIT=springchick.service"
    machine.succeed("echo hello > /tmp/file.txt")


    def ipc(line):
        return machine.succeed(f"{IPC} {line}").strip()


    def start(unit, command):
        machine.succeed(
            f"systemd-run --user -M tester@.host --collect --unit={unit} "
            f"--setenv=WAYLAND_DISPLAY={sock} --setenv=GDK_BACKEND=wayland "
            f"-p StandardOutput=append:/tmp/{unit}.log "
            f"$(command -v stdbuf) -oL $(command -v {command.split()[0]}) "
            + " ".join(command.split()[1:])
        )


    def columns():
        """The one button of each app, left to right: in its column's corner."""
        ipc("settle 3000")
        rects = re.findall(r"[0-9]+@(-?[0-9]+),(-?[0-9]+)[+]", ipc("columns"))
        return sorted((int(x) + 60, int(y) + 46) for x, y in rects)


    def open_app(unit, command, count):
        start(unit, command)
        for _ in range(100):
            if len(columns()) == count:
                break
            time.sleep(0.2)
        time.sleep(2)
        return columns()


    def send(*events: Any):
        qmp: Any = machine.qmp_client
        qmp.send("input-send-event", {"events": list(events)})
        time.sleep(0.03)


    def move(x, y):
        send(
            {"type": "abs", "data": {"axis": "x", "value": x * 32767 // 1280}},
            {"type": "abs", "data": {"axis": "y", "value": y * 32767 // 800}},
        )


    def button(down):
        send({"type": "btn", "data": {"button": "left", "down": down}})


    def carry(a, b):
        """Presses on `a` and brings what is there over `b`."""
        move(*a)
        button(True)
        for step in range(1, 21):
            move(*(p + (q - p) * step // 20 for p, q in zip(a, b)))
        time.sleep(0.3)


    def drag(a, b):
        # The first press on a column beside the focused one only focuses it.
        move(*a)
        button(True)
        button(False)
        ipc("settle 3000")
        carry(a, b)
        button(False)


    def arrived(times):
        machine.wait_until_succeeds(
            f"[ $(grep -c '^file:///tmp/file.txt' /tmp/target.log) = {times} ]", timeout=10
        )


    open_app("source", "dragon-drop /tmp/file.txt", 1)
    source, target = open_app("target", "dragon-drop --target", 2)
    machine.screenshot("01-two-apps")

    with subtest("a file is dragged from one app to the one beside it"):
        drag(source, target)
        arrived(1)

    with subtest("a drag let go where nothing takes it is over"):
        drag(source, source)
        drag(source, target)
        arrived(2)

    with subtest("a pointer that is there before the drag begins drops it too"):
        move(*source)
        button(True)
        move(*target)
        time.sleep(0.3)
        # GTK begins the drag at the second motion, which is the last.
        move(target[0] + 5, target[1])
        time.sleep(0.3)
        button(False)
        arrived(3)

    with subtest("a key that moves the focus mid-drag doesn't end it"):
        carry(source, target)
        ipc("action window-right")
        ipc("settle 3000")
        move(target[0] + 5, target[1])
        button(False)
        arrived(4)

    with subtest("a lock ends the drag, and what is let go on it goes nowhere"):
        drag(source, source)
        carry(source, target)
        start("lock", "swaylock")
        machine.wait_until_succeeds(f"{JOURNAL} | grep -qF 'session locked'", timeout=60)
        move(target[0] + 5, target[1])
        button(False)
        for ch in "swordfish":
            ipc(f"key {ch}")
        ipc("key Return")
        machine.wait_until_succeeds(f"{JOURNAL} | grep -qF 'session unlocked'", timeout=60)
        time.sleep(1)
        arrived(4)
        drag(source, target)
        arrived(5)

    with subtest("a source that dies mid-drag leaves a pointer that can drag"):
        drag(source, source)
        carry(source, target)
        machine.succeed("systemctl --user -M tester@.host kill -s KILL source")
        time.sleep(1)
        button(False)
        target, source = open_app("source2", "dragon-drop /tmp/file.txt", 2)
        drag(source, target)
        arrived(6)

    with subtest("so does a target"):
        drag(source, source)
        carry(source, target)
        machine.succeed("systemctl --user -M tester@.host kill -s KILL target")
        time.sleep(1)
        button(False)
        machine.succeed("mv /tmp/target.log /tmp/old.log")
        source, target = open_app("target", "dragon-drop --target", 2)
        drag(source, target)
        arrived(1)

    machine.fail(
        "journalctl -b | grep -iE 'panicked at|SIGSEGV|SIGABRT|stack backtrace|segfault'"
    )
  '';
}
