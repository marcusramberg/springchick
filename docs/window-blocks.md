# Windows as blocks

Every window on a springchick workspace is a block of a Rex session, and the
workspace is that session. There are these kinds:

| window | block | drawn by | opens |
|---|---|---|---|
| A terminal | `com.superlogical.terminal.shell` | `termxy` | on any client |
| A web page | `org.fjordxy.web.page` ([web-blocks.md](web-blocks.md)) | `webxy --block` | on any client |
| Another of Rex's or a plugin's, such as the file browser and the viewer | any that lists `terminal` in its `ui` | `termxy` | on any client |
| Any other | `org.fjordxy.wayland.window` | the app itself | only where the app runs, with a [placeholder](#placeholders) on any other client |

The first name in a block's `ui` that springchick knows decides who draws it.
Where the server gives no `ui`, as Rex 1.0 does, the block's creator does. A
block with none that springchick knows has no window.

A block whose plugin is gone from its server has a window that says so, until
the plugin is back or you close it. Only one with an empty `ui`, which is not
meant to be seen, has none then either.

A terminal or a page is the server's, and its window only shows it. What this
page says of a terminal's window goes for the others `termxy` draws. An address
opens as a page whoever opens it: you, a link in an app, an agent. The block
of any other window is a note about it: the server is told the app, the title
and the machine, and never what the window shows. A dialog is part of the
window it belongs to and is no block of its own, nor is a picture-in-picture
panel, which is on no workspace.

## Setting it up

The Rex server's `init.lua` declares the last kind. The package installs what
it loads in `share/springchick/rex`; on NixOS:

```lua
package.path = "/run/current-system/sw/share/springchick/rex/?.lua;" .. package.path
rex.plugin { name = "wayland", module = "wayland" }
```

```bash
rex config reload
rex block types            # org.fjordxy.wayland.window, available
```

A running springchick makes blocks for the windows already open within a
minute. On a server that lacks the plugin it says so once: windows open, move
and close all the same, and terminals and pages are still blocks. With no Rex
server on this machine, or with `local_terminals = false`, its workspaces are
no sessions and their windows no blocks, and its server's sessions are left alone.

Another machine's server is reached at its tailnet name. One whose certificate
is by an authority of your own is too, with `SSL_CERT_FILE` naming a file that
has it, as for `rex`. termxy, a service of its own, reads it too, so set it for
all of your services, in `~/.config/environment.d`.

```bash
rex block ls -s SESSION                    # its label is the window's title
rex block call -s SESSION -b BLOCK about   # app, name, host, and whether a desktop has it
rex block close BLOCK                      # closes the window
```

## Where a window opens

A window opens beside the window it was asked from. When it is there, it comes
forward if you are still where you were, and never if an agent asked.

| asked for | opens right of | comes forward |
|---|---|---|
| by you, in the omnibar, at Home or with a key | the window you are in (left of it with Shift+Enter) | if you are still in it |
| by you, with a link or a path in an app or an agent's terminal, pressed or approved | that window | if you are still in it |
| by a program, such as a command you typed, `rex run` on this machine's server, `webxy` on any, or Rex's file browser | the window it runs in | if you are in it |
| by an agent | its terminal | no |
| on a server, by nobody known | the agent at work in the session, else where the session has it | no |
| on another machine, an app's window | where the session has it | no |
| otherwise by nobody known: a service, an app that dropped its token | the window you are in | yes |

A block that is part of a split (`rex split`) opens where the split has it.
What does not come forward leaves the workspace, the focus and an open omnibar
alone.

A workspace that is another machine's session holds only what its server can
open on any desktop: terminals, web pages, their dialogs, and placeholders. An
app you open there runs on this machine, also one that runs in a terminal, and
opens on the next workspace below that is not another machine's, right of the
window you used last there. With none below it gets a new one, after all the
others. You go with it as the table says.

- A window is from the one its activation token names, else one of its
  process's own or its nearest parent's, else the terminal or page whose
  `REX_BLOCK` its process has, or its nearest parent with one. A token is for
  one window, or the pages the program that has it asks for, within two
  minutes. One that comes after its window still moves
  it, for five seconds, but never takes away a window already seen in front.
- What you launch opens one window: within two minutes the one with its token
  or from its process, or within ten seconds the first of that app, as an app
  that runs already may drop the token. The app's next window is its own.
- You are still in a window while what is in front came from it less than five
  seconds ago, unless you opened that yourself since. So two programs run by
  one command line both come forward.
- When the window it was asked from has closed, it opens where that one was, or
  beside yours if the workspace is gone too. It comes forward if you were there
  as it was asked, as after `rex open URL; exit`. A window that has yet to come
  counts as the one it is from.
- An agent is a terminal whose program reports, with the Program Status
  Protocol (OSC 7501), that it is one of `sc_controls_agents::APPS`. It is one
  for as long as that process runs, and what it asked for stays an agent's. On
  another machine the process can't be looked up, and it is one while it says
  it is working or waits for an answer.
- `springchick open` raises the window of an app that is open if a new one
  would come forward, and else leaves it where it is.

## Files

A path opens as a block of its own: a file in Rex's viewer, a directory in its
file browser. Both stay on their machine, and the server has to be Rex 1.1 or
later.

- `springchick file PATH` opens one of this machine, on a workspace as an app
  does.
- A path typed in the omnibar, from `/` or `~`, is on the machine of the
  workspace it is typed on.
- A path pressed in a terminal is on that terminal's machine. A link to a file
  opens on a click. Where a program takes the clicks, and for a path that is
  no link, hold Ctrl.
- Files, an app, is the home directory of the machine of the workspace it is
  opened on. The omnibar leaves it out where the server has no file browser.
- It is also what the desktop opens every type of file with (`xdg-open`). The
  package's `springchick-mimeapps.list` says so on this desktop alone, and any
  other `mimeapps.list` goes before it: `xdg.mime.defaultApplications` on
  NixOS, or your own.

## Placeholders

The block of an app's window shows what stands for the window wherever that is
not: "LibreWolf window on fox". Another desktop and Rex's own clients have it in
the same place and with the same words. It is seen and not used. springchick
does not close it, as nobody there sees whether the app asks about unsaved work.
`rex block close` and Rex's own clients do, and the app is asked to close.

A window's place survives a restart and not a close. Once the window is gone
because springchick or its machine stopped, its block says "LibreWolf was here,
on fox", and any client may close it. Nothing starts by itself:

- On fox, Enter or a press on the offer opens the app again, from its desktop
  entry as the omnibar does, and the window is that same block, in that spot.
  The window of a program that has no desktop entry leaves nothing.
- The windows of an app that comes back take its places before any opens beside
  them, however it was started: first the place it was opened from, then the
  next one from the workspace in view on down. An app is coming back while all
  its windows are less than ten seconds old.
- What is in a place is the app alone, not the document or the tab it had open.
- An app's splash screen takes its place, and gives it up as it closes. The
  window that follows opens beside the one you are in then.

The desktop that has a window says so to its block (`show`) for as long as it is
connected, so a springchick that crashed leaves places too.

## Workspaces and sessions

- A workspace gets its session with its first window, on this machine's
  server. An unnamed workspace takes the name the server gave. A session that
  is attached gets a workspace of its own, or the locked one with its name that
  has no session and no window.
- A locked workspace (`workspace-lock`) stays when it empties, and on the next
  start it is the session it was, by its id, under the name the server has for
  it. What you open there before the server has answered goes in that session.
  If this machine's server does not have the session, the workspace is as one
  that never had any.
- A window taken to another workspace takes its block along, and passes by the
  workspaces of other machines than its own: an app's window's is this one, any
  other's is that of its server.
- A window gets one block, from a slow server too: when the answer is lost the
  same block is asked for again, and the server gives the one it made.
- A new terminal or page is not waited for that long: a plain one opens, or you
  are told that there is none. One that this machine's server made all the same
  is closed. One on another machine opens when it comes: somebody there may be
  using it.
- Windows go in the same order on the server as on the workspace, whichever
  client moves one, and windows stacked in a column are a split in the vertical
  direction. A side-by-side `rex split` stays whole there: what opens in the
  middle of it is after it on the server, and here too after a restart.

## Closing

- A window you close takes its block along: a terminal's shell ends with it.
  A server that is away is told when it is back, if springchick still runs.
- A terminal closes when its program ends. Its server keeps one that failed
  within a quarter of a second, or was started with `rex run --keep-open`: the
  window stays, with what was said in it, until you close it.
- A block closed on the server closes its window. An app's window stays and gets
  a new block if the app refuses, to ask about unsaved work, or if springchick
  had no connection to the server just then.
- A session with no block left ends after two seconds, if it was open on this
  desktop and its workspace is not locked. One that is empty when springchick
  starts ends too, on this machine's server, unless a locked workspace is it. A
  program that was detached runs on in a session with no window.
- Ending a session closes every window of its workspace. So does detaching
  another machine's, which keeps its terminals and pages.
- After a restart of springchick this machine's terminals and pages are back,
  and the [places](#placeholders) of its apps' windows.

## The seams

`sc-rex` has the rules, with no window or socket of springchick's in them:

| file | holds |
|---|---|
| `view.rs` | The kinds, and which of them open on any client (`Kind::portable`). |
| `place.rs` | `wants`: what the workspaces lack to be sessions through and through. `may_go`: which machine's windows a workspace takes. |
| `sessions.rs` | The attached sessions, and what follows from whatever happens to them. |
| `watch.rs` | A server's sessions, kept from its events. |
| `wayland.rs` | The block of an app's window: what the server is told, and what the block says of the window. `share/wayland.lua` is the server's half, and draws the placeholder. |

`sc-compositor` connects them to windows:

| file | holds |
|---|---|
| `opening.rs` | Where a window opens and whether it comes forward. Everything that opens a window gives it an `Opening`, which says who asked and from where, and `State::place` judges it once the window is there. |
| `rex_blocks.rs` | Asks for the sessions and blocks that `wants` finds missing, and for new terminals and pages. |
| `rex.rs` | Turns what `sessions.rs` decides into windows and workspaces, and tells it what happens to them. |
| `rex_watch.rs` | The thread that talks to one server. |
| `rex_hosts.rs` | Which servers there are, and what comes back on start. |
| `term_link.rs`, `rex_page.rs` | The window of a terminal or a placeholder, and of a page. |
| `rex_view.rs` | What is drawn of a session. |

`workspaces.rs` knows which session a workspace is; nothing else keeps a copy.

## What is not there

- The block does not carry the window's size, its fullscreen or urgent state,
  its process or its command.
- Another client can close a window through its block, but not focus it.
- An app other than `webxy` whose one process opens all its windows, asked
  without a token, opens a new one beside its last and may take the focus,
  whoever asked. Two launches of one such app may be taken for each other. With
  a token it opens where the table says:

  ```bash
  XDG_ACTIVATION_TOKEN=$(springchick token | cut -d' ' -f2) APP
  ```

- A program that first opens a window once its terminal has closed
  (`foot & disown; exit`) opens it behind.
- What `rex run` makes on another machine is by nobody known here: it opens
  where the session has it, and behind.
- Nothing opens all the apps again whose places are left.
