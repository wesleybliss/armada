import Gio from 'gi://Gio';
import GObject from 'gi://GObject';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import * as QuickSettings from 'resource:///org/gnome/shell/ui/quickSettings.js';

import { DeviceIndicator, DeviceMenu, PairingRequestItem } from './device.js';
import {
    MAX_TEXT_MESSAGE_BYTES,
    formatToggleSubtitle,
    isDeviceConnected,
    sortDevices,
    utf8ByteLength,
} from './helpers.js';
import {
    closeQuickSettings,
    getActivationToken,
    getArmadaIcon,
    launchArmadaDesktopApp,
    openLocalPath,
    showOsd,
    startDaemonSystemd,
} from './utils.js';

export const ArmadaQuickMenuToggle = GObject.registerClass(
class ArmadaQuickMenuToggle extends QuickSettings.QuickMenuToggle {
    _init({ extensionPath, daemon, settings, statusIndicator }) {
        const armadaIcon = getArmadaIcon(extensionPath);
        super._init({
            title: 'Armada',
            gicon: armadaIcon,
            toggleMode: false,
        });

        this._extensionPath = extensionPath;
        this._daemon = daemon;
        this._settings = settings;
        this._statusIndicator = statusIndicator;
        this._armadaIcon = armadaIcon;

        this._deviceMenus = new Map();
        this._deviceOrder = [];
        this._pairingItems = new Map();
        this._panelIndicators = new Map();
        this._lastHeaderOnline = null;
        this._destroyed = false;
        this._daemonSignalIds = [];
        this._settingsSignalIds = [];

        this.connect('destroy', () => this._cleanup());
        this.connect('clicked', () => this.menu.toggle());
        this.menu.setHeader(armadaIcon, 'Armada', 'Sync between your devices');

        // 1. Pairing requests section
        this._pairingSection = new PopupMenu.PopupMenuSection();
        this._pairingHeader = new PopupMenu.PopupSeparatorMenuItem('Pairing Requests');
        this._pairingHeader.label.style_class = 'armada-device-name';
        this._pairingSection.addMenuItem(this._pairingHeader);
        this._pairingSection.actor.visible = false;
        this.menu.addMenuItem(this._pairingSection);

        // 2. Devices section
        this._deviceSection = new PopupMenu.PopupMenuSection();
        this._deviceSection.actor.add_style_class_name('armada-device-section');
        this.menu.addMenuItem(this._deviceSection);

        // 3. Empty/status row
        this._emptyItem = new PopupMenu.PopupMenuItem('No devices connected', {
            reactive: false,
            can_focus: false,
        });
        this._emptyItem.label.add_style_class_name('armada-empty-item');
        this.menu.addMenuItem(this._emptyItem);

        // 4. Footer actions
        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());

        this._scanItem = new PopupMenu.PopupMenuItem('Scan for Devices');
        this._scanItem.connect('activate', () => {
            this._daemon.triggerDiscovery();
            showOsd(this._armadaIcon, 'Scanning for Armada devices…');
        });
        this.menu.addMenuItem(this._scanItem);

        this._downloadsItem = new PopupMenu.PopupMenuItem('Open Downloads');
        this._downloadsItem.connect('activate', () => {
            closeQuickSettings();
            openLocalPath(this._daemon.downloadDir);
        });
        this.menu.addMenuItem(this._downloadsItem);

        this._startDaemonItem = new PopupMenu.PopupMenuItem('Start Daemon');
        this._startDaemonItem.connect('activate', () => {
            startDaemonSystemd((ok, errMsg) => {
                if (!ok)
                    showOsd(new Gio.ThemedIcon({ name: 'dialog-warning-symbolic' }), errMsg);
            });
        });
        this.menu.addMenuItem(this._startDaemonItem);

        this._updateItem = new PopupMenu.PopupMenuItem('Update Armada…');
        this._updateItem.visible = false;
        this._updateItem.connect('activate', () => {
            closeQuickSettings();
            this._daemon.openApp('update', getActivationToken());
        });
        this.menu.addMenuItem(this._updateItem);

        this._openAppItem = new PopupMenu.PopupMenuItem('Open Armada');
        this._openAppItem.connect('activate', () => {
            closeQuickSettings();
            if (this._daemon.online)
                this._daemon.openApp('', getActivationToken());
            else
                launchArmadaDesktopApp();
        });
        this.menu.addMenuItem(this._openAppItem);

        // Bind updates
        for (const sig of [
            'online-changed',
            'devices-changed',
            'transfers-changed',
            'pending-pairs-changed',
            'unread-changed',
            'download-dir-changed',
            'update-available-changed',
        ]) {
            this._daemonSignalIds.push(
                this._daemon.connect(sig, () => this._sync()),
            );
        }

        for (const key of [
            'show-panel-indicators',
            'show-top-bar-icon',
            'show-battery-percentage',
            'show-offline-devices',
        ]) {
            this._settingsSignalIds.push(
                this._settings.connect(`changed::${key}`, () => this._sync()),
            );
        }

        this._sync();
    }

    sendClipboardToDevice(device) {
        if (this._destroyed)
            return;
        if (!device || !this._daemon.online || !isDeviceConnected(device)) {
            showOsd(
                new Gio.ThemedIcon({ name: 'dialog-warning-symbolic' }),
                device ? `${device.device_name} is offline` : 'No Armada device connected',
            );
            return;
        }

        St.Clipboard.get_default().get_text(St.ClipboardType.CLIPBOARD, (_clipboard, text) => {
            if (!text || !text.trim()) {
                showOsd(
                    new Gio.ThemedIcon({ name: 'edit-paste-symbolic' }),
                    'Clipboard has no text',
                );
                return;
            }
            if (utf8ByteLength(text) > MAX_TEXT_MESSAGE_BYTES) {
                showOsd(
                    new Gio.ThemedIcon({ name: 'dialog-warning-symbolic' }),
                    'Clipboard text exceeds 16 KiB limit',
                );
                return;
            }

            this._daemon.sendMessage(device.device_id, text).then(res => {
                if (res.ok) {
                    showOsd(
                        new Gio.ThemedIcon({ name: 'edit-paste-symbolic' }),
                        `Sent clipboard to ${device.device_name}`,
                    );
                } else {
                    showOsd(
                        new Gio.ThemedIcon({ name: 'dialog-warning-symbolic' }),
                        res.error || 'Failed to send clipboard',
                    );
                }
            });
        });
    }

    _sync() {
        if (this._destroyed)
            return;

        const online = this._daemon.online;
        const devices = sortDevices(this._daemon.devices);
        const paired = devices.filter(d => d.paired);
        const connected = paired.filter(isDeviceConnected);
        const pending = this._daemon.pendingPairs;
        const transfers = this._daemon.transfers;

        const panelMode = this._settings.get_boolean('show-panel-indicators');
        const showTopBarIcon = this._settings.get_boolean('show-top-bar-icon');
        const showOffline = this._settings.get_boolean('show-offline-devices');

        this.checked = online && connected.length > 0;
        this.subtitle = formatToggleSubtitle(online, connected, pending);
        if (this._lastHeaderOnline !== online) {
            this._lastHeaderOnline = online;
            this.menu.setHeader(
                this._armadaIcon,
                'Armada',
                online ? 'Sync between your devices' : 'Daemon is offline',
            );
        }

        if (this._statusIndicator) {
            this._statusIndicator.visible =
                online && !panelMode && showTopBarIcon && connected.length > 0;
        }

        this._syncPairingRequests(online ? pending : []);

        const menuDevices = online && !panelMode
            ? (showOffline ? paired : connected)
            : [];
        this._syncMenuDevices(menuDevices, transfers);

        const panelDevices = online && panelMode ? connected : [];
        this._syncPanelIndicators(panelDevices, transfers);

        if (this._pairingSection.actor.visible || menuDevices.length > 0) {
            this._emptyItem.visible = false;
        } else {
            this._emptyItem.visible = true;
            if (!online)
                this._emptyItem.label.text = 'Armada daemon is offline';
            else if (panelMode && connected.length > 0)
                this._emptyItem.label.text = 'Devices shown in top bar';
            else if (paired.length > 0 && connected.length === 0)
                this._emptyItem.label.text = 'No paired devices connected';
            else
                this._emptyItem.label.text = 'No paired devices';
        }

        this._scanItem.visible = online;
        this._downloadsItem.visible = online && Boolean(this._daemon.downloadDir);
        this._startDaemonItem.visible = !online;

        const upd = online ? this._daemon.availableUpdate : null;
        if (upd?.version) {
            this._updateItem.label.text = `Update to v${upd.version}…`;
            this._updateItem.visible = true;
        } else {
            this._updateItem.visible = false;
        }
    }

    _syncPairingRequests(pending) {
        const activeIds = new Set(pending.map(p => p.device_id));
        for (const [id, item] of this._pairingItems.entries()) {
            if (!activeIds.has(id)) {
                item.destroy();
                this._pairingItems.delete(id);
            }
        }

        for (const req of pending) {
            const existing = this._pairingItems.get(req.device_id);
            if (existing) {
                existing.update(req);
            } else {
                const item = new PairingRequestItem(req, this._daemon);
                this._pairingItems.set(req.device_id, item);
                this._pairingSection.addMenuItem(item);
            }
        }

        this._pairingSection.actor.visible = pending.length > 0;
    }

    _syncMenuDevices(menuDevices, transfers) {
        const desiredIds = menuDevices.map(d => d.device_id);
        const orderChanged =
            desiredIds.length !== this._deviceOrder.length ||
            desiredIds.some((id, idx) => id !== this._deviceOrder[idx]);

        if (orderChanged) {
            for (const menu of this._deviceMenus.values())
                menu.destroy();
            this._deviceMenus.clear();
            this._deviceOrder = desiredIds;

            for (const dev of menuDevices) {
                const menu = new DeviceMenu({
                    device: dev,
                    daemon: this._daemon,
                    settings: this._settings,
                    extensionPath: this._extensionPath,
                    mode: 'list',
                    onSendClipboard: d => this.sendClipboardToDevice(d),
                });
                menu.update(dev, transfers, this._daemon.getUnreadCount(dev.device_id));
                this._deviceMenus.set(dev.device_id, menu);
                this._deviceSection.addMenuItem(menu);
            }
        } else {
            for (const dev of menuDevices) {
                const menu = this._deviceMenus.get(dev.device_id);
                menu?.update(dev, transfers, this._daemon.getUnreadCount(dev.device_id));
            }
        }

        this._deviceSection.actor.visible = menuDevices.length > 0;
    }

    _syncPanelIndicators(panelDevices, transfers) {
        const desiredIds = new Set(panelDevices.map(d => d.device_id));
        for (const [id, indicator] of this._panelIndicators.entries()) {
            if (!desiredIds.has(id)) {
                indicator.destroy();
                this._panelIndicators.delete(id);
            }
        }

        for (const dev of panelDevices) {
            let indicator = this._panelIndicators.get(dev.device_id);
            if (!indicator) {
                indicator = new DeviceIndicator({
                    device: dev,
                    daemon: this._daemon,
                    settings: this._settings,
                    extensionPath: this._extensionPath,
                    onSendClipboard: d => this.sendClipboardToDevice(d),
                });
                Main.panel.addToStatusArea(`armada-device-${dev.device_id}`, indicator);
                this._panelIndicators.set(dev.device_id, indicator);
            }
            indicator.update(dev, transfers, this._daemon.getUnreadCount(dev.device_id));
        }
    }

    _cleanup() {
        if (this._destroyed)
            return;
        this._destroyed = true;

        for (const id of this._daemonSignalIds.splice(0))
            this._daemon.disconnect(id);
        for (const id of this._settingsSignalIds.splice(0))
            this._settings.disconnect(id);

        for (const indicator of this._panelIndicators.values())
            indicator.destroy();
        this._panelIndicators.clear();

        for (const menu of this._deviceMenus.values())
            menu.destroy();
        this._deviceMenus.clear();
        this._deviceOrder = [];

        for (const item of this._pairingItems.values())
            item.destroy();
        this._pairingItems.clear();
    }

    destroy() {
        this._cleanup();
        super.destroy();
    }
});

export const ArmadaIndicator = GObject.registerClass(
class ArmadaIndicator extends QuickSettings.SystemIndicator {
    _init({ extensionPath, daemon, settings }) {
        super._init();

        this._indicator = this._addIndicator();
        this._indicator.gicon = getArmadaIcon(extensionPath);
        this._indicator.visible = false;

        this.toggle = new ArmadaQuickMenuToggle({
            extensionPath,
            daemon,
            settings,
            statusIndicator: this._indicator,
        });
        this.quickSettingsItems.push(this.toggle);

        Main.panel.statusArea.quickSettings.addExternalIndicator(this);
    }

    destroy() {
        this.quickSettingsItems.forEach(item => item.destroy());
        this.quickSettingsItems = [];
        this.toggle = null;
        this._indicator?.destroy();
        this._indicator = null;
        super.destroy();
    }
});
