#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
UUID="armada@gammagamma.co"
LEGACY_UUID="armada-sms-reply@gammagamma.co"
SRC_DIR="${SCRIPT_DIR}/../gnome-extension/${UUID}"
DEST_DIR="${HOME}/.local/share/gnome-shell/extensions/${UUID}"
LEGACY_DEST_DIR="${HOME}/.local/share/gnome-shell/extensions/${LEGACY_UUID}"

if [[ ! -d "${SRC_DIR}" ]]; then
    echo "Error: Extension directory not found at ${SRC_DIR}" >&2
    exit 1
fi

if [[ -d "${LEGACY_DEST_DIR}" ]]; then
    if command -v gnome-extensions >/dev/null 2>&1; then
        gnome-extensions disable "${LEGACY_UUID}" >/dev/null 2>&1 || true
    fi
    rm -rf "${LEGACY_DEST_DIR}"
    echo "Removed legacy extension ${LEGACY_UUID}"
fi

mkdir -p "${DEST_DIR}"
rm -rf "${DEST_DIR}/shell" "${DEST_DIR}/icons" "${DEST_DIR}/schemas"
cp -f "${SRC_DIR}/metadata.json" "${SRC_DIR}/extension.js" "${SRC_DIR}/prefs.js" "${SRC_DIR}/stylesheet.css" "${DEST_DIR}/"
cp -r "${SRC_DIR}/shell" "${SRC_DIR}/icons" "${SRC_DIR}/schemas" "${DEST_DIR}/"

if ! command -v glib-compile-schemas >/dev/null 2>&1; then
    echo "Error: glib-compile-schemas is required to compile extension GSettings." >&2
    exit 1
fi
glib-compile-schemas "${DEST_DIR}/schemas"

SYM_ICON_SRC="${SCRIPT_DIR}/icons/hicolor/scalable/apps/com.gammagamma.armada.Desktop-symbolic.svg"
SYM_ICON_DEST_DIR="${HOME}/.local/share/icons/hicolor/scalable/apps"
if [[ -f "${SYM_ICON_SRC}" ]]; then
    mkdir -p "${SYM_ICON_DEST_DIR}"
    cp -f "${SYM_ICON_SRC}" "${SYM_ICON_DEST_DIR}/"
fi

NAUTILUS_SRC="${SCRIPT_DIR}/../nautilus-extension/nautilus-armada.py"
if [[ -f "${NAUTILUS_SRC}" ]] && { command -v nautilus >/dev/null 2>&1 || [[ -d /usr/lib64/nautilus ]] || [[ -d /usr/share/nautilus-python ]]; }; then
    NAUTILUS_DEST_DIR="${HOME}/.local/share/nautilus-python/extensions"
    mkdir -p "${NAUTILUS_DEST_DIR}"
    cp -f "${NAUTILUS_SRC}" "${NAUTILUS_DEST_DIR}/nautilus-armada.py"
    echo "Installed Nautilus extension to ${NAUTILUS_DEST_DIR}/nautilus-armada.py"
fi

echo "Installed ${UUID} to ${DEST_DIR}"
echo
if command -v gnome-extensions >/dev/null 2>&1; then
    echo "To enable on GNOME (after logging out and back in on Wayland if newly installed):"
    echo "  gnome-extensions enable ${UUID}"
    echo "To configure preferences:"
    echo "  gnome-extensions prefs ${UUID}"
fi
