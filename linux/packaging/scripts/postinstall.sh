#!/bin/sh
set -e

if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t /usr/share/icons/hicolor >/dev/null 2>&1 || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications >/dev/null 2>&1 || true
fi
if command -v systemctl >/dev/null 2>&1; then
    systemctl --global preset armada-daemon.service >/dev/null 2>&1 || true
    if [ -d /run/systemd/system ]; then
        for uid in $(systemctl list-units 'user@*' --state=running --no-legend --plain 2>/dev/null \
            | sed -n -r 's/^user@([0-9]+)\.service.*/\1/p'); do
            if [ "$uid" -lt 1000 ] || [ "$uid" -gt 60000 ]; then
                SYSTEMD_BUS_TIMEOUT=15s systemctl --user -M "${uid}@" daemon-reload >/dev/null 2>&1 || true
                SYSTEMD_BUS_TIMEOUT=15s systemctl --user -M "${uid}@" stop armada-daemon.service >/dev/null 2>&1 || true
            fi
        done
        for uid in $(systemctl list-units 'user@*' --state=running --no-legend --plain 2>/dev/null \
            | sed -n -r 's/^user@([0-9]+)\.service.*/\1/p'); do
            [ "$uid" -ge 1000 ] && [ "$uid" -le 60000 ] || continue
            SYSTEMD_BUS_TIMEOUT=15s systemctl --user -M "${uid}@" daemon-reload >/dev/null 2>&1 || true
            if SYSTEMD_BUS_TIMEOUT=15s systemctl --user -M "${uid}@" is-active --quiet armada-daemon.service 2>/dev/null; then
                SYSTEMD_BUS_TIMEOUT=15s systemctl --user -M "${uid}@" restart --no-block armada-daemon.service >/dev/null 2>&1 || true
            elif SYSTEMD_BUS_TIMEOUT=15s systemctl --user -M "${uid}@" is-enabled --quiet armada-daemon.service 2>/dev/null; then
                SYSTEMD_BUS_TIMEOUT=15s systemctl --user -M "${uid}@" start --no-block armada-daemon.service >/dev/null 2>&1 || true
            fi
        done
    fi
fi
if command -v firewall-cmd >/dev/null 2>&1 && firewall-cmd --state >/dev/null 2>&1; then
    firewall-cmd --reload >/dev/null 2>&1 || true
fi
