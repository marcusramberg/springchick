"""A virtual mouse that stays plugged in. Takes `move X Y`, `press`, `release`
and `wheel N` on stdin, and says `ok` after each."""
import os, socket, struct, sys, time

s = socket.socket(socket.AF_UNIX)
s.connect(os.path.join(os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"]))
width, height = int(sys.argv[1]), int(sys.argv[2])


def send(obj, op, body=b""):
    s.sendall(struct.pack("<IHH", obj, op, 8 + len(body)) + body)


def u(*values):
    return b"".join(struct.pack("<I", v & 0xFFFFFFFF) for v in values)


def text(t):
    raw = t.encode() + b"\0"
    return u(len(raw)) + raw + b"\0" * (-len(raw) % 4)


buffer = b""


def sync(new, on=lambda *_: None):
    global buffer
    send(1, 0, u(new))
    while True:
        while len(buffer) >= 8:
            obj, op, size = struct.unpack("<IHH", buffer[:8])
            if len(buffer) < size:
                break
            body, buffer = buffer[8:size], buffer[size:]
            if obj == 1 and op == 0:
                sys.exit("protocol error: %r" % body)
            if obj == new:
                return
            on(obj, op, body)
        buffer += s.recv(65536)


manager = None


def on_global(obj, op, body):
    global manager
    if obj == 2 and op == 0:
        name, n = struct.unpack("<II", body[:8])
        if body[8 : 8 + n - 1] == b"zwlr_virtual_pointer_manager_v1":
            manager = name


send(1, 1, u(2))
sync(3, on_global)
send(2, 0, u(manager) + text("zwlr_virtual_pointer_manager_v1") + u(1, 4))
send(4, 0, u(0, 5))
serial = 6
sync(serial)
now = lambda: int(time.monotonic() * 1000)
for line in sys.stdin:
    word, *args = line.split()
    if word == "move":
        send(5, 1, u(now(), int(args[0]), int(args[1]), width, height))
    elif word in ("press", "release"):
        send(5, 2, u(now(), 0x110, word == "press"))
    elif word == "wheel":
        steps = int(args[0])
        send(5, 5, u(0))
        send(5, 7, u(now(), 0, steps * 15 * 256, steps))
    send(5, 4)
    serial += 1
    sync(serial)
    print("ok", flush=True)
