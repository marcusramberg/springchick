#!/usr/bin/env python3
"""An omnibar provider with none of springchick's code. It offers to
shout whatever is typed, and does so in a desktop notification.

To have shells and `sc-controls` find it, put a manifest beside the others,
in ~/.local/share/springchick/controls/shout.toml:

    id = "org.example.shout"
    name = "Shout"
    socket = "shout.sock"

    [search]
    group = "shout"

Then `sc-controls shout search hello` is the rows it would add to the
omnibar, and `sc-controls shout pick 'HELLO!'` the first of them, chosen.
"""

import json, os, socket, subprocess, sys, threading


def serve(conn):
    out = conn.makefile("w", encoding="utf-8")

    def send(message):
        out.write(json.dumps(message, ensure_ascii=False) + "\n")
        out.flush()

    for line in conn.makefile("r", encoding="utf-8"):
        request = json.loads(line)
        ident, method, args = request["id"], request["call"], request.get("args") or {}
        if method == "query":
            send({"id": ident, "ok": None})
            text = args["text"]
            if text:
                loud = text.upper() + "!"
                rows = [{"id": loud, "name": f"Shout {loud}", "meta": "as a notification", "verb": "shout"}]
                send({"event": "results", "seq": args["seq"], "rows": rows})
        elif method == "pick":
            try:
                subprocess.Popen(["notify-send", args["id"]])
            except OSError:
                pass  # Nothing here shows notifications.
            send({"id": ident, "ok": None})
        elif method in ("subscribe", "visible"):
            send({"id": ident, "ok": None})
            if method == "subscribe":
                send({"event": "model", "model": {"title": "Shout", "absent": "only answers searches", "unlisted": True}})
        else:
            send({"id": ident, "error": {"code": "method_not_found", "message": f"no method {method!r}"}})


def main():
    runtime = os.environ.get("XDG_RUNTIME_DIR", "/tmp")
    path = sys.argv[1] if len(sys.argv) > 1 else os.path.join(runtime, "springchick/controls/shout.sock")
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
