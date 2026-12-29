# What is typed on the on-screen keyboard is learned from a text field and
# never from a password field.
#
# Run:  nix build .#checks.x86_64-linux.vm-osk-password -L
{ self, pkgs }:

let
  inherit (import ./test-support.nix { inherit self pkgs; }) mkTest;
in
mkTest {
  name = "springchick-osk-password";
  packages = [
    pkgs.zenity
    pkgs.epiphany
  ];
  # What a keyboard from before this rule left.
  extraMachineConfig.systemd.tmpfiles.rules =
    map (dir: "d /home/tester/${dir} 0755 tester users -") [
      ".local"
      ".local/state"
      ".local/state/springchick"
    ]
    ++ [ "f /home/tester/.local/state/springchick/osk-learned 0644 tester users - 1 poiuyt" ];

  testScript = ''
    import re

    machine.wait_for_unit("multi-user.target")
    machine.wait_until_succeeds(
        "systemctl --user -M tester@.host is-active springchick.service", timeout=90
    )
    sock = machine.succeed("basename $(ls /run/user/1000/springchick-*.lock) .lock").strip()
    IPC_SOCK = "/run/user/1000/springchick-ipc.sock"
    machine.wait_until_succeeds(f"ls {IPC_SOCK}", timeout=30)
    STATE = "/home/tester/.local/state/springchick"
    LEARNED = f"{STATE}/osk-words"

    def dbg(line):
        return machine.succeed(f"SPRINGCHICK_IPC_SOCK={IPC_SOCK} springchick ipc {line}").strip()

    def ask(kind):
        machine.succeed(
            f"systemd-run --user -M tester@.host --collect --unit=ask-{kind} "
            f"--setenv=WAYLAND_DISPLAY={sock} --setenv=GSK_RENDERER=cairo "
            f"$(command -v bash) -c 'exec $(command -v zenity) --{kind} > /tmp/{kind}'"
        )
        machine.wait_until_succeeds(
            f"SPRINGCHICK_IPC_SOCK={IPC_SOCK} springchick ipc layers | grep -q excl=[1-9]",
            timeout=60,
        )
        dbg("settle 3000")
        machine.sleep(2)

    # The keyboard is 237 logical px of keys, five rows, over a blank band.
    def key(row, x):
        layers = dbg("layers")
        band = int(re.findall(r"excl=([1-9][0-9]*)", layers)[0])
        y = 720 - band + 39.5 + 49.4 * (row + 0.5)
        dbg(f"tap {round(x * 2)} {round(y * 2)}")
        machine.sleep(1)

    def type_top_row(letters):
        for c in letters:
            key(0, 3 + 35.4 * ("qwertyuiop".index(c) + 0.5))

    def learned():
        return machine.execute(f"cat {STATE}/osk-learned {LEARNED} 2>/dev/null")[1]

    ask("password")
    print("LAYERS", dbg("layers"))
    type_top_row("poiuyt")
    machine.screenshot("password")
    key(3, 320)  # return
    machine.sleep(3)
    print("PASSWORD typed:", repr(machine.succeed("cat /tmp/password")))
    print("LEARNED after the password:", repr(learned()))
    after_password = learned()
    machine.wait_until_fails(
        f"SPRINGCHICK_IPC_SOCK={IPC_SOCK} springchick ipc layers | grep -q excl=[1-9]",
        timeout=30,
    )

    # Up by hand, as in an app that says nothing of its fields.
    machine.succeed("kill -RTMIN $(pidof sc-osk)")
    dbg("settle 3000")
    machine.sleep(2)
    type_top_row("qwerty")
    key(3, 160)  # space
    machine.sleep(3)
    by_hand = learned()
    print("LEARNED with no field:", repr(by_hand))
    machine.succeed("kill -RTMIN $(pidof sc-osk)")
    machine.sleep(2)

    ask("entry")
    type_top_row("rewrite")
    key(3, 320)
    machine.sleep(3)
    print("TEXT typed:", repr(machine.succeed("cat /tmp/entry")))
    print("LEARNED after the text:", repr(learned()))

    page = "<input type=password autofocus style=position:fixed;inset:0;width:100vw;height:100vh onkeyup=document.title=value.length>"
    machine.succeed(f"echo '{page}' > /tmp/page.html")
    machine.succeed(
        "systemd-run --user -M tester@.host --collect --unit=web "
        f"--setenv=WAYLAND_DISPLAY={sock} --setenv=GSK_RENDERER=cairo "
        "$(command -v epiphany) --private-instance file:///tmp/page.html"
    )
    machine.sleep(10)
    dbg("tap 360 885")  # not the default browser
    machine.sleep(3)
    dbg("tap 360 300")
    machine.sleep(3)
    assert "excl=258" in dbg("layers"), "no keyboard for the page"
    type_top_row("trewq")
    key(3, 160)
    machine.sleep(3)
    machine.screenshot("page")
    on_page = learned()
    print("LEARNED after the page:", repr(on_page))

    assert "poiuyt" in machine.succeed("cat /tmp/password")
    assert "trewq" not in on_page, "a page's password was learned"
    assert "rewrite" in learned(), "a word typed as text was not learned"
    assert "poiuyt" not in after_password, "the password was learned"
    assert "qwerty" not in by_hand, "what was typed where no field is was learned"
    assert "poiuyt" not in machine.succeed(f"cat {STATE}/osk-*"), "one from before is still there"
    assert machine.succeed(f"stat -c %a {LEARNED}").strip() == "600"
  '';
}
