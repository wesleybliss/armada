#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
UUID="armada-sms-reply@gammagamma.co"
SRC_DIR="${SCRIPT_DIR}/../gnome-extension/${UUID}"
DEST_DIR="${HOME}/.local/share/gnome-shell/extensions/${UUID}"

if [[ ! -d "${SRC_DIR}" ]]; then
    echo "Error: Extension directory not found at ${SRC_DIR}" >&2
    exit 1
fi

mkdir -p "${DEST_DIR}"
cp -f "${SRC_DIR}/metadata.json" "${SRC_DIR}/extension.js" "${SRC_DIR}/stylesheet.css" "${DEST_DIR}/"

echo "Installed ${UUID} to ${DEST_DIR}"
echo
if command -v gnome-extensions >/dev/null 2>&1; then
    echo "To enable on GNOME (after logging out and back in on Wayland if newly installed):"
    echo "  gnome-extensions enable ${UUID}"
fi
