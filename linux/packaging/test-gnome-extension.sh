#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
UUID="armada@gammagamma.co"
EXT_SRC="${REPO_ROOT}/linux/gnome-extension/${UUID}"
MOCK_DAEMON="${SCRIPT_DIR}/mock-armada-daemon.py"
REAL_DAEMON_BIN="${REPO_ROOT}/linux/target/debug/armada-daemon"

MODE="windowed"
USE_REAL_DAEMON=0
DEMO_SMS=0
SMOKE_SECONDS=0

usage() {
    cat <<'EOF'
Usage: test-gnome-extension.sh [OPTIONS]

Run and test the Armada GNOME Shell extension in an isolated dbus-run-session
without logging out of your desktop session or modifying ~/.config/dconf/user.

Modes:
  --windowed, --devkit   Launch an interactive windowed Wayland GNOME Shell
                         via `gnome-shell --devkit` (requires mutter-devkit).
  --headless             Run automated end-to-end tests in a headless virtual
                         monitor (`gnome-shell --headless --virtual-monitor`).

Options:
  --real-daemon          In --windowed mode, start linux/target/debug/armada-daemon
                         instead of mock-armada-daemon.py.
  --demo-sms             In --windowed mode with the mock daemon, emit a sample
                         SMS inline-reply notification 3s after startup.
  --smoke-seconds N      In --windowed mode, exit cleanly after N seconds once
                         the extension is verified ACTIVE (for automated checks).
  -h, --help             Show this help message.
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --headless)
            MODE="headless"
            shift
            ;;
        --windowed|--devkit)
            MODE="windowed"
            shift
            ;;
        --real-daemon)
            USE_REAL_DAEMON=1
            shift
            ;;
        --demo-sms)
            DEMO_SMS=1
            shift
            ;;
        --smoke-seconds)
            SMOKE_SECONDS="${2:-}"
            if [[ -z "${SMOKE_SECONDS}" || ! "${SMOKE_SECONDS}" =~ ^[0-9]+$ ]]; then
                echo "Error: --smoke-seconds requires a non-negative integer." >&2
                exit 2
            fi
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

if [[ ! -d "${EXT_SRC}" ]]; then
    echo "Error: Extension source not found at ${EXT_SRC}" >&2
    exit 1
fi

for cmd in gnome-shell gnome-extensions dbus-run-session glib-compile-schemas gdbus gsettings python3; do
    if ! command -v "${cmd}" >/dev/null 2>&1; then
        echo "Error: Required command '${cmd}' not found." >&2
        exit 1
    fi
done

if [[ "${MODE}" == "windowed" ]]; then
    if [[ -z "${WAYLAND_DISPLAY:-}" ]]; then
        echo "Error: WAYLAND_DISPLAY is not set; --windowed requires an active Wayland session." >&2
        exit 1
    fi
    if ! rpm -q mutter-devkit >/dev/null 2>&1 && [[ ! -x /usr/libexec/mutter-devkit ]] && ! command -v mutter-devkit >/dev/null 2>&1; then
        echo "Error: mutter-devkit is not installed (required for 'gnome-shell --devkit')." >&2
        echo "Install it on Fedora with:" >&2
        echo "  sudo dnf install -y mutter-devkit" >&2
        echo "Or run headless automated tests without mutter-devkit:" >&2
        echo "  $0 --headless" >&2
        exit 1
    fi
fi

if [[ "${USE_REAL_DAEMON}" -eq 1 && ! -x "${REAL_DAEMON_BIN}" ]]; then
    echo "Error: ${REAL_DAEMON_BIN} not found or not executable. Build first with ./build.sh" >&2
    exit 1
fi

WORK_DIR="$(mktemp -d /tmp/armada-gs-test.XXXXXX)"
cleanup() {
    rm -rf "${WORK_DIR}"
}
trap cleanup EXIT

EXT_DEST="${WORK_DIR}/data/gnome-shell/extensions/${UUID}"
mkdir -p "${EXT_DEST}" \
    "${WORK_DIR}/config" \
    "${WORK_DIR}/cache" \
    "${WORK_DIR}/state" \
    "${WORK_DIR}/data/icons/hicolor/scalable/apps"

cp -f "${EXT_SRC}/metadata.json" "${EXT_SRC}/extension.js" "${EXT_SRC}/prefs.js" "${EXT_SRC}/stylesheet.css" "${EXT_DEST}/"
cp -r "${EXT_SRC}/shell" "${EXT_SRC}/icons" "${EXT_SRC}/schemas" "${EXT_DEST}/"
glib-compile-schemas "${EXT_DEST}/schemas"

SYM_ICON="${REPO_ROOT}/linux/packaging/icons/hicolor/scalable/apps/com.gammagamma.armada.Desktop-symbolic.svg"
if [[ -f "${SYM_ICON}" ]]; then
    cp -f "${SYM_ICON}" "${WORK_DIR}/data/icons/hicolor/scalable/apps/"
fi

# Also copy compiled schemas path & inner script
INNER_SCRIPT="${WORK_DIR}/run-inner.sh"
cat > "${INNER_SCRIPT}" <<'INNER_EOF'
#!/usr/bin/env bash
set -euo pipefail

MODE="$1"
WORK_DIR="$2"
UUID="$3"
EXT_DEST="$4"
MOCK_DAEMON="$5"
REAL_DAEMON_BIN="$6"
USE_REAL_DAEMON="$7"
DEMO_SMS="$8"
SMOKE_SECONDS="$9"

SHELL_LOG="${WORK_DIR}/gnome-shell.log"
CALLS_LOG="${WORK_DIR}/daemon-calls.jsonl"
DAEMON_LOG="${WORK_DIR}/daemon.log"

GS_PID=0
DAEMON_PID=0

stop_children() {
    if [[ "${DAEMON_PID}" -gt 0 ]] && kill -0 "${DAEMON_PID}" 2>/dev/null; then
        kill "${DAEMON_PID}" 2>/dev/null || true
        wait "${DAEMON_PID}" 2>/dev/null || true
    fi
    if [[ "${GS_PID}" -gt 0 ]] && kill -0 "${GS_PID}" 2>/dev/null; then
        kill "${GS_PID}" 2>/dev/null || true
        wait "${GS_PID}" 2>/dev/null || true
    fi
}
trap stop_children EXIT

export GSETTINGS_SCHEMA_DIR="${EXT_DEST}/schemas"

# Start daemon first (or mock daemon) on this isolated session bus
if [[ "${USE_REAL_DAEMON}" -eq 1 ]]; then
    "${REAL_DAEMON_BIN}" --data-dir "${WORK_DIR}/armada-data" >"${DAEMON_LOG}" 2>&1 &
    DAEMON_PID=$!
else
    MOCK_ARGS=(--calls-log "${CALLS_LOG}")
    if [[ "${DEMO_SMS}" -eq 1 ]]; then
        MOCK_ARGS+=(--send-demo-sms)
    fi
    python3 "${MOCK_DAEMON}" "${MOCK_ARGS[@]}" >"${DAEMON_LOG}" 2>&1 &
    DAEMON_PID=$!
fi

for _ in $(seq 1 40); do
    if gdbus call --session --dest org.freedesktop.DBus \
        --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.GetNameOwner \
        com.gammagamma.armada.Daemon >/dev/null 2>&1; then
        break
    fi
    sleep 0.1
done

WAYLAND_SOCK="armada-gs-test-$$"
if [[ "${MODE}" == "headless" ]]; then
    unset DISPLAY || true
    unset WAYLAND_DISPLAY || true
    MUTTER_DEBUG_DUMMY_MODE_SPECS="1280x800" \
        gnome-shell --headless --virtual-monitor 1280x800 --no-x11 --wayland-display "${WAYLAND_SOCK}" \
        >"${SHELL_LOG}" 2>&1 &
    GS_PID=$!
else
    gnome-shell --devkit --wayland --no-x11 --wayland-display "${WAYLAND_SOCK}" \
        >"${SHELL_LOG}" 2>&1 &
    GS_PID=$!
fi

# Wait for GNOME Shell to come up on the isolated D-Bus
READY=0
for _ in $(seq 1 100); do
    if ! kill -0 "${GS_PID}" 2>/dev/null; then
        echo "Error: gnome-shell exited early!" >&2
        cat "${SHELL_LOG}" >&2
        exit 1
    fi
    if gdbus introspect --session --dest org.gnome.Shell --object-path /org/gnome/Shell >/dev/null 2>&1; then
        READY=1
        break
    fi
    sleep 0.2
done

if [[ "${READY}" -ne 1 ]]; then
    echo "Error: Timed out waiting for org.gnome.Shell on D-Bus" >&2
    cat "${SHELL_LOG}" >&2
    exit 1
fi

# Enable our extension inside the isolated session
gnome-extensions enable "${UUID}"
sleep 1

EXT_INFO="$(gnome-extensions info "${UUID}")"
echo "${EXT_INFO}"

if ! echo "${EXT_INFO}" | grep -q "State: ACTIVE"; then
    echo "Error: Extension ${UUID} did not reach State: ACTIVE" >&2
    cat "${SHELL_LOG}" >&2
    exit 1
fi

if [[ "${MODE}" == "windowed" ]]; then
    if [[ "${SMOKE_SECONDS}" -gt 0 ]]; then
        echo "Windowed devkit session active; running smoke check for ${SMOKE_SECONDS}s..."
        sleep "${SMOKE_SECONDS}"
        stop_children
        GS_PID=0
        DAEMON_PID=0
        if grep -E "JS ERROR|armada@gammagamma\.co|Gjs-CRITICAL|St-CRITICAL|Clutter-CRITICAL" "${SHELL_LOG}"; then
            echo "Error: Found JS/CRITICAL errors in GNOME Shell log!" >&2
            cat "${SHELL_LOG}" >&2
            exit 1
        fi
        echo "Windowed smoke check complete with zero extension errors."
        exit 0
    fi
    echo
    echo "Windowed Wayland GNOME Shell (--devkit) is running with ${UUID} ACTIVE."
    echo "Tips (run in another shell or close the window when finished):"
    echo "  Session bus address: ${DBUS_SESSION_BUS_ADDRESS}"
    echo "  Close the GNOME Shell DevKit window (or press Ctrl+C here) to stop."
    wait "${GS_PID}"
    exit 0
fi

# --- Headless automated integration assertions ---
echo "[1/6] Checking GnomeNotifier D-Bus ownership..."
gdbus call --session --dest org.freedesktop.DBus \
    --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.GetNameOwner \
    com.gammagamma.armada.GnomeNotifier >/dev/null

echo "[2/6] Checking initial daemon calls..."
sleep 0.5
python3 - <<PYEOF
import json, sys
with open("${CALLS_LOG}", "r", encoding="utf-8") as fh:
    entries = [json.loads(line) for line in fh if line.strip()]
calls = [entry["method"] for entry in entries]
required = [
    "com.gammagamma.armada.Daemon.ListDevices",
    "com.gammagamma.armada.Daemon.ListTransfers",
    "com.gammagamma.armada.Daemon.ListPendingPairRequests",
    "com.gammagamma.armada.Daemon.GetDownloadDir",
    "com.gammagamma.armada.Daemon.ListSmsConversations",
]
missing = [m for m in required if m not in calls]
if missing:
    print("Missing initial daemon calls:", missing, "Got:", calls, file=sys.stderr)
    sys.exit(1)
sms_devs = [
    entry["args"][0]
    for entry in entries
    if entry["method"] == "com.gammagamma.armada.Daemon.ListSmsConversations"
    and entry.get("args")
]
if "galaxy-s24-demo" not in sms_devs:
    print("Expected ListSmsConversations for galaxy-s24-demo, got:", sms_devs, file=sys.stderr)
    sys.exit(1)
if "galaxy-tab-s9-demo" in sms_devs:
    print("Unexpected ListSmsConversations for tablet without sms capability:", sms_devs, file=sys.stderr)
    sys.exit(1)
print("Initial daemon calls verified:", len(calls))
PYEOF

echo "[3/6] Triggering live daemon events & SMS notifications..."
REPORT="$(gdbus call --session \
    --dest com.gammagamma.armada.Daemon \
    --object-path /com/gammagamma/armada/Daemon \
    --method com.gammagamma.armada.MockTest.TriggerTestEvents)"
echo "TriggerTestEvents -> ${REPORT}"
python3 - <<PYEOF
import ast, json, re, sys
raw = """${REPORT}"""
# gdbus outputs e.g. ('{"ok": true, ...}',)
m = re.search(r"'(.*)'", raw, re.DOTALL)
if not m:
    print("Failed to parse gdbus output:", raw, file=sys.stderr)
    sys.exit(1)
data = json.loads(m.group(1).encode("utf-8").decode("unicode_escape") if "\\\\" in m.group(1) else m.group(1))
assert data.get("ok") is True, f"TriggerTestEvents failed: {data}"
assert data.get("sms_handled_1") is True, f"ShowSmsNotification #1 failed: {data}"
assert data.get("sms_handled_2") is True, f"ShowSmsNotification #2 failed: {data}"
assert data.get("copy_ok") is True, f"CopyToClipboard failed: {data}"
print("Live signals and GnomeNotifier assertions passed.")
PYEOF
sleep 0.5

echo "[4/6] Exercising live GSettings switches..."
gsettings set org.gnome.shell.extensions.armada show-panel-indicators true
sleep 0.4
gsettings set org.gnome.shell.extensions.armada show-offline-devices true
sleep 0.3
gsettings set org.gnome.shell.extensions.armada show-battery-percentage false
sleep 0.3
gsettings set org.gnome.shell.extensions.armada show-panel-indicators false
sleep 0.4
gsettings set org.gnome.shell.extensions.armada show-offline-devices false
gsettings set org.gnome.shell.extensions.armada show-battery-percentage true
sleep 0.3

echo "[5/6] Exercising disable -> re-enable lifecycle..."
gnome-extensions disable "${UUID}"
sleep 0.5
DISABLED_INFO="$(gnome-extensions info "${UUID}")"
if ! echo "${DISABLED_INFO}" | grep -q "State: INACTIVE"; then
    echo "Error: Expected INACTIVE after disable:" >&2
    echo "${DISABLED_INFO}" >&2
    exit 1
fi
if gdbus call --session --dest org.freedesktop.DBus \
    --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.GetNameOwner \
    com.gammagamma.armada.GnomeNotifier >/dev/null 2>&1; then
    echo "Error: GnomeNotifier bus name still owned after disable!" >&2
    exit 1
fi

gnome-extensions enable "${UUID}"
sleep 0.8
REENABLED_INFO="$(gnome-extensions info "${UUID}")"
if ! echo "${REENABLED_INFO}" | grep -q "State: ACTIVE"; then
    echo "Error: Expected ACTIVE after re-enable:" >&2
    echo "${REENABLED_INFO}" >&2
    exit 1
fi

echo "[6/6] Stopping headless GNOME Shell and checking logs..."
stop_children
GS_PID=0
DAEMON_PID=0

if grep -E "JS ERROR|armada@gammagamma\.co|Gjs-CRITICAL|St-CRITICAL|Clutter-CRITICAL" "${SHELL_LOG}"; then
    echo "Error: Found JS/CRITICAL errors in GNOME Shell log!" >&2
    cat "${SHELL_LOG}" >&2
    exit 1
fi

echo "Headless GNOME Shell integration test PASSED with zero extension errors."
INNER_EOF
chmod +x "${INNER_SCRIPT}"

export XDG_DATA_HOME="${WORK_DIR}/data"
export XDG_CONFIG_HOME="${WORK_DIR}/config"
export XDG_CACHE_HOME="${WORK_DIR}/cache"
export XDG_STATE_HOME="${WORK_DIR}/state"

dbus-run-session -- "${INNER_SCRIPT}" \
    "${MODE}" \
    "${WORK_DIR}" \
    "${UUID}" \
    "${EXT_DEST}" \
    "${MOCK_DAEMON}" \
    "${REAL_DAEMON_BIN}" \
    "${USE_REAL_DAEMON}" \
    "${DEMO_SMS}" \
    "${SMOKE_SECONDS}"
