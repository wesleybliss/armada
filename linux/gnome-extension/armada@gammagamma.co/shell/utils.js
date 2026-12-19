import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import { PACKAGE_VERSION } from 'resource:///org/gnome/shell/misc/config.js';

export const SHELL_MAJOR_VERSION = Number(PACKAGE_VERSION.split('.')[0]);
export const HAS_ST_ORIENTATION = SHELL_MAJOR_VERSION >= 48;
export const HAS_CLUTTER_CONTROLLERS = SHELL_MAJOR_VERSION >= 51;

export function makeBoxLayout(vertical, props = {}) {
    const layoutProps = { ...props };
    if (HAS_ST_ORIENTATION)
        layoutProps.orientation = vertical ? Clutter.Orientation.VERTICAL : Clutter.Orientation.HORIZONTAL;
    else
        layoutProps.vertical = Boolean(vertical);
    return new St.BoxLayout(layoutProps);
}

export function getArmadaIcon(extensionPath) {
    const file = Gio.File.new_for_path(`${extensionPath}/icons/armada-symbolic.svg`);
    if (file.query_exists(null))
        return new Gio.FileIcon({ file });
    return new Gio.ThemedIcon({ name: 'phone-symbolic' });
}

export function getSmsIcon(extensionPath) {
    const file = Gio.File.new_for_path(`${extensionPath}/icons/sms-symbolic.svg`);
    if (file.query_exists(null))
        return new Gio.FileIcon({ file });
    return new Gio.ThemedIcon({ name: 'chat-message-new-symbolic' });
}

export function getDeviceIconName(deviceOrType, formFactor = null) {
    const form = typeof deviceOrType === 'object' && deviceOrType !== null
        ? deviceOrType.form_factor
        : formFactor;
    const deviceType = typeof deviceOrType === 'object' && deviceOrType !== null
        ? deviceOrType.device_type
        : deviceOrType;
    if (form === 'tablet')
        return 'tablet-symbolic';
    if (form === 'phone')
        return 'phone-symbolic';
    if (form === 'desktop' || form === 'laptop')
        return 'computer-symbolic';
    return deviceType === 'android' ? 'phone-symbolic' : 'computer-symbolic';
}

export function getActivationToken() {
    try {
        const ctx = global.create_app_launch_context(global.get_current_time(), -1);
        return ctx.get_startup_notify_id(null, []) || '';
    } catch (_e) {
        return '';
    }
}

export function closeQuickSettings() {
    try {
        if (typeof Main.panel.closeQuickSettings === 'function')
            Main.panel.closeQuickSettings();
        else
            Main.panel.statusArea.quickSettings?.menu?.close();
    } catch (_e) {
        // Ignore if quick settings menu is not open.
    }
}

export function showOsd(icon, label) {
    try {
        if (typeof Main.osdWindowManager.showAll === 'function')
            Main.osdWindowManager.showAll(icon, label);
        else
            Main.osdWindowManager.show(-1, icon, label);
    } catch (e) {
        logError(e, 'Armada: failed to show OSD');
    }
}

export function openLocalPath(path) {
    if (!path)
        return;
    try {
        const uri = Gio.File.new_for_path(path).get_uri();
        const ctx = global.create_app_launch_context(global.get_current_time(), -1);
        Gio.AppInfo.launch_default_for_uri(uri, ctx);
    } catch (e) {
        logError(e, `Armada: failed to open ${path}`);
    }
}

export function launchArmadaDesktopApp() {
    try {
        const app = Shell.AppSystem.get_default().lookup_app('com.gammagamma.armada.Desktop.desktop');
        if (app) {
            app.activate();
            return true;
        }
    } catch (e) {
        logError(e, 'Armada: Shell.AppSystem launch failed');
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
            return true;
        } catch (e) {
            logError(e, `Armada: failed to launch ${bin}`);
        }
    }
    return false;
}

export function startDaemonSystemd(onDone) {
    try {
        const proc = Gio.Subprocess.new(
            ['systemctl', '--user', 'start', 'armada-daemon.service'],
            Gio.SubprocessFlags.STDERR_PIPE,
        );
        proc.communicate_utf8_async(null, null, (p, res) => {
            try {
                const [, , stderr] = p.communicate_utf8_finish(res);
                const ok = p.get_successful();
                onDone?.(ok, stderr?.trim() || (ok ? '' : 'systemctl failed'));
            } catch (e) {
                onDone?.(false, e?.message || 'Failed to start armada-daemon.service');
            }
        });
    } catch (e) {
        onDone?.(false, e?.message || 'Failed to execute systemctl');
    }
}
