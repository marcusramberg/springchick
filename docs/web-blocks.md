# Web blocks

Two prototypes live on `feat/web-block`.

1. **Webxy, a browser whose profile lives on a server**: the spec at
   <https://claude.ai/artifact/9ronnwWTA4eTbncFu7fVeq>. `webxy-proxy` and
   `webxy`, `webxy-way`, which is the way between the two,
   `webxy-state`, which is where a proxy keeps its token, pin and
   authority and how each is written, and `webxy-block`, which makes a page a block of a Rex session that
   springchick shows as a column. Below, to "A block's server".
2. **A terminal block's server opened as web**, from the platform overview:
   LibreWolf on a Rex forward. The rest of this page, from "A block's server".

## Webxy: a browser whose profile lives on a server

Nothing drawn crosses between machines. The server fetches, keeps the
cookies and, between windows, what sites store in the browser; each machine
runs the engine and draws the page.

- `webxy-proxy` runs where the profile lives. It answers HTTPS with a
  private authority made on first run, adds the profile's cookies to each
  request and keeps the ones that come back, in SQLite under
  `~/.local/state/webxy`. A cookie with no end of its own lasts as long as
  the browser session, which is over when no window has asked the proxy for
  anything for 24 hours. What comes in the clear (`http`) neither sets a
  `Secure` cookie nor replaces or ends one. A cookie marked `HttpOnly` never
  reaches a client. The others are what a page's scripts may read, so a
  client is given them, and what its scripts set, change or delete is kept:
  the proxy remembers what each window holds, so a window with an old value
  does not undo a newer one. A request gets only the cookies the engine
  would itself have sent with it (`SameSite`, requests made without
  credentials, other sites' cookies in a page): the proxy plants marker
  cookies named `__webxy_…` in the engine, hidden from scripts, and reads
  from the ones that come back what the engine decided. A cookie set for a
  whole public suffix (`Domain=com`) is refused. One proxy serves a profile:
  it holds a lock on it (`locks/PROFILE` in the state folder) for as long
  as it runs, and a second one started on the same profile says who has it
  and ends.
- `webxy [ADDRESS]` is the window: WebKitGTK with no stored cookies, under
  a bar of its own with back, forward, reload and an address field (an
  address, or a search). The bar lies on the ground and the page under it
  has its own rounded corners.
- What sites store in the engine (localStorage, IndexedDB, service workers)
  is the engine's data folder. A machine takes it from the proxy when its
  first window of the profile opens and sends it back when its last one
  closes ("One host", below). The proxy keeps it packed under
  `storage/PROFILE` in its state folder: the three newest copies, as
  `N.tar`, each with the name of the engine that wrote it in `N.engine`
  when the window said. Only the newest is given out. To go back to the
  one before, close the profile's windows and remove the newest `N.tar`.

```bash
webxy example.com                          # the profile is this machine's
ssh -N -L 7298:127.0.0.1:7298 SERVER &     # from another machine
ssh SERVER webxy-proxy device add laptop   # once: prints WEBXY_TOKEN and WEBXY_PIN
WEBXY_TOKEN=… WEBXY_PIN=… webxy example.com
```

With no `--proxy` and no `$WEBXY_PROXY`, `webxy` uses `127.0.0.1:7298` and,
if nothing answers there, starts the `webxy-proxy` beside it (else the one
on `PATH`) and leaves it running (its messages go to
`$XDG_RUNTIME_DIR/webxy/proxy.log`). So on one machine it is a browser like
any other, and the same profile is there for another machine that forwards
the port. On springchick, `webxy` with no proxy named is a page of the
workspace's session ("In springchick", below).

Log in on one machine, open the site on the other, and it is logged in.

Anyone the proxy lets in is logged in as its owner on every site, so it
asks for a token of 64 hex digits. The one in `token` in its state folder,
made on first run and readable by its owner only, is for windows on its own
machine. Every other machine has a token of its own:

```bash
webxy-proxy device ls             # each machine, when it was added and last seen
webxy-proxy device remove laptop  # its token opens nothing, and what it has open is cut off
```

A machine that opens a block of the server's adds itself the first time. It
makes the token, keeps it in `servers/PIN` in its own state folder, and puts
the SHA-256 of it in `devices/NAME` in the proxy's with `rex cp`. So no
token leaves the machine it is for, and nothing is run on the server. One
that was removed does not add itself again: its windows say which file to
delete first. Who may use Rex on the server can add any machine, so shutting
a lost one out for good takes its access to Rex too.

The first proxy with devices makes a new `token` once, since other machines
were given the old one. Windows that are open then are refused until they are
opened again.

The token is said to the proxy and to nothing else that may listen where
the proxy did. The proxy answers on its port with TLS, under a certificate
of its own that it makes on first run (`tls.pem` and `tls.key` in its state
folder). That certificate signs nothing and answers for no site; it is not
the authority below. Its SHA-256 is the proxy's pin, 64 hex digits in
`pin` beside the token. A window knows the pin before it connects, from
where it has the token and never from what listens: `webxy` reads both
files when the proxy is this machine's, a block gives the pin, and from
another machine without Rex both are given, with `--token` and `--pin` or
`$WEBXY_TOKEN` and `$WEBXY_PIN`. A token with no pin is refused, and said. Each connection
is opened so: the certificate with that pin answers the handshake, which
only the holder of its key can, and then the first line says who is asking
and the token (`webxy WINDOW TOKEN`). Every request on the connection is
that window's, and none carries the token. Something else that has the port
(the proxy or a forward died under open windows, and another user of the
machine took the port) is sent the start of a TLS handshake and no more,
whether it answers itself or passes what it gets on to the real proxy. The
certificate is known by its pin alone, so it names no address and is held
to no date. A greeting without the token is answered 407 and closed, and
nothing at all is answered in the clear.

The engine never has the token. What it holds it sends to whatever listens
where its proxy was, and it has no way to know a proxy by a pin. So the
profile's host ("One host", below) runs a relay on a
port of this machine's loopback, and that is the engine's proxy: the engine
speaks plain HTTP to it and shows it a secret made when the relay started,
which is the relay's alone and worth nothing once the host is gone. A
connection that shows the secret in its first request is carried whole to
the proxy, behind the host's greeting; one that does not is asked for it
(407) and nothing is opened for it. When the relay cannot reach the proxy
the engine is answered 502 with the reason, and the host's log says it
once.

Then `webxy` takes the authority the proxy answers for sites with (from
the state folder when the proxy is this machine's, else from
`http://webxy.proxy/ca.pem`, asked inside such a connection) and the engine
trusts only that. The proxy's own pages (the authority, the storage) answer
only to `webxy` itself, never to a page. It still listens on `127.0.0.1`
unless told otherwise (`--listen`). `--profile NAME` keeps a separate set
of cookies and storage.

Requests are read by a part of the proxy that listens on TCP alone, on a
port of loopback the proxy picks. Only what came in by the TLS port and
said the token is believed there: a connection made to that port directly
is refused everything (403).

Seen with the engine (WebKitGTK 2.54.1, a build tree, a headless sway) on
one machine, against a proxy named with `--proxy`, `$WEBXY_TOKEN` and
`$WEBXY_PIN`: a page over `http` and a fetch over `https` through the
relay; with the proxy stopped under the open window and something else
listening on its port, the host's next ask got it the start of a TLS
handshake and no token, and the host's log said what listened was not the
proxy; with the proxy started again the storage went back at closing. Not
tried: the engine asking while something else has the port (tests cover
the relay there, not the engine), two machines, a `rex forward`, a block's
window, the Nix package.

### One host for a profile on a machine

Three kinds of process run the one program.

- The `webxy` that is run does little: it finds the profile's host, asks it
  for a window and stays until that window has closed. A signal to it
  (`TERM`, `INT`, `HUP`) closes its window and no other.
- The host has the site storage. There is one for each profile in use on a
  machine, found by a socket in `$XDG_RUNTIME_DIR/webxy` (`/tmp/webxy-UID`,
  made for this user alone, when that is not set) and settled by a lock on a
  file beside it. The first `webxy` that finds none starts it, in a process
  group of its own, so it outlives the window of the one that started it.
  Which profile a host is for is its proxy's address when that is this
  machine's, and otherwise the Rex server and the profile's name there.
- The host starts one process that draws every window of the profile, with
  one engine under it. A second window is a second window of that process,
  so both see the same localStorage at once.

What the host, the windows' process and the engine say goes to
`host-….log` beside the host's socket. A host adds to what the one before
it said, and starts the file over when it is larger than 1 MiB. A `webxy`
whose host would not start says why, or names that file.

The host takes the storage from the proxy when it starts, unpacks it in its
folder under `$XDG_RUNTIME_DIR/webxy`, tells the proxy every 30 seconds that
it still has the version it took, and puts it back when its last window has
closed and the engine has let go of the folder. It waits 30 seconds for the
process that draws the windows and the engine under it, then asks them to
end, and five seconds later kills them with their group: what a killed
engine leaves is packed as what a crashed one leaves would be read. A put
says which engine wrote it, and a host that takes storage a newer WebKitGTK
wrote says so under its windows' address fields and goes on with it. Then
the host ends. A `webxy` run while a host is ending waits for it (45
seconds at most) and starts the next.

A host ends with its display too, or with the process that draws its
windows. Whoever asks an ending host for a window, or still waits for one,
is sent to the next. The host has a connection of its own to the display,
since GTK can take its time to notice that it is gone. A `webxy` waits for
its window for 100 seconds at most, and only while its own display is there.
Then it hangs up: the host opens it no window, and it starts no host.

The host notes in its folder which version of the storage it took and for
which profile (`taken`). A put-back the proxy does not answer is tried three
times; after that the folder is left where it is and said to be. The next
host of the profile to start offers the proxy every folder so left, and
those of hosts that crashed, before it takes the storage out itself. The
proxy takes one only if no newer copy was put back since it was taken; one
it refuses is dropped, and that is said. A folder that says nothing of what
it holds is removed. The folders are under `$XDG_RUNTIME_DIR`, so they do
not outlive a logout or a restart of the machine.

While it runs the host watches its way to the proxy: the forward's `rex`
for another machine's proxy, and every five seconds the listening port for
this machine's. A forward that ended is opened again at once on the port it
had, which is where the engine looks for the proxy; this machine's proxy is
started again. The proxy is then met again: it answers with its certificate
and takes the token. A way that will not open is tried again every 30
seconds. While the proxy cannot be reached, or what listens there is not
the proxy, the windows say so under their address fields; what listens
there meanwhile is told nothing by the host or by the engine.

Ctrl+N in a window opens another on the empty page, with the address field
ready. The host opens it in the same drawing process, so no `webxy` is run
for it and none stays for it: it is one of the host's windows like the
others, the host does not end while it is open, and closing the window it
was asked from leaves it. No shell launched it, so it shows with no launch's
token. The other keys are Ctrl+L (the address field), Ctrl+R (reload),
Alt+Left and Alt+Right (back and forward) and Alt+P (picture-in-picture).

So one machine has the storage at a time, however many windows it has open.
A host on a second machine says who has it and runs without: what sites
store in its windows is not kept. `webxy --take` takes the storage from the
machine that has it, and what that one stored since it took it is then
refused when it puts it back, and said under its windows' address fields.
`--take` is the starting host's to do; given to a window that joins a host
it says so and does nothing. A host that says nothing for 90 seconds (a
crash, a closed lid) has lost its hold. One that comes back after another
machine took the storage and put it back meanwhile is told its copy is
stale, and says so under its windows' address fields. Cookies are not part
of this: every window on every machine has them at once.

The storage goes back only when the last window closes. After a crash, or
when the proxy could not be reached then, what was stored is in the host's
folder until the next host of the profile on that machine puts it back, and
is lost if another machine puts its storage back first or the machine
restarts.

### Passkeys and passwords

WebKitGTK has no WebAuthn. Where `webxy-vaultd` runs as a window opens, pages
get a `navigator.credentials` of webxy's, and the passkeys live in a KeePassXC
vault. `webxy-vault-core` is KeePassXC 2.8's own code, unmodified, with no
window code in it; `crates/webxy-vaultd/core/hook.cmake` adds it to KeePassXC's
build. The rules are the tests of `webxy-vault`'s `flow.rs`. What they rest on:

- KeePassXC's code tells every site that the user was verified, whatever the
  site asked for. So every use takes a finger, the vault's PIN or its password.
- The vault's password is typed into springchick's drawer and never into webxy,
  whose messages have no place for one. The drawer is a tool of the agent's
  (`docs/controls.md`), and for webxy it opens only when webxy's own drawer is
  told to use the password.
- fprintd tells every program of a match, whoever asked for the finger, and lets
  one program at a time hold the sensor. So `sc-fingerprint` counts nothing that
  came before its own claim, or the finger that opens the lock screen would
  approve the next passkey, and it waits for its turn when the sensor is held.
- A fingerprint sensor says yes or no and holds no key. The vault's key is in
  the core's memory from the first password until the agent ends, and is never
  written down.
- A PIN of six digits is found in no time by whoever can try them all. So its
  hash is in the vault itself, under this device's own name, where the vault's
  password comes first: it does not work before that is typed after a restart.
  The tries are counted over all requests, and after five wrong ones the PIN is
  off until the password is typed. One is offered on a device with a
  touchscreen, when what the password was typed for is done.
- KeePassXC's code also says that nothing framed the page. So the scripts go
  into the top frame only.
- The page's script can be read and changed by the page. The relay is in a
  script world of its own, and only that world has the message handler. webxy
  compares the origin it gives with the address the window shows.
- WebKitGTK gives a popup's page the scripts and message handlers of the page
  that opened it, and does not say which page a message is from. A manager given
  to the popup's view is ignored, and the one the view answers with is not used
  by its page. So each page is told a random mark in the relay's world as it is
  shown, and its messages count for the window that has the mark.
- A page can draw a copy of webxy's drawer but nothing above itself, so the
  drawer starts inside the address bar, joined to its key button. In a window
  too narrow for that it is a sheet at the foot, over a shade that covers the
  address bar too. A page that has the whole screen loses it as the drawer opens,
  and gets none while it is open.
- A page decides when a passkey is asked for. So neither a key nor a finger does
  anything in the half second after the question or what can be chosen changes,
  and an offer to save leaves the keyboard with the page until `Ctrl+Shift+L`.
- How fast a refusal comes would tell a page whether the person has a passkey
  there. So it hears nothing before the person has closed the notice that there
  is none.
- The agent goes by logind's `LockedHint`, which springchick sets. After
  logind's `Lock` signal the key is forgotten when five seconds go by without
  the hint.
- The agent turns away programs that are not the `webxy`, `pwdxy` or
  `pwdxy-window` beside it, and from the drawer those that are not the
  `springchick` beside it. Neither the agent nor the core can be read by another
  program of the user. A program that runs as the user can still start webxy, or
  draw a window that looks like it: this is no wall against malware in the
  user's own session.

Logins, in the same vault:

- The core matches a login to a site, on the scheme, the port and the host or
  one above it, and matches again before a password leaves it. KeePassXC's own
  matching is in its window code, and its list of the names that anyone can have
  a host under, as `github.io`, is years old. The agent says where those end,
  from the list that `webxy-proxy` has.
- webxy says which site it shows and the agent takes its word. The agent gives
  the logins of one site at a time and never the list, but a webxy that was
  taken over could ask for site after site.
- A login is offered once the site seems to have taken it: the page that comes
  next, or the same one, no longer asks for a password.
- A login is filled in with one press and no finger while the vault is open. It
  locks after ten minutes or a day without use, or not before a restart
  (`[vault] lock_after`: `10m`, `24h` unless set, `restart`). Locked, a login
  takes a finger or the vault's password as a passkey always does. The key stays
  in the core, or the finger could not open it again. The time is counted while
  the machine sleeps too.
- The page's own events do not count as the person typing, and the script that
  reads and fills forms is in the relay's world.
- An update leaves the old password in the entry's history, and is refused where
  the vault's settings keep none. Each save leaves the vault as it was in
  `<name>.old.kdbx`.
- KeePassXC checks that the file is the one it read, works on the key for a
  second, and then writes over whatever is there. It also says that it saved a
  file that the disk had no room for the end of. So `core/file.cpp` writes a new
  file beside the vault, whole, and swaps the two (`RENAME_EXCHANGE`), and swaps
  back when the old one is not what it read. KeePassXC itself can still write
  over what the core saved in that second.

The logins themselves are for `pwdxy`, which is a command and, with nothing
after it, a list in the terminal, and for the Passwords window (`pwdxy-window`).
Both are clients of the same agent. The rules are the tests of `flow/pwdxy.rs`.
What they rest on:

- Any program can run a command. So a terminal gets a finger's worth at a time:
  one login and one deed, asked for in the Vault drawer. Only names come freely,
  while the vault is open. The window needs no finger then.
- Only KeePassXC itself saves a placeholder, such as `{REF:P@T:Bank}`, or a text
  that it would change. A login with a placeholder gives another login's
  password, and the drawer names the one that was asked for.
- The agent starts the window itself, when somebody opens it, and hands it a
  connection made for it. A `pwdxy-window` that anything else started asks the
  agent for one and ends, whatever it says of itself: whoever started it could
  have put a library into it, or have become it after connecting.
- The window's environment is the agent's own. From whoever asks it gets one
  thing, the activation token, by which springchick knows where it was opened
  (`docs/window-blocks.md`); `REX_BLOCK` would say nothing, as springchick
  cannot read the environment of a program that has shut its memory. GL in the
  window takes no layer, driver or compiled shader from the user's folders.
- The drawer says which program ran the command, from `/proc`. A program can
  choose its own name, so that helps to recognise a request and proves nothing.
- A copied password is offered with `x-kde-passwordManagerHint`, which clipboard
  managers go by if they care to. After 30 seconds the agent withdraws its
  offer, which does nothing once something else was copied.
- The terminal's form for changing a login never has its password: it says
  "kept", and one that is made up is made up in the core.
- With the vault's recycle bin off, nothing is deleted. KeePassXC's code moves a
  deleted entry there as it is, so its passkey goes with it and no longer signs
  in.

What this does not stop, from a program that runs as the user:

- `LD_PRELOAD` puts a library into `webxy`, and the agent sees the right
  program: the logins of a site are open to it while the vault is.
- Where every program may trace another (`kernel.yama.ptrace_scope` is 0), one
  can trace the window in the moment before it has shut its memory.
- Whoever can restart the agent in an environment of their own has the agent,
  and the password that is typed next.
- springchick's control socket presses keys, in the Passwords window too.
- What is copied can be read by every program that reads the clipboard, and what
  is shown by every program that takes a picture of the screen.
- A program can ask again and again, and so keep the drawer busy.

The same vault on several devices (`webxy-vaultd --server HOST`):

- The proxy on `HOST` keeps a copy it cannot open, the three newest under
  `vault/PROFILE` in its state folder, and knows each by its SHA-256. A copy is
  taken only from a device that names the newest one, or two devices would write
  over each other. The rules are the tests of `webxy-vault`'s `sync.rs`.
- The agent asks nothing of the server after a restart until the vault's
  password is typed, but on a device with no vault yet, which gets the copy
  first.
- A file the agent has not seen is merged with the server's copy before it is
  sent: it may be an old one that was put back, which lacks what was added
  since.
- KeePassXC's merge takes the later version of a login whole, so a new title
  from one device would undo a new password from another. Here each part of a
  login, its passkey being one, is as it was set last since the last version
  that both devices had, and a login is in the group it was moved to last. The
  rules are the checks of `check_merge.py`, and `core/merge.cpp` says what else
  it corrects.
- Where two devices' passwords differ, the later one brings the name and the
  addresses that it was set with. Put together otherwise, a site would be
  offered a password that was set for another.
- That last version is found in the login's history, and so is a password that
  lost. So a vault whose settings keep no history is not shared, and where they
  keep very little an old password can come back.
- Which of two devices' changes came last is told by their clocks. With a wrong
  clock the older one can win.
- The header of a vault says how long to work on the password and in how much
  memory, before anything vouches for it. The agent refuses a copy that would
  keep the core busy for ever or take a phone's memory, and one with anything in
  that header that KeePassXC does not write.
- The proxy gives the vault only to what greets it as `vault`. A page's engine
  that was taken over speaks by way of webxy, which greets as its window, and
  does not get it. `webxy` itself has the device's token, so this is no wall
  against it.
- A vault whose password was changed leaves up to three older copies on the
  server, and `<name>.old.kdbx` on each device, that the old password opens. The
  other devices ask for the new one in the drawer.
- `HOST` is reached with `rex forward`, which needs a session there. One that
  the agent made for it is labelled `webxy-vaultd` and ends when it is empty.
- `rex cp` writes nothing where less than 2 GiB would stay free, so a new device
  cannot add itself to a server that is that full.

What a merge does not do:

- A group has no history, so of two changes to one the later is used whole.
- A new address or name that one device gave a login gives way to a new password
  from another, even an older one. It is in the login's history.
- A one-time code is merged by itself, as a new one would else be lost to a new
  password from another device. So is a field that the password only names
  (`{S:Field}`). Either can end up beside the other device's address.
- Of two passkeys made in one login on two devices that had not met since, the
  later is used. The other is in the login's history, where no site finds it.
- A login deleted for good is gone with all its versions, unless it was changed
  after that. A history that was emptied comes back from another device.
- The vault's settings, how its password is worked on among them, are each
  device's own. The server's copy has those of whoever sent it last.

Tried and left: the password in webxy's own drawer, as webxy runs the pages;
KeePassXC's browser protocol, as the approval would be a KeePassXC window; and a
vault of our own in Rust, as its format and its cryptography would be ours to
get right.

On NixOS, `programs.springchick.vault.enable` sets it up, the Passwords app too,
and `programs.springchick.vault.file` says where the vault is,
`~/Passwords.kdbx` unless set. Make that first, in KeePassXC or with
`keepassxc-cli db-create -t 1000 -p ~/Passwords.kdbx`, where `-t` is how many
milliseconds a password takes to try, then run
`systemctl --user start webxy-vaultd`; later logins start it. With
`programs.springchick.vault.server` a device shares the vault, and gets it from
there if it has none; the server has `programs.springchick.webxy-proxy.enable`
and `users.users.NAME.linger`. `nix/vault-core.nix` is KeePassXC as nixpkgs has
it, with nixpkgs' security patches, and runs the two checks in `core` as it
builds. The agent is not restarted by a rebuild, as it would forget the key.

To try it from a checkout, with a vault made for it:

```bash
cmake -S <keepassxc 2.8.0 source> -B build \
  -DCMAKE_PROJECT_KeePassXC_INCLUDE=$PWD/crates/webxy-vaultd/core/hook.cmake
make -C build webxy-vault-core
webxy-vaultd --vault test.kdbx --core <the built webxy-vault-core>
```

`check.py` and `check_merge.py` in `crates/webxy-vaultd/core` try the core
alone, and `crates/webxy-vaultd/trial/run.py` the whole of it, springchick,
`sc-lock` and `pwdxy` too, in a hidden sway with a sensor and a logind that are
made up. springchick finds the drawer by `crates/webxy-vaultd/share/vault.toml`,
in `springchick/controls` of a data directory. `trial/sync.py` is a server and
devices that share a vault. Run the checks `vm-vault` and `vm-vault-sync` too.

Not there yet: packages for other systems than NixOS, passkeys offered in a
form's fields (conditional mediation, which pages are told is missing), passkeys
in frames, logins in frames or in a page's shadow trees, a list of sites never
to offer for, and making up a password in a page. No interface changes or
removes the PIN.

### Video

A page that asks for the whole screen gets it without the address field and
the notices.

Alt+P, or the button beside the address field once a video has started,
floats the page's video in a panel over every workspace, and the same again
brings it back. A site's own button does it too: `webxy` gives pages the
standard API (`requestPictureInPicture`), which the GTK build of the engine
is compiled without. The panel is a window titled "Picture-in-Picture",
which springchick floats as it does Firefox's. `pip.js` moves the page's own
`<video>` into it and leaves a black one of the same size, and `pip.rs` is
the window. Closing the panel stops the video; the button beside that takes
it back playing.

A popup's page has its opener's message handlers (see above), so a message that
a video started says nothing of whose it was. The page keeps that in `webxy`'s
script world, and `webxy` then asks each page that shares the handlers.

GStreamer picks the decoder. With the Nix package that is the GPU's (VA-API,
`vah264dec` and its like, ranked just above the software ones) for what the
GPU can decode, and software for the rest. With two GPUs it is the first
one's, whichever draws. Two variables reach the engine through `webxy`:
`WEBKIT_WEB_RENDER_DEVICE_FILE` is the GPU that draws (`/dev/dri/renderD129`)
and `GST_PLUGIN_FEATURE_RANK` changes the decoder
(`varenderD129h264dec:MAX`). `GST_DEBUG=GST_ELEMENT_FACTORY:4` has the host's
log name the one in use.

### What comes from outside, and what was weighed and left

The code's comments do not repeat this document. What its tests cannot
hold and no single line explains is here.

From outside:

- hudsucker, which the proxy reads requests with, listens on TCP alone.
  That is why the TLS port carries what it let in to a port of loopback.
- An engine may not read site storage that a newer engine wrote, so each
  copy names the engine that wrote it.
- The Rex server starts a whole plugin again when a ping to it is
  unanswered for five seconds. The plugin therefore reaches the proxy on a
  thread of its own.
- GTK presents an activation token of its own making first when its
  process has the focus. Both `webxy` and springchick's claim of a window
  for a launch allow for it.
- Printing panics when no one is left to read, and a host that ends so
  loses the storage it has out. `webxy` therefore writes to its log only.
- Other users of a machine can read a process's arguments, so the token,
  the pin and a page's report go by the environment or by standard input.
- The engine gives a video a new media session in another document. What the
  person's click allowed is lost with the old one, and a video with sound is
  then stopped at the next change of its sound track or volume (seen on
  nrk.no). `play()` during a click allows it again.

Weighed and left:

- An `https://` proxy named to the engine. GLib has one (`GHttpsProxy`),
  but the engine would hold the token and check the proxy's certificate by
  address against the authorities it trusts for sites. Not run.
- A key for the proxy's certificate worked out from the token. The token
  could then never be changed without the certificate (S2 of the review).
- An authority for the proxy with a certificate under it. A certificate
  under an authority is known by a name, and the proxy is reached by many.
- A browser started with `--kiosk` for a block's server. It asks for the
  whole screen, which a web block's window is not given, and LibreWolf 162
  refused it stops painting once its window has lost the focus and has it
  back.
- A window whose token never came, given to the one launch still without a
  window. Such a process also opens windows no launch asked for (a dialog,
  its own new window, a link another program opened), and one of those
  would take the block of a page still on its way.
- Following a `state_changed` without asking the block. The event has no back
  and forward, and the first one after a gap would hide a `navigate` lost in
  the gap; `state` has both.
- One window that leads, chosen by the block; every page change as a
  `navigate`; catching up when a window gets the focus.
- The end a script gave its cookie. The proxy cannot see it, and ending
  such a cookie with the session would end a login a script keeps after a
  day off.
- A picture-in-picture panel known by the name its page gives the window.
  The engine tells an app an empty name, so it is known by its address.
- The storage a host left behind, offered back under the engine that
  wrote it. The host does not know that; it names its own engine, which
  differs only if the package changed in between, and the newer name is
  what opens it next there anyway.

### Not there yet

- Site storage is whole-folder and one machine at a time (the spec's step
  4). It is WebKit's own layout, so another engine could not read it, and it
  travels whole and unpacked into memory each time.
- Open tabs and history are not kept on the server for a plain window; one
  window is one page. A block's window keeps its page in its block (below).
- The relay listens on `127.0.0.1`, where any user of the machine can
  connect. Without its secret they are answered 407, but the port is not
  the owner's alone as a socket in a folder would be; the engine takes no
  such proxy.
- The engine's trust rests on `NIX_SSL_CERT_FILE`, which nixpkgs' GnuTLS
  reads.
- Sound and video are GStreamer's: the Nix package puts its plugins (base,
  good, bad, libav) on `webxy`'s plugin path. Without a sink for sound
  WebKit's page process aborts on the first media element, so a `webxy` run
  from a build tree needs them on `GST_PLUGIN_SYSTEM_PATH_1_0` too.
- A panel has no captions that a site draws itself, and a page floats one
  video at a time. A video in a shadow root does not bring the button up;
  Alt+P finds it.
- A `<video>` without `controls` that goes to the whole screen by itself,
  not with a player around it, is black there. It is the engine's, with
  `webxy` changed or not.
- Protected video (Netflix and its like) does not play: the engine is built
  without encrypted media.
- Two GPUs were not tried.
- Only the Nix package has `webxy`, `webxy-proxy` and `webxy-block`;
  `packaging/nfpm.yaml` does not, since the trust needs nixpkgs' GnuTLS.
- The proxy fetches from any host and port the server can reach, its
  loopback included (so a dev server there opens). That is not only for
  someone with the token: any page open in a window can have the engine
  ask for `http://127.0.0.1:PORT/` there, as it could on the machine of an
  ordinary browser, but here it is the server's loopback and not the
  machine's that draws. A `CONNECT` that is neither TLS nor HTTP is passed
  through as it is.
- A cookie a script makes is kept for its host under `Path=/`: the proxy
  cannot see the path or domain the script gave it, nor its end: it is kept
  for 400 days, and does not end with the session. `Set-Cookie` on a
  WebSocket's handshake is not kept, and the handshake goes without cookies
  that are not ASCII.
- A cookie's bytes that are not ASCII are kept and sent back as they came.
- After the proxy restarts it no longer knows what each open window holds,
  so a cookie that a site or a script ended before the restart can come
  back from such a window. One that ended with the browser session as the
  proxy started does not.
- When a browser session ended is judged, across a restart of the proxy,
  from when the cookies were last saved: at each change and at a graceful
  stop. A proxy that crashed after use that changed no cookie may end the
  session early.
- An `http` page's script can still replace a `Secure` cookie that scripts
  may read where the engine lets it: the proxy sees the new value only on
  the next `https` request, as a script's change. The proxy's own rule
  covers what the engine does not hold or was not sent.
- The public suffix list is a copy in the crate
  (`crates/webxy-proxy/public_suffix_list.dat`, MPL-2.0), as old as its
  last update.

## A web page as a block

Three programs make a page a block of a Rex session: `webxy-block` keeps
the block on the Rex server's machine, `webxy --block` is its window on the
machine that shows it, and springchick starts that window for each page of
a session it has attached and puts it in a column.

### The plugin

`webxy-block` is a Rex block plugin (`crates/webxy-block`), creator
`org.fjordxy.web`, flavor `org.fjordxy.web.page`. It runs on the Rex
server's machine. It draws nothing: it keeps each block's page (address,
title, the window's back/forward list and a revision that counts its
changes) and tells a window how to reach the proxy that holds the profile.
One block is one page.

The server's `init.lua` declares it. `command` is a list with the program's
absolute path; `settings` may be left out, and these are its defaults:

```lua
rex.plugin {
  name = "web",
  command = { "/absolute/path/to/webxy-block" },
  settings = { listen = "127.0.0.1:7298", profile = "default" },
}
```

`rex config reload` starts it. A setting it cannot use (an address that is
not `ADDRESS:PORT`, a profile that is not letters, digits, `-` and `_`, a
name it does not know) makes it refuse to start, and `rex server status`
shows its words.

```bash
rex block types                                   # org.fjordxy.web.page, available
rex block new -s SESSION --json org.fjordxy.web.page '{"url":"https://example.org/"}'
rex block new -s SESSION org.fjordxy.web.page     # about:blank
rex block call -s SESSION -b BLOCK state
rex block call -s SESSION -b BLOCK navigate '{"url":"https://example.org/a"}'
rex block call -s SESSION -b BLOCK report '{"url":"https://example.org/a","title":"A","session":"…"}'
rex block call -s SESSION -b BLOCK proxy
rex events -s SESSION --json                      # state_changed, navigate_asked
rex block close BLOCK
```

- `url`, the one option, and `navigate`'s take `about:blank` or an address
  that starts with `http://` or `https://`, of at most 8192 bytes. Anything
  else is `bad_request`, with the reason.
- `state` answers `url`, `title`, `session`, `revision` and `asked`, the
  revision of the last `navigate` (0 when there was none).
- `report` is the window's: what the page now is. Its `url` is held to the
  same rule as `navigate`'s, and its `session` must be standard base64. It
  may say `base`, the revision the window last knew; a report with a `base`
  from before the last `navigate` takes nothing and is answered
  `{revision, stale: true, url}`. One without `base` is taken. When two
  windows of one block report, the last report is what the block keeps, and
  the other window follows it (below). A `title` left out stays
  while the address does and is forgotten with it (one longer than 1024
  bytes is cut); a `session` left out stays. A report of what is already
  stored changes nothing. Otherwise the revision goes up by one and
  `state_changed {url, title, revision}` is sent, never with the session.
- `navigate` is anyone's: it stores the address, forgets the title, keeps
  the session, and sends `navigate_asked {url, revision}`, which the window
  follows, and `state_changed`. Asked for the address it has, it asks again.
- `proxy` answers `address`, `state`, `pin`, `ca_pem` and `profile`. If
  nothing listens on the address it starts `webxy-proxy` (the one beside
  `webxy-block`, else from the server's `PATH`) with the settings' `--listen`
  and `--profile`, in a process group of its own, its output in `proxy.log`
  in the plugin's state folder, and waits up to five seconds. `state` is the
  proxy's state folder, where the pin and `ca.pem` are read. It is the same
  for both since the proxy inherits the plugin's environment, and the plugin
  the server's. No token is answered: the window has its own ("Webxy", above),
  and says it only to what answers with the pin. The proxy outlives the
  plugin and the server.

Each page is written to `block_<uuid>.json` in the plugin's state folder
(the `state_dir` of the server's hello:
`…/rex/servers/<id>/plugins/state/web`) on every change, and into the
server's snapshot when it asks. A block returns as the newer of the two, so
its page survives a planned restart, a stop and start of the server, and a
crash of the plugin, which the server does not snapshot before. Closing the
block removes the file.

### The window

```bash
webxy --block block:UUID [--server ENDPOINT]
```

`--server` is the block's Rex server as `rex -S` takes it; left out, it
is `$REX_SERVER`, or rex's own. `webxy` is told no session: Rex takes a
block's ID for the session that has the block now, so a page moved to
another session is the same window. An address, `--window`, `--proxy`,
`--token`, `--pin` and `--take` do not go with `--block`. `webxy`
speaks to Rex by running `rex` (`$WEBXY_REX` if set, else the one on
`PATH`), never starting a server that is not there, and nothing secret is
ever given to it.

- The `webxy` that is run asks the block for its `proxy`, which says which
  profile's host to join or start. The host says the token at the address
  only to what answers with the certificate of the pin the block gave, as
  for any proxy, and the engine trusts the authority the block gave. A block's window on the machine of its Rex
  server joins the same host as a plain `webxy` there on the same address.
- A server reached over a Unix socket is this machine's and its proxy is
  reached at its address. Any other server is another machine's: the host
  carries a free port of this machine to the proxy's with `rex forward
  open`. Rex keeps a forward in a session and ends it with that one, but
  the way to the proxy is the server's: the host opens it in the session of
  the page it was started for or, once that page is gone, in any that `rex
  ls` lists. A way that closed is opened again before the proxy is told
  anything, and so before each try at putting the storage back.
- The window opens on the block's `state`: the address and, when the
  engine can read them, back and forward. What it browses to it tells the
  block with `report`, at most twice a second and off its main loop, with
  the revision it is based on. A report that fails is sent again, 1 to 30
  seconds apart, until the block takes it or a newer one replaces it. The
  last one at closing gets one try, and a host that is ending waits ten
  seconds at most for all of them. Told that a report was stale, the window
  goes where its block was asked to go.
- The host follows `rex events --all --json`, once for each server with a
  window. `navigate_asked` makes the block's windows load the address, also
  when it is the one they have. While
  the stream is down the window says under its address field that its server
  is not answering, and the host tries again.
- The host asks for a block's `state` when Rex says that the block closed or
  was made (a move is both), and for that of every block of a server when a
  session there ends or the stream has held for five seconds. The window of a
  block that `rex` does not find, asked twice, closes; any other goes where
  its block is by then. Only the last answer counts, and a server or a
  plugin that gives none closes no window.
- Every window of a block shows the same page: a window follows what another
  reports. A `state_changed` newer than what the host knows has it ask for
  `state` once the block's address has been still for a second. The window
  goes there with the block's back and forward, and takes no focus. It stays
  if only the title or the history is new.
- A window that followed says nothing of where it lands or what the page then
  does, until someone uses it: a key (not a modifier alone), a click or a
  touch, in the page or in the bar. Two engines can land apart from one
  address, and would otherwise send each other on for ever. From then on a new
  address is reported. A new title or history at the same address is told
  only by the window whose report gave the block the address.
- After a `navigate`, and for a new block, any window may report until one
  has. A window that opens on a page already reported is one that followed.
- While a window has a report on its way it follows nothing, and then only
  what is newer than the answer. A load someone started in it ends first. A
  report that crosses what the window is told to follow stands.
- A page that asks whether to leave it does not keep a window from following:
  what was typed there is lost. An address half typed in the address field
  stays.
- Ctrl+N, or a link that asks for a new window, makes a page in a window of
  its own, so the new window is a block too and is kept with the session.
  Under springchick the host runs `springchick page`, with the page's block as
  `REX_BLOCK`, and springchick opens the window beside that page's
  ([window-blocks.md](window-blocks.md)). Elsewhere, and when that command
  fails, the host asks Rex: `rex api call -s BLOCK session.new_window` with a
  `org.fjordxy.web.page` block; where there is no springchick it opens the new
  block's window itself. The `webxy` that was run tells the host whether a
  springchick answers on its socket (`$SPRINGCHICK_IPC_SOCK`, else
  `$XDG_RUNTIME_DIR/springchick-ipc.sock`). If Rex refuses, the window says so
  under its address field and nothing opens.
- A window a script opens (`window.open`, a form with a target) is no block:
  the page that opened it holds on to it, and a login's popup answers its
  opener and closes itself, which only a view of the same engine process can.
  It is not kept with the session. One asked for with a size is a dialog of
  the window it came from.
- The host presents a new window with the token the `webxy` that was run
  sends along: `XDG_ACTIVATION_TOKEN`, else under springchick the answer to
  `springchick token`. That is how a compositor knows whose window it is
  among the windows of the one drawing process. GTK presents the window
  first with a token of its own making when the process has the focus.

### In springchick

springchick shows a page block of an attached session as a column of the
session's workspace, as it shows a terminal block: in the session's reading
order, stacked under the block a vertical split puts it under, and a session
that holds only pages is listed and attached like any other. A block is a
page by its `creator_name`, `org.fjordxy.web`. What a page has in common with
every other window is in [window-blocks.md](window-blocks.md).

Its window is `webxy --block BLOCK [--server ENDPOINT]`, started once for
each block as an app is launched, the `webxy` beside the compositor's binary
or else from `PATH`. `--server` is left out for the server at
`$XDG_RUNTIME_DIR/rex/server.sock`. The window is the block's by the
activation token of its launch. One process draws every page, so while one is
on its way a new window of that process waits (a quarter of a second at most)
for a token that is a launch's, and one GTK made for itself does not end the
wait. A window that waited it out is no page: an app's window, as a plain
`webxy` that joined the host is, and as a dialog of the drawing process is.
It never takes the block of a page still on its way.

```bash
springchick page example.com    # ok block:…  a new page in the workspace's session
```

`page` takes what the omnibar takes as an address (`example.com` is
`https://example.com`) and asks the session's server for a new window
holding one page block (`session.new_window`, where a new shell goes too).
It opens beside the window it is asked from, else beside the focused one. It
answers `err` with the reason when the address is none, there is no Rex
server to make a session on, the session's machine is not answering, or the
server has no `org.fjordxy.web` creator.

The omnibar has one row for a typed address, which opens it in the browser
that opens links (`x-scheme-handler/https` in `mimeapps.list`). When that
browser is webxy (`webxy.desktop`, which the package installs for `http`
and `https` links and nothing else), the address opens as a page of the
workspace's session, on the side asked for. When the server makes no page
(it has no `org.fjordxy.web` creator, or does not answer in five seconds),
that is said and the address opens in a plain window of webxy.

What another program opens is a page too: `webxy [ADDRESS]`, which links go
to and the browser's icon runs, asks springchick for one as `page` does and
ends. Where no springchick runs, as on a server you are on from another
machine, it has the server of the Rex terminal it runs in (`REX_BLOCK`) make
the page, and the springchick that shows the session opens it beside that
terminal. It opens a plain window when there can be no page, and with `--window`,
`--proxy`, `--token`, `--pin`, `--take` or `$WEBXY_PROXY`. `webxy` itself goes
nowhere with a path or an address of another scheme (`file:`, `mailto:`): it
is not searched for.

- The window of a block that is closed on its server (`rex block close`) is
  `webxy`'s to close, as a terminal's is `termxy`'s. springchick doesn't: a
  block on its way to another session looks closed for a moment. It never
  stops the launch's scope either, which holds every page.
- After a restart of springchick the attached sessions' pages come back as
  their terminals do, each on its block's page with its back and forward.
- A block whose plugin is down (`availability` in the view) keeps its
  window; `webxy` waits for it. A detached block is in no view and gets no
  window.
- A page's launch is waited for while its `webxy` runs, two minutes at most:
  a first start takes the storage and may open a forward. A window that came
  later would be an app's, so `webxy` gives up before that. A `webxy` that
  ends without a window, or shows none in that time, is given up on, and
  said once. A window that goes by itself is not started again.
- On a remote session a page's window dims and refuses keys while the
  machine is not answering, as a terminal's does, also while another page
  of the session is still on its way. `webxy` there still has to
  reach the proxy, through its forward.

### Trying it

Everything from a build tree, on a Rex server of its own:

```bash
nix develop --command bash -c 'cargo build --workspace'
# init.lua of the server: the plugin, as above, with target/debug/webxy-block
SPRINGCHICK_WINIT_SIZE=1920x1080 REX_SERVER=unix:///path/server.sock target/debug/springchick &
WAYLAND_DISPLAY=springchick-0 REX_SERVER=unix:///path/server.sock target/debug/termxy &
# on a session's workspace (the terminal key makes one):
target/debug/springchick page example.com
```

`termxy` binds `$XDG_RUNTIME_DIR/springchick/term.sock` itself when no
socket unit hands it one. With no display, the nested compositor runs
inside a headless sway (`WLR_BACKENDS=headless WLR_RENDERER=gles2 sway`).
With `WLR_RENDERER=pixman` the nested springchick draws with llvmpipe,
and Mesa then crashes it on the first buffer of a `webxy` window, which
comes from the GPU.

### What was seen to work, and what was not tried

Seen in a nested springchick (winit, columns, 1920x1080, `dpi` 1 and 2) on
a Rex 1.0.2 server of its own, all on one machine, launches without systemd
scopes: a terminal and pages as columns of one session; `springchick page`
and an omnibar row that has since gone; several pages asked for at once, with a page in
focus and without, each window its own block's; one host, one drawing
process and one hold on the storage for all of them; `navigate` and the
page's own address field, each told to the block; `rex block close` closing
one column; closing a window by hand, and the last one ending the session;
a restart bringing terminals and pages back; the page
whose `webxy` started the host closed and a new page opened after; a `webxy`
slow to show its window; a plain `webxy` joining the host; a layout as the
package installs it, with `webxy` a wrapper around `.webxy-wrapped`.

Limits, plainly:

- Only unit-tested: a block whose plugin is down, a detached block, a page
  stacked under a vertical split, a session of pages alone, a remote
  session's dimming.
- A session on another machine has since been tried across two machines;
  what was seen there is not written down here. Before that, `webxy` alone
  was run against the same server under another name, which makes it open
  the forward.
- Launches through `systemd-run` were not tried: the nested run had no user
  manager. With one, the host and the engine live in the scope of the page
  that started them, so every page of the profile shares that page's scope,
  its accounting and its limits; the later pages' own scopes hold only the
  small `webxy` that was run.
- What changes while the host's events stream is down reaches the window five
  seconds after the stream is back; a `navigate` also with the answer to the
  window's next report.
- Not in step between windows: scrolling, forms, a video's position, zoom and
  site storage. A site that keeps its login in localStorage can be logged in
  on one machine and not on another.
- A page that is followed is loaded again, with GET. One that answered a form
  can look different there, and an address that acts when it is opened (log
  out, unsubscribe, a login's one-time code) acts once for each window. The
  second of stillness spares the other windows most steps of a login, not all.
- A page whose address changes more than once a second is followed when it
  stops.
- After a restart, the title a block keeps changes again only once its window
  goes to another address: no window that is open then has reported it.
- A `webxy` from before windows followed each other reports, and does not
  follow.
- A report the block refuses for good (a page that is at no web address)
  is tried again every 30 seconds until the page changes or the window
  closes. The window follows nothing meanwhile.
- A line of the engine's output that is not UTF-8 ends the host's reading
  of the windows' process: it then hears of no more reports or closed
  windows.
- The proxy outlives the plugin, the server and springchick. Nothing stops
  it.
- A token that comes later than the quarter second finds its window already
  placed as nobody's. Its page is then given up on as one that showed no
  window, and comes back when the session is attached again.
- A plugin's own `bad_request` reaches a client as `internal`; it says
  `invalid_input`, which the server passes on as `bad_request`.
- The session may be 1 MiB, but a Rex request may be 1024 KiB in all, so a
  report with one much over 1000 KiB never arrives. It is checked to be
  well-formed standard base64 and not decoded.
- `proxy` says the profile of the settings. A proxy that already listened
  there, started by hand with another, is not asked which it has.
- The address is the server's loopback: a window elsewhere reaches it
  through `rex forward`, and the TLS is the window's with the proxy, inside
  the forward.
- The storage goes back through the forward too. springchick ends the last
  page's session two seconds after its window, and what is not there by
  then is sent again, whole, through another session. When the server has
  no other, the folder is left for the profile's next host; for as long as
  the hold of the one that ended lasts, 90 seconds at most, a page opened
  there is told that the storage is in use and keeps none.
- A page whose storage takes longer to arrive than `webxy` waits gets no
  window, unless it is asked for again while the storage still comes.
- A `webxy` that was started just before springchick ended, and gets going
  only when the next springchick is up, opens its window there: an app's,
  beside the page's own.
- A `webxy`, a `webxy-proxy` and a `webxy-block` from before the pin do not
  work with ones from after: the plugin's answer has no pin for the window,
  or the proxy answers in the clear and is told nothing. The same goes for
  ones from before each machine had its own token. Update the three together
  on each machine.
- A block's file stays if its session is deleted while the plugin is not
  running.
- `WEBXY_BLOCK_LOG=FILE` in the plugin's `env` logs every line read and
  sent, cut at 2000 bytes.
- Run against rex 1.0.2 (API revision 47), 1.1.0-preview.1 and
  1.1.0-preview.4 (69). 1.0.2 drops the flavor's `ui`
  (`["org.fjordxy.web"]`); 1.1.0 passes it to clients.
  That a block's ID stands for the session that has it was seen in two
  snapshots of 1.0.2 (3275, 3291) and in 1.1.0-preview.1 to preview.4.
- The plugin protocol has no public description; this follows what the two
  servers were seen to do.

## A block's server

A terminal block whose program listens on a TCP port can be opened as web:
its server shown in a browser window of its own, in a column, under a band
of the shell's with back and forward. A prototype; `feat/web-block`.

## What happens

1. `rex forward open --url-only --session SESSION BLOCK` carries a free port
   on `127.0.0.1` (`--port=N` when a forward that ended is opened again) to
   the block's server and prints its URL. Rex keeps the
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
open, with its band. Opened as web again, the block gets a new forward on
the same local port and its window the focus, never a second browser;
reload the page if it does not come back by itself. Every forward ends
with the compositor.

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
springchick web block:…         # open it; asked again, focuses its window,
                                #   with a new forward if that ended
springchick web block:… 8000    # one port of several
springchick web                 # what is open: BLOCK STAGE WINDOW URL
springchick run close-app       # close the focused window; the forward stops
rex forward ls -A               # the tunnels Rex holds
```

The block must be in a session the shell has attached, or one its last
search found.

## Not there yet

- No band outside columns: on a phone the window opens bare.
- The forward listens on `127.0.0.1`, which anything on the machine can
  reach. Tighter: `rex forward new -L /path.sock:…` and a browser that talks
  to a Unix socket.
- The browser is `librewolf` from `PATH`, with no option to change it.
- A second window of the same browser (Ctrl+N) is not the block's.
