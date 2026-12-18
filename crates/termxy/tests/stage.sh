# Sourced by the tests: a Rex server, a headless compositor and a session bus,
# all private. Never the live ones.
set -euo pipefail

bin=$(realpath "${bin:-target/debug/termxy}")
dir=$(mktemp -d /tmp/sct.XXXX)
sock=$dir/server.sock
unset REX_SERVER REX_BLOCK REX_SESSION REX_CONFIG WAYLAND_SOCKET DISPLAY SWAYSOCK
started=()
cleanup() {
    for pid in "${started[@]}"; do kill "$pid" 2>/dev/null || true; done
    wait 2>/dev/null || true
    [ -n "${KEEP:-}" ] && echo "kept $dir" || rm -rf "$dir"
}
trap cleanup EXIT

mkdir -p "$dir/run" "$dir/bin" "$dir/shots"
chmod 700 "$dir/run"
for stub in xdg-open systemd-run notify-send; do
    printf '#!/bin/sh\necho "%s $*" >>%s/opened\n' "$stub" "$dir" >"$dir/bin/$stub"
    chmod +x "$dir/bin/$stub"
done
export PATH=$dir/bin:$PATH XDG_RUNTIME_DIR=$dir/run
# The shells' own `rex` finds this server where the live one would be.
mkdir -p "$dir/run/rex"
ln -s "$sock" "$dir/run/rex/server.sock"

serve() {
    : >"$dir/init.lua"
    rex server run --listen "unix://$sock" --state-dir "$dir/state" --config "$dir/init.lua" \
        >>"$dir/rex.log" 2>&1 &
    server=$!
    started+=("$server")
    for _ in $(seq 50); do [ -S "$sock" ] && return; sleep 0.1; done
}

stage() {
    dbus-daemon --session --nofork --address="unix:path=$dir/run/bus" >"$dir/bus.log" 2>&1 &
    started+=($!)
    export DBUS_SESSION_BUS_ADDRESS=unix:path=$dir/run/bus
    cat >"$dir/sway" <<END
output HEADLESS-1 mode ${MODE:-1200x800} scale ${SCALE:-1}
default_border none
focus_on_window_activation focus
END
    WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 sway -c "$dir/sway" >"$dir/sway.log" 2>&1 &
    started+=($!)
    for _ in $(seq 50); do
        display=$(cd "$dir/run" && ls wayland-? 2>/dev/null | head -1) || true
        [ -n "$display" ] && break
        sleep 0.1
    done
    export WAYLAND_DISPLAY=$display SWAYSOCK
    SWAYSOCK=$(ls "$dir"/run/sway-ipc.*)
}

r() { rex -S "unix://$sock" --autostart=false "$@"; }

start() {
    r new --json --shell=none --keep-open -- "$@" |
        grep -o 'block:[A-Za-z0-9_-]*' | head -1
}

shot() { grim "$dir/shots/$1.png"; }

# The keyboard `wtype` plugs in has to be noticed before it types.
type() { wtype -s 300 "$@" -s 100; }

plug_mouse() { # width height, in logical pixels
    coproc MOUSE { python3 "$(dirname "${BASH_SOURCE[0]}")/mouse.py" "$1" "$2"; }
    started+=("$MOUSE_PID")
    sleep 0.5
}
mouse() {
    echo "$*" >&"${MOUSE[1]}"
    read -r _ <&"${MOUSE[0]}"
}
click() { mouse press; mouse release; }
