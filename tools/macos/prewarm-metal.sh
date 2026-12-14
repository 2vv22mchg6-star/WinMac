#!/bin/bash
# Called with the final game environment and the Wine path of the shader pack.
set -eu -o pipefail
wine=$1
exe=$2
pack=$3
jobs=$4
log=$(mktemp "$PWD/target/prewarm.XXXXXXXX")
trap 'printf "\nWINMAC_END %s\n" "$?" >> "$log"' EXIT
echo "Shader preparation log: $log" >&2
if [ "${WINMAC_PREWARM_WINDOW:-1}" != 0 ]; then
    window="$PWD/target/prewarm-window"
    source_file=tools/macos/prewarm-window.swift
    if [ ! -x "$window" ] || [ "$source_file" -nt "$window" ]; then
        if swiftc -swift-version 5 "$source_file" -o "$window.$$"; then
            mv -f "$window.$$" "$window"
        else
            echo "Progress window unavailable. Continuing in the terminal." >&2
            window=
        fi
    fi
    if [ -n "$window" ]; then
        # A warm cache returns immediately. Avoid flashing a window on every start.
        ( sleep 1
          grep -q '^WINMAC_END ' "$log" || exec "$window" "$log" "$$"
        ) </dev/null >/dev/null 2>&1 &
    fi
fi
WINMAC_PREWARM="${WINMAC_PREWARM:-auto}" "$wine" "$exe" translate --cache --jobs "$jobs" "$pack" 2>&1 |
    tee -a "$log" >&2
grep -qx 'Shader cache already prepared' "$log" && exit 0
grep -Eq '^containers +[1-9][0-9]* in .*: ([1-9][0-9]* already cached|[0-9]+ already cached, [1-9][0-9]* translated)' "$log" ||
    { echo "No usable shader entries reported for $pack" >&2; exit 1; }
