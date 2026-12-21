# Web blocks

A terminal block whose program listens on a TCP port can be opened as web:
its server shown in a browser window of its own, in a column, under a band
of the shell's with back and forward. A prototype; `feat/web-block`.

## What happens

1. `rex forward open --url-only --session SESSION BLOCK` carries a free port
   on `127.0.0.1` to the block's server and prints its URL. Rex keeps the
   tunnel as a block in the session. With several ports the port is named
   instead of the block.
2. LibreWolf starts on that URL, one process per block, on a profile of its
   own under `~/.local/state/springchick/web/<block uuid>`. The profile hides
   the browser's tabs and toolbar (`user.js`, `chrome/userChrome.css`).
3. The launch is an app launch named `web-<block uuid>`, in a scope of its
   own, so its window is the block's. The window is never given the whole
   screen.
4. A 28 px band over the window holds back, forward and the page's title. A
   press focuses the window and sends it Alt+Left or Alt+Right.

Closing the window stops the forward and nothing else: the terminal block
and its server run on. A forward that ends on its own leaves the window
open, without its band. Every forward ends with the compositor.

The pure half is `crates/sc-web` (which forward, the browser's command and
profile, the band's layout and keys, what is open). The ports a block
listens on come from the Rex watch (`sc-rex`, `watch.rs` and `ports.rs`).
The wiring is `crates/sc-compositor/src/web.rs` and `web_draw.rs`.

## Trying it

The band is drawn beside columns only, so use an output wide enough for
them. Nested:

```bash
nix develop --command bash -c 'cargo build -p sc-compositor'
SPRINGCHICK_WINIT_SIZE=1920x1080 .claude/skills/run-springchick/driver.sh up
export SPRINGCHICK_IPC_SOCK=/tmp/sc-driver/debug.sock
```

In a Rex terminal block, note the block and start a server:

```bash
echo $REX_BLOCK
python3 -m http.server 8000 --bind 127.0.0.1
```

Then, with `springchick` being `target/debug/springchick`:

```bash
springchick web block:…         # open it; asked again, focuses its window
springchick web block:… 8000    # one port of several
springchick web                 # what is open: BLOCK STAGE WINDOW URL
springchick run close-app       # close the focused window; the forward stops
rex forward ls -A               # the tunnels Rex holds
```

Or in the omnibar: type `as web`. Each listening block of an attached
session has a row `open as web: TITLE`, with its port and session.

The block must be in a session the shell has attached, or one its last
search found.

## Not there yet

- No band outside columns: on a phone the window opens bare.
- The forward listens on `127.0.0.1`, which anything on the machine can
  reach. Tighter: `rex forward new -L /path.sock:…` and a browser that talks
  to a Unix socket.
- The browser is `librewolf` from `PATH`, with no option to change it.
- A second window of the same browser (Ctrl+N) is not the block's.
