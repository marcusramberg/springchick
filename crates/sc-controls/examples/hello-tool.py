#!/usr/bin/env python3
"""A tool for springchick's drawers with none of its code: the protocol is enough.

It listens on a socket in $XDG_RUNTIME_DIR/springchick/controls, sends its
whole model to every client that subscribes, and does what any of them picks. To
have shells and `sc-controls` find it, put a manifest beside the others, in
~/.local/share/springchick/controls/hello.toml:

    id = "org.example.hello"
    name = "Hello"
    socket = "hello.sock"

Then `sc-controls hello` is its drawer in the terminal, `sc-controls hello
pick coffee` one of its verbs, and springchick's `drawer:org.example.hello`
action its drawer by the rail.
"""

import json
import os
import socket
import sys
import threading

ID = "org.example.hello"
DRINKS = ["tea", "coffee", "water"]

lock = threading.Lock()
clients = []  # the files of those who subscribed
state = {"on": True, "picked": "tea", "said": "pick one with ↵"}


def model():
    rows = [
        {"id": d, "name": d, "sub": f"a cup of {d}", "mark": d == state["picked"], "verbs": ["pick"]}
        for d in DRINKS
    ]
    return {
        "title": "Hello",
        "icon": {"state": "on" if state["on"] else "off"},
        "switch": {"label": "kettle", "on": state["on"]},
        "sections": [{"title": "drinks", "count": str(len(rows)), "rows": rows}] if state["on"] else [],
        "verbs": [
            {"id": "move", "key": "j/k", "label": "move", "scope": "drawer"},
            {"id": "pick", "key": "↵", "label": "pick", "scope": "row"},
            {"id": "power", "key": "t", "label": "on/off", "scope": "drawer"},
            {"id": "close", "key": "esc", "label": "close", "scope": "drawer"},
        ],
        "status": {"text": state["said"]},
    }


def send(out, message):
    try:
        out.write(json.dumps(message, ensure_ascii=False) + "\n")
        out.flush()
        return True
    except OSError:
        return False


def publish():
    event = {"event": "model", "model": model()}
    clients[:] = [out for out in clients if send(out, event)]


def call(method, args, out):
    """Does one call. Returns its result, or raises (code, message)."""
    if method == "describe":
        return {"id": ID, "v": 1, "methods": {m: {} for m in ("describe", "subscribe", "visible", "act", "answer", "cancel")}}
    if method == "subscribe":
        clients.append(out)
        return None
    if method in ("visible", "answer", "cancel"):
        return None
    if method == "act":
        verb, row = args.get("verb"), args.get("row")
        if verb == "power":
            state["on"] = not state["on"]
            state["said"] = "the kettle is on" if state["on"] else "the kettle is off"
        elif verb == "pick":
            if row not in DRINKS:
                raise LookupError(("unknown_row", f"no row {row!r}"))
            state["picked"] = row
            state["said"] = f"picked {row}"
        else:
            raise LookupError(("bad_request", f"no verb {verb!r}"))
        publish()
        return None
    raise LookupError(("method_not_found", f"no method {method!r}"))


def serve(conn):
    lines = conn.makefile("r", encoding="utf-8")
    out = conn.makefile("w", encoding="utf-8")
    for line in lines:
        try:
            request = json.loads(line)
            ident, method = request["id"], request["call"]
        except (ValueError, KeyError, TypeError):
            send(out, {"id": None, "error": {"code": "bad_request", "message": "not a call"}})
            continue
        with lock:
            try:
                result = call(method, request.get("args") or {}, out)
                send(out, {"id": ident, "ok": result})
                if method == "subscribe":
                    send(out, {"event": "model", "model": model()})
            except LookupError as error:
                code, message = error.args[0]
                send(out, {"id": ident, "error": {"code": code, "message": message}})
    with lock:
        if out in clients:
            clients.remove(out)


def main():
    runtime = os.environ.get("XDG_RUNTIME_DIR", "/tmp")
    path = sys.argv[1] if len(sys.argv) > 1 else os.path.join(runtime, "springchick/controls/hello.sock")
    os.makedirs(os.path.dirname(path), mode=0o700, exist_ok=True)
    if os.path.exists(path):
        os.unlink(path)
    listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    listener.bind(path)
    os.chmod(path, 0o600)
    listener.listen()
    while True:
        conn, _ = listener.accept()
        threading.Thread(target=serve, args=(conn,), daemon=True).start()


if __name__ == "__main__":
    main()
