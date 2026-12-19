# Springchick

## A mobile first Wayland compositor. Built on phones, scaled to the desktop.

<img align="right" src="./assets/springchick.svg" alt="A Springy chick">

## Any surface

- First class Rex support. Any terminal workspace is a rex block, remote
  sessions attaches as full workspaces.
- **Hardware bindings.** Full support for long/short/chorded keyboard/hardware button mappings.
- **Wide protocol support.** Screencopy, screenshots, clipboard, idle inhibitor,
  session lock, external display mirroring, display management++
- **Power efficient** uses systemd user slices for background
  tasks, uclamp to ensure smooth animations, and avoids unnecessary redraws. Also
  supports VRR
- Controls available through UI, omnibar and terminal for WiFi, Bluetooth,
  brightness, audio, Agent sessions, Tailscale and more. Extend Springchick with
  your own controls.
- Built in pluggable lock screen with fingerprint unlock. Can auto-enable on
  blank or be bound to a shortcut.

## Mobile Interface

- **One-finger UI.** Swipe up to go to the switcher, further up to go home, sideways to switch. Springs are
  interruptible mid-flight.
- **Live cards.** Windows keep rendering through every transition — no frozen
  screenshots.
- **Soft Keyboard.** Built in virtual keyboard with support for emoji, joystick,
  clipboard support and application sensitive context.
- **Home grid.** Pages, drag-to-reorder, hide apps, dock. Long press for menu.
  Pull down to search.
- **Top Rail.** Show status from the home screen. Controls are available by
  pulling up to the app switcher from apps or the home.
- **Rotation.** Automatic rotation for fullscreen media and games.

## Desktop Interface

On larger screens, springchick transforms into a scrolling window manager

- Fully keyboard driven interface
- Built in omnibar lets you easily reach any app, window or control
- Notifications, screenshots and clipboard history as a feed of events.
- Overview let's you quickly get back to what you were doing.

> [!IMPORTANT]
>
> This project is made with LLM assist, so if you have philosophical
> objections to that, please don't use it. I do not consider this to be a "slop"
> project as I've sunk a lot of time and effort into it, but I accept everyone has
> their own opinions on the matter.

## Screenshots

![App switcher](./assets/switcher.png)
![Home screen](./assets/home.png)
![Icon menu](./assets/icon-menu.png)
![Editing the home screen](./assets/arrange.png)
![App library](./assets/library.png)
![Volume OSD over an app](./assets/volume.png)
![The recents' toolbar](./assets/toolbar.png)
![The Switches drawer](./assets/switches.png)
![Notices in the omnibar](./assets/notifications.png)
![A notification banner](./assets/banner.png)

### NixOS

This is how we use springchick. Add the repo as a flake input and enable
`programs.springchick`, or use via [fjordxy](https://fjordxy.org)

## Install on other platform

Nightly packages are built from `main` and published to our registries on
code.bas.es for Debian, Arch and Alpine. See instructions below;

You can also build springchick yourself from source, this requires a working
Rust build environment, build with cargo.

### Nura

Needs a **systemd** Nura install (`pmbootstrap init` → systemd).

```sh
sudo curl -JO --output-dir /etc/apk/keys \
  https://code.bas.es/api/packages/marcus/alpine/key
echo 'https://code.bas.es/api/packages/marcus/alpine/edge/nightly' \
  | sudo tee -a /etc/apk/repositories
sudo apk update && sudo apk add postmarketos-ui-springchick
```

`postmarketos-ui-springchick` pulls in `springchick` plus the session bits
(the keyboard's systemd user unit, the portal stack, gnome-keyring, tinydm). If
you would rather wire that up yourself, `apk add springchick` alone is just the
compositor and its `springchick-session` wrapper.

### Mobian / Debian

_Untested by me, would love some feedback on these._

```sh
sudo curl -fsSL https://code.bas.es/api/packages/marcus/debian/repository.key \
  -o /etc/apt/keyrings/forgejo-marcus.asc
echo 'deb [signed-by=/etc/apt/keyrings/forgejo-marcus.asc] https://code.bas.es/api/packages/marcus/debian trixie nightly' \
  | sudo tee /etc/apt/sources.list.d/springchick.list
sudo apt update && sudo apt install springchick
```

### Arch

_Untested by me, would love some feedback on these._

```sh
curl -fsSL https://code.bas.es/api/packages/marcus/arch/repository.key \
  | sudo pacman-key --add -
sudo pacman-key --lsign-key marcus@noreply.code.bas.es
```

The `lsign-key` step is required, or `pacman -Sy` rejects the repo database as
"unknown trust". Then append to `/etc/pacman.conf`:

```ini
[springchick-nightly]
Server = https://code.bas.es/api/packages/marcus/arch/springchick-nightly/$arch
```

```sh
sudo pacman -Sy springchick
```

### Starting it

All packages ship a Wayland session
(`/usr/share/wayland-sessions/springchick.desktop`), so distro greeters should
list it as a session.
`/usr/share/springchick/config.example.toml` documents every
option set at its default — copy it to `/etc/springchick/config.toml` or
`~/.config/springchick/config.toml`. You can also create a new file with just
your overrides.

Building the packages yourself: [packaging/README.md](packaging/README.md).

## Source Code

_The authorative home for this repo is <https://code.bas.es/marcus/springchick> -
[Github](https://github.com/marcusramberg/springchick) is a mirror to allow easier contributions and visibility._
