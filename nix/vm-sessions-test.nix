# A workspace is a session of the Rex server: every window is a block of it,
# stays the same window wherever it is moved, and is back after a restart.
#
# Run:  nix build .#checks.x86_64-linux.vm-sessions -L
{
  self,
  pkgs,
  rex,
}:

let
  inherit (import ./sessions-support.nix { inherit self pkgs rex; }) mkSessionsTest;
in
mkSessionsTest {
  name = "springchick-sessions";

  testScript = ''
    with subtest("every window is a block of its workspace's session, in its order"):
        terminal("shell")
        app("red")
        page("one")
        stays(["shell", "red", "one"])
        assert front() == "one"

    with subtest("a window moved to another workspace is the same window, and its block goes along"):
        for name in ["shell", "red", "one"]:
            before = workspaces()[0]
            carry(name, "down")
            stays([w for w in before if w != name], [name])
            assert front() == name
            carry(name, "up")
            agree(1)
            assert front() == name

    with subtest("a page that moved still follows its block"):
        carry("one", "down")
        follows_its_block("one")
        carry("one", "up")
        follows_its_block("one")

    with subtest("a page moved on before the server has answered is where it was moved last"):
        carry("one", "down", "up", "down")
        agree(2)
        assert workspaces()[1] == ["one"], workspaces()
        follows_its_block("one")

    with subtest("a page outlives the session it was opened in"):
        carry("shell", "down")
        carry("red", "down")
        agree(1)
        follows_its_block("one")

    with subtest("a terminal and a page keep their windows however often they are moved"):
        step = "springchick run move-window-$way >/dev/null; sleep 0.1"
        for name, times in [("shell", 120), ("one", 40)]:
            focus(name)
            tester(f"for n in $(seq {times}); do for way in down up; do {step}; done; done")
            agree(1)
            assert has(name), workspaces()
        follows_its_block("one")

    with subtest("so does an app that another client moves, however often"):
        carry("one", "down")
        agree(2)
        here, there = block("shell"), block("one")
        windows = json.loads(rex(f"window ls -s {here} --json"))["windows"]
        its = next(w["window_id"] for w in windows if '"red"' in json.dumps(w))
        move = f"rex -S {SERVER} --autostart=false window move {its}"
        round = f"{move} -s {here} --to {there}; {move} -s {there} --to {here}"
        tester(f"set -e; for n in $(seq 100); do {round}; done")
        agree(2)
        assert has("red"), workspaces()
        carry("one", "up")

    with subtest("a terminal split off another is on the side of it the split has it"):
        for side in ["right", "left"]:
            terminal(side, lambda: rex(f"split -b {block('shell')} --split={side}"))
        agree(1)
        row = workspaces()[0]
        at = row.index("shell")
        assert row[at - 1 : at + 2] == ["left", "shell", "right"], row

    with subtest("terminals and pages are back after a restart, each on its own workspace"):
        close("red")
        carry("one", "down")
        opened("two", lambda: type_in("right", f"webxy {SITE}/two.html"))
        agree(2)
        restart()
        for name in ["one", "two"]:
            follows_its_block(name)

    with subtest("a session the person starts has a terminal, with local_terminals = false too"):
        ours = "~/.config/springchick"
        settings = 'include = ["/etc/springchick/config.toml"]\n[rex]\nlocal_terminals = false'
        tester(f"mkdir -p {ours}; echo {shlex.quote(settings)} > {ours}/config.toml")
        desktop("reload")
        desktop("omnibar hosts")
        wait("a server to start it on", lambda: "this machine" in desktop("sheet"))
        terminal("started", lambda: desktop("key Return"))
        agree(3)
        assert ["started"] in workspaces(), workspaces()

    with subtest("another run with local_terminals = false leaves this machine's sessions alone"):
        rex("api call session.create '{\"label\": \"empty\"}'")
        held = sorted(sessions())
        machine.succeed("systemctl --user -M tester@.host restart springchick.service")
        desktop_is_up()
        time.sleep(8)
        assert not on_desktop() and sorted(sessions()) == held, (workspaces(), sessions(), held)

    nothing_crashed()
  '';
}
