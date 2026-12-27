#!/bin/sh
# A stand-in for `rex` in webxy's tests (`link.rs`), run as `$WEBXY_REX` is.
# The server it is given is a folder of the test's own, and the files there
# say what to answer:
#
#   ls             adds "ls" to `told`; prints the contents of `sessions`.
#   forward open   prints http://localhost:PORT/ and stays, PORT being what
#                  --port= asks for, else the contents of `port`. With `mute`
#                  it prints nothing; with `moves` it listens one port up
#                  from the one asked for; with `ends` it does not stay. Adds
#                  "forward SESSION" to `told`, SESSION being where it asks to
#                  be, also when it is refused.
#   block call     adds "METHOD ARGS" to `told`, a call a line, ARGS being
#                  the argument, or the input when that is `-`; prints the
#                  contents of `answer`.
#   api call       the same, with the API's method.
#   events         prints the contents of `events`, and stays with `stay`.
#
# What stays does for a minute, should a test fail before it ends it.
# With `away`, no server answers. What is named in `gone` is not found; with
# `between`, none is, once. With `refuse`, a call fails with that file's words.
# With `slow`, it takes that many seconds to answer.

dir= block= asked= what= words=
while [ $# -gt 0 ]; do
  case "$1" in
    -S) dir=$2; shift ;;
    -s | --session) block=$2; shift ;;
    -b) shift ;;
    --port=*) asked=${1#--port=} ;;
    --*) ;;
    *)
      if [ -z "$what" ]; then what=$1; else words="$words $1"; fi
      ;;
  esac
  shift
done

case "$what" in
  ls | forward) echo "$what${block:+ $block}" >>"$dir/told" ;;
esac
if [ -e "$dir/away" ]; then
  echo "Error: no Rex server is running at $dir" >&2
  exit 4
fi
if [ -n "$block" ] && { rm "$dir/between" 2>/dev/null || grep -qsxF "$block" "$dir/gone"; }; then
  echo "Error: block target \"$block\" not found" >&2
  exit 3
fi

case "$what" in
  ls)
    [ ! -e "$dir/sessions" ] || cat "$dir/sessions"
    ;;
  forward)
    [ ! -e "$dir/mute" ] || exec sleep 60
    port=${asked:-$(cat "$dir/port")}
    [ -z "$asked" ] || [ ! -e "$dir/moves" ] || port=$((asked + 1))
    echo "http://localhost:$port/"
    [ -e "$dir/ends" ] || exec sleep 60
    ;;
  events)
    [ ! -e "$dir/events" ] || cat "$dir/events"
    [ ! -e "$dir/stay" ] || exec sleep 60
    ;;
  block | api)
    # words: " call METHOD ARGS"
    set -- $words
    method=$2 args=$3
    [ "$args" != - ] || args=$(cat)
    echo "$method $args" >>"$dir/told"
    [ ! -e "$dir/slow" ] || sleep "$(cat "$dir/slow")"
    if [ -e "$dir/refuse" ]; then
      echo "Error: $(cat "$dir/refuse")" >&2
      exit 1
    fi
    [ ! -e "$dir/answer" ] || cat "$dir/answer"
    ;;
esac
