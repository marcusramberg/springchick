#!/usr/bin/env bash
# Step 0: `termxy dump` against what a Rex server says is on the screen.
# Runs its own server, never the live one.
set -euo pipefail

bin=${1:-target/debug/termxy}
dir=$(mktemp -d)
sock=$dir/server.sock
unset REX_SERVER REX_BLOCK REX_SESSION REX_CONFIG
: >"$dir/init.lua"
rex server run --listen "unix://$sock" --state-dir "$dir/state" --config "$dir/init.lua" \
    >"$dir/log" 2>&1 &
server=$!
trap 'kill $server; wait $server 2>/dev/null || true; rm -rf "$dir"' EXIT
for _ in $(seq 50); do [ -S "$sock" ] && break; sleep 0.1; done

r() { rex -S "unix://$sock" --autostart=false "$@"; }

start() {
    r new --json --shell=none --keep-open -- "$@" |
        grep -o 'block:[A-Za-z0-9_-]*' | head -1
}

failed=0
compare() {
    local name=$1 block=$2
    r capture -b "$block" --trim | sed -e 's/[[:space:]]*$//' | sed -e :a -e '/^\n*$/{$d;N;ba' -e '}' >"$dir/want"
    "$bin" dump --server "$sock" "$block" | sed -e 's/[[:space:]]*$//' | sed -e :a -e '/^\n*$/{$d;N;ba' -e '}' >"$dir/got"
    if [ -s "$dir/want" ] && cmp -s "$dir/want" "$dir/got"; then
        echo "ok   $name ($(wc -l <"$dir/want") lines)"
    else
        echo "FAIL $name"
        diff "$dir/want" "$dir/got" | head -20 || true
        failed=1
    fi
}

shell=$(start bash --norc -i)
r send -b "$shell" $'echo hello; printf "\\e[1;31mred\\e[0m æøå 漢字 🎉\\n"\r'
vim=$(start vim -u NONE /etc/services)
lines=$(start bash -c 'for i in $(seq 10000); do echo "line $i"; done; sleep 1000')
image=$(start bash -c 'printf "before\n\e_Ga=T,f=24,s=2,v=2;%s\e\\\\\nafter\n" "$(head -c 12 /dev/zero | base64)"; sleep 1000')
sleep 3

compare shell "$shell"
compare vim "$vim"
compare "10,000 lines" "$lines"
compare image "$image"
if "$bin" dump --server "$sock" --images "$image" | grep -q '2x2 Rgb, 12 bytes'; then
    echo "ok   image pixels"
else
    echo "FAIL image pixels"
    failed=1
fi
exit $failed
