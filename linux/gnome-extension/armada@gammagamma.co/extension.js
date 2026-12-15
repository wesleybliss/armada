import { Extension } from 'resource:///org/gnome/shell/extensions/extension.js';

import { ArmadaDaemonClient } from './shell/daemon.js';
import { ArmadaKeybindings } from './shell/keybindings.js';
import { ArmadaNotificationManager } from './shell/notification.js';
import { ArmadaIndicator } from './shell/quickSettings.js';

export default class ArmadaExtension extends Extension {
    enable() {
        this._settings = this.getSettings();
        this._daemon = new ArmadaDaemonClient();

        this._indicator = new ArmadaIndicator({
            extensionPath: this.path,
            daemon: this._daemon,
            settings: this._settings,
        });

        this._notifications = new ArmadaNotificationManager({
            extensionPath: this.path,
            daemon: this._daemon,
            settings: this._settings,
        });

        this._keybindings = new ArmadaKeybindings({
            daemon: this._daemon,
            settings: this._settings,
            onSendClipboard: device => this._indicator?.toggle?.sendClipboardToDevice(device),
        });
    }

    disable() {
        this._keybindings?.destroy();
        this._keybindings = null;

        this._notifications?.destroy();
        this._notifications = null;

        this._indicator?.destroy();
        this._indicator = null;

        this._daemon?.destroy();
        this._daemon = null;

        this._settings = null;
    }
}
