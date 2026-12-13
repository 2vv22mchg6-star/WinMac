#!/bin/bash
# Finder can run this independently on an existing WinMac installation.
set -euo pipefail
cd "$(dirname "$0")"
src=tools/macos/launcher
bundle=WinMac.app/Contents
work=target/launcher
mkdir -p "$bundle/MacOS" "$bundle/Resources" "$work/WinMac.iconset"
export CLANG_MODULE_CACHE_PATH="$PWD/target/launcher-cache"
swiftc -target arm64-apple-macosx15.0 -O "$src"/{Launch,Session,Style,SetupGuide,App}.swift -o "$work/WinMac"
swift "$src/Icon.swift" "$work/WinMac.iconset"
iconutil -c icns "$work/WinMac.iconset" -o "$bundle/Resources/WinMac.icns"
# Reflect changes to documented switches and script defaults on each build.
LC_ALL=C grep -Eoh 'WINMAC_[A-Z0-9_]+|WINEMSYNC' \
    tools/macos/{repro-native,play-main-mac,rays,rays-compute,winmac}.sh \
    tools/macos/sets/16gb.txt docs/{tuning,macos}.md winmac.example.toml |
    LC_ALL=C sort -u > "$bundle/Resources/switches.txt"
cp "$src/Info.plist" "$bundle/"
mv -f "$work/WinMac" "$bundle/MacOS/"
codesign --force --sign - WinMac.app
echo "Open WinMac.app next to setup.sh to play."
