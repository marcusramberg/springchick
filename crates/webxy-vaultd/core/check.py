#!/usr/bin/env python3
"""check.py WEBXY_VAULT_CORE KEEPASSXC_CLI: tries the core on vaults made for it."""
import base64, hashlib, hmac, json, os, secrets, subprocess, sys, tempfile, time
from concurrent.futures import ThreadPoolExecutor
from xml.etree import ElementTree

CORE, CLI = sys.argv[1:3]
PASSWORD = "throwaway"
ORIGIN = "https://login.example.org"
RP = "example.org"
ALGS = {"ES256": -7, "EdDSA": -8, "RS256": -257}


def b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def raw(text):
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


def verified(spki, data, signature, alg, folder):
    paths = {n: os.path.join(folder, n) for n in ("key.der", "data", "sig")}
    for name, body in (("key.der", spki), ("data", data), ("sig", signature)):
        with open(paths[name], "wb") as out:
            out.write(body)
    how = ["-rawin"] + ([] if alg == "EdDSA" else ["-digest", "sha256"])
    return subprocess.run(
        ["openssl", "pkeyutl", "-verify", "-pubin", "-keyform", "DER", "-inkey", paths["key.der"],
         *how, "-in", paths["data"], "-sigfile", paths["sig"]],
        capture_output=True).returncode == 0


def pins(ask, home, vault, check):
    got = ask("unlock", password=PASSWORD)
    check("a new vault has no PIN", got == {"ok": True, "pin": False}, got)
    if not os.path.exists("/etc/machine-id"):
        got = ask("set_pin", pin="246810")
        check("without a machine-id none is set", "error" in got, got)
        return print("no /etc/machine-id here, so the PIN is not tried")
    check("and takes none", ask("pin", pin="246810") == {"pin": "none"})
    check("a PIN is set", ask("set_pin", pin="246810") == {"pin": "set"})
    for pin, want in (("246810", "right"), ("246811", "wrong"), ("", "wrong"), ("2468100", "wrong"), (PASSWORD, "wrong")):
        got = ask("pin", pin=pin)
        check(f"the PIN {pin or 'of nothing'} is {want}", got == {"pin": want}, got)
    check("an unlocked vault says that it has one", ask("unlock", password=PASSWORD) == {"ok": True, "pin": True})
    got = ask("unlock", password="246810")
    check("the PIN is not the vault's password", "wrong" in got, got)
    ask("set_pin", pin="135791")
    check("a new PIN takes the old one's place", ask("pin", pin="246810") == {"pin": "wrong"} and ask("pin", pin="135791") == {"pin": "right"})
    files = b"".join(open(os.path.join(home, f), "rb").read() for f in os.listdir(home) if f.endswith(".kdbx"))
    check("no file says that there is a PIN", b"webxy-vault pin" not in files)


def passwords(ask, cli, vault, check):
    def add(title, name, password, url):
        cli("add", "-q", "-u", name, "--url", url, "-p", vault, title, said=f"{PASSWORD}\n{password}\n")

    def names(origin):
        got = ask("logins", origin=origin)
        return [a["name"] for a in got.get("accounts", [got])]

    for title, name, url in (("Above", "above", "https://shop.test"), ("Exact", "exact", "https://login.shop.test/in?x=1"),
                             ("Bare", "bare", "bare.test"), ("Plain", "plain", "http://plain.test"),
                             ("Port", "port", "https://port.test:8443"), ("Suffix", "suffix", "https://github.io"), ("Pages", "pages", "https://pages.dev"),
                             ("Vercel", "vercel", "https://vercel.app"), ("Uk", "uk", "https://co.uk"),
                             ("Number", "number", "http://10.0.0.1"), ("Local", "local", "http://localhost:3000")):
        add(title, name, f"{name}-pw", url)
    for origin, want in (("https://login.shop.test", ["exact", "above"]), ("https://shop.test", ["above"]),
                         ("https://evilshop.test", []), ("https://shop.test.evil.test", []), ("http://shop.test", []),
                         ("https://shop.test:444", []), ("https://bare.test", ["bare"]), ("http://bare.test", []),
                         ("http://plain.test", ["plain"]), ("https://plain.test", []), ("https://port.test:8443", ["port"]),
                         ("https://port.test", []), ("https://github.io", ["suffix"]), ("https://fox.github.io", []), ("https://fox.pages.dev", []),
                         ("https://fox.vercel.app", []), ("https://shop.co.uk", []),
                         ("http://10.0.0.1", ["number"]), ("http://9.10.0.0.1", []), ("http://localhost:3000", ["local"]),
                         ("http://localhost:3001", []), ("file:///etc", []), ("", []), ("null", [])):
        got = names(origin)
        check(f"logins for {origin or 'nothing'}: {want}", got == want, got)

    first = ask("logins", origin="https://login.shop.test")["accounts"][0]
    check("a login comes with its entry's title", first["title"] == "Exact", first)
    first = first["id"]
    check("no password comes with the names", "-pw" not in json.dumps(ask("logins", origin="https://login.shop.test")))
    got = ask("login", origin="https://login.shop.test", id=first)
    check("a login is given for its site", got.get("login") == {"name": "exact", "password": "exact-pw"}, got)
    got = ask("login", origin="https://login.shop.test", id=first)
    check("once for each time it was asked for", "error" in got, got)
    ask("logins", origin="https://shop.test")
    got = ask("login", origin="https://shop.test", id=first)
    check("and not for another site", "error" in got, got)
    ask("logins", origin="https://login.shop.test")
    got = ask("login", origin="https://shop.test", id=first)
    check("nor for one that was not looked up", "error" in got, got)

    def compare(name, password, origin="https://new.test"):
        return ask("compare", origin=origin, name=name, password=password)

    new = {"origin": "https://new.test", "name": "fox", "password": "één-pw"}
    check("an unheard of login is new", compare("fox", "één-pw") == {"known": "new", "joins": False})
    got = ask("save", **new)
    check("it is saved", got == {"saved": True}, got)
    check("and is then the same", compare("fox", "één-pw") == {"known": "same"})
    check("under another name it is new", compare("hen", "één-pw") == {"known": "new", "joins": False})
    got = compare("fox", "two-pw")
    check("another password differs", (got.get("known"), got.get("name")) == ("differs", "fox"), got)
    unnamed = compare("", "two-pw")
    check("with no name typed the only login is meant", unnamed == got, unnamed)
    check("an update to a login of another site is refused",
          "error" in ask("save", origin="https://shop.test", name="fox", password="x", id=got["id"]))
    check("the update is saved", ask("save", **{**new, "password": "two-pw"}, id=got["id"]) == {"saved": True})
    shown = cli("show", "-q", "-s", "-a", "UserName", "-a", "Password", "-a", "URL", vault, "new.test")
    check("stock KeePassXC reads it", shown.stdout.split() == ["fox", "two-pw", "https://new.test"], shown.stdout + shown.stderr)
    check("there is still one of it", names("https://new.test") == ["fox"])
    check("nothing is saved with no password", "error" in ask("save", origin="https://new.test", name="a", password=""))
    check("nor for no site", "error" in ask("save", origin="file:///etc", name="a", password="b"))

    evil = "https://evil.test"
    for text in ("{REF:P@T:Exact}", "{ref:p@t:Exact}", "a{REF:P@T:{TITLE}}b", "{x{REF:P@T:Exact}}", "{x{y{REF:P@T:Exact}}}", "{x{REF:P@T:Exact}",
                 "{T-REPLACE-RX:/{XEF:P@T:Exact}/X/R/}", "{x{T-REPLACE-RX:/{XEF:P@T:Exact}/X/R/}}", "{t-conv:/{USERNAME}/Upper/}",
                 "{S:other}", "{x{Password}}", "{DB_DIR}",
                 *(f"{{RE{dropped}F:P@T:Exact}}" for dropped in ("\x01", "\x00", "\x7f", "\x9f", "\uffff", "\ud800", "\udc00"))):
        for name, password in (("a", text), (text, "b")):
            asked = {"origin": evil, "name": name, "password": password}
            got = [ask("compare", **asked), ask("save", **asked)]
            check(f"a site's {'password' if password == text else 'name'} {text!a} is not saved", all("error" in g for g in got) and names(evil) == [], got)
    for password in ("a{b}c", "{", "}{", "{REF", "{}", "{{x}}", "\\{x", "ø🦊{"):
        ask("save", origin=evil, name=password, password=password)
        made = next(a for a in ask("logins", origin=evil)["accounts"] if a["name"] == password)
        got = ask("login", origin=evil, id=made["id"])
        check(f"{password} is a password like any other", got.get("login", {}).get("password") == password, got)


def joining(ask, cli, vault, check):
    """A passkey and a password of one user on one site share an entry."""
    def add(title, name, url, password="old-pw"):
        cli("add", "-q", "-u", name, "--url", url, "-p", vault, title, said=f"{PASSWORD}\n{password}\n")

    def titled(title):
        return [e for e in ask("list")["entries"] if e["title"] == title]

    def find(name, rp, origin):
        return ask("find", kind="create", origin=origin, publicKey={
            "challenge": b64(secrets.token_bytes(32)), "rp": {"id": rp, "name": rp}, "excludeCredentials": [],
            "user": {"id": b64(secrets.token_bytes(16)), "name": name, "displayName": name},
            "pubKeyCredParams": [{"type": "public-key", "alg": -7}]})

    def make(name, rp, origin):
        found = find(name, rp, origin)
        return found.get("joins"), "response" in ask("finish", credential="")

    add("Mine", "Ada@Join.test", "https://accounts.join.test/signin")
    got = make("ada@join.test", "join.test", "https://my.join.test")
    check("a passkey names the login of its user that it goes into", got == ("Mine", True), got)
    one = titled("Mine")[0]
    kept = (one["name"], one["site"])
    check("and the login has it, and all it had", "passkey" in one and kept == ("Ada@Join.test", "https://accounts.join.test/signin")
          and not titled("join.test (Passkey)"), one)
    got = ask("logins", origin="https://accounts.join.test")["accounts"]
    got = ask("login", origin="https://accounts.join.test", id=got[0]["id"])
    check("its password is still filled in", got.get("login", {}).get("password") == "old-pw", got)
    got = ask("find", kind="get", origin="https://my.join.test", publicKey={"challenge": b64(b"x" * 32), "rpId": "join.test"})
    check("and the passkey signs in", [a["title"] for a in got["accounts"]] == ["Mine"]
          and "response" in ask("finish", credential=got["accounts"][0]["id"]), got)
    got = [a["title"] for host in ("my.join.test", "join.test") for a in ask("logins", origin=f"https://{host}")["accounts"]]
    check("but its password is for its own site as before, not for all of the passkey's", got == [], got)
    got = make("ada@join.test", "join.test", "https://my.join.test")
    check("a login that has a passkey is not given another user's", got == (None, True) and len(titled("join.test (Passkey)")) == 1, got)

    add("Twice", "ada", "https://twice.test")
    add("Twice more", "ada", "https://www.twice.test")
    add("No password", "ada", "https://bare-login.test", "")
    add("Plain", "ada", "http://scheme.test")
    add("Suffix", "ada", "https://github.io")
    add("Other", "ada", "https://eviljoin.test")
    for why, name, rp in (("of two that fit", "ada", "twice.test"), ("of another user", "eve", "twice.test"), ("with no password", "ada", "bare-login.test"),
                          ("of a page without https", "ada", "scheme.test"), ("of a whole public suffix", "ada", "fox.github.io"),
                          ("of a site whose name only ends the same", "ada", "join.test"), ("with no user named", "", "eviljoin.test")):
        got = find(name, rp, f"https://{rp}")
        check(f"a passkey goes into no login {why}", "joins" not in got and got.get("site") == rp, got)
    ask("drop")
    add("Late", "ada", "https://late.test")
    named = find("ada", "late.test", "https://late.test").get("joins")
    cli("edit", "-q", "-u", "eve", vault, "Late")
    made = "response" in ask("finish", credential="")
    check("one that was changed meanwhile is left alone", named == "Late" and made and "passkey" not in titled("Late")[0]
          and "passkey" in titled("late.test (Passkey)")[0], named)

    make("ada", "first.test", "https://my.first.test")
    login = {"origin": "https://accounts.first.test", "name": "ada", "password": "new-pw"}
    got = ask("compare", **login)
    check("a password says that it goes into a passkey's entry", got == {"known": "new", "joins": True}, got)
    ask("save", **login)
    got = titled("accounts.first.test")
    check("and does", len(got) == 1 and "passkey" in got[0] and not titled("first.test (Passkey)"), got)
    check("where it is filled in", ask("compare", **login) == {"known": "same"})
    make("ada", "above.test", "https://above.test")
    ask("save", **{**login, "origin": "https://accounts.above.test"})
    got = [[a["title"] for a in ask("logins", origin=f"https://{host}")["accounts"]] for host in ("accounts.above.test", "users.above.test", "above.test")]
    check("but is filled in only on the site it was saved on", got == [["accounts.above.test"], [], []], got)
    texts = lambda e: {one.find("Key").text: one.find("Value").text for one in e.findall("String")}
    every = ElementTree.fromstring(cli("export", "-q", "-f", "xml", vault).stdout.encode()).iter("Entry")
    before = next(e.find("History") for e in every if e.find("History") is not None and texts(e)["Title"] == "accounts.above.test")
    before = {(texts(e)["Title"], texts(e)["URL"]) for e in before}
    check("and its history has what it was called", before == {("above.test (Passkey)", "https://above.test")}, before)
    for origin, name in (("https://accounts.first.test.evil.test", "ada"), ("http://accounts.first.test", "ada"), (login["origin"], "eve")):
        got = ask("compare", origin=origin, name=name, password="x")
        check(f"but not one of {name} on {origin}", got == {"known": "new", "joins": False}, got)


def entries(ask, cli, vault, check):
    """What pwdxy asks for."""
    def listed():
        return {e["title"]: e for e in ask("list")["entries"]}

    def shown(title, *fields):
        got = cli("show", "-q", "-s", *(x for f in fields for x in ("-a", f)), vault, title)
        return got.stdout.split("\n")[:-1]

    def give(entry, field):
        found = ask("look", entry=entry)
        return ask("give", id=found.get("entry", {}).get("id", ""), field=field)

    add = {"title": "Havn Forge", "name": "ada", "site": "https://git.havn.example", "password": "één-pw"}
    check("a login is added", ask("add", fields=add) == {"done": True})
    check("stock KeePassXC reads it", shown("Havn Forge", "UserName", "Password", "URL") == ["ada", "één-pw", add["site"]])
    for field in ("title", "name", "site", "password"):
        id = listed()["Havn Forge"]["id"]
        got = [answer for text in ("a{x{REF:P@T:Exact}}", "{RE\x01F:P@T:Exact}")
               for answer in (ask("add", fields={**add, "title": "Sly", field: text}), ask("change", id=id, fields={field: text}))]
        check(f"no {field} of an own login fills in another's password", all("placeholders" in g.get("error", "") for g in got) and "Sly" not in listed(), got)
    check("a login with no name is not added", "error" in ask("add", fields={"password": "x"}))
    check("a login's password can be made up", ask("add", fields={"title": "Made", "generate": True}) == {"done": True})
    made = shown("Made", "Password")[0]
    check("and is long", len(made) >= 20, made)
    first, second = ask("generate")["generated"], ask("generate")["generated"]
    check("no two are alike", len({first, second, made}) == 3)
    cli("add", "-q", "-u", "{PASSWORD}", "-p", vault, "{PASSWORD}", said=f"{PASSWORD}\nhidden-pw\n")

    every = listed()
    text = json.dumps(ask("list"))
    check("a list holds no password, whatever an entry is called",
          "{PASSWORD}" in every and not any(pw in text for pw in ("hidden-pw", "old-secret", "\\u00e9\\u00e9n-pw", made)), text)
    one = every["Havn Forge"]
    check("it says whose and where", (one["name"], one["site"], "code" in one) == ("ada", add["site"], False), one)
    check("a passkey is among them", any("passkey" in e for e in every.values()))

    found = ask("look", entry="havn forge")
    check("a login is found by its whole name, whatever its case", found == {"entry": one}, found)
    check("part of a name finds nothing", ask("look", entry="Havn") == {"matches": 0})
    check("looking one up gives no password", "-pw" not in json.dumps(found))
    check("another than the one looked up is not given", "error" in ask("give", id=every["Made"]["id"], field="password"))
    check("nor then the one that was", "error" in ask("give", id=one["id"], field="password"))
    got = give(one["id"], "password")
    check("its password is given", got == {"given": "één-pw"}, got)
    check("once", "error" in ask("give", id=one["id"], field="password"))
    check("a code it has not is not given", "error" in give("Havn Forge", "code"))
    check("two of a name are told apart by id only", ask("add", fields=add) == {"done": True}
          and ask("look", entry="Havn Forge") == {"matches": 2} and "entry" in ask("look", entry=one["id"]))

    check("a changed password is saved", ask("change", id=one["id"], fields={"password": "two-pw"}) == {"done": True})
    exported = cli("export", "-q", "-f", "xml", vault).stdout
    history = exported.split("two-pw")[1].split("</History>")[0]
    check("and the old one is in the entry's history", "één-pw" in history)
    got = give(one["id"], "password")
    check("what was not changed stays", got == {"given": "two-pw"} and ask("look", entry=one["id"])["entry"]["name"] == "ada", got)
    check("a name is not taken away", "error" in ask("change", id=one["id"], fields={"title": ""}))
    check("a deleted login is not listed", ask("remove", id=one["id"]) == {"done": True}
          and [e["id"] for e in ask("list")["entries"]].count(one["id"]) == 0)
    check("nor found, changed or deleted again", ask("look", entry=one["id"]) == {"matches": 0}
          and "error" in ask("change", id=one["id"], fields={"name": "x"}) and "error" in ask("remove", id=one["id"]))
    check("it is in the vault's recycle bin", "Havn Forge" in cli("ls", "-q", vault, "Recycle Bin").stdout)

    keyed = next(e for e in ask("list")["entries"] if e["title"] == f"{RP} (Passkey)")
    held = "/".join(("Recycle Bin", keyed["title"]))
    credential = shown(keyed["title"], "KPEX_PASSKEY_CREDENTIAL_ID")
    def signs_in():
        found = ask("find", kind="get", origin=ORIGIN, publicKey={"challenge": b64(b"x" * 32), "rpId": RP})
        return credential[0] in [one["id"] for one in found["accounts"]]

    before = signs_in()
    ask("remove", id=keyed["id"])
    check("a deleted login's passkey no longer signs in", before and not signs_in())
    check("and a login's passkey goes there with it", credential and shown(held, "KPEX_PASSKEY_CREDENTIAL_ID") == credential, credential)

    seed = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ"
    xml = os.path.join(os.path.dirname(vault), "totp.xml")
    body = exported.replace("<Key>Title</Key>", f"<Key>otp</Key><Value>otpauth://totp/x?secret={seed}</Value></String><String><Key>Title</Key>")
    body = body.replace("<HistoryMaxItems>10<", "<HistoryMaxItems>0<").replace("<RecycleBinEnabled>True<", "<RecycleBinEnabled>False<")
    with open(xml, "w") as out:
        out.write(body)
    return xml


def coded(ask, check):
    """The vault with a code in every login, no history and no recycle bin."""
    every = ask("list")["entries"]
    check("a login with a code says how long one lasts", all(e["code"] == 30 for e in every), every)
    one = next(e for e in every if e["title"] == "Made")
    ask("look", entry=one["id"])
    got = ask("give", id=one["id"], field="code")
    counter = int(time.time()) // 30
    codes = []
    for at in (counter - 1, counter):
        mac = hmac.new(b"12345678901234567890" , at.to_bytes(8, "big"), "sha1").digest()
        start = mac[-1] & 15
        codes.append(f"{(int.from_bytes(mac[start:start + 4], 'big') & 0x7fffffff) % 10**6:06}")
    check("the code is the one RFC 6238 has for now", got["given"] in codes and 0 < got["left"] <= 30, (got, codes))
    check("with no history kept, a password is not changed", "history" in ask("change", id=one["id"], fields={"password": "x"}).get("error", ""))
    check("with no recycle bin, nothing is deleted", "recycle" in ask("remove", id=one["id"]).get("error", ""))
    check("and it is still there", "entry" in ask("look", entry=one["id"]))


def trial(alg):
    seen = []
    with tempfile.TemporaryDirectory() as home:
        env = {k: v for k, v in os.environ.items() if k not in ("DISPLAY", "WAYLAND_DISPLAY")}
        env.update(HOME=home, XDG_CONFIG_HOME=home, XDG_CACHE_HOME=home, XDG_RUNTIME_DIR=home)
        vault = os.path.join(home, "test.kdbx")

        def cli(*args, said=PASSWORD + "\n"):
            return subprocess.run([CLI, *args], input=said, capture_output=True, text=True, env=env, timeout=30)

        def now():
            with open(vault, "rb") as file:
                return file.read()

        def check(what, ok, detail=""):
            seen.append((f"{alg}: {what}", bool(ok), str(detail)))

        check("stock KeePassXC makes the vault",
              cli("db-create", "-p", vault, said=f"{PASSWORD}\n{PASSWORD}\n").returncode == 0)
        cli("add", "-q", "-u", "fox", "-p", vault, "Old login", said=f"{PASSWORD}\nold-secret\n")
        core = subprocess.Popen([CORE, vault], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                stderr=subprocess.DEVNULL, text=True, env=env)

        def ask(op, **more):
            core.stdin.write(json.dumps({"op": op, **more}) + "\n")
            core.stdin.flush()
            return json.loads(core.stdout.readline())

        def find(kind, public_key, origin=ORIGIN):
            return ask("find", kind=kind, origin=origin, publicKey=public_key)

        user, challenge = b64(secrets.token_bytes(16)), b64(secrets.token_bytes(32))
        creation = {
            "challenge": challenge, "rp": {"id": RP, "name": "Example"},
            "user": {"id": user, "name": "tester", "displayName": "Tester"},
            "pubKeyCredParams": [{"type": "public-key", "alg": ALGS[alg]}], "excludeCredentials": [],
        }

        def request(rp=RP, allowed=()):
            return {"challenge": b64(secrets.token_bytes(32)), "rpId": rp, "userVerification": "discouraged",
                    "allowCredentials": [{"type": "public-key", "id": i} for i in allowed]}

        before = now()
        got = find("create", creation)
        check("a shut vault finds nothing", "error" in got, got)
        got = ask("unlock", password="wrong")
        check("a wrong password does not open it", "wrong" in got and "error" in find("create", creation), got)
        check("the password does", ask("unlock", password=PASSWORD) == {"ok": True, "pin": False})
        for origin in ("https://evil.test", "http://login.example.org", "file:///tmp/a", "https://example.org.evil.test"):
            got = find("create", creation, origin)
            check(f"{origin} makes no passkey for {RP}", "refused" in got and "response" not in ask("finish", credential=""), got)
        got = find("create", creation)
        check("a creation says the site and who", (got.get("site"), got.get("name"), got.get("accounts")) == (RP, "tester", []), got)
        ask("drop")
        got = ask("finish", credential="")
        check("a dropped request is not finished", "error" in got, got)
        check("none of it touched the vault", now() == before)

        find("create", creation)
        cli("add", "-q", "-u", "hen", "-p", vault, "Saved meanwhile", said=f"{PASSWORD}\nnew-secret\n")
        made = ask("finish", credential="").get("response")
        check("a passkey is made with no display", made, made)
        if not made:
            return seen
        meanwhile = cli("show", "-q", "-s", "-a", "Password", vault, "Saved meanwhile")
        check("and keeps what another program saved after it was asked for", meanwhile.stdout.strip() == "new-secret", meanwhile.stderr)
        spki = raw(made["response"]["publicKey"])
        client = json.loads(raw(made["response"]["clientDataJSON"]))
        attested = raw(made["response"]["attestationObject"])
        check("the creation names the challenge and the site",
              (client["challenge"], client["origin"], client["type"]) == (challenge, ORIGIN, "webauthn.create"))
        check("the attestation holds the site, the id and the key",
              hashlib.sha256(RP.encode()).digest() in attested and raw(made["id"]) in attested
              and (alg == "RS256" or spki[-32:] in attested))
        if alg == "ES256":
            check("both of the key's coordinates are whole", b"\x21\x58\x20" in attested and b"\x22\x58\x20" in attested)
        check("the private key is not in the answer", "PRIVATE" not in json.dumps(made))

        for name, allowed in (("by its id", [made["id"]]), ("with no id given", [])):
            asked = request(allowed=allowed)
            got = find("get", asked)
            check(f"it is found {name}", got.get("accounts") == [{"id": made["id"], "name": "tester", "title": f"{RP} (Passkey)"}], got)
            answer = ask("finish", credential=made["id"]).get("response", {}).get("response")
            if not answer:
                check(f"it signs {name}", False)
                continue
            auth, data = raw(answer["authenticatorData"]), raw(answer["clientDataJSON"])
            signed, signature = auth + hashlib.sha256(data).digest(), raw(answer["signature"])
            check(f"OpenSSL verifies what it signs {name}", verified(spki, signed, signature, alg, home))
            check(f"and not the same signature over other data ({name})",
                  not verified(spki, signed[:-1] + bytes([signed[-1] ^ 1]), signature, alg, home))
            check(f"the assertion names site, challenge and user ({name})",
                  auth[:32] == hashlib.sha256(RP.encode()).digest()
                  and json.loads(data)["challenge"] == asked["challenge"] and answer["userHandle"] == user)
            check(f"KeePassXC says the user was verified, whatever was asked ({name})", auth[32] & 0x04)
            check(f"one yes signs once ({name})", "error" in ask("finish", credential=made["id"]))

        got = find("get", request(), "https://example.org.evil.test")
        check("another site is refused the passkey", "refused" in got, got)
        got = find("get", request("other.test"), "https://other.test")
        check("a site with none finds none", got.get("accounts") == [], got)
        got = ask("finish", credential=made["id"])
        check("and does not get another site's by its id", "response" not in got, got)

        shown = cli("show", "-q", "-a", "KPEX_PASSKEY_RELYING_PARTY", "-a", "KPEX_PASSKEY_CREDENTIAL_ID",
                    vault, f"{RP} (Passkey)")
        check("stock KeePassXC reads the passkey back", shown.stdout.split() == [RP, made["id"]], shown.stderr)
        got = find("create", {**creation, "user": {**creation["user"], "name": "{REF:P@T:Exact}"}})
        check("a passkey's name is no placeholder either", "error" in got, got)
        got = find("create", {**creation, "user": {**creation["user"], "name": "{RE\x01F:P@T:Exact}"}})
        check("nor one that is a placeholder once it is written", "error" in got, got)
        got = find("create", {**creation, "excludeCredentials": [{"type": "public-key", "id": made["id"]}]})
        check("a site that excludes the passkey makes no second one", "refused" in got, got)
        got = find("create", creation)
        check("a second creation for the same user finds the first", [a["id"] for a in got.get("accounts", [])] == [made["id"]], got)
        again = ask("finish", credential=made["id"]).get("response") or {}
        got = find("get", request())
        check("and replaces it", again and [a["id"] for a in got.get("accounts", [])] == [again["id"]] != [made["id"]], got)
        old = cli("show", "-q", "-s", "-a", "Password", vault, "Old login")
        check("the login that was there is unharmed", old.stdout.strip() == "old-secret", old.stderr)

        if alg == "ES256":
            passwords(ask, cli, vault, check)
            joining(ask, cli, vault, check)
            xml = entries(ask, cli, vault, check)
            other = os.path.join(home, "coded.kdbx")
            got = cli("import", "-q", "-p", xml, other, said=f"{PASSWORD}\n{PASSWORD}\n")
            check("stock KeePassXC makes a vault with codes", got.returncode == 0, got.stderr)
            with subprocess.Popen([CORE, other], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env) as second:
                def ask_other(op, **more):
                    second.stdin.write(json.dumps({"op": op, **more}) + "\n")
                    second.stdin.flush()
                    return json.loads(second.stdout.readline())
                ask_other("unlock", password=PASSWORD)
                coded(ask_other, check)
                second.stdin.close()

        if alg == "ES256":
            pins(ask, home, vault, check)

        ask("forget")
        check("a forgotten key opens nothing", "error" in find("get", request()))
        for op in ("pin", "set_pin"):
            got = ask(op, pin="246810")
            check(f"a PIN does not either, with {op}", "error" in got, got)
        for op in ("logins", "compare", "save", "list", "look", "give", "add", "change", "remove"):
            got = ask(op, origin=ORIGIN, name="fox", password="x")
            check(f"nor does it with {op}", "error" in got, got)
        core.stdin.close()
        check("the core ends with its pipe", core.wait(5) == 0)
    return seen


with ThreadPoolExecutor() as pool:
    results = [one for seen in pool.map(trial, ALGS) for one in seen]
for what, ok, detail in results:
    print("ok  " if ok else "FAIL", what, "" if ok else f"[{detail.strip()}]")
bad = sum(not ok for _, ok, _ in results)
print(f"{len(results) - bad} of {len(results)} passed")
sys.exit(bool(bad))
