#!/bin/bash
set -euo pipefail

query="${1:-_tcp|100\.}"
device=$(QUERY="$query" adb devices -l | awk '
    BEGIN { q = tolower(ENVIRON["QUERY"]) }
    NR > 1 && $2 == "device" && tolower($0) ~ q { print $1 }
' | head -n 1)

if [[ -z "$device" ]]; then
    echo "No wireless device connected (query: $query)"
    echo ""
    echo "Connected devices:"
    adb devices -l
    echo ""
    echo "Run connect-adb galaxian (or connect-adb <device>) to connect first"
    exit 1
fi

echo "Installing to: $device"

(cd android && \
    ./gradlew assembleDebug && \
    adb -s "$device" install -r app/build/outputs/apk/debug/app-debug.apk)
