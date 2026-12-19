#!/usr/bin/env python3
"""Mock com.gammagamma.armada.Daemon D-Bus service for testing the GNOME Shell extension."""

import argparse
import json
import os
import sys
import time

import gi

gi.require_version("Gio", "2.0")
gi.require_version("GLib", "2.0")
from gi.repository import Gio, GLib

DAEMON_BUS_NAME = "com.gammagamma.armada.Daemon"
DAEMON_OBJECT_PATH = "/com/gammagamma/armada/Daemon"
DAEMON_IFACE_NAME = "com.gammagamma.armada.Daemon"
MOCK_IFACE_NAME = "com.gammagamma.armada.MockTest"

NOTIFIER_BUS_NAME = "com.gammagamma.armada.GnomeNotifier"
NOTIFIER_OBJECT_PATH = "/com/gammagamma/armada/GnomeNotifier"
NOTIFIER_IFACE_NAME = "com.gammagamma.armada.GnomeNotifier"

INTROSPECTION_XML = """
<node>
  <interface name="com.gammagamma.armada.Daemon">
    <method name="GetLocalInfo">
      <arg type="s" direction="out" name="info_json"/>
    </method>
    <method name="ListDevices">
      <arg type="s" direction="out" name="devices_json"/>
    </method>
    <method name="ListTransfers">
      <arg type="s" direction="out" name="transfers_json"/>
    </method>
    <method name="ListPendingPairRequests">
      <arg type="s" direction="out" name="pending_json"/>
    </method>
    <method name="TriggerDiscovery"/>
    <method name="ApprovePair">
      <arg type="s" direction="in" name="device_id"/>
    </method>
    <method name="RejectPair">
      <arg type="s" direction="in" name="device_id"/>
    </method>
    <method name="UnpairDevice">
      <arg type="s" direction="in" name="device_id"/>
    </method>
    <method name="SendFiles">
      <arg type="s" direction="in" name="device_id"/>
      <arg type="as" direction="in" name="file_paths"/>
      <arg type="s" direction="out" name="transfer_id"/>
    </method>
    <method name="CancelTransfer">
      <arg type="s" direction="in" name="transfer_id"/>
    </method>
    <method name="GetDownloadDir">
      <arg type="s" direction="out" name="download_dir"/>
    </method>
    <method name="SetDownloadDir">
      <arg type="s" direction="in" name="path"/>
    </method>
    <method name="GetSettings">
      <arg type="s" direction="out" name="settings_json"/>
    </method>
    <method name="UpdateSettings">
      <arg type="s" direction="in" name="settings_json"/>
      <arg type="s" direction="out" name="updated_json"/>
    </method>
    <method name="ListMessages">
      <arg type="s" direction="in" name="device_id"/>
      <arg type="s" direction="out" name="messages_json"/>
    </method>
    <method name="SendMessage">
      <arg type="s" direction="in" name="device_id"/>
      <arg type="s" direction="in" name="text"/>
      <arg type="s" direction="out" name="message_json"/>
    </method>
    <method name="ListSmsConversations">
      <arg type="s" direction="in" name="device_id"/>
      <arg type="s" direction="out" name="conversations_json"/>
    </method>
    <method name="ReplySms">
      <arg type="s" direction="in" name="device_id"/>
      <arg type="s" direction="in" name="thread_key"/>
      <arg type="s" direction="in" name="reply_key"/>
      <arg type="as" direction="in" name="addresses"/>
      <arg type="s" direction="in" name="body"/>
      <arg type="s" direction="out" name="result_json"/>
    </method>
    <method name="OpenSmsChat">
      <arg type="s" direction="in" name="device_id"/>
      <arg type="s" direction="in" name="thread_key"/>
      <arg type="s" direction="in" name="activation_token"/>
    </method>
    <method name="OpenApp">
      <arg type="s" direction="in" name="page"/>
      <arg type="s" direction="in" name="activation_token"/>
    </method>
    <method name="GetAvailableUpdate">
      <arg type="s" direction="out" name="update_json"/>
    </method>
    <method name="OpenMessages">
      <arg type="s" direction="in" name="device_id"/>
      <arg type="s" direction="in" name="activation_token"/>
    </method>
    <method name="OpenSendFiles">
      <arg type="s" direction="in" name="device_id"/>
      <arg type="s" direction="in" name="activation_token"/>
    </method>
    <method name="DismissSmsNotification">
      <arg type="s" direction="in" name="device_id"/>
      <arg type="s" direction="in" name="notification_key"/>
      <arg type="s" direction="in" name="thread_key"/>
    </method>
    <signal name="DevicesChanged">
      <arg type="s" name="devices_json"/>
    </signal>
    <signal name="PairingRequested">
      <arg type="s" name="request_json"/>
    </signal>
    <signal name="TransfersChanged">
      <arg type="s" name="transfers_json"/>
    </signal>
    <signal name="MessagesChanged">
      <arg type="s" name="messages_json"/>
    </signal>
    <signal name="SmsConversationsChanged">
      <arg type="s" name="device_id"/>
      <arg type="s" name="conversations_json"/>
    </signal>
    <signal name="SettingsChanged">
      <arg type="s" name="settings_json"/>
    </signal>
    <signal name="UpdateAvailable">
      <arg type="s" name="update_json"/>
    </signal>
  </interface>
  <interface name="com.gammagamma.armada.MockTest">
    <method name="TriggerTestEvents">
      <arg type="s" direction="out" name="report_json"/>
    </method>
    <method name="SendDemoSms">
      <arg type="b" direction="out" name="handled"/>
    </method>
    <method name="SetManyDevices">
      <arg type="i" direction="in" name="count"/>
      <arg type="i" direction="out" name="total_count"/>
    </method>
  </interface>
</node>
"""


class MockArmadaDaemon:
    def __init__(self, calls_log_path=None):
        self.calls_log_path = calls_log_path
        self.connection = None
        self.download_dir = os.path.expanduser("~/Downloads")
        self.devices = [
            {
                "device_id": "galaxy-s24-demo",
                "device_name": "Galaxy S24",
                "device_type": "android",
                "capabilities": ["files", "messages", "share_url", "sms"],
                "form_factor": "phone",
                "paired": True,
                "state": "connected_authenticated",
                "known_addresses": ["192.168.1.42:51716"],
                "discovered_addrs": ["192.168.1.42:51716"],
                "cert_fingerprint": "AA:BB:CC:DD",
                "battery": {
                    "level": 94,
                    "is_charging": True,
                    "is_present": True,
                },
                "pending_pairing": None,
            },
            {
                "device_id": "galaxy-tab-s9-demo",
                "device_name": "Galaxy Tab S9",
                "device_type": "android",
                "capabilities": ["files", "messages", "share_url"],
                "form_factor": "tablet",
                "paired": True,
                "state": "connected_authenticated",
                "known_addresses": ["192.168.1.43:51716"],
                "discovered_addrs": ["192.168.1.43:51716"],
                "cert_fingerprint": "11:22:33:44",
                "battery": {
                    "level": 97,
                    "is_charging": False,
                    "is_present": True,
                },
                "pending_pairing": None,
            },
            {
                "device_id": "workstation-demo",
                "device_name": "Workstation",
                "device_type": "linux",
                "capabilities": ["files", "messages", "share_url"],
                "form_factor": "desktop",
                "paired": True,
                "state": "disconnected",
                "known_addresses": ["192.168.1.50:51716"],
                "discovered_addrs": [],
                "cert_fingerprint": "55:66:77:88",
                "battery": None,
                "pending_pairing": None,
            },
        ]
        self.transfers = [
            {
                "transfer_id": "tx-demo-1",
                "peer_id": "galaxy-s24-demo",
                "direction": "outgoing",
                "status": "in_progress",
                "items": [
                    {
                        "file_id": "f-1",
                        "name": "photo.jpg",
                        "size": 1_000_000,
                        "local_path": None,
                        "bytes_transferred": 450_000,
                        "completed": False,
                    }
                ],
                "bytes_transferred": 450_000,
                "total_bytes": 1_000_000,
                "error": None,
            }
        ]
        self.pending_pairs = []
        self.sms_conversations = {
            "galaxy-s24-demo": [
                {
                    "thread_key": "thread-100",
                    "title": "Alice",
                    "addresses": ["+15550199"],
                    "is_group": False,
                    "last_message_preview": "See you at 5?",
                    "last_timestamp_ms": int(time.time() * 1000),
                    "unread_count": 2,
                    "transport": "rcs",
                    "can_reply": True,
                    "reply_key": "rk-1",
                }
            ],
            "galaxy-tab-s9-demo": [],
        }
        self.messages = []

    def _log_call(self, method_name, args=None):
        if not self.calls_log_path:
            return
        entry = {"ts": time.time(), "method": method_name, "args": args}
        with open(self.calls_log_path, "a", encoding="utf-8") as fh:
            fh.write(json.dumps(entry) + "\n")

    def _emit_signal(self, signal_name, variant):
        if self.connection is None:
            return
        self.connection.emit_signal(
            None,
            DAEMON_OBJECT_PATH,
            DAEMON_IFACE_NAME,
            signal_name,
            variant,
        )

    def _call_gnome_notifier_show(self, payload):
        out = self.connection.call_sync(
            NOTIFIER_BUS_NAME,
            NOTIFIER_OBJECT_PATH,
            NOTIFIER_IFACE_NAME,
            "ShowSmsNotification",
            GLib.Variant("(s)", (json.dumps(payload),)),
            GLib.VariantType("(b)"),
            Gio.DBusCallFlags.NO_AUTO_START,
            5000,
            None,
        )
        return bool(out.unpack()[0])

    def _call_gnome_notifier_close(self, notif_key):
        self.connection.call_sync(
            NOTIFIER_BUS_NAME,
            NOTIFIER_OBJECT_PATH,
            NOTIFIER_IFACE_NAME,
            "CloseSmsNotification",
            GLib.Variant("(s)", (notif_key,)),
            None,
            Gio.DBusCallFlags.NO_AUTO_START,
            5000,
            None,
        )

    def _call_gnome_notifier_copy(self, text):
        out = self.connection.call_sync(
            NOTIFIER_BUS_NAME,
            NOTIFIER_OBJECT_PATH,
            NOTIFIER_IFACE_NAME,
            "CopyToClipboard",
            GLib.Variant("(s)", (text,)),
            GLib.VariantType("(b)"),
            Gio.DBusCallFlags.NO_AUTO_START,
            5000,
            None,
        )
        return bool(out.unpack()[0])

    def _send_demo_sms_pair(self):
        payload1 = {
            "device_id": "galaxy-s24-demo",
            "notification_key": "sms-notif-1",
            "thread_key": "thread-100",
            "sender_name": "Alice",
            "conversation_title": "Alice",
            "is_group": False,
            "summary": "Alice",
            "body_markup": "Hey! Your verification code is <b>482910</b>",
            "plain_body": "Hey! Your verification code is 482910",
            "avatar_path": None,
            "transport": "rcs",
            "can_reply": True,
            "reply_key": "rk-1",
            "addresses": ["+15550199"],
            "otp_code": "482910",
        }
        handled1 = self._call_gnome_notifier_show(payload1)

        payload2 = dict(payload1)
        payload2["notification_key"] = "sms-notif-2"
        payload2["body_markup"] = "Updated: code is <b>482910</b> (valid 5 min)"
        payload2["plain_body"] = "Updated: code is 482910 (valid 5 min)"
        handled2 = self._call_gnome_notifier_show(payload2)
        return handled1, handled2

    def _make_many_devices(self, count):
        extra = []
        for idx in range(1, max(0, int(count)) + 1):
            is_android = idx % 2 == 1
            extra.append(
                {
                    "device_id": f"extra-device-{idx:02d}",
                    "device_name": f"Test {'Phone' if is_android else 'Laptop'} {idx:02d}",
                    "device_type": "android" if is_android else "linux",
                    "capabilities": ["files", "messages", "share_url", "sms"] if is_android else ["files", "messages", "share_url"],
                    "form_factor": "phone" if is_android else "laptop",
                    "paired": True,
                    "state": "connected_authenticated",
                    "known_addresses": [f"192.168.1.{100 + idx}:51716"],
                    "discovered_addrs": [f"192.168.1.{100 + idx}:51716"],
                    "cert_fingerprint": f"AA:BB:{idx:02X}:DD",
                    "battery": {
                        "level": max(15, (idx * 17) % 100),
                        "is_charging": idx % 3 == 0,
                        "is_present": True,
                    },
                    "pending_pairing": None,
                }
            )
        return extra

    def handle_method_call(
        self,
        _connection,
        _sender,
        _object_path,
        interface_name,
        method_name,
        parameters,
        invocation,
    ):
        args = parameters.unpack() if parameters is not None else ()
        self._log_call(f"{interface_name}.{method_name}", list(args))

        if interface_name == MOCK_IFACE_NAME:
            if method_name == "SendDemoSms":
                try:
                    handled1, _ = self._send_demo_sms_pair()
                    invocation.return_value(GLib.Variant("(b)", (handled1,)))
                except Exception as exc:
                    invocation.return_dbus_error(
                        "com.gammagamma.armada.MockError", str(exc)
                    )
                return

            if method_name == "SetManyDevices":
                try:
                    count = max(0, int(args[0])) if args else 12
                    base = self.devices[:3]
                    extra_needed = max(0, count - len(base))
                    self.devices = base + self._make_many_devices(extra_needed)
                    self._emit_signal(
                        "DevicesChanged", GLib.Variant("(s)", (json.dumps(self.devices),))
                    )
                    invocation.return_value(GLib.Variant("(i)", (len(self.devices),)))
                except Exception as exc:
                    invocation.return_dbus_error(
                        "com.gammagamma.armada.MockError", str(exc)
                    )
                return

            if method_name == "TriggerTestEvents":
                report = {}
                try:
                    # 0. Exercise a 12-device list and then restore the default devices
                    saved_devices = list(self.devices)
                    many_devices = saved_devices + self._make_many_devices(9)
                    self.devices = many_devices
                    self._emit_signal(
                        "DevicesChanged", GLib.Variant("(s)", (json.dumps(self.devices),))
                    )
                    self.devices = saved_devices
                    self._emit_signal(
                        "DevicesChanged", GLib.Variant("(s)", (json.dumps(self.devices),))
                    )

                    # 1. Drop Galaxy S24 battery from 94% charging -> 12% discharging (low battery alert)
                    self.devices[0]["battery"] = {
                        "level": 12,
                        "is_charging": False,
                        "is_present": True,
                    }
                    self._emit_signal(
                        "DevicesChanged", GLib.Variant("(s)", (json.dumps(self.devices),))
                    )

                    # 2. Update transfer progress -> complete
                    self.transfers[0]["bytes_transferred"] = 800_000
                    self._emit_signal(
                        "TransfersChanged",
                        GLib.Variant("(s)", (json.dumps(self.transfers),)),
                    )
                    self.transfers[0]["bytes_transferred"] = 1_000_000
                    self.transfers[0]["status"] = "completed"
                    self._emit_signal(
                        "TransfersChanged",
                        GLib.Variant("(s)", (json.dumps(self.transfers),)),
                    )

                    # 3. Emit PairingRequested and then clear it
                    pair_req = {
                        "device_id": "pixel-9-test",
                        "device_name": "Pixel 9",
                        "device_type": "android",
                        "verification_code": "4821-9034",
                        "cert_fingerprint": "99:88:77:66",
                        "incoming": True,
                    }
                    self.pending_pairs = [pair_req]
                    self._emit_signal(
                        "PairingRequested",
                        GLib.Variant("(s)", (json.dumps(pair_req),)),
                    )
                    self.pending_pairs = []
                    self._emit_signal(
                        "DevicesChanged", GLib.Variant("(s)", (json.dumps(self.devices),))
                    )

                    # 4. Update SMS unread count
                    self.sms_conversations["galaxy-s24-demo"][0]["unread_count"] = 3
                    self._emit_signal(
                        "SmsConversationsChanged",
                        GLib.Variant(
                            "(ss)",
                            (
                                "galaxy-s24-demo",
                                json.dumps(self.sms_conversations["galaxy-s24-demo"]),
                            ),
                        ),
                    )

                    # 5. Exercise GnomeNotifier ShowSmsNotification + CopyToClipboard + CloseSmsNotification
                    handled1, handled2 = self._send_demo_sms_pair()
                    copy_ok = self._call_gnome_notifier_copy("482910")
                    self._call_gnome_notifier_close("sms-notif-2")
                    report["sms_handled_1"] = handled1
                    report["sms_handled_2"] = handled2
                    report["copy_ok"] = copy_ok
                    report["ok"] = True
                except Exception as exc:
                    report["ok"] = False
                    report["error"] = str(exc)

                invocation.return_value(GLib.Variant("(s)", (json.dumps(report),)))
                return

        # Standard com.gammagamma.armada.Daemon methods
        if method_name == "GetLocalInfo":
            info = {
                "device_id": "mock-linux-host",
                "device_name": "Fedora Mock Host",
                "device_type": "linux",
                "tcp_port": 51716,
                "udp_port": 51717,
                "cert_fingerprint": "00:11:22:33",
                "spki_fingerprint": "44:55:66:77",
                "download_dir": self.download_dir,
                "local_battery": {"level": 88, "is_charging": True, "is_present": True},
            }
            invocation.return_value(GLib.Variant("(s)", (json.dumps(info),)))
        elif method_name == "ListDevices":
            invocation.return_value(GLib.Variant("(s)", (json.dumps(self.devices),)))
        elif method_name == "ListTransfers":
            invocation.return_value(GLib.Variant("(s)", (json.dumps(self.transfers),)))
        elif method_name == "ListPendingPairRequests":
            invocation.return_value(
                GLib.Variant("(s)", (json.dumps(self.pending_pairs),))
            )
        elif method_name == "GetDownloadDir":
            invocation.return_value(GLib.Variant("(s)", (self.download_dir,)))
        elif method_name == "GetAvailableUpdate":
            invocation.return_value(GLib.Variant("(s)", ("",)))
        elif method_name == "SetDownloadDir":
            self.download_dir = args[0]
            invocation.return_value(None)
        elif method_name == "GetSettings":
            invocation.return_value(
                GLib.Variant(
                    "(s)",
                    (
                        json.dumps(
                            {
                                "device_name": "Fedora Mock Host",
                                "download_dir": self.download_dir,
                                "message_storage": "ephemeral",
                                "markdown_dir": os.path.expanduser("~/Documents/Armada/Messages"),
                                "notify_file_received": True,
                                "notify_message_received": True,
                                "notify_sms_received": True,
                                "auto_open_shared_links": True,
                                "notify_link_received": True,
                                "enter_to_send": True,
                            }
                        ),
                    ),
                )
            )
        elif method_name == "UpdateSettings":
            invocation.return_value(GLib.Variant("(s)", (args[0],)))
            self._emit_signal("SettingsChanged", GLib.Variant("(s)", (args[0],)))
        elif method_name == "ListSmsConversations":
            dev_id = args[0]
            convs = self.sms_conversations.get(dev_id, [])
            invocation.return_value(GLib.Variant("(s)", (json.dumps(convs),)))
        elif method_name == "ListMessages":
            invocation.return_value(GLib.Variant("(s)", (json.dumps(self.messages),)))
        elif method_name == "SendMessage":
            dev_id, text = args[0], args[1]
            rec = {
                "id": f"msg-{len(self.messages) + 1}",
                "device_id": dev_id,
                "direction": "outgoing",
                "text": text,
                "timestamp_ms": int(time.time() * 1000),
            }
            self.messages.append(rec)
            self._emit_signal(
                "MessagesChanged", GLib.Variant("(s)", (json.dumps(self.messages),))
            )
            invocation.return_value(GLib.Variant("(s)", (json.dumps(rec),)))
        elif method_name == "SendFiles":
            invocation.return_value(GLib.Variant("(s)", ("tx-mock-new",)))
        elif method_name == "ReplySms":
            res = {"request_id": "req-1", "thread_key": args[1], "ok": True}
            invocation.return_value(GLib.Variant("(s)", (json.dumps(res),)))
        elif method_name == "ApprovePair" or method_name == "RejectPair":
            dev_id = args[0]
            self.pending_pairs = [p for p in self.pending_pairs if p.get("device_id") != dev_id]
            self._emit_signal(
                "DevicesChanged", GLib.Variant("(s)", (json.dumps(self.devices),))
            )
            invocation.return_value(None)
        elif method_name == "CancelTransfer":
            tid = args[0]
            for t in self.transfers:
                if t.get("transfer_id") == tid:
                    t["status"] = "cancelled"
            self._emit_signal(
                "TransfersChanged", GLib.Variant("(s)", (json.dumps(self.transfers),))
            )
            invocation.return_value(None)
        elif method_name in (
            "TriggerDiscovery",
            "UnpairDevice",
            "OpenSmsChat",
            "OpenApp",
            "OpenMessages",
            "OpenSendFiles",
            "DismissSmsNotification",
        ):
            invocation.return_value(None)
        else:
            invocation.return_dbus_error(
                "org.freedesktop.DBus.Error.UnknownMethod",
                f"Unknown method {method_name}",
            )


def main():
    parser = argparse.ArgumentParser(description="Mock Armada Daemon on session D-Bus")
    parser.add_argument("--calls-log", default=None, help="Optional JSONL path to log D-Bus calls")
    parser.add_argument(
        "--send-demo-sms",
        action="store_true",
        help="Send a sample SMS notification after 3 seconds",
    )
    args = parser.parse_args()

    node_info = Gio.DBusNodeInfo.new_for_xml(INTROSPECTION_XML)
    daemon = MockArmadaDaemon(calls_log_path=args.calls_log)
    loop = GLib.MainLoop()

    def on_bus_acquired(conn, _name):
        daemon.connection = conn
        for iface_name in (DAEMON_IFACE_NAME, MOCK_IFACE_NAME):
            iface_info = node_info.lookup_interface(iface_name)
            conn.register_object(
                DAEMON_OBJECT_PATH,
                iface_info,
                daemon.handle_method_call,
                None,
                None,
            )

    def on_name_acquired(_conn, _name):
        if args.send_demo_sms:
            def _fire():
                try:
                    daemon._call_gnome_notifier_show(
                        {
                            "device_id": "galaxy-s24-demo",
                            "notification_key": "demo-sms-1",
                            "thread_key": "thread-100",
                            "sender_name": "Alice",
                            "conversation_title": "Alice",
                            "is_group": False,
                            "summary": "Alice",
                            "body_markup": "Hey! Your verification code is <b>482910</b>",
                            "plain_body": "Hey! Your verification code is 482910",
                            "avatar_path": None,
                            "transport": "rcs",
                            "can_reply": True,
                            "reply_key": "rk-1",
                            "addresses": ["+15550199"],
                            "otp_code": "482910",
                        }
                    )
                except Exception as exc:
                    print(f"Demo SMS failed: {exc}", file=sys.stderr)
                return GLib.SOURCE_REMOVE

            GLib.timeout_add_seconds(3, _fire)

    def on_name_lost(_conn, _name):
        loop.quit()

    owner_id = Gio.bus_own_name(
        Gio.BusType.SESSION,
        DAEMON_BUS_NAME,
        Gio.BusNameOwnerFlags.REPLACE,
        on_bus_acquired,
        on_name_acquired,
        on_name_lost,
    )

    try:
        loop.run()
    except KeyboardInterrupt:
        pass
    finally:
        Gio.bus_unown_name(owner_id)


if __name__ == "__main__":
    main()
