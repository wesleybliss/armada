import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GObject from 'gi://GObject';
import St from 'gi://St';

import { ensureActorVisibleInScrollView } from 'resource:///org/gnome/shell/misc/animationUtils.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import * as QuickSettings from 'resource:///org/gnome/shell/ui/quickSettings.js';

import {
    DeviceDetailSection,
    DeviceIndicator,
    DeviceListItem,
    PairingRequestItem,
} from './device.js';
import {
    MAX_TEXT_MESSAGE_BYTES,
    computeScrollMaxHeight,
    formatDeviceSubtitle,
    formatToggleSubtitle,
    isDeviceConnected,
    sortDevices,
    utf8ByteLength,
} from './helpers.js';
import {
    closeQuickSettings,
    getActivationToken,
    getArmadaIcon,
    getDeviceIconName,
    launchArmadaDesktopApp,
    openLocalPath,
    showOsd,
    startDaemonSystemd,
} from './utils.js';

const ArmadaScrollView = GObject.registerClass(
class ArmadaScrollView extends St.ScrollView {
    _init(params = {}) {
        super._init({
            hscrollbar_policy: St.PolicyType.NEVER,
            vscrollbar_policy: St.PolicyType.AUTOMATIC,
            overlay_scrollbars: true,
            clip_to_allocation: true,
            x_expand: true,
            ...params,
        });
        this._maxHeight = -1;
    }

    setMaxHeight(maxHeight) {
        const next = Number.isFinite(maxHeight) && maxHeight > 0
            ? Math.round(maxHeight)
            : -1;
        if (this._maxHeight === next)
            return;
        this._maxHeight = next;
        this.queue_relayout();
    }

    vfunc_get_preferred_height(forWidth) {
        const [, natHeight] = super.vfunc_get_preferred_height(forWidth);
        const clamped = this._maxHeight > 0
            ? Math.min(natHeight, this._maxHeight)
            : natHeight;
        // QuickToggleMenu.open() reads minHeight (index 0) as the animation target,
        // so return [clamped, clamped] to prevent snapping while keeping scrolling active.
        const out = Math.max(0, clamped);
        return [out, out];
    }
});

class ScrollableMenuSection extends PopupMenu.PopupMenuSection {
    constructor() {
        super();

        this.box.remove_style_class_name('popup-menu-section');
        this.box.add_style_class_name('armada-scroll-box');

        this._scrollView = new ArmadaScrollView({
            style_class: 'armada-scroll-view popup-menu-section vfade',
            child: this.box,
        });
        this._scrollView._delegate = this;
        this.actor = this._scrollView;
    }

    get scrollView() {
        return this._scrollView;
    }

    setMaxHeight(maxHeight) {
        this._scrollView.setMaxHeight(maxHeight);
    }

    resetScroll() {
        const adj = this._scrollView.vadjustment ?? this._scrollView.vscroll?.adjustment;
        if (adj)
            adj.value = 0;
    }
}

const BackNavItem = GObject.registerClass(
class BackNavItem extends PopupMenu.PopupImageMenuItem {
    _init(onBack) {
        const iconName = Clutter.get_default_text_direction() === Clutter.TextDirection.RTL
            ? 'go-next-symbolic'
            : 'go-previous-symbolic';
        super._init('All Devices', iconName, { style_class: 'armada-back-item' });
        this._onBack = onBack;
    }

    // Navigate back to the root device list without calling super.activate(),
    // which would close QuickToggleMenu via PopupMenuBase.itemActivated().
    activate(_event) {
        this._onBack?.();
    }
});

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

        this._deviceItems = new Map();
        this._selectedDeviceId = null;
        this._pairingItems = new Map();
        this._panelIndicators = new Map();
        this._lastHeaderKey = null;
        this._closedQsHeight = 0;
        this._destroyed = false;
        this._daemonSignalIds = [];
        this._settingsSignalIds = [];
        this._scrollActiveId = 0;
        this._menuActorVisibleId = 0;
        this._menuClosedId = 0;
        this._menuKeyPressId = 0;
        this._qsMenuSignalId = 0;
        this._monitorsSignalId = 0;

        this.connect('destroy', () => this._cleanup());
        this.connect('clicked', () => this.menu.toggle());
        this.menu.setHeader(armadaIcon, 'Armada', 'Sync between your devices');

        // 1. Pinned top chrome (always visible without scrolling)
        this._openAppItem = new PopupMenu.PopupImageMenuItem('Open Armada', armadaIcon);
        this._openAppItem.connect('activate', () => {
            closeQuickSettings();
            if (this._daemon.online)
                this._daemon.openApp('', getActivationToken());
            else
                launchArmadaDesktopApp();
        });
        this.menu.addMenuItem(this._openAppItem);

        this._backItem = new BackNavItem(() => this._showRootView(true));
        this._backItem.visible = false;
        this.menu.addMenuItem(this._backItem);

        this._topSeparator = new PopupMenu.PopupSeparatorMenuItem();
        this.menu.addMenuItem(this._topSeparator);

        // 2. Scrollable menu body holding either Root View or Device Sub-View
        this._scrollSection = new ScrollableMenuSection();
        this.menu.addMenuItem(this._scrollSection);
        this._scrollActiveId = this._scrollSection.connect('active-changed', (_sec, menuItem) => {
            if (menuItem?.actor?.mapped && !menuItem.actor.hover) {
                try {
                    ensureActorVisibleInScrollView(this._scrollSection.scrollView, menuItem.actor);
                } catch (_e) {
                    // Ignore transient focus changes outside the scroll tree.
                }
            }
        });

        // Root View container
        this._rootSection = new PopupMenu.PopupMenuSection();
        this._scrollSection.addMenuItem(this._rootSection);

        this._pairingSection = new PopupMenu.PopupMenuSection();
        this._pairingHeader = new PopupMenu.PopupSeparatorMenuItem('Pairing Requests');
        this._pairingHeader.label.style_class = 'armada-device-name';
        this._pairingSection.addMenuItem(this._pairingHeader);
        this._pairingSection.actor.visible = false;
        this._rootSection.addMenuItem(this._pairingSection);

        this._deviceSection = new PopupMenu.PopupMenuSection();
        this._deviceSection.actor.add_style_class_name('armada-device-section');
        this._rootSection.addMenuItem(this._deviceSection);

        this._emptyItem = new PopupMenu.PopupMenuItem('No devices connected', {
            reactive: false,
            can_focus: false,
        });
        this._emptyItem.label.add_style_class_name('armada-empty-item');
        this._rootSection.addMenuItem(this._emptyItem);

        this._actionsSeparator = new PopupMenu.PopupSeparatorMenuItem();
        this._rootSection.addMenuItem(this._actionsSeparator);

        this._scanItem = new PopupMenu.PopupImageMenuItem('Scan for Devices', 'view-refresh-symbolic');
        this._scanItem.connect('activate', () => {
            this._daemon.triggerDiscovery();
            showOsd(this._armadaIcon, 'Scanning for Armada devices…');
        });
        this._rootSection.addMenuItem(this._scanItem);

        this._downloadsItem = new PopupMenu.PopupImageMenuItem('Open Downloads', 'folder-download-symbolic');
        this._downloadsItem.connect('activate', () => {
            closeQuickSettings();
            openLocalPath(this._daemon.downloadDir);
        });
        this._rootSection.addMenuItem(this._downloadsItem);

        this._startDaemonItem = new PopupMenu.PopupImageMenuItem('Start Daemon', 'media-playback-start-symbolic');
        this._startDaemonItem.connect('activate', () => {
            startDaemonSystemd((ok, errMsg) => {
                if (!ok)
                    showOsd(new Gio.ThemedIcon({ name: 'dialog-warning-symbolic' }), errMsg);
            });
        });
        this._rootSection.addMenuItem(this._startDaemonItem);

        this._updateItem = new PopupMenu.PopupImageMenuItem('Update Armada…', 'software-update-available-symbolic');
        this._updateItem.visible = false;
        this._updateItem.connect('activate', () => {
            closeQuickSettings();
            this._daemon.openApp('update', getActivationToken());
        });
        this._rootSection.addMenuItem(this._updateItem);

        // Device Sub-View container
        this._detailSection = new DeviceDetailSection({
            daemon: this._daemon,
            extensionPath: this._extensionPath,
            onSendClipboard: d => this.sendClipboardToDevice(d),
        });
        this._detailSection.actor.visible = false;
        this._scrollSection.addMenuItem(this._detailSection);

        // Menu open/close and keyboard navigation lifecycle
        this._menuActorVisibleId = this.menu.actor.connect('notify::visible', () => {
            if (this.menu.actor.visible && !this.menu.isOpen)
                this._updateScrollMaxHeight();
        });
        this._menuClosedId = this.menu.connect('menu-closed', () => {
            this._selectedDeviceId = null;
            this._scrollSection.resetScroll();
            this._sync();
        });
        this._menuKeyPressId = this.menu.actor.connect('key-press-event', (_actor, event) => {
            if (this._selectedDeviceId === null)
                return Clutter.EVENT_PROPAGATE;

            const symbol = event.get_key_symbol();
            const backKey = this.menu.actor.text_direction === Clutter.TextDirection.RTL
                ? Clutter.KEY_Right
                : Clutter.KEY_Left;
            if (symbol === Clutter.KEY_BackSpace || symbol === backKey) {
                this._showRootView(true);
                return Clutter.EVENT_STOP;
            }
            return Clutter.EVENT_PROPAGATE;
        });

        const qsMenu = Main.panel.statusArea.quickSettings?.menu;
        if (qsMenu) {
            this._qsMenuSignalId = qsMenu.connect('open-state-changed', (_m, isOpen) => {
                if (isOpen) {
                    this._captureClosedQsHeight();
                    if (this.menu.isOpen)
                        this._updateScrollMaxHeight();
                }
            });
        }
        this._monitorsSignalId = Main.layoutManager.connect('monitors-changed', () => {
            this._closedQsHeight = 0;
            if (this.menu.isOpen)
                this._updateScrollMaxHeight();
        });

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

    _captureClosedQsHeight() {
        const qsMenu = Main.panel.statusArea.quickSettings?.menu;
        if (!qsMenu?.box?.mapped)
            return;

        const [, boxNat] = qsMenu.box.get_preferred_height(-1);
        const [, overlayNat] = qsMenu._overlay?.mapped
            ? qsMenu._overlay.get_preferred_height(-1)
            : [0, 0];
        const closed = Math.round(boxNat - overlayNat);
        if (closed > 0)
            this._closedQsHeight = closed;
    }

    _updateScrollMaxHeight() {
        if (this._destroyed)
            return;

        if (!this._closedQsHeight)
            this._captureClosedQsHeight();

        const monitor =
            Main.layoutManager.findMonitorForActor(this) ||
            Main.layoutManager.primaryMonitor;
        if (!monitor)
            return;

        const workArea = Main.layoutManager.getWorkAreaForMonitor(monitor.index);
        let menuChromeHeight = 120;
        if (this.menu.box.mapped && this._scrollSection.actor.visible) {
            const [, boxNat] = this.menu.box.get_preferred_height(-1);
            const [, scrollNat] = this._scrollSection.actor.get_preferred_height(-1);
            if (boxNat > scrollNat)
                menuChromeHeight = Math.max(88, Math.round(boxNat - scrollNat));
        }

        const maxScrollHeight = computeScrollMaxHeight({
            workAreaHeight: workArea.height,
            closedQuickSettingsHeight: this._closedQsHeight,
            menuChromeHeight,
        });
        this._scrollSection.setMaxHeight(maxScrollHeight);
    }

    _showDeviceView(device) {
        if (this._destroyed || !device)
            return;

        this._selectedDeviceId = device.device_id;
        this._sync();
        this._scrollSection.resetScroll();
        this._updateScrollMaxHeight();

        if (this.menu.isOpen) {
            if (!this._detailSection.actor.navigate_focus(null, St.DirectionType.TAB_FORWARD, false))
                this._backItem.grab_key_focus();
        }
    }

    _showRootView(focusPreviousDevice = false) {
        if (this._destroyed)
            return;

        const prevId = this._selectedDeviceId;
        this._selectedDeviceId = null;
        this._sync();
        this._scrollSection.resetScroll();
        this._updateScrollMaxHeight();

        if (focusPreviousDevice && this.menu.isOpen) {
            const prevItem = prevId ? this._deviceItems.get(prevId) : null;
            if (prevItem && prevItem.visible && prevItem.can_focus) {
                prevItem.grab_key_focus();
                if (prevItem.mapped) {
                    try {
                        ensureActorVisibleInScrollView(this._scrollSection.scrollView, prevItem);
                    } catch (_e) {
                        // Ignore if actor is not yet laid out in scroll view.
                    }
                }
            } else if (this._openAppItem.visible && this._openAppItem.can_focus) {
                this._openAppItem.grab_key_focus();
            }
        }
    }

    _updateHeader(online, selectedDevice, showBatteryPct) {
        let icon;
        let title;
        let subtitle;
        let headerKey;

        if (selectedDevice) {
            const devIconName = getDeviceIconName(selectedDevice.device_type);
            title = selectedDevice.device_name || selectedDevice.device_id;
            subtitle = formatDeviceSubtitle(selectedDevice, showBatteryPct);
            headerKey = `device:${selectedDevice.device_id}:${devIconName}:${title}:${subtitle}`;
            if (this._lastHeaderKey === headerKey)
                return;
            icon = new Gio.ThemedIcon({ name: devIconName });
        } else {
            title = 'Armada';
            subtitle = online ? 'Sync between your devices' : 'Daemon is offline';
            headerKey = `root:${online}:${subtitle}`;
            if (this._lastHeaderKey === headerKey)
                return;
            icon = this._armadaIcon;
        }

        this._lastHeaderKey = headerKey;
        this.menu.setHeader(icon, title, subtitle);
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
        const showBatteryPct = this._settings.get_boolean('show-battery-percentage');

        this.checked = online && connected.length > 0;
        this.subtitle = formatToggleSubtitle(online, connected, pending);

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

        const selectedDevice = this._selectedDeviceId
            ? menuDevices.find(d => d.device_id === this._selectedDeviceId) || null
            : null;
        if (this._selectedDeviceId && !selectedDevice)
            this._selectedDeviceId = null;

        this._updateHeader(online, selectedDevice, showBatteryPct);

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

        const hasAnyAction =
            this._scanItem.visible ||
            this._downloadsItem.visible ||
            this._startDaemonItem.visible ||
            this._updateItem.visible;
        this._actionsSeparator.visible = hasAnyAction;

        const inDetail = Boolean(selectedDevice);
        this._openAppItem.visible = !inDetail;
        this._backItem.visible = inDetail;
        this._rootSection.actor.visible = !inDetail;
        this._detailSection.actor.visible = inDetail;

        if (inDetail) {
            this._detailSection.update(
                selectedDevice,
                transfers,
                this._daemon.getUnreadCount(selectedDevice.device_id),
            );
        } else {
            this._detailSection.clear();
        }

        if (this.menu.isOpen)
            this._updateScrollMaxHeight();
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
        const desiredIds = new Set(menuDevices.map(d => d.device_id));
        for (const [id, item] of this._deviceItems.entries()) {
            if (!desiredIds.has(id)) {
                item.destroy();
                this._deviceItems.delete(id);
            }
        }

        menuDevices.forEach((dev, index) => {
            let item = this._deviceItems.get(dev.device_id);
            if (!item) {
                item = new DeviceListItem({
                    device: dev,
                    settings: this._settings,
                    onSelect: selected => this._showDeviceView(selected),
                });
                this._deviceItems.set(dev.device_id, item);
                this._deviceSection.addMenuItem(item, index);
            } else {
                this._deviceSection.moveMenuItem(item, index);
            }
            item.update(dev, transfers, this._daemon.getUnreadCount(dev.device_id));
        });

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

        if (this._scrollActiveId && this._scrollSection) {
            this._scrollSection.disconnect(this._scrollActiveId);
            this._scrollActiveId = 0;
        }
        if (this._menuActorVisibleId && this.menu?.actor) {
            this.menu.actor.disconnect(this._menuActorVisibleId);
            this._menuActorVisibleId = 0;
        }
        if (this._menuClosedId && this.menu) {
            this.menu.disconnect(this._menuClosedId);
            this._menuClosedId = 0;
        }
        if (this._menuKeyPressId && this.menu?.actor) {
            this.menu.actor.disconnect(this._menuKeyPressId);
            this._menuKeyPressId = 0;
        }
        const qsMenu = Main.panel.statusArea.quickSettings?.menu;
        if (this._qsMenuSignalId && qsMenu) {
            qsMenu.disconnect(this._qsMenuSignalId);
            this._qsMenuSignalId = 0;
        }
        if (this._monitorsSignalId) {
            Main.layoutManager.disconnect(this._monitorsSignalId);
            this._monitorsSignalId = 0;
        }

        for (const indicator of this._panelIndicators.values())
            indicator.destroy();
        this._panelIndicators.clear();

        for (const item of this._deviceItems.values())
            item.destroy();
        this._deviceItems.clear();
        this._selectedDeviceId = null;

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
