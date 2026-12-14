# Offline Metal replay

Use `tools/macos/frame-replay.sh` to generate a synthetic input, replay a
small set of Metal passes and compare the final output with the reference
stored in the file. The tool runs on macOS with the command line developer
tools and a Metal device. It builds `target/frame-replay` on first use.
It does not start Wine, a launcher or a game.

## Quick start

Run these commands from the checkout root. Use new paths outside the
checkout for fixtures, exported results and traces. Keep all captures local.

```sh
tool=tools/macos/frame-replay.sh
out=$(mktemp -d "${TMPDIR:-/tmp}/winmac-replay.XXXXXX")
"$tool" lighting "$out/light.wmf2"
"$tool" inspect "$out/light.wmf2"
"$tool" replay "$out/light.wmf2" 10 "$out/replay"
"$tool" compare-raise "$out/light.wmf2" 120 "$out/groups"
"$tool" profile-raise "$out/light.wmf2" 120 "$out/stages"
```

`inspect` checks metadata, dispatch descriptions and resource lengths
without creating a Metal device. The sample is a binary property list.
Use fixtures you generated locally. `replay` accepts 1 to 1,000 iterations
and defaults to 10. Omit the final directory to print results only.

## Fixtures

| Command | Format | Work covered |
| --- | --- | --- |
| `single` | V1 `.wmf1` | Present a single plane |
| `fixture` | V1 `.wmf1` | Present and check the frame generation guard |
| `lighting` | V2 `.wmf2` | Gather lighting and shade using cached depth |
| `reflection` | V2 `.wmf2` | Limit reflection history brightness with `ambient_hold` |
| `motion` | V2 `.wmf2` | Repair motion vectors with R32Float depth |
| `depth-motion` | V2 `.wmf2` | Reconstruct the depth plane of a depth/stencil texture for motion repair |

V1 exports PNGs. V2 exports raw output buffers and `report.json` with
the device, pass descriptions, GPU timing samples, median, P99 and final
output differences. `trace FILE NEW.gputrace` records a replay for Xcode
on devices supporting trace documents.

## Comparisons

- `compare` alternates the two lighting gather kernels. The recorded
  kernel determines success. Inspect the other kernel's differences in
  the report even when the command succeeds.
- `profile` times each V2 pass in a separate command buffer. Compare
  whole-chain times separately because submission boundaries differ.
- `compare-raise` keeps the gather kernel fixed and alternates 8×8 and
  16×48 shading groups. `profile-raise` measures the same pair by pass.
  Both variants must match. Set `WINMAC_REPLAY_WIDE_RAISE=1` when creating
  a lighting fixture to record 16×48 as its baseline.

V2 excludes one warm-up, alternates comparison order, and restores the
initial light texture before each iteration. It checks final outputs only.
Exit status 2 indicates a reference mismatch. Status 1 indicates an
input, device or execution error.

## Scope

Presentation and motion sources come from `tools/macos/metal-bridge.sh`.
The lighting fixture uses its own 96×54 grid and requires 32 SIMD lanes.
The wide variant also requires support for 768 threads in a 16×48 group.
These timings describe the fixture, not game FPS or the runtime's 160×90
lighting path. This tool does not load
[D3D12 replay](replay.md) directories.

## Capture one presentation frame

Rebuild the Metal bridge and set both variables in the launch environment.
Capture is off by default. Choose a positive frame number up to 4294967295
and an existing absolute directory outside the checkout.

```sh
export WINMAC_FRAME_DIR="$(mktemp -d)"
export WINMAC_FRAME_AT=120
```

After launching normally, wait for `frame saved` in the log. The writer
runs asynchronously and refuses to overwrite an existing file. Keep the
file local because it can contain rendered game content. Unset both
variables before the next launch to disable capture.

```sh
sample="$WINMAC_FRAME_DIR/frame-$WINMAC_FRAME_AT.wmf1"
tools/macos/frame-replay.sh inspect "$sample"
tools/macos/frame-replay.sh replay "$sample" 3
```

The V1 file includes the presented input and an offscreen reference
without overlays. If the interpolation guard ran without extra spatial
scaling, it also includes previous and intermediate colors, depth, motion
and a guard reference. Replay does not rerun MetalFX interpolation.
Unsupported textures and captures over the 256 MiB texture budget are
skipped. The extra copies and reference draws affect frame timing.

## Capture one motion snapshot

With MetalFX frame generation active on the rebuilt bridge, use a separate
launch to capture the depth and motion snapshot used for interpolation.
The feature is off by default. Set an existing absolute output directory
outside the checkout and a positive 32-bit frame number.

```sh
export WINMAC_FRAME_DIR="$(mktemp -d)"
export WINMAC_COMPUTE_AT=120
```

The presentation call for frame 119 opens the window for frame 120.
The first eligible snapshot in that window consumes the request. The
window follows presentation calls, so the number alone does not identify
a displayed image. If the pass never runs, no file is written.

Wait for `V2 saved` before reading the file. Existing files are preserved.
Keep captures local and unset `WINMAC_COMPUTE_AT` before the next launch.

```sh
sample="$WINMAC_FRAME_DIR/frame-$WINMAC_COMPUTE_AT-motion.wmf2"
tools/macos/frame-replay.sh inspect "$sample"
tools/macos/frame-replay.sh replay "$sample" 3
```

The V2 file contains the active input rectangle, snapshot constants,
dispatch dimensions and both output textures. Supported depth formats
are R32Float, Depth32Float and Depth32Float_Stencil8 (depth plane only).
Motion can be RG16Float, RG32Float or RGBA16Float. Both dimensions must
be at most 4096 and the area at most 4,194,304 pixels. Extra encoder
boundaries and GPU readbacks affect timing. Replay checks the snapshot
kernel only and does not run the MetalFX interpolator.

Run `tools/macos/tests/frame-replay.sh` on a compatible Mac with Python 3
to check fixture generation, replay, reference mismatches and invalid inputs.
