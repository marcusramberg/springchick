# A Rex server that answers late, or for a while not at all: once it does,
# every window there is has one block, and what was closed has none. And a webxy
# that is late to say which page a window is for.
#
# Run:  nix build .#checks.x86_64-linux.vm-slow-server -L
{
  self,
  pkgs,
  rex,
}:

let
  inherit (import ./sessions-support.nix { inherit self pkgs rex; }) mkSessionsTest;

  # Between the desktop and the server. What the server says is held back from
  # USR1 to USR2, and what it is asked from HUP to USR2. After ALRM it takes four
  # seconds, twice, to say what a session it has listed looks like. WINCH cuts
  # every connection.
  pipe = pkgs.writers.writePython3 "pipe" { } ''
    import asyncio
    import os
    import signal

    SOCK = os.environ["XDG_RUNTIME_DIR"] + "/rex/server.sock"
    REAL = SOCK + ".real"
    slow = 0


    def slower():
        global slow
        slow = 2


    async def main():
        answers, asks = asyncio.Event(), asyncio.Event()

        def both():
            answers.set()
            asks.set()

        both()
        loop = asyncio.get_running_loop()
        loop.add_signal_handler(signal.SIGUSR1, answers.clear)
        loop.add_signal_handler(signal.SIGHUP, asks.clear)
        loop.add_signal_handler(signal.SIGUSR2, both)
        loop.add_signal_handler(signal.SIGALRM, slower)
        links = set()

        def cut():
            for link in links:
                link.transport.abort()
            links.clear()

        loop.add_signal_handler(signal.SIGWINCH, cut)

        async def pump(come, go, let):
            global slow
            listed = False
            try:
                while data := await come.read(65536):
                    await let.wait()
                    if slow and listed and b'"layers"' in data:
                        slow -= 1
                        await asyncio.sleep(4)
                    listed = listed or b'"sessions"' in data
                    go.write(data)
                    await go.drain()
            except OSError:
                pass
            go.close()

        async def serve(come, go):
            real_come, real_go = await asyncio.open_unix_connection(REAL)
            links.update((go, real_go))
            await asyncio.gather(
                pump(come, real_go, asks), pump(real_come, go, answers)
            )

        os.rename(SOCK, REAL)
        server = await asyncio.start_unix_server(serve, SOCK)
        os.chmod(SOCK, 0o600)
        await server.serve_forever()


    asyncio.run(main())
  '';
in
mkSessionsTest {
  name = "springchick-slow-server";

  extraMachineConfig.systemd.user.services = {
    pipe = {
      after = [ "rex.service" ];
      serviceConfig = {
        ExecStart = pipe;
        ExecStartPost = "${pkgs.runtimeShell} -c 'until [ -S %t/rex/server.sock.real ] && [ -S %t/rex/server.sock ]; do sleep 0.1; done'";
      };
    };
    # A directory, `slow`, that is silent from STOP to CONT.
    disk = {
      wantedBy = [ "default.target" ];
      path = [ "/run/wrappers" ];
      preStart = "mkdir -p files slow; touch files/file";
      serviceConfig = {
        ExecStart = "${pkgs.bindfs}/bin/bindfs --no-allow-other -f files slow";
        WorkingDirectory = "%h";
      };
    };
    springchick = {
      wants = [ "pipe.service" ];
      after = [ "pipe.service" ];
    };
  };

  testScript = ''
    SERVER = "unix:///run/user/1000/rex/server.sock.real"

    with subtest("a block the server was late to say it made is the window's, and the only one"):
        terminal("shell")
        signal("pipe", "USR1")
        desktop("open red")
        wait("its window", lambda: workspaces() == [["shell", "red"]])
        time.sleep(4)
        signal("pipe", "USR2")
        stays(["shell", "red"], seconds=8)
        close("red")
        stays(["shell"])

    with subtest("a page it was too late to say it made is closed again"):
        for _ in range(4):
            signal("pipe", "USR1")
            desktop(f"page {SITE}/one.html || true")
            if len(ids()) == 2:
                break
            # A ping was on its way, and the server was not asked for the page.
            signal("pipe", "USR2")
            stays(["shell"])
        assert len(ids()) == 2, sessions()
        time.sleep(4)
        signal("pipe", "USR2")
        stays(["shell"], seconds=8)

    with subtest("a link opens all the same, in a window that is no page, and only once"):
        signal("pipe", "USR1")
        background(f"webxy {SITE}/one.html")
        wait("its window", lambda: workspaces() == [["shell", "one"]])
        signal("pipe", "USR2")
        # An app's block has its title, and a page nothing here opened a `?`.
        stays(["shell", "one"], seconds=8)
        close("one")
        stays(["shell"])

    with subtest("a window that says late which page it is for is that page's, and no other block's"):
        page("one")
        # The process that draws the pages, which flushes to the display with `sendmsg`.
        drawing = "grep -q webxy $p/comm && grep -qz ^WEBXY_WINDOW= $p/environ"
        pid = machine.succeed(f"for p in /proc/[0-9]*; do {drawing} && basename $p; done; true")
        slowly = "-e trace=sendmsg -e inject=sendmsg:delay_enter=400000"
        machine.succeed(
            f"systemd-run --unit=slowly ${pkgs.strace}/bin/strace -o /dev/null {slowly} -p {int(pid)}"
        )
        page("two")
        machine.succeed("systemctl stop slowly")
        stays(["shell", "one", "two"])
        close("two")
        close("one")
        stays(["shell"])

    with subtest("a title that changes while the block is being made is the block's too"):
        signal("rex", "STOP")
        background("foot --title=early sh -c 'sleep 0.5; printf \"\\033]2;late\\007\"; sleep 6000'")
        wait("its title", lambda: workspaces() == [["shell", "late"]], 1.5)
        signal("rex", "CONT")
        stays(["shell", "late"])

    with subtest("what was closed while the server was silent is gone when it answers"):
        page("one")
        signal("rex", "STOP")
        close("one")
        wait("its window is gone", lambda: workspaces() == [["shell", "late"]])
        time.sleep(4)
        signal("rex", "CONT")
        stays(["shell", "late"])

    with subtest("a password goes to the lock screen, whatever terminal is silent behind it"):
        focus("shell")
        signal("rex", "STOP")
        # Past `link::STALL`, when the terminal takes no key.
        time.sleep(8)
        unlocks()
        signal("rex", "CONT")
        stays(["shell", "late"])

    with subtest("a window carried away and back before the server has answered is where it is here"):
        for name, row in [("shell", ["late", "shell"]), ("late", ["shell", "late"])]:
            signal("pipe", "USR1")
            carry(name, "down", "up")
            time.sleep(1)
            signal("pipe", "USR2")
            stays(row)

    with subtest("an app carried on before the server has answered has one block, where it is"):
        terminal("other")
        carry("other", "down")
        focus("shell")
        app("red")
        signal("pipe", "USR1")
        carry("red", "down", "down")
        time.sleep(1)
        signal("pipe", "USR2")
        stays(["shell", "late"], ["other"], ["red"], seconds=8)
        close("red")

    with subtest("a terminal closed just as another client moves it is gone all the same"):
        focus("shell")
        terminal("moved")
        agree(2)
        here, there = block("shell"), block("other")
        windows = json.loads(rex(f"window ls -s {here} --json"))["windows"]
        its = next(w["window_id"] for w in windows if block("moved") in json.dumps(w))
        focus("moved")
        signal("pipe", "HUP")
        move = f"rex -S {SERVER} --autostart=false window move {its} -s {here} --to {there}"
        tester(f"springchick run close-app; {move}")
        signal("pipe", "USR2")
        stays(["shell", "late"], ["other"], seconds=8)
        close("other")

    with subtest("also when nothing is left open"):
        close("late")
        stays(["shell"])
        signal("rex", "STOP")
        close("shell")
        wait("no window", lambda: workspaces() == [])
        time.sleep(4)
        signal("rex", "CONT")
        stays()

    with subtest("a file whose disk is silent leaves nothing when the desktop crashes or loses its server"):
        slow = "springchick file /home/tester/slow/file"
        terminal("desk")
        signal("disk", "STOP")
        background(slow)
        wait("what holds a window for it", lambda: len(ids()) == 2)
        desktop("go 2")
        background(slow)
        wait("another, in a session of its own", lambda: [len(s) for s in on_server()] == [2, 1])
        signal("springchick", "KILL")
        desktop_is_up()
        stays(["desk"])
        background(slow)
        wait("what holds a window for it", lambda: len(ids()) == 2)
        signal("pipe", "WINCH")
        stays(["desk"])
        signal("disk", "CONT")
        stays(["desk"])
        close("desk")
        stays()

    with subtest("all is back though it is slow to say what there is, and what is asked for meanwhile goes where it belongs"):
        terminal("hall")
        terminal("letters")
        carry("letters", "down")
        agree(2)
        desktop("rename mail")
        desktop("run workspace-lock")
        signal("pipe", "ALRM")
        machine.succeed("systemctl --user -M tester@.host restart springchick.service")
        desktop_is_up()
        desktop("go mail")
        terminal("early")
        stays(["letters", "early"], ["hall"], seconds=8)

    nothing_crashed()
  '';
}
