import Adw from 'gi://Adw';
import Gdk from 'gi://Gdk';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Gtk from 'gi://Gtk';

import { ExtensionPreferences } from 'resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js';

const DAEMON_BUS_NAME = 'com.gammagamma.armada.Daemon';
const DAEMON_OBJECT_PATH = '/com/gammagamma/armada/Daemon';
const DAEMON_INTERFACE = 'com.gammagamma.armada.Daemon';

function openArmadaApp() {
    try {
        Gio.DBus.session.call(
            DAEMON_BUS_NAME,
            DAEMON_OBJECT_PATH,
            DAEMON_INTERFACE,
            'OpenApp',
            new GLib.Variant('(ss)', ['', '']),
            null,
            Gio.DBusCallFlags.NO_AUTO_START,
            5000,
            null,
            (_conn, res) => {
                try {
                    Gio.DBus.session.call_finish(res);
                } catch (_e) {
                    launchArmadaFallback();
                }
            },
        );
    } catch (_e) {
        launchArmadaFallback();
    }
}

function launchArmadaFallback() {
    try {
        const info = Gio.DesktopAppInfo.new('com.gammagamma.armada.Desktop.desktop');
        if (info) {
            info.launch([], null);
            return;
        }
    } catch (_e) {
        // Fallback to PATH/local binary below.
    }

    const candidates = [
        GLib.find_program_in_path('armada-ui'),
        GLib.build_filenamev([GLib.get_home_dir(), '.local', 'bin', 'armada-ui']),
    ].filter(Boolean);
    for (const bin of candidates) {
        if (!GLib.file_test(bin, GLib.FileTest.IS_EXECUTABLE))
            continue;
        try {
            Gio.Subprocess.new([bin], Gio.SubprocessFlags.NONE);
            return;
        } catch (_e) {
            // Try next candidate.
        }
    }
}

function promptShortcut(parentWindow, title, settings, key) {
    const dialog = new Gtk.Window({
        title,
        transient_for: parentWindow,
        modal: true,
        resizable: false,
        default_width: 360,
        default_height: 170,
    });

    const box = new Gtk.Box({
        orientation: Gtk.Orientation.VERTICAL,
        spacing: 12,
        margin_top: 20,
        margin_bottom: 20,
        margin_start: 20,
        margin_end: 20,
        valign: Gtk.Align.CENTER,
    });
    dialog.set_child(box);

    const heading = new Gtk.Label({
        label: `Press a new shortcut for "${title}"`,
        wrap: true,
    });
    heading.add_css_class('title-4');
    box.append(heading);

    const hint = new Gtk.Label({
        label: 'Press Esc to cancel or BackSpace to disable',
        wrap: true,
    });
    hint.add_css_class('dim-label');
    box.append(hint);

    const keyController = new Gtk.EventControllerKey();
    keyController.connect('key-pressed', (_ctrl, keyval, _keycode, state) => {
        const mask = state & Gtk.accelerator_get_default_mod_mask();

        if (keyval === Gdk.KEY_Escape && mask === 0) {
            dialog.close();
            return Gdk.EVENT_STOP;
        }
        if (keyval === Gdk.KEY_BackSpace && mask === 0) {
            settings.set_strv(key, []);
            dialog.close();
            return Gdk.EVENT_STOP;
        }

        if (Gtk.accelerator_valid(keyval, mask)) {
            const accel = Gtk.accelerator_name(keyval, mask);
            if (accel) {
                settings.set_strv(key, [accel]);
                dialog.close();
                return Gdk.EVENT_STOP;
            }
        }
        return Gdk.EVENT_PROPAGATE;
    });
    dialog.add_controller(keyController);

    dialog.present();
}

export default class ArmadaPreferences extends ExtensionPreferences {
    fillPreferencesWindow(window) {
        const settings = this.getSettings();

        const page = new Adw.PreferencesPage({
            title: 'Armada',
            icon_name: 'phone-symbolic',
        });
        window.add(page);

        // Panel & Menu
        const panelGroup = new Adw.PreferencesGroup({
            title: 'Panel & Quick Settings',
            description: 'Choose how connected Armada devices appear in GNOME Shell.',
        });
        page.add(panelGroup);

        const panelModeRow = new Adw.SwitchRow({
            title: 'Show Devices in Top Bar',
            subtitle: 'Show individual device indicators in the top bar instead of inside the Quick Settings menu',
        });
        settings.bind('show-panel-indicators', panelModeRow, 'active', Gio.SettingsBindFlags.DEFAULT);
        panelGroup.add(panelModeRow);

        const topIconRow = new Adw.SwitchRow({
            title: 'Show Top-Bar Status Icon',
            subtitle: 'Display an Armada icon in the top bar while devices are connected',
        });
        settings.bind('show-top-bar-icon', topIconRow, 'active', Gio.SettingsBindFlags.DEFAULT);
        settings.bind(
            'show-panel-indicators',
            topIconRow,
            'sensitive',
            Gio.SettingsBindFlags.INVERT_BOOLEAN,
        );
        panelGroup.add(topIconRow);

        const batteryPctRow = new Adw.SwitchRow({
            title: 'Show Battery Percentage',
            subtitle: 'Display numeric battery percentages alongside battery icons',
        });
        settings.bind('show-battery-percentage', batteryPctRow, 'active', Gio.SettingsBindFlags.DEFAULT);
        panelGroup.add(batteryPctRow);

        const offlineRow = new Adw.SwitchRow({
            title: 'Show Offline Paired Devices',
            subtitle: 'Include disconnected paired devices in the Quick Settings device list',
        });
        settings.bind('show-offline-devices', offlineRow, 'active', Gio.SettingsBindFlags.DEFAULT);
        panelGroup.add(offlineRow);

        // Notifications
        const notifGroup = new Adw.PreferencesGroup({
            title: 'Notifications',
        });
        page.add(notifGroup);

        const inlineSmsRow = new Adw.SwitchRow({
            title: 'Inline SMS/RCS Quick Reply',
            subtitle: 'Show an inline reply box and OTP copy button inside incoming message banners',
        });
        settings.bind('enable-sms-inline-reply', inlineSmsRow, 'active', Gio.SettingsBindFlags.DEFAULT);
        notifGroup.add(inlineSmsRow);

        const pairNotifRow = new Adw.SwitchRow({
            title: 'Interactive Pairing Notifications',
            subtitle: 'Show Approve and Reject actions on incoming pairing request notifications',
        });
        settings.bind('notify-pairing-requests', pairNotifRow, 'active', Gio.SettingsBindFlags.DEFAULT);
        notifGroup.add(pairNotifRow);

        const lowBatRow = new Adw.SwitchRow({
            title: 'Low Battery Notifications',
            subtitle: 'Notify when a connected device battery drops below the threshold',
        });
        settings.bind('low-battery-notification', lowBatRow, 'active', Gio.SettingsBindFlags.DEFAULT);
        notifGroup.add(lowBatRow);

        const thresholdRow = new Adw.SpinRow({
            title: 'Low Battery Threshold (%)',
            adjustment: new Gtk.Adjustment({
                lower: 5,
                upper: 50,
                step_increment: 5,
                page_increment: 10,
                value: settings.get_int('low-battery-threshold'),
            }),
        });
        settings.bind('low-battery-threshold', thresholdRow, 'value', Gio.SettingsBindFlags.DEFAULT);
        settings.bind('low-battery-notification', thresholdRow, 'sensitive', Gio.SettingsBindFlags.GET);
        notifGroup.add(thresholdRow);

        // Keyboard Shortcuts
        const shortcutGroup = new Adw.PreferencesGroup({
            title: 'Keyboard Shortcuts',
        });
        page.add(shortcutGroup);

        const shortcuts = [
            ['shortcut-open-armada', 'Open Armada', 'Open the Armada desktop window'],
            ['shortcut-open-sms', 'Open SMS Messaging', 'Open the SMS & RCS chat window'],
            ['shortcut-send-clipboard', 'Send Clipboard', 'Send current clipboard text to the first connected device'],
        ];

        for (const [key, title, subtitle] of shortcuts) {
            const row = new Adw.ActionRow({
                title,
                subtitle,
            });

            const suffixBox = new Gtk.Box({
                orientation: Gtk.Orientation.HORIZONTAL,
                spacing: 6,
                valign: Gtk.Align.CENTER,
            });

            const accelLabel = new Gtk.ShortcutLabel({
                disabled_text: 'Disabled',
                valign: Gtk.Align.CENTER,
            });

            const setBtn = new Gtk.Button({
                label: 'Set…',
                valign: Gtk.Align.CENTER,
            });
            setBtn.connect('clicked', () => promptShortcut(window, title, settings, key));

            const clearBtn = new Gtk.Button({
                icon_name: 'edit-clear-symbolic',
                tooltip_text: 'Clear shortcut',
                valign: Gtk.Align.CENTER,
            });
            clearBtn.add_css_class('flat');
            clearBtn.connect('clicked', () => settings.set_strv(key, []));

            const updateRow = () => {
                const list = settings.get_strv(key);
                const accel = list[0] || '';
                accelLabel.accelerator = accel;
                clearBtn.sensitive = Boolean(accel);
            };
            const changedId = settings.connect(`changed::${key}`, updateRow);
            window.connect('close-request', () => {
                settings.disconnect(changedId);
                return false;
            });
            updateRow();

            suffixBox.append(accelLabel);
            suffixBox.append(setBtn);
            suffixBox.append(clearBtn);
            row.add_suffix(suffixBox);
            shortcutGroup.add(row);
        }

        // Application
        const appGroup = new Adw.PreferencesGroup({
            title: 'Application',
        });
        page.add(appGroup);

        const openRow = new Adw.ActionRow({
            title: 'Armada Desktop',
            subtitle: 'Manage paired devices, file transfers, and daemon settings',
        });
        const openBtn = new Gtk.Button({
            label: 'Open Armada',
            valign: Gtk.Align.CENTER,
        });
        openBtn.add_css_class('suggested-action');
        openBtn.connect('clicked', () => openArmadaApp());
        openRow.add_suffix(openBtn);
        appGroup.add(openRow);
    }
}
