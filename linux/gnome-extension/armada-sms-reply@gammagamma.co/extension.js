import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import St from 'gi://St';

import { Extension, InjectionManager } from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as MessageTray from 'resource:///org/gnome/shell/ui/messageTray.js';

const NOTIFIER_BUS_NAME = 'com.gammagamma.armada.GnomeNotifier';
const NOTIFIER_OBJECT_PATH = '/com/gammagamma/armada/GnomeNotifier';

const DAEMON_BUS_NAME = 'com.gammagamma.armada.Daemon';
const DAEMON_OBJECT_PATH = '/com/gammagamma/armada/Daemon';
const DAEMON_INTERFACE = 'com.gammagamma.armada.Daemon';

const NOTIFIER_IFACE_XML = `
<node>
  <interface name="com.gammagamma.armada.GnomeNotifier">
    <method name="ShowSmsNotification">
      <arg type="s" direction="in" name="payload_json"/>
      <arg type="b" direction="out" name="handled"/>
    </method>
    <method name="CloseSmsNotification">
      <arg type="s" direction="in" name="notification_key"/>
    </method>
  </interface>
</node>`;

export default class ArmadaSmsReplyExtension extends Extension {
    enable() {
        this._injectionManager = new InjectionManager();
        this._source = null;
        this._notificationsByKey = new Map();
        this._notificationsByThread = new Map();
        this._dbusImpl = null;
        this._busOwnerId = 0;

        this._installMessageTrayOverrides();
        this._exportDbusService();
    }

    disable() {
        if (this._busOwnerId) {
            Gio.bus_unown_name(this._busOwnerId);
            this._busOwnerId = 0;
        }
        if (this._dbusImpl) {
            this._dbusImpl.unexport();
            this._dbusImpl = null;
        }
        if (this._injectionManager) {
            this._injectionManager.clear();
            this._injectionManager = null;
        }
        if (this._source) {
            this._source.destroy(MessageTray.NotificationDestroyedReason.SOURCE_CLOSED);
            this._source = null;
        }
        this._notificationsByKey.clear();
        this._notificationsByThread.clear();
    }

    _exportDbusService() {
        this._dbusImpl = Gio.DBusExportedObject.wrapJSObject(NOTIFIER_IFACE_XML, this);
        this._dbusImpl.export(Gio.DBus.session, NOTIFIER_OBJECT_PATH);
        this._busOwnerId = Gio.bus_own_name(
            Gio.BusType.SESSION,
            NOTIFIER_BUS_NAME,
            Gio.BusNameOwnerFlags.REPLACE,
            null,
            null,
            null,
        );
    }

    _ensureSource() {
        if (this._source)
            return this._source;

        const source = new MessageTray.Source({
            title: 'Armada',
            iconName: 'com.gammagamma.armada.Desktop',
            policy: new MessageTray.NotificationApplicationPolicy('com.gammagamma.armada.Desktop'),
        });
        source.connect('destroy', () => {
            if (this._source === source)
                this._source = null;
        });
        Main.messageTray.add(source);
        this._source = source;
        return source;
    }

    ShowSmsNotification(payloadJson) {
        let payload;
        try {
            payload = JSON.parse(payloadJson);
        } catch (e) {
            logError(e, 'ArmadaSmsReply: invalid notification JSON');
            return false;
        }

        const source = this._ensureSource();
        const threadMapKey = `${payload.device_id}:${payload.thread_key}`;
        let notification = this._notificationsByThread.get(threadMapKey) ?? null;

        let gicon = null;
        if (payload.avatar_path) {
            const file = Gio.File.new_for_path(payload.avatar_path);
            if (file.query_exists(null))
                gicon = new Gio.FileIcon({ file });
        }

        if (notification && !notification._destroyed) {
            const oldKey = notification._armadaSms?.notification_key;
            if (oldKey && oldKey !== payload.notification_key)
                this._notificationsByKey.delete(oldKey);

            notification._armadaSms = payload;
            notification.set({
                title: payload.summary || payload.sender_name || 'SMS',
                body: payload.body_markup || payload.plain_body || '',
                gicon,
                useBodyMarkup: true,
                acknowledged: false,
            });
            this._notificationsByKey.set(payload.notification_key, notification);
            return true;
        }

        notification = new MessageTray.Notification({
            source,
            title: payload.summary || payload.sender_name || 'SMS',
            body: payload.body_markup || payload.plain_body || '',
            gicon,
            useBodyMarkup: true,
        });
        notification._armadaSms = payload;

        notification.connect('activated', () => {
            const meta = notification._armadaSms;
            if (!meta)
                return;
            this._callDaemon('OpenSmsChat', new GLib.Variant('(sss)', [
                meta.device_id || '',
                meta.thread_key || '',
                '',
            ]));
        });

        notification.connect('destroy', (_n, reason) => {
            const meta = notification._armadaSms;
            if (!meta)
                return;
            if (this._notificationsByKey.get(meta.notification_key) === notification)
                this._notificationsByKey.delete(meta.notification_key);
            if (this._notificationsByThread.get(threadMapKey) === notification)
                this._notificationsByThread.delete(threadMapKey);

            if (reason === MessageTray.NotificationDestroyedReason.DISMISSED) {
                this._callDaemon('DismissSmsNotification', new GLib.Variant('(sss)', [
                    meta.device_id || '',
                    meta.notification_key || '',
                    meta.thread_key || '',
                ]));
            }
        });

        this._notificationsByKey.set(payload.notification_key, notification);
        this._notificationsByThread.set(threadMapKey, notification);
        source.addNotification(notification);
        return true;
    }

    CloseSmsNotification(notificationKey) {
        const notification = this._notificationsByKey.get(notificationKey);
        if (notification && !notification._destroyed)
            notification.destroy(MessageTray.NotificationDestroyedReason.SOURCE_CLOSED);
    }

    _installMessageTrayOverrides() {
        const ext = this;

        this._injectionManager.overrideMethod(
            MessageTray.MessageTray.prototype,
            '_showNotification',
            original => function (...args) {
                original.apply(this, args);

                const meta = this._notification?._armadaSms;
                if (!meta || !this._banner)
                    return;

                this._armadaEntryFocused = false;
                const actionBox = ext._buildInlineReplyWidget(this, this._notification, meta);
                this._banner.setActionArea(actionBox);
                this._banner.expand(false);
            },
        );

        this._injectionManager.overrideMethod(
            MessageTray.MessageTray.prototype,
            '_notificationTimeout',
            original => function (...args) {
                if (this._notification?._armadaSms && this._armadaEntryFocused) {
                    this._updateNotificationTimeout(1000);
                    return;
                }
                original.apply(this, args);
            },
        );

        this._injectionManager.overrideMethod(
            MessageTray.MessageTray.prototype,
            '_onNotificationLeftTimeout',
            original => function (...args) {
                if (this._notification?._armadaSms && this._armadaEntryFocused) {
                    this._notificationLeftTimeoutId = GLib.timeout_add_once(
                        GLib.PRIORITY_DEFAULT,
                        1000,
                        this._onNotificationLeftTimeout.bind(this),
                    );
                    return;
                }
                original.apply(this, args);
            },
        );
    }

    _buildInlineReplyWidget(tray, notification, meta) {
        const container = new St.BoxLayout({
            vertical: true,
            x_expand: true,
            style_class: 'armada-sms-reply-box',
        });

        // Prevent clicks in the action area from activating the notification body.
        container.connect('button-press-event', () => Clutter.EVENT_STOP);
        container.connect('button-release-event', () => Clutter.EVENT_STOP);

        const row = new St.BoxLayout({
            x_expand: true,
            style_class: 'armada-sms-reply-row',
        });
        container.add_child(row);

        const errorLabel = new St.Label({
            style_class: 'armada-sms-reply-error',
            visible: false,
        });
        container.add_child(errorLabel);

        if (meta.can_reply) {
            const targetName = meta.is_group ? meta.conversation_title : meta.sender_name;
            const prefix = meta.transport === 'rcs' ? 'Reply via RCS' : 'Reply';
            const entry = new St.Entry({
                style_class: 'armada-sms-reply-entry',
                hint_text: `${prefix} to ${targetName || 'sender'}…`,
                can_focus: true,
                x_expand: true,
            });
            const sendBtn = new St.Button({
                label: 'Send',
                style_class: 'notification-button armada-sms-reply-send',
                can_focus: true,
            });

            // Stop Backspace/Delete from bubbling to Message.vfunc_key_press_event
            // (which would dismiss the whole notification when the entry is empty).
            container.connect('key-press-event', (_actor, event) => {
                const sym = event.get_key_symbol();
                if (sym === Clutter.KEY_BackSpace ||
                    sym === Clutter.KEY_Delete ||
                    sym === Clutter.KEY_KP_Delete) {
                    return Clutter.EVENT_STOP;
                }
                if (sym === Clutter.KEY_Escape) {
                    tray._armadaEntryFocused = false;
                    tray._notificationFocusGrabber?.ungrabFocus();
                    if (!notification._destroyed)
                        notification.destroy(MessageTray.NotificationDestroyedReason.DISMISSED);
                    return Clutter.EVENT_STOP;
                }
                return Clutter.EVENT_PROPAGATE;
            });

            entry.clutter_text.connect('key-focus-in', () => {
                tray._armadaEntryFocused = true;
                tray._notificationFocusGrabber?.grabFocus();
                tray._updateNotificationTimeout(0);
            });
            entry.clutter_text.connect('key-focus-out', () => {
                tray._armadaEntryFocused = false;
                if (!tray._notificationHovered)
                    tray._updateNotificationTimeout(1500);
            });
            entry.clutter_text.connect('button-press-event', () => {
                tray._notificationFocusGrabber?.grabFocus();
                entry.clutter_text.grab_key_focus();
                return Clutter.EVENT_PROPAGATE;
            });

            let sending = false;
            const submit = () => {
                if (sending)
                    return;
                const text = entry.get_text().trim();
                if (!text)
                    return;

                sending = true;
                entry.reactive = false;
                sendBtn.reactive = false;
                sendBtn.label = 'Sending…';
                errorLabel.visible = false;

                this._callDaemonReply(meta, text, (ok, errMsg) => {
                    sending = false;
                    if (ok) {
                        tray._armadaEntryFocused = false;
                        if (!notification._destroyed)
                            notification.destroy(MessageTray.NotificationDestroyedReason.SOURCE_CLOSED);
                    } else {
                        entry.reactive = true;
                        sendBtn.reactive = true;
                        sendBtn.label = 'Send';
                        errorLabel.text = errMsg || 'Failed to send reply';
                        errorLabel.visible = true;
                        entry.clutter_text.grab_key_focus();
                    }
                });
            };

            entry.clutter_text.connect('activate', submit);
            sendBtn.connect('clicked', submit);

            row.add_child(entry);
            row.add_child(sendBtn);
        }

        if (meta.otp_code) {
            const otpBtn = new St.Button({
                label: `Copy ${meta.otp_code}`,
                style_class: 'notification-button armada-sms-otp-btn',
                can_focus: true,
            });
            otpBtn.connect('clicked', () => {
                St.Clipboard.get_default().set_text(St.ClipboardType.CLIPBOARD, meta.otp_code);
                if (!notification._destroyed)
                    notification.destroy(MessageTray.NotificationDestroyedReason.SOURCE_CLOSED);
            });
            row.add_child(otpBtn);
        }

        const openBtn = new St.Button({
            label: 'Open Chat',
            style_class: 'notification-button',
            can_focus: true,
        });
        openBtn.connect('clicked', () => {
            if (!notification._destroyed)
                notification.activate();
        });
        row.add_child(openBtn);

        return container;
    }

    _callDaemon(methodName, paramsVariant) {
        Gio.DBus.session.call(
            DAEMON_BUS_NAME,
            DAEMON_OBJECT_PATH,
            DAEMON_INTERFACE,
            methodName,
            paramsVariant,
            null,
            Gio.DBusCallFlags.NO_AUTO_START,
            5000,
            null,
            (_conn, res) => {
                try {
                    Gio.DBus.session.call_finish(res);
                } catch (_e) {
                    // Best-effort call; ignore if daemon went away.
                }
            },
        );
    }

    _callDaemonReply(meta, body, callback) {
        const params = new GLib.Variant('(sssass)', [
            meta.device_id || '',
            meta.thread_key || '',
            meta.reply_key || '',
            Array.isArray(meta.addresses) ? meta.addresses : [],
            body,
        ]);

        Gio.DBus.session.call(
            DAEMON_BUS_NAME,
            DAEMON_OBJECT_PATH,
            DAEMON_INTERFACE,
            'ReplySms',
            params,
            new GLib.VariantType('(s)'),
            Gio.DBusCallFlags.NO_AUTO_START,
            12000,
            null,
            (_conn, res) => {
                try {
                    const out = Gio.DBus.session.call_finish(res);
                    const [jsonStr] = out.deepUnpack();
                    const parsed = JSON.parse(jsonStr);
                    callback(!!parsed.ok, parsed.error || null);
                } catch (e) {
                    callback(false, e?.message || 'Daemon reply failed');
                }
            },
        );
    }
}
