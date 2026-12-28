"""A logind session and a fingerprint sensor on a system bus of the trial's own."""
import os, sys
import dbus, dbus.bus, dbus.lowlevel, dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

DBusGMainLoop(set_as_default=True)
bus = dbus.SystemBus()
stranger = dbus.bus.BusConnection(os.environ["DBUS_SYSTEM_BUS_ADDRESS"])
MANAGER, SESSION = "org.freedesktop.login1.Manager", "org.freedesktop.login1.Session"
PROPS, DEVICE = "org.freedesktop.DBus.Properties", "net.reactivated.Fprint.Device"


def path_of(id):
    return f"/org/freedesktop/login1/session/_3{id}"


class Session(dbus.service.Object):
    locked = False

    def __init__(self, id, path):
        super().__init__(bus, path)
        self.id = id

    @dbus.service.method(PROPS, in_signature="ss", out_signature="v")
    def Get(self, _, name):
        return {"Id": real.id, "LockedHint": dbus.Boolean(self.locked)}[name]

    @dbus.service.method(SESSION, in_signature="b")
    def SetLockedHint(self, locked):
        real.locked = bool(locked)
        real.PropertiesChanged(SESSION, {"LockedHint": dbus.Boolean(locked)}, [])

    @dbus.service.signal(PROPS, signature="sa{sv}as")
    def PropertiesChanged(self, interface, changed, gone):
        pass

    @dbus.service.signal(SESSION, signature="")
    def Lock(self):
        pass


class Manager(dbus.service.Object):
    @dbus.service.method(MANAGER, in_signature="s", out_signature="o")
    def GetSession(self, id):
        return dbus.ObjectPath(path_of(id))

    @dbus.service.signal(MANAGER, signature="so")
    def SessionNew(self, id, path):
        pass


class Sensor(dbus.service.Object):
    reading = False
    holder = None

    @dbus.service.method("net.reactivated.Fprint.Manager", out_signature="o")
    def GetDefaultDevice(self):
        return dbus.ObjectPath("/net/reactivated/Fprint/Device/0")

    @dbus.service.method(DEVICE, in_signature="s", sender_keyword="who")
    def Claim(self, _, who=None):
        if device.holder:
            raise dbus.DBusException("held", name="net.reactivated.Fprint.Error.AlreadyInUse")
        device.holder = who

    @dbus.service.method(DEVICE, sender_keyword="who")
    def Release(self, who=None):
        self.held_by(who)
        device.holder = None

    @dbus.service.method(DEVICE, in_signature="s", sender_keyword="who")
    def VerifyStart(self, _, who=None):
        self.held_by(who)
        device.reading = True

    @dbus.service.method(DEVICE, sender_keyword="who")
    def VerifyStop(self, who=None):
        self.held_by(who)
        device.reading = False

    def held_by(self, who):
        if device.holder != who:
            raise dbus.DBusException("not yours", name="net.reactivated.Fprint.Error.ClaimDevice")

    @dbus.service.signal(DEVICE, signature="sb")
    def VerifyStatus(self, result, done):
        pass

    @dbus.service.method("trial.Hand", in_signature="s", out_signature="b")
    def Touch(self, result):
        """Whether the sensor was reading to feel it."""
        if device.reading:
            device.VerifyStatus(result, not result.startswith("verify-retry"))
        return device.reading

    @dbus.service.method("trial.Hand", out_signature="b")
    def Reads(self):
        return device.reading

    @dbus.service.method("trial.Hand", in_signature="b")
    def Hold(self, held):
        """Another program has the sensor, and reads."""
        device.holder, device.reading = "another" if held else None, bool(held)

    @dbus.service.method("trial.Hand")
    def AskToLock(self):
        real.Lock()

    @dbus.service.method("trial.Hand")
    def LogInAgain(self):
        global real
        real = Session("2", path_of("2"))
        manager.SessionNew("2", path_of("2"))

    @dbus.service.method("trial.Hand")
    def Forge(self):
        """Another program tells everyone, one by one, to lock, that a finger matched and that the screen is open."""
        unlocked = {"LockedHint": dbus.Boolean(False, variant_level=1)}
        for name in filter(lambda name: name.startswith(":"), bus.list_names()):
            for path, interface, member, signature, args in (
                    ("/net/reactivated/Fprint/Device/0", DEVICE, "VerifyStatus", "sb", ("verify-match", True)),
                    (path_of(real.id), SESSION, "Lock", "", ()),
                    (path_of(real.id), SESSION, "Unlock", "", ()),
                    (path_of(real.id), PROPS, "PropertiesChanged", "sa{sv}as", (SESSION, unlocked, []))):
                said = dbus.lowlevel.SignalMessage(path, interface, member)
                said.append(*args, signature=signature)
                said.set_destination(name)
                stranger.send_message(said)
        stranger.flush()


names = [dbus.service.BusName(n, bus) for n in ("org.freedesktop.login1", "net.reactivated.Fprint")[:1 if "--no-sensor" in sys.argv else 2]]
auto = Session("", "/org/freedesktop/login1/session/auto")
real = Session("1", path_of("1"))
manager = Manager(bus, "/org/freedesktop/login1")
sensors = Sensor(bus, "/net/reactivated/Fprint/Manager")
device = Sensor(bus, "/net/reactivated/Fprint/Device/0")
print("ready", flush=True)
GLib.MainLoop().run()
