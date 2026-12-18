#!/bin/sh
# Exercise the launcher's signature checks without running Wine or Cargo.
set -eu
root="$(cd "$(dirname "$0")/../../.." && pwd)"
fixture="$(mktemp -d "${TMPDIR:-/tmp}/winmac-signing.XXXXXX")"
trap 'rm -rf "$fixture"' EXIT
prefix="$fixture/target/wine-cx"
loader="$prefix/lib/wine/x86_64-unix"
mkdir -p "$fixture/tools/macos" "$fixture/bin" "$prefix/bin" "$loader" \
    "$prefix/lib/external/D3DMetal.framework"

# Keep the fixture's Cargo shim ahead of the system tools.
sed '/^export PATH=.*rustup\/bin:/d' "$root/tools/macos/winmac.sh" > "$fixture/tools/macos/winmac.sh"
printf '#!/bin/sh\nexit 0\n' > "$prefix/bin/wine"
touch "$loader/wine" "$loader/wine-preloader"
cat > "$fixture/bin/cargo" <<'CARGO'
#!/bin/sh
if [ "$1" = metadata ]; then
    printf '%s\n' '{"target_directory":"target"}'
fi
CARGO
cat > "$fixture/bin/codesign" <<'CODESIGN'
#!/bin/sh
case "$1" in
    --verify) test -f "$2.signed" ;;
    -f) touch "$4.signed"; printf '%s\n' "$4" >> "$SIGNING_LOG" ;;
    *) exit 1 ;;
esac
CODESIGN
chmod +x "$prefix/bin/wine" "$fixture/bin/cargo" "$fixture/bin/codesign"

launch() {
    WINE="$prefix/bin/wine" PATH="$fixture/bin:/usr/bin:/bin" \
        WINMAC_GPU= WINMAC_SET= SIGNING_LOG="$fixture/signing.log" \
        sh "$fixture/tools/macos/winmac.sh" --version
}

launch
test -f "$loader/wine-preloader.signed"
cp "$fixture/signing.log" "$fixture/first-launch.log"
launch
cmp "$fixture/first-launch.log" "$fixture/signing.log"

# Native ARM64 Wine fail-fast guards: never fall back silently to Rosetta when
# WINMAC_WINE_ARM64=1 is requested without an installed, validly signed wine.app.
mkdir -p "$fixture/empty-home"
cat > "$fixture/bin/file" <<'FILE'
#!/bin/sh
case "$*" in
    *wine-arm64*) printf '%s\n' 'Mach-O 64-bit executable arm64' ;;
    *) printf '%s\n' 'Mach-O 64-bit executable x86_64' ;;
esac
FILE
chmod +x "$fixture/bin/file"

# 1. WINMAC_WINE_ARM64=1 with only Rosetta wine-cx present must fail fast.
if err=$(HOME="$fixture/empty-home" PATH="$fixture/bin:/usr/bin:/bin" \
    WINE= WINMAC_WINE_ARM64=1 WINMAC_GPU= WINMAC_SET= \
    sh "$fixture/tools/macos/winmac.sh" --version 2>&1); then
    echo "expected failure when wine-arm64 is absent" >&2
    exit 1
fi
printf '%s\n' "$err" | grep -q 'native ARM64 Wine is not installed'

# 2. WINMAC_WINE_ARM64=1 with an x86-64 WINE override must fail fast.
if err=$(HOME="$fixture/empty-home" PATH="$fixture/bin:/usr/bin:/bin" \
    WINE="$prefix/bin/wine" WINMAC_WINE_ARM64=1 WINMAC_GPU= WINMAC_SET= \
    sh "$fixture/tools/macos/winmac.sh" --version 2>&1); then
    echo "expected failure when WINMAC_WINE_ARM64=1 points at x86-64 Wine" >&2
    exit 1
fi
printf '%s\n' "$err" | grep -q 'not an arm64 Wine binary'

# 3. wine-arm64 binary present without wine.app loader must fail fast.
arm64_prefix="$fixture/target/wine-arm64"
arm64_app="$arm64_prefix/lib/wine/aarch64-unix/wine.app"
mkdir -p "$arm64_prefix/bin" "$arm64_prefix/lib/external/D3DMetal.framework"
printf '#!/bin/sh\nexit 0\n' > "$arm64_prefix/bin/wine"
chmod +x "$arm64_prefix/bin/wine"
if err=$(HOME="$fixture/empty-home" PATH="$fixture/bin:/usr/bin:/bin" \
    WINE= WINMAC_WINE_ARM64=1 WINMAC_ARM64EC=0 WINMAC_GPU= WINMAC_SET= \
    sh "$fixture/tools/macos/winmac.sh" --version 2>&1); then
    echo "expected failure when ARM64 wine.app loader is missing" >&2
    exit 1
fi
printf '%s\n' "$err" | grep -q 'loader is missing'

# 4. Unsigned ARM64 wine.app must fail fast (and never ad-hoc re-sign).
mkdir -p "$arm64_app/Contents/MacOS"
printf '#!/bin/sh\nexit 0\n' > "$arm64_app/Contents/MacOS/wine"
chmod +x "$arm64_app/Contents/MacOS/wine"
if err=$(HOME="$fixture/empty-home" PATH="$fixture/bin:/usr/bin:/bin" \
    WINE= WINMAC_WINE_ARM64=1 WINMAC_ARM64EC=0 WINMAC_GPU= WINMAC_SET= \
    SIGNING_LOG="$fixture/arm64-signing.log" \
    sh "$fixture/tools/macos/winmac.sh" --version 2>&1); then
    echo "expected failure when ARM64 wine.app is unsigned" >&2
    exit 1
fi
printf '%s\n' "$err" | grep -q 'not validly signed'
test ! -f "$fixture/arm64-signing.log"

# 5. Validly signed ARM64 wine.app passes without ad-hoc re-signing.
touch "$arm64_app.signed"
HOME="$fixture/empty-home" PATH="$fixture/bin:/usr/bin:/bin" \
    WINE= WINMAC_WINE_ARM64=1 WINMAC_ARM64EC=0 WINMAC_GPU= WINMAC_SET= \
    SIGNING_LOG="$fixture/arm64-signing.log" \
    sh "$fixture/tools/macos/winmac.sh" --version
test ! -f "$fixture/arm64-signing.log"

printf '%s\n' 'Wine signing: preloader signed once and ARM64 Wine fails fast when missing or unsigned'
