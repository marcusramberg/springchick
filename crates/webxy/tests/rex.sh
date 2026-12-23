#!/bin/sh
# A stand-in for `rex` in webxy's tests (`link.rs`), run as `$WEBXY_REX` is.
# The session it is given is a folder of the test's own, and the files there
# say what to answer:
#
#   forward open   prints http://localhost:PORT/ and stays, PORT being what
#                  --port= asks for, else the contents of `port`. With `mute`
#                  it prints nothing; with `moves` it listens one port up
#                  from the one asked for.
#   block call     adds "METHOD ARGS" to `told`, a call a line, ARGS being
#                  the argument, or the input when that is `-`; prints the
#                  contents of `answer`.
#   api call       the same, with the API's method.
#   events         prints the contents of `events`, and stays with `stay`.
#
# What stays does for a minute, should a test fail before it ends it.
# With `refuse`, a call fails with that file's words. With `slow`, it takes
# that many seconds to answer.

dir= asked= what= words=
while [ $# -gt 0 ]; do
  case "$1" in
    -s | --session) dir=$2; shift ;;
    -S | -b) shift ;;
    --port=*) asked=${1#--port=} ;;
    --*) ;;
    *)
      if [ -z "$what" ]; then what=$1; else words="$words $1"; fi
      ;;
  esac
  shift
done

case "$what" in
  forward)
    [ ! -e "$dir/mute" ] || exec sleep 60
    port=${asked:-$(cat "$dir/port")}
    [ -z "$asked" ] || [ ! -e "$dir/moves" ] || port=$((asked + 1))
    echo "http://localhost:$port/"
    exec sleep 60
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
    if [ "$what" = api ]; then
      # `api call METHOD JSON` names its session in the JSON alone.
      dir=$(printf '%s' "$args" | sed -n 's/.*"session_id":"\([^"]*\)".*/\1/p')
    fi
    echo "$method $args" >>"$dir/told"
    [ ! -e "$dir/slow" ] || sleep "$(cat "$dir/slow")"
    if [ -e "$dir/refuse" ]; then
      echo "Error: $(cat "$dir/refuse")" >&2
      exit 1
    fi
    [ ! -e "$dir/answer" ] || cat "$dir/answer"
    ;;
esac
