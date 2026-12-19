import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';

import { deviceSupportsSms } from './helpers.js';

export const DAEMON_BUS_NAME = 'com.gammagamma.armada.Daemon';
export const DAEMON_OBJECT_PATH = '/com/gammagamma/armada/Daemon';
export const DAEMON_INTERFACE = 'com.gammagamma.armada.Daemon';

export const ArmadaDaemonClient = GObject.registerClass({
    Signals: {
        'online-changed': {},
        'devices-changed': {},
        'transfers-changed': {},
        'pending-pairs-changed': {},
        'pairing-requested': { param_types: [GObject.TYPE_STRING] },
        'unread-changed': {},
        'download-dir-changed': {},
        'update-available-changed': {},
    },
}, class ArmadaDaemonClient extends GObject.Object {
    _init() {
        super._init();

        this._destroyed = false;
        this._cancellable = new Gio.Cancellable();
        this._online = false;
        this._devices = [];
        this._transfers = [];
        this._explicitPending = new Map();
        this._pendingPairs = [];
        this._unreadByDevice = new Map();
        this._seededSmsDevices = new Set();
        this._downloadDir = '';
        this._availableUpdate = null;

        this._signalSubId = Gio.DBus.session.signal_subscribe(
            DAEMON_BUS_NAME,
            DAEMON_INTERFACE,
            null,
            DAEMON_OBJECT_PATH,
            null,
            Gio.DBusSignalFlags.NONE,
            (_conn, _sender, _path, _iface, signalName, params) => {
                this._onDbusSignal(signalName, params);
            },
        );

        this._watchId = Gio.bus_watch_name(
            Gio.BusType.SESSION,
            DAEMON_BUS_NAME,
            Gio.BusNameWatcherFlags.NONE,
            () => this._onNameAppeared(),
            () => this._onNameVanished(),
        );
    }

    get online() {
        return this._online;
    }

    get devices() {
        return this._devices;
    }

    get transfers() {
        return this._transfers;
    }

    get pendingPairs() {
        return this._pendingPairs;
    }

    get downloadDir() {
        return this._downloadDir;
    }

    get availableUpdate() {
        return this._availableUpdate;
    }

    getUnreadCount(deviceId) {
        return this._unreadByDevice.get(deviceId) || 0;
    }

    _onNameAppeared() {
        if (this._destroyed)
            return;
        if (!this._online) {
            this._online = true;
            this.emit('online-changed');
        }
        this._refreshAll();
    }

    _onNameVanished() {
        if (this._destroyed)
            return;
        const wasOnline = this._online;
        this._online = false;
        this._devices = [];
        this._transfers = [];
        this._explicitPending.clear();
        this._pendingPairs = [];
        this._unreadByDevice.clear();
        this._seededSmsDevices.clear();
        this._downloadDir = '';
        this._availableUpdate = null;

        if (wasOnline)
            this.emit('online-changed');
        this.emit('devices-changed');
        this.emit('transfers-changed');
        this.emit('pending-pairs-changed');
        this.emit('unread-changed');
        this.emit('download-dir-changed');
        this.emit('update-available-changed');
    }

    _refreshAll() {
        this._call('ListDevices', null, new GLib.VariantType('(s)'), 5000, (res, err) => {
            if (err || !res)
                return;
            try {
                const [jsonStr] = res.deepUnpack();
                this._applyDevices(JSON.parse(jsonStr));
            } catch (e) {
                logError(e, 'Armada: failed to parse ListDevices');
            }
        });

        this._call('ListTransfers', null, new GLib.VariantType('(s)'), 5000, (res, err) => {
            if (err || !res)
                return;
            try {
                const [jsonStr] = res.deepUnpack();
                this._transfers = JSON.parse(jsonStr);
                this.emit('transfers-changed');
            } catch (e) {
                logError(e, 'Armada: failed to parse ListTransfers');
            }
        });

        this._call('ListPendingPairRequests', null, new GLib.VariantType('(s)'), 5000, (res, err) => {
            if (err || !res)
                return;
            try {
                const [jsonStr] = res.deepUnpack();
                const list = JSON.parse(jsonStr);
                if (Array.isArray(list)) {
                    for (const req of list) {
                        if (req?.incoming && req.device_id)
                            this._explicitPending.set(req.device_id, req);
                    }
                    this._rebuildPendingPairs();
                }
            } catch (e) {
                logError(e, 'Armada: failed to parse ListPendingPairRequests');
            }
        });

        this._call('GetDownloadDir', null, new GLib.VariantType('(s)'), 5000, (res, err) => {
            if (err || !res)
                return;
            try {
                const [dir] = res.deepUnpack();
                if (dir !== this._downloadDir) {
                    this._downloadDir = dir || '';
                    this.emit('download-dir-changed');
                }
            } catch (e) {
                logError(e, 'Armada: failed to read GetDownloadDir');
            }
        });

        this._call('GetAvailableUpdate', null, new GLib.VariantType('(s)'), 5000, (res, err) => {
            if (err || !res)
                return;
            try {
                const [updateJson] = res.deepUnpack();
                this._applyAvailableUpdate(updateJson);
            } catch (_e) {
                // Ignore if daemon version does not expose GetAvailableUpdate.
            }
        });
    }

    _onDbusSignal(signalName, params) {
        if (this._destroyed || !params)
            return;

        try {
            const unpacked = params.deepUnpack();
            switch (signalName) {
                case 'DevicesChanged': {
                    const [devicesJson] = unpacked;
                    this._applyDevices(JSON.parse(devicesJson));
                    break;
                }
                case 'TransfersChanged': {
                    const [transfersJson] = unpacked;
                    this._transfers = JSON.parse(transfersJson);
                    this.emit('transfers-changed');
                    break;
                }
                case 'PairingRequested': {
                    const [reqJson] = unpacked;
                    const req = JSON.parse(reqJson);
                    if (req?.incoming && req.device_id) {
                        this._explicitPending.set(req.device_id, req);
                        this._rebuildPendingPairs();
                        this.emit('pairing-requested', reqJson);
                    }
                    break;
                }
                case 'SettingsChanged': {
                    const [settingsJson] = unpacked;
                    const parsed = JSON.parse(settingsJson);
                    const nextDir = parsed?.download_dir || '';
                    if (nextDir !== this._downloadDir) {
                        this._downloadDir = nextDir;
                        this.emit('download-dir-changed');
                    }
                    break;
                }
                case 'SmsConversationsChanged': {
                    const [deviceId, convsJson] = unpacked;
                    const convs = JSON.parse(convsJson);
                    this._applySmsConversations(deviceId, convs);
                    break;
                }
                case 'UpdateAvailable': {
                    const [updateJson] = unpacked;
                    this._applyAvailableUpdate(updateJson);
                    break;
                }
                default:
                    break;
            }
        } catch (e) {
            logError(e, `Armada: failed handling D-Bus signal ${signalName}`);
        }
    }

    _applyAvailableUpdate(updateJson) {
        let next = null;
        if (updateJson && updateJson.trim()) {
            try {
                const parsed = JSON.parse(updateJson);
                if (parsed?.version)
                    next = parsed;
            } catch (_e) {
                next = null;
            }
        }
        const prevKey = this._availableUpdate
            ? `${this._availableUpdate.version}:${this._availableUpdate.install_kind ?? ''}`
            : '';
        const nextKey = next ? `${next.version}:${next.install_kind ?? ''}` : '';
        if (prevKey !== nextKey) {
            this._availableUpdate = next;
            this.emit('update-available-changed');
        }
    }

    _applyDevices(devices) {
        if (!Array.isArray(devices))
            return;
        this._devices = devices;

        const seenIds = new Set();
        let unreadCleared = false;
        for (const dev of devices) {
            if (!dev?.device_id)
                continue;
            seenIds.add(dev.device_id);
            if (!dev.pending_pairing)
                this._explicitPending.delete(dev.device_id);

            const canSms = deviceSupportsSms(dev);
            if (dev.paired && canSms && !this._seededSmsDevices.has(dev.device_id)) {
                this._seededSmsDevices.add(dev.device_id);
                this._fetchSmsConversations(dev.device_id);
            } else if ((!dev.paired || !canSms) && this._seededSmsDevices.has(dev.device_id)) {
                this._seededSmsDevices.delete(dev.device_id);
                if (this._unreadByDevice.delete(dev.device_id))
                    unreadCleared = true;
            }
        }

        for (const id of Array.from(this._seededSmsDevices)) {
            if (!seenIds.has(id)) {
                this._seededSmsDevices.delete(id);
                if (this._unreadByDevice.delete(id))
                    unreadCleared = true;
            }
        }

        if (unreadCleared)
            this.emit('unread-changed');

        this._rebuildPendingPairs();
        this.emit('devices-changed');
    }

    _rebuildPendingPairs() {
        const merged = new Map();
        for (const dev of this._devices) {
            const p = dev?.pending_pairing;
            if (p?.incoming && p.device_id)
                merged.set(p.device_id, p);
        }
        for (const [id, req] of this._explicitPending.entries()) {
            if (req?.incoming && !merged.has(id))
                merged.set(id, req);
        }
        this._pendingPairs = Array.from(merged.values());
        this.emit('pending-pairs-changed');
    }

    _fetchSmsConversations(deviceId) {
        this._call(
            'ListSmsConversations',
            new GLib.Variant('(s)', [deviceId]),
            new GLib.VariantType('(s)'),
            5000,
            (res, err) => {
                if (err || !res)
                    return;
                try {
                    const [convsJson] = res.deepUnpack();
                    this._applySmsConversations(deviceId, JSON.parse(convsJson));
                } catch (_e) {
                    // Best-effort seed only.
                }
            },
        );
    }

    _applySmsConversations(deviceId, convs) {
        if (!deviceId || !Array.isArray(convs))
            return;
        let total = 0;
        for (const c of convs)
            total += Number(c?.unread_count) || 0;
        if (this._unreadByDevice.get(deviceId) !== total) {
            this._unreadByDevice.set(deviceId, total);
            this.emit('unread-changed');
        }
    }

    _call(methodName, paramsVariant, replyType, timeoutMs, callback) {
        if (this._destroyed) {
            callback?.(null, new Error('Client destroyed'));
            return;
        }
        Gio.DBus.session.call(
            DAEMON_BUS_NAME,
            DAEMON_OBJECT_PATH,
            DAEMON_INTERFACE,
            methodName,
            paramsVariant,
            replyType,
            Gio.DBusCallFlags.NO_AUTO_START,
            timeoutMs,
            this._cancellable,
            (_conn, res) => {
                if (this._destroyed || this._cancellable?.is_cancelled())
                    return;
                try {
                    const out = Gio.DBus.session.call_finish(res);
                    callback?.(out, null);
                } catch (e) {
                    callback?.(null, e);
                }
            },
        );
    }

    triggerDiscovery() {
        this._call('TriggerDiscovery', null, null, 5000, null);
    }

    approvePair(deviceId, callback) {
        this._call(
            'ApprovePair',
            new GLib.Variant('(s)', [deviceId || '']),
            null,
            5000,
            (_res, err) => callback?.(!err, err?.message || null),
        );
    }

    rejectPair(deviceId, callback) {
        this._call(
            'RejectPair',
            new GLib.Variant('(s)', [deviceId || '']),
            null,
            5000,
            (_res, err) => callback?.(!err, err?.message || null),
        );
    }

    sendMessage(deviceId, text) {
        return new Promise(resolve => {
            this._call(
                'SendMessage',
                new GLib.Variant('(ss)', [deviceId || '', text || '']),
                new GLib.VariantType('(s)'),
                8000,
                (_res, err) => {
                    if (err)
                        resolve({ ok: false, error: err.message || 'Failed to send clipboard' });
                    else
                        resolve({ ok: true, error: null });
                },
            );
        });
    }

    cancelTransfer(transferId) {
        this._call('CancelTransfer', new GLib.Variant('(s)', [transferId || '']), null, 5000, null);
    }

    openSmsChat(deviceId, threadKey, activationToken) {
        this._call(
            'OpenSmsChat',
            new GLib.Variant('(sss)', [deviceId || '', threadKey || '', activationToken || '']),
            null,
            5000,
            null,
        );
    }

    openMessages(deviceId, activationToken) {
        this._call(
            'OpenMessages',
            new GLib.Variant('(ss)', [deviceId || '', activationToken || '']),
            null,
            5000,
            null,
        );
    }

    openSendFiles(deviceId, activationToken) {
        this._call(
            'OpenSendFiles',
            new GLib.Variant('(ss)', [deviceId || '', activationToken || '']),
            null,
            5000,
            null,
        );
    }

    openApp(page, activationToken) {
        this._call(
            'OpenApp',
            new GLib.Variant('(ss)', [page || '', activationToken || '']),
            null,
            5000,
            null,
        );
    }

    replySms(meta, body, callback) {
        const params = new GLib.Variant('(sssass)', [
            meta.device_id || '',
            meta.thread_key || '',
            meta.reply_key || '',
            Array.isArray(meta.addresses) ? meta.addresses : [],
            body,
        ]);
        this._call('ReplySms', params, new GLib.VariantType('(s)'), 12000, (out, err) => {
            if (err || !out) {
                callback(false, err?.message || 'Daemon reply failed');
                return;
            }
            try {
                const [jsonStr] = out.deepUnpack();
                const parsed = JSON.parse(jsonStr);
                callback(Boolean(parsed.ok), parsed.error || null);
            } catch (e) {
                callback(false, e?.message || 'Invalid reply response');
            }
        });
    }

    dismissSmsNotification(deviceId, notificationKey, threadKey) {
        this._call(
            'DismissSmsNotification',
            new GLib.Variant('(sss)', [deviceId || '', notificationKey || '', threadKey || '']),
            null,
            5000,
            null,
        );
    }

    destroy() {
        if (this._destroyed)
            return;
        this._destroyed = true;

        this._cancellable?.cancel();
        this._cancellable = null;

        if (this._watchId) {
            Gio.bus_unwatch_name(this._watchId);
            this._watchId = 0;
        }
        if (this._signalSubId) {
            Gio.DBus.session.signal_unsubscribe(this._signalSubId);
            this._signalSubId = 0;
        }
        GObject.signal_handlers_destroy(this);
    }
});
