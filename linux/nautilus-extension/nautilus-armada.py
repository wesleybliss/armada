"""Nautilus / Nemo context menu extension for sending files via Armada."""

import json
import sys

import gi

gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
gi.require_version("GObject", "2.0")
from gi.repository import Gio, GLib, GObject

if "nemo" in sys.argv[0].lower():
    gi.require_version("Nemo", "3.0")
    from gi.repository import Nemo as FileManager
else:
    from gi.repository import Nautilus as FileManager

DAEMON_BUS_NAME = "com.gammagamma.armada.Daemon"
DAEMON_OBJECT_PATH = "/com/gammagamma/armada/Daemon"
DAEMON_INTERFACE = "com.gammagamma.armada.Daemon"


class ArmadaShareExtension(GObject.Object, FileManager.MenuProvider):
    """Adds 'Send to <Device>' right-click menu entries for connected Armada peers."""

    def __init__(self):
        GObject.Object.__init__(self)
        self._proxy = None
        self.devices = {}

        Gio.DBusProxy.new_for_bus(
            Gio.BusType.SESSION,
            Gio.DBusProxyFlags.DO_NOT_AUTO_START,
            None,
            DAEMON_BUS_NAME,
            DAEMON_OBJECT_PATH,
            DAEMON_INTERFACE,
            None,
            self._init_async,
            None,
        )

    def _init_async(self, source_obj, res, _user_data):
        try:
            proxy = Gio.DBusProxy.new_for_bus_finish(res)
        except GLib.Error:
            return

        self._proxy = proxy
        proxy.connect("notify::g-name-owner", self._on_name_owner_changed)
        proxy.connect("g-signal", self._on_g_signal)
        self._on_name_owner_changed(proxy, None)

    def _on_name_owner_changed(self, proxy, _pspec):
        if proxy.props.g_name_owner is None:
            self.devices = {}
            return

        proxy.call(
            "ListDevices",
            None,
            Gio.DBusCallFlags.NO_AUTO_START,
            5000,
            None,
            self._on_list_devices,
            None,
        )

    def _on_list_devices(self, proxy, res, _user_data):
        try:
            out = proxy.call_finish(res)
            (devices_json,) = out.unpack()
            self._apply_devices_json(devices_json)
        except Exception:
            self.devices = {}

    def _on_g_signal(self, proxy, _sender_name, signal_name, parameters):
        if proxy.props.g_name_owner is None:
            return
        if signal_name != "DevicesChanged":
            return

        try:
            (devices_json,) = parameters.unpack()
            self._apply_devices_json(devices_json)
        except Exception:
            pass

    def _apply_devices_json(self, devices_json):
        peers = json.loads(devices_json)
        connected = {}
        for peer in peers:
            if peer.get("paired") and peer.get("state") == "connected_authenticated":
                dev_id = peer.get("device_id")
                if dev_id:
                    connected[dev_id] = peer.get("device_name") or dev_id
        self.devices = connected

    def _on_send_finished(self, proxy, res, _user_data):
        try:
            proxy.call_finish(res)
        except Exception:
            pass

    def send_files(self, _menu, files, device_id):
        if self._proxy is None or self._proxy.props.g_name_owner is None:
            return

        paths = []
        for file_info in files:
            location = file_info.get_location()
            if location is not None:
                path = location.get_path()
                if path:
                    paths.append(path)

        if not paths:
            return

        self._proxy.call(
            "SendFiles",
            GLib.Variant("(sas)", (device_id, paths)),
            Gio.DBusCallFlags.NO_AUTO_START,
            10000,
            None,
            self._on_send_finished,
            None,
        )

    def get_file_items(self, *args):
        files = args[-1]
        if not files:
            return ()

        for file_info in files:
            if file_info.get_uri_scheme() != "file" or file_info.is_directory():
                return ()
            loc = file_info.get_location()
            if loc is None or not loc.get_path():
                return ()

        if not self.devices:
            return ()

        ordered = sorted(self.devices.items(), key=lambda kv: kv[1].lower())

        if len(ordered) == 1:
            device_id, name = ordered[0]
            menu = FileManager.MenuItem(
                name=f"ArmadaShareExtension::Device_{device_id}",
                label=f"Send to {name}",
            )
            menu.connect("activate", self.send_files, files, device_id)
            return (menu,)

        menu = FileManager.MenuItem(
            name="ArmadaShareExtension::Devices",
            label="Send to Armada Device",
        )
        submenu = FileManager.Menu()
        menu.set_submenu(submenu)

        for device_id, name in ordered:
            item = FileManager.MenuItem(
                name=f"ArmadaShareExtension::Device_{device_id}",
                label=name,
            )
            item.connect("activate", self.send_files, files, device_id)
            submenu.append_item(item)

        return (menu,)
