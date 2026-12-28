#!/usr/bin/env python3
"""check_merge.py WEBXY_VAULT_CORE KEEPASSXC_CLI [SEED]: one vault on several devices, by way of a server."""
import base64, hashlib, json, os, random, shutil, subprocess, sys, tempfile, threading, time, uuid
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

    def __init__(self, folder, name, vault=None):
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
        self.core = subprocess.Popen([CORE, self.vault], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.DEVNULL, text=True, env=self.env)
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
        self.entries, self.groups, self.moved = {}, {}, {}
        self.walk(top.find("Group"), None)

    @staticmethod
    def one(entry):
        strings = {s.findtext("Key"): s.findtext("Value") or "" for s in entry.findall("String")}
        return when(entry.findtext("Times/LastModificationTime")), tuple(sorted(strings.items()))

    def walk(self, group, above):
        at = group.findtext("UUID")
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


def times(changed, moved):
    at = lambda minute: f"2026-06-01T12:{minute:02}:00Z"
    return (f"<Times><LastModificationTime>{at(changed)}</LastModificationTime><CreationTime>{at(0)}</CreationTime>"
            f"<LastAccessTime>{at(0)}</LastAccessTime><ExpiryTime>{at(0)}</ExpiryTime><Expires>False</Expires>"
            f"<UsageCount>0</UsageCount><LocationChanged>{at(moved)}</LocationChanged></Times>")


def ident(number):
    return base64.b64encode(uuid.UUID(int=number).bytes).decode()


def entry(number, password, changed, history=""):
    fields = {"Title": f"E{number}", "UserName": "fox", "Password": password, "URL": ORIGIN, "Notes": ""}
    strings = "".join(f"<String><Key>{k}</Key><Value>{v}</Value></String>" for k, v in fields.items())
    return (f"<Entry><UUID>{ident(number)}</UUID><IconID>0</IconID>{times(changed, 0)}{strings}"
            + (f"<History>{history}</History>" if history else "") + "</Entry>")


def group(number, inner="", moved=0):
    return (f"<Group><UUID>{ident(number)}</UUID><Name>G{number}</Name><Notes/><IconID>48</IconID>{times(0, moved)}"
            f"<IsExpanded>True</IsExpanded>{inner}</Group>")


def written(folder, name, inner, bin_=None, items=10, slow="100"):
    """A vault with these times in it, which no program would be made to write."""
    os.makedirs(folder, exist_ok=True)
    text, vault = (os.path.join(folder, f"{name}.{kind}") for kind in ("xml", "kdbx"))
    with open(text, "w") as file:
        file.write('<?xml version="1.0" encoding="UTF-8" standalone="yes"?><KeePassFile><Meta><Generator>KeePassXC</Generator>'
                   f"<RecycleBinEnabled>True</RecycleBinEnabled><RecycleBinUUID>{ident(bin_ or 0)}</RecycleBinUUID>"
                   f"<HistoryMaxItems>{items}</HistoryMaxItems><HistoryMaxSize>6291456</HistoryMaxSize></Meta>"
                   f"<Root>{group(1, inner)}<DeletedObjects/></Root></KeePassFile>")
    env = {k: v for k, v in os.environ.items() if k not in ("DISPLAY", "WAYLAND_DISPLAY")}
    env.update(HOME=folder, XDG_CONFIG_HOME=folder, XDG_CACHE_HOME=folder, XDG_RUNTIME_DIR=folder)
    made = run("import", "-t", slow, "-p", text, vault, said=f"{PASSWORD}\n" * 2, env=env)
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


def behind(folder):
    before = "".join(entry(9, f"p{n}", n) for n in range(1, 10)) + entry(9, "theirs", 30)
    one, two, got, _ = met(folder, [entry(9, "newer", 20, before)], [entry(9, "theirs", 30, before)])
    check("what was changed on a device whose clock is behind is not undone by what it was changed from",
          got.get("more") and one.passwords() == two.passwords() == {"E9": "newer"}, (got, one.passwords(), two.passwords()))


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


def saved_meanwhile(folder):
    """KeePassXC saves at every moment of a merge that takes seconds."""
    ours = written(folder, "ours", entry(9, "p", 0), slow="600")
    theirs = written(folder, "theirs", entry(9, "p", 0) + entry(10, "from another", 0))
    late = os.path.join(folder, "late.kdbx")
    shutil.copy(ours, late)
    more = Device(folder, "more", late)
    more.vault = late
    more.add("Late", "l")

    def merge(at):
        one = Device(folder, f"at{at}", ours)
        new, got = one.vault + ".tmp", {}
        shutil.copy(late, new)
        merging = threading.Thread(target=lambda: got.update(one.merge(theirs)))
        began = time.monotonic()
        merging.start()
        merging.join(at * 0.1)
        os.rename(new, one.vault)
        merging.join()
        there = "Late" in one.cli("ls", one.vault)
        return there, got, round(at * 0.1, 2), round(time.monotonic() - began, 2), sorted(os.listdir(one.home))

    with ThreadPoolExecutor(4) as pool:
        did = list(pool.map(merge, range(16)))
    check("what KeePassXC saves during a merge is never written over", all(d[0] for d in did), did)
    check("and the core says when it read a file that is there no more", any(d[1].get("again") for d in did), did)
    check("with nothing left beside the vault", not any("saving" in name for d in did for name in d[4]), did)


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
    before = [one.now(), two.now()]
    got = [one.merge(shared), two.merge(shared)]
    check("a merge with nothing new writes nothing and has nothing to send",
          before == [one.now(), two.now()] and not any(g["more"] for g in got), got)
    prints = [d.print() for d in (one, two)]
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
    one, _, shared = pair(folder)
    if "error" in one.ask("set_pin", pin="246810"):
        return print("no /etc/machine-id here, so the PIN is not tried")
    before = one.print()
    got = one.send(shared)
    check("the copy says which file it is of", got["copied"] == before, got)
    check("a copy to send has no PIN", "webxy-vault pin" in one.read().text and "webxy-vault pin" not in one.read(shared).text)
    two = Device(folder, "three", shared)
    two.add("Shop", "s")
    two.sync(shared)
    one.sync(shared)
    check("a merge leaves the device's PIN", "Shop" in one.passwords() and one.ask("pin", pin="246810") == {"pin": "right"})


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


def strolls(folder):
    """Three devices do things at random, and meet at the server now and then."""
    rng = random.Random(f"{SEED} {folder[-1]}")
    one, two, shared = pair(folder)
    devices = [one, two, Device(folder, "three", shared)]
    done = []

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
        what = rng.choice(["add", "change", "change", "rm", "mv", "mkdir", "rmdir"])
        done.append((device.name, what, entry))
        if what == "add" or (not entry and what in ("change", "rm", "mv")):
            device.add(f"L{n}", f"p{n}")
        elif what == "change":
            device.cli("edit", "-p", device.vault, entry, more=f"p{n}\n", ok=False)
        elif what == "rm":
            device.cli("rm", device.vault, entry, ok=False)
        elif what == "mv":
            device.cli("mv", device.vault, entry, rng.choice(["/", *groups]), ok=False)
        elif what == "mkdir":
            device.cli("mkdir", device.vault, f"G{n}")
        elif groups:
            device.cli("rmdir", device.vault, rng.choice(groups), ok=False)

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
    rounds = [device.merge(shared) for device in devices]
    apart = [end.but(ends[0]) for end in [*ends[1:], devices[0].read(shared)]]
    check(f"three devices that did {len(done)} things at random end with the same vault ({folder[-1]})", not any(apart), (apart, done))
    check(f"and have nothing more to send ({folder[-1]})", not any(r["more"] for r in rounds), rounds)


CASES = [saved_meanwhile, behind, circles, nested_bins, short_history, added, changed, deleted, deleted_twice, bins, same_second, unlimited, pins, others, rekeyed] + [strolls] * 6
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
