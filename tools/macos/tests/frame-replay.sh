#!/bin/sh
set -eu
root=$(cd "$(dirname "$0")/../../.." && pwd)
tool="$root/tools/macos/frame-replay.sh"
work=$(mktemp -d "${TMPDIR:-/tmp}/winmac-frame.XXXXXX")
trap 'rm -rf "$work"' EXIT
cd "$work"
"$tool" single single.wmf1
"$tool" replay single.wmf1 2
"$tool" fixture pair.wmf1
"$tool" inspect pair.wmf1
"$tool" replay pair.wmf1 3 images
test -s images/real.png
test -s images/guard.png
if cmp -s images/real.png images/guard.png; then exit 1; fi
python3 - <<'PY'
from pathlib import Path
import plistlib

frame = plistlib.loads(Path("pair.wmf1").read_bytes())
assert len(frame["planes"]) == 5
assert frame["real"][0:4] == bytes((48, 24, 16, 255))
index = (450 * 1664 + 320) * 4
assert frame["guard"][index:index+4] == frame["real"][index:index+4]
assert frame["planes"]["middle"]["bytes"][index:index+3] == b"\x77" * 3
reference = bytearray(frame["real"])
reference[0] ^= 1
frame["real"] = bytes(reference)
Path("changed.wmf1").write_bytes(plistlib.dumps(frame, fmt=plistlib.FMT_BINARY))
frame["planes"]["motion"]["bytes"] = b""
Path("bad.wmf1").write_bytes(plistlib.dumps(frame, fmt=plistlib.FMT_BINARY))
PY
status=0
"$tool" replay changed.wmf1 1 > result || status=$?
test "$status" = 2
grep 'real .*changed_pixels=1 max_delta=1' result
if "$tool" inspect bad.wmf1; then exit 1; fi
if "$tool" fixture single.wmf1; then exit 1; fi
if "$tool" replay pair.wmf1 0; then exit 1; fi
if "$tool" replay single.wmf1 1 images; then exit 1; fi
"$tool" replay single.wmf1 1
for mode in lighting reflection motion depth-motion; do
    "$tool" "$mode" "$mode.wmf2"
    "$tool" inspect "$mode.wmf2"
    "$tool" replay "$mode.wmf2" 3 "$mode"
done
"$tool" compare lighting.wmf2 4 comparison
"$tool" profile lighting.wmf2 3 profile
WINMAC_REPLAY_WIDE_RAISE=1 "$tool" lighting wide.wmf2
"$tool" compare-raise lighting.wmf2 4 raise
"$tool" profile-raise wide.wmf2 4 raiseProfile
"$tool" replay wide.wmf2 2 wide
python3 - <<'PY'
import json
import plistlib
from pathlib import Path

def record(name):
    return plistlib.loads(Path(name + ".wmf2").read_bytes())

def report(name):
    return json.loads(Path(name, "report.json").read_text())

motion = record("motion")
depth = record("depth-motion")
assert depth["inputs"]["depth"]["source"] == 260
assert motion["inputs"]["depth"]["bytes"] == depth["inputs"]["depth"]["bytes"]
assert motion["outputs"] == depth["outputs"]
assert motion["inputs"]["motion"]["bytes"][:2] == b"\x00\x70"
assert motion["outputs"]["outMotion"]["bytes"][:2] == b"\x00\x00"
assert motion["outputs"]["outDepth"]["bytes"] == motion["inputs"]["depth"]["bytes"]
for name in ("lighting", "reflection"):
    frame = record(name)
    assert frame["inputs"]["light"]["bytes"] != frame["outputs"]["light"]["bytes"]
    assert report(name)["baseline_match"]
    assert Path(name, frame["kernel"] + "-light.bin").read_bytes() == frame["outputs"]["light"]["bytes"]
split = report("profile")
assert split["split"] and split["baseline_match"]
for stage in ("ambient_gather_fast", "ambient_raise_cached"):
    assert len(split["runs"][split["baseline"]][stage]["samples_ms"]) == 3
comparison = report("comparison")
assert set(comparison["runs"]) == {"ambient_gather_fast", "ambient_gather_simd"}
assert all(len(run["samples_ms"]) == 4 for run in comparison["runs"].values())
assert comparison["baseline_match"]
assert record("wide")["outputs"] == record("lighting")["outputs"]
assert record("wide")["dispatch"]["passes"][1]["groups"] == [52,10,1]
for folder, baseline in (("raise", "8x8"), ("raiseProfile", "16x48")):
    test = report(folder)
    assert test["baseline"] == baseline
    assert set(test["runs"]) == {"8x8", "16x48"}
    for variant, run in test["runs"].items():
        assert run["passes"][0] == record("lighting")["dispatch"]["passes"][0]
        assert run["passes"][1]["threads"] == ([8,8,1] if variant == "8x8" else [16,48,1])
        assert all(entry["changed"] == 0 for entry in run["diff"].values())
        assert len((run["ambient_raise_cached"] if test["split"] else run)["samples_ms"]) == 4
lighting = record("lighting")
for failure in ("constants", "dispatch", "length", "reference"):
    frame = record("lighting")
    if failure == "constants":
        frame["constants"] = bytes(116)
    if failure == "dispatch":
        frame["dispatch"]["passes"][0]["groups"][0] += 1
    if failure == "length":
        frame["inputs"]["cells"]["bytes"] = b""
    if failure == "reference":
        pixels = bytearray(lighting["outputs"]["light"]["bytes"])
        pixels[0] ^= 1
        frame["outputs"]["light"]["bytes"] = bytes(pixels)
    Path(failure + ".wmf2").write_bytes(plistlib.dumps(frame,fmt=plistlib.FMT_BINARY))
PY
for invalid in constants dispatch length; do
    if "$tool" inspect "$invalid.wmf2"; then exit 1; fi
done
if "$tool" compare motion.wmf2 1; then exit 1; fi
if "$tool" lighting lighting.wmf2; then exit 1; fi
status=0
"$tool" replay reference.wmf2 2 > result || status=$?
test "$status" = 2
grep 'light changed=1/386048' result
echo 'Frame replay checks passed'
