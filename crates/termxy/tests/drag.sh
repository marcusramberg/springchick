#!/usr/bin/env bash
# Files dragged between blocks of two servers, which are two machines to each
# other, and between a block and an app.
# Needs what window.sh does, and dragon-drop.
. "$(dirname "$0")/stage.sh"

failed=0
check() { # name, then a command that succeeds
    local name=$1
    shift
    if until_ok "$@"; then echo "ok   $name"; else echo "FAIL $name"; failed=1; shot "failed-$failed-$RANDOM"; fi
}
until_ok() { for _ in $(seq 50); do "$@" && return; sleep 0.1; done; return 1; }
same() { [ "$(cat "$1" 2>/dev/null)" = "$(cat "$2")" ]; }
nothing_in() { [ -z "$(ls -A "$1")" ]; }
# A path may go over the end of a line.
says() { on "$1" capture -b "$2" --trim | tr -d '\n' | grep -qF "$3"; }

on() { # a server, then what to ask it
    local at=$1
    shift
    rex -S "unix://$at" --autostart=false "$@"
}
make() { # server, flavor, options
    on "$1" api call session.new_window "{\"session_id\":\"$(session "$1")\",\"layout\":{\"block\":{\"flavor\":\"com.superlogical.$2\",\"options\":$3}}}" |
        grep -o 'block:[A-Za-z0-9_-]*' | head -1
}
session() { on "$1" api call session.list '{}' | grep -o 'session:[A-Za-z0-9_-]*' | head -1; }

# Where a shell saves what is dropped on it, if it can't tell its folder.
export HOME=$dir
serve
near=$XDG_RUNTIME_DIR/rex/server.sock
far=$dir/far.sock
rex server run --listen "unix://$far" --state-dir "$dir/far-state" --config "$dir/init.lua" >>"$dir/rex.log" 2>&1 &
started+=($!)
until_ok test -S "$far"
mkdir -p "$dir"/{from,near,far,far-shell}
head -c 3000000 /dev/urandom | base64 >"$dir/from/a big.txt"
echo small >"$dir/from/b.txt"
mkdir -p "$dir/from/folder/in"
echo deep >"$dir/from/folder/in/deep"
for at in "$near" "$far"; do on "$at" new --json --shell=none --keep-open -- sleep 1000 >/dev/null; done

files=$(make "$near" fs.browser "{\"working_dir\":\"$dir/from\"}")
shell=$(make "$near" terminal.shell "{\"command\":[\"bash\",\"--norc\",\"-i\"],\"cwd\":\"$dir/near\"}")
far_files=$(make "$far" fs.browser "{\"working_dir\":\"$dir/far\"}")
far_shell=$(make "$far" terminal.shell "{\"command\":[\"bash\",\"--norc\",\"-i\"],\"cwd\":\"$dir/far-shell\"}")

MODE=1600x800 stage
"$bin" >>"$dir/out" 2>&1 &
started+=($!)
until_ok test -S "$dir/run/springchick/term.sock"
# Stands in for springchick: shows the blocks it is given, SERVER=BLOCK=CREATOR.
coproc LIST { python3 -c '
import json, os, socket, sys
s = socket.socket(socket.AF_UNIX)
s.connect(os.environ["XDG_RUNTIME_DIR"] + "/springchick/term.sock")
for line in sys.stdin:
    blocks = [dict(zip(("server", "id", "session", "creator"), b.split("="))) for b in line.split()]
    s.sendall((json.dumps({"call": "blocks", "blocks": [b | {"visible": True} for b in blocks]}) + "\n").encode())
'; }
started+=("$LIST_PID")
# Side by side, each in a column as wide as the others.
columns() {
    local shown=
    count=$#
    for block; do
        case $block in
        "$files" | "$shell") at=$near ;;
        *) at=$far ;;
        esac
        case $block in
        "$files" | "$far_files") by=com.superlogical.fs ;;
        *) by=com.superlogical.terminal ;;
        esac
        shown+="$at=$block=$(session "$at")=$by "
    done
    echo "$shown" >&"${LIST[1]}"
    until_ok has_windows "$count"
    sleep 1.5
}
has_windows() { [ "$(swaymsg -t get_tree | grep -c '"app_id": "rex"')" = "$1" ]; }
plug_mouse 1600 800

columns "$files" "$shell" "$far_files" "$far_shell"

row() { echo "$(($1 * 400 + 60)) $((12 + $2 * 19))"; }
column() { echo "$(($1 * 400 + 60)) 600"; }
carry() { # from X Y to X Y
    mouse move "$1" "$2"
    mouse press
    sleep 0.3
    for step in $(seq 10); do
        mouse move $(($1 + ($3 - $1) * step / 10)) $(($2 + ($4 - $2) * step / 10))
    done
    sleep 0.3
}
drag() {
    carry "$@"
    mouse release
    sleep 0.5
}
folder=1 big=2 small=3

drag $(row 0 $small) $(column 1)
check "a file is pasted in a shell of its own machine by its path, and not run" says "$near" "$shell" "\$ $dir/from/b.txt"
drag $(row 0 $big) $(column 3)
check "it is copied to a shell of another" same "$dir/far-shell/a big.txt" "$dir/from/a big.txt"
check "and pasted there" says "$far" "$far_shell" './a\ big.txt'
drag $(row 0 $small) $(column 2)
check "it is copied to a browser of another" same "$dir/far/b.txt" "$dir/from/b.txt"
drag $(row 0 $folder) $(column 2)
check "so is a folder, with all in it" same "$dir/far/folder/in/deep" "$dir/from/folder/in/deep"
shot blocks
chmod -w "$dir/far"
drag $(row 0 $big) $(column 2)
check "a drop that fails says why" grep -q 'drop: ' "$dir/out"
chmod +w "$dir/far"
check "and leaves nothing" test "$(ls -A "$dir/far" | tr '\n' ' ')" = "b.txt folder "
drag $(row 0 $small) $(column 0)
sleep 1
check "a file dropped in its own folder stays as it is" test "$(ls -A "$dir/from" | tr '\n' ' ')" = "a big.txt b.txt folder "

# An app whose one button is in the middle of the screen.
button="800 392"
app() {
    GDK_BACKEND=wayland stdbuf -oL dragon-drop "$@" >"$dir/app" 2>/dev/null &
    app=$!
    started+=("$app")
    until_ok is_shown dragon
    sleep 1
}
is_shown() { swaymsg -t get_tree | grep -q "\"name\": \"$1\""; }
app --target
drag $(row 0 $small) $button
check "an app is given a file of this machine" grep -qx "file://$dir/from/b.txt" "$dir/app"
drag $(row 2 2) $button
drag $(row 0 $small) $button
check "and none of another" test "$(sort -u "$dir/app")" = "file://$dir/from/b.txt"
shot target
kill "$app"
wait "$app" 2>/dev/null || true
echo from-app >"$dir/an app's.txt"
app "$dir/an app's.txt"
drag $button $(column 2)
check "an app's file is copied to a browser of another machine" same "$dir/far/an app's.txt" "$dir/an app's.txt"
drag $button $(column 1)
check "and pasted by its path in a shell of this one" says "$near" "$shell" "$dir/an\ app\'s.txt"
shot apps
exit $failed
