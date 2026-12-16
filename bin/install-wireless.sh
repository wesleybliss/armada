#!/bin/bash

# Note: the cut delimiter is actually a tab here
query="${1:-_tcp|100\.}"
device=$(adb devices -l | grep -v "offline" | grep -iE "$query" | cut -d ' ' -f1)

if [[ -z "$device" ]]; then
    echo "No wireless device connected (query: $query)"
    echo "Result: $device"
    echo ""
    echo "Run connect-adb galaxian (or connect-adb <device>) to connect first"
    exit 1
fi

echo "Installing to: $device"

(cd android && \
    ./gradlew assembleDebug && \
    adb -s "$device" install -r app/build/outputs/apk/debug/app-debug.apk)
