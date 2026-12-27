"""A logind session and a fingerprint sensor on a system bus of the trial's own."""
import sys
import dbus, dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

DBusGMainLoop(set_as_default=True)
bus = dbus.SystemBus()
MANAGER, SESSION = "org.freedesktop.login1.Manager", "org.freedesktop.login1.Session"
PROPS, DEVICE = "org.freedesktop.DBus.Properties", "net.reactivated.Fprint.Device"


class Session(dbus.service.Object):
    locked = False

    @dbus.service.method(PROPS, in_signature="ss", out_signature="v")
    def Get(self, _, name):
        return {"Id": "1", "LockedHint": dbus.Boolean(self.locked)}[name]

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
    def GetSession(self, _):
        return dbus.ObjectPath("/org/freedesktop/login1/session/_31")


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

    @dbus.service.method("trial.Hand")
    def AskToLock(self):
        real.Lock()


names = [dbus.service.BusName(n, bus) for n in ("org.freedesktop.login1", "net.reactivated.Fprint")[:1 if "--no-sensor" in sys.argv else 2]]
auto = Session(bus, "/org/freedesktop/login1/session/auto")
real = Session(bus, "/org/freedesktop/login1/session/_31")
manager = Manager(bus, "/org/freedesktop/login1")
sensors = Sensor(bus, "/net/reactivated/Fprint/Manager")
device = Sensor(bus, "/net/reactivated/Fprint/Device/0")
print("ready", flush=True)
GLib.MainLoop().run()
