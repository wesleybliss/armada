#!/bin/bash

echo "Building debug APK"

(cd android && \
    ./gradlew assembleDebug && \
    echo "android/app/build/outputs/apk/debug" && \
    echo "android/app/build/outputs/apk/debug/app-debug.apk")
