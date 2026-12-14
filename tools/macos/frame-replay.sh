#!/bin/sh
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
bridge="$root/tools/macos/metal-bridge.sh"
source_dir="$root/tools/metal/frame-replay"
binary="$root/target/frame-replay"
rebuild=0
for input in "$bridge" "$0" "$source_dir"/*.h "$source_dir/main.m" "$source_dir/lighting.metal"; do
    if [ ! -x "$binary" ] || [ "$input" -nt "$binary" ]; then
        rebuild=1
        break
    fi
done
if [ "$rebuild" = 1 ]; then
    mkdir -p "$root/target"
    work=$(mktemp -d "$root/target/replay.XXXXXX")
    trap 'rm -f "$work/bridge-source.h" "$work/tool"; rmdir "$work"' EXIT
    {
        sed -n '/^static NSString \*const PRESENT_SOURCE =/,/^    ".*";$/p
                /^static MTLViewport picture_viewport(/,/^}/p
                /^static void set_picture_viewport(/,/^}/p' "$bridge"
        sed -n '/^    static NSString \*const src =$/,/^    NSError \*err = nil;/{ /^    NSError/!p; }' "$bridge"
        printf '\nstatic NSString *const lightingSource = @""\n'
        sed 's/\\/\\\\/g; s/"/\\"/g; s/^/"/; s/$/\\n"/' "$source_dir/lighting.metal"
        printf ';\n'
    } > "$work/bridge-source.h"
    /usr/bin/clang -O2 -fobjc-arc -Wall -framework AppKit -framework Metal -I"$work" "$source_dir/main.m" -o "$work/tool"
    mv "$work/tool" "$binary"
    rm -f "$work/bridge-source.h"
    rmdir "$work"
    trap - EXIT
fi
if [ "${1:-}" = trace ]; then export MTL_CAPTURE_ENABLED=1; fi
exec "$binary" "$@"
