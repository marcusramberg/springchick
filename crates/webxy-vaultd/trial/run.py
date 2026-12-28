#!/usr/bin/env python3
"""run.py BIN_DIR CORE KEEPASSXC_CLI TOOLS passkeys|logins|popups|lock|pin|terminal|tui|clipboard|window|window-locks|window-starts|blocks

springchick in a hidden sway, and webxy, webxy-proxy, webxy-vaultd and sc-lock
in it, with a vault, a profile, a sensor and a logind made for the trial. The
part `blocks` has a Rex server too, and wants a rex in TOOLS.
$TRIAL_SIZE is springchick's size, and the pictures go to $TRIAL_OUT."""
import urllib.parse
import array, base64, hashlib, http.server, json, os, queue, re, shutil, signal, socket, subprocess, sys, tempfile, threading, time
from pathlib import Path

BIN, CORE, CLI, TOOLS = (Path(p).resolve() for p in sys.argv[1:5])
HERE, OUT = Path(__file__).resolve().parent, Path(os.environ["TRIAL_OUT"])
PASSWORD = "throwaway"
PIN = "246810" if sys.argv[5] == "pin" else None
# It never answers, as `rex` is a stub: the drawer has it to say after each question.
SERVER = "far" if sys.argv[5] in ("window", "logins") else None
PAD_AT = 1596
home = Path(tempfile.mkdtemp(prefix="webxy-"))
run_dir = home / "run"
run_dir.mkdir(mode=0o700)
OUT.mkdir(exist_ok=True)
GREEN = bytes.fromhex("4a9f82")
SIZE = os.environ.get("TRIAL_SIZE", "1280x800")
# Nothing of the user's own is found by springchick: no Rex, no tailnet.
stubs = home / "stubs"
stubs.mkdir()
for name, body in (("systemd-run", 'while [ "$1" != "--" ]; do shift; done; shift; exec "$@"'), ("tailscale", "exit 1"), ("rex", "exit 1")):
    (stubs / name).write_text(f"#!{shutil.which('sh')}\n{body}\n")
    (stubs / name).chmod(0o755)
(home / "config/springchick").mkdir(parents=True)
(home / "config/springchick/config.toml").write_text('[main]\nlocker = "sc-lock"\n')
controls = home / "share/springchick/controls"
controls.mkdir(parents=True)
shutil.copy(HERE.parent / "share/vault.toml", controls)
env = {k: v for k, v in os.environ.items()
       if not k.startswith(("REX_", "WEBXY_", "WAYLAND_", "DBUS_", "SPRINGCHICK_")) and k not in ("DISPLAY", "SWAYSOCK")}
env.update(PATH=":".join(map(str, (stubs, BIN, TOOLS / "bin", Path(shutil.which("env")).parent, Path(shutil.which("sh")).parent))),
           XDG_DATA_DIRS=str(home / "share"), XDG_CONFIG_DIRS=str(home / "none"), REX_RUNTIME_DIR=str(run_dir / "rex"), REX_SERVER=f"unix://{run_dir}/no-rex.sock",
           SPRINGCHICK_BACKEND="winit", SPRINGCHICK_WINIT_SIZE=SIZE)
env.update(HOME=str(home), XDG_RUNTIME_DIR=str(run_dir), XDG_STATE_HOME=str(home / "state"),
           XDG_CONFIG_HOME=str(home / "config"), XDG_CACHE_HOME=str(home / "cache"), XDG_DATA_HOME=str(home / "data"),
           DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={run_dir}/system", DBUS_SESSION_BUS_ADDRESS=f"unix:path={run_dir}/session",
           WLR_BACKENDS="headless", WLR_LIBINPUT_NO_DEVICES="1", WLR_RENDERER="pixman", GSK_RENDERER="cairo",
           LIBGL_ALWAYS_SOFTWARE="1", WEBKIT_DISABLE_DMABUF_RENDERER="1")
results, started, windows = [], [], set()


def check(what, ok, detail=""):
    results.append(bool(ok))
    print("ok  " if ok else "FAIL", what, "" if ok else f"[{detail}]", flush=True)


def start(name, *args, **more):
    log = open(OUT / f"{name}.log", "w")
    child = subprocess.Popen([str(a) for a in args], env=env | more, stdout=log, stderr=log, stdin=subprocess.DEVNULL)
    started.append(child)
    return child


def until(what, test, patience=15):
    end = time.monotonic() + patience
    while time.monotonic() < end:
        got = test()
        if got:
            return got
        time.sleep(0.05)
    print("the page last heard", list(heard.queue), flush=True)
    picture("stuck")
    raise SystemExit(f"never happened: {what}")


def tool(name, *args):
    return subprocess.run([str(TOOLS / "bin" / name), *map(str, args)], env=env, capture_output=True, text=True, timeout=15)


def hand(method, *args, path="/net/reactivated/Fprint/Device/0", to="net.reactivated.Fprint", face="trial.Hand"):
    got = tool("dbus-send", "--system", "--print-reply", f"--dest={to}", path, f"{face}.{method}", *args)
    return "true" in got.stdout


def touch(result):
    until(f"the sensor reads ({result})", lambda: hand("Reads"))
    # One that was on it as the question came up is no answer.
    time.sleep(0.6)
    return until(f"it still does ({result})", lambda: hand("Touch", f"string:{result}"))


def hint(on):
    """logind's word alone, with springchick's screen left as it is."""
    hand("SetLockedHint", f"boolean:{str(on).lower()}", path="/org/freedesktop/login1/session/auto",
         to="org.freedesktop.login1", face="org.freedesktop.login1.Session")
    time.sleep(0.3)


def hinted():
    return hand("Get", "string:org.freedesktop.login1.Session", "string:LockedHint",
                path="/org/freedesktop/login1/session/_31", to="org.freedesktop.login1",
                face="org.freedesktop.DBus.Properties")


def shell(line):
    with socket.socket(socket.AF_UNIX) as to:
        to.settimeout(15)
        to.connect(str(run_dir / "springchick-ipc.sock"))
        to.sendall(f"{line}\n".encode())
        said = to.makefile().readline().strip()
    if not said.startswith("ok"):
        raise SystemExit(f"springchick: {line}: {said}")
    return said


def picture(name):
    time.sleep(0.5)
    tool("grim", OUT / f"{name}.png")


def keys(*names):
    time.sleep(0.25)
    for name in names:
        shell(f"key {name}")


def fill():
    for what, name in (("down", "Control_L"), ("down", "Shift_L"), ("", "l"), ("up", "Shift_L"), ("up", "Control_L")):
        shell(f"key{what} {name}")


def green():
    """The middle of the green word in the drawer's foot, if there is one. The rail's own green is at the left."""
    shot = home / "shot.ppm"
    tool("grim", "-t", "ppm", shot)
    head, pixels = shot.read_bytes().split(b"\n255\n", 1)
    wide = int(head.split()[1])
    seen = []
    at = pixels.find(GREEN)
    while at >= 0:
        if at % 3 == 0 and at // 3 % wide > wide / 6:
            seen.append((at // 3 % wide, at // 3 // wide))
        at = pixels.find(GREEN, at + 1)
    if len(seen) < 40:
        return None
    xs, ys = zip(*seen)
    return (min(xs) + max(xs)) // 2, (min(ys) + max(ys)) // 2


def press_green(what):
    until(what, green, 8)
    # Nor is a press that was on its way.
    time.sleep(0.6)
    x, y = green()
    shell(f"tap {x} {y}")


def press_as_it_opens(what):
    """A page chooses when the drawer opens, so also under a press meant for the page."""
    began = unseen = looked = time.monotonic()
    while not (at := green()):
        unseen, looked = looked, time.monotonic()
        if looked - began > 8:
            raise SystemExit(f"never happened: {what}")
    shell("tap {} {}".format(*at))
    if time.monotonic() - unseen > 0.5:
        raise SystemExit(f"too slow a computer to press on {what} as it opens")


def sign_in(name, secret):
    said("login")
    time.sleep(0.4)
    keys(*name, "Tab", *secret, "Return")
    got = said("in")
    if (got["name"], got["password"]) != (name, secret):
        raise SystemExit(f"typed {name} {secret} and the site got {got}")


def password(text):
    time.sleep(0.6)
    keys(*text, "Return")


def raw(text):
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


heard = queue.Queue()
step = "create"


class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        if self.path == "/login?boxed":
            self.send_header("Content-Security-Policy", "sandbox allow-scripts allow-forms")
        self.end_headers()
        page = "login.html" if self.path.startswith("/login") else "page.html"
        self.wfile.write(step.encode() if self.path == "/step" else (HERE / page).read_bytes())

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path == "/in":
            form = dict(urllib.parse.parse_qsl(body.decode()))
            heard.put({"kind": "in", "name": form.get("user"), "password": form.get("secret")})
            self.send_response(303)
            self.send_header("Location", "/login" if form.get("secret") == "bad" else "/")
            self.end_headers()
            return
        heard.put(json.loads(body))
        self.send_response(204)
        self.end_headers()

    def log_message(self, *_):
        pass


def said(kind, patience=15):
    try:
        got = heard.get(timeout=patience)
    except queue.Empty:
        picture("stuck")
        raise SystemExit(f"the page never said: {kind}")
    if got["kind"] != kind:
        raise SystemExit(f"the page said {got} and not {kind}")
    return got


def verified(made, got):
    for name, body in (("k", raw(made["key"])), ("d", raw(got["auth"]) + hashlib.sha256(raw(got["client"])).digest()),
                       ("s", raw(got["signature"]))):
        (home / name).write_bytes(body)
    return subprocess.run(["openssl", "pkeyutl", "-verify", "-pubin", "-keyform", "DER", "-inkey", home / "k", "-rawin",
                           "-digest", "sha256", "-in", home / "d", "-sigfile", home / "s"], capture_output=True).returncode == 0


def signs(what, made):
    got = said("get")
    ok = "error" not in got and verified(made, got) and json.loads(raw(got["client"]))["challenge"] == got["challenge"]
    check(what, ok, got)


def free():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def desk():
    for name in ("system", "session"):
        (home / f"{name}.conf").write_text(
            '<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" '
            '"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd"><busconfig>'
            f"<type>{name}</type><listen>unix:path={run_dir}/{name}</listen><auth>EXTERNAL</auth>"
            '<policy context="default"><allow send_destination="*" eavesdrop="false"/><allow own="*"/><allow user="*"/>'
            "<allow receive_sender=\"*\"/></policy></busconfig>")
        start(f"bus-{name}", TOOLS / "bin/dbus-daemon", f"--config-file={home}/{name}.conf", "--nofork")
        until(f"the {name} bus", (run_dir / name).exists)
    start("buses", TOOLS / "bin/python3", HERE / "buses.py", *(["--no-sensor"] if PIN else []))
    until("the sensor", lambda: "ready" in (OUT / "buses.log").read_text())
    (home / "sway").write_text(f"output HEADLESS-1 resolution {SIZE}\ndefault_border none\nxwayland disable\n")
    start("sway", TOOLS / "bin/sway", "-c", home / "sway")
    env["WAYLAND_DISPLAY"] = until("sway", lambda: next((p.name for p in run_dir.glob("wayland-?")), None))
    # It reads a window's block off the parents of its process, this one's too,
    # and passes over the one it was started in.
    start("springchick", BIN / "springchick", REX_BLOCK=os.environ.get("REX_BLOCK", ""))
    until("springchick", (run_dir / "springchick-ipc.sock").exists, 30)
    env["WAYLAND_DISPLAY"] = until("its display", lambda: next((p.name for p in run_dir.glob("springchick-?")), None))


def vault():
    path = home / "test.kdbx"
    subprocess.run([CLI, "db-create", "-p", path], input=f"{PASSWORD}\n{PASSWORD}\n", text=True, env=env, check=True, capture_output=True)
    agent = start("vaultd", BIN / "webxy-vaultd", "--vault", path, "--core", CORE, *(["--pin"] if PIN else []), *(["--server", SERVER] if SERVER else []))
    until("the agent", (run_dir / "webxy/vault.sock").exists)
    return path, agent


def browse(url):
    port = free()
    start("proxy", BIN / "webxy-proxy", "--listen", f"127.0.0.1:{port}")
    state = home / "state/webxy"
    until("the proxy", lambda: all((state / n).exists() for n in ("token", "pin", "ca.pem")))
    env.update(WEBXY_TOKEN=(state / "token").read_text().strip(), WEBXY_PIN=(state / "pin").read_text().strip())
    return start("webxy", BIN / "webxy", "--proxy", f"127.0.0.1:{port}", url)


def into_the_page():
    for _ in range(6):
        if heard.empty():
            keys("Tab")
            time.sleep(0.3)
    said("focus", 5)


def trial(part):
    site = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Site)
    threading.Thread(target=site.serve_forever, daemon=True).start()
    path, agent = vault()
    browse(f"http://localhost:{site.server_port}/")
    opened = said("open", 30)
    check("the page cannot reach the agent's handler", not opened["reach"]["has"], opened)
    into_the_page()
    part(path, agent, site)
    logs = "".join(p.read_text(errors="replace") for p in OUT.glob("*.log"))
    logs += "".join(p.read_text(errors="replace") for p in run_dir.glob("webxy/*.log"))
    secrets = (PASSWORD, "246810", "PRIVATE KEY", "redden", "newden")
    check("no log holds a password or a private key", not any(secret in logs for secret in secrets))


REFUSED = ("NotAllowedError", "The passkey was not used.")


def passkeys(path, agent, site):
    global step
    keys("Return")
    picture("1-unlock")
    keys("Return")
    password("wrong")
    picture("2-wrong")
    password(PASSWORD)
    time.sleep(1)
    picture("3-approve-create")
    keys("Return")
    made = said("create")
    check("a passkey is made after the password and a yes", made.get("right") and not made.get("error"), made)
    client = json.loads(raw(made["client"]))
    check("it is for the page's own origin and challenge",
          (client["origin"], client["challenge"]) == (f"http://localhost:{site.server_port}", made["challenge"]), client)
    check("its authenticator data carries the credential", raw(made["id"]) in raw(made["auth"]), made)
    step = "get"

    keys("Return")
    until("a finger is read", lambda: hand("Touch", "string:verify-retry-scan"))
    picture("4-finger")
    hand("Forge")
    time.sleep(0.8)
    check("a finger that another program makes up signs nothing", heard.empty())
    touch("verify-match")
    signs("a finger signs, with no password typed", made)

    keys("Return")
    touch("verify-no-match")
    picture("5-missed")
    check("a strange finger signs nothing", heard.empty())
    touch("verify-match")
    signs("and the right one after it does", made)

    keys("Return")
    touch("verify-no-match")
    time.sleep(0.5)
    keys("p")
    picture("6-fallback")
    password(PASSWORD)
    signs("the password signs in the finger's place", made)

    keys("Return")
    touch("verify-no-match")
    time.sleep(0.5)
    keys("p")
    time.sleep(0.8)
    keys(*"wro", "Escape")
    picture("6a-put-away")
    check("putting the drawer away signs nothing", heard.empty())
    touch("verify-match")
    signs("and leaves the finger to sign", made)

    step = "abort"
    keys("Return")
    until("a finger is read", lambda: hand("Touch", "string:verify-retry-scan"))
    time.sleep(0.6)
    keys("p")
    time.sleep(0.8)
    keys(*"throw")
    said("get")
    keys(*"away", "Return")
    picture("6b-taken-back")
    got = said("pressed")
    check("a page that takes its question back gets nothing of the password", got["keys"] == "", got)
    keys("Escape")
    step = "fullscreen"
    keys("Return")
    until("a finger is read", lambda: hand("Touch", "string:verify-retry-scan"))
    time.sleep(0.4)
    keys("p")
    time.sleep(0.3)
    keys(*"throw")
    time.sleep(1.2)
    picture("6b-stays-small")
    keys(*"away", "Return")
    signs("nor does one that asks for the whole screen, and what is typed proves right", made)
    step = "get"

    keys("Return")
    touch("verify-no-match")
    shell("run toggle-fullscreen")
    time.sleep(0.6)
    keys("p")
    got = said("get")
    picture("6c-fullscreen")
    check("with no room for the drawer the request ends", got.get("error") == "NotAllowedError", got)
    shell("run toggle-fullscreen")
    time.sleep(0.6)

    keys("Return")
    picture("7-to-cancel")
    keys("Escape")
    got = said("get")
    check("Escape cancels", got.get("error") == "NotAllowedError", got)

    keys("Return")
    touch("verify-no-match")
    shell("run lock")
    until("springchick tells logind that it locked", hinted)
    got = said("get")
    check("locking the screen ends a waiting request", (got.get("error"), got.get("said")) == REFUSED, got)
    hand("Forge")
    time.sleep(0.8)
    picture("6b-locked")
    check("the lock screen stays, whatever another program says", hinted())
    touch("verify-match")
    until("and that it is open again", lambda: not hinted())
    check("a finger that opens the screen signs nothing", heard.empty())
    hand("Hold", "boolean:true")
    shell("run lock")
    until("springchick locks again", hinted)
    time.sleep(1)
    hand("Touch", "string:verify-match")
    hand("Hold", "boolean:false")
    time.sleep(1)
    check("a finger that another program read does not open the screen", hinted())
    touch("verify-match")
    until("the lock screen gets the sensor after the other", lambda: not hinted())
    hint(True)
    hand("Forge")
    keys("Return")
    got = said("get")
    check("a locked screen refuses at once, whatever another program says", got.get("error") == "NotAllowedError", got)
    hint(False)
    keys("Return")
    time.sleep(1.5)
    check("the finger that opened the screen does not sign afterwards either", heard.empty())
    touch("verify-match")
    signs("an open screen needs a finger and not the vault's password again", made)

    with socket.socket(socket.AF_UNIX) as stranger:
        stranger.settimeout(3)
        stranger.connect(str(run_dir / "webxy/vault.sock"))
        try:
            stranger.sendall(b'{"ask":{"kind":"get","origin":"https://a.test","public_key":{}}}\n')
            answer = stranger.recv(100)
        except (BrokenPipeError, ConnectionResetError):
            answer = b""
    check("a program that is not webxy is turned away", answer == b"", answer)
    core = subprocess.run(["pgrep", "-P", str(agent.pid)], capture_output=True, text=True).stdout.split()
    for name, pid in (("agent", agent.pid), ("core", *core)):
        try:
            open(f"/proc/{pid}/mem", "rb").close()
            shut = False
        except PermissionError:
            shut = True
        check(f"no other program reads the {name}'s memory", shut)

    hand("AskToLock")
    time.sleep(6.5)
    keys("Return")
    picture("8-forgotten")
    keys("Return")
    check("a lock nothing confirmed asks for the password again", heard.empty())
    password(PASSWORD)
    time.sleep(1)
    keys("Return")
    signs("and the password opens it", made)

    subprocess.run([CLI, "add", "-q", "-u", "second", "--url", f"http://localhost:{site.server_port}", "-p", path, "Second login"],
                   input=f"{PASSWORD}\nredden\n", text=True, env=env, capture_output=True, check=True)
    step = "create"
    keys("Return")
    until("a finger is read", lambda: hand("Touch", "string:verify-retry-scan"))
    picture("8b-joins")
    touch("verify-match")
    second = said("create")
    shown = subprocess.run([CLI, "show", "-q", "-s", "-a", "Password", "-a", "KPEX_PASSKEY_CREDENTIAL_ID", path, "Second login"],
                           input=PASSWORD + "\n", text=True, env=env, capture_output=True)
    check("a passkey goes into the login of its user", shown.stdout.split() == ["redden", second.get("id")], shown.stdout + shown.stderr)
    step = "any"
    keys("Return")
    picture("9-accounts")
    check("no finger is read before an account is chosen", not hand("Touch", "string:verify-match"))
    keys("j", "Return")
    picture("10-chosen")
    touch("verify-match")
    got = said("get")
    signer = {made["id"]: made, second.get("id"): second}.get(got.get("id"))
    check("the account that was chosen signs", signer and verified(signer, got), got)

    step = "none"
    keys("Return")
    time.sleep(1)
    picture("10b-none")
    check("a page does not hear at once that there is no passkey", heard.empty())
    keys("Escape")
    got = said("get")
    check("and no more than of any refusal", (got.get("error"), got.get("said")) == REFUSED, got)
    step = "again"
    keys("Return")
    time.sleep(1)
    picture("10c-has-one")
    check("nor that there is one already", heard.empty())
    keys("Return")
    got = said("create")
    check("until the person tells it", got.get("error") == "InvalidStateError", got)

    hand("LogInAgain")
    time.sleep(6)
    hint(True)
    keys("Return")
    got = said("create")
    check("after another login the screen that locks is its", got.get("error") == "NotAllowedError", got)
    hint(False)

    shown = subprocess.run([CLI, "show", "-q", "-a", "KPEX_PASSKEY_CREDENTIAL_ID", path, "localhost (Passkey)"],
                           input=PASSWORD + "\n", text=True, env=env, capture_output=True)
    check("stock KeePassXC finds the passkey in the vault", shown.stdout.strip() == made["id"], shown.stderr)
    with socket.socket(socket.AF_UNIX) as stranger:
        stranger.settimeout(3)
        stranger.connect(str(run_dir / "springchick/controls/vault.sock"))
        try:
            stranger.sendall(b'{"id":1,"call":"subscribe"}\n')
            answer = stranger.recv(100)
        except (BrokenPipeError, ConnectionResetError):
            answer = b""
    check("and one that is not springchick hears nothing of the drawer", answer == b"", answer)

    step = "none"
    keys("Return")
    time.sleep(0.6)
    keys("Return")
    password(PASSWORD)
    time.sleep(1)
    keys("Escape")
    said("get")
    step = "number"
    for title in keepassxc("ls", path).splitlines():
        keepassxc("rm", path, title)
    keepassxc("add", "-u", "ada@localhost", "--url", f"http://localhost:{site.server_port}", "-p", path, "Cloud", more="redden\n")
    for keep, title in (("n", "localhost (Passkey)"), (None, "Cloud")):
        keys("Return")
        until("a finger is read", lambda: hand("Touch", "string:verify-retry-scan"))
        picture("11-only-login")
        if keep:
            keys(keep)
            time.sleep(0.5)
            picture("11b-kept-apart")
        touch("verify-match")
        got = said("create")
        shown = keepassxc("show", "-s", "-a", "UserName", "-a", "KPEX_PASSKEY_CREDENTIAL_ID", path, title).split()
        name = "8f3a0c51d2e94b7783fd1c5ab0e6d924" if keep else "ada@localhost"
        check(f"a passkey that the site gave a number goes into {title}", got.get("id") and shown == [name, got["id"]], (got, shown))
        keepassxc("rm", path, "localhost (Passkey)")


def again():
    """Two requests, which may overtake each other."""
    came = {}
    try:
        while set(came) != {"open", "focus"}:
            one = heard.get(timeout=15)
            came[one["kind"]] = one
    except queue.Empty:
        picture("stuck")
        raise SystemExit(f"the page said only {came}")
    return came["open"]


def saved(path):
    got = subprocess.run([CLI, "show", "-q", "-s", "-a", "UserName", "-a", "Password", path, "localhost"],
                         input=PASSWORD + "\n", text=True, env=env, capture_output=True)
    return got.stdout.split()


def popups(path, _agent, site):
    """A popup's page has the script handlers of the page that opened it."""
    global step
    other = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Site)
    threading.Thread(target=other.serve_forever, daemon=True).start()
    keys("Return")
    time.sleep(0.5)
    keys("Return")
    password(PASSWORD)
    time.sleep(1)
    keys("Return")
    made = said("create")
    for whose, port in (("its opener's site", site.server_port), ("another site", other.server_port)):
        at = f"http://localhost:{port}"
        step = f"popup {at}/"
        keys("Return")
        opened = said("open")
        into_the_page()
        check(f"a popup of {whose} has its opener, and cannot reach the handler", opened["opener"] and not opened["reach"]["has"], opened)
        step = "any"
        keys("Return")
        time.sleep(0.6)
        picture(f"90-{port == site.server_port}-asks")
        keys("Escape")
        got = said("get")
        check(f"a popup of {whose} asks in its own window, where Escape refuses", (got.get("error"), got.get("said")) == REFUSED, got)
        keys("Return")
        time.sleep(0.6)
        touch("verify-match")
        got = said("get")
        check(f"and signs in to {whose}", "error" not in got and verified(made, got) and json.loads(raw(got["client"]))["origin"] == at, got)
        if port == other.server_port:
            step = "/login"
            keys("Return")
            sign_in("fox", "redden")
            again()
            until("the offer", green, 8)
            picture("91-offer")
            press_green("save")
            until("the login is saved", lambda: saved(path) == ["fox", "redden"], 8)
            check("a login typed in a popup is offered there", True)
            until("the drawer goes", lambda: green() is None, 5)
            keys("Return")
            said("login")
            time.sleep(0.6)
            fill()
            got = said("changed")
            check("and is filled in there", (got["name"], got["password"]) == ("fox", "redden"), got)
            picture("92-filled")
            keys("Return")
            said("in")
            again()
        step = "close"
        keys("Return")
        got = said("told")
        check(f"a popup of {whose} answers its opener and goes", (got["said"], got["from"]) == ("done", at), got)
        time.sleep(1)
        picture(f"93-{port == site.server_port}-closed")
        step = "get"
        keys("Return")
        time.sleep(0.6)
        touch("verify-match")
        signs("and the opener's page still signs in", made)
    step = f"beside {at}/"
    keys("Return")
    said("open")
    into_the_page()
    shell("focus 0")
    for what, name in (("down", "Super_L"), ("", "q"), ("up", "Super_L")):
        shell(f"key{what} {name}")
    # One window is left: "ok *3 1 unknown_0 trial".
    until("the opener is gone", lambda: "|" not in shell("windows"), 5)
    shell("focus " + shell("windows").split()[1].lstrip("*"))
    step = "any"
    time.sleep(0.5)
    keys("Return")
    time.sleep(0.6)
    touch("verify-match")
    got = said("get")
    check("a popup that outlives its opener signs in", "error" not in got and verified(made, got), got)


def logins(path, _agent, _site):
    global step

    def kept():
        return saved(path)

    step = "/login?own"
    keys("Return")
    got = {one["kind"]: one for one in (heard.get(timeout=15), heard.get(timeout=15))}["in"]
    again()
    time.sleep(1.8)
    check("a password that the page itself put there is not offered", got["password"] == "planted" and green() is None, got)
    step = "/login"
    keys("Return")
    sign_in("fox", "bad")
    time.sleep(1.5)
    picture("12-refused")
    check("a password the site refused is not offered", green() is None)
    sign_in("fox", "redden")
    again()
    until("the offer", green, 8)
    picture("13-save")
    check("nothing is saved before save is pressed", kept() == [])
    press_green("save")
    picture("13b-drawer")
    check("nor before the vault is opened", kept() == [])
    password(PASSWORD)
    until("the login is saved", lambda: kept() == ["fox", "redden"], 8)
    check("then it is saved, as stock KeePassXC reads it", True)
    until("the drawer goes", lambda: green() is None, 5)

    keys("Return")
    opened = said("login")
    check("the page reaches neither the handler nor the filling", not opened["reach"] and opened["fill"] == "undefined", opened)
    time.sleep(0.6)
    picture("14-key")
    fill()
    got = said("changed")
    check("the key fills in the login", (got["name"], got["password"]) == ("fox", "redden"), got)
    picture("15-filled")
    keys("Return")
    got = said("in")
    check("and the site takes it", got["password"] == "redden", got)
    again()
    time.sleep(1.8)
    check("a login the vault has is not offered", green() is None)

    step = "/login?boxed"
    keys("Return")
    opened = said("login")
    got = said("answer")
    check("a page in a sandbox of its own is not the site to a passkey", (opened["origin"], got.get("name")) == ("null", "SecurityError"), (opened, got))
    time.sleep(0.6)
    fill()
    time.sleep(1)
    picture("15b-boxed")
    check("nor to a login", heard.empty())
    keys(*"fox", "Tab", *"boxed", "Return")
    said("in")
    again()
    time.sleep(1.8)
    check("and what is typed there is not offered", green() is None)

    step = "/login"
    keys("Return")
    sign_in("fox", "newden")
    again()
    press_as_it_opens("the offer")
    time.sleep(1)
    check("a press as the drawer opens saves nothing", kept() == ["fox", "redden"])
    picture("16-update")
    fill()
    picture("16b-keyboard")
    check("the keys move the keyboard into the drawer and save nothing", kept() == ["fox", "redden"])
    keys("Return")
    until("the update is saved", lambda: kept() == ["fox", "newden"], 8)
    check("another password updates the login it is for", heard.empty())
    until("the drawer goes", lambda: green() is None, 5)

    hand("AskToLock")
    time.sleep(6.5)
    keys("Return")
    said("login")
    time.sleep(0.6)
    fill()
    picture("17-shut")
    check("with the vault shut nothing is filled in", heard.empty())
    password(PASSWORD)
    got = said("changed")
    check("until its password is typed in the drawer", got["password"] == "newden", got)


def digits(text):
    """On a phone with a finger, on the pad in the drawer."""
    time.sleep(0.8)
    if SIZE != "1224x2700":
        return keys(*text, "Return")
    pad = "123456789\b0\n"
    for digit in text + "\n":
        row, column = divmod(pad.index(digit), 3)
        shell(f"tap {283 + 338 * column} {PAD_AT + 192 * row}")
        time.sleep(0.05)


def pin(path, _agent, _site):
    """On a device with no sensor."""
    global step
    keys("Return")
    time.sleep(0.5)
    keys("Return")
    password(PASSWORD)
    time.sleep(1)
    keys("Return")
    made = said("create")
    check("a passkey is made after the password and a yes", made.get("right") and not made.get("error"), made)
    time.sleep(0.8)
    picture("30-offer")
    digits("2468")
    picture("31-short")
    digits(PIN)
    picture("32-again")
    digits(PIN)
    time.sleep(1.5)
    picture("33-set")
    step = "get"

    keys("Return")
    time.sleep(0.8)
    picture("34-use-the-pin")
    keys("Return")
    picture("35-pin")
    digits("000000")
    time.sleep(0.8)
    picture("36-wrong")
    check("a wrong PIN signs nothing", heard.empty())
    digits(PIN)
    signs("the PIN signs, with no sensor and no password", made)

    keys("Return")
    time.sleep(0.8)
    keys("Return")
    for _ in range(5):
        digits("000000")
        time.sleep(0.5)
    picture("37-off")
    password(PIN)
    time.sleep(0.8)
    check("after five wrong ones the right PIN signs nothing", heard.empty())
    password(PASSWORD)
    signs("until the vault's password is typed", made)
    time.sleep(0.8)
    picture("38-offer-again")
    keys("Escape")
    time.sleep(0.5)
    keys("Return")
    time.sleep(0.8)
    keys("Return")
    digits(PIN)
    signs("and then the PIN does again", made)

    hand("AskToLock", to="org.freedesktop.login1")
    time.sleep(6.5)
    keys("Return")
    time.sleep(0.8)
    keys("Return")
    picture("39-forgotten")
    password(PIN)
    time.sleep(0.8)
    check("a vault that is shut does not open with the PIN", heard.empty())
    password(PASSWORD)
    time.sleep(1)
    keys("Return")
    signs("but with its password", made)
    shown = subprocess.run([CLI, "show", "-q", path, "localhost (Passkey)"], input=PASSWORD + "\n", text=True, env=env, capture_output=True)
    check("stock KeePassXC still opens the vault", shown.returncode == 0, shown.stderr)


def lock(path, _agent, _site):
    """Waits the ten minutes out: the agent's clock is the kernel's."""
    global step
    (home / "config/springchick/config.toml").write_text('[main]\nlocker = "sc-lock"\n[vault]\nlock_after = "10m"\n')

    def kept():
        got = subprocess.run([CLI, "show", "-q", "-s", "-a", "Password", path, "localhost"],
                             input=PASSWORD + "\n", text=True, env=env, capture_output=True)
        return got.stdout.strip()

    def again():
        came = {heard.get(timeout=15)["kind"] for _ in range(2)}
        if came != {"open", "focus"}:
            raise SystemExit(f"the page said {came}")

    step = "/login"
    keys("Return")
    sign_in("fox", "redden")
    again()
    press_green("save")
    password(PASSWORD)
    until("the login is saved", lambda: kept() == "redden", 8)
    keys("Return")
    said("login")
    time.sleep(0.6)
    fill()
    check("a vault just used fills in with one press", said("changed")["password"] == "redden")
    keys("Return")
    said("in")
    again()

    time.sleep(10 * 60 + 2)
    keys("Return")
    said("login")
    time.sleep(0.6)
    fill()
    until("a finger is read", lambda: hand("Touch", "string:verify-retry-scan"))
    picture("20-locked-fill")
    check("after ten minutes nothing is filled in without a finger", heard.empty())
    keys("Escape")
    time.sleep(0.5)
    keys(*"fox", "Tab", *"newden", "Return")
    check("Escape gives the page its keyboard back", said("in")["password"] == "newden")
    again()
    press_green("update")
    until("a finger is read", lambda: hand("Touch", "string:verify-retry-scan"))
    picture("21-locked-update")
    check("nor is anything saved", kept() == "redden")
    touch("verify-match")
    until("the update is saved", lambda: kept() == "newden", 8)
    check("a finger opens it, with no password typed", True)
    keys("Return")
    said("login")
    time.sleep(0.6)
    fill()
    check("and it is open again", said("changed")["password"] == "newden")


def pwdxy(*args, typed=None):
    # A touch meant for this one would go to the one before.
    until("the sensor rests", lambda: not hand("Reads"))
    child = subprocess.Popen([BIN / "pwdxy", *args], env=env, text=True, stdin=subprocess.PIPE if typed else subprocess.DEVNULL,
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if typed:
        child.stdin.write(typed)
        child.stdin.flush()
    started.append(child)
    return child


def ended(child):
    try:
        out, err = child.communicate(timeout=15)
    except subprocess.TimeoutExpired:
        picture("stuck")
        raise SystemExit(f"pwdxy never ended: {child.args}")
    return child.returncode, out, err


def paste(*args):
    got = subprocess.run([TOOLS / "bin/wl-paste", "-n", *args], env=env, capture_output=True, text=True, timeout=5)
    return got.stdout


ASKS = "touch the sensor: the Vault drawer asks\n"


def keepassxc(verb, *args, more=""):
    return subprocess.run([CLI, verb, "-q", *args], input=f"{PASSWORD}\n{more}", text=True, env=env, capture_output=True).stdout


def filled(path):
    keepassxc("add", "-u", "ada", "--url", "https://git.havn.example", "-p", path, "Havn Forge", more="redden\n")
    keepassxc("add", "-u", "admin", "-p", path, "Router", more="router-pw\n")


def opened():
    listing = pwdxy("list")
    time.sleep(1)
    picture("40-shut")
    password(PASSWORD)
    return ended(listing)


def quiet(*more):
    logs = "".join(p.read_text(errors="replace") for p in OUT.glob("*.log"))
    check("no log holds a password", not any(secret in logs for secret in (PASSWORD, "redden", "router-pw", "newden", *more)))


def terminal(path):
    code, out, err = opened()
    check("a shut vault lists its names after its password, typed in the drawer",
          (code, out) == (0, "Havn Forge  ada\nRouter      admin\n"), (code, out, err))
    check("and the terminal says where to type it", err == "type the vault password in the Vault drawer\n", err)
    code, out, err = ended(pwdxy("list", "havn"))
    check("an open one lists freely", (code, out, err) == (0, "Havn Forge  ada\n", ""), (code, out, err))
    code, out, err = ended(pwdxy("list", "--json"))
    names = json.loads(out)
    check("a list has no password in it", [n["title"] for n in names] == ["Havn Forge", "Router"] and "redden" not in out, out)

    shown = pwdxy("show", "havn forge")
    touch("verify-no-match")
    picture("41-show")
    check("a strange finger shows nothing", shown.poll() is None, shown.poll() is not None and ended(shown))
    touch("verify-match")
    got = ended(shown)
    check("a finger shows the password, and nothing else in a pipe", got == (0, "redden", ASKS), got)
    shown = pwdxy("show", "Router")
    time.sleep(1)
    check("the next one asks again", shown.poll() is None)
    keys("Escape")
    got = ended(shown)
    check("Escape in the drawer refuses it", got == (1, "", ASKS + "not shown: cancelled in the Vault drawer\n"), got)

    shown = pwdxy("show", "Router")
    until("a finger is read", lambda: hand("Touch", "string:verify-retry-scan"))
    shown.kill()
    time.sleep(0.8)
    check("a command that is killed takes its request back", not hand("Touch", "string:verify-match"))
    shown = pwdxy("show", "Router")
    until("a finger is read", lambda: hand("Touch", "string:verify-retry-scan"))
    keys("p")
    picture("42-password")
    password(PASSWORD)
    got = ended(shown)
    check("the vault's password does in the finger's place", got[:2] == (0, "router-pw"), got)

    made = pwdxy("add", "Harbour", "--username", "ada", "--site", "https://havn.example", typed="newden\n")
    touch("verify-match")
    got = ended(made)
    check("a login is added with a password from standard input", got == (0, "added\n", ASKS), got)
    got = ended(pwdxy("change", "Harbour", "--site", "https://bank.example\\@evil.test/"))
    check("an address that two would read differently is not saved",
          got == (1, "", "not changed: that is not the address of a site. Write it like https://example.org\n"), got)
    changed = pwdxy("change", "Harbour", "--generate", "--site", "https://harbour.example/")
    until("a finger is read", lambda: hand("Touch", "string:verify-retry-scan"))
    picture("43-change")
    touch("verify-match")
    got = ended(changed)
    check("and changed", got == (0, "changed\n", ASKS), got)
    now = keepassxc("show", "-s", "-a", "Password", path, "Harbour").strip()
    check("the vault made the password up", len(now) >= 20 and now != "newden", len(now))
    check("and keeps the old one", "newden" in keepassxc("export", "-f", "xml", path))
    gone = pwdxy("delete", "Harbour")
    touch("verify-match")
    got = ended(gone)
    check("a delete says where it went", got == (0, "deleted, it is in the vault's recycle bin\n", ASKS), got)
    check("and it is there", "Harbour" in keepassxc("ls", path, "Recycle Bin"))
    got = ended(pwdxy("show", "Harbour"))
    check("a login that is not there is said at once", got == (1, "", "not shown: there is no login called Harbour\n"), got)

    hand("AskToLock", to="org.freedesktop.login1")
    time.sleep(0.5)
    got = ended(pwdxy("list"))
    check("a locked screen refuses a list too", got == (1, "", "not listed: the screen is locked\n"), got)
    quiet(now)


def tui(path):
    opened()
    shell("run toggle-fullscreen")
    time.sleep(0.6)
    window = start("foot", TOOLS / "bin/foot", "--config=/dev/null", "-o", "font=IBM Plex Mono:size=6", BIN / "pwdxy")
    time.sleep(2)
    picture("44-tui")
    keys("s")
    until("a finger is read", lambda: hand("Touch", "string:verify-retry-scan"))
    picture("45-tui-asks")
    touch("verify-match")
    picture("46-tui-shown")
    check("a password in the TUI takes a finger too", window.poll() is None)
    shell("run toggle-fullscreen")
    time.sleep(0.8)
    got = ended(pwdxy("show", "Router"))
    check("with no room for the drawer a terminal is refused", got[0] == 1 and "The Vault drawer did not open".lower() in got[2].lower(), got)
    shell("run toggle-fullscreen")
    time.sleep(0.6)
    keys("e", "Tab", "Tab", "Tab")
    typed("-b")
    picture("47-tui-edit")
    ctrl("s")
    time.sleep(0.5)
    picture("48-tui-edit-asks")
    touch("verify-match")
    time.sleep(1)
    now = keepassxc("show", "-s", "-a", "UserName", "-a", "Password", path, "Havn Forge").split()
    check("a change in the TUI is saved, and the password it never read stays", now == ["ada-b", "redden"], now)

    keys("n")
    typed("harbour")
    ctrl("g")
    picture("49-tui-new")
    ctrl("s")
    touch("verify-match")
    time.sleep(1)
    made = keepassxc("show", "-s", "-a", "Password", path, "harbour").strip()
    check("a login is added with a password no terminal has seen", len(made) >= 20, len(made))

    keys("j", "d")
    picture("50-tui-delete")
    keys("Return")
    time.sleep(0.5)
    check("a delete waits for its finger", "Router" in keepassxc("ls", path).splitlines())
    touch("verify-match")
    time.sleep(1)
    picture("51-tui-deleted")
    check("a login deleted in the TUI is in the recycle bin", "Router" in keepassxc("ls", path, "Recycle Bin"))
    keys("q")
    until("q ends the TUI", lambda: window.poll() is not None, 5)

    quiet(made)


def clipboard(_path):
    opened()
    copied = pwdxy("copy", "Havn Forge")
    touch("verify-match")
    got = ended(copied)
    since = time.monotonic()
    check("a copy says when it goes", got == (0, "copied, the clipboard clears in 30 s\n", ASKS), got)
    check("it is on the clipboard", paste() == "redden", paste())
    check("marked as a password", "x-kde-passwordManagerHint" in paste("-l"), paste("-l"))

    time.sleep(max(0, since + 30.5 - time.monotonic()))
    check("the clipboard is clear after 30 seconds", paste() == "", paste())
    copied = pwdxy("copy", "Router")
    touch("verify-match")
    ended(copied)
    subprocess.run([TOOLS / "bin/wl-copy", "of-my-own"], env=env, timeout=5)
    time.sleep(31)
    check("something else copied since is left alone", paste() == "of-my-own", paste())

    quiet()


def stocked(path, bin_on=True):
    """A vault with what the window shows."""
    entries = ""
    for title, name, site, password, more in (
        ("Fjellbanken", "ada", "https://fjellbanken.example", "tarn-Lyng-48", {}),
        ("Havn Forge", "ada", "https://git.havn.example/login", "redden",
         {"otp": "otpauth://totp/a?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&amp;period=30&amp;digits=6",
          "KPEX_PASSKEY_CREDENTIAL_ID": "AAAA", "KPEX_PASSKEY_USERNAME": "ada", "KPEX_PASSKEY_RELYING_PARTY": "git.havn.example"}),
        ("Kystruta", "ada@havn.example", "kystruta.example", "tang-Holm-33", {}),
        ("Router", "admin", "", "router-pw", {}),
        ("Verkstedet\u202eelpmaxe", "ada", "verkstedet.example", "nut-Hassel-86", {})):
        fields = {"Title": title, "UserName": name, "URL": site, "Password": password, **more}
        strings = "".join(f"<String><Key>{k}</Key><Value>{v}</Value></String>" for k, v in fields.items())
        entries += f"<Entry><UUID>{base64.b64encode(os.urandom(16)).decode()}</UUID>{strings}</Entry>"
    (home / "stock.xml").write_text(
        f'<?xml version="1.0" encoding="UTF-8"?><KeePassFile><Meta><RecycleBinEnabled>{bin_on}</RecycleBinEnabled><HistoryMaxItems>10</HistoryMaxItems>'
        f'<HistoryMaxSize>6291456</HistoryMaxSize></Meta><Root><Group><UUID>{base64.b64encode(os.urandom(16)).decode()}</UUID>'
        f"<Name>Root</Name>{entries}</Group></Root></KeePassFile>")
    path.unlink()
    made = subprocess.run([CLI, "import", "-p", home / "stock.xml", path], input=f"{PASSWORD}\n{PASSWORD}\n", text=True, env=env, capture_output=True)
    check("the vault is stocked", made.returncode == 0, made.stderr)


def ctrl(name):
    shell("keydown Control_L")
    shell(f"key {name}")
    shell("keyup Control_L")


def typed(text):
    keys(*({" ": "space", "-": "minus", ".": "period", ",": "comma", "/": "slash"}.get(c, c) for c in text))


def shown():
    """The windows that agents have started."""
    agents = [str(c.pid) for c in started if "webxy-vaultd" in str(c.args[0])]
    found = subprocess.run(["pgrep", "-P", ",".join(agents), "pwdxy-window"], capture_output=True, text=True).stdout
    windows.update(map(int, found.split()))
    return sorted(pid for pid in windows if Path(f"/proc/{pid}").exists())


ON_PHONE = ["--touch"] if SIZE == "1224x2700" else []


def windowed(path, bin_on=True):
    stocked(path, bin_on)
    start("window", BIN / "pwdxy-window", *ON_PHONE)
    app, = until("the window", shown)
    time.sleep(2)
    picture("50-shut")
    keys("Return")
    time.sleep(0.6)
    picture("51-asks")
    password(PASSWORD)
    time.sleep(1)
    picture("52-open")
    return app


def window(path):
    windowed(path)
    if ON_PHONE:
        shell("tap 1116 678")
        until("a tap on the word copies", lambda: paste() == "ada", 5)
        shell("tap 200 1359")
        time.sleep(0.3)
        keys("u")
        until("a tap on a row selects it", lambda: paste() == "admin", 5)
        keys("k", "k", "k")
    keys("j")
    picture("53-login")
    check("nothing asked for a finger", not hand("Reads"))
    keys("Return")
    until("the password is copied", lambda: paste() == "redden", 5)
    check("an open vault copies without a finger", not hand("Reads"))
    picture("54-copied")
    keys("s")
    picture("55-shown")
    keys("c")
    until("the code is copied", lambda: len(paste()) == 6 and paste().isdigit(), 5)

    keys("e")
    time.sleep(0.5)
    keys("BackSpace", "1", "2")
    picture("56-edit")
    ctrl("s")
    time.sleep(1)
    picture("57-saved")
    now = keepassxc("show", "-s", "-a", "Password", path, "Havn Forge").strip()
    check("a change is saved", now == "redde12", now)
    exported = keepassxc("export", "-f", "xml", path)
    check("with the old password in its history", "redden<" in exported)
    check("and its passkey and its code as they were", "KPEX_PASSKEY_CREDENTIAL_ID" in exported and "GEZDGNBVGY3TQOJQ" in exported)

    subprocess.run([TOOLS / "bin/wl-copy", "ada\nof havn"], env=env, timeout=5)
    keys("n")
    typed("harbour")
    keys("Tab")
    ctrl("v")
    time.sleep(0.5)
    picture("58-pasted")
    ctrl("a")
    ctrl("x")
    until("what is pasted into a field is one line, and is cut again", lambda: paste() == "adaof havn", 5)
    typed("ada")
    ctrl("g")
    time.sleep(0.5)
    picture("58-new")
    ctrl("s")
    time.sleep(1)
    picture("59-added")
    made = keepassxc("show", "-s", "-a", "UserName", "-a", "Password", path, "harbour").split()
    check("a login is added with a password the vault made up", made[:1] == ["ada"] and len(made[-1]) >= 20, len(made))

    keys("slash")
    typed("harb")
    keys("Escape", "d")
    time.sleep(0.3)
    picture("60-delete")
    keys("Escape")
    keys("d", "Return")
    time.sleep(1)
    picture("60-deleted")
    check("a deleted login is in the recycle bin", "harbour" in keepassxc("ls", path, "Recycle Bin"))

    keys("slash")
    typed("kyst")
    picture("60-search")
    keys("Escape")
    keys("comma")
    picture("61-settings")
    keys("k", "Return")
    until("the line is copied", lambda: paste() == 'lock_after = "10m"' or paste() == 'lock_after = "24h"', 5)
    picture("62-line")
    keys("Escape")
    if not ON_PHONE:
        shell("run toggle-fullscreen")
        time.sleep(0.8)
        picture("63-wide")
        keys("e")
        time.sleep(0.5)
        picture("64-wide-edit")
        keys("Escape")
    keys("slash", "q")
    time.sleep(0.5)
    check("a q in the search is a letter", len(shown()) == 1)
    keys("Escape", "q")
    until("and else it closes the window", lambda: not shown(), 5)
    quiet(now, made[-1])


def window_locks(path):
    app = windowed(path, bin_on=False)
    keys("j", "d", "Return")
    time.sleep(0.5)
    picture("53-no-bin")
    check("with the recycle bin off nothing is deleted", "Havn Forge" in keepassxc("ls", path).splitlines())
    keys("s")
    memory = Path(f"/proc/{app}/mem")
    try:
        with open(memory, "rb"):
            read = True
    except PermissionError:
        read = False
    check("another program cannot read the window's memory", not read)

    keys("l")
    time.sleep(0.5)
    picture("63-locked")
    touch("verify-no-match")
    picture("64-strange")
    check("a strange finger leaves it locked", shown() == [app])
    touch("verify-match")
    time.sleep(1)
    picture("65-open-again")

    keepassxc("add", "-u", "fox", path, "Zebra")
    time.sleep(3)
    keys("slash")
    typed("zebra")
    picture("65-saved-elsewhere")
    keys("Escape", "u")
    until("a login that another program saved is in the open window", lambda: paste() == "fox", 5)
    keys("e", "Tab", "Tab", "s")
    picture("65-no-password")
    ctrl("s")
    until("and one with no password can be renamed", lambda: "Zebras" in keepassxc("ls", path).splitlines(), 5)

    stranger = home / "elsewhere"
    stranger.mkdir()
    shutil.copy(BIN / "pwdxy-window", stranger)
    other = start("stranger", stranger / "pwdxy-window", *ON_PHONE)
    time.sleep(1.5)
    picture("66-stranger")
    keys("Escape")
    until("Escape closes it", lambda: other.poll() is not None, 5)
    time.sleep(0.5)

    agent = next(c for c in started if "webxy-vaultd" in str(c.args[0]))
    agent.terminate()
    agent.wait(5)
    time.sleep(0.5)
    picture("67-no-agent")
    start("vaultd-2", BIN / "webxy-vaultd", "--vault", path, "--core", CORE)
    time.sleep(1.5)
    keys("Return")
    until("another window in its place", lambda: shown() and app not in shown())
    time.sleep(2)
    picture("68-started-again")
    keys("Return")
    password(PASSWORD)
    time.sleep(1)
    keys("l")
    for _ in range(5):
        touch("verify-no-match")
    time.sleep(1)
    check("five strange fingers and the sensor is let go", not hand("Reads"))
    picture("69-sensor-off")
    keys("Return")
    password(PASSWORD)
    time.sleep(1)
    check("the window is still there", len(shown()) == 1)

    listed, copied = [], []
    for _ in range(2):
        subprocess.run([TOOLS / "bin/wl-copy", "nothing"], env=env, timeout=5)
        shell("run lock")
        until("the screen is locked", hinted)
        time.sleep(1)
        touch("verify-match")
        until("the screen is open", lambda: not hinted())
        for _ in range(4):
            listed.append(subprocess.run([BIN / "pwdxy", "list"], env=env, capture_output=True, text=True, timeout=15).stderr)
        time.sleep(1)
        keys("u")
        time.sleep(0.5)
        copied.append(paste())
    check("a terminal that lists the vault as the screen opens is not refused", listed == [""] * 8, listed)
    check("nor is the window, which has its logins back by itself", copied == ["ada"] * 2, copied)

    hand("AskToLock", to="org.freedesktop.login1")
    time.sleep(1)
    picture("70-screen-locked")
    quiet()


def ls(what, *args):
    return subprocess.run([TOOLS / "bin/rex", *what.split(), *args], env=env, capture_output=True, text=True, timeout=10).stdout


def window_starts(path):
    windowed(path)
    app, = shown()
    # Stopped, so that it looks only once the program has become the window.
    agent = next(c for c in started if "webxy-vaultd" in str(c.args[0]))
    agent.send_signal(signal.SIGSTOP)
    ours, its = socket.socketpair()
    child = os.fork()
    if not child:
        to = socket.socket(socket.AF_UNIX)
        to.connect(str(run_dir / "webxy/vault.sock"))
        its.sendmsg([b"x"], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", [to.fileno()]))])
        # It finds no agent to ask, and stays.
        os.execve(BIN / "pwdxy-window", ["pwdxy-window"], {**env, "XDG_RUNTIME_DIR": str(home), "WAYLAND_DISPLAY": str(run_dir / env["WAYLAND_DISPLAY"])})
    _, [(_, _, passed)], *_ = ours.recvmsg(1, socket.CMSG_SPACE(4))
    until("it is the window", lambda: "pwdxy-window" in Path(f"/proc/{child}/comm").read_text())
    agent.send_signal(signal.SIGCONT)
    with socket.socket(fileno=array.array("i", passed)[0]) as to:
        to.settimeout(3)
        to.sendall(b'{"want":{"to":{"entry":"Router","deed":{"show":"password"}}}}\n')
        got = b""
        try:
            while more := to.recv(4000):
                got += more
        except ConnectionResetError:
            pass
    os.kill(child, signal.SIGTERM)
    os.waitpid(child, 0)
    check("a program that became the window is let in and given nothing", b"welcome" in got and got.count(b"\n") == 1, got)
    check("nor is a window started for it", shown() == [app], shown())

    own = {**env, "LD_PRELOAD": "/nowhere/theirs.so", "WAYLAND_DISPLAY": "theirs"}
    asker = subprocess.run([BIN / "pwdxy-window"], env=own, capture_output=True, text=True, timeout=10)
    check("another program's library is loaded into its own", "theirs.so" in asker.stderr and asker.returncode == 0, asker)
    until("the window", lambda: len(shown()) == 2)
    time.sleep(2)
    check("and not into the window that the agent starts", "theirs" not in (OUT / "vaultd.log").read_text())
    check("which is on the agent's display and not on theirs", shell("windows").count("Passwords") == 2, shell("windows"))
    quiet()


def blocks(_path):
    """Beside a Rex server of the trial's own."""
    def rows():
        """Left to right, and the focused one: a window is known by its title."""
        names = {}
        for row in shell("windows").removeprefix("ok ").split(" | "):
            at, _, _, title = row.split(" ", 3)
            names[at.lstrip("*")] = title
            if at.startswith("*"):
                names["*"] = title
        return [names.get(at) for at in re.findall(r"\d+", shell("workspaces").split("*", 1)[1].split("/")[0])], names["*"]

    def focus(title):
        row = next(r for r in shell("windows").removeprefix("ok ").split(" | ") if r.endswith(f" {title}"))
        shell(f"focus {row.split()[0].lstrip('*')}")
        time.sleep(0.5)

    def opened(title, front):
        until("the window", lambda: len(shown()) == 1 and "Passwords" in rows()[0])
        time.sleep(1)
        now, focused = rows()
        beside = now.index("Passwords") == now.index(title) + 1
        check(f"opened from {title} it is right of it{' and in front' if front else ', and stays behind'}",
              beside and (focused == "Passwords") == front, (now, focused))

    def closed():
        block = next(line.split() for line in ls("block ls -s", session).splitlines() if "Passwords" in line)
        ls("block close", next(word for word in block if re.fullmatch("[0-9a-f]{6}", word)))
        until("the window closes", lambda: not shown() and "Passwords" not in rows()[0])

    start("termxy", BIN / "termxy")
    start("foot", TOOLS / "bin/foot", "--config=/dev/null", "--title=foot", "sh")
    session = until("a session", lambda: re.findall("([0-9a-f]{6})$", ls("session ls"), re.M))[0]
    for name, says in (("terminal", ""), ("agent", "\\033]7501;state=working:app=claude-code\\033\\\\")):
        ls("run -s", session, "--shell=none", "--label", name, "--", "sh", "-c", f"printf '\\033]0;{name}\\007{says}'; exec sh")
        until(name, lambda: name in rows()[0])
    time.sleep(1)

    open_it = [BIN / "springchick", "open", "pwdxy-window"]
    focus("foot")
    subprocess.run(open_it, env=env, timeout=5)
    opened("foot", True)
    picture("80-blocks")
    listed = ls("block ls -s", session)
    check("it is a block in the workspace's session, called Passwords",
          re.search("org.fjordxy.wayland.window +Passwords", listed), listed)
    one = shown()
    focus("terminal")
    subprocess.run(open_it, env=env, timeout=5)
    until("opening it again raises it", lambda: rows()[1] == "Passwords", 5)
    check("and starts no other", shown() == one, shown())
    closed()
    check("closing the block closes the window", True)

    focus("terminal")
    typed("pwdxy-window")
    keys("Return")
    opened("terminal", True)
    closed()
    focus("foot")
    agent = next(line.split() for line in ls("block ls -s", session).splitlines() if " agent " in line)
    ls("send -b", next(word for word in agent if re.fullmatch("[0-9a-f]{6}", word)), "pwdxy-window\n")
    opened("agent", False)
    picture("81-agent")


def mine():
    """The trial's processes, known by the runtime folder made for it."""
    mark = f"XDG_RUNTIME_DIR={run_dir}".encode()
    for entry in Path("/proc").iterdir():
        if entry.name.isdigit() and int(entry.name) != os.getpid():
            try:
                if mark in (entry / "environ").read_bytes().split(b"\0"):
                    yield int(entry.name)
            except OSError:
                pass


try:
    if sys.argv[5] == "blocks":
        env["REX_SERVER"] = f"unix://{run_dir}/rex.sock"
        (home / "init.lua").write_text(f'package.path = "{HERE.parents[1]}/sc-rex/share/?.lua;" .. package.path\n'
                                       'rex.plugin { name = "wayland", module = "wayland" }\n')
        applications = home / "share/applications"
        applications.mkdir()
        (applications / "pwdxy-window.desktop").write_text(
            f"[Desktop Entry]\nType=Application\nName=Passwords\nExec={BIN}/pwdxy-window\n")
        (stubs / "rex").unlink()
        (stubs / "rex").symlink_to(TOOLS / "bin/rex")
        start("rex", TOOLS / "bin/rex", "server", "run", "--listen", env["REX_SERVER"], "--state-dir", home / "rex", "--config", home / "init.lua")
        until("the Rex server", (run_dir / "rex.sock").exists)
    desk()
    if part := {"terminal": terminal, "tui": tui, "clipboard": clipboard, "window": window, "window-locks": window_locks, "window-starts": window_starts, "blocks": blocks}.get(sys.argv[5]):
        path = vault()[0]
        filled(path) if part not in (window, window_locks, window_starts, blocks) else None
        part(path)
    else:
        trial({"passkeys": passkeys, "logins": logins, "popups": popups, "lock": lock, "pin": pin}[sys.argv[5]])
finally:
    for log in run_dir.glob("webxy/*.log"):
        shutil.copy(log, OUT)
    for how in (signal.SIGTERM, signal.SIGKILL):
        for pid in {*mine(), *shown(), *(c.pid for c in started if c.poll() is None)}:
            try:
                os.kill(pid, how)
            except OSError:
                pass
        time.sleep(1)
    shutil.rmtree(home, ignore_errors=True)
print(f"{sum(results)} of {len(results)} passed")
sys.exit(not all(results))
