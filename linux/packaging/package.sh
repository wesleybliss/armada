#!/usr/bin/env bash
# Builds Linux release packages from pre-built binaries in BIN_DIR.
#
#   linux/packaging/package.sh tar.gz zip deb rpm archlinux
#   linux/packaging/package.sh all
#
# Environment (all optional):
#   VERSION   default: [workspace.package].version from linux/Cargo.toml
#   ARCH      x86_64 or aarch64, default: host architecture
#   BIN_DIR   directory holding armada-daemon, armada-ui, armada-cli (default: linux/target/release)
#   OUT       output directory (default: dist)
#   NFPM      nfpm binary path when not on PATH
set -euo pipefail
cd "$(dirname "$0")/../.."

workspace_version() {
    awk '
        /^\[workspace\.package\]/ { in_sec=1; next }
        /^\[/ { in_sec=0 }
        in_sec && /^version[[:space:]]*=/ {
            gsub(/.*=[[:space:]]*"|".*/, "", $0)
            print $0
            exit
        }
    ' linux/Cargo.toml
}

VERSION=${VERSION:-$(workspace_version)}
[ -n "$VERSION" ] || { echo "could not read [workspace.package].version from linux/Cargo.toml" >&2; exit 1; }

ARCH=${ARCH:-$(uname -m)}
[ "$ARCH" = arm64 ] && ARCH=aarch64
BIN_DIR=${BIN_DIR:-linux/target/release}
OUT=${OUT:-dist}
NAME="Armada-$VERSION-linux-$ARCH"
GOARCH=$([ "$ARCH" = aarch64 ] && echo arm64 || echo amd64)
mkdir -p "$OUT"

for bin in armada-daemon armada-ui armada-cli; do
    [ -x "$BIN_DIR/$bin" ] || {
        echo "missing binary $BIN_DIR/$bin: run \`cd linux && cargo build --workspace --release\` first" >&2
        exit 1
    }
done

command -v glib-compile-schemas >/dev/null || {
    echo "glib-compile-schemas not found (required for GNOME Shell extension schemas)" >&2
    exit 1
}

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

EXT_STAGE="$STAGE/armada@gammagamma.co"
cp -a linux/gnome-extension/armada@gammagamma.co "$EXT_STAGE"
glib-compile-schemas "$EXT_STAGE/schemas"

METAINFO="$STAGE/com.gammagamma.armada.Desktop.metainfo.xml"
sed -e "s/@VERSION@/$VERSION/" -e "s/@DATE@/$(date -u +%F)/" \
    linux/packaging/com.gammagamma.armada.Desktop.metainfo.xml >"$METAINFO"

populate_portable_tree() {
    local stage="$1"
    rm -rf "$stage"
    mkdir -p \
        "$stage/bin" \
        "$stage/lib/systemd/user" \
        "$stage/lib/systemd/user-preset" \
        "$stage/lib/firewalld/services" \
        "$stage/share/applications" \
        "$stage/share/dbus-1/services" \
        "$stage/share/metainfo" \
        "$stage/share/icons" \
        "$stage/share/gnome-shell/extensions" \
        "$stage/share/nautilus-python/extensions"

    install -m755 "$BIN_DIR/armada-daemon" "$stage/bin/armada-daemon"
    install -m755 "$BIN_DIR/armada-ui" "$stage/bin/armada-ui"
    install -m755 "$BIN_DIR/armada-cli" "$stage/bin/armada-cli"

    install -m644 linux/packaging/systemd/armada-daemon.service "$stage/lib/systemd/user/armada-daemon.service"
    install -m644 linux/packaging/systemd/90-armada.preset "$stage/lib/systemd/user-preset/90-armada.preset"
    install -m644 linux/packaging/firewalld/armada.xml "$stage/lib/firewalld/services/armada.xml"
    install -m644 linux/packaging/com.gammagamma.armada.Desktop.desktop "$stage/share/applications/com.gammagamma.armada.Desktop.desktop"
    install -m644 linux/packaging/dbus/com.gammagamma.armada.Daemon.service "$stage/share/dbus-1/services/com.gammagamma.armada.Daemon.service"
    install -m644 "$METAINFO" "$stage/share/metainfo/com.gammagamma.armada.Desktop.metainfo.xml"
    cp -a linux/packaging/icons/hicolor "$stage/share/icons/hicolor"
    cp -a "$EXT_STAGE" "$stage/share/gnome-shell/extensions/armada@gammagamma.co"
    install -m644 linux/nautilus-extension/nautilus-armada.py "$stage/share/nautilus-python/extensions/nautilus-armada.py"
    [ -f README.md ] && install -m644 README.md "$stage/README.md"
}

do_tar_gz() {
    local stage="$OUT/$NAME"
    rm -f "$OUT/$NAME.tar.gz"
    populate_portable_tree "$stage"
    (cd "$OUT" && tar -czf "$NAME.tar.gz" "$NAME")
    rm -rf "$stage"
    echo "$OUT/$NAME.tar.gz"
}

do_zip() {
    command -v zip >/dev/null || {
        echo "zip not found" >&2
        exit 1
    }
    local stage="$OUT/$NAME"
    rm -f "$OUT/$NAME.zip"
    populate_portable_tree "$stage"
    (cd "$OUT" && zip -qr "$NAME.zip" "$NAME")
    rm -rf "$stage"
    echo "$OUT/$NAME.zip"
}

do_nfpm() {
    local nfpm=${NFPM:-nfpm}
    command -v "$nfpm" >/dev/null || {
        echo "nfpm not found: https://nfpm.goreleaser.com/install" >&2
        exit 1
    }
    VERSION="$VERSION" GOARCH="$GOARCH" BIN_DIR="$BIN_DIR" EXT_STAGE="$EXT_STAGE" METAINFO="$METAINFO" \
        "$nfpm" package -f linux/packaging/nfpm.yaml -p "$1" -t "$OUT"
}

[ $# -gt 0 ] || {
    sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
    exit 1
}

formats=()
for arg in "$@"; do
    if [ "$arg" = "all" ]; then
        formats+=(tar.gz zip deb rpm archlinux)
    else
        formats+=("$arg")
    fi
done

for fmt in "${formats[@]}"; do
    case "$fmt" in
        tar.gz) do_tar_gz ;;
        zip) do_zip ;;
        deb | rpm | archlinux) do_nfpm "$fmt" ;;
        *) echo "unknown format: $fmt" >&2; exit 1 ;;
    esac
done
