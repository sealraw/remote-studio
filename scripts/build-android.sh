#!/usr/bin/env bash
# Builds the Rust core for Android ABIs and assembles the debug APK.
# Usage: scripts/build-android.sh [debug|release]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VARIANT="${1:-debug}"
ABIS="arm64-v8a x86_64"

: "${ANDROID_NDK_HOME:=$HOME/android-sdk/ndk/27.2.12479018}"
export ANDROID_NDK_HOME

echo "== cargo ndk ($ABIS, release core) =="
cd "$ROOT"
cargo ndk -t arm64-v8a -t x86_64 -o "$ROOT/apps/android/app/src/main/jniLibs" \
    build --release -p remote-studio-core

echo "== gradle assemble$VARIANT =="
cd "$ROOT/apps/android"
./gradlew "assemble${VARIANT^}"

echo "== artifact =="
ls -l app/build/outputs/apk/"$VARIANT"/
