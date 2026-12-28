#!/usr/bin/env python3
"""sync.py BIN_DIR CORE KEEPASSXC_CLI TOOLS SOCAT together|away|password|pwdxy|passkey|another

A Rex server with webxy-proxy, and devices with webxy-vaultd, all with homes of
the trial's own and in a network of its own. socat stands in for webxy and for
springchick, under their names."""
import base64, hashlib, json, os, secrets, shutil, socket, subprocess, sys, tempfile, threading, time
from pathlib import Path

if "SYNC_TRIAL" not in os.environ:
    os.environ["SYNC_TRIAL"] = "1"
    # The agents' `rex` end with the trial, as they are in its PID namespace.
    os.execvp("unshare", ["unshare", "--user", "--map-current-user", "--keep-caps", "--net", "--pid", "--mount-proc", "--kill-child", sys.executable, *sys.argv])
subprocess.run(["ip", "link", "set", "lo", "up"], check=True)

BIN, CORE, CLI, TOOLS, SOCAT = (Path(p).resolve() for p in sys.argv[1:6])
HERE, REX = Path(__file__).resolve().parent, shutil.which("rex")
ORIGIN, PASSWORD = "https://a.test", "throwaway"
root = Path(tempfile.mkdtemp(prefix="vault-sync-"))
kids, results, devices = [], [], []
clean = {k: v for k, v in os.environ.items()
         if not k.startswith(("REX_", "WEBXY_", "WAYLAND_", "DBUS_", "SPRINGCHICK_", "XDG_")) and k not in ("DISPLAY", "SWAYSOCK")}

bin_ = root / "bin"
bin_.mkdir()
for name, of in (("webxy-vaultd", BIN / "webxy-vaultd"), ("webxy-proxy", BIN / "webxy-proxy"), ("webxy-vault-core", CORE),
                 ("pwdxy", BIN / "pwdxy"), ("webxy", SOCAT), ("springchick", SOCAT)):
    shutil.copy(of, bin_ / name)


def check(what, ok, detail=""):
    results.append(bool(ok))
    print("ok  " if ok else "FAIL", what, "" if ok else f"[{detail}]", flush=True)


def until(what, test, patience=25):
    end = time.monotonic() + patience
    while time.monotonic() < end:
        got = test()
        if got:
            return got
        time.sleep(0.1)
    for device in devices:
        print("    ", device.name, device.row(), device.model.get("prompt"), device.asked.read_text()[-600:], flush=True)
    raise SystemExit(f"never happened: {what}")


class Machine:
    def __init__(self, name):
        self.name, self.home, self.run = name, root / name, root / name / "run"
        self.run.mkdir(parents=True, mode=0o700)
        self.env = dict(clean, HOME=str(self.home), XDG_RUNTIME_DIR=str(self.run), XDG_STATE_HOME=str(self.home / ".local/state"),
                        XDG_CONFIG_HOME=str(self.home / "config"), REX_RUNTIME_DIR=str(self.run / "rex"),
                        REX_SERVER=f"unix://{self.run}/none.sock", DBUS_SYSTEM_BUS_ADDRESS=f"unix:path={self.run}/system",
                        DBUS_SESSION_BUS_ADDRESS=f"unix:path={self.run}/session")

    def start(self, name, *args, **more):
        log = open(root / f"{self.name}-{name}.log", "a")
        child = subprocess.Popen([str(a) for a in args], env={**self.env, **more}, stdout=log, stderr=log, stdin=subprocess.DEVNULL)
        kids.append(child)
        return child

    def log(self, name):
        return (root / f"{self.name}-{name}.log").read_text()

    def do(self, *args, said=None):
        return subprocess.run([str(a) for a in args], env=self.env, input=said, capture_output=True, text=True, timeout=30)


class Server(Machine):
    def __init__(self):
        super().__init__("server")
        self.state, self.sock = self.home / ".local/state/webxy", f"unix://{self.run}/r.sock"
        (self.home / "init.lua").write_text("")
        self.start("rex", REX, "server", "run", "--listen", self.sock, "--state-dir", self.home / "rex", "--config", self.home / "init.lua")
        until("rex answers", lambda: self.rex("whoami").returncode == 0)
        self.serve()

    def rex(self, *args):
        return self.do(REX, "--autostart=false", "-S", self.sock, *args)

    def serve(self):
        self.proxy = self.start("proxy", bin_ / "webxy-proxy")
        until("the proxy listens", lambda: not socket.socket().connect_ex(("127.0.0.1", 7298)))

    def stop(self):
        self.proxy.terminate()
        self.proxy.wait(10)

    def copies(self):
        return sorted(p for p in (self.state / "vault").rglob("*") if p.is_file()) if (self.state / "vault").exists() else []

    def device(self, *args):
        return self.do(bin_ / "webxy-proxy", "device", *args)


class Device(Machine):
    def __init__(self, name, server):
        super().__init__(name)
        self.password, self.vault, self.model, self.asks = PASSWORD, self.home / "Passwords.kdbx", {}, 0
        # "far" is the server's name on the device.
        self.asked = root / f"{name}-asked"
        self.asked.touch()
        far = root / f"{name}-rex"
        far.write_text(f'#!{shutil.which("sh")}\necho "$*" >> {self.asked}\n'
                       f'for one; do shift; [ "$one" = far ] && one={server.sock}; set -- "$@" "$one"; done\nexec {REX} "$@"\n')
        far.chmod(0o755)
        devices.append(self)
        self.far = far
        (self.home / "bus.conf").write_text(
            '<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" '
            f'"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd"><busconfig><listen>unix:path={self.run}/system</listen>'
            '<auth>EXTERNAL</auth><policy context="default"><allow send_destination="*"/><allow own="*"/>'
            '<allow receive_sender="*"/></policy></busconfig>')
        self.start("bus", TOOLS / "bin/dbus-daemon", f"--config-file={self.home}/bus.conf", "--nofork")
        until("the bus", (self.run / "system").exists)
        self.start("logind", TOOLS / "bin/python3", HERE / "buses.py", "--no-sensor")
        until("logind", lambda: "ready" in self.log("logind"))
        # springchick's own socket, which opens the drawer.
        self.up = False
        shell = socket.socket(socket.AF_UNIX)
        shell.bind(str(self.run / "springchick-ipc.sock"))
        shell.listen()

        def serve():
            while True:
                to, _ = shell.accept()
                asked = to.makefile().readline()
                to.sendall(b"ok\n")
                to.close()
                if asked.startswith("run drawer:"):
                    self.shows(not self.up)
        threading.Thread(target=serve, daemon=True).start()

    def cli(self, *args, more=""):
        did = self.do(CLI, args[0], "-q", *args[1:], said=f"{self.password}\n{more}")
        assert did.returncode == 0, (args, did.stderr)
        return did.stdout

    def create(self):
        did = self.do(CLI, "db-create", "-q", "-t", "100", "-p", self.vault, said=f"{PASSWORD}\n{PASSWORD}\n")
        assert did.returncode == 0, did.stderr

    def add(self, name, password, url=ORIGIN):
        self.cli("add", "-u", name, "--url", url, "-p", self.vault, name, more=f"{password}\n")

    def names(self, vault=None):
        return sorted(line for line in self.cli("ls", vault or self.vault).splitlines() if line and not line.endswith("/"))

    def agent(self):
        self.vaultd = self.start("vaultd", bin_ / "webxy-vaultd", "--vault", self.vault, "--server", "far", WEBXY_REX=str(self.far))
        sock = self.run / "springchick/controls/vault.sock"
        until("the drawer's socket", sock.exists)
        self.drawer = subprocess.Popen([bin_ / "springchick", "-", f"UNIX-CONNECT:{sock}"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        kids.append(self.drawer)

        def hear(drawer):
            for line in drawer.stdout:
                said = json.loads(line)
                model = said.get("model") or said.get("result") or said
                if "title" in model:
                    self.model = model
                    # As springchick closes it.
                    if model.get("absent") and self.up:
                        self.shows(False)
        threading.Thread(target=hear, args=(self.drawer,), daemon=True).start()
        self.call("subscribe")

    def end(self):
        for one in (self.drawer, self.vaultd):
            one.terminate()
            one.wait(10)
        (self.run / "springchick/controls/vault.sock").unlink(missing_ok=True)
        self.model, self.up = {}, False

    def shows(self, up):
        self.up = up
        self.call("visible", open=up)

    def closes(self):
        """What is asked is answered: the server's line alone keeps no drawer open."""
        until(f"{self.name}'s drawer closes, with {self.model}", lambda: not self.up and self.row())

    def call(self, call, **args):
        self.asks += 1
        self.drawer.stdin.write(json.dumps({"id": self.asks, "call": call, **({"args": args} if args else {})}) + "\n")
        self.drawer.stdin.flush()

    def row(self):
        rows = [row for section in self.model.get("sections", []) for row in section.get("rows", [])]
        return next((row for row in rows if row["id"] == "server"), {})

    def says(self, *words, patience=25):
        until(f"{self.name}'s drawer says {words}, and not {self.row()}", lambda: all(w in str(self.row().get("sub")) for w in words), patience)
        return self.row()["sub"]

    def approve(self, answered):
        """Types the vault's password where the drawer asks for it."""
        prompt = self.model.get("prompt")
        if prompt and prompt["row"] not in answered and prompt["row"] != "server":
            answered.add(prompt["row"])
            self.call("answer", row=prompt["row"], text=self.password)

    def pwdxy(self, *args, typed=""):
        child = subprocess.Popen([bin_ / "pwdxy", *args], env=self.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        kids.append(child)
        child.stdin.write(typed)
        child.stdin.close()
        answered = set()
        until(f"{self.name}'s pwdxy {args[0]} ends", lambda: self.approve(answered) or child.poll() is not None)
        return child.returncode, child.stdout.read(), child.stderr.read().splitlines()[-1:]

    def fill(self):
        return self.page({"fill": {"origin": ORIGIN}})

    def passkey(self, kind, **more):
        challenge = b64(secrets.token_bytes(32))
        got = self.page({"ask": {"kind": kind, "origin": ORIGIN, "public_key": {"challenge": challenge, **more}}})
        assert "done" in got, got
        return got["done"]["response"]["response"]

    def page(self, asks):
        """As webxy: the password is asked for in the drawer."""
        page = subprocess.Popen([bin_ / "webxy", "-t60", "-", f"UNIX-CONNECT:{self.run}/webxy/vault.sock"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        kids.append(page)
        said, answered = [], set()
        threading.Thread(target=lambda: said.extend(map(json.loads, page.stdout)), daemon=True).start()

        def tell(what):
            page.stdin.write(json.dumps(what) + "\n")
            page.stdin.flush()
        tell(asks)
        seen = 0

        def step():
            nonlocal seen
            for one in said[seen:]:
                seen += 1
                kind = one if isinstance(one, str) else next(iter(one))
                if kind in ("login", "done", "failed"):
                    return one
                if kind == "accounts":
                    tell({"choose": {"credential": one["accounts"]["accounts"][0]["id"]}})
                if kind == "approve" and not one["approve"]["typing"]:
                    tell("use_password")
            self.approve(answered)
        try:
            return until(f"{self.name} answers {asks}, after {said} with {self.model}", step)
        finally:
            page.terminate()

    def screen(self, locked):
        self.do(TOOLS / "bin/dbus-send", "--system", "--print-reply", "--dest=org.freedesktop.login1", "/org/freedesktop/login1/session/auto",
                "org.freedesktop.login1.Session.SetLockedHint", f"boolean:{str(locked).lower()}")

    def look_away_and_back(self):
        self.screen(True)
        time.sleep(0.4)
        self.screen(False)

    def has(self, *names, patience=25):
        until(f"{self.name} has {names}, not {self.names()}", lambda: self.names() == sorted(names), patience)


def pair(*logins):
    """Two devices with one vault, both open and up to date."""
    server = Server()
    one, two = Device("one", server), Device("two", server)
    one.create()
    for name, password in logins:
        one.add(name, password)
    one.agent()
    one.says("not asked")
    time.sleep(2)
    check("nothing goes to the server before the vault's password is typed", not one.asked.read_text() and not server.copies(), one.asked.read_text())
    one.fill()
    one.closes()
    check("the drawer closes once it is answered, and has the server's line after that", True)
    until("a copy on the server", server.copies)
    one.says("up to date")
    two.agent()
    until("the second device's vault", two.vault.exists)
    check("a device with no vault has it before any password", two.names() == one.names(), two.names())
    check("and for this user alone", two.vault.stat().st_mode & 0o777 == 0o600)
    got = two.fill()
    check("its logins are filled in with the vault's password", got["login"]["password"] == dict(logins)[got["login"]["name"]], got)
    two.says("up to date")
    return server, one, two


def b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def raw(text):
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


def nothing_told(server, *devices):
    everything = b"".join(p.read_bytes() for p in server.home.rglob("*") if p.is_file())
    words = "throwaway", "m-from-one", "b-from-two", "first-one"
    check("no password is on the server in the clear", not [w for w in words if w.encode() in everything])
    said = "".join(d.asked.read_text() for d in devices) + "".join(p.read_text(errors="ignore") for p in root.glob("*.log"))
    check("no password is in a command or a log", not [w for w in words if w in said])


def together():
    server, one, two = pair(("bank", "first-one"))
    one.add("mail", "m")
    two.add("shop", "s")
    for _ in range(3):
        for device in (one, two):
            time.sleep(1.5)
            device.look_away_and_back()
    one.has("bank", "mail", "shop")
    two.has("bank", "mail", "shop")
    check("what was added apart is on both", True)
    one.cli("rm", one.vault, "shop")
    time.sleep(3)
    two.look_away_and_back()
    two.has("bank", "mail")
    check("what was deleted on one is gone on the other", True)
    kept = sorted(server.copies(), key=lambda copy: int(copy.stem))
    old = kept[-1].with_stem(str(int(kept[-1].stem) + 1))
    shutil.copy(kept[0], old)
    one.look_away_and_back()
    until("a copy newer than the old one", lambda: server.copies() and max(int(copy.stem) for copy in server.copies()) > int(old.stem))
    newest = max(server.copies(), key=lambda copy: int(copy.stem))
    two.look_away_and_back()
    one.says("up to date")
    two.says("up to date")
    there = one.names(newest)
    check("an old copy put back on the server undoes nothing", one.names() == two.names() == there == ["bank", "mail"], (one.names(), two.names(), there))
    listed = server.device("ls").stdout
    check("each device is a device of its own", len(listed.splitlines()) == 2, listed)
    nothing_told(server, one, two)
    time.sleep(24)
    left = json.loads(server.rex("ls", "--json").stdout)["sessions"]
    check("no session of the sync's own is left on the server", not left, left)


def away():
    server, one, two = pair(("bank", "first-one"), ("mail", "m"))
    server.stop()
    one.cli("edit", "-p", one.vault, "mail", more="m-from-one\n")
    print("    ", one.says("1 change waits", "no answer"))
    two.cli("edit", "-p", two.vault, "bank", more="b-from-two\n")
    two.says("1 change waits", "no answer")
    one.add("wiki", "w")
    one.says("2 changes wait")
    check("the drawer says what waits while the server is away", True)
    one.end()
    one.agent()
    one.says("2 changes wait")
    check("and says so after a restart", True)
    server.serve()
    one.fill()
    one.says("up to date")
    two.look_away_and_back()
    two.has("bank", "mail", "wiki")
    two.says("up to date")
    one.look_away_and_back()

    def shown():
        return {n: {d.cli("show", "-s", "-a", "password", d.vault, n).strip() for d in (one, two)} for n in ("mail", "bank")}
    until(f"both changes on both, not {shown()}", lambda: shown() == {"mail": {"m-from-one"}, "bank": {"b-from-two"}})
    check("both changes made apart are on both", True)
    nothing_told(server, one, two)


def password():
    server, one, two = pair(("bank", "first-one"))
    old = root / "old.kdbx"
    shutil.copy(two.vault, old)
    two.add("late", "l")
    time.sleep(1.5)
    two.says("up to date")
    shutil.copy(old, two.vault)
    two.has("bank", "late")
    check("an old copy put back loses nothing", True)
    one.look_away_and_back()
    one.has("bank", "late")
    one.says("up to date")
    did = one.do(CLI, "db-edit", "-q", "-p", one.vault, said=f"{PASSWORD}\nchanged\nchanged\n")
    assert did.returncode == 0, did.stderr
    one.password = "changed"
    one.says("not asked")
    check("a vault that got another password is shut until that is typed", True)
    one.fill()
    one.says("up to date")
    two.look_away_and_back()
    until("two asks for the other password", lambda: (two.model.get("prompt") or {}).get("row") == "server")
    print("    ", two.row()["sub"], "|", two.model["prompt"]["label"])
    two.call("answer", row="server", text="wrong")
    until("two says that it is wrong", lambda: (two.model.get("prompt") or {}).get("error"))
    check("a wrong password for the server's copy changes nothing", two.names() == ["bank", "late"])
    two.call("answer", row="server", text="changed")
    two.says("up to date")
    two.password = "changed"
    check("the password that was changed last is the vault's on both", two.names() == ["bank", "late"])
    check("and it fills in", "login" in two.fill())
    nothing_told(server, one, two)


def pwdxy():
    server, one, two = pair(("bank", "first-one"))
    got = one.pwdxy("add", "shop", "--username", "ada", "--site", ORIGIN, typed="m-from-one\n")
    check("a login is added in pwdxy", got[:2] == (0, "added\n"), got)
    one.closes()
    one.says("up to date")
    two.look_away_and_back()
    two.has("bank", "shop")
    check("and is on the other device", two.cli("show", "-s", "-a", "password", two.vault, "shop").strip() == "m-from-one")
    got = two.pwdxy("change", "shop", "--generate")
    check("it is changed there", got[:2] == (0, "changed\n"), got)
    two.says("up to date")
    one.look_away_and_back()

    def now(device):
        return device.cli("show", "-s", "-a", "password", device.vault, "shop").strip()
    until("the change on the first", lambda: now(one) == now(two) != "m-from-one")
    check("and has the new password on the first", True)
    got = one.pwdxy("delete", "bank")
    check("a delete says where it went", got[:2] == (0, "deleted, it is in the vault's recycle bin\n"), got)
    one.says("up to date")
    two.look_away_and_back()
    two.has("shop")
    check("and is one on the other", "bank" in two.cli("ls", two.vault, "Recycle Bin"))
    nothing_told(server, one, two)


def passkey():
    server, one, two = pair(("bank", "first-one"))
    server.stop()
    user = {"id": b64(b"someone"), "name": "bank", "displayName": "Bank"}
    made = one.passkey("create", rp={"name": "Bank"}, user=user, excludeCredentials=[], pubKeyCredParams=[{"type": "public-key", "alg": -7}])
    check("a passkey goes into the login of its user", one.names() == ["bank"], one.names())
    one.says("1 change waits")
    two.cli("edit", "-p", two.vault, "bank", more="b-from-two\n")
    two.says("1 change waits")
    server.serve()
    for _ in range(2):
        for device in (one, two):
            device.look_away_and_back()
            device.says("up to date")
    (root / "key").write_bytes(raw(made["publicKey"]))
    for device in (one, two):
        got = device.fill()
        check(f"the password that the other device changed is filled in ({device.name})", got["login"]["password"] == "b-from-two", got)
        got = device.passkey("get", allowCredentials=[])
        (root / "signed").write_bytes(raw(got["authenticatorData"]) + hashlib.sha256(raw(got["clientDataJSON"])).digest())
        (root / "signature").write_bytes(raw(got["signature"]))
        did = device.do("openssl", "pkeyutl", "-verify", "-pubin", "-keyform", "DER", "-inkey", root / "key", "-rawin", "-digest", "sha256",
                        "-in", root / "signed", "-sigfile", root / "signature")
        check(f"and the passkey that was made meanwhile signs in ({device.name})", did.returncode == 0, did.stderr)
    nothing_told(server, one, two)


def another():
    server, one, two = pair(("bank", "first-one"))
    newest = max(server.copies(), key=lambda copy: int(copy.stem))
    raw, rounds = bytearray(newest.read_bytes()), b"\x06\x08\0"
    at = raw.index(rounds) + len(rounds)
    raw[at:at + 8] = (1 << 62).to_bytes(8, "little")
    bomb = newest.with_stem(str(int(newest.stem) + 1))
    bomb.write_bytes(raw)
    one.look_away_and_back()
    one.says("What far has is not a vault")
    check("a copy that would keep the core busy for ever is not opened", "login" in one.fill())
    bomb.unlink()
    one.look_away_and_back()
    one.says("up to date")
    three = Device("three", server)
    three.create()
    three.add("other", "o")
    before = server.copies()
    three.agent()
    three.fill()
    print("    ", three.says("not this one"))
    check("a vault that is another is not mixed with the shared one", three.names() == ["other"] and server.copies() == before)
    three.call("act", row="server", verb="keep-theirs")
    kept = until("the other vault is kept", lambda: list(three.home.glob("*.before-far.kdbx")))
    three.has("bank")
    check("the shared one is taken, and the other stays as a file", three.do(CLI, "ls", "-q", kept[0], said=f"{PASSWORD}\n").stdout.split() == ["other"])
    for line in server.device("ls").stdout.splitlines():
        server.device("remove", line.split("\t")[0])
    before = server.copies()
    two.look_away_and_back()
    print("    ", two.says("removed this device"))
    two.add("after", "a")
    time.sleep(3)
    check("a device that was removed is told, and sends nothing more", server.copies() == before and two.names() == ["after", "bank"])


PARTS = {part.__name__: part for part in (together, away, password, pwdxy, passkey, another)}
try:
    PARTS[sys.argv[6]]()
finally:
    for child in reversed(kids):
        if child.poll() is None:
            child.terminate()
    time.sleep(0.5)
    for child in kids:
        if child.poll() is None:
            child.kill()
    print(sum(results), "of", len(results), "passed", root, flush=True)
