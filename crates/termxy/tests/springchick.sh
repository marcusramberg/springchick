#!/usr/bin/env bash
# Step 2 with the real springchick, nested in the headless desktop.
# Usage: tests/springchick.sh SPRINGCHICK-BINARY-DIR
#
# springchick thaws cgroups, sets CPU clocks and talks to logind, so all of this
# runs where it can't reach the live session: OUT (default: a new folder) is the
# only place it can write to.
shell=$(realpath "$1")
if [ -z "${SEALED:-}" ]; then
    out=${OUT:-$(mktemp -d)}
    mkdir -p "$out"
    exec bwrap --unshare-all --die-with-parent --ro-bind / / --dev /dev \
        --dev-bind-try /dev/dri /dev/dri --proc /proc --tmpfs /tmp --tmpfs /sys/fs/cgroup \
        --tmpfs /run/user --tmpfs /run/dbus --tmpfs /run/systemd --bind "$out" /tmp/out \
        --chdir "$PWD" --setenv SEALED 1 --setenv HOME /tmp --setenv KEEP '' \
        --setenv DBUS_SYSTEM_BUS_ADDRESS unix:path=/nowhere \
        "$(command -v bash)" "$0" "$shell"
fi
for path in /sys/fs/cgroup/cgroup.procs /run/dbus/system_bus_socket /run/systemd/private "/run/user/$(id -u)"; do
    [ -e "$path" ] && { echo "not sealed: $path"; exit 1; }
done
if touch "$PWD/.sealed" 2>/dev/null; then echo "not sealed: $PWD"; exit 1; fi
[ -n "${SEAL_ONLY:-}" ] && { echo sealed; ps -e | wc -l; exit; }
. "$(dirname "$0")/stage.sh"
trap 'cp -r "$dir/shots" "$dir/springchick.log" "$dir/out" /tmp/out/; cleanup' EXIT
failed=0
check() {
    local name=$1
    shift
    if "$@"; then echo "ok   $name"; else echo "FAIL $name"; failed=1; fi
}
until_ok() { for _ in $(seq "${TRIES:-150}"); do "$@" && return; sleep 0.1; done; return 1; }

# It asks the tailnet for servers and tells systemd of its display.
for stub in tailscale systemctl dbus-update-activation-environment; do
    printf '#!/bin/sh\nexit 1\n' >"$dir/bin/$stub"
    chmod +x "$dir/bin/$stub"
done
export XDG_CONFIG_HOME=$dir/config XDG_STATE_HOME=$dir/state-home XDG_DATA_HOME=$dir/data
mkdir -p "$XDG_CONFIG_HOME/springchick" "$XDG_STATE_HOME" "$XDG_DATA_HOME"
printf '[[keybinds.binding]]\nkey = "F9"\ncommand = "foot"\n' >"$XDG_CONFIG_HOME/springchick/config.toml"
printf '#!/bin/sh\necho plain >>%s/plain\n' "$dir" >"$dir/bin/foot"
# termxy, or while $dir/crash is there, one that takes the connection and dies.
cat >"$dir/bin/term" <<END
#!/bin/sh
echo start >>$dir/starts
[ -e $dir/crash ] && exec python3 -c 'import socket; socket.socket(fileno=3).accept()'
exec $bin "\$@"
END
chmod +x "$dir/bin/foot" "$dir/bin/term"

serve
MODE=1600x900 stage
cat >"$dir/bin/named" <<'END'
#!/usr/bin/env bash
printf '\033]2;%s\007%s\n' "$1" "$1"
exec sleep 1000
END
chmod +x "$dir/bin/named"
made=()
for label in red green blue; do
    made+=("$(r new --json --shell=none "$label" -- named "$label-1" | grep -o 'session:[A-Za-z0-9_-]*' | head -1)")
done
for name in red-2 green-2 blue-2 red-3 green-3; do
    case $name in red*) s=${made[0]} ;; green*) s=${made[1]} ;; *) s=${made[2]} ;; esac
    r api call session.new_window "{\"session_id\":\"$s\",\"layout\":{\"block\":{\"flavor\":\"com.superlogical.terminal.shell\",\"options\":{\"command\":[\"$dir/bin/named\",\"$name\"]}}}}" >>"$dir/made"
done

outer=$WAYLAND_DISPLAY
SPRINGCHICK_BACKEND=winit RUST_LOG=info "$shell/springchick" >"$dir/springchick.log" 2>&1 &
started+=($!)
until_ok sh -c "ls $dir/run/springchick-*.lock >/dev/null 2>&1"
inner=$(basename "$(ls "$dir"/run/springchick-*.lock | head -1)" .lock)

WAYLAND_DISPLAY=$inner python3 "$(dirname "$0")/activate.py" "$dir/run/springchick/term.sock" \
    "$dir/pid" "$dir/bin/term" >>"$dir/out" 2>&1 &
started+=($!)

ipc() { SPRINGCHICK_IPC_SOCK=$dir/run/springchick-ipc.sock "$shell/springchick" ipc "$@"; }
# Workspace and title of each window, in order.
rows() { ipc windows | sed 's/^ok //; s/ | /\n/g' | sed 's/^\*\{0,1\}[0-9]* //'; }
shown() { [ "$(ipc windows | grep -o 'rex' | wc -l)" = "$1" ]; }
until_ok test -S "$dir/run/springchick-ipc.sock"
check "eight windows open" until_ok shown 8
sleep 2
rows | tee "$dir/before"
WAYLAND_DISPLAY=$outer shot springchick
kill -9 "$(cat "$dir/pid")"
from=$(date +%s%N)
sleep 0.05
until_ok shown 8 && echo "     back after $((($(date +%s%N) - from) / 1000000)) ms"
sleep 2
rows | tee "$dir/after"
check "a crash brings every window back to its place" cmp -s "$dir/before" "$dir/after"
WAYLAND_DISPLAY=$outer shot after
alive() { [ "$(r api call session.attach_all '{"event_scope":"session"}' | grep -o '"session_id"' | wc -l)" -ge 3 ]; }
check "and ends no session" alive
ipc action close-app >/dev/null
check "closing a window closes only it" until_ok shown 7
sleep 1
check "for good" shown 7
sessions() { r api call session.attach_all '{"event_scope":"session"}' | grep -o '"session_id"' | wc -l; }
had=$(sessions)
: >"$dir/crash" >"$dir/starts"
kill -9 "$(cat "$dir/pid")"
check "a termxy that keeps dying is said to be away" until_ok grep -q "termxy isn't answering" "$dir/springchick.log"
ipc key F9 >/dev/null
check "the terminal key opens a plain terminal" until_ok test -s "$dir/plain"
sleep 4
check "and makes no session" test "$(sessions)" = "$had"
check "it is left alone longer each time" test "$(wc -l <"$dir/starts")" -le 4
rm "$dir/crash"
check "its windows come back when it does" until_ok shown 7
grep -iE 'warn|error' "$dir/springchick.log" | grep -iE 'term|rex' | head
[ -s "$dir/out" ] && sed 's/^/     /' "$dir/out" | head
exit $failed
