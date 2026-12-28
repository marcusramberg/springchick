import json
import re
import shlex
import time
from collections.abc import Generator
from contextlib import contextmanager
from typing import Callable, NamedTuple

SITE = "http://127.0.0.1:8000"
SERVER = "unix:///run/user/1000/rex/server.sock"
APP = "org.fjordxy.wayland.window"
SHELL = "com.superlogical.terminal.shell"
PAGE = "org.fjordxy.web.page"
VIEWER = "com.superlogical.viewer.file"
FILES = "com.superlogical.fs.browser"
PASSWORD = "2580"

# A window is known by its title, and the block of a terminal or a page by what
# it was opened as here. One that nothing here opened is a `?`.
blocks: dict[str, str] = {}


class Window(NamedTuple):
    front: bool
    id: int
    workspace: int
    title: str


def tester(cmd: str) -> str:
    run = f"export XDG_RUNTIME_DIR=/run/user/1000; {cmd}"
    return machine.succeed(f"runuser -l tester -c {shlex.quote(run)}").strip()


def desktop(verb: str) -> str:
    return tester(f"springchick {verb}").removeprefix("ok").strip()


def rex(cmd: str) -> str:
    return tester(f"rex -S {SERVER} --autostart=false {cmd}")


# How to ask each machine's server.
servers: list[Callable[[str], str]] = [rex]


@contextmanager
def on(node: BaseMachine) -> Generator[None]:
    """What is done and looked at is of the desktop there, and of its server."""
    global machine, servers
    was = machine, servers
    machine = node
    servers = [rex]
    yield
    machine, servers = was


def on_desktop() -> list[Window]:
    """By workspace, each from left to right."""
    lines = re.findall(r"^\s*(\*?)(\d+) (\d+) \S+ ?(.*)$", desktop("windows"), re.M)
    return [Window(bool(front), int(id), int(at), title) for front, id, at, title in lines]


def on_server() -> list[list[dict[str, str]]]:
    """Each session's blocks, in the order it has them."""
    return [blocks for rex in servers for blocks in held_by(rex)]


def held_by(rex: Callable[[str], str]) -> list[list[dict[str, str]]]:
    held = []
    for session in json.loads(rex("ls --json"))["sessions"]:
        ask = shlex.quote(json.dumps({"session_id": session["session_id"]}))
        # It may have ended since.
        view = json.loads(rex(f"api call session.view {ask} || echo null"))
        if view is not None:
            layers = [layer for w in view.get("windows", []) for layer in w["layers"]]
            held.append([block for layer in layers for block in layer["blocks"]])
    return held


def ids() -> set[str]:
    return {block["block_id"] for session in on_server() for block in session}


def workspaces() -> list[list[str]]:
    """Those that have a window."""
    rows: dict[int, list[str]] = {}
    for window in on_desktop():
        rows.setdefault(window.workspace, []).append(window.title)
    return [rows[at] for at in sorted(rows)]


def sessions() -> list[list[str]]:
    def name(block: dict[str, str]) -> str:
        label, known = block["label"], blocks.get(block["block_id"], "?")
        return label if block["flavor"] == APP else known

    return [[name(block) for block in session] for session in on_server()]


def says(name: str) -> list[str]:
    """What the blocks of the app's windows show where those are not."""

    def show(rex: Callable[[str], str]) -> list[str]:
        held = [block for session in held_by(rex) for block in session]
        apps = [b["block_id"] for b in held if (b["flavor"], b["label"]) == (APP, name)]
        return [" ".join(rex(f"capture -b {id}").split()) for id in apps]

    return [said for rex in servers for said in show(rex)]


def front() -> str:
    return next((window.title for window in on_desktop() if window.front), "")


def has(name: str) -> bool:
    return name in [window.title for window in on_desktop()]


def block(name: str) -> str:
    return next(id for id, called in blocks.items() if called == name)


def is_page(name: str) -> bool:
    return flavors(name) == [PAGE]


def flavors(name: str) -> list[str]:
    held = [block for session in on_server() for block in session]
    return [b["flavor"] for b in held if blocks.get(b["block_id"]) == name]


def wait(what: str, holds: Callable[[], bool], seconds: float = 20) -> None:
    end = time.monotonic() + seconds
    while not holds():
        if time.monotonic() > end:
            # What follows fails too when a server is not there to ask.
            machine.log(f"never: {what}")
            said = [f"never: {what}", f"workspaces {workspaces()}", f"sessions {sessions()}"]
            for rex in servers:
                shells = [b for held in held_by(rex) for b in held if b["flavor"] == SHELL]
                for id in [b["block_id"] for b in shells]:
                    said += [f"-- {blocks.get(id, '?')}", rex(f"capture -b {id}")]
            raise AssertionError("\n".join([*said, desktop("windows")]))
        time.sleep(0.2)


def window(name: str) -> int:
    wait(f"a window called {name}", lambda: has(name))
    return next(window.id for window in on_desktop() if window.title == name)


def settle(what: str, holds: Callable[[list[list[str]]], bool], seconds: float) -> None:
    """The sessions are the workspaces, none more and none less, which are as
    `holds` has it, and still are `seconds` later: what comes late has come."""

    def held() -> bool:
        rows = workspaces()
        return holds(rows) and sorted(sessions()) == sorted(rows)

    wait(what, held, 40)
    time.sleep(seconds)
    wait(f"{what}, and it stays so", held, 0)


def stays(*want: list[str], seconds: float = 4) -> None:
    settle(f"workspaces and sessions {list(want)}", lambda rows: rows == list(want), seconds)


def agree(count: int) -> None:
    settle(f"{count} workspaces that are sessions", lambda rows: len(rows) == count, 3)


def opened(name: str, act: Callable[[], object], titled: bool = True) -> None:
    """Does `act`, which opens one window, called that, on one block."""
    had, held = len(on_desktop()), ids()
    act()
    wait(f"a window and a block for {name}", lambda: len(on_desktop()) > had and ids() > held, 40)
    fresh = ids() - held
    assert len(fresh) == 1, f"{name} opened {len(fresh)} blocks"
    blocks[fresh.pop()] = name
    if titled:
        wait(f"{name} is called that", lambda: has(name), 40)


def chord(*keys: str) -> None:
    for key in keys[:-1]:
        desktop(f"keydown {key}")
    desktop(f"key {keys[-1]}")
    for key in keys[:-1]:
        desktop(f"keyup {key}")


def type_in(name: str, line: str, rex: Callable[[str], str] = rex) -> None:
    rex(f"send --submit -b {block(name)} {shlex.quote(line)}")


def say_name(name: str, rex: Callable[[str], str] = rex) -> None:
    type_in(name, f"PROMPT_COMMAND=; PS1='$ '; printf '\\033]2;{name}\\007'", rex)
    wait(f"{name} says its name", lambda: has(name))


def terminal(name: str, act: Callable[[], object] = lambda: chord("Super_L", "Return")) -> None:
    opened(name, act, titled=False)
    say_name(name)


def agent(name: str) -> None:
    """A terminal an agent works in: each line typed in it is a command it runs."""
    terminal(name)
    works(name)


def works(name: str, rex: Callable[[str], str] = rex) -> None:
    """An agent, from now on."""
    type_in(name, "stand-in-agent", rex)
    status = f"block call -b {block(name)} program_status '{{}}'"
    wait(f"{name} is an agent", lambda: "claude-code" in rex(status))


def app(name: str) -> None:
    opened(name, lambda: desktop(f"open {name}"))


def page(name: str) -> None:
    opened(name, lambda: desktop(f"page {SITE}/{name}.html"))


def in_omnibar(text: str) -> None:
    desktop("omnibar")
    for letter in text:
        chord(*{"/": ["slash"], "~": ["Shift_L", "grave"]}.get(letter, [letter]))


def links(name: str, path: str, rex: Callable[[str], str] = rex) -> None:
    """The terminal shows a link to the file, which the next `s` presses."""
    focus(name)
    type_in(name, f"clear; ls --hyperlink=always {path}", rex)
    time.sleep(1)
    chord("Control_L", "Shift_L", "o")


def attach(name: str) -> None:
    """The session of that name, by the omnibar."""
    in_omnibar(name)
    offered = rf"^\*\S+ session {name}$"
    wait(f"{name} is offered", lambda: re.search(offered, desktop("sheet"), re.M) is not None)
    desktop("key Return")


def background(command: str) -> None:
    """Runs it as nobody's: no window it was started from is known. What it
    starts outlives it, as the one webxy of all pages does its first."""
    machine.succeed(
        "systemd-run --user -M tester@.host --collect --property=KillMode=process "
        f"--setenv=WAYLAND_DISPLAY=springchick-0 -- /run/current-system/sw/bin/{command}"
    )


def focus(name: str) -> None:
    desktop(f"focus {window(name)}")
    wait(f"{name} is in front", lambda: front() == name)


def close(name: str) -> None:
    """As Super+Q does."""
    focus(name)
    desktop("run close-app")


def carry(name: str, *way: str) -> None:
    """Moves it a workspace `up` or `down`, once for each."""
    focus(name)
    for step in way:
        desktop(f"run move-window-{step}")


def follows_its_block(name: str, rex: Callable[[str], str] = rex) -> None:
    """The page goes where its block is asked to go, and its block knows it did."""
    call = f"block call -s {block(name)} -b {block(name)}"
    for there in ["three", name]:
        # An address of its own, so that no cache has it.
        url = f"{SITE}/{there}.html?{time.monotonic()}"
        rex(f"{call} navigate {shlex.quote(json.dumps({'url': url}))}")
        wait(f"{name} goes to {there}", lambda: has(there))
        wait("its block knows", lambda: json.loads(rex(f"{call} state '{{}}'"))["title"] == there)


def signal(unit: str, name: str) -> None:
    machine.succeed(f"systemctl --user -M tester@.host kill --signal={name} {unit}.service")


def unlocks() -> None:
    """The desktop locks, and the password typed then opens it."""

    def told(what: str) -> int:
        journal = "journalctl -b _SYSTEMD_USER_UNIT=springchick.service"
        return int(machine.succeed(f"{journal} | grep -c 'session {what}' || true"))

    locked, unlocked = told("locked"), told("unlocked")
    machine.succeed("loginctl lock-sessions")
    wait("it is locked", lambda: told("locked") > locked)
    # The lock screen is up a moment later.
    time.sleep(3)
    for key in [*PASSWORD, "Return"]:
        desktop(f"key {key}")
    wait("the password opens it", lambda: told("unlocked") > unlocked)


def desktop_is_up() -> None:
    ask = "XDG_RUNTIME_DIR=/run/user/1000 springchick windows"
    machine.wait_until_succeeds(f"runuser -l tester -c {shlex.quote(ask)}", timeout=120)


def restart() -> None:
    """Another run of the desktop has the same workspaces, in any order."""
    was = sorted(workspaces())
    machine.succeed("systemctl --user -M tester@.host restart springchick.service")
    desktop_is_up()
    settle(f"back are {was}", lambda rows: sorted(rows) == was, 4)


def nothing_crashed() -> None:
    # foot does when the focus comes to its window while that closes.
    machine.fail(
        "journalctl -b | grep -v foot"
        " | grep -iE 'panicked at|SIGSEGV|SIGABRT|stack backtrace|segfault'"
    )


machine.wait_for_unit("multi-user.target")
desktop_is_up()
machine.wait_for_open_port(8000)
