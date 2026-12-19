# termxy

A terminal for [Rex](https://superlogical.com/rex) sessions in
[springchick](https://code.bas.es/marcus/springchick). One process draws every
Rex terminal window, talks to the Rex server directly, and uses Ghostty's
terminal core (libghostty-vt).

It replaces the `ghostty` and `sc-rex-attach` pair that springchick starts for
each Rex terminal today.

**Status:** it works by hand and over springchick's socket, and is not yet in daily
use. See [SPEC.md](SPEC.md) for what is meant to be there.

## Trying it

From the top of the springchick repo:

    nix develop
    cargo run -p termxy -- show BLOCK     # opens a window on a block; `rex ls` lists them
    cargo run -p termxy -- dump BLOCK     # prints a block's saved screen
    cargo run -p termxy         # waits for springchick's list

termxy links `libghostty-vt.so`, which the dev shell provides. Outside it, anything
that builds the whole workspace (`cargo build`, `cargo test --workspace`) needs that
library too; `-p` builds of the other crates don't.

A block belongs to one client at a time: a window opened by hand takes it from the one
that shows it now.

## Testing

    cargo test -p termxy
    crates/termxy/tests/dump.sh               # saved screens against what Rex says is in them
    crates/termxy/tests/window.sh             # real windows on a headless desktop
    crates/termxy/tests/springchick.sh DIR    # under the springchick built in DIR, sealed off from the live session

Both scripts start a Rex server of their own.

GPL-2.0-only, like the rest of springchick.
