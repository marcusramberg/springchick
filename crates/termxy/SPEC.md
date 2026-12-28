# termxy specification

Draft, 15 December 2026.

## Why

Springchick showed each Rex terminal (a *block*) by starting a `ghostty` whose
command was `sc-rex-attach`, a program that is gone now:

```
before:  rex server ══ sc-rex-attach ── pty ── ghostty ── springchick     (per terminal)
termxy:  rex server ══ termxy ── springchick                             (one for all)
```

That worked, but had three costs:

- **Memory.** Each ghostty holds 61–65 MB (PSS), measured with eight open.
- **Restore.** `sc-rex-attach` throws away the saved screen Rex sends and asks
  for it again as escape sequences. Output that arrives between that request
  and the stream opening is lost, and so are images.
- **Guesswork.** Springchick works out which window is which block from
  activation tokens and parent processes.

Rex and the client will both still emulate the terminal. Rex sends a saved
screen followed by raw program output, so every live client has to. termxy
removes the extra processes, the extra pty and the lossy restore.

## Goals

1. One process for all Rex terminal windows, on this machine and others.
2. Restore a screen from Rex's snapshot, with scrollback and images and with
   no gap before live output.
3. Springchick always knows which block a window shows, without guessing.
4. If termxy crashes, every window comes back by itself and no shell notices.
5. Programs in a terminal can reach the desktop you are at: links, files, the
   clipboard and notifications, from this machine or another.
6. A new terminal's window appears within 100 ms. Today it takes about half a second, of
   which Rex uses 14–58 ms to make the shell and ghostty the rest.
7. Good enough to replace ghostty for daily Rex use, on a laptop and a phone.

## Not goals

- A general terminal. termxy never starts a shell; ghostty stays for that.
- Showing Rex's own tabs and splits. Springchick arranges blocks itself.
- Managing sessions. Creating, ending, renaming and moving them stays in
  springchick.
- Other compositors. It should open a window elsewhere for development, no more.

## Parts

| Part | Does |
|---|---|
| Rex client | One control connection per server and creator of blocks there, and one data connection per block. Built on springchick's `sc-rex` crate. |
| Terminal | One libghostty-vt terminal per block: loads the snapshot, then parses output. |
| Window | One Wayland toplevel per block, with `smithay-client-toolkit`. |
| Drawing | Skia on one shared GL context, with the versions `sc-bar` uses. |
| Shell link | The socket springchick uses to say which blocks to show. |

**Threads.** The main thread owns Wayland, drawing and the shell link. Each
block has a thread that owns its libghostty-vt terminal, which must not move
between threads. It parses output and hands the main thread changed rows, so one
busy terminal doesn't stall the others.

## Talking to Rex

`sc-rex` speaks API revision 69, that of Rex 1.1.0-preview.4. Rex translates
for older clients, and an older server answers at its own newest revision.

**Attaching.** For each server, call `session.attach` for every session with a
block on show. For each block:

1. `session.own_block` with the mode `request`, so that the terminal takes this
   window's size if no other client has it.
2. `com.superlogical.terminal.resize` with the window's columns and rows.
3. `data.connect`, then open the data connection.

**The size** follows the client in use. A block is taken, with the mode `take`,
when its window gets the focus and when something is typed or pasted in it while
another client has it. Opening, a reconnect and the mouse take nothing.

**The stream** is a snapshot, then program output with Rex's messages in it.

- Decode the snapshot with libghostty-vt. Output starts at the byte after it.
- `resize`: resize the local terminal *here*, at this point in the stream, and
  not when the window changes size. Until it arrives, draw the old grid.
- `theme`: apply the colours.
- `child_exited`: close the window and report it.

**Answers to queries.** Programs ask the terminal questions, such as the cursor's
position. Rex's emulator has already answered, so everything the local terminal
wants to write back is dropped.

**Typing.** Send keys with `client.key`. Rex encodes them for whatever keyboard
mode the program is in, and they keep their order. Pastes and text from an input
method go through `com.superlogical.terminal.input`.

**Mouse.** Encode mouse reports with libghostty-vt and send them as input when
the program asked for the mouse. Otherwise the mouse selects text.

**Losing the server.** Keep the last screen. Retry every 2 seconds with the
reconnect token and resume the stream from the exact byte count. After the
server's 60 seconds, or if it refuses the resume, start again from a snapshot.
Keys pressed meanwhile are dropped and never sent late.

## Talking to springchick

termxy listens on `$XDG_RUNTIME_DIR/springchick/term.sock`, a systemd socket
that only the user can open. Both sides write lines of JSON. The first
connection starts termxy.

Springchick sends the **whole** list of blocks it wants each time it changes:

```json
{"call":"blocks","blocks":[
  {"id":"block:…","session":"session:…","server":"/run/user/1000/rex/server.sock","visible":true},
  {"id":"block:…","session":"session:…","server":"https://fox.example.ts.net","visible":false}
]}
```

termxy opens and closes windows to match. A repeated list changes nothing. This
is what makes recovery simple: after a crash, springchick connects again and
sends the same list. A block that moved to another session keeps its window.

Blocks with `visible: false` keep parsing but are not drawn.

termxy says who it is when springchick connects, and reports what springchick can't see:

```json
{"event":"hello","pid":1234}
{"event":"closed","block":"block:…","why":"exited","code":0}
{"event":"failed","block":"block:…","why":"snapshot","message":"unsupported version 2"}
```

| `why` | Meaning | Springchick then |
|---|---|---|
| `exited` | The program ended | Drops the block |
| `gone` | No session holds the block any more | Drops the block |
| `asked` | Springchick asked the window to close | Drops the block |
| `snapshot` | The saved screen can't be read | Drops the block and tells the user |

**Closing a window by hand** stays springchick's decision. It asks the window and the
block to close, and drops the block from the list. Every window closed on purpose is
reported before it goes, so one that goes without a report means that termxy crashed,
and springchick asks for it again.

**Which window is which.** Before its first commit, each window gets the tag
`rex:<block id>` through `xdg_toplevel_tag_v1`, and the app ID `rex`. Springchick
accepts the tag only from the process that said `hello` on `term.sock`, so no other app
can pass itself off as a block. The socket's own peer credentials don't help: they show
systemd, which listens.

## Changes in springchick

- Offer `xdg_toplevel_tag_v1`. The pinned smithay already implements it.
- Connect to `term.sock`, and send the list from the sessions in `rex.rs`.
- Fill `rex_windows` from the tag instead of from the launch.
- Count `termxy` as one of our own in `link::others`.
- No other terminal shows a block: a termxy that goes is started again by its
  socket, and is sent the list.
- A termxy that can't be reached, or that goes or hangs before it shows a window, is
  left alone for a second, then two, up to a minute, and the user is told once. Blocks
  wait for it. Until a window comes the terminal key opens its own plain terminal
  instead of making a session nothing can show.

Background throttling needs no change: it applies only to scopes, and termxy is a
service.

## Reaching the desktop

A shell in Rex doesn't know about the display. Rex starts at boot, before there is a
desktop, so its shells have no `WAYLAND_DISPLAY`.

Whoever creates a block can set its environment, so springchick gives new terminals on
this machine `WAYLAND_DISPLAY`, `XDG_CURRENT_DESKTOP`, `XDG_SESSION_TYPE` and
`BROWSER=rex-open`. That is enough for starting graphical programs from them. It doesn't
reach a shell that is already running, one that outlives the desktop it started under,
or one on another machine, which can't use our display at all.

For those, termxy acts **for** the program instead. It is already inside the desktop, and it is
the Rex client that owns the block.

| A program wants to | How it asks | termxy |
|---|---|---|
| Open a link or file | `rex open`, also installed as `rex-open` for `$BROWSER` | Answers Rex's `client_perform_requested` and opens it here |
| Copy text | OSC 52 | Sets the clipboard |
| Notify | OSC 9 or OSC 777 | Sends it to sc-notices. Opening it goes to that terminal |
| Say it is working or blocked | OSC 7501 | Nothing. The Agents tool already reads this from Rex |

`rex open` prefers the client that owns the block, so the link opens on the machine you
are sitting at, even from a shell on another one. For sign-in pages that redirect to a
local port, Rex tells the client which port to forward, so termxy has to do that too.

What `rex open` sends is not in the API document. Found by watching it (Rex 1.0.2):

- The client that owns the block gets `client_perform_requested` with the action
  `client.url.open` and `args: {"url": …}`. A file comes as `file:///…`. No actions have
  to be declared first.
- It answers with `client.reply`, carrying `call_id` and either `result: null` or an
  `error` whose message the person sees. The command waits 10 seconds.
- A sign-in link adds `forward: {"port", "host"}`. The client then makes a
  `com.superlogical.tunnel.dial` block, listens on that port here, and opens one
  `rex.data.bytes.v1` stream per connection.
- A file from another machine is fetched with `com.superlogical.terminal.download_begin`.

## Dragging files

A press drags only on a block whose `drag` is true, and only once the pointer has moved; the
program still gets the press. `sc_rex::transfer` has the rules for what a target is told and
when a drop has worked.

| From | To | How |
|---|---|---|
| A block | A block of any server | Copied from one to the other through termxy, or by path on one machine |
| An app here | A block | As `text/uri-list`: local files only |
| A block of this machine | An app here | As `text/uri-list` |
| A block of another machine | An app here | Not offered: the app would need a copy of the file here |

A finger drags nothing yet.

## Looks and settings

termxy reads the user's ghostty config, following `config-file` and `theme`, so
Rex terminals and plain ones match. It uses these keys and ignores the rest:

- `font-family` (with fallbacks), `font-size`
- `theme`, `background`, `foreground`, `palette`, cursor and selection colours
- `background-opacity`, `window-padding-x`, `window-padding-y`, `window-padding-balance`
- `copy-on-select`, `scrollback-limit`
- `keybind`, for copy, paste, scrolling and font size only

**Picking from the keyboard.** Ctrl+Shift+O labels the links on the screen, and typing a
label opens its link. Other patterns can have keys of their own. The screen stands still
meanwhile, and Escape leaves. Ghostty has no settings for this, so termxy reads them from
`~/.config/termxy/hints.ini`, written as in `foot.ini`:

- `[url]`: `launch`, `label-letters`, `osc8-underline`, `regex`. A click runs `launch` too.
- `[regex:NAME]`: `regex`, `launch`
- `[key-bindings]`: `show-urls-launch`, `show-urls-copy`, `show-urls-persistent`,
  `regex-launch=[NAME] KEYS`, `regex-copy=[NAME] KEYS`

Everything else is ignored, so the file can be a link to a `foot.ini`. The patterns are
Rust's, which differ a little from foot's: inside brackets, `[` has to be written `\[`.

Colours are also sent to Rex with `set_theme`, so programs that ask get the right
answer. Text must draw fallback fonts, colour emoji, box drawing without gaps, all
underline styles and fractional scales. Ligatures can come later.

## On a phone

- Touch scrolls the scrollback, with momentum. A long press starts a selection.
- `sc-osk` types as a real keyboard. Emoji and accents arrive through
  text-input-v3, so termxy has to support it.
- A finger's width can't resize a grid smoothly: while the keyboard slides, keep the
  grid and send one resize when it stops.

## Safety

- Terminal output is untrusted and may come from another machine.
- Turn off Kitty images read from files, temporary files and shared memory. Cap
  image memory at 64 MB per block and a snapshot at 256 MB.
- Open only http(s) links: when clicked, or when `rex open` asks. The user's own patterns
  may match more, but only text that is on the screen, and only when picked by its label.
- Commands from `hints.ini` run on this machine without a shell. What was matched stays
  inside one argument.
- Requests from this machine's own user open links and files directly. Requests from
  another machine ask first and name the machine.
- Forward a port only for a sign-in that `rex open` started, only on localhost, and close
  it afterwards.
- Programs may set the clipboard. They may not read it.
- `unsafe` is allowed only around GL and Wayland setup.

## Dependencies and licence

termxy is GPL-2.0-only, because `sc-rex` is.

| Dependency | Licence | Note |
|---|---|---|
| [`libghostty-rs`](https://github.com/Uzaaft/libghostty-rs) | MIT or Apache-2.0 | Used under MIT. Builds Ghostty's library with Zig 0.17, or links one from Nix. |
| `sc-rex` | GPL-2.0-only | By git revision from springchick |
| `skia-safe`, `smithay-client-toolkit` | MIT | Same versions as springchick |

`rex-rune` solves many of the same problems and its own code is MIT, so it can be
borrowed from with its notice kept. **Don't copy its `vendor/ghostty-vt`**: that is
marked Apache-2.0 only, which doesn't combine with GPL-2.0-only. That copy also fixes
some image bugs, so check for each in `libghostty-rs` and fix it independently.

## Risks

1. **The snapshot format can change.** Ghostty versions it separately and leaves it
   out of its stability promise, and Rex may ship a different Ghostty from ours. Check
   the version and report `snapshot` when it's unknown; springchick tells the user.
2. **Text quality.** Matching ghostty's fonts is the largest piece of work.
3. **One crash closes every window.** Recovery has to be quick and tested.

## Plan

Each step ends with something that can be checked.

**0. Can we read Rex's screens?** A command, `termxy dump BLOCK`, that decodes a
block's snapshot and prints it as text.
*Done when* it matches `com.superlogical.terminal.format` for a shell, vim, 10,000
lines of scrollback and an image. If this fails, stop and rethink.

**1. One live window.** Typing, resizing, colours and reconnecting, started by hand.
*Done when* vim, htop and Claude Code are usable in it, and restarting the window
during heavy output loses nothing.

**2. All windows, from springchick.** The socket, tags and visibility.
*Done when* killing termxy brings eight windows back to the right places within a
second, and they use under 200 MB together.

**3. Daily use.** Selection, clipboard, input methods, scrollback, links, `rex open`,
notifications, images and touch.
*Done when* it has been the only Rex terminal on the laptop and the phone for a week.

**4. The only one.** `[rex] terminal`, `sc-rex-attach` and the fallback to them are
removed.

Test against a separate Rex server with its own socket and state, never the live one.

## To decide

1. **Where it lives.** It has no remote yet. If springchick should ship it, a crate in
   that repo would avoid pinning `sc-rex` by revision.
2. **Rex key bindings.** `client.key` runs Lua bindings from the Rex config. Should
   those work here, or should springchick's shortcuts be the only ones?
3. **Search in scrollback.** libghostty-vt supports it. In step 3, or later?
