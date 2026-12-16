# Fission demo — rendered with Rust Motion

A 34.4-second product demo for [Fission](https://github.com/fission-systems/Fission),
rendered natively with Rust Motion from Rhai scripts (`fission_demo.rhai` plus
`bake_background.rhai`). Output: 1920×1080, 60 fps, H.264 High profile MP4
(~2.8 MB), no audio.

Rendering writes `fission_motion_1080p.mp4` to the repository root. Root `*.mp4` files are gitignored, so the rendered clip is not committed; only the scripts and small source assets live here.

## Storyboard (34.4 s, 2064 frames at 60 fps)

| Time | Scene |
| --- | --- |
| 0.0 – 4.2 s | **Intro** — the Fission mark draws in (traces, then pads), the wordmark, tagline and capability chips (ELF, PE, Mach-O, JSON contract, MCP server) land. |
| 4.2 – 8.6 s | **01 Load any binary** — `fission_cli list inventory`, typing the command and revealing the captured function table; `shipping_cost` is highlighted for the next scene. |
| 8.6 – 14.8 s | **02 Decompile to C** — `fission_cli decomp inventory --name shipping_cost --no-header`, token-coloured C, then the comparison source panel slides in. |
| 14.8 – 19.8 s | **03 A versioned JSON contract** — the long `--contract v1 … --json | jq …` pipeline wraps across two lines, then three takeaway cards appear. |
| 19.8 – 25.4 s | **04 Check it against the machine code** — `fission_cli verify … --tier ground-truth`, its `WARN` and verdict line, then the animated **Equivalent** badge (`tier ground-truth`, `checked 245`). |
| 25.4 – 30.0 s | **05 One engine, the whole workflow** — four capability cards: disassemble & decompile, emulate & fuzz, verified by execution, built for agents. |
| 30.0 – 34.4 s | **Outro** — Fission lockup, the Homebrew install command typed out, repo link and docs/studio links, plus a Rust Motion credit. |

A subtle animated backdrop (baked gradient, grid and radial glows plus drifting
dust), persistent footer and whole-clip progress bar run under every scene.

## Where the terminal text comes from

Nothing shown in the terminal panes is invented. The exact commands and
outputs are the real captures published in Fission's own demo folder
(`docs/assets/demo/remotion/public/captures/`, captured from Fission commit
`dd0c6f79…` on 2026-12-04), copied verbatim into [`captures/`](./captures):

- `1-list.cmd` / `.out`
- `2-decomp.cmd` / `.out`
- `3-json.cmd` / `.out`
- `4-verify.cmd` / `.out`
- `source-shipping_cost.c` (shown only as "source, for comparison")
- `PROVENANCE.txt`

The script only adds colour, token layout and animation. The `WARN` line from
`4-verify.out` wraps onto two visual lines because it is long; the words are
unchanged.

## Render

From this folder:

```bash
# 1. Background is baked once to background.png (also done by render.sh if missing).
rust-motion render --script bake_background.rhai \
  --width 1920 --height 1080 --fps 60 --duration 1 \
  --frame-start 0 --frame-end 0 --codec png --output background.png

# 2. Fast path: GPU rasterizer + hardware VideoToolbox encoder.
rust-motion render --script fission_demo.rhai \
  --width 1920 --height 1080 --fps 60 --duration 2064 \
  --codec h264 --crf 18 --preset fast \
  --backend gpu --hw-accel videotoolbox \
  --output ../../fission_motion_1080p.mp4
```

Or use the helper (bakes `background.png` automatically and accepts env
overrides for other hosts):

```bash
./render.sh /path/to/rust-motion [output.mp4]

# Reference CPU rasterizer on a host without VideoToolbox / Metal:
RUST_MOTION_BACKEND=native RUST_MOTION_HW_ACCEL=disabled ./render.sh /path/to/rust-motion
```

Everything is drawn directly in world-space coordinates (no nested transform
groups) so the script stays within the Rhai runtime's per-frame operation
budget.

## Profiling notes — how this got ~4× faster

Measured with the Rust Motion CLI v1.3.0 binary on an Apple M4 Pro (shared
machine; wall times vary a few seconds with other work running). The same
2064-frame 1080p60 clip:

| Setup | Wall time | Render elapsed | Encoded fps |
| --- | ---: | ---: | ---: |
| First render: default native CPU encoder (`fast`, crf 18) | 39.6 s | 37.6 s | 54.9 |
| `--hw-accel videotoolbox` (CPU rasterizer, before scene work) | 19.8 s | 17.6 s | 117.4 |
| `--backend gpu --hw-accel videotoolbox` (before scene work) | 15.8 s | 13.7 s | 151.1 |
| GPU profile run before scene work (`--profile`) | 15.1 s | 14.9 s | 160.7 |
| After background bake (GPU profile run) | 10.2 s | 10.0 s | 242.6 |
| Final optimized script + GPU + VideoToolbox | ~9.4 – 12.5 s* | 9.0 – 9.6 s | ~240 |

\* 9.39 s / 9.47 s in back-to-back runs at moderate load; 12.5 s in the final
recording while the shared machine was at load average ~74. The encoder stage,
not scene work, now dominates.

What changed, guided by `--profile --json` and timing runs:

1. **Bake the static backdrop.** The original `paint_bg` drew ~90 large
   translucent discs (36 + 36 + 20 stacked radial glows) plus a 64 px grid on
   every frame. That made GPU hardware execution average **8.33 ms/frame**
   (17.2 s total) — pure fill-rate overdraw. `bake_background.rhai` now renders
   gradient + grid + glows once to `background.png`; the demo blits it 1:1
   through the image cache (2063 hits / 1 miss) and only draws 24 dust motes
   per frame. GPU execution dropped to **2.13 ms/frame** (4.4 s total).
2. **Cut per-frame script evaluation from 0.71 ms to 0.36 ms mean.**
   - C lines are pre-tokenised into `[column, colour, text]` runs instead of
     re-scanning characters and building strings every frame.
   - No `measure_text` calls remain per frame: monospace widths are arithmetic
     (`len × 0.6 × size`) and the few Inter widths are stored constants.
   - Dust particle positions, speeds and phases are a literal table instead of
     five `random()` calls per particle per frame.
   - The mark trace uses 3 gradient pieces per segment instead of 5, the intro
     trace line 31 segments instead of 124, and each window has one halo ring
     instead of three glow rings plus four full-window drop-shadow rects.
   - This also cut the CLI's hidden pre-render audio pre-pass (below) from
     1.66 s to 0.86 s, because it evaluates the script for all 2064 frames.
3. **Use the hardware paths explicitly.** `--hw-accel auto` picked the native
   CPU encoder on this machine; `--hw-accel videotoolbox` alone was ~2× faster
   and `--backend gpu --hw-accel videotoolbox` fastest. `--preset ultrafast`,
   `--concurrency 1…14`, native-encoder `ultrafast`, auto CPU encoding and
   H.265/HEVC were all slower or unchanged. `--backend metal` is not compiled
   into the prebuilt binary (requires a `--features metal` build).

Where the remaining time goes (final GPU profile, 2064 frames):

| Stage | Mean / frame | Total | Note |
| --- | ---: | ---: | --- |
| Video Encode / Pipe Write (VideoToolbox) | ~3.0 ms | ~6.1 – 6.6 s | Now the bottleneck |
| GPU Hardware Exec | 2.13 ms | 4.38 s | Floor is ~1.5 ms/frame even for a 2-node scene |
| Scene Evaluation (Rhai, workers) | 0.36 ms | 0.73 s | ~100× under the 100k-ops budget |
| Compile & Command Encode | 0.40 ms | 0.82 s | |
| Hidden audio pre-pass before "Starting render" | — | 0.86 s | See below |

Upstream opportunities spotted while profiling the Rust Motion CLI itself:

- For Rhai video renders the CLI calls `collect_scene_audio_tracks`
  (`crates/cli/src/audio.rs`), which evaluates the script for **every frame**
  before rendering because a prepared Rhai composition does not declare its
  audio tracks. A script without `audio(...)` nodes pays this pre-pass for
  nothing (1.66 s originally, 0.86 s now). Skipping the pass when the script
  declares no audio, or letting the runtime report known tracks, would remove
  it entirely.
- A `--features metal` build (Metal compute + zero-copy IOSurface VideoToolbox
  pipe) is the next untested path on Apple Silicon; the prebuilt binary only
  offers `native` and `gpu`.

## Fonts

`fonts/` contains Inter (400, 800) and JetBrains Mono (400, 700), downloaded
from Google Fonts, both under the SIL Open Font License 1.1 — see
[`fonts/README.md`](./fonts/README.md).
