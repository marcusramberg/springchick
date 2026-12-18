#!/usr/bin/env bash
# Steps 1 and 2: windows on a headless desktop against a private Rex server.
# Needs sway, grim, wtype, wl-clipboard, socat and python3.
. "$(dirname "$0")/stage.sh"

failed=0
check() { # name, then a command that succeeds
    local name=$1
    shift
    if "$@"; then echo "ok   $name"; else echo "FAIL $name"; failed=1; fi
}
until_ok() { for _ in $(seq 100); do "$@" && return; sleep 0.1; done; return 1; }
same() { cmp -s "$dir/shots/$1.png" "$dir/shots/$2.png"; }
different() { ! same "$@"; }
windows() { swaymsg -t get_tree | grep -c '"app_id": "rex"' || true; }
has_windows() { [ "$(windows)" = "$1" ]; }
says() { r capture -b "$1" --trim | grep -q "$2"; }
gone() { ! kill -0 "$1" 2>/dev/null; }

show() {
    "$bin" show --server "$1" "$2" >>"$dir/out" 2>&1 &
    shown=$!
    started+=("$shown")
    until_ok has_windows 1
}
hide() { kill -9 "$shown"; wait "$shown" 2>/dev/null || true; until_ok has_windows 0; }

# The bottom and the top of the scrollback, as pictures.
pictures() {
    sleep 1
    shot "$1-end"
    type -M shift -k Home
    sleep 1.5
    shot "$1-top"
}

serve
stage
noise='for i in $(seq 20000); do printf "\e[3%dmline %d\e[0m\n" $((i % 8)) $i; done; echo done; exec sleep 1000'

# A window killed during heavy output.
b=$(start bash -c "sleep 2; $noise")
show "$sock" "$b"
sleep 2
hide
show "$sock" "$b"
until_ok says "$b" '^done'
pictures killed
hide
show "$sock" "$b"
pictures fresh
check "a window killed in heavy output misses nothing at the end" same killed-end fresh-end
check "nor at the top" same killed-top fresh-top
hide

# A connection cut during heavy output, twice.
tunnel() {
    rm -f "$dir/far.sock"
    socat "UNIX-LISTEN:$dir/far.sock,fork" "UNIX-CONNECT:$sock" &
    tunnel=$!
    started+=("$tunnel")
    until_ok test -S "$dir/far.sock"
}
cut_off() {
    pkill -P "$tunnel" || true
    kill "$tunnel"
    wait "$tunnel" 2>/dev/null || true
}
tunnel
b=$(start bash -c "sleep 2; $noise")
show "$dir/far.sock" "$b"
sleep 2
cut_off
sleep 1
tunnel
sleep 2.5
cut_off
sleep 3
tunnel
until_ok says "$b" '^done'
sleep 4
pictures cut
check "a cut connection misses nothing at the end" same cut-end fresh-end
check "nor at the top" same cut-top fresh-top
hide
cut_off

# Size, keys, clipboard, links and exit.
mkdir -p "$dir/config/termxy"
ln -s "${XDG_CONFIG_HOME:-$HOME/.config}/ghostty" "$dir/config/ghostty"
cat >"$dir/config/termxy/hints.ini" <<'END'
[regex:git-hashes]
regex=([a-fA-F0-9]{7,40})

[regex:path]
regex=([a-z/]+\.rs)
launch=xdg-open "file ${match}"

[key-bindings]
regex-copy=[git-hashes] Control+Shift+g
regex-launch=[path] Control+Shift+p
show-urls-persistent=Control+Shift+u
END
export XDG_CONFIG_HOME=$dir/config
b=$(start bash --norc -i)
show "$sock" "$b"
sleep 1
type 'stty size' -k Return
check "the terminal has the window's size" until_ok says "$b" '^4[0-9] 14[0-9]$'
swaymsg output HEADLESS-1 mode 800x600 >/dev/null
sleep 1
type 'clear; stty size' -k Return
check "and follows it" until_ok says "$b" '^3[0-9] 9[0-9]$'

printf 'echo pasted-text' | wl-copy
type -M ctrl -M shift -k v -m shift -m ctrl
type -k Return
check "pasting" until_ok says "$b" '^pasted-text'
type "clear; printf '\\033]52;c;%s\\007' \$(printf from-osc52 | base64)" -k Return
copied() { [ "$(wl-paste -n 2>/dev/null)" = "$1" ]; }
check "a program copies" until_ok copied from-osc52
type 'clear; echo; echo chosen' -k Return
sleep 0.5
plug_mouse 800 600
mouse move 30 42
click
click
check "a double click selects and copies" until_ok copied chosen

type 'clear; rex open https://example.com/x; echo status $?' -k Return
opened() { grep -q "$1" "$dir/opened" 2>/dev/null; }
not_opened() { ! opened "$1"; }
check "rex open opens it here" until_ok opened 'xdg-open https://example.com/x'
check "and is answered" until_ok says "$b" '^status 0'
type 'clear; seq 500' -k Return
until_ok says "$b" '^500'
sleep 0.5
shot bottom
mouse wheel -3
sleep 0.5
shot wheel
check "the wheel scrolls back" different bottom wheel
mouse wheel 3
sleep 1.5
shot bottom2
check "and forward" same bottom bottom2
type "clear; echo http://example.com/clicked" -k Return
sleep 0.5
mouse move 60 25
wtype -s 300 -M ctrl -s 700 -m ctrl & held=$!
sleep 0.6
click
wait $held
check "Ctrl and a click open a link" until_ok opened 'xdg-open http://example.com/clicked'
type "clear; echo http://example.com/plain" -k Return
sleep 0.5
click
check "so does a plain click" until_ok opened 'xdg-open http://example.com/plain'
type "clear; echo http://example.com/dragged" -k Return
sleep 0.8
mouse press
mouse move 120 25
mouse release
sleep 0.5
check "dragging from a link doesn't open it" not_opened dragged

hint() { type -M ctrl -M shift -k "$1" -m shift -m ctrl; sleep 0.5; }
type 'clear; echo http://example.com/hinted; echo eea6589 src/main.rs; echo http://example.com/second' -k Return
sleep 0.5
shot plain
hint o
shot hints
check "Ctrl+Shift+O labels the links" different plain hints
type a
check "typing a label opens its link" until_ok opened 'xdg-open http://example.com/hinted'
sleep 0.5
shot unhinted
check "and takes the labels away" same plain unhinted
hint g
type s
check "a pattern's match is copied" until_ok copied eea6589
hint p
type s
check "or given to its command" until_ok opened 'xdg-open file src/main.rs'
hint u
type -k Escape
sleep 0.5
shot escaped
check "Escape leaves, and the program isn't told" same plain escaped
hint u
type s
until_ok opened 'xdg-open http://example.com/second'
type a
opened_twice() { [ "$(grep -c '^systemd-run.*/hinted' "$dir/opened")" = 2 ]; }
check "labels can stay for more than one" until_ok opened_twice
type -k Escape

mouse move 60 25
type "clear; printf '\\e[?1000h\\e[?1006hhttp://example.com/asked\\n'; cat -v" -k Return
sleep 0.5
click
check "a click opens a link in a program that has the mouse" until_ok opened 'xdg-open http://example.com/asked'
type "x" -k Return
check "which isn't told of it" until_ok says "$b" '^x'
mouse move 60 200
click
check "a program that asks gets the mouse" until_ok says "$b" '\^\[\[<0;'
type -M ctrl -k c -m ctrl
type "printf '\\e[?1000l'; exit" -k Return
check "the window goes when the program ends" until_ok gone "$shown"

# What springchick does.
export DIR=$dir
cat >"$dir/shell.py" <<'END'
import json, os, socket, sys, time
hidden, sock, *pairs = sys.argv[1:]
s = socket.socket(socket.AF_UNIX)
for _ in range(200):
    try:
        s.connect(os.environ["DIR"] + "/run/springchick/term.sock")
        break
    except OSError:
        time.sleep(0.01)
blocks = []
for pair in pairs:
    block, session = pair.split("=")
    blocks.append({"id": block, "session": session, "server": sock, "visible": hidden != "hidden"})
s.sendall((json.dumps({"call": "blocks", "blocks": blocks}) + "\n").encode())
for line in s.makefile():
    print(line.strip(), flush=True)
END
pair() {
    local json
    json=$(r new --json --shell=none -- "$@")
    echo "$(grep -o 'block:[A-Za-z0-9_-]*' <<<"$json" | head -1)=$(grep -o 'session:[A-Za-z0-9_-]*' <<<"$json" | head -1)"
}
pairs=()
for n in $(seq 8); do
    pairs+=("$(pair bash -c "seq 2000; echo block $n; exec sleep 1000")")
done
serve_shell() {
    "$bin" >>"$dir/out" 2>&1 &
    term=$!
    started+=("$term")
    python3 "$dir/shell.py" "${1:-visible}" "$sock" "${pairs[@]}" >"$dir/events" 2>&1 &
    started+=($!)
}
serve_shell
check "springchick's list opens eight windows" until_ok has_windows 8
sleep 3
pss=$(awk '/^Pss:/ {print int($2 / 1024)}' "/proc/$term/smaps_rollup")
echo "     $pss MB for eight windows"
check "under 200 MB" test "$pss" -lt 200
kill -9 "$term"
until_ok has_windows 0
from=$(date +%s%N)
serve_shell
until_ok has_windows 8
echo "     $((($(date +%s%N) - from) / 1000000)) ms until eight windows are back"
last=${pairs[7]%%=*}
r send -b "$last" -- $'\x03' >/dev/null 2>&1 || r send -b "$last" $'\x03'
told() { grep -q "$1" "$dir/events"; }
check "an exit is reported" until_ok told '"why": *"exited"'
check "and closes only its window" until_ok has_windows 7

[ -s "$dir/out" ] && sed 's/^/     /' "$dir/out"
exit $failed
