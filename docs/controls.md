# The controls

The controls are the drawers that open from the status icons. Each one is
backed by a small service, called a tool. A tool runs as one process per user
and owns its state. Anything that shows or drives it connects as a client: a
shell's drawer, the drawer in a terminal, a command line or a script. Clients
draw the model the tool sends and send back what was picked. They never
change anything themselves.

Arne designed this. One document, "controls as services", covers how the
parts talk. Each tool has a spec of its own (Wi-Fi, Tailscale, Power,
Agents, Bluetooth, Sound, Displays), but for Switches, which has none. The clock's drawer has a spec too, but
no tool: the shell draws it with these crates. The generic model is at
<https://fjordxy.azf.no/controls/model/>.

## The parts

| crate | holds |
|---|---|
| `sc-controls-model` | The model every drawer has, the protocol between a tool and its clients, and the manifest that lets a tool be found. |
| `sc-controls-server` | The tool's side of the socket. It publishes the model to every subscriber and passes the tool whatever a client picks. |
| `sc-controls-client` | The client's side of the socket: connect, subscribe, call. |
| `sc-controls-wifi` | The Wi-Fi tool, `org.springchick.wifi`: a state machine with no D-Bus code in it, the NetworkManager backend it runs on, and the service binary. |
| `sc-controls-tailscale` | The Tailscale tool, `org.springchick.tailscale`: a state machine with no socket code in it, the backend that talks to tailscaled's LocalAPI, and the service binary. |
| `sc-controls-battery` | The Battery tool, `org.springchick.battery`: a state machine with no D-Bus code in it, the backend for UPower, power-profiles-daemon and logind, and the service binary. |
| `sc-controls-agents` | The Agents tool, `org.springchick.agents`: a state machine with no socket code in it, the backend that talks to the Rex servers of the sessions a shell has attached, and the service binary. |
| `sc-controls-bluetooth` | The Bluetooth tool, `org.springchick.bluetooth`: a state machine with no D-Bus code in it, the BlueZ backend with its pairing agent, desktop notifications for low batteries, and the service binary. |
| `sc-controls-sound` | The Sound tool, `org.springchick.sound`: a state machine with no PipeWire in it, the backend that follows PipeWire with `pw-dump` and changes it with `wpctl`, and the service binary. |
| `sc-controls-displays` | The Displays tool, `org.springchick.displays`: a state machine with no Wayland or D-Bus code in it, the backend for the compositor's wlr-output-management and logind's backlight, and the service binary. |
| `sc-controls-switches` | The Switches tool, `org.springchick.switches`: a state machine with no bus in it, the backend for NetworkManager, BlueZ, logind, feedbackd, gsettings and springchick's own socket, and the service binary. |
| `sc-controls` | The command line, a client for any installed tool. `sc-controls wifi` opens the Wi-Fi drawer in the terminal, and `sc-controls wifi connect fjordnett` runs one of its verbs. It has no tool names built in. |
| `sc-controls-shell` | The shell's half of a drawer, without any drawing: selection by row id, keys, the prompt's text, scrolling and layout. It also holds everything about the clock's drawer except the painting. |
| `sc-controls-skia` | Paints the drawer, the clock's drawer and the rail icons with Skia, from that layout. |

`sc-compositor` links the model, the client, the layout and the drawing. It
reaches the tools over their sockets, like any other client. Beside a wide
output's rail a drawer hangs by its icon. On a phone the icons are a toolbar
under the recents, and a drawer is a sheet over it, as wide as the screen
allows with rows a finger picks (`sc_controls_shell::Fit`).

## Build, test, look

Everything runs in the nix devshell.

```bash
nix develop --command cargo test --workspace
nix develop --command cargo run -p sc-controls-skia --example preview
nix build            # springchick, with the tools, the command, manifests and systemd units
```

The preview writes the scenarios from the specs to `target/preview` as PNGs,
in both themes and with every icon state. The Wi-Fi drawer's files are named
after their scenarios, the Tailscale drawer's are `ts-*`, the Battery drawer's
`bat-*`, the Agents drawer's `ag-*`, the Bluetooth drawer's `bt-*`, the
Sound drawer's `snd-*`, the Displays drawer's `dsp-*`, the Switches
drawer's `sw-*` and the clock's `clock-*`.

## A tool

A tool listens on `$XDG_RUNTIME_DIR/springchick/controls/<name>.sock`, a
socket that only its user can open. systemd starts the tool the first time
something connects (the units are in `crates/sc-controls-wifi/systemd/`).
Clients find a tool by its manifest, which sits under `springchick/controls/`
in the XDG data directories:

```toml
id = "org.springchick.wifi"
name = "Wi-Fi"
socket = "wifi.sock"
icon = "wifi.svg"
```

Both sides write lines of JSON over the socket. A client calls and the tool
replies. A client that has subscribed also gets the whole model each time it
changes, or `null` when there is nothing to control:

```
→ {"id":1,"call":"describe"}
← {"id":1,"ok":{"id":"org.springchick.wifi","v":1,"methods":{…}}}
→ {"id":2,"call":"subscribe"}
← {"id":2,"ok":null}
← {"event":"model","model":{"title":"Wi-Fi","sections":[…],"verbs":[…],"icon":{…}}}
→ {"id":3,"call":"visible","args":{"open":true}}
→ {"id":4,"call":"act","args":{"row":"fjordnett","verb":"connect"}}
← {"id":4,"ok":null}
→ {"id":5,"call":"answer","args":{"row":"fjordnett","text":"…"}}
→ {"id":6,"call":"cancel","args":{"row":"fjordnett"}}
→ {"id":9,"call":"set","args":{"row":"volume","level":0.58}}
→ {"id":8,"call":"sessions","args":{"sessions":[{"id":"session:…","server":"/run/user/1000/rex/server.sock","place":"ws 2"}]}}
← {"id":7,"error":{"code":"unknown_row","message":"no row \"x\""}}
```

The error codes are `bad_request`, `unknown_row` and `method_not_found`.
`set` is checked like `act`: a row that isn't in the model is an
`unknown_row`, and a level that isn't a number is a `bad_request`.

A tool that is running but has nothing to show sends a model that only says
why: `{"title":"Tailscale","absent":"tailscaled isn't running"}`. A shell
then hides the tool's icon and shows the reason next to its name in a
launcher. With `"unlisted": true` the tool is left out of the launcher too.

The shell handles some verbs itself. A verb with `"shell": "copy"` or
`"open"` is never sent to the tool. The shell copies or opens
`values[verb.id]` of the selected row, and the row shows `copied` or `opened`
for a moment. Only http(s) links are opened. A verb with `"shell": "focus"`
goes to the place that `values[verb.id]` names, a Rex block, and closes the
drawer.

Some fields change how a row looks or behaves:

- A row with `choice` shows the option at `index` between chevrons, and its
  `h` and `l` verbs step through the options. With `current` as well, the
  choice is one too disruptive to make on every key: `h` and `l` only move
  `index`, and the row's Enter verb applies it. While `index` and `current`
  differ the choice and its small print are amber, and the footer says
  `h/l pick` where it otherwise says `h/l change`.
- A row with `qr` has that text drawn below it as a QR code, black on white.
- A row with no verbs is only there to be read, and the selection skips it.
- A row with `key` can be picked with that key from anywhere in the drawer,
  the same as pressing Enter on it. The key is shown in a box at the end of
  the row.

A prompt asks in one of four ways, by its `kind`:

| kind | the shell draws | keys |
|---|---|---|
| `text` (the default) | a field, dots for what is typed when `secret` | ↵ sends `answer(row, text)`, esc `cancel(row)` |
| `number` | a field that takes digits only | the same |
| `compare` | `code`, large, with the question | ↵ sends `answer(row)` with no text, esc `cancel(row)` |
| `show` | `code` to type on another device, its first `entered` digits lit | esc only |

A code is in the model because it is there to be seen. What is typed in
answer goes out in `answer` and never comes back in a model.

A row can also show a number as a picture. With `level`, from 0 to 1, it
gets a meter under its name. The meter is red when the level is in its lowest
ninth and amber when it is in its lowest third, like the battery icon. With
`series`, a list of `[time, percent, charging]` readings, a chart takes the
row's place. The readings are spaced evenly, so only time that has readings
takes up room. A tick marks any gap more than one and a half times the
shortest, and the time of the first reading is shown under the left end.

A row with a `level` and the verbs `less` or `more` is a slider. It is
drawn in plain ink rather than by how full it is, and the selection stops on
it. `h` and `l` send `less` and `more`, `H` and `L` send `less-fine` and
`more-fine`, and `m` sends `mute`, whatever keys the model gives those verbs.
The footer names the steps once, as `h/l` and `H/L` with the labels of
`more` and `more-fine`. Dragging the bar sends `set` with the row and a level
from 0 to 1, at most every 50 ms while the finger moves and once more when
it lets go if the last level wasn't sent. The bar follows the finger
in the meantime. A tool takes the latest `set` and drops any it hasn't got
to. A level above 1, on a slider or a meter, is drawn full in amber, with the
trailing text in amber too. A row with `muted` keeps its level, draws the
fill faint and says `muted` at its end.

A model's `confirm` names a row and a verb that waits for its key a second
time. With `seconds` it is a change already made instead, which goes back by
itself when they run out: Enter or a press on a row sends the verb and keeps
it, while Escape or closing the drawer sends `cancel`. No other key does
anything meanwhile, and the footer is `↵ keep` and `esc go back`. The tool
counts the seconds down and says so in its status line. A drawer that goes
without anyone closing it, because the rail went or the screen locked,
sends no `cancel`, and the change goes back when the seconds run out.

A row with `marker` has a dot where the connected mark would be. The dot is
round for this machine and square for another, in the colour of the row's
tone (`done` is green), and it is only an outline while that machine can't
be reached. A row with `icon` has the icon of that name before the row's
own. A row with `since`, a time in seconds since 1970, shows how long ago
that was over its trailing text and keeps it up to date, so the tool doesn't
have to send the model every second.

A shell that has attached Rex sessions tells the tool which ones with
`sessions`. For each session it gives the id, its server, the machine it
runs on, where the shell shows it and the state of its link. Each call
replaces that client's last, and a client's sessions are forgotten when it
goes away. The tool goes by the client that said last and is still
connected, so when another client has said and gone, the shell's sessions
stand again.

A tool doesn't have to keep its rows up to date while no client has said
`visible`. The Tailscale tool works this way. It answers `visible` only once
the rows are current, so a client that waits for the answer has a model it
can show.

That is everything a tool has to do. In Rust, `sc_controls_server::run`
handles the socket and a `Tool` does the rest.
`crates/sc-controls-wifi/src/main.rs` is the complete Wi-Fi service: it hands
`run` the `Handle` that `watch` returns, which is the tool's `Tool`.
`crates/sc-controls/examples/hello-tool.py` is a tool that uses none of this
code, and the command's tests run against it.

A tool is trusted with what it is shown. Anything typed into its prompt goes
to it, and it runs as you. It only hears about its own drawer.

A tool whose manifest has a `[search]` table also adds rows to the omnibar's
launcher. It is sent a `query` with what is typed there and answers with a
`results` event, which goes to the client that asked and to no other. A row
that is picked comes back to it in a `pick`:

```
→ {"id":12,"call":"query","args":{"seq":7,"text":"firef","limit":3}}
← {"id":12,"ok":null}
← {"event":"results","seq":7,"rows":[{"id":"pkg:firefox","name":"Install Firefox","verb":"install"}]}
→ {"id":14,"call":"pick","args":{"id":"pkg:firefox","text":"firef"}}
← {"id":14,"ok":null}
```

Such a tool hears more than its own drawer: every query typed in the
launcher goes to it, as it is typed. `[omnibar] providers` in the
configuration says which tools may be asked, and the shell says so in a
notice the first time one is. `docs/omnibar-providers.md` has the rest, and
`crates/sc-controls/examples/hello-provider.py` is one that uses none of
this code.

## A client

```rust
let tool = sc_controls_client::connect(&manifest.socket_path(), |event| match event {
    Event::Model(model) => redraw(model),   // None: nothing to control
    Event::Gone(reason) => absent(reason),
})?;
tool.visible(true);
tool.send(Message::Act { row: Some("fjordnett".into()), verb: "connect".into() });
```

A shell that draws with Skia lays the model out with `sc-controls-shell` and
paints it with `sc-controls-skia`:

```rust
let mut shell = sc_controls_shell::Shell::default();   // one per opening
let outcome = shell.key(&model, sc_controls_shell::Key::Char('j'));
outcome.messages.into_iter().for_each(|message| tool.send(message));

shell.tick(dt);
let layout = shell.layout(&model, &fonts, output_height - 2.0 * metrics::MARGIN);
canvas.translate((left * scale, (foot - layout.height) * scale));
sc_controls_skia::drawer(canvas, &layout, &fonts, &theme, scale, shell.entering());
```

springchick does this in `crates/sc-compositor/src/drawer.rs`. It reads the
manifests and connects to each tool's socket. A drawer opens from the rail's
Wi-Fi, Tailscale, Agents and Bluetooth icons, from the `wifi` and
`drawer:NAME` actions, or from a tool's name in the omnibar. If a tool's
socket goes away, its drawer says so and springchick tries the socket again.

## Tailscale

The tool reads tailscaled over its socket, `/run/tailscale/tailscaled.sock`.
It listens to the IPN bus to know when to read again, so the icon needs no
polling. Anyone may read. Changing anything (the switch, the exit node,
logging in or out) requires being tailscaled's operator. Without that, the
drawer says `not allowed. Run "sudo tailscale set --operator=$USER" once.`

```bash
sc-controls tailscale                    # the drawer, in the terminal
sc-controls tailscale list               # exit nodes, devices, accounts
sc-controls tailscale on | off
sc-controls tailscale use fox            # an exit node, by its row's name
sc-controls tailscale use none
sc-controls tailscale copy-address fox   # prints fox.tail3f2a.ts.net
```

A login link is in the model only while it is waiting to be used. It is
never written to a log.

## Battery

The tool reads from four places:

- UPower's `DisplayDevice` for the charge
- the battery's own UPower device for its health and its history
- power-profiles-daemon for the profile, under the bus name it has had since
  0.20 or the one before
- logind for who is keeping the computer awake

It listens for property changes on all of them, so the icon reacts within a
second when a cable is plugged in or pulled out. While no drawer is open, a
change in charge alone is sent at most every ten seconds. A computer without
a battery has no Battery control at all: the model is `absent` and `unlisted`,
whatever else is plugged into it.

```bash
sc-controls battery                    # the drawer, in the terminal
sc-controls battery list               # the charge, the profiles, staying awake
sc-controls battery use power-saver    # a profile, by its row's name
sc-controls battery toggle awake       # stay awake for the length last used, or stop
sc-controls battery longer awake       # 30 min, 1 h, 2 h, 4 h, until off
sc-controls battery list --json        # with the history's readings
```

Staying awake uses logind's `block` inhibitor on `sleep`. The tool's own
process holds it for as long as it lasts, so the screen still dims, locks and
turns off. It ends at a time on the wall clock, and at 10% charge when the
computer is on battery.

The history comes from UPower, which records the charge only when it
changes. The tool turns that into one reading for each quarter of an hour in
which the computer was awake. A charge that held still is repeated for as
long as it did. A stretch of time is left out when the charge is different at
its end, when UPower has started in between, or when the tool saw the
computer go to sleep.

Changing the profile and staying awake both go through polkit, as
`org.freedesktop.UPower.PowerProfiles.switch-profile` and
`org.freedesktop.login1.inhibit-block-sleep`. An active local session is
allowed both. The tool writes nothing to sysfs. The names other applications
give themselves, and the reasons they give, are cut to 40 characters and
drawn as text.

## The clock

The drawer under the rail's clock is the only drawer with no service behind
it. It is not a tool and has no model, so `sc-controls` doesn't list it, and
the shell draws it from the system clock. It shows:

- the time with its seconds
- this month as six weeks, with their ISO 8601 week numbers
- one line when the clock isn't synced
- the time in the zones it is given

Nothing in it can be picked, and Escape is its only key.

```rust
use sc_controls_shell::clock::{Clock, Face, Moment, Setup, Weekday, Zone};

let setup = Setup {
    first: Weekday::Mon,                          // LC_TIME's first_weekday
    zones: vec![Zone::new("Asia/Tokyo", None)?],  // [clock] zones, and names
};
let mut clock = Clock::default();                 // one per opening

clock.tick(dt);
let face = Face::at(Moment::now(), &setup, synced);   // each second while open
let layout = clock.layout(&face, &fonts);
canvas.translate((left * scale, top * scale));
sc_controls_skia::clock(canvas, &layout, &fonts, &theme, scale, clock.entering());
```

The shell supplies what the system clock doesn't say: the day the locale's
week starts on, the zones from its configuration, and systemd-timedated's
answer for `NTPSynchronized`. If timedated gives no answer, the shell passes
`None` and the drawer never shows a line about syncing. `Moment::now()`
rereads the system's time zone at most a second after it changes. A shell
that gets the offset from elsewhere, such as `localtime_r`, builds the
`Moment` itself. The drawer hangs down from the clock, with its top level
with the clock's. A drawer always grows away from the end of the rail its
item sits at. springchick's side of this is
`crates/sc-compositor/src/clock.rs`.

Zones come from the tz database compiled in with `chrono-tz`, not from the
system's copy. For any name it doesn't know, `Zone::new` returns `None`, and
the shell should skip that zone and say so once.

## Agents

The tool lists every coding agent running in a Rex terminal, in any session
the shell has attached, on this machine or another. An agent is a terminal
whose root program status record (`OSC 7501`) names one of the agent apps:
`claude-code`, `codex`, `gemini-cli`, `aider` or `opencode`. `cargo`
reporting `blocked` never shows. Blocked and failed agents come first, under
`Needs you`. Within each group the most recent report comes first, and a
subagent's report counts too. Enter goes to the agent's terminal with the
`focus` shell verb, whose value is the block's id. The drawer is not a place
to answer the agent.

The tool connects to the server of every session the shell has told it
about, with `session.attach_all` and every event. It reads each terminal's
records whole when it connects and whenever someone attaches or leaves.
Without a shell, it lists the sessions on this machine's server that any
client is attached to, by their labels. A server that can't be reached keeps
the rows it had. The shell's link state hollows their markers, and no row
moves.

```bash
sc-controls agents                   # the drawer, in the terminal
sc-controls agents list              # every agent, those that need you first
sc-controls agents list --json       # with the times of their last reports
```

The tool only reads. Names and messages come from programs, so they are
shown as text, cut to 120 characters, with control characters removed.

## Bluetooth

The tool talks to BlueZ on the system bus and uses its default adapter. It
lists connected devices by name, then the paired ones with the one last
connected first, then those a scan found that have a name of their own,
strongest first. A nearby row shows the device's kind and the end of its
address, because anyone can call a device anything. A connected device's
battery is the row's trailing text, and below 15% the row reads
`headphones · low` in amber and the rune turns amber.

```bash
sc-controls bluetooth                       # the drawer, in the terminal
sc-controls bluetooth list                  # connected, paired and nearby
sc-controls bluetooth connect "WH-1000XM5"  # by name, or by address
sc-controls bluetooth pair 5C:3A:45:8E:21:F4
sc-controls bluetooth forget "Keychron K3"
sc-controls bluetooth scan                  # 30 s, while the command waits
sc-controls bluetooth on | off
```

While it runs it is BlueZ's default pairing agent, as `KeyboardDisplay`, so
a phone asking to pair is asked about even with no drawer open: the rune
turns amber and the prompt is on the device's row when the drawer opens.
A comparison and an incoming pairing are never accepted by themselves. A
pairing begun from the drawer sets `Trusted` and connects; one the other
device began is trusted only once you have accepted it and it has paired,
within a minute; if it hasn't by then, or goes, the drawer says the pairing
didn't finish. A question left unanswered for a minute, as long as BlueZ
waits, goes from the drawer, as does one whose call was lost with the
agent's connection. For a minute after you agree to pair with a device, or
once one paired from here has bonded, it may connect its services before
it is trusted, as phones and headsets do at once; a pairing that fails, is
withdrawn or doesn't finish lets nothing in. Any other device that isn't trusted and asks for a service is turned
away and said so. Each answer to the agent names the device it is about,
and one that no longer matches the question waiting answers nothing. The
computer is never made discoverable. A scan stops after 30 s, on
`s`, or when the last drawer closes (`visible`), and pairing stops it too.

A connected, paired device's battery warns once through
`org.freedesktop.Notifications` when it drops below 15% and once more at
5%, critical, and neither again until it has charged past 20%. A device's
new warning replaces its last. The name is in the summary, which is plain
text; the body, which may be markup, is escaped. Every name drawn has its
control characters and direction overrides taken out and is cut to BlueZ's
248 bytes. A PIN or passkey typed in goes to
BlueZ in the agent's reply and is in no model, status line or log.

A keyboard can type into the session once it is paired. The tool relies on
BlueZ's `ClassicBondedOnly=true` in `input.conf`, its default, and the
NixOS module warns when it is turned off. Which rfkill block holds the
radio off is read from `/sys/class/rfkill`, to say `airplane mode` or
`hardware switch`. The rail's rune is the tool's: with no adapter, or
with bluetoothd stopped, the model is absent and the rune goes, and it
comes back when bluetoothd does. A read that is only slow, as under a
busy scan, keeps what was last read. With
`programs.springchick.controls.enable = false`, or no Bluetooth manifest
installed, there is no rune at all: `sc-status` no longer reads BlueZ for
it.

## Sound

The tool shows the default output's volume, the outputs and inputs with the
default of each marked, the microphone's volume, and a slider for each app
playing now. Enter on an output or input makes it the default, and apps
that follow the default move with it. A Bluetooth output's small print says
whether WirePlumber has it in music or calls, with its codec. A built-in
output's says which route it is on, so plugging headphones into the jack
changes it. WirePlumber's dummy output is never listed: with no other output
the drawer says `no output device` and has no volume row.

Volumes are WirePlumber's, on the cubic scale `wpctl` and pavucontrol show.
`h` and `l` step 5%, `H` and `L` 1%. Up stops at 100%, but a volume another
app has put past it stays there, amber on the icon and the slider, and `h`
brings it down 5% at a time. Any change to a level unmutes it. The
compositor's volume keys send `more`, `less` and `mute` on the `volume` row,
so they go through the same steps. While the Sound drawer is open they move
its slider and the rail's meter stays hidden.

The tool reads PipeWire with `pw-dump --monitor`, which writes each object
as PipeWire's registry and its parameters change, so nothing is polled. It
changes things with `wpctl` (`set-volume`, `set-mute`, `set-default`), which
is WirePlumber's mixer-api and default-nodes-api. A level is shown as asked
for until PipeWire says the same. While a slider is dragged, a level still
waiting for `wpctl` is replaced by the next, and the shells are sent at most
one model every 50 ms. When PipeWire stops, `pw-dump` ends and the model is
`absent`; the tool looks for PipeWire again every two seconds.

Recording is a capture stream linked to an input, or to an output's monitor
as a screen recorder's is. It shows under the microphone as `Zoom is
recording`, and not on the icon. When the default output goes, the status
line says which and where the sound went:
`WH-1000XM5 went away. Sound is on Speakers.`

```bash
sc-controls sound                         # the drawer, in the terminal
sc-controls sound list                    # the volume, outputs, inputs and apps
sc-controls sound more volume             # 5% up, to 100% at most
sc-controls sound set volume 58%          # as a drag would
sc-controls sound mute mic
sc-controls sound use WH-1000XM5          # by name, or out:<node name>
```

The tool runs as you against your own PipeWire, needs no polkit and never
opens a stream of its own. Names come from properties any client can set:
they are cut to 40 characters and drawn as text.

## Displays

springchick mirrors: every screen that is on shows the same picture, and
the main one is the one whose size and scale apps see. The others get its
frames letterboxed. So the drawer only chooses which screens are on, the
main screen's scale and the built-in brightness. The main screen is the
built-in when it is on, and otherwise the first connector that is on. With
the lid closed the built-in is off and out of the choices.

The tool reads and sets the screens over the compositor's
`wlr-output-management-unstable-v1`. `show on` is chosen with `h` and `l`
and switched with Enter. A switch that leaves the built-in off then waits
15 seconds to be kept, and goes back by itself, or at once with Escape or
by closing the drawer. One that lights the built-in doesn't: it is main,
and the person switching is looking at it. A
scale is applied with no countdown, since a wrong one is still readable.
The brightness is logind's `Session.SetBrightness` on `sc-light`'s scale,
whose least is the panel's minimum, so holding `h` never blanks the panel.
The brightness keys ask the tool too: with its drawer open the slider moves,
and otherwise the OSD shows the level it comes back with. Without the tool
they set the backlight themselves, as before.

With one screen and no backlight there is nothing to change, and the model
is `absent` and `unlisted`. With no output manager to ask and no backlight
it is absent, and listed with why.

```bash
sc-controls displays                       # the drawer, in the terminal
sc-controls displays list                  # the screens, which is main, the brightness
sc-controls displays list --json
sc-controls displays more brightness       # 5% brighter; less, more-fine, less-fine
```

The tool only ever speaks to springchick: to `$WAYLAND_DISPLAY` when that is
a springchick socket, and otherwise to the first `springchick-N` socket in
the runtime directory, never the desktop a nested springchick runs in.
Screen names come from the screen's EDID, and are shown as plain text, cut
to 40 characters.

In the compositor, every connected connector is a head. Switching heads on
and off and a head's scale are honoured, and other modes and transforms
are refused, as is a setup that leaves no head on. Unplugging the only
screen that is on brings the built-in back, and a new monitor mirrors at
once. Each screen's scale is remembered by its EDID's make, model and serial
in `state.toml`, and `[main] dpi` is the scale of a screen not seen before.
The output manager is offered only to clients that aren't sandboxed: a
process in a Flatpak or snap cgroup, or with Flatpak's marker file in its
root (or a root that can't be looked in), never sees it. The client's
process is held by a pidfd while it is looked at, so a reused pid can't
pass for it. Trust is "not sandboxed", which is weaker than the spec's
"springchick's own process and the tools it starts".

## Switches

What a phone turns on and off that has no drawer of its own. It took the
place of the sheet `sc-bar` pulled down from the top, and has no spec. Each
row is one switch, marked while it is on, and Enter or a tap flips it:

| row | on means | how |
|---|---|---|
| `airplane` | the Wi-Fi, mobile and Bluetooth radios are all off | NetworkManager's `WirelessEnabled` and `WwanEnabled`, BlueZ's `Powered`. Turning it off brings Wi-Fi and mobile back, and leaves Bluetooth off |
| `mobile` | mobile data | NetworkManager's `WwanEnabled` |
| `hotspot` | Wi-Fi shares the connection as an access point | `nmcli device wifi hotspot`, which keeps one `Hotspot` connection and makes its password the first time; off deactivates it |
| `torch` | the flash LED is lit | the LED in `/sys/class/leds` whose name has `torch` or `flash`, through logind's `SetBrightness` |
| `rotation` | the shell stays upright | `springchick rotation disable`, until the shell reloads its configuration. Only where iio-sensor-proxy has an accelerometer |
| `silent` | no sound or buzz for a key or a notice | feedbackd's `Profile`, `silent` or `full` |
| `dark` | apps are asked for their dark looks | `gsettings`, `org.gnome.desktop.interface color-scheme`: `prefer-dark` or `default` |

A switch the machine has nothing behind is left out, and with none left
the model is `absent` and `unlisted`. A flip shows at once, and goes back
with a line saying so when it fails, or after 20 seconds if the system
never says the same. Nothing here signals a change, so the tool asks again
every second while a drawer is open or a flip is on its way, and not at all
otherwise. Its rail icon has no states.

```bash
sc-controls switches                   # the drawer, in the terminal
sc-controls switches list
sc-controls switches toggle torch
```

The power menu and the media keys that were on the same sheet are the
omnibar's (`sleep`, `restart`, `power off`, `log out`, `play or pause`),
and its volume and brightness sliders are the Sound and Displays drawers'.

## On NixOS

```nix
imports = [ inputs.springchick.nixosModules.default ];
programs.springchick.enable = true;
```

This installs the `sc-controls` command, the manifests, and a socket unit per
tool in every user's session. `programs.springchick.controls.enable = false;`
leaves out the manifests and the units.
`programs.springchick.controls.tailscale.operator = "arne";` makes that user
tailscaled's operator, which the Tailscale drawer needs before it can change
anything. The Battery tool needs `services.upower.enable`, and
`services.power-profiles-daemon.enable` for its profiles. The Bluetooth
tool needs `hardware.bluetooth.enable`. The Sound tool
needs `services.pipewire.enable` with WirePlumber. Its switching between
music and calls is WirePlumber's own, and needs `bluez5.roles` to keep
`hfp_hf` and `a2dp_sink` and `bluetooth.autoswitch-to-headset-profile` to
stay on, as they are by default.

The distro packages ship the same files (`packaging/nfpm.yaml`). There, a
symlink in `sockets.target.wants` turns each socket unit on.

## Not built yet, and where the two designs disagree

- An icon on the rail for a tool the shell doesn't know. The manifest names
  an SVG mask, and the shell is meant to draw it at the shared lit, idle and
  off levels. But the Wi-Fi and Tailscale models bring their own icons (arcs
  by strength, a T of dots, a spot that carries the state), and nothing says
  yet how a model picks a level for a mask. In springchick the icons are
  drawn by `sc-status`; the robot and the rune from their tools' models,
  the rest from what `sc-status` reads itself. Other tools have none.
- The reserved keys. Controls as services has the shell own `j` `k` `↵` `esc`
  `t` and ignore any verb that claims one. The Wi-Fi model gives those keys
  to its verbs, and both shells here follow the model.
- Wi-Fi's sign-in page. The Tailscale spec would have the shell open it with
  an `open` verb, but the Wi-Fi tool still opens it itself.
- The Tailscale spec's own command line (`status`, `up`, `exit-node`,
  `login`). `sc-controls` is built from the model's verbs, so the commands
  are `list`, `on`, `use fox` and `login login` instead.
- Switching login profile is `POST /localapi/v0/profiles/<id>` here, the way
  `tailscale switch` does it. The spec says `PUT`.
- Mullvad's exit nodes are left out of the devices list, because there are
  hundreds of them. The spec lists every peer.
- Taildrop, Tailscale SSH, Serve and Funnel, and the DNS, route and shields
  settings are not built. The spec leaves them out too.
- The Power spec's own command line (`status`, `profile`, `awake 1h`,
  `history`). `sc-controls` is built from the model's verbs, so the commands
  are `list`, `use balanced` and `toggle awake`, and the readings are in
  `list --json`. Staying awake from a terminal for as long as a command
  runs, as `systemd-inhibit` does, is not built.
- Battery's rail icon, and the rest of what the Power spec changes in
  springchick. The icon still comes from `sc-status`, which reads UPower
  itself and fades the dot when full. Nothing in springchick checks for a
  `sleep` inhibitor before suspending yet.
- The Power spec makes a `level` a slider when one of the row's verbs sets
  it. Here a slider is a level with `less` or `more`, as the Sound spec has
  it, under the names the Displays spec gives the steps (`less`, `more`,
  `less-fine`, `more-fine`; the Sound spec says `quieter` and `louder`).
- `sc-controls TOOL set ROW LEVEL` sets a slider from a terminal. The
  terminal's drawer steps a slider with its keys but can't drag it.
- The Battery drawer's footer says `h/l change` on its choice, as every
  drawer's has since Tailscale's. Its spec has `h shorter` and `l longer`. A
  profile's verb is `use`, as in the spec's table, where the spec's prototype
  says `set`.
- A row's small print is one line, cut to fit. The specs' prototypes wrap it.
  Next to a choice there is room for about thirty characters, so
  `Firefox keeps the screen on (playing video)` loses the end of its reason
  in the drawer. `list` shows it whole.
- UPower's history is fetched whole and put into quarters of an hour here.
  The spec asks UPower for 96 points, but when UPower averages, the marks it
  leaves when it starts are lost, and with them the record of when the
  computer was off. The charge UPower acts at is read from
  `/etc/UPower/UPower.conf`, because it is not on the bus.
- The Battery tool has been run against UPower, power-profiles-daemon and
  logind as python-dbusmock plays them, and against a real logind and
  power-profiles-daemon on a desktop. It has not yet run on a computer with
  a battery.
- `describe` returns the protocol's methods. The command line is built from
  the model's verbs, because that is where a tool's own vocabulary is.
- Limits on how often a model may be sent. A shell here draws the last model
  it has each frame, and a line over 1 MiB is not read.
- Hover and the scroll wheel in springchick's drawer.
- The clock's medium weights. Its spec sets the time, the day names and
  today's number in Plex Mono and Plex Sans Medium. `Fonts` has a regular
  mono, a regular sans and a semibold sans, and the clock is drawn in those.
- The clock's month and days are in English whatever the locale, as its spec
  has them. Only the first day of the week follows `LC_TIME`.
- A signal for the clock going out of sync. The clock's spec expects
  systemd-timedated to announce `NTPSynchronized`, which it never does, so a
  shell has to ask. springchick asks when the drawer opens, each minute it
  stays open, and when another of timedated's properties changes.
- The clock's drawer has been opened in a nested springchick, under one
  locale that starts the week on Monday and one that starts it on Sunday. It
  has not been watched through a time zone change or with an unsynced clock.
  The line for an unsynced clock is drawn in the preview and tested, and that
  is all.
- The Agents spec orders agents by the later of your last key in the agent's
  terminal and its last output. Rex doesn't report either yet, so the order
  is by the last program status report, which the spec allows until it does.
- An agent's icon is drawn by `sc-controls-skia` from its app's name. The
  spec has the tool's manifest map each name to an SVG mask. Claude Code's
  and Codex's icons are placeholders, and the rest are the robot.
- A terminal with no title of its own is called `terminal`. The spec falls
  back to the last part of its working directory.
- `sc-controls agents` in a terminal shows the drawer, but Enter only closes
  it, because going to a block's window is the shell's job.
- Ages past yesterday are given in days, as in `3 d`, which the spec doesn't
  cover.
- The Bluetooth spec's own command line (`scan --seconds`, `pair` printing
  devices as they appear, exit code 2 for a name that fits several
  devices). `sc-controls` is built from the model's verbs: `scan` starts the
  drawer's 30 s scan, a name that fits several rows says to use the
  address, and `pair` asks y/n for a comparison and reads a passkey or PIN
  from the terminal as Wi-Fi's password is read.
- Paired devices go by when this tool last saw them connected. BlueZ keeps
  no such time, so after the tool starts they go by name until they have
  connected once.
- A battery that is charging never warns, the spec says, but BlueZ's
  `Battery1` doesn't say whether it is, so any battery that runs low warns.
- The spec's rail hides the rune unless it has news (a device connected, or
  a status). springchick's rail has no such rule for any icon yet, so the
  rune shows whenever there is an adapter.
- The tool is the default agent from the moment it starts, which is when
  something first connects to its socket: springchick does so when the rail
  first shows. Airplane mode in the Switches tool sets `Powered` itself, as
  the spec leaves it for now.
- The prompt's rule is blue in every drawer, where the Bluetooth spec's
  prototype has it amber.
- Bluetooth has been run in its unit tests and drawn in the preview. It has
  not yet been run against a real BlueZ, a phone, a keyboard or a speaker.
- The Sound spec has the tool use WirePlumber's mixer-api and
  default-nodes-api through `wireplumber-rs`. That crate is only a
  placeholder on crates.io, and the bindings in its repository would link
  libwireplumber and GLib into the tool and have to follow WirePlumber's
  releases. Here the tool reads
  `pw-dump --monitor` and calls `wpctl`, which is those same APIs, so the
  volumes, the cubic scale and a route's volume are WirePlumber's own. It
  links no PipeWire or GLib code. A change costs a `wpctl` process, which a
  drag keeps to one at a time.
- The Sound spec's own command line (`status`, `volume 58|+5|-5`,
  `mute output on`, `output NAME`). `sc-controls` is built from the model's
  verbs, so the commands are `list`, `more volume`, `set volume 58%`,
  `mute volume` and `use NAME`.
- The volume keys go through the Sound tool once the rail has connected to
  it. Until then, and without the tool, they call `wpctl set-volume -l 1.0`
  themselves: the same cap, but a step doesn't unmute.
- springchick's rail has a speaker only while the Sound tool runs:
  `sc-status` no longer asks `wpctl`, so without the tool installed, or with
  PipeWire stopped, there is no speaker on the rail. It is drawn by
  `sc-status` from the tool's volume, mute and status: amber past 100%, red
  when a change failed.
- An output's row id is `out:` and its node name, an input's `in:`, so no
  name a client gives a device can be the id of `volume`, `mic` or an app.
- An app is listed while its stream runs, so a paused player drops out, and
  an app with several streams is one row, moving all of them. Streams that
  are a filter's own insides (`node.link-group`) are not apps, and a
  filter's capture doesn't count as recording. pavucontrol's level meters
  are capture streams, so with it open the drawer says pavucontrol is
  recording.
- The status lines `keys stop at 100%` and `sound is on Speakers` are the
  Sound spec's prototype's, not its tables'.
- With no `default.audio.sink` from WirePlumber, the default is the one the
  user chose last (`default.configured.audio.sink`).
- The Sound tool has been run against a PipeWire of null sinks with
  WirePlumber: the volume and its steps, the cap and 120%, muting, making an
  output the default, an output going away, and PipeWire stopping and
  starting. It has not been run with a Bluetooth headset, a headphone jack,
  apps playing or recording, or on a phone.
- The Displays spec's own command line (`status`, `show both`, `show only
  <name> --keep`, `brightness 60`). `sc-controls` is built from the model's
  verbs, so a switch is `shorter show` or `longer show` and then `apply
  show`, and it goes back after 15 seconds unless kept with `keep show`.
  The brightness is set to a number with `set brightness 60%`.
- The Displays spec has `[display] scale` as the default scale; springchick
  has always called it `[main] dpi`, and that is what is used.
- springchick offers no `security-context-v1`, so a Flatpak app connects to
  the socket directly and is known by its cgroup and Flatpak's marker file
  instead. Any other unsandboxed client of the same user is trusted, not
  only the tools springchick starts.
- The lid's state at start comes only from libinput, which may not report a
  lid that is already closed. The tool reads logind's `LidClosed` whenever
  the screens change.
- Switching the main screen runs in the `vm-outputs-multi` check: vkms,
  set up through configfs on the newest kernel, gives one device two
  screens, and the check switches the main screen to the other connector
  and back, unplugs the only screen on and plugs it in again. vkms has no
  built-in panel and no lid, so the built-in rules and the lid run only in
  the unit tests, and nothing has run on hardware with a second screen.
  (QEMU's virtio-gpu with `max_outputs=2` and no display attached reports
  its second output disconnected, so it can't stand in.)
- The one `wl_output` is called `springchick-0`, and no head is. It is the
  main screen's picture, which moves from connector to connector, so it
  matches no head, and smithay can't rename an output once made. A tool
  that pairs heads with outputs by name (kanshi, wdisplays) pairs none.
- Picking `only Built-in` when the built-in panel is unusable (broken, or
  dark for another reason) isn't undone by itself, as a switch that lights
  the built-in has no countdown. Unplugging the monitor and plugging it in
  again recovers: a monitor plugged in mirrors at once.
- A night-light (gamma) ramp set by a client isn't carried over when the
  main screen changes; the new screen starts with its own ramp.
- A screen row's small print is cut to fit, so the main screen's `· scale
  1.5` is often lost at the drawer's width; the scale row says it whole.
