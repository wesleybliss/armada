#!/bin/sh
set -e

case "${1:-}" in
    [1-9]|[1-9][0-9]|upgrade|failed-upgrade|deconfigure)
        exit 0
        ;;
esac

if command -v systemctl >/dev/null 2>&1; then
    systemctl --global disable armada-daemon.service >/dev/null 2>&1 || true
    if [ -d /run/systemd/system ]; then
        for uid in $(systemctl list-units 'user@*' --state=running --no-legend --plain 2>/dev/null \
            | sed -n -r 's/^user@([0-9]+)\.service.*/\1/p'); do
            [ "$uid" -ge 1000 ] && [ "$uid" -le 60000 ] || continue
            SYSTEMD_BUS_TIMEOUT=15s systemctl --user -M "${uid}@" stop --no-block armada-daemon.service >/dev/null 2>&1 || true
        done
    fi
fi
