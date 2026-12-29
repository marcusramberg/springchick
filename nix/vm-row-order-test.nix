# Windows of one split that are moved along the row are moved on the server
# too, so that they are where they were put after a restart.
#
# Run:  nix build .#checks.x86_64-linux.vm-row-order -L
{
  self,
  pkgs,
  rex,
}:

let
  inherit (import ./sessions-support.nix { inherit self pkgs rex; }) mkSessionsTest;
in
mkSessionsTest {
  name = "springchick-row-order";

  testScript = ''
    def split(beside, way, name):
        focus(beside)
        opened(name, lambda: rex(f"split -b {block(beside)} --split {way}"), titled=False)
        say_name(name)

    def moves(name, *ways):
        focus(name)
        for way in ways:
            desktop(f"run move-window-{way}")

    def are(*want):
        stays([*want])
        restart()

    def tabs():
        """How many windows the server has the blocks in."""
        ask = shlex.quote(json.dumps({"session_id": json.loads(rex("ls --json"))["sessions"][0]["session_id"]}))
        return len(json.loads(rex(f"api call session.view {ask}"))["windows"])

    terminal("one")
    split("one", "right", "two")
    stays(["one", "two"])
    assert tabs() == 1, tabs()

    with subtest("the two sides of a split trade places, and stay one"):
        moves("two", "left")
        are("two", "one")
        assert tabs() == 1, tabs()

    with subtest("a window goes past both sides"):
        focus("one")
        terminal("last")
        stays(["two", "one", "last"])
        moves("last", "left", "left")
        are("last", "two", "one")

    with subtest("a stack goes out of the split it is in"):
        split("one", "below", "under")
        stays(["last", "two", "one", "under"])
        moves("one", "left")
        are("last", "one", "under", "two")

    deck = 'include = ["/etc/springchick/config.toml"]\n[main]\nlayout = "deck"'
    ours = "/home/tester/.config/springchick"
    machine.succeed(f"runuser -l tester -c 'mkdir -p {ours}'; echo {shlex.quote(deck)} > {ours}/config.toml")
    desktop("reload")

    with subtest("on a phone, a window goes past the one it is stacked with"):
        moves("one", "right")
        are("last", "under", "one", "two")

    with subtest("on a phone, a window goes out of its stack"):
        moves("one", "left", "left")
        are("one", "last", "under", "two")

    nothing_crashed()
  '';
}
