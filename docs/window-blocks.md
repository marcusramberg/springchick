# Windows as blocks

Every window on a springchick workspace is a block of a Rex session, and the
workspace is that session. There are three kinds:

| window | block | drawn by | opens |
|---|---|---|---|
| A terminal | `com.superlogical.terminal.shell` | `termxy` | on any client |
| A web page | `com.fjordxy.web.page` ([web-blocks.md](web-blocks.md)) | `webxy --block` | on any client |
| Any other | `com.fjordxy.wayland.window` | the app itself | only where the app runs |

A terminal or a page is the server's, and its window only shows it. The block
of any other window is a note about it: the server is told the app, the title
and the machine, and never what the window shows. A picture-in-picture panel
is on no workspace and is no block.

## Setting it up

The Rex server's `init.lua` declares the third kind. The package installs what
it loads in `share/springchick/rex`; on NixOS:

```lua
package.path = "/run/current-system/sw/share/springchick/rex/?.lua;" .. package.path
rex.plugin { name = "wayland", module = "wayland" }
```

```bash
rex config reload
rex block types            # com.fjordxy.wayland.window, available
```

A running springchick makes blocks for the windows already open within a
minute. On a server that lacks the plugin it says so once: windows open, move
and close all the same, and terminals and pages are still blocks. With no Rex
server on this machine, or with `local_terminals = false`, its workspaces are
no sessions and their windows no blocks.

```bash
rex block ls -s SESSION                    # its label is the window's title
rex block call -s SESSION -b BLOCK about   # app, host, and the run of springchick
rex block close BLOCK                      # closes the window
```

## Where a window opens

Right of the window it comes from. Whether it comes forward depends on who
opened it:

| opened | right of | comes forward |
|---|---|---|
| from the omnibar, Home or a key | the focused window (left of it with Shift+Enter) | yes |
| by a program in the window you are in: a command you typed, a link you followed | that window | yes |
| by a program in a window you are not in | that window | no |
| by an agent, wherever you are | the agent's terminal | no |
| by you, from a link in an agent's terminal, clicked or approved | that terminal | yes |
| on the server, by a program in a terminal (`rex run`) | that terminal | as above |
| on the server, by nobody known | the agent at work in the session, else where the session has it | no |

A block that is part of a split (`rex split`) opens where the split has it.

What does not come forward leaves the workspace, the focus and an open omnibar
alone.

- The window it comes from is the one its activation token names, else one of
  its process's own or its nearest parent's, else the terminal or page whose
  `REX_BLOCK` its process has. A token that comes after its window still moves
  it, for five seconds, but never takes away a window already seen in front.
- What you launch opens one window: the one with the launch's token or from
  its process, else, as an app that runs already may drop the token, the first
  of that app. The app's next window is its own.
- You are still in a window while what is in front came from it less than five
  seconds ago, so two programs run by one command line both come forward.
- What comes from a window that is not on a workspace yet opens as if it came
  from where that one does. What comes from one that has closed comes forward
  if it would have when its token was made, as after `rex open URL; exit`, and
  else opens beside where that one came from.
- An agent is a terminal whose program reports, with the Program Status
  Protocol (OSC 7501), that it is one of `sc_controls_agents::APPS`. It is one
  for as long as that process runs. On another machine the process can't be
  looked up, and it is one while it says it is working or waits for an answer.
- `springchick open` raises the app's window only for the person: asked from
  an agent's terminal, one that is open stays where it is.

## Workspaces and sessions

- A workspace gets its session with its first window, on this machine's
  server. An unnamed workspace takes the name the server gave. A session that
  is attached gets a workspace of its own, or the locked one with its name that
  has no session.
- A locked workspace (`workspace-lock`) stays when it empties and is back on
  the next start, and so is its session.
- A window taken to another workspace takes its block along. A terminal or a
  page can only go where its own server keeps the session; any other window
  can go anywhere, and gets a new block there.
- A window gets one block, from a slow server too: when the answer is lost the
  same block is asked for again, and the server gives the one it made.
- A new terminal or page is not waited for that long: a plain one opens, or you
  are told that there is none. One that this machine's server made all the same
  is closed. One on another machine opens when it comes: somebody there may be
  using it.
- Windows go in the same order on the server as on the workspace, and windows
  stacked in a column are a split in the vertical direction.
- On a workspace that is another machine's session, the titles of the windows
  you open there are on that machine's server.

## Closing

- A window you close takes its block along: a terminal's shell ends with it.
  A server that is away is told when it is back, if springchick still runs.
- A block closed on the server closes its window. An app may refuse, to ask
  about unsaved work: the window stays and gets a new block.
- A session with no block left ends after two seconds, if it was open on this
  desktop and its workspace is not locked. One that is empty when springchick
  starts ends too, on this machine's server, unless a locked workspace has its
  name. A program that was detached runs on in a session with no window.
- Ending a session closes every window of its workspace. Detaching another
  machine's closes its terminals and pages; the other windows stay.
- After a restart of springchick this machine's terminals and pages are back.
  Apps are not started again. Blocks left by a springchick that had no time to
  close them are closed by the next one on the same machine.

## The seams

`sc-rex` has the rules, with no window or socket of springchick's in them:

| file | holds |
|---|---|
| `view.rs` | The kinds, and which of them open on any client (`Kind::portable`). |
| `place.rs` | `wants`: what the workspaces lack to be sessions through and through. |
| `sessions.rs` | The attached sessions, and what follows from whatever happens to them. |
| `watch.rs` | A server's sessions, kept from its events. |
| `wayland.rs` | A window's block: what the server is told, and which blocks are left over. `share/wayland.lua` is the server's half. |

`sc-compositor` connects them to windows:

| file | holds |
|---|---|
| `opening.rs` | Where a window opens and whether it comes forward. Everything that opens a window gives it an `Opening`, and `State::place` is the only code that acts on one. |
| `rex_blocks.rs` | Asks for the sessions and blocks that `wants` finds missing, and for new terminals and pages. |
| `rex.rs` | Turns what `sessions.rs` decides into windows and workspaces, and tells it what happens to them. |
| `rex_watch.rs` | The thread that talks to one server. |
| `rex_hosts.rs` | Which servers there are, and what comes back on start. |
| `term_link.rs`, `rex_page.rs` | The window of a terminal and of a page. |
| `rex_view.rs` | What is drawn of a session. |

`workspaces.rs` knows which session a workspace is; nothing else keeps a copy.

## What is not there

- The block does not carry the window's size, its fullscreen or urgent state,
  its process or its command.
- Another client can close a window through its block, but not focus it.
- An app other than `webxy` whose one process opens all its windows opens a
  new one beside its last, whoever asked. Run with the answer to
  `springchick token` as `XDG_ACTIVATION_TOKEN`, it opens where the table says.
- Windows of apps do not come back after a restart, not even as something to
  start them from.
