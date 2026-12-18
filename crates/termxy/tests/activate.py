"""Holds term.sock and starts termxy on a connection, as systemd does.
Usage: activate.py SOCKET PIDFILE COMMAND..."""
import os, select, signal, socket, sys

path, pidfile, *command = sys.argv[1:]
os.makedirs(os.path.dirname(path), exist_ok=True)
s = socket.socket(socket.AF_UNIX)
s.bind(path)
s.listen(16)
signal.signal(signal.SIGTERM, lambda *_: (os.kill(child, 15) if child else None, sys.exit()))
child = 0
while True:
    select.select([s], [], [])
    child = os.fork()
    if not child:
        signal.signal(signal.SIGTERM, signal.SIG_DFL)
        os.dup2(s.fileno(), 3)
        os.set_inheritable(3, True)
        os.environ.update(LISTEN_FDS="1", LISTEN_PID=str(os.getpid()))
        os.execvp(command[0], command)
    open(pidfile, "w").write(str(child))
    os.waitpid(child, 0)
    child = 0
