# Web blocks

Two prototypes live on `feat/web-block`.

1. **Webxy, a browser whose profile lives on a server**: the spec at
   <https://claude.ai/artifact/9ronnwWTA4eTbncFu7fVeq>. `webxy-proxy` and
   `webxy`, below.
2. **A terminal block's server opened as web**, from the platform overview:
   LibreWolf on a Rex forward. The rest of this page, from "A block's server".

## Webxy: a browser whose profile lives on a server

Nothing drawn crosses between machines. The server fetches, keeps the
cookies and, between windows, what sites store in the browser; each machine
runs the engine and draws the page.

- `webxy-proxy` runs where the profile lives. It answers HTTPS with a
  private authority made on first run, adds the profile's cookies to each
  request and keeps the ones that come back, in SQLite under
  `~/.local/state/webxy`. A cookie marked `HttpOnly` never
  reaches a client. The others are what a page's scripts may read, so a
  client is given them, and what its scripts set is kept.
- `webxy [ADDRESS]` is the window: WebKitGTK with no stored cookies,
  an address field (an address, or a search), back, forward and reload. It
  asks the proxy for its authority at `http://webxy.proxy/ca.pem` and
  trusts only that.
- What sites store in the engine (localStorage, IndexedDB, service workers)
  is the engine's data folder. The window takes it from the proxy when it
  opens, unpacks it under `$XDG_RUNTIME_DIR/webxy`, and sends it back
  and removes it when it closes. The proxy keeps it packed under
  `storage/PROFILE` in its state folder.

```bash
webxy example.com                          # the profile is this machine's
ssh -N -L 7298:127.0.0.1:7298 SERVER &     # from another machine
webxy example.com
```

With no `--proxy` and no `$WEBXY_PROXY`, `webxy` uses `127.0.0.1:7298` and,
if nothing answers there, starts `webxy-proxy` itself and leaves it running
(its messages go to `$XDG_RUNTIME_DIR/webxy/proxy.log`). So on one machine
it is a browser like any other, and the same profile is there for another
machine that forwards the port.

Log in on one machine, open the site on the other, and it is logged in.

Anyone who reaches the proxy is logged in as its owner on every site, and it
asks for nothing, so it listens on `127.0.0.1` unless told otherwise
(`--listen`). `--profile NAME` keeps a separate set of cookies and storage.

One window has the storage at a time. A second window says who has it and
runs without: what sites store in it is not kept. `webxy --take` takes
the storage from a window elsewhere, and what that window stored since it
opened is then refused when it closes. A window that says nothing for 90
seconds (a crash, a closed lid) has lost its hold. Cookies are not part of
this: every window has them at once.

The storage goes back only when the window closes, so a crash or a lost
connection loses what was stored since it opened. `webxy` is two
processes for this: the one that was started puts the storage back after
the one with the window, and the engine under it, have ended.

Not there yet:

- Site storage is whole-folder and one window at a time (the spec's step
  4). It is WebKit's own layout, so another engine could not read it, and it
  travels whole and unpacked into memory each time.
- Open tabs and history are not kept on the server; one window is one page.
- The window is an app of its own, not yet a block in a session (step 5).
- The trust rests on `NIX_SSL_CERT_FILE`, which nixpkgs' GnuTLS reads.
- No sound or video: the package brings no GStreamer plugins.

## A block's server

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
