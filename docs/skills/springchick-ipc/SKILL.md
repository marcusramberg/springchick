---
name: springchick-ipc
description: Drive or inspect a running springchick compositor over its control socket with `springchick <command>` (or `springchick ipc <verb>`, or the `springchick mcp` tools) - synthetic taps, swipes and keys, launching apps, built-in actions, config reload, and queries (layers, busy, home, layout, rotation, shortcuts, record). Use when asked to tap/swipe/press something in springchick, script a gesture in a VM check, find out why the frame loop won't idle, see what layer surfaces are composited, or poke a session on the phone over ssh. Starting a compositor is the run-springchick skill.
---

`springchick <command> [args]` sends one line to the compositor and prints the
one-line reply. Exit 0 on `ok…`, 1 on `err…` or no socket, 2 on a command line
it can't take. `springchick --help` lists the commands and `springchick tap
--help` one's arguments; they are checked before anything is sent, and a path
is made absolute. `springchick ipc <verb> [args]` sends the same line unchecked
(every older script spells it that way, and `launch`/`action` are only verbs
there). The commands are a table, `crates/sc-cli/src/commands.rs`; parser and
dispatch are `crates/sc-compositor/src/debug_input.rs` (the source of truth
when this file and the code disagree).

`springchick mcp` serves the table as MCP tools on stdio, arguments by their
lower-case names (`tap {x, y}`, `open {app, new}`). Its `screenshot` with no
`path` returns the image.

## Reaching the socket

Default `$XDG_RUNTIME_DIR/springchick-ipc.sock`; `SPRINGCHICK_IPC_SOCK` overrides.

| Where | How |
|---|---|
| Nested (`driver.sh`) | `driver.sh send "tap X Y"`, or `SPRINGCHICK_IPC_SOCK=/tmp/sc-driver/debug.sock target/debug/springchick ipc …` |
| VM check (root in the test driver) | `machine.succeed("SPRINGCHICK_IPC_SOCK=/run/user/1000/springchick-ipc.sock springchick ipc …")` |
| Phone | `ssh dmsmobile springchick ipc …` (the login shell there is fish) |

## Rules that bite

- Coordinates are **physical output pixels** (the `out=WxH` that `layers`
  prints), not logical. Out of bounds answers `err range`.
- One command is in flight at a time, and the reply comes when it has
  *finished*: a 500 ms swipe blocks ~500 ms. Commands are popped one per
  rendered frame, so a hidden nested window (~1 fps) answers seconds late.
- After anything that animates, `settle` before a screenshot or an assertion.
- `key` press and release land frames apart, so a binding always sees a
  **long** press. Test a binding with `run NAME`, or raise `long_press_ms`
  in a temp config.
- Under a session lock the shell-gesture verbs (`down/move/up`, `swipe`,
  `open`, `drag`, `focus`, `go`, `rename`, `omnibar`) answer `ok locked` and do nothing. `tap`, `tswipe` and
  `key` still reach the lock client.
- Quick-switch: swipe **right** along the bottom edge for the window on the
  left in the workspace, **left** for the one on the right. Past a row's end it
  goes on into the next workspace; it stops at the first and last window.

## What the omnibar does

Under the verbs its rows show.

| Verb | Does |
|---|---|
| `open APP_ID [--new]` (`ipc launch APP_ID [new]`) | As an icon tap (raise, else launch); `--new` forces another window. From an agent's terminal the focus stays: a new window opens beside it, and one that is open is not raised. `err unknown app` |
| `page URL` | A web page as a new Rex block, right of the window it is asked from: `ok BLOCK`. From an agent's terminal the focus stays. `err` with the reason when no block came of it |
| `file PATH` | A file or directory of this machine as a new Rex block, placed as `page` does: `ok BLOCK`. `err` with the reason when no block came of it |
| `focus WINDOW` | Brings a window to the front, by its id from `windows`. `err unknown window` |
| `go WORKSPACE` | A workspace by its name, else by its number from 1. `err unknown workspace` |
| `run ACTION` (`ipc action NAME`) | A built-in binding action; `springchick run --help` and completion list them (`sc_config::ACTIONS`) |
| `rename [NAME…]` | Names the current workspace; no name takes it away |
| `omnibar [launch\|overview\|rename\|notices\|close]` | Shows the sheet in that mode whatever it showed, or closes it. Type into it with `key` |
| `windows` | One line per window, as the omnibar lists them: `ID WORKSPACE APP_ID TITLE`, the workspace by number, `*` on the focused one |
| `token` | `ok TOKEN`: an activation token for one window, opened within two minutes. It opens beside the window the caller runs in, and comes forward only while the user is still in that one and no agent runs there. From a caller with no window and no Rex block it counts as asked for by the user |
| `workspaces` | `ok LEVEL ROWS`: `home`, `app`, `switcher`, `overview` or `moving`, then each workspace's toplevel ids left to right, ` / ` between workspaces, `*` on the current one and `[]` round each focused window: `ok app 0 [1] / *[2] / ` |

An app that opens its windows elsewhere, as one that runs already may, opens
beside yours when it is started with a token:

```bash
XDG_ACTIVATION_TOKEN=$(springchick token | cut -d' ' -f2) APP
```

## Input verbs

| Verb | Does |
|---|---|
| `tap X Y` (alias `touch`) | A real wl_touch contact: the client under it, else the shell |
| `swipe X1 Y1 X2 Y2 [MS=200] [HOLD_MS=0]` | Shell gesture funnel only (home, switcher, quick-switch); clients don't see it. It rests `HOLD_MS` where it starts before it moves |
| `tswipe X1 Y1 X2 Y2 [MS=200] [HOLD_MS=0] [FINGERS=1]` | A real finger drag: scrolls the client under it. With `HOLD_MS` a long press first: held on an app's row in a phone's omnibar, it lifts the app and drags it. With `FINGERS` that many side by side: `swipe_fingers` of them swipe the columns and the workspaces |
| `down X Y` / `move X Y` / `up` | A shell gesture by hand (long press, arrange drag) |
| `key NAME [HOLD_MS=0]` | Press and release an xkb keysym (`XF86PowerOff`, `Tab`, `a`). `err unknown-keysym` / `err unmapped-keysym` |
| `keydown NAME` / `keyup NAME` | Leave a key held, for chords: `keydown Super_L`, `key Tab`, `keyup Super_L` |
| `settle [TIMEOUT_MS=2000]` | Block until nothing animates. `err timeout: REASON` names what still is |
| `orientation NAME` | Fake an accelerometer report, iio-sensor-proxy spelling (`normal`, `left-up`, `right-up`, `bottom-up`) |
| `drag APP_ID [X Y]` | Lift an app into an arrange drag on Home, as a finger held on its row in a phone's omnibar does |

## Queries and control

| Verb | Answers |
|---|---|
| `layers` | `ok out=WxH dpi=N usable=… regrow=… layers=N layer-popups=N`, then one line per layer surface and layer-rooted popup: `ns`, `layer`, `geo` (logical), `draw` (physical rect composited, slide included), `buf`, `anchor`, `excl`. Nothing is filtered. Run it first when the screen shows something no client admits to |
| `screenshot [PATH]` | With a path, the next frame as a PNG there: `ok WxH PATH` once written, `err no frame captured` after 2 s with nothing drawn. Without, `run screenshot` (the clipboard) |
| `sheet` | The omnibar as drawn: `ok MODE X,Y+WxH FIELD`, then one line per row on it, `X,Y+WxH KIND NAME` in physical px with `*` on the selected one. `ok closed` when it is away |
| `columns` | The windows tiled on a wide output, left to right, as `ID@X,Y+WxH` in physical px with `*` on the focused one. Columns are a space apart; the windows stacked in one column (a vertical split) are joined by `/`, top to bottom. Empty on a phone or away from an app |
| `pip` | The picture-in-picture panels, back to front, as `ID@X,Y+WxH REST` |
| `busy` | `ok idle`, or what keeps the frame loop running right now. Run it before restarting a compositor that draws with nothing moving |
| `home` | The home grid as drawn plus catalog resolution; `!` marks an id not in the catalog |
| `layout [N]` | `ok ACTIVE NAME\|NAME\|…`; `N` locks that xkb layout |
| `keyboard [up\|down]` | `ok up\|down`: whether the shell wants the on-screen keyboard, which it does for the omnibar on a phone with no keyboard attached. Given the state the keyboard is in, it answers only once the shell wants the other; sc-osk waits on that |
| `rotation [enable\|disable]` | `ok enabled\|disabled ROTATION`; sets whole-UI rotation until the next `reload` |
| `reload` | Re-read `config.toml` (live options only, see AGENTS.md) and rescan the app catalog. `err config: PATH: line L, column C: ...` when the file doesn't parse; the running config stays. `ok` is followed by a `skipped binding ...` line per dropped keybinding |
| `haptic [EVENT=button-pressed]` | A feedbackd event through the shell's haptics. `err no session bus` |
| `record start PATH [SCALE=1]` / `record stop` | DRM only. `ok WxH DEVICE`, then `ok frames=N dropped=M`. Refuses on a dark or turned screen |
| `quit` | End the session, as SIGTERM |

## Recipes

```bash
S="springchick"

# Open an app, wait for the animation, look, go home
$S open org.gnome.Maps && $S settle && $S screenshot /tmp/maps.png
$S run home && $S settle

# The second window in the list, then the workspace called mail
$S windows; $S focus 1; $S go mail

# Scroll the app under the finger (843x1368 output)
$S tswipe 420 1000 420 300 300

# Super+Tab switcher
$S keydown Super_L; $S key Tab; $S keyup Super_L

# Why is it still drawing?
$S settle 3000 || $S busy
```
