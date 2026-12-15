export const MAX_TEXT_MESSAGE_BYTES = 16384;

export function utf8ByteLength(text) {
    if (!text)
        return 0;
    return new TextEncoder().encode(text).length;
}

export function isDeviceConnected(device) {
    return Boolean(device?.paired && device?.state === 'connected_authenticated');
}

export function sortDevices(devices) {
    if (!Array.isArray(devices))
        return [];

    return [...devices].sort((a, b) => {
        const aConn = isDeviceConnected(a) ? 1 : 0;
        const bConn = isDeviceConnected(b) ? 1 : 0;
        if (aConn !== bConn)
            return bConn - aConn;

        const aName = (a?.device_name || '').toLowerCase();
        const bName = (b?.device_name || '').toLowerCase();
        if (aName < bName)
            return -1;
        if (aName > bName)
            return 1;

        const aId = a?.device_id || '';
        const bId = b?.device_id || '';
        return aId < bId ? -1 : aId > bId ? 1 : 0;
    });
}

export function formatToggleSubtitle(online, connectedDevices, pendingPairs) {
    if (!online)
        return 'Offline';

    if (Array.isArray(pendingPairs) && pendingPairs.length > 0)
        return 'Pairing Request';

    if (!Array.isArray(connectedDevices) || connectedDevices.length === 0)
        return null;

    if (connectedDevices.length === 1)
        return connectedDevices[0].device_name || '1 Connected';

    return `${connectedDevices.length} Connected`;
}

export function batteryIconName(battery) {
    if (!battery || !battery.is_present || battery.level === null || battery.level === undefined)
        return 'battery-missing-symbolic';

    const level = Number(battery.level);
    if (!Number.isFinite(level))
        return 'battery-missing-symbolic';

    if (level >= 100 && battery.is_charging)
        return 'battery-level-100-charged-symbolic';

    const step = Math.min(100, Math.max(0, Math.round(level / 10) * 10));
    return `battery-level-${step}${battery.is_charging ? '-charging' : ''}-symbolic`;
}

export function batteryTooltipText(battery) {
    if (!battery || !battery.is_present)
        return null;

    const hasLevel = battery.level !== null && battery.level !== undefined && Number.isFinite(Number(battery.level));
    const level = hasLevel ? Math.min(100, Math.max(0, Math.round(Number(battery.level)))) : null;

    if (level === 100 && battery.is_charging)
        return 'Fully Charged';

    if (level !== null)
        return battery.is_charging ? `${level}% (Charging)` : `${level}%`;

    if (battery.is_charging)
        return 'Charging';

    return 'Battery present';
}

export function formatBytes(bytes) {
    const n = Number(bytes) || 0;
    const kb = 1024;
    const mb = kb * 1024;
    const gb = mb * 1024;
    if (n >= gb)
        return `${(n / gb).toFixed(1)} GB`;
    if (n >= mb)
        return `${(n / mb).toFixed(1)} MB`;
    if (n >= kb)
        return `${(n / kb).toFixed(1)} KB`;
    return `${Math.round(n)} B`;
}

export function formatTransferSummary(transfer) {
    const verb = transfer?.direction === 'incoming' ? 'Receiving' : 'Sending';
    const items = Array.isArray(transfer?.items) ? transfer.items : [];
    const target = items.length === 1
        ? (items[0].name || 'file')
        : `${items.length || 1} files`;

    const total = Number(transfer?.total_bytes) || 0;
    const done = Number(transfer?.bytes_transferred) || 0;
    const pct = total > 0 ? Math.min(100, Math.max(0, Math.round((done / total) * 100))) : 0;

    return `${verb} ${target} — ${pct}%`;
}

export function evaluateLowBatteryTransition(prevState, battery, threshold) {
    const prev = prevState || { lastLevel: null, notified: false };

    if (!battery || !battery.is_present || battery.level === null || battery.level === undefined) {
        return {
            notify: false,
            nextState: { lastLevel: prev.lastLevel, notified: prev.notified },
        };
    }

    const level = Number(battery.level);
    if (!Number.isFinite(level)) {
        return {
            notify: false,
            nextState: { lastLevel: prev.lastLevel, notified: prev.notified },
        };
    }

    const isCharging = Boolean(battery.is_charging);
    if (isCharging || level > threshold + 5) {
        return {
            notify: false,
            nextState: { lastLevel: level, notified: false },
        };
    }

    const shouldNotify =
        !isCharging &&
        level <= threshold &&
        prev.lastLevel !== null &&
        prev.lastLevel > threshold &&
        !prev.notified;

    return {
        notify: shouldNotify,
        nextState: {
            lastLevel: level,
            notified: prev.notified || shouldNotify,
        },
    };
}
