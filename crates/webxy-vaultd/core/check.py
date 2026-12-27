#!/usr/bin/env python3
"""check.py WEBXY_VAULT_CORE KEEPASSXC_CLI: tries the core on vaults made for it."""
import base64, hashlib, json, os, secrets, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor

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
        check("the password does", ask("unlock", password=PASSWORD) == {"ok": True})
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
        check("the private key is not in the answer", "PRIVATE" not in json.dumps(made))

        for name, allowed in (("by its id", [made["id"]]), ("with no id given", [])):
            asked = request(allowed=allowed)
            got = find("get", asked)
            check(f"it is found {name}", got.get("accounts") == [{"id": made["id"], "name": "tester"}], got)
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
        got = find("create", {**creation, "excludeCredentials": [{"type": "public-key", "id": made["id"]}]})
        check("a site that excludes the passkey makes no second one", "refused" in got, got)
        got = find("create", creation)
        check("a second creation for the same user finds the first", [a["id"] for a in got.get("accounts", [])] == [made["id"]], got)
        again = ask("finish", credential=made["id"]).get("response") or {}
        got = find("get", request())
        check("and replaces it", again and [a["id"] for a in got.get("accounts", [])] == [again["id"]] != [made["id"]], got)
        old = cli("show", "-q", "-s", "-a", "Password", vault, "Old login")
        check("the login that was there is unharmed", old.stdout.strip() == "old-secret", old.stderr)

        ask("forget")
        check("a forgotten key opens nothing", "error" in find("get", request()))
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
