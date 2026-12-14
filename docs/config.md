# Configuration

springchick reads one TOML file. `config.example.toml` lists every option
that has a default, set to that default; this page explains them. Options
with no default (a wallpaper, startup commands, ...) appear here only.

## The file

springchick reads the first of these that exists:

1. `$SPRINGCHICK_CONFIG`
2. `$XDG_CONFIG_HOME/springchick/config.toml`, by default
   `~/.config/springchick/config.toml`
3. `/etc/springchick/config.toml`

Unknown keys are ignored. An invalid value is skipped with a warning in the
log, and the rest of the file still applies.

### Reloading

`springchick ipc reload` applies the file without a restart. Each option
below says when a change takes effect:

| Reload | Meaning |
|---|---|
| live | on `springchick ipc reload` |
| restart | when springchick next starts |
| new windows | on reload, for windows opened after it |
| sc-bar start | when sc-bar next starts |
| keyboard start | when the on-screen keyboard next starts |

### `include`

Other files to read before this one, such as a theme or a set of key
bindings. This file is read last, so it overrides anything they set.

| | |
|---|---|
| Default | none |
| Reload | live |

```toml
include = ["themes/nord.toml", "keybinds.toml"]
```

- It must come before the first `[section]`.
- Paths are relative to the file that includes them.
- Included files may include others.
- A missing or broken file is skipped with a warning. So is any include
  past the 256th, which stops a file that includes itself.

Key bindings add up across files rather than replace each other: see
[Bindings across files](#bindings-across-files).

## `[main]`

### `startup`

Commands to run once the Wayland socket exists, each through `sh -c`. For
setups without systemd user units.

| | |
|---|---|
| Default | none |
| Reload | restart |

```toml
startup = ["wvkbd-mobintl --hidden", "mako"]
```

### `dpi`

The output scale given to apps. Fractions are fine, such as `2.5`.

| | |
|---|---|
| Default | `3` |
| Reload | restart |

This is only the scale for a screen springchick hasn't seen before. A
scale set in the Displays drawer, or by any wlr-output-management client,
is remembered for that screen (by its EDID) in `state.toml`, and wins.

### `idle_blank_secs`

Seconds without input before the screen goes dark.

| | |
|---|---|
| Default | `600` |
| Values | seconds; `0` never blanks |
| Reload | live |

### `card_radius`

Corner radius, in physical pixels, of an app's card in the switcher and
while it is dragged. Every other corner in the shell is sized from it.

| | |
|---|---|
| Default | `"auto"` |
| Values | `"auto"`, or a number |
| Reload | live |

`"auto"` uses the radius of the screen's own corners, from gmobile's
device database, and `120` on a device it doesn't know.

### `rotation_settle_ms`

How long, in milliseconds, the device must hold a new orientation before
a fullscreen app turns. This stops a wobble around the diagonal from
turning the screen back and forth.

| | |
|---|---|
| Default | `400` |
| Values | milliseconds; `0` turns at once |
| Reload | live |

### `rotation_fade_ms`

The screen fades to black, turns, and fades back. This is the length of
each fade, in milliseconds.

| | |
|---|---|
| Default | `130` |
| Values | milliseconds; `0` turns without fading |
| Reload | live |

### `rotate_ui`

Turn Home and ordinary windows with the device, as fullscreen apps always
are.

| | |
|---|---|
| Default | `false` |
| Reload | live |

With this on, springchick reads the accelerometer whenever the screen is
on, not only while a fullscreen app is showing. `springchick ipc rotation
enable` and `disable` override it until the next reload.

### `wallpaper`

An image behind Home and the lock screen: PNG, JPEG or WebP, scaled to
cover the screen. An absolute path, or one starting with `~/`.

| | |
|---|---|
| Default | none: the `[theme] background` colour |
| Reload | live |

```toml
wallpaper = "~/Pictures/wallpaper.jpg"
```

### `wallpaper_light`

Shown instead of `wallpaper` while the colour scheme is light: whenever
the GNOME colour scheme (sc-bar's dark mode toggle, or `gsettings`) is not
`prefer-dark`.

| | |
|---|---|
| Default | none: `wallpaper` in both schemes |
| Reload | live |

```toml
wallpaper_light = "~/Pictures/wallpaper-light.jpg"
```

### `wallpaper_behind_windows`

In the columns layout, show the wallpaper in the gaps around and between
windows, instead of the `[theme] background` colour.

| | |
|---|---|
| Default | `false` |
| Reload | live |

### `show_touches`

Draw a marker under each finger and the pointer. Useful for screen
recordings.

| | |
|---|---|
| Default | `false` |
| Reload | live |

### `save_screenshots`

Save each screenshot as a file, as well as copying it to the clipboard.
Files go to `Screenshots/` in `$XDG_PICTURES_DIR`, or in `~/Pictures`.

| | |
|---|---|
| Default | `true` |
| Reload | live |

### `natural_scroll`, `mouse_natural_scroll`

Natural scrolling: the content moves the same way as your fingers, or the
wheel. Off, the view moves that way, and the content the other way.
`natural_scroll` is for touchpads, `mouse_natural_scroll` for mouse
wheels.

| | `natural_scroll` | `mouse_natural_scroll` |
|---|---|---|
| Default | `true` | `false` |
| Reload | live | live |

### `touchpad_left_handed`, `mouse_left_handed`

Swap the primary and secondary buttons, for the left hand. On a touchpad
this swaps its physical buttons, or a clickpad's button areas; taps stay
as they are. "Mouse" covers every pointer that isn't a touchpad, including
trackballs and pointing sticks.

| | |
|---|---|
| Default | `false` |
| Reload | live |

### `swipe_fingers`, `swipe_speed`, `swipe_threshold`

In the columns layout, a touchpad swipe with `swipe_fingers` fingers drags
the view: sideways through the columns, or up and down between workspaces,
whichever way the fingers start.

| | `swipe_fingers` | `swipe_speed` | `swipe_threshold` |
|---|---|---|---|
| Default | `3` | `1.0` | `40` |
| Values | `3` to `5` | above `0` | `0` or more, in pixels |
| Reload | live | live | live |

- `swipe_speed` scales how far the view moves for the same finger travel.
  How fast the fingers move doesn't change the distance.
- `swipe_threshold` is how far the view must move for letting go to carry on
  to the next column or workspace. A quick flick carries on however far it
  moved; anything else springs back.
- Past the last column or workspace, the view gives only a little, against
  resistance.
- `natural_scroll` decides whether the content or the view follows the
  fingers.

### `side`

The edge that holds the switcher's front card, its close button and the
workspace dots.

| | |
|---|---|
| Default | `"right"` |
| Values | `"right"`, `"left"` |
| Reload | live |

`"left"` mirrors the whole switcher for left-handed use.

### `layout`

How windows are arranged on a workspace.

| | |
|---|---|
| Default | `"auto"` |
| Values | `"deck"`, `"columns"`, `"auto"` |
| Reload | live |

- `deck`: one window at a time, as on a phone.
- `columns`: windows side by side, each a third, half, two thirds or the
  full width, next to a rail with the workspace dots.
- `auto`: columns on a screen whose height is at most 70% of its width as
  mounted. A phone turned on its side stays a deck.

Whenever columns are in use, sc-bar runs down the left edge instead of
along the top.

### `center_focused_column`

In the columns layout, keep the focused window in the middle of the
screen. Off, the view scrolls only as far as it needs to show it.

| | |
|---|---|
| Default | `false` |
| Reload | live |

### `minimap_names`

Show workspace names beside the minimap's strips.

| | |
|---|---|
| Default | `true` |
| Reload | live |

A remote Rex session's workspace is labelled with its machine's name
either way. While that machine can't be reached, the label adds
"· offline" and its marks are drawn fainter.

### `lock_on_blank`

Lock the session whenever the screen goes dark: by the power key, after
`idle_blank_secs`, or on suspend.

| | |
|---|---|
| Default | `false` |
| Reload | live |

See [Locking](#locking) before turning this on.

### `locker`

A lock screen of your own, run through `sh -c`. It must be an
ext-session-lock-v1 client, such as `swaylock -f`.

| | |
|---|---|
| Default | `""`: sc-bar's lock screen |
| Reload | live |

See [Locking](#locking).

### `prefer_no_csd`

Ask apps to drop their own titlebars. Dialogs keep theirs, so GTK file
choosers still show Open and Cancel.

| | |
|---|---|
| Default | `true` |
| Reload | new windows |

### `uclamp_min`

Keeps the drawing thread on fast CPU cores while springchick draws.

| | |
|---|---|
| Default | `"auto"` |
| Values | `"auto"`, `"off"`, or a number from `0` to `1024` |
| Reload | restart |

On phones with fast and slow cores, an idle thread drifts onto the slow
ones, and a short swipe can finish before the CPU speeds back up. This
sets the scheduler's `util_min` for the thread while it draws, so it starts
on a fast core.

- `"auto"`: just above the capacity of the slow cores, raised while frames
  miss the refresh, and off on CPUs whose cores are all alike. It also
  raises the fast cores' minimum clock (`scaling_min_freq`) where that can
  be written; the NixOS module allows it for the `video` group.
- `"off"`: no minimum, the same as `0`.
- a number: that minimum. On the Fairphone 5, whose slow cores have a
  capacity of 382, `450` works.

### `gpu_min_mhz`

Keeps the GPU clock up while springchick draws, so the first frames of a
gesture don't wait for it to speed up. Thermal limits still apply.

| | |
|---|---|
| Default | `"auto"` |
| Values | `"auto"`, `"off"`, or MHz |
| Reload | restart |

- `"auto"`: the lowest clock at or above half the fastest one.
- `"off"`: no minimum, the same as `0`.

It writes the GPU's devfreq `min_freq`, which must be writable; the NixOS
module adds a udev rule for the `video` group.

### `vrr`

Variable refresh rate: the screen refreshes less often while nothing on it
moves, which saves power.

| | |
|---|---|
| Default | `true` |
| Reload | restart |

Only on screens that support it: the log says "connector supports VRR" at
startup.

## `[xkb]`

The keyboard layout, for hardware keyboards and the on-screen one. All
options apply live.

| Option | Default | Meaning |
|---|---|---|
| `model` | `""` | xkb model |
| `layout` | `""` | xkb layouts, such as `"no,us"` |
| `variant` | `""` | xkb variants |
| `options` | `""` | xkb options, such as `"grp:win_space_toggle"` |
| `repeat_delay` | `500` | milliseconds a key is held before it repeats |
| `repeat_rate` | `25` | repeats a second; `0` turns repeat off |

An empty field takes its `XKB_DEFAULT_*` environment variable, and the
layout falls back to `"us"`.

For several layouts, list them in `layout` and add a `grp:` option to switch
between them. The on-screen keyboard then gets a "lang" key that cycles the
same layouts, and shows the active one's labels and long-press accents.
xkb uses at most four layouts.

## `[predict]`

Word completion on the on-screen keyboard.

### `dictionaries`

Word lists to suggest words from.

| | |
|---|---|
| Default | `[]` |
| Reload | keyboard start |

```toml
dictionaries = ["nb", "en_US"]
```

The keyboard always learns the words you type, and the pairs they come in,
and suggests them. A word list adds every other word, ranked by how common
it is. With no list, only learned words are suggested.

A list named `NAME` is the file `springchick/predict/NAME.txt` in the XDG
data directories. The package ships every AOSP LatinIME list (`nb`,
`en_US`, `de`, `fr`, `sv`, ...), built by `scripts/predict-lists.sh`. A
list of your own in `~/.local/share` takes precedence.

With several lists, the keyboard completes words in each of their
languages, without switching layouts.

## `[rex]`

[Rex](https://superlogical.com/rex) servers, whose sessions the omnibar
lists beside this machine's own.

### `hosts`

Rex servers to ask, on top of the ones found on the tailnet.

| | |
|---|---|
| Default | `[]` |
| Reload | live |

```toml
hosts = ["https://fox.example.ts.net:7297"]
```

Every machine on the tailnet is asked without being listed here. One named
`rex`, `rex-NAME` or `NAME-rex` is asked on port 443, any other on 7297.
One that turns out to run no server is left alone for an hour. List a
server here if the tailnet doesn't show it, or if it runs on another port.

Each entry is one of:

- `"https://NAME:PORT"`, or `"https://NAME"` for port 443
- `"NAME:PORT"`, which means https
- `"NAME"`, tried on 443 and then on 7297

`NAME` must match the server's certificate, such as its full MagicDNS name.
Listed servers are asked on every search.

### `local_terminals`

Run terminals on this machine in Rex sessions.

| | |
|---|---|
| Default | `true` |
| Reload | live |

On:

- The terminal key starts a Rex session on this machine, named after the
  workspace it opens on. If no Rex server answers here, it opens a plain
  terminal instead.
- When springchick starts, each session on this machine comes back on a
  workspace of its own.
- Closing a session's last block ends the session. Undo on "end session"
  brings it back.

Off, the terminal key opens plain terminals and no sessions come back.

## `[clock]`

The drawer under the rail's clock. It shows the time with seconds and this
month's calendar; weeks start on the day `LC_TIME` gives.

### `zones`

Other places whose time the drawer shows, under the calendar, in this
order. Each is a name from the tz database.

| | |
|---|---|
| Default | `[]` |
| Reload | live |

```toml
zones = ["America/New_York", "Asia/Tokyo"]
```

### `names`

What to call a zone. A zone without a name here is shown by its city, as
"New York".

| | |
|---|---|
| Default | none |
| Reload | live |

```toml
names = { "America/New_York" = "the office" }
```

## `[bar]`

sc-bar: the status bar, the rail icons, the control sheet and its lock
screen. The control sheet's app shortcuts aren't set here: long-press an
icon on Home to add or remove one.

### `lock`

Use sc-bar's lock screen when the session is locked.

| | |
|---|---|
| Default | `true` |
| Reload | sc-bar start |

Off, locking is left to another program. It is also off whenever
`[main] locker` is set. See [Locking](#locking).

### `reduce_motion`

Hold the rail's icons still. The charging battery dot stays solid instead
of fading in and out.

| | |
|---|---|
| Default | `false` |
| Reload | live |

### `rail`

The icons at the foot of the rail, top to bottom. Leave one out to hide it.

| | |
|---|---|
| Default | unset: every icon this machine has |
| Values | `"assistant"`, `"agents"`, `"tailscale"`, `"displays"`, `"sound"`, `"bluetooth"`, `"cellular"`, `"wifi"`, `"battery"` |
| Reload | live |

```toml
rail = ["tailscale", "displays", "sound", "bluetooth"]
```

Unset, the rail shows every icon in the order above, leaving out what the
machine doesn't have. So there is no battery without a battery, no
displays with one screen and no backlight, and no agents icon until an
agent is running. Listed, `agents` is always shown, faded while no agent
is running.

## `[bar.long_press]`

A command for a long press on a toggle in the control sheet, run through
`sh -c`. The sheet closes. The long press lasts `[keybinds] long_press_ms`.

| | |
|---|---|
| Toggles | `airplane`, `cellular`, `wifi`, `bluetooth`, `rotation_lock`, `silent`, `dark_mode`, `low_power`, `torch`, `hotspot` |
| Reload | sc-bar start |

The built-in commands:

```toml
[bar.long_press]
wifi = "foot sh -c nmtui"
bluetooth = "foot bluetui"
hotspot = "foot sh -c 'nmcli device wifi show-password; read _'"
```

- `wifi` runs `nmtui` through `sh`: started directly by foot, NixOS's
  `nmtui` only prints its usage.
- `hotspot` shows the shared network's name, password, and a QR code of
  both.

Set a toggle to `""` to remove its command.

## `[theme]`

The shell's colours, as `"#rrggbb"`. They apply live, and the search
screen rereads them each time it opens. The on-screen keyboard has its own,
under [`[osk]`](#osk). Shadows, dimming, the pointer, and the screenshot
flash aren't themed.

| Option | Default | Used for |
|---|---|---|
| `background` | `#141210` | behind Home and windows; tints the search backdrop |
| `surface` | `#1a1815` | icon menus, folders, the volume meter |
| `foreground` | `#ede8de` | labels, dots and the pill; faint highlights and tiles |
| `muted` | `#857e75` | secondary search text, muted volume, missing icons, the rail's minutes and busy workspaces |
| `dim` | `#4a4640` | the rail's empty workspaces |
| `danger` | `#d95050` | destructive menu rows, the mute slash |
| `badge` | `#d95050` | the remove badge, Power Off, a low battery, rotation lock and silent |
| `warning` | `#e07800` | volume above 100% |
| `highlight` | `#e07800` | touch markers, the screenshot glow |
| `accent` | `#4a9f82` | Wi-Fi, Bluetooth, torch and dark mode when on; the chosen key in the keyboard's popup |
| `positive` | `#48a068` | cellular and hotspot when on, a charging battery |
| `caution` | `#c76a00` | airplane mode and low power when on |
| `charging` | `#6aa3f0` | the rail's battery dot while charging |

`accent`, `positive` and `caution` fill a control that is on, with a
`foreground` symbol on top. Keep them dark enough for a 3:1 contrast.

## `[osk]`

The on-screen keyboard's colours, as `"#rrggbb"`, and its haptics. All are
read when the keyboard starts. An invalid colour keeps its default.

| Option | Default | Used for |
|---|---|---|
| `bg` | `#1c1c1e` | behind the keys |
| `key` | `#6b6b70` | letter keys, space, the popup panel |
| `function_key` | `#46464a` | shift, backspace, return, ... |
| `pressed` | `#9a9aa0` | a key while pressed |
| `latched` | `#e5e5ea` | shift or a modifier while held |
| `ink` | `#ffffff` | labels and icons |
| `ink_on_latched` | `#000000` | labels on a latched key |
| `selected` | unset: `[theme] accent` | the chosen key in a long-press popup |
| `haptics` | `false` | vibrate on each key press, through feedbackd |

## `[resources]`

Limits on apps in the background, set on each app's systemd scope when the
focus changes. These save battery: a busy app you aren't looking at can't
use a whole core.

The foreground is the focused app, every window in view, and an app that
went to the background with a PipeWire stream running (a call, music),
until that stream ends.

This needs the `cpu` controller (and `memory`, for `bg_memory_high`)
delegated to `user@.service`. To check:

```sh
cat /sys/fs/cgroup/user.slice/user-$(id -u).slice/user@$(id -u).service/cgroup.controllers
```

All options apply live.

### `enable`

Apply the limits below.

| | |
|---|---|
| Default | `true` |

### `fg_cpu_weight`, `bg_cpu_weight`

The share of CPU (`CPUWeight`) that foreground and background apps get
when they compete for it. springchick itself runs at 200.

| | `fg_cpu_weight` | `bg_cpu_weight` |
|---|---|---|
| Default | `100` | `20` |

A weight does nothing for an app that has the CPU to itself: that is what
`bg_cpu_quota` is for.

### `bg_cpu_quota`

The most CPU a background app may use (`CPUQuota`), as a percentage of one
core. It may be over 100%.

| | |
|---|---|
| Default | `"30%"` |

The quota is shared by all of an app's processes. Set too low, it slows
real background work, such as audio, downloads and sync.

### `bg_allowed_cpus`

Which CPUs background apps may run on (`AllowedCPUs`).

| | |
|---|---|
| Default | `"auto"` |
| Values | `"auto"`, `"off"`, or a list such as `"0-3"` |

- `"auto"`: the slowest cores, found per device. Off on CPUs whose cores
  are all alike.
- `"off"`: leave it to the scheduler.

This needs the `cpuset` controller delegated; the NixOS module does this.
Without it, the log says "cpuset not delegated" and only this option is
skipped.

### `bg_memory_high`

Memory a background app may use before the kernel slows it down and
reclaims from it (`MemoryHigh`). It never kills the app.

| | |
|---|---|
| Default | `"infinity"` |

Set below what the app really uses, it reclaims all the time and costs
power. Measure first, with `systemctl --user show <scope> -p
MemoryCurrent`. `"512M"` is a reasonable start on a phone with 6–8 GB.

### `freeze`, `freeze_delay_secs`

Freeze an app after `freeze_delay_secs` seconds in the background. A
frozen app uses no CPU at all and keeps its state in memory.

| | `freeze` | `freeze_delay_secs` |
|---|---|---|
| Default | `true` | `60` |

It thaws when it comes back to the foreground, is asked to close, or is
launched again. An app with a PipeWire stream running (audio, microphone,
camera) isn't frozen; it is checked again after another delay.

### `freeze_wake_secs`, `freeze_wake_for_secs`

Frozen messengers wake for `freeze_wake_for_secs` seconds every
`freeze_wake_secs` seconds, so their notifications arrive. A call that
starts while one is awake keeps it awake.

| | `freeze_wake_secs` | `freeze_wake_for_secs` |
|---|---|---|
| Default | `30` | `3` |

## `[resources.apps]`

How each app is treated in the background, by its catalog id (its
`.desktop` file's name, without `.desktop`).

| Policy | Meaning |
|---|---|
| `"freeze"` | limited, then frozen |
| `"messenger"` | limited, frozen, and woken now and then (`freeze_wake_secs`) |
| `"throttle"` | limited, never frozen |
| `"ignore"` | left alone |

```toml
[resources.apps]
"org.gnome.Maps" = "throttle"
"Waydroid" = "ignore"
```

An app not listed here gets a policy from its `.desktop` categories:

- `InstantMessaging`, `Chat`, `Email`: `messenger`
- `AudioVideo`, `Audio`, `Video`, `Player`, `Music`, `TerminalEmulator`,
  `WebBrowser`: `throttle`
- anything else: `freeze`

An app with no `.desktop` file is only throttled.

## `[keybinds]`

### `long_press_ms`

How long, in milliseconds, a key is held before its `long` binding fires
instead of its `short` one. A long press on a control sheet toggle lasts
this long too.

| | |
|---|---|
| Default | `800` |
| Reload | live |

### Bindings

Each `[[keybinds.binding]]` binds a key, or several held together, to an
action or a command. They apply live.

```toml
[[keybinds.binding]]
key = "t"
mods = ["Super"]
command = "foot"
```

| Field | Meaning |
|---|---|
| `key` | an xkb keysym, such as `"t"`, `"Tab"`, `"XF86AudioRaiseVolume"` |
| `mods` | any of `"Ctrl"`, `"Alt"`, `"Shift"`, `"Super"`; default none |
| `press` | `"short"` (the default) or `"long"`: held for `long_press_ms` |
| `with` | other keys held together with `key`, making a chord |
| `action` | one of the [actions](#actions) |
| `command` | a command to run through `sh -c` |

A binding has either `action` or `command`.

Shift is only ever a modifier. `key` names the plain key, `"p"` and never
`"P"`, with `"Shift"` in `mods`.

**Chords.** A chord fires when its last key goes down, whatever the order.
It cancels the short and long bindings of every key in it, and apps never
see its keys.

**Built-in bindings.** springchick has a set of bindings built in, all
listed in `config.example.toml`. Yours go on top of them:

- a binding with the same trigger (key, mods and press, or a chord's keys
  in any order) replaces the built-in one
- `action = "none"` removes a built-in binding
- every other built-in binding stays

**Terminals in Rex sessions.** A `command` that is just a terminal
emulator, such as `"foot"`, opens a new shell block when pressed on a Rex
session's workspace, on that session's machine, instead of a local
terminal. A remote session's workspace holds only its blocks: any other
window launched there opens on a new workspace at the bottom. Sessions on
this machine share their workspace with other windows.

### Bindings across files

When an [`include`](#include) and this file bind the same trigger, the
binding read last wins, so this file's. If two chords could both fire,
the one with more keys wins, then the one read last.

### Actions

`springchick run NAME` runs an action from the command line. The omnibar
lists the ones marked below, with the keys bound to them; there, `logout`,
`restart` and `power-off` need Enter twice.

| Action | What it does | Omnibar |
|---|---|---|
| `close-app` | close the focused window | yes |
| `home` | go to Home | yes |
| `toggle-display` | turn the screen off, or on | yes |
| `volume-up`, `volume-down` | change the volume and show the level | |
| `volume-mute` | mute, or unmute | yes |
| `brightness-up`, `brightness-down` | change the brightness and show the level | |
| `media-play-pause` | play or pause | yes |
| `media-next`, `media-previous` | next or previous track | yes |
| `toggle-fullscreen` | make the focused window fullscreen, or not | yes |
| `search` | open the search screen | |
| `switcher-next`, `switcher-prev` | step through the switcher; see below | |
| `workspace-up`, `workspace-down` | go to the workspace above or below | |
| `workspace-1` … `workspace-9` | go to that workspace | |
| `window-left`, `window-right` | focus the next window left or right | |
| `move-window-left`, `move-window-right` | move the focused window left or right | yes |
| `move-window-up`, `move-window-down` | move the focused window to the workspace above or below | yes |
| `cycle-column-width` | step the window's width: a third, half, two thirds, full | yes |
| `grow-column-width`, `shrink-column-width` | widen or narrow the window | |
| `maximize-column-width` | make the window the full width, and back | yes |
| `overview` | zoom out to the overview, or back in | yes |
| `omnibar` | open the omnibar, or close it | |
| `omnibar-overview` | open the omnibar on its overview | |
| `omnibar-rename` | open the omnibar to rename the workspace | |
| `omnibar-notices` | open the omnibar on notices | |
| `dismiss-banner` | dismiss the banner on screen | |
| `screenshot` | copy a PNG of the screen to the clipboard | yes |
| `screenshot-region` | drag out a rectangle and copy a PNG of it; Escape cancels | yes |
| `lock` | lock: `[main] locker`, or else sc-bar's lock screen through logind | yes |
| `logout` | end the session | yes |
| `sleep` | suspend, through logind | yes |
| `restart` | restart the machine, through logind | yes |
| `power-off` | power off, through logind | yes |
| `clear-notices` | delete every notice, screenshot and copy | yes |
| `wifi` | open the Wi-Fi drawer by the rail, or close it | yes |
| `drawer:NAME` | open a tool's drawer, or close it | |
| `none` | remove a built-in binding | |

`drawer:NAME` takes a tool's id, such as `drawer:org.example.mpd`, or its
short name. `drawer:clock` is the drawer under the rail's clock.

Bind `switcher-next` and `switcher-prev` with Super: each press steps
through the switcher, and letting go of Super opens the chosen app.

## Locking

Three options decide what happens when the session locks:

- `[main] lock_on_blank` locks the session whenever the screen goes dark.
- `[main] locker` names your own lock screen.
- `[bar] lock` lets sc-bar's lock screen answer.

The session locks on `loginctl lock-session`, on the `lock` action, and
with `lock_on_blank`, whenever the screen goes dark. springchick then runs
`locker` if it is set. Otherwise sc-bar shows its lock screen, unless
`[bar] lock` is off and another program is left to answer.

sc-bar's lock screen has a number pad only, so it can unlock only a
password made of digits. With any other password, set `locker` before you
turn on `lock_on_blank`. If you get locked out, run `loginctl
unlock-session` over ssh.
