# A session with no window left ends, unless its workspace is locked.
#
# Run:  nix build .#checks.x86_64-linux.vm-locks -L
{
  self,
  pkgs,
  rex,
}:

let
  inherit (import ./sessions-support.nix { inherit self pkgs rex; }) mkSessionsTest;
in
mkSessionsTest {
  name = "springchick-locks";

  testScript = ''
    def rows() -> list[list[str]]:
        """Every workspace but the free one at the end, also one with no window."""
        each = desktop("workspaces").split(" ", 1)[1].split("/")
        titles = {window.id: window.title for window in on_desktop()}
        # One may have closed since.
        return [[titles.get(int(id), "?") for id in re.findall(r"\d+", row)] for row in each][:-1]

    def mail() -> list[str]:
        """The sessions called that."""
        listed = json.loads(rex("ls --json"))["sessions"]
        return [session["session_id"] for session in listed if session["label"] == "mail"]

    def are(*want: list[str], held: list[list[str]] | None = None, seconds: float = 4) -> None:
        """The workspaces in any order, and the sessions, which are theirs or
        what is `held`, now and `seconds` later."""
        def so() -> bool:
            there = list(want) if held is None else held
            return sorted(rows()) == sorted(want) and sorted(sessions()) == sorted(there)

        what = f"workspaces {list(want)}, sessions {held or 'the same'}"
        wait(what, so)
        time.sleep(seconds)
        wait(f"{what}, and it stays so", so, 0)

    def start_again() -> None:
        machine.succeed("systemctl --user -M tester@.host restart springchick.service")
        desktop_is_up()

    terminal("other")
    terminal("letters")
    carry("letters", "down")
    agree(2)
    desktop("rename mail")
    desktop("run workspace-lock")
    are(["other"], ["letters"])
    was = mail()
    assert len(was) == 1, was

    with subtest("a locked one stays when its last window closes"):
        close("letters")
        are(["other"], [])
        assert mail() == was

    with subtest("what opens there next is in that session"):
        desktop("go mail")
        terminal("new")
        are(["other"], ["new"])
        assert mail() == was

    with subtest("it stays when its last window goes elsewhere, and takes it back"):
        carry("new", "up")
        are(["other", "new"], [])
        carry("new", "down")
        are(["other"], ["new"])
        carry("new", "up", "down")
        are(["other"], ["new"])
        assert mail() == was

    with subtest("another run of the desktop has it back, with what was open in it and without"):
        start_again()
        are(["new"], ["other"])
        close("new")
        are([], ["other"])
        start_again()
        are([], ["other"])
        assert mail() == was

    with subtest("it is that session after another run, and none that is called the same"):
        desktop("go mail")
        terminal("now")
        listed = json.loads(rex("ls --json"))["sessions"]
        empty = json.loads(rex("api call session.create '{\"label\": \"mail\"}'"))["session_id"]
        first = {"session_id": empty, "before_session_id": listed[0]["session_id"]}
        rex(f"api call session.move {shlex.quote(json.dumps(first))}")
        assert len(mail()) == 2 and mail()[1:] == was, mail()
        start_again()
        are(["now"], ["other"])
        assert mail() == was

    with subtest("nor is it another for a new name that the server has yet to hear"):
        signal("rex", "STOP")
        desktop("go mail")
        desktop("rename post")
        start_again()
        signal("rex", "CONT")
        are(["now"], ["other"])
        close("now")
        are([], ["other"])
        assert mail() == was

    with subtest("unlocked with no window in it, it is gone"):
        desktop("go mail")
        desktop("run workspace-lock")
        are(["other"])

    with subtest("a session that is ended ends, and its locked workspace gets one with its next window"):
        terminal("last")
        carry("last", "down")
        agree(2)
        desktop("rename mail")
        desktop("run workspace-lock")
        app("red")
        are(["other"], ["last", "red"])
        was = mail()
        rex("kill mail")
        are(["other"], [], held=[["other"]])
        desktop("go mail")
        terminal("again")
        are(["other"], ["again"])
        assert len(mail()) == 1 and mail() != was, mail()

    nothing_crashed()
  '';
}
