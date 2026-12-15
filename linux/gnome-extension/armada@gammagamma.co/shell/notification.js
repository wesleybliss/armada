import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import St from 'gi://St';

import { InjectionManager } from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as MessageTray from 'resource:///org/gnome/shell/ui/messageTray.js';

import { evaluateLowBatteryTransition, isDeviceConnected } from './helpers.js';
import { getActivationToken, getArmadaIcon, makeBoxLayout } from './utils.js';

const NOTIFIER_BUS_NAME = 'com.gammagamma.armada.GnomeNotifier';
const NOTIFIER_OBJECT_PATH = '/com/gammagamma/armada/GnomeNotifier';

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
    <method name="CopyToClipboard">
      <arg type="s" direction="in" name="text"/>
      <arg type="b" direction="out" name="ok"/>
    </method>
  </interface>
</node>`;

export class ArmadaNotificationManager {
    constructor({ extensionPath, daemon, settings }) {
        this._extensionPath = extensionPath;
        this._daemon = daemon;
        this._settings = settings;

        this._injectionManager = new InjectionManager();
        this._source = null;
        this._notificationsByKey = new Map();
        this._notificationsByThread = new Map();
        this._pairingNotifications = new Map();
        this._batteryStates = new Map();
        this._dbusImpl = null;
        this._busOwnerId = 0;
        this._destroyed = false;
        this._daemonSignalIds = [];

        this._installMessageTrayOverrides();
        this._exportDbusService();

        this._daemonSignalIds.push(
            this._daemon.connect('pairing-requested', (_d, reqJson) => {
                this._onPairingRequested(reqJson);
            }),
            this._daemon.connect('pending-pairs-changed', () => {
                this._reconcilePairingNotifications();
            }),
            this._daemon.connect('devices-changed', () => {
                this._checkLowBattery();
            }),
            this._daemon.connect('online-changed', () => {
                if (!this._daemon.online) {
                    this._batteryStates.clear();
                    for (const notif of this._pairingNotifications.values()) {
                        if (!notif._destroyed)
                            notif.destroy(MessageTray.NotificationDestroyedReason.SOURCE_CLOSED);
                    }
                    this._pairingNotifications.clear();
                }
            }),
        );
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
            icon: getArmadaIcon(this._extensionPath),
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
        if (!this._settings.get_boolean('enable-sms-inline-reply'))
            return false;

        let payload;
        try {
            payload = JSON.parse(payloadJson);
        } catch (e) {
            logError(e, 'Armada: invalid SMS notification JSON');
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
            this._syncNotificationActions(notification);
            if (Main.messageTray._notification === notification && Main.messageTray._banner) {
                Main.messageTray._armadaEntryFocused = false;
                const actionBox = this._buildInlineReplyWidget(
                    Main.messageTray,
                    notification,
                    payload,
                );
                Main.messageTray._banner.setActionArea(actionBox);
                Main.messageTray._banner.expand(false);
            }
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
        this._syncNotificationActions(notification);

        notification.connect('activated', () => {
            const meta = notification._armadaSms;
            if (!meta)
                return;
            this._daemon.openSmsChat(
                meta.device_id || '',
                meta.thread_key || '',
                getActivationToken(),
            );
        });

        notification.connect('destroy', (_n, reason) => {
            notification._destroyed = true;
            const meta = notification._armadaSms;
            if (!meta)
                return;
            if (this._notificationsByKey.get(meta.notification_key) === notification)
                this._notificationsByKey.delete(meta.notification_key);
            if (this._notificationsByThread.get(threadMapKey) === notification)
                this._notificationsByThread.delete(threadMapKey);

            if (reason === MessageTray.NotificationDestroyedReason.DISMISSED) {
                this._daemon.dismissSmsNotification(
                    meta.device_id || '',
                    meta.notification_key || '',
                    meta.thread_key || '',
                );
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

    CopyToClipboard(text) {
        if (this._destroyed || typeof text !== 'string' || !text.length)
            return false;
        try {
            St.Clipboard.get_default().set_text(St.ClipboardType.CLIPBOARD, text);
            return true;
        } catch (e) {
            logError(e, 'Armada: failed to copy text to clipboard');
            return false;
        }
    }

    _syncNotificationActions(notification) {
        notification.clearActions();
        const code = notification._armadaSms?.otp_code;
        if (code) {
            notification.addAction(`Copy ${code}`, () => {
                const latest = notification._armadaSms?.otp_code || code;
                if (latest)
                    St.Clipboard.get_default().set_text(St.ClipboardType.CLIPBOARD, String(latest));
            });
        }
    }

    _onPairingRequested(reqJson) {
        if (this._destroyed || !this._settings.get_boolean('notify-pairing-requests'))
            return;

        let req;
        try {
            req = JSON.parse(reqJson);
        } catch (_e) {
            return;
        }
        if (!req?.incoming || !req.device_id)
            return;

        const existing = this._pairingNotifications.get(req.device_id);
        if (existing && !existing._destroyed)
            return;

        const source = this._ensureSource();
        const notification = new MessageTray.Notification({
            source,
            title: 'Armada Pairing Request',
            body: `${req.device_name || req.device_id} wants to pair (code ${req.verification_code || ''})`,
            gicon: getArmadaIcon(this._extensionPath),
            urgency: MessageTray.Urgency.HIGH,
        });

        notification.addAction('Approve', () => {
            this._daemon.approvePair(req.device_id);
        });
        notification.addAction('Reject', () => {
            this._daemon.rejectPair(req.device_id);
        });
        notification.connect('activated', () => {
            this._daemon.openApp('', getActivationToken());
        });
        notification.connect('destroy', () => {
            notification._destroyed = true;
            if (this._pairingNotifications.get(req.device_id) === notification)
                this._pairingNotifications.delete(req.device_id);
        });

        this._pairingNotifications.set(req.device_id, notification);
        source.addNotification(notification);
    }

    _reconcilePairingNotifications() {
        if (this._destroyed)
            return;
        const activeIds = new Set(this._daemon.pendingPairs.map(p => p.device_id));
        for (const [id, notif] of this._pairingNotifications.entries()) {
            if (!activeIds.has(id)) {
                if (!notif._destroyed)
                    notif.destroy(MessageTray.NotificationDestroyedReason.SOURCE_CLOSED);
                this._pairingNotifications.delete(id);
            }
        }
    }

    _checkLowBattery() {
        if (this._destroyed)
            return;
        const enabled = this._settings.get_boolean('low-battery-notification');
        const threshold = this._settings.get_int('low-battery-threshold');
        const currentIds = new Set();

        for (const dev of this._daemon.devices) {
            if (!dev?.device_id)
                continue;
            currentIds.add(dev.device_id);

            if (!isDeviceConnected(dev))
                continue;

            const prev = this._batteryStates.get(dev.device_id);
            const { notify, nextState } = evaluateLowBatteryTransition(prev, dev.battery, threshold);
            this._batteryStates.set(dev.device_id, nextState);

            if (enabled && notify) {
                const source = this._ensureSource();
                const notif = new MessageTray.Notification({
                    source,
                    title: `${dev.device_name || dev.device_id} Battery Low`,
                    body: `Battery is at ${nextState.lastLevel}%`,
                    iconName: 'battery-caution-symbolic',
                });
                source.addNotification(notif);
            }
        }

        for (const id of Array.from(this._batteryStates.keys())) {
            if (!currentIds.has(id))
                this._batteryStates.delete(id);
        }
    }

    _installMessageTrayOverrides() {
        const manager = this;

        this._injectionManager.overrideMethod(
            MessageTray.MessageTray.prototype,
            '_showNotification',
            original => function (...args) {
                original.apply(this, args);

                const meta = this._notification?._armadaSms;
                if (!meta || !this._banner)
                    return;

                this._armadaEntryFocused = false;
                const actionBox = manager._buildInlineReplyWidget(this, this._notification, meta);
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
        const container = makeBoxLayout(true, {
            x_expand: true,
            style_class: 'armada-sms-reply-box',
        });

        // Prevent clicks in the action area from activating the notification body.
        container.connect('button-press-event', () => Clutter.EVENT_STOP);
        container.connect('button-release-event', () => Clutter.EVENT_STOP);

        const row = makeBoxLayout(false, {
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

                this._daemon.replySms(meta, text, (ok, errMsg) => {
                    sending = false;
                    if (ok) {
                        tray._armadaEntryFocused = false;
                        if (!notification._destroyed)
                            notification.destroy(MessageTray.NotificationDestroyedReason.SOURCE_CLOSED);
                    } else if (!notification._destroyed) {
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
                const code = notification._armadaSms?.otp_code || meta.otp_code;
                if (code)
                    St.Clipboard.get_default().set_text(St.ClipboardType.CLIPBOARD, String(code));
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

    destroy() {
        if (this._destroyed)
            return;
        this._destroyed = true;

        for (const id of this._daemonSignalIds.splice(0))
            this._daemon.disconnect(id);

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
        this._pairingNotifications.clear();
        this._batteryStates.clear();
    }
}
