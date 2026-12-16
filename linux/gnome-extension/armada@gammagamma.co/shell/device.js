import Clutter from 'gi://Clutter';
import GObject from 'gi://GObject';
import Pango from 'gi://Pango';
import St from 'gi://St';

import * as PanelMenu from 'resource:///org/gnome/shell/ui/panelMenu.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';

import Tooltip from './tooltip.js';
import {
    batteryIconName,
    batteryTooltipText,
    formatTransferSummary,
    isDeviceConnected,
} from './helpers.js';
import {
    HAS_ST_ORIENTATION,
    closeQuickSettings,
    getActivationToken,
    getDeviceIconName,
    getSmsIcon,
    launchArmadaDesktopApp,
    makeBoxLayout,
} from './utils.js';

export const BatteryWidget = GObject.registerClass(
class BatteryWidget extends St.BoxLayout {
    _init() {
        const props = {
            reactive: true,
            track_hover: true,
            style_class: 'armada-device-battery',
            visible: false,
        };
        if (HAS_ST_ORIENTATION)
            props.orientation = Clutter.Orientation.HORIZONTAL;
        else
            props.vertical = false;

        super._init(props);

        this._label = new St.Label({
            y_align: Clutter.ActorAlign.CENTER,
        });
        this._label.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
        this.add_child(this._label);

        this._icon = new St.Icon({
            fallback_icon_name: 'battery-missing-symbolic',
            icon_size: 16,
            y_align: Clutter.ActorAlign.CENTER,
        });
        this.add_child(this._icon);

        this._tooltip = new Tooltip({
            parent: this,
            text: null,
        });
    }

    update(battery, showPercentage) {
        if (!battery || !battery.is_present) {
            this.visible = false;
            this._tooltip.text = null;
            return;
        }

        this.visible = true;
        this._icon.icon_name = batteryIconName(battery);

        const hasLevel =
            battery.level !== null &&
            battery.level !== undefined &&
            Number.isFinite(Number(battery.level));
        const level = hasLevel ? Math.min(100, Math.max(0, Math.round(Number(battery.level)))) : null;

        this._label.visible = Boolean(showPercentage && level !== null);
        if (this._label.visible)
            this._label.text = `${level}%`;

        this._tooltip.text = batteryTooltipText(battery);
    }
});

export const PairingRequestItem = GObject.registerClass(
class PairingRequestItem extends PopupMenu.PopupBaseMenuItem {
    _init(req, daemon) {
        super._init({
            reactive: false,
            can_focus: false,
        });

        this._daemon = daemon;
        this._deviceId = req.device_id;

        const container = makeBoxLayout(true, {
            x_expand: true,
            style_class: 'armada-pair-box',
        });
        this.add_child(container);

        const header = makeBoxLayout(false, {
            x_expand: true,
            style_class: 'armada-pair-header',
        });
        container.add_child(header);

        this._icon = new St.Icon({
            icon_name: getDeviceIconName(req.device_type),
            icon_size: 16,
            y_align: Clutter.ActorAlign.CENTER,
        });
        header.add_child(this._icon);

        this._nameLabel = new St.Label({
            text: req.device_name || req.device_id,
            x_expand: true,
            y_align: Clutter.ActorAlign.CENTER,
            style_class: 'armada-device-name',
        });
        this._nameLabel.clutter_text.ellipsize = Pango.EllipsizeMode.END;
        header.add_child(this._nameLabel);

        this._codeLabel = new St.Label({
            text: req.verification_code || '',
            y_align: Clutter.ActorAlign.CENTER,
            style_class: 'armada-pair-code',
        });
        header.add_child(this._codeLabel);

        const actions = makeBoxLayout(false, {
            x_expand: true,
            style_class: 'armada-pair-actions',
        });
        container.add_child(actions);

        this._approveBtn = new St.Button({
            label: 'Approve',
            style_class: 'button armada-pair-approve',
            can_focus: true,
            x_expand: true,
        });
        this._rejectBtn = new St.Button({
            label: 'Reject',
            style_class: 'button armada-pair-reject',
            can_focus: true,
            x_expand: true,
        });

        this._approveBtn.connect('clicked', () => {
            this._approveBtn.reactive = false;
            this._rejectBtn.reactive = false;
            this._daemon.approvePair(this._deviceId, ok => {
                if (!ok && !this._approveBtn.is_destroyed?.()) {
                    this._approveBtn.reactive = true;
                    this._rejectBtn.reactive = true;
                }
            });
        });

        this._rejectBtn.connect('clicked', () => {
            this._approveBtn.reactive = false;
            this._rejectBtn.reactive = false;
            this._daemon.rejectPair(this._deviceId, ok => {
                if (!ok && !this._rejectBtn.is_destroyed?.()) {
                    this._approveBtn.reactive = true;
                    this._rejectBtn.reactive = true;
                }
            });
        });

        actions.add_child(this._approveBtn);
        actions.add_child(this._rejectBtn);
    }

    update(req) {
        this._deviceId = req.device_id;
        this._icon.icon_name = getDeviceIconName(req.device_type);
        this._nameLabel.text = req.device_name || req.device_id;
        this._codeLabel.text = req.verification_code || '';
    }
});

export const TransferItem = GObject.registerClass(
class TransferItem extends PopupMenu.PopupBaseMenuItem {
    _init(transfer, daemon) {
        super._init({
            reactive: false,
            can_focus: false,
        });

        this._daemon = daemon;
        this._transferId = transfer.transfer_id;

        const row = makeBoxLayout(false, {
            x_expand: true,
            style_class: 'armada-transfer-row',
        });
        this.add_child(row);

        this._icon = new St.Icon({
            icon_name: transfer.direction === 'incoming'
                ? 'folder-download-symbolic'
                : 'mail-send-symbolic',
            icon_size: 16,
            y_align: Clutter.ActorAlign.CENTER,
        });
        row.add_child(this._icon);

        this._label = new St.Label({
            text: formatTransferSummary(transfer),
            x_expand: true,
            y_align: Clutter.ActorAlign.CENTER,
            style_class: 'armada-transfer-label',
        });
        this._label.clutter_text.ellipsize = Pango.EllipsizeMode.END;
        row.add_child(this._label);

        const cancelBtn = new St.Button({
            child: new St.Icon({
                icon_name: 'process-stop-symbolic',
                icon_size: 14,
            }),
            style_class: 'armada-transfer-cancel',
            can_focus: true,
            y_align: Clutter.ActorAlign.CENTER,
        });
        new Tooltip({
            parent: cancelBtn,
            text: 'Cancel transfer',
        });
        cancelBtn.connect('clicked', () => {
            this._daemon.cancelTransfer(this._transferId);
        });
        row.add_child(cancelBtn);
    }

    update(transfer) {
        this._transferId = transfer.transfer_id;
        this._icon.icon_name = transfer.direction === 'incoming'
            ? 'folder-download-symbolic'
            : 'mail-send-symbolic';
        this._label.text = formatTransferSummary(transfer);
    }
});

export class DeviceMenu extends PopupMenu.PopupMenuSection {
    constructor({ device, daemon, settings, extensionPath, mode = 'list', onSendClipboard }) {
        super();

        this._device = device;
        this._daemon = daemon;
        this._settings = settings;
        this._extensionPath = extensionPath;
        this._mode = mode;
        this._onSendClipboard = onSendClipboard;
        this._transferItems = new Map();

        this.actor.add_style_class_name('armada-device-menu');

        // Header separator row matching GSConnect's "<Device> ─── [Battery]" layout
        this._title = new PopupMenu.PopupSeparatorMenuItem(device.device_name || device.device_id);
        this._title.label.style_class = 'armada-device-name';
        this._title.label.clutter_text.ellipsize = Pango.EllipsizeMode.END;
        this.addMenuItem(this._title);

        this._statusLabel = new St.Label({
            text: 'Offline',
            y_align: Clutter.ActorAlign.CENTER,
            style_class: 'armada-device-status',
            visible: false,
        });
        this._title.add_child(this._statusLabel);

        this._battery = new BatteryWidget();
        this._title.add_child(this._battery);

        if (this._mode === 'icon') {
            this._buildIconActions();
        } else {
            this._buildListActions();
        }

        this._transfersSection = new PopupMenu.PopupMenuSection();
        this._transfersSection.actor.visible = false;
        this.addMenuItem(this._transfersSection);
    }

    _buildListActions() {
        this._messagingItem = new PopupMenu.PopupMenuItem('RCS Messages');
        this._unreadBadge = new St.Label({
            style_class: 'armada-unread-badge',
            y_align: Clutter.ActorAlign.CENTER,
            x_align: Clutter.ActorAlign.END,
            x_expand: true,
            visible: false,
        });
        this._messagingItem.add_child(this._unreadBadge);
        this._messagingItem.connect('activate', () => {
            closeQuickSettings();
            this._daemon.openSmsChat(this._device.device_id, '', getActivationToken());
        });
        this.addMenuItem(this._messagingItem);

        this._messagesItem = new PopupMenu.PopupMenuItem('Messages');
        this._messagesItem.connect('activate', () => {
            closeQuickSettings();
            this._daemon.openMessages(this._device.device_id, getActivationToken());
        });
        this.addMenuItem(this._messagesItem);

        this._clipboardItem = new PopupMenu.PopupMenuItem('Send Clipboard');
        this._clipboardItem.connect('activate', () => {
            closeQuickSettings();
            this._onSendClipboard?.(this._device);
        });
        this.addMenuItem(this._clipboardItem);

        this._sendFilesItem = new PopupMenu.PopupMenuItem('Send Files');
        this._sendFilesItem.connect('activate', () => {
            closeQuickSettings();
            this._daemon.openSendFiles(this._device.device_id, getActivationToken());
        });
        this.addMenuItem(this._sendFilesItem);
    }

    _buildIconActions() {
        const item = new PopupMenu.PopupBaseMenuItem({
            reactive: false,
            can_focus: false,
        });
        const iconBox = makeBoxLayout(false, {
            style_class: 'armada-icon-box',
            x_expand: true,
        });
        item.add_child(iconBox);

        this._smsBtn = this._makeIconButton(
            new St.Icon({ gicon: getSmsIcon(this._extensionPath) }),
            'RCS Messages',
            () => {
                this._getTopMenu()?.close();
                this._daemon.openSmsChat(this._device.device_id, '', getActivationToken());
            },
        );
        iconBox.add_child(this._smsBtn);

        this._messagesBtn = this._makeIconButton(
            new St.Icon({ icon_name: 'mail-send-symbolic' }),
            'Messages',
            () => {
                this._getTopMenu()?.close();
                this._daemon.openMessages(this._device.device_id, getActivationToken());
            },
        );
        iconBox.add_child(this._messagesBtn);

        this._clipboardBtn = this._makeIconButton(
            new St.Icon({ icon_name: 'edit-paste-symbolic' }),
            'Send Clipboard',
            () => {
                this._getTopMenu()?.close();
                this._onSendClipboard?.(this._device);
            },
        );
        iconBox.add_child(this._clipboardBtn);

        this._sendFilesBtn = this._makeIconButton(
            new St.Icon({ icon_name: 'document-send-symbolic' }),
            'Send Files',
            () => {
                this._getTopMenu()?.close();
                this._daemon.openSendFiles(this._device.device_id, getActivationToken());
            },
        );
        iconBox.add_child(this._sendFilesBtn);

        this.addMenuItem(item);
    }

    _makeIconButton(iconActor, tooltipText, onClick) {
        const btn = new St.Button({
            style_class: 'armada-icon-button',
            can_focus: true,
            accessible_name: tooltipText,
            child: iconActor,
        });
        new Tooltip({
            parent: btn,
            text: tooltipText,
        });
        btn.connect('clicked', onClick);
        return btn;
    }

    update(device, transfers, unreadCount) {
        this._device = device;
        this._title.label.text = device.device_name || device.device_id;

        const connected = isDeviceConnected(device);
        const isAndroid = device.device_type === 'android';
        const showPct = this._settings.get_boolean('show-battery-percentage');

        this._statusLabel.visible = !connected;
        this._battery.update(connected ? device.battery : null, showPct);

        if (this._mode === 'icon') {
            this._smsBtn.visible = isAndroid;
            this._clipboardBtn.visible = connected;
            this._sendFilesBtn.visible = connected;
        } else {
            this._messagingItem.visible = isAndroid;
            this._unreadBadge.visible = isAndroid && unreadCount > 0;
            if (unreadCount > 0)
                this._unreadBadge.text = String(unreadCount);

            this._clipboardItem.visible = connected;
            this._sendFilesItem.visible = connected;
        }

        this._syncTransfers(transfers);
    }

    _syncTransfers(transfers) {
        const active = (Array.isArray(transfers) ? transfers : []).filter(
            t =>
                t?.peer_id === this._device.device_id &&
                (t.status === 'offered' || t.status === 'in_progress'),
        );

        const activeIds = new Set(active.map(t => t.transfer_id));
        for (const [tid, item] of this._transferItems.entries()) {
            if (!activeIds.has(tid)) {
                item.destroy();
                this._transferItems.delete(tid);
            }
        }

        for (const t of active) {
            const existing = this._transferItems.get(t.transfer_id);
            if (existing) {
                existing.update(t);
            } else {
                const item = new TransferItem(t, this._daemon);
                this._transferItems.set(t.transfer_id, item);
                this._transfersSection.addMenuItem(item);
            }
        }

        this._transfersSection.actor.visible = active.length > 0;
    }

    isEmpty() {
        return false;
    }

    destroy() {
        this._transferItems.clear();
        super.destroy();
    }
}

export const DeviceIndicator = GObject.registerClass(
class DeviceIndicator extends PanelMenu.Button {
    _init(params) {
        super._init(0.0, `${params.device.device_name || params.device.device_id} Indicator`, false);

        this._daemon = params.daemon;
        this._destroyed = false;
        this.connect('destroy', () => {
            this._destroyed = true;
        });

        this._icon = new St.Icon({
            icon_name: getDeviceIconName(params.device.device_type),
            style_class: 'system-status-icon armada-device-indicator',
        });
        this.add_child(this._icon);

        this._deviceMenu = new DeviceMenu({
            ...params,
            mode: 'icon',
        });
        this.menu.addMenuItem(this._deviceMenu);
        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());

        const openItem = new PopupMenu.PopupMenuItem('Open Armada');
        openItem.connect('activate', () => {
            if (this._daemon.online)
                this._daemon.openApp('', getActivationToken());
            else
                launchArmadaDesktopApp();
        });
        this.menu.addMenuItem(openItem);
    }

    update(device, transfers, unreadCount) {
        if (this._destroyed)
            return;
        this._icon.icon_name = getDeviceIconName(device.device_type);
        this._deviceMenu.update(device, transfers, unreadCount);
    }
});
