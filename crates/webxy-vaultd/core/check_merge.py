#!/usr/bin/env python3
"""check_merge.py WEBXY_VAULT_CORE KEEPASSXC_CLI [SEED]: one vault on several devices, by way of a server."""
import base64, hashlib, itertools, json, os, random, resource, shutil, subprocess, sys, tempfile, threading, time, uuid
import xml.etree.ElementTree as ET
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone

CORE, CLI = sys.argv[1:3]
SEED = int(sys.argv[3]) if len(sys.argv) > 3 else 7
PASSWORD = "throwaway"
ORIGIN = "https://a.test"
seen = []


def check(what, ok, detail=""):
    seen.append((what, bool(ok), str(detail)))


def run(*args, said, env=None):
    return subprocess.run([CLI, *args], input=said, capture_output=True, text=True, env=env, timeout=60)


class Device:
    """A vault, the core that has it open, and stock KeePassXC beside it."""

    def __init__(self, folder, name, vault=None, room=None):
        self.home, self.name, self.password = os.path.join(folder, name), name, PASSWORD
        os.mkdir(self.home)
        self.vault, self.fetched = (os.path.join(self.home, n) for n in ("v.kdbx", "in.kdbx"))
        self.env = {k: v for k, v in os.environ.items() if k not in ("DISPLAY", "WAYLAND_DISPLAY")}
        self.env.update(HOME=self.home, XDG_CONFIG_HOME=self.home, XDG_CACHE_HOME=self.home, XDG_RUNTIME_DIR=self.home)
        if vault:
            shutil.copy(vault, self.vault)
        else:
            made = run("db-create", "-t", "100", "-p", self.vault, said=f"{PASSWORD}\n" * 2, env=self.env)
            assert made.returncode == 0, made.stderr
        # Python ignores the signal of a file that grows too large, and so does the core then.
        full = room and (lambda: resource.setrlimit(resource.RLIMIT_FSIZE, (room, room)))
        self.core = subprocess.Popen([CORE, self.vault], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.DEVNULL, text=True, env=self.env, preexec_fn=full, restore_signals=False)
        got = self.ask("unlock", password=PASSWORD)
        assert got.get("ok"), got

    def ask(self, op, **more):
        self.core.stdin.write(json.dumps({"op": op, **more}) + "\n")
        self.core.stdin.flush()
        ends = threading.Timer(float(os.environ.get("PATIENCE", 60)), self.core.kill)
        ends.start()
        line = self.core.stdout.readline()
        ends.cancel()
        return json.loads(line or '{"hung": true}')

    def cli(self, *args, more="", ok=True):
        did = run(*args[:1], "-q", *args[1:], said=f"{self.password}\n{more}", env=self.env)
        assert did.returncode == 0 or not ok, (args, did.stderr)
        return did.stdout

    def add(self, name, password):
        self.cli("add", "-u", "fox", "--url", ORIGIN, "-p", self.vault, name, more=f"{password}\n")

    def change(self, name, password):
        self.cli("edit", "-p", self.vault, name, more=f"{password}\n")

    def rm(self, name):
        self.cli("rm", self.vault, name)

    def print(self):
        with open(self.vault, "rb") as file:
            return hashlib.sha256(file.read(1024)).hexdigest()

    def merge(self, shared, **more):
        return self.ask("merge", **{"from": shared}, **more)

    def send(self, to):
        got = self.ask("copy", to=to)
        assert "copied" in got, got
        return got

    def sync(self, shared, **more):
        got = self.merge(shared, **more)
        assert "merged" in got, (self.name, got)
        if got["more"]:
            self.send(shared)
        return got

    def read(self, vault=None):
        return Read(self.cli("export", vault or self.vault))

    def passwords(self):
        found = self.ask("logins", origin=ORIGIN)["accounts"]
        return {one["title"]: self.login(one["id"]) for one in found}

    def login(self, one):
        self.ask("logins", origin=ORIGIN)
        return self.ask("login", origin=ORIGIN, id=one)["login"]["password"]

    def now(self):
        with open(self.vault, "rb") as file:
            return file.read()


def when(text):
    """Seconds, however this kdbx version writes them."""
    if text.endswith("Z"):
        return int(datetime.strptime(text, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc).timestamp())
    return int.from_bytes(base64.b64decode(text), "little") - 62135596800


class Read:
    def __init__(self, text):
        self.text, root = text, ET.fromstring(text)
        self.meta, top = root.find("Meta"), root.find("Root")
        self.bin = self.meta.findtext("RecycleBinUUID")
        self.gone = {d.findtext("UUID"): when(d.findtext("DeletionTime")) for d in top.iter("DeletedObject")}
        self.entries, self.groups, self.moved, self.holds = {}, {}, {}, {}
        self.files = {file.get("ID"): file.text for file in root.iter("Binary") if file.get("ID")}
        self.walk(top.find("Group"), None)

    @staticmethod
    def one(entry):
        strings = {s.findtext("Key"): s.findtext("Value") or "" for s in entry.findall("String")}
        return when(entry.findtext("Times/LastModificationTime")), tuple(sorted(strings.items()))

    def plain(self, node):
        """All there is in it, without its history and when it was made, moved and changed."""
        if node.tag in ("History", "LastModificationTime", "CreationTime", "LastAccessTime", "LocationChanged", "UsageCount", "PreviousParentGroup",
                        "Entry", "Group", "LastTopVisibleEntry") or node.findtext("Key") == "_LAST_MODIFIED":
            return ()
        text = self.files.get(node.get("Ref")) or (node.text or "").strip()
        return (node.tag, when(text) if node.tag == "ExpiryTime" else text, *sorted(filter(None, map(self.plain, node))))

    def walk(self, group, above):
        at = group.findtext("UUID")
        for one in (group, *group.findall("Entry")):
            self.holds[one.findtext("UUID")] = sorted(filter(None, map(self.plain, one)))
        if above:
            self.groups[at] = (above, group.findtext("Name"))
        for entry in group.findall("Entry"):
            history = tuple(sorted(self.one(old) for old in entry.findall("History/Entry")))
            self.moved[entry.findtext("UUID")] = when(entry.findtext("Times/LocationChanged"))
            self.entries[entry.findtext("UUID")] = (at, self.one(entry), history)
        for child in group.findall("Group"):
            self.walk(child, at)

    def same(self):
        return self.entries, self.groups, self.gone, self.moved, self.bin

    def but(self, other):
        """What is not the same in `other`."""
        apart = []
        for name, mine, theirs in zip(("entry", "group", "gone", "moved"), self.same(), other.same()):
            for one in mine.keys() | theirs.keys():
                if mine.get(one) != theirs.get(one):
                    apart.append((name, one, mine.get(one), theirs.get(one)))
        return apart + ([("bin", self.bin, other.bin)] if self.bin != other.bin else [])

    def history(self, title):
        of = [history for _, (_, strings), history in self.entries.values() if ("Title", title) in strings]
        return [dict(strings)["Password"] for _, strings in of[0]]


def at(minute):
    return f"2026-06-01T12:{minute:02}:00Z"


def times(changed, moved, ends=False):
    return (f"<Times><LastModificationTime>{at(changed)}</LastModificationTime><CreationTime>{at(0)}</CreationTime>"
            f"<LastAccessTime>{at(0)}</LastAccessTime><ExpiryTime>{at(0)}</ExpiryTime><Expires>{ends}</Expires>"
            f"<UsageCount>0</UsageCount><LocationChanged>{at(moved)}</LocationChanged></Times>")


def ident(number):
    return base64.b64encode(uuid.UUID(int=number).bytes).decode()


def field(key, value):
    return f"<String><Key>{key}</Key><Value>{value}</Value></String>"


def passkey(of, *more):
    return {f"KPEX_PASSKEY_{name}": f"{of} {name}" for name in ("CREDENTIAL_ID", "PRIVATE_KEY_PEM", "RELYING_PARTY", "USERNAME", "USER_HANDLE", *more)}


def entry(number, password, changed, history="", moved=0, title=None, more={}):
    fields = {"Title": title or f"E{number}", "UserName": "fox", "Password": password, "URL": ORIGIN, "Notes": "", **more}
    return (f"<Entry><UUID>{ident(number)}</UUID><IconID>0</IconID>{times(changed, moved)}{''.join(map(field, fields, fields.values()))}"
            + (f"<History>{history}</History>" if history else "") + "</Entry>")


def line(number, *versions):
    """A login that had these titles and passwords, each since a minute."""
    *before, (minute, title, password) = versions
    return entry(number, password, minute, "".join(entry(number, p, m, title=t) for m, t, p in before), title=title)


def group(number, inner="", moved=0, changed=0, name=None, more=""):
    return (f"<Group><UUID>{ident(number)}</UUID><Name>{name or f'G{number}'}</Name><Notes/><IconID>48</IconID>{times(changed, moved)}"
            f"<IsExpanded>True</IsExpanded>{more}{inner}</Group>")


def written(folder, name, inner, bin_=None, items=10, size=6291456, slow="100", password=PASSWORD, keyed=0, gone="", data=""):
    """A vault with these times in it, which no program would be made to write."""
    os.makedirs(folder, exist_ok=True)
    text, vault = (os.path.join(folder, f"{name}.{kind}") for kind in ("xml", "kdbx"))
    with open(text, "w") as file:
        file.write('<?xml version="1.0" encoding="UTF-8" standalone="yes"?><KeePassFile><Meta><Generator>KeePassXC</Generator>'
                   f"<MasterKeyChanged>{at(keyed)}</MasterKeyChanged>"
                   f"<RecycleBinEnabled>True</RecycleBinEnabled><RecycleBinUUID>{ident(bin_ or 0)}</RecycleBinUUID>"
                   f"<HistoryMaxItems>{items}</HistoryMaxItems><HistoryMaxSize>{size}</HistoryMaxSize>"
                   f"<CustomData>{data}</CustomData></Meta>"
                   f"<Root>{group(1, inner)}<DeletedObjects>{gone}</DeletedObjects></Root></KeePassFile>")
    env = {k: v for k, v in os.environ.items() if k not in ("DISPLAY", "WAYLAND_DISPLAY")}
    env.update(HOME=folder, XDG_CONFIG_HOME=folder, XDG_CACHE_HOME=folder, XDG_RUNTIME_DIR=folder)
    made = run("import", "-t", slow, "-p", text, vault, said=f"{password}\n" * 2, env=env)
    assert made.returncode == 0, made.stderr
    return vault


def met(folder, ours, theirs, **more):
    """A device with the one, and what it and the server have after they met."""
    one = Device(folder, "one", written(folder, "ours", ours[0], ours[1] if ours[1:] else None, **more))
    shared = written(folder, "theirs", theirs[0], theirs[1] if theirs[1:] else None, **more)
    got = one.merge(shared)
    if got.get("more"):
        one.send(shared)
    two = Device(folder, "two", written(folder, "third", theirs[0], theirs[1] if theirs[1:] else None, **more))
    also = two.merge(shared)
    return one, two, got, also


def settled(shared, *devices):
    """Whether they all have what the server has, so that one more round writes nothing."""
    before = [device.now() for device in devices]
    more = [device.merge(shared).get("more") for device in devices]
    return more == [False] * len(devices) and before == [device.now() for device in devices]


def titled(device):
    """Each login's title and password, and the passwords it had."""
    return {ident_: (dict(top)["Title"], dict(top)["Password"], sorted(dict(old)["Password"] for _, old in history))
            for ident_, (_, (_, top), history) in device.read().entries.items()}


def each_part(folder):
    """One device changes a part of a login, and later the other, which has not heard of it, the title."""
    def file(name, text):
        return f"<Binary><Key>{name}</Key><Value>{base64.b64encode(text.encode()).decode()}</Value></Binary>"

    def note(text):
        return f"<CustomData><Item><Key>noted</Key><Value>{text}</Value></Item></CustomData>"

    def keyed(fields):
        return "".join(map(field, fields, fields.values()))

    was, new = {}, {}
    for part, one, other in (
            ("title", field("Title", "E"), field("Title", "Renamed")),
            ("password", field("Password", "old"), field("Password", "new")),
            ("name", field("UserName", "fox"), field("UserName", "hen")),
            ("address", field("URL", ORIGIN), field("URL", "https://b.test")),
            ("field of its own", field("Word", "a"), field("Word", "b")),
            ("field that is taken away", field("Old", "x"), ""),
            ("file", file("a.txt", "a"), file("a.txt", "b") + file("b.txt", "b")),
            ("file that is taken away", file("c.txt", "c"), ""),
            ("passkey", keyed(passkey("first", "FLAG_BE")), keyed(passkey("second"))),
            ("tags", "<Tags>a</Tags>", "<Tags>a;b</Tags>"),
            ("icon", "<IconID>0</IconID>", "<IconID>7</IconID>"),
            ("colour", "", "<ForegroundColor>#ff0000</ForegroundColor><BackgroundColor>#00ff00</BackgroundColor>"),
            ("command", "", "<OverrideURL>cmd://x</OverrideURL>"),
            ("end", False, True),
            ("typing", "", "<AutoType><Enabled>False</Enabled><DefaultSequence>{TAB}</DefaultSequence>"
                           "<Association><Window>w</Window><KeystrokeSequence>k</KeystrokeSequence></Association></AutoType>"),
            ("mark for the reports", "", "<QualityCheck>False</QualityCheck>"),
            ("note of a program", note("a"), note("b"))):
        was[part], new[part] = one, other

    def login(number, changed, *parts, history=""):
        has = {**was, **{part: new[part] for part in parts}}
        ends = has.pop("end")
        return (f"<Entry><UUID>{ident(number)}</UUID>{times(changed, 0, ends)}{''.join(has.values())}"
                + (f"<History>{history}</History>" if history else "") + "</Entry>")

    ours, theirs, want = "", "", ""
    for number, part in enumerate(list(was)[1:]):
        for number, changed, renamed in ((100 + number, 20, 10), (200 + number, 10, 20)):
            ours += login(number, changed, "title" if changed == 20 else part, history=login(number, 1))
            theirs += login(number, renamed, "title" if renamed == 20 else part, history=login(number, 1))
            want += login(number, 0, "title", part)
    one, two, _, _ = met(folder, [ours], [theirs])
    want = Device(folder, "want", written(folder, "both", want)).read().holds
    for number, part in enumerate(list(was)[1:]):
        for number, where in ((100 + number, "here"), (200 + number, "there")):
            got = [device.read().holds[ident(number)] for device in (one, two)]
            check(f"a login's {part} is not undone by what is done {where} later to the rest of it", got == [want[ident(number)]] * 2, (got, want[ident(number)]))
    check("and both have the same vault", not one.read().but(two.read()), one.read().but(two.read()))


def set_together(folder):
    """Two devices that have not met change a login's password, its name, where it goes and its title, in every mix and order."""
    parts = ("password", "name", "where", "title")
    mixes = [[part for n, part in enumerate(parts) if mix >> n & 1] for mix in range(2 ** len(parts))]

    def login(number, changed, set_by, history=""):
        """Each part as the last who set it left it. A device that sets where it goes puts another address in the place of the second."""
        password, name, where, title = ((set_by.get(part) or ["both"])[-1] for part in parts)
        more = "".join(field(f"KP2A_URL_{who}", f"https://more.{who}.test") for who in set_by.get("where") or ["both"])
        return (f"<Entry><UUID>{ident(number)}</UUID>{times(changed, 0)}{field('Title', title)}{field('UserName', name)}{field('Password', password)}"
                f"{field('URL', f'https://{where}.test')}{more}<OverrideURL>cmd://{where}</OverrideURL>"
                f"<AutoType><Association><Window>{where}</Window><KeystrokeSequence>k</KeystrokeSequence></Association></AutoType>"
                + (f"<History>{history}</History>" if history else "") + "</Entry>")

    said, want, did = {"one": "", "two": ""}, "", {}
    for number, (one, two, order) in enumerate(itertools.product(mixes, mixes, (("one", "two"), ("two", "one"))), 100):
        sets = {"one": one, "two": two}
        did[ident(number)] = [(who, sets[who]) for who in order]
        for minute, who in enumerate(order, 10):
            said[who] += login(number, minute, {part: [who] for part in sets[who]}, login(number, 1, {}))
        set_by = {part: [who for who in order if part in sets[who]] for part in parts}
        if set_by["password"]:
            last = set_by["password"][-1]
            set_by.update({part: [last] if part in sets[last] else [] for part in ("name", "where")})
        want += login(number, 0, set_by)
    one, two, _, _ = met(folder, [said["one"]], [said["two"]])
    want = Device(folder, "want", written(folder, "wanted", want)).read().holds
    for device in (one, two):
        got = device.read().holds
        wrong = [(did[number], got[number], want[number]) for number in did if got[number] != want[number]]
        check(f"a password brings the name and the addresses that it was set with, and no others ({device.name})", not wrong, (len(wrong), wrong[:1]))


def each_site(folder):
    """The same as pages see it."""
    def given(device, site):
        page = {"origin": f"https://{site}", "suffix": "test"}
        found = [one["id"] for one in device.ask("logins", **page)["accounts"]]
        return [(device.ask("logins", **page), device.ask("login", origin=page["origin"], id=one)["login"]["password"])[1] for one in found]

    def after(one, two, shared):
        for device in (one, two, one):
            device.sync(shared)
        return one, two

    for late in ("a.test", "b.test"):
        os.mkdir(place := os.path.join(folder, late))
        one, two, shared = pair(place)
        bank = one.ask("list")["entries"][0]["id"]
        moves = lambda: one.ask("change", id=bank, fields={"site": "https://b.test", "password": "for b.test"})
        stays = lambda: two.ask("change", id=bank, fields={"password": "for a.test"})
        for act in (moves, stays) if late == "a.test" else (stays, moves):
            tick()
            act()
        got = [{site: given(device, site) for site in ("a.test", "b.test")} for device in after(one, two, shared)]
        check(f"a password set for one site is not offered at the one that the login had on another device ({late} later)",
              got == [{"a.test": [], "b.test": [], late: [f"for {late}"]}] * 2, got)

    os.mkdir(place := os.path.join(folder, "passkey"))
    one, two, shared = pair(place)
    b64 = base64.urlsafe_b64encode(b"x" * 32).decode().rstrip("=")
    one.ask("find", kind="create", origin="https://x.site.test", suffix="test", publicKey={
        "challenge": b64, "rp": {"id": "site.test", "name": "S"}, "user": {"id": b64, "name": "fox", "displayName": "Fox"},
        "pubKeyCredParams": [{"type": "public-key", "alg": -7}], "excludeCredentials": []})
    one.ask("finish", credential="")
    after(one, two, shared)
    for device, site in ((two, "y.site.test"), (one, "x.site.test")):
        tick()
        new = {"origin": f"https://{site}", "suffix": "test", "name": "fox", "password": f"for {site}"}
        device.ask("save", **new, id=device.ask("compare", **new)["entry"]["id"])
    got = [{site: given(device, site) for site in ("x.site.test", "y.site.test")} for device in after(one, two, shared)]
    check("nor is one that a page saved beside a passkey, at the host where another device's page did",
          got == [{"x.site.test": ["for x.site.test"], "y.site.test": []}] * 2, got)


def set_last(folder):
    lines = {
        "though the other device changed something else after it": ([(1, "t", "a"), (10, "t", "b"), (30, "u", "b")], [(1, "t", "a"), (20, "t", "c")], ("u", "c")),
        "also when it was set back": ([(1, "t", "a"), (5, "t", "b"), (9, "t", "a")], [(1, "t", "a"), (7, "t", "c")], ("t", "a")),
        "and not when a merge put it together with a title": (
            [(1, "t", "a"), (5, "t", "b"), (7, "u", "a"), (8, "u", "b")], [(1, "t", "a"), (6, "t", "c")], ("u", "c")),
        "by a device whose clock is behind": ([(1, "t", "a"), (30, "t", "b"), (20, "t", "c")], [(1, "t", "a"), (30, "t", "b")], ("t", "c")),
        "when both clocks are behind": ([(1, "t", "a"), (30, "t", "b"), (20, "t", "c")], [(1, "t", "a"), (30, "t", "b"), (19, "u", "b")], ("u", "c")),
        "when they have no version in common": ([(5, "t", "b")], [(3, "t", "a"), (9, "u", "c")], ("u", "c")),
    }
    ours = "".join(line(100 + n, *mine) + line(200 + n, *their) for n, (mine, their, _) in enumerate(lines.values()))
    theirs = "".join(line(100 + n, *their) + line(200 + n, *mine) for n, (mine, their, _) in enumerate(lines.values()))
    one, two, _, _ = met(folder, [ours], [theirs])
    got = [titled(device) for device in (one, two)]
    for n, (what, (mine, their, want)) in enumerate(lines.items()):
        for number in (ident(100 + n), ident(200 + n)):
            check(f"a password that two devices changed is the one set last, {what}", all(g[number][:2] == want for g in got), (want, [g[number] for g in got]))
            check(f"and every one it had is in the history ({what})",
                  all({p for _, _, p in mine + their} <= {g[number][1], *g[number][2]} for g in got), [g[number] for g in got])
    late = [one for device in (one, two) for one, (_, (top, _), history) in device.read().entries.items() if top <= max(old for old, _ in history)]
    check("which has the latest date too, as other programs go by that", not late, late)


def two_passkeys(folder):
    ours, theirs = (entry(9, "p", minute, entry(9, "p", 1), more=passkey(of, *more)) for minute, of, *more in ((5, "ours", "FLAG_BE"), (7, "theirs")))
    one, two, _, _ = met(folder, [ours], [theirs])
    got = [{key: value for key, value in device.read().entries[ident(9)][1][1] if "PASSKEY" in key} for device in (one, two)]
    check("of two passkeys made in one login the one made last is there, whole", got == [passkey("theirs")] * 2, got)


def by_pages(folder):
    """A page makes a passkey in a login on one device, and a page on another saves a new password for it."""
    one, two, shared = pair(folder)
    page, b64 = {"origin": ORIGIN, "suffix": "test"}, base64.urlsafe_b64encode(b"x" * 32).decode().rstrip("=")
    tick()
    got = one.ask("find", kind="create", **page, publicKey={
        "challenge": b64, "rp": {"id": "a.test", "name": "A"}, "user": {"id": b64, "name": "fox", "displayName": "Fox"},
        "pubKeyCredParams": [{"type": "public-key", "alg": -7}], "excludeCredentials": []})
    made = one.ask("finish", credential="").get("response", {}).get("id")
    tick()
    new = {**page, "name": "fox", "password": "second"}
    got = [got, two.ask("save", **new, id=two.ask("compare", **new).get("entry", {}).get("id", ""))]
    for device in (one, two, one):
        device.sync(shared)
    for device in (one, two):
        there = device.ask("find", kind="get", **page, publicKey={"challenge": b64, "rpId": "a.test"}).get("accounts", [])
        check(f"a login has the passkey made on one device and the password saved on another ({device.name})",
              made and [key["id"] for key in there] == [made] and device.passwords() == {"Bank": "second"}, (got, there, device.passwords()))


def one_second(folder):
    # Whatever order the two are in otherwise, it is wrong for one of these.
    first = line(6, (1, "t", "a"), (5, "t", "x")) + line(7, (1, "t", "a"), (5, "t", "y"))
    then = line(6, (1, "t", "a"), (5, "t", "x"), (5, "t", "y")) + line(7, (1, "t", "a"), (5, "t", "y"), (5, "t", "x"))
    one, two, _, _ = met(folder, [line(8, (1, "t", "a"), (5, "t", "x")) + line(9, (1, "t", "a"), (5, "t", "b"), (5, "t", "c")) + first],
                         [line(8, (1, "t", "a"), (5, "t", "y"), (6, "t", "z")) + line(9, (1, "t", "a"), (9, "u", "a")) + then])
    got = [titled(device) for device in (one, two)]
    check("of versions that two devices saved in one second each is kept", all(g[ident(8)] == ("t", "z", ["a", "x", "y"]) for g in got), got)
    check("of two that one device saved in one second the last one counts, and both are kept",
          all(g[ident(9)][:2] == ("u", "c") and set(g[ident(9)][2]) == {"a", "b", "c"} for g in got), got)
    check("and so it does when the other device has the first alone",
          all((g[ident(6)], g[ident(7)]) == (("t", "y", ["a", "x"]), ("t", "x", ["a", "y"])) for g in got), got)


def moved(folder):
    """Two groups, as KeePassXC's own merge sends a login back to one of them, whichever it is."""
    def place(low, high):
        return group(2, low) + group(3, high)

    changed = lambda number, minute: entry(number, "new", minute, entry(number, "old", 1))
    at_once = entry(5, "old", 10, moved=10) + group(4, moved=10)
    one, two, _, _ = met(folder,
                         [place(entry(8, "old", 10, moved=10) + entry(6, "old", 30, moved=30) + at_once + group(10, moved=10),
                                entry(9, "old", 10, moved=10) + entry(7, "old", 30, moved=30))],
                         [place(changed(9, 20) + changed(7, 20) + group(10, moved=20), changed(8, 20) + changed(6, 20) + at_once)])
    shared = os.path.join(folder, "theirs.kdbx")
    for device in (one, two, one):
        device.sync(shared)
    check("what two devices moved in the same second, or to the same group, is in one place", settled(shared, one, two) and not one.read().but(two.read()),
          one.read().but(two.read()))
    for device in (one, two):
        kept = device.read()
        got = {number: (kept.entries[ident(number)][0], dict(kept.entries[ident(number)][1][1])["Password"]) for number in (6, 7, 8, 9)}
        check(f"a login is where it was moved last, with the password that was set on the other device ({device.name})",
              got == {6: (ident(2), "new"), 7: (ident(3), "new"), 8: (ident(2), "new"), 9: (ident(3), "new")}, got)


def folders(folder):
    hides = "<EnableAutoType>false</EnableAutoType><EnableSearching>false</EnableSearching><CustomData><Item><Key>BrowserHideEntry</Key><Value>true</Value></Item></CustomData>"
    one, two, _, _ = met(folder, [group(2, group(5, moved=10), changed=5) + group(3, changed=20, name="Work", more=hides) + group(4, changed=9, name="Ours")],
                         [group(2, changed=20, name="Bank", more=hides) + group(3, changed=5) + group(4, changed=9, name="Theirs") + group(5, changed=20, name="Mail")])
    want = Device(folder, "want", written(folder, "both", group(2, name="Bank", more=hides) + group(3, name="Work", more=hides))).read().holds
    got = [device.read().holds for device in (one, two)]
    check("a group that was changed has all its settings on the other device", all(g[ident(n)] == want[ident(n)] for g in got for n in (2, 3)), got)
    check("one that two devices renamed in the same second has one name", got[0][ident(4)] == got[1][ident(4)], [g[ident(4)] for g in got])
    got = [device.read().groups[ident(5)] for device in (one, two)]
    check("one that was moved here and renamed there is both", got == [(ident(2), "Mail")] * 2, got)


def circles(folder):
    one, two, got, also = met(folder, [group(2, entry(20, "a", 0) + group(3, entry(30, "b", 0), moved=9))],
                              [group(3, entry(30, "b", 0) + group(2, entry(20, "a", 0), moved=5))])
    check("groups that two devices moved into each other are merged", "merged" in got and "merged" in also, (got, also))
    if "merged" in got:
        check("with all that is in them, the same on both", len(one.read().entries) == 2 and not one.read().but(two.read()), one.read().groups)


def nested_bins(folder):
    one, two, got, also = met(folder, [group(5, group(2, entry(20, "a", 0))), 2], [group(5) + entry(30, "b", 0), 5])
    check("a recycle bin inside another is joined with it", "merged" in got and "merged" in also, (got, also))
    if "merged" in got:
        check("and nothing in it is lost", len(one.read().entries) == 2 and not one.read().but(two.read()), one.read().groups)


def short_history(folder):
    one, two, got, _ = met(folder, [entry(9, "earlier", 4, entry(9, "first", 1))], [entry(9, "later", 7, entry(9, "first", 1))], items=1)
    check("a vault that keeps one old version keeps the one that lost",
          got.get("more") is not None and one.passwords() == {"E9": "later"} and one.read().history("E9") == ["earlier"], one.read().entries)
    for limit in ("items", "size"):
        one, copy = Device(folder, limit, written(folder, f"no-{limit}", entry(9, "p", 1), **{limit: 0})), os.path.join(folder, "copy.kdbx")
        before, got = one.now(), [one.merge(two.vault), one.ask("copy", to=copy)]
        check(f"a vault that keeps none is not shared, and it is said why ({limit})",
              all("history" in g.get("error", "") for g in got) and one.now() == before and not os.path.exists(copy), got)


def short_of_room(folder):
    """KeePassXC cuts a history by its size as well."""
    many = [(n, "t", f"{n} " + "x" * 100) for n in range(1, 8)]
    one, two, _, _ = met(folder, [line(9, *many, (20, "t", "here"))], [line(9, *many, (30, "t", "there"))], size=420)
    check("a history that is cut by its size is not asked for again and again", settled(os.path.join(folder, "theirs.kdbx"), one, two))
    check("and is not lost", len(one.read().history("t")) > 1 and not one.read().but(two.read()), one.read().history("t"))
    longer = written(folder, "longer", line(9, *many, (30, "t", "there")))
    for name, limit in (("size", 420), ("items", 2)):
        one = Device(folder, name, written(folder, f"of-{name}", line(9, *many), **{name: limit}))
        got = [one.merge(longer)["merged"], one.merge(longer)["merged"]]
        check(f"nor when another device keeps more versions than this one ({name})", got[0] == got[1] and one.passwords() == {"t": "there"}, got)


def full_disk(folder):
    ours, theirs = (written(folder, name, "".join(entry(n, name, 1) for n in range(9, last))) for name, last in (("ours", 12), ("theirs", 40)))
    size = os.path.getsize(theirs)

    def tries(room):
        one = Device(folder, f"room{room}", ours, room=room)
        before, sent = one.now(), os.path.join(one.home, "copy.kdbx")
        copied, got = one.ask("copy", to=sent), one.merge(theirs)
        whole = [("copied" in copied) == os.path.exists(sent), "error" in copied or len(one.read(sent).entries) == 3,
                 ("error" in got) == (one.now() == before), "error" in got or len(one.read().entries) == 31]
        return whole, copied, got, sorted(os.listdir(one.home))

    with ThreadPoolExecutor(4) as pool:
        did = list(pool.map(tries, range(512, size + 2048, size // 8)))
    check("a disk that is full leaves the vault as it was, and no copy to send", all(all(d[0]) for d in did), did)
    check("which is said", "error" in did[0][1] and "error" in did[0][2] and "merged" in did[-1][2], did)
    check("and nothing is left beside the vault then", not any("saving" in name for d in did for name in d[3]), did)


def saved_meanwhile(folder):
    """KeePassXC saves at every moment of a merge that takes seconds."""
    ours = written(folder, "ours", entry(9, "p", 0), slow="600")
    theirs = written(folder, "theirs", entry(9, "p", 0) + entry(10, "from another", 0))
    late = os.path.join(folder, "late.kdbx")
    shutil.copy(ours, late)
    more = Device(folder, "more", late)
    more.vault = late
    more.add("Late", "l")

    def at_once(at):
        one, got = Device(folder, f"at{at}", ours), {}
        shutil.copy(late, one.vault + ".tmp")
        ours_does = threading.Thread(target=lambda: got.update(one.merge(theirs)))
        ours_does.start()
        ours_does.join(at * 0.1)
        os.rename(one.vault + ".tmp", one.vault)
        ours_does.join()
        return "Late" in one.cli("ls", one.vault), got, sorted(os.listdir(one.home))

    with ThreadPoolExecutor(4) as pool:
        did = list(pool.map(at_once, range(16)))
    check("what KeePassXC saves during a merge is never written over", all(d[0] for d in did), did)
    check("nothing is left beside the vault after it", not any("saving" in name for d in did for name in d[2]), did)
    check("a merge says when it read a file that is there no more", any(d[1].get("again") for d in did), did)


def pair(folder):
    one = Device(folder, "one")
    one.add("Bank", "first")
    shared = os.path.join(folder, "shared.kdbx")
    one.send(shared)
    return one, Device(folder, "two", shared), shared


def tick():
    time.sleep(1.1)


def added(folder):
    one, two, shared = pair(folder)
    one.add("On one", "a")
    one.sync(shared)
    two.add("On two", "b")
    two.sync(shared)
    one.sync(shared)
    want = {"Bank": "first", "On one": "a", "On two": "b"}
    check("a login saved on each device is on both", one.passwords() == two.passwords() == want, (one.passwords(), two.passwords()))
    check("and the two vaults are the same", one.read().same() == two.read().same())
    check("a merge with nothing new writes nothing and has nothing to send", settled(shared, one, two))
    got, prints = [one.merge(shared), two.merge(shared)], [d.print() for d in (one, two)]
    check("a merge says which file it left", prints == [g["merged"] for g in got], (prints, got))


def changed(folder):
    one, two, shared = pair(folder)
    tick()
    one.change("Bank", "older")
    tick()
    two.change("Bank", "newer")
    one.sync(shared)
    old = os.path.join(folder, "old.kdbx")
    shutil.copy(shared, old)
    two.sync(shared)
    one.sync(shared)
    check("of two changes to a login the latest is used", one.passwords() == two.passwords() == {"Bank": "newer"}, one.passwords())
    check("and the other is in its history, on both", all(d.read().history("Bank") == ["first", "older"] for d in (one, two)),
          (one.read().history("Bank"), two.read().history("Bank")))
    got = two.sync(old)
    check("an old copy does not undo a newer password", two.passwords() == {"Bank": "newer"} and got["more"], got)


def deleted(folder):
    one, two, shared = pair(folder)
    one.add("Shop", "s")
    one.sync(shared)
    two.sync(shared)
    tick()
    one.rm("Bank")
    one.sync(shared)
    two.sync(shared)
    check("a login put in the recycle bin is not filled in on the other", list(two.passwords()) == ["Shop"], two.passwords())
    check("which has the same bin", two.read().bin == one.read().bin != "AAAAAAAAAAAAAAAAAAAAAA==", two.read().bin)
    one.rm("Recycle Bin/Bank")
    one.sync(shared)
    two.sync(shared)
    names = [dict(strings)["Title"] for _, (_, strings), _ in two.read().entries.values()]
    check("a login deleted for good is gone on the other", names == ["Shop"], names)
    one.sync(shared)
    check("and does not come back", list(one.passwords()) == ["Shop"], one.passwords())
    # Other programs than KeePassXC do not say that the group changed.
    left = written(folder, "left", entry(8, "p", 1), gone=f"<DeletedObject><UUID>{ident(9)}</UUID><DeletionTime>{at(5)}</DeletionTime></DeletedObject>")
    three = Device(folder, "three", written(folder, "whole", entry(8, "p", 1) + entry(9, "p", 1)))
    three.merge(left)
    check("nor does it stay when nothing else was changed", list(three.passwords()) == ["E8"], three.passwords())


def deleted_twice(folder):
    one, two, shared = pair(folder)
    three = Device(folder, "three", shared)
    tick()
    one.rm("Bank")
    for device in (one, two, three):
        device.sync(shared)
    for device, what in ((one, "rm"), (three, "change"), (two, "rm")):
        tick()
        getattr(device, what)("Recycle Bin/Bank", *(["n"] if what == "change" else []))
    for device in (one, three, two, one, three, two):
        got = device.sync(shared)
    kept = [device.read() for device in (one, two, three)]
    check("of two deletions the last one counts, for what was changed between them",
          not got["more"] and not any(read.entries for read in kept), [read.entries for read in kept])
    check("on every device", not kept[1].but(kept[0]) and not kept[2].but(kept[0]), kept[1].but(kept[0]) + kept[2].but(kept[0]))


def by_pwdxy(folder):
    """What is done in pwdxy and in the Passwords window, which the core does itself."""
    one, two, shared = pair(folder)
    did = []

    def does(device, op, title=None, **more):
        tick()
        known = {entry["title"]: entry["id"] for entry in device.ask("list")["entries"]}
        did.append(device.ask(op, **({"id": known[title]} if title else {}), **more))
        for each in (one, two, one):
            each.sync(shared)

    does(one, "add", fields={"title": "Shop", "name": "fox", "site": ORIGIN, "password": "s"})
    check("a login added in pwdxy is on the other device", two.passwords() == {"Bank": "first", "Shop": "s"}, two.passwords())
    does(two, "change", "Bank", fields={"password": "second"})
    check("one changed there has the new password on the other, and the old one in its history",
          one.passwords()["Bank"] == "second" and one.read().history("Bank") == ["first"], one.read().entries)
    does(one, "remove", "Shop")
    check("one deleted there is in the same recycle bin on the other",
          list(two.passwords()) == ["Bank"] and two.read().bin == one.read().bin and len(two.read().entries) == 2, two.read().entries)
    check("and each of them was done", did == [{"done": True}] * 3, did)


def bins(folder):
    one, two, shared = pair(folder)
    one.add("Shop", "s")
    one.sync(shared)
    two.sync(shared)
    tick()
    one.rm("Bank")
    two.rm("Shop")
    one.sync(shared)
    two.sync(shared)
    one.sync(shared)
    ours, theirs = one.read(), two.read()
    check("a recycle bin made on each device becomes one",
          ours.same() == theirs.same() and [name for _, name in ours.groups.values()].count("Recycle Bin") == 1, ours.groups)
    check("with what was in both", one.passwords() == {} and {at for at, _, _ in ours.entries.values()} == {ours.bin}, ours.entries)


def same_second(folder):
    one, two, shared = pair(folder)
    for _ in range(8):
        tick()
        time.sleep(1 - time.time() % 1)
        with ThreadPoolExecutor() as pool:
            list(pool.map(lambda d: d.change("Bank", f"by {d.name}"), (one, two)))
        times = [[top for _, (top, _), _ in d.read().entries.values()] for d in (one, two)]
        if times[0] == times[1]:
            break
    check("two devices saved a login in the same second", times[0] == times[1], times)
    one.sync(shared)
    two.sync(shared)
    one.sync(shared)
    ours, theirs = one.read(), two.read()
    check("both then use the same one", one.passwords() == two.passwords() and not ours.but(theirs), (one.passwords(), ours.but(theirs)))
    used = {"by one", "by two"} - set(one.passwords().values())
    check("and have the other in the history", used <= set(ours.history("Bank")), ours.history("Bank"))


def unlimited(folder):
    one, _, _ = pair(folder)
    text = one.cli("export", one.vault)
    said = "<HistoryMaxItems>10<"
    check("KeePassXC keeps ten versions unless told otherwise", said in text)
    path = os.path.join(folder, "all.xml")
    with open(path, "w") as out:
        out.write(text.replace(said, "<HistoryMaxItems>-1<"))
    vault = os.path.join(folder, "all.kdbx")
    run("import", "-t", "100", "-p", path, vault, said=f"{PASSWORD}\n" * 2, env=one.env)
    os.mkdir(os.path.join(folder, "all"))
    three, four = (Device(os.path.join(folder, "all"), n, vault) for n in ("three", "four"))
    shared = os.path.join(folder, "shared-all.kdbx")
    three.send(shared)
    tick()
    three.change("Bank", "older")
    tick()
    four.change("Bank", "newer")
    three.sync(shared)
    four.sync(shared)
    three.sync(shared)
    kept = three.read()
    check("with no limit to the history the older change is kept too", kept.history("Bank") == ["first", "older"], kept.history("Bank"))
    check("and there is still no limit", kept.meta.findtext("HistoryMaxItems") == "-1")


def pins(folder):
    # KeePassXC dates such data by when it read it, and drops what the later vault lacks. The copy is read last.
    data = "".join(f"<Item><Key>Browser {n}</Key><Value>key</Value></Item>" for n in range(9))
    one, two = (Device(folder, name, written(os.path.join(folder, "of"), name, entry(9, "p", 1), data=data, slow=slow))
                for name, slow in (("one", "100"), ("two", "1200")))
    shared = os.path.join(folder, "shared.kdbx")
    if "error" in one.ask("set_pin", pin="246810"):
        return print("no /etc/machine-id here, so the PIN is not tried")
    before = one.print()
    got = one.send(shared)
    check("the copy says which file it is of", got["copied"] == before, got)
    check("and is for its owner alone", os.stat(shared).st_mode & 0o777 == 0o600, oct(os.stat(shared).st_mode))
    check("a copy to send has no PIN", "webxy-vault pin" in one.read().text and "webxy-vault pin" not in one.read(shared).text)
    two.ask("set_pin", pin="135791")
    two.add("Shop", "s")
    two.sync(shared)
    one.sync(shared)
    check("a merge leaves each device its PIN", "Shop" in one.passwords() and one.ask("pin", pin="246810") == two.ask("pin", pin="135791") == {"pin": "right"})


def others(folder):
    one, two, shared = pair(folder)
    other = Device(folder, "other")
    before = other.now()
    check("a vault that is another one is not merged", other.merge(shared) == {"unrelated": True} and other.now() == before)
    broken = os.path.join(folder, "broken.kdbx")
    with open(shared, "rb") as good:
        whole = good.read()
    before = one.now()
    for what, bytes_ in (("cut short", whole[:-40]), ("no vault", b"<html>"), ("empty", b"")):
        with open(broken, "wb") as out:
            out.write(bytes_)
        got = one.merge(broken)
        check(f"a copy that is {what} is an error, and the vault stays as it was", "error" in got and one.now() == before, got)
    with open(broken, "wb") as out:
        out.write(whole[:-200] + bytes([whole[-200] ^ 1]) + whole[-199:])
    got = one.merge(broken)
    check("so is one that was changed without the password", "error" in got and one.now() == before, got)
    one.ask("forget")
    check("a shut vault sends and takes nothing", all("error" in g for g in (one.merge(shared), one.ask("copy", to=broken))))


def rekeyed(folder):
    one, two, shared = pair(folder)

    def rekey(device, password):
        tick()
        device.cli("db-edit", "-p", device.vault, more=f"{password}\n{password}\n")
        device.password = password

    two.add("Shop", "s")
    rekey(one, "second")
    check("the core notices that its vault has another password", one.ask("copy", to=shared) == {"shut": True})
    check("and lets the one it had go", one.merge(shared) == {"error": "the vault is locked"})
    one.ask("unlock", password="second")
    one.send(shared)
    before = two.now()
    check("a copy with another password asks for it", two.merge(shared) == {"other_key": True} and two.now() == before)
    check("and takes no wrong one", two.merge(shared, password="wrong") == {"other_key": True} and two.now() == before)
    got = two.merge(shared, password="second")
    two.password = "second"
    check("the password that was set last is the vault's on both", "merged" in got and got["more"], got)
    check("with what was saved meanwhile", set(two.passwords()) == {"Bank", "Shop"}, two.passwords())
    two.send(shared)
    check("and the core has it from then on", not one.merge(shared)["more"] and set(one.passwords()) == {"Bank", "Shop"})

    rekey(two, "third")
    two.ask("unlock", password="third")
    apart = two.vault + ".apart"
    shutil.copy(two.vault, apart)
    got = two.merge(shared)
    check("whoever changed the password is not asked for the one before", "merged" in got and got["more"], got)
    shutil.copy(apart, two.vault)
    two.ask("forget")
    two.ask("unlock", password="third")
    got = two.merge(shared)
    check("a copy with the older password asks as well", got == {"other_key": True}, got)
    got = two.merge(shared, password="second")
    check("which does not become the vault's", got.get("more") and "ok" in two.ask("unlock", password="third"), got)


def formerly(folder):
    """The password is changed on a device whose clock is behind."""
    login = entry(9, "p", 1)
    one, two = (Device(folder, name, written(os.path.join(folder, "of"), name, login, keyed=20)) for name in ("one", "two"))
    shared, before = (os.path.join(folder, f"{name}.kdbx") for name in ("shared", "before"))
    one.send(shared)
    shutil.copy(shared, before)
    os.replace(written(folder, "changed", login, password="second", keyed=2), one.vault)
    got = [one.merge(shared), one.ask("unlock", password="second")]
    check("the core is told a password that was changed", got[0] == {"shut": True} and got[1].get("ok"), got)
    one.password = "second"
    got = [one.merge(shared), one.merge(shared, password=PASSWORD), one.merge(shared)]
    check("a changed password stays, whatever the clock said, once the one before is typed",
          got[0] == {"other_key": True} and all(g.get("more") for g in got[1:]) and one.read().entries, got)
    one.send(shared)
    check("until the server has the vault with it, the one before is known", one.merge(before).get("more"))
    one.send(shared)
    one.ask("sent")
    check("and from then on it is asked for", one.merge(before) == {"other_key": True})
    got = [two.merge(shared), two.merge(shared, password="second")]
    two.password = "second"
    check("the other device takes the changed one", got[0] == {"other_key": True} and "merged" in got[1] and two.read().entries, got)
    two.add("Shop", "s")
    two.sync(shared)
    shutil.copy(before, one.vault)
    got, one.password = [one.merge(shared), one.ask("unlock", password=PASSWORD), one.merge(shared)], PASSWORD
    check("an old vault put back gets nothing new for its old password", got[0] == {"shut": True} and got[2] == {"other_key": True}
          and set(one.passwords()) == {"E9"}, got)


def sent_late(folder):
    """The password is changed while a copy is on its way."""
    login = entry(9, "p", 1)
    one = Device(folder, "one", written(folder, "first", login))
    shared, before = (os.path.join(folder, f"{name}.kdbx") for name in ("shared", "before"))
    one.send(shared)
    shutil.copy(shared, before)
    os.replace(written(folder, "changed", login, password="second", keyed=2), one.vault)
    one.merge(shared)
    one.password = "second"
    one.ask("unlock", password="second")
    one.ask("sent")
    check("a copy with the password before that arrived is no news of the new one", "merged" in one.merge(shared))
    one.send(shared)
    one.merge(shared)
    check("a copy with the new one is", one.merge(before) == {"other_key": True})


def strolls(folder):
    """Three devices do things at random, and meet at the server now and then."""
    rng = random.Random(f"{SEED} {folder[-1]}")
    one, two, shared = pair(folder)
    devices = [one, two, Device(folder, "three", shared)]
    done, had, replaced, places, erased, beside = [], {}, {}, {}, set(), {}

    def pairs(strings):
        return {(dict(strings)["Password"], key, dict(strings)[key]) for key in ("UserName", "URL")}

    def act(device):
        kept = device.read()
        groups = [name for _, name in kept.groups.values() if name != "Recycle Bin"]
        paths = {}
        for at, (_, strings), _ in kept.entries.values():
            title, up = dict(strings)["Title"], []
            while at in kept.groups:
                at, name = kept.groups[at]
                up.insert(0, name)
            paths["/".join([*up, title])] = title
        entry = rng.choice(sorted(paths)) if paths else None
        n = len(done)
        what = rng.choice(["add", "change", "change", "rename", "rm", "mv", "mkdir", "rmdir"])
        done.append((device.name, what, entry))
        if what == "add" or (not entry and what in ("change", "rename", "rm", "mv")):
            device.add(f"L{n}", f"p{n}")
        elif what == "change":
            parts = [["-p"], ["--url", f"https://{n}.test"], ["-u", f"u{n}"]]
            device.cli("edit", *sum(rng.sample(parts, rng.randint(1, 3)), []), device.vault, entry, more=f"p{n}\n", ok=False)
        elif what == "rename" and entry:
            device.cli("edit", "-t", f"T{n}", device.vault, entry, ok=False)
        elif what == "rm":
            device.cli("rm", device.vault, entry, ok=False)
        elif what == "mv":
            device.cli("mv", device.vault, entry, rng.choice(["/", *groups]), ok=False)
        elif what == "mkdir":
            device.cli("mkdir", device.vault, f"G{n}")
        elif groups:
            device.cli("rmdir", device.vault, rng.choice(groups), ok=False)
        now = device.read()
        erased.update(kept.entries.keys() - now.entries.keys())
        for one, (at, (_, strings), _) in now.entries.items():
            before = kept.entries.get(one)
            for key in ("Title", "Password"):
                value = dict(strings)[key]
                had.setdefault((one, key), set()).add(value)
                if before and dict(before[1][1])[key] != value:
                    replaced.setdefault((one, key), set()).add(dict(before[1][1])[key])
            if one not in beside or pairs(strings) != pairs(before[1][1]):
                beside.setdefault(one, set()).update(pairs(strings))
            if not before or before[0] != at:
                places.setdefault(one, []).append((now.moved[one], at))

    # KeePassXC takes two versions of one second for one, so no device saves
    # twice in a second. Two devices do.
    acted = {}
    for _ in range(26):
        device = rng.choice(devices)
        while int(time.time()) <= acted.get(device.name, 0):
            time.sleep(0.05)
        act(device)
        acted[device.name] = int(time.time())
        if rng.random() < 0.3:
            rng.choice(devices).sync(shared)
    # A tie that one device settles last is news to the others once more.
    for _ in range(3):
        for device in devices:
            device.sync(shared)
    ends = [device.read() for device in devices]
    apart = [end.but(ends[0]) for end in [*ends[1:], devices[0].read(shared)]]
    check(f"three devices that did {len(done)} things at random end with the same vault ({folder[-1]})", not any(apart), (apart, done))
    check(f"and have nothing more to send ({folder[-1]})", settled(shared, *devices))
    back, lost, strayed, mixed = [], [], [], []
    for one, (at, (_, strings), history) in ends[0].entries.items():
        if one in erased:
            continue
        for key in ("Title", "Password"):
            now = dict(strings)[key]
            back += [now] if now in replaced.get((one, key), ()) else []
            lost += had[one, key] - {now, *(dict(old)[key] for _, old in history)} if len(history) < 10 else []
        mixed += [(one, strings)] if pairs(strings) - beside[one] else []
        *_, last = sorted(places.get(one, [(0, at)]))
        if [when for when, _ in places.get(one, [])].count(last[0]) < 2 and last[1] in ends[0].groups:
            strayed += [(one, at, last)] if at != last[1] else []
    check(f"nothing that somebody replaced is back ({folder[-1]})", not back, (back, done))
    check(f"nothing that a login had is lost ({folder[-1]})", not lost, (lost, done))
    check(f"each login is where it was moved last ({folder[-1]})", not strayed, (strayed, done))
    check(f"no password is beside a name or an address that no device had it with ({folder[-1]})", not mixed, (mixed, done))


CASES = [saved_meanwhile, full_disk, each_part, set_together, each_site, set_last, two_passkeys, by_pages, one_second, moved, folders, circles, nested_bins, short_history, short_of_room, added, changed,
         deleted, deleted_twice, by_pwdxy, bins, same_second, unlimited, pins, others, rekeyed, formerly, sent_late] + [strolls] * 6
if os.environ.get("ONLY"):
    CASES = [case for case in CASES if case.__name__ in os.environ["ONLY"].split()]
with tempfile.TemporaryDirectory(prefix="vault-merge-") as root, ThreadPoolExecutor(8) as pool:
    folders = []
    for n, _ in enumerate(CASES):
        folders.append(os.path.join(root, f"{n:x}"))
        os.mkdir(folders[-1])

    def one(case):
        try:
            case[0](case[1])
        except Exception as why:
            check(f"{case[0].__name__} ran to its end", False, repr(why))

    list(pool.map(one, zip(CASES, folders)))
for what, ok, detail in seen:
    print("ok  " if ok else "FAIL", what, "" if ok else f"[{detail.strip()}]")
bad = sum(not ok for _, ok, _ in seen)
print(f"{len(seen) - bad} of {len(seen)} passed")
sys.exit(bool(bad))
