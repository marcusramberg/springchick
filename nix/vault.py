RUN = "/run/user/1000"
AGENT = "systemctl --user -M tester@.host {} webxy-vaultd.service"
WINDOW = "pgrep -f 'pwdxy-windo[w] --connected'"
VAULT = "/home/tester/Passwords.kdbx"
VAULT_PASSWORD = "throwaway"


def keepassxc(node: BaseMachine, verb: str, vault: str, more: str = "", said: str = "") -> None:
    line = f"printf '{VAULT_PASSWORD}\\n{said}' | keepassxc-cli {verb} -q {more} {vault}"
    node.succeed(f"runuser -l tester -c {shlex.quote(line)}")


def new_vault(node: BaseMachine, vault: str) -> None:
    keepassxc(node, "db-create", vault, "-p", f"{VAULT_PASSWORD}\\n")


def new_login(node: BaseMachine, vault: str, name: str, page: str) -> None:
    """One whose site is that page."""
    more = f"-u fox --url {SITE}/{page}.html -p"
    keepassxc(node, "add", f"{vault} {name}", more, "redden\\n")


def give_password() -> None:
    """In the drawer that asks for it."""
    # Nothing says when a drawer is up.
    time.sleep(3)
    for key in [*VAULT_PASSWORD, "Return"]:
        desktop(f"key {key}")


def open_vault() -> None:
    """In the Passwords window, which has the drawer ask for the password."""
    desktop("key Return")
    give_password()
    wait("the vault is open", lambda: "Bank" in tester("timeout 5 pwdxy list || true"))


def open_site(page: str) -> None:
    """Of the login that is selected."""
    focus("Passwords")
    opened(page, lambda: desktop("key o"))
    stays(["Passwords", page])
    assert front() == page, front()
    close(page)
    stays(["Passwords"])
