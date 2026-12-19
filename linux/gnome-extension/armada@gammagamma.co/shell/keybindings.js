import Meta from 'gi://Meta';
import Shell from 'gi://Shell';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import { deviceSupportsSms, isDeviceConnected, sortDevices } from './helpers.js';
import { getActivationToken, launchArmadaDesktopApp } from './utils.js';

const SHORTCUT_KEYS = [
    'shortcut-open-armada',
    'shortcut-open-sms',
    'shortcut-send-clipboard',
];

export class ArmadaKeybindings {
    constructor({ daemon, settings, onSendClipboard }) {
        this._daemon = daemon;
        this._settings = settings;
        this._onSendClipboard = onSendClipboard;

        const modes = Shell.ActionMode.NORMAL | Shell.ActionMode.OVERVIEW;

        Main.wm.addKeybinding(
            'shortcut-open-armada',
            this._settings,
            Meta.KeyBindingFlags.NONE,
            modes,
            () => {
                if (this._daemon.online)
                    this._daemon.openApp('', getActivationToken());
                else
                    launchArmadaDesktopApp();
            },
        );

        Main.wm.addKeybinding(
            'shortcut-open-sms',
            this._settings,
            Meta.KeyBindingFlags.NONE,
            modes,
            () => {
                const sorted = sortDevices(this._daemon.devices);
                const target =
                    sorted.find(d => isDeviceConnected(d) && deviceSupportsSms(d)) ||
                    sorted.find(d => d.paired && deviceSupportsSms(d));
                if (this._daemon.online)
                    this._daemon.openSmsChat(target?.device_id || '', '', getActivationToken());
                else
                    launchArmadaDesktopApp();
            },
        );

        Main.wm.addKeybinding(
            'shortcut-send-clipboard',
            this._settings,
            Meta.KeyBindingFlags.NONE,
            modes,
            () => {
                const target = sortDevices(this._daemon.devices).find(isDeviceConnected) || null;
                this._onSendClipboard?.(target);
            },
        );
    }

    destroy() {
        for (const key of SHORTCUT_KEYS) {
            try {
                Main.wm.removeKeybinding(key);
            } catch (_e) {
                // Ignore if already removed.
            }
        }
    }
}
