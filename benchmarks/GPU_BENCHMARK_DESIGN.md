# GPU vs CPU Rendering Benchmark Design

This document defines how Rust Motion measures the WGPU GPU backend against the
TinySkia CPU reference, and what an artifact must prove before a performance
number is quoted. The prototype implementation is the
`rust-motion-rasterizer` example `gpu_profile` together with
`benchmarks/check_gpu_bench.py`.

The benchmark answers two separate questions:

1. **Coverage and correctness** — did the scene really take the GPU path we think
   it did, and does it produce the same picture as the CPU reference?
2. **Performance** — how fast is that verified path compared with the CPU
   backend on the same machine, with the same inputs?

A speedup is only meaningful when question 1 passes. The benchmark therefore
treats correctness and coverage as hard gates and performance as a statistical
verdict.

## Goals and non-goals

Goals:

- Exercise every supported GPU path and every fallback category that can be
  reached cheaply, not just the fastest primitive scene.
- Make the GPU path self-describing: GPU frames, whole-frame CPU fallbacks by
  category, bounded CPU islands, upload/readback bytes and GPU execution time
  are recorded per run.
- Compare like with like: same scene builder, frame indices, resolution,
  process, input assets, cold/warm distinction and alternating run order.
- Fail loudly when a scene silently falls back, changes output or stops
  matching its expected path.
- Produce a stable JSON artifact with provenance, raw samples and enough
  statistics to recompute the verdict independently.
- Keep the smoke path runnable on software adapters (lavapipe, WARP) in CI,
  while preventing those runs from being mistaken for hardware results.

Non-goals:

- Video encoding, audio, container muxing, startup-to-first-frame for a CLI
  process, or end-to-end CLI throughput. The benchmark renders frames into host
  memory and drops them.
- Cross-machine absolute time comparisons. Ratios are only meaningful within
  one artifact produced on one machine.
- A timing gate on shared GitHub-hosted runners. CI runs a short smoke pass that
  checks the benchmark and its gates work; it does not assert a speedup.
- Measuring hardware utilization. That needs vendor tooling; the artifact
  reports `hardware_utilization: null` and exposes GPU coverage, timestamp
  execution time and data movement instead.

## Workload matrix

Every case is a cross product of a scene and a resolution (`720p`, `1080p`,
`4k`, or an explicit `WxH`). The corpus is chosen so each expected path is
represented and each fallback category has a dedicated witness.

### Expected paths

| `expected_path` | Meaning | Strict GPU mode |
| --- | --- | --- |
| `gpu_only` | Every frame renders on the GPU, with no whole-frame fallback and no bounded CPU island. | Frame must render. |
| `gpu_with_island` | Every frame renders on the GPU wrapper, but includes at least one bounded CPU island. | Refused, naming `cpu_island`. |
| `cpu_fallback_offscreen_composite` | Every frame uses the whole-frame CPU fallback for offscreen compositing. | Refused, naming `offscreen_composite`. |
| `cpu_fallback_unsupported_content` | Every frame uses the whole-frame CPU fallback for unsupported nodes/effects. | Refused, naming `unsupported_content`. |

`texture_limit` is a real fallback category, but exercising it requires a frame
larger than the adapter's maximum texture dimension (often 16384 px on a side).
That allocation is too large for a repeated benchmark, so it is covered by
backend unit tests instead of the performance corpus.

### Scene corpus

| Scene | What it exercises | Expected path |
| --- | --- | --- |
| `vector_grid` | 350 rounded, stroked rectangles; high-instance 2D fill/stroke throughput. | `gpu_only` |
| `gradients_paths` | Linear and radial gradients plus 24 curved SVG paths (mesh path rasterization). | `gpu_only` |
| `blend_basic` | Multiply, Screen, Darken and Lighten layers, including the destination-read path for Darken/Lighten. | `gpu_only` |
| `text_80` | 80 text nodes through the glyph atlas, with changing content per frame. | `gpu_only` |
| `media_images` | 12 scaled image draws from one PNG through the GPU texture cache. | `gpu_only` |
| `overlap_image_layer` | Trailing translucent layer with two overlapping images, lowered to a three-pass offscreen composite. | `gpu_only` |
| `vfx_blur_layer` | Layer with a separable GPU compute blur. | `gpu_only` |
| `vfx_hue_rotate` | Layer with a GPU color-matrix effect. | `gpu_only` |
| `vfx_vignette` | Layer with a GPU vignette filter. | `gpu_only` |
| `mixed_noise_island` | Fractal noise as a bounded CPU island inside a GPU frame; exercises upload of island pixels and compositing. | `gpu_with_island` |
| `mixed_unsharp` | Unsharp-mask layer, a whole-frame CPU fallback for unsupported content. | `cpu_fallback_unsupported_content` |
| `fallback_offscreen_layer` | Non-trailing translucent overlapping image layer, a whole-frame CPU fallback for offscreen compositing. | `cpu_fallback_offscreen_composite` |

The last two scenes are expected to be no faster (or slower) on GPUs than the
native backend. They are included as coverage witnesses and to show when
`--backend native` is the better choice, not to advertise GPU speed.

## Measurement protocol

### Build and environment

Run a release build with the `gpu` feature. The artifact records the git
commit (and dirty flag), crate version, build profile, enabled features, OS,
architecture, CPU thread count and the WGPU adapter (name, backend, device type,
driver and software-adapter flag).

A software adapter is allowed for correctness/coverage checks and CI smoke runs,
but its performance numbers are not hardware claims. The validator rejects such
an artifact for a hardware claim, and the example prints a warning.

### Cold and warm runs

For each case:

1. **Cold CPU**: a fresh `TinySkiaBackend` renders the whole frame range once.
2. **Cold GPU**: a fresh `WgpuBackend` is created with profiling enabled.
   Device/context/pipeline initialization is timed separately as `init_ms`; the
   first frame range then includes any lazy pipeline and cache warmup.
3. **Warm pairs**: `--runs` pairs on the same backends (default 5). Each pair
   renders the same frames with both backends, alternating which backend goes
   first (`order_in_pair` 0/1). Every warm run is a new frame range, not a
   cached frame lookup.

The cold runs are excluded from the speedup summary. They exist to expose
startup cost and to check the expected path on a clean backend.

### Timing boundaries and fairness

- **Scene construction** is inside the timed region on both sides, using the
  same scene builder and frame index.
- **GPU path**: `WgpuBackend::render_stream`, the path used by
  `--backend gpu`, with a no-op sink. Every frame is read back to host memory
  and dropped; upload, readback bytes and GPU timestamp execution time are
  reported in the profile.
- **CPU path**: `TinySkiaBackend::new()` (system font loaded, matching the GPU
  default font) with `render_frame` for frames dispatched across all available
  cores, matching `--backend native`'s frame-parallelism. `TinySkiaBackend::headless()`
  is deliberately not used because it renders text with placeholder blocks.
- **Video encoding** is excluded on both sides.
- **Fallback frames** on the GPU path render on CPU worker threads, matching
  the real streaming backend, so a fallback scene's GPU number reflects the
  actual mixed path rather than a single-threaded fallback.
- `frame_times` for GPU is per-frame streaming latency; for CPU it is the
  per-frame worker service time, which is not wall-clock latency when frames
  run in parallel. Throughput (`wall_ms`, `fps`) is the primary timing metric.
- Run on an otherwise idle machine, in release mode, and keep the same frame
  count and resolution for both engines.

Known limitation of the prototype: both backends run in one process, so peak
RSS cannot be attributed per backend and allocator state is shared. Process
isolation and peak-RSS measurement are follow-up work; the current design keeps
the shared process so alternating pairs see identical process state.

### Defaults

- `--frames 30` per run
- `--runs 5` warm pairs
- `--resolutions 720p,1080p,4k`
- all scenes in `SCENES`

CI smoke runs use `--resolutions 720p --frames 3 --runs 2` and are expected to
produce an `inconclusive` performance verdict while still passing all gates.

## Metrics and artifact schema

The artifact schema is `rust-motion.gpu-bench/2`.

Top level:

- `metadata`: provenance, adapter, protocol description, frame-time scope and
  the explicit list of what is not measured.
- `all_gates_passed`: conjunction of every case's `gates.passed`.
- `cases[]`: scene, description, `expected_path`, resolution, dimensions,
  `runs[]`, `summary`, `gates`.

Per run:

- `backend` (`cpu` or `wgpu`), `phase` (`cold` or `warm`), `run` index,
  `order_in_pair`, `frames`, `wall_ms`, `fps`, `frame_times` (min/p50/p95/max/mean).
- `init_ms` on the cold GPU run.
- For GPU runs, `gpu`: `gpu_frames`, `cpu_fallback_frames`,
  `gpu_frame_coverage`, `fallback` breakdown (`texture_limit`,
  `offscreen_composite`, `unsupported_content`), last fallback reason, CPU
  island frames/pixels/upload bytes, upload/readback bytes, GPU execution p50
  and the full per-stage `profile`.

Per case summary:

- `cpu_warm_fps` and `gpu_warm_fps`: min/median/max over warm runs.
- `median_speedup`: median GPU FPS / median CPU FPS.
- `paired_speedups`: per-pair GPU FPS / CPU FPS, paired by `run` index.
- `median_paired_speedup` and `speedup_geomean` (geometric mean of paired
  ratios).
- `speedup_ci95`: two-sided 95% Student-t interval on the paired log speedup,
  `[low, high]`, when there are at least two pairs.
- `gpu_frame_coverage`: warm GPU frames divided by warm GPU + fallback frames.
- `cpu_island_pixel_share`: bounded CPU-island pixels divided by all pixels
  processed by warm GPU runs, showing how much of the frame was rasterized on
  the CPU inside a GPU frame.
- `verdict`: `gpu_faster`, `cpu_faster` or `inconclusive` under the rule below.

### Performance verdict rule

A verdict requires at least five warm pairs. Using the 95% confidence interval
on the geometric mean of paired speedups:

- `gpu_faster` only when the lower bound is above `1.05`;
- `cpu_faster` only when the upper bound is below `1 / 1.05`;
- otherwise `inconclusive`.

The paired design cancels slow drift that affects both backends in the same
pair, and alternation cancels order bias. Reporting the interval makes it
visible when variance is too high to claim a winner even if the point estimate
looks large.

## Hard gates

Every case carries a `gates` object. A run writes the artifact and then exits
non-zero if any gate fails.

1. **Coverage gate**: every cold and warm GPU run must match the scene's
   expected path:
   - `gpu_only`: all frames are GPU frames, zero fallback frames, zero fallback
     counts in every category and zero CPU island frames;
   - `gpu_with_island`: all frames are GPU frames, zero fallback frames and at
     least one CPU island frame;
   - CPU fallback: zero GPU frames, all frames are fallback frames, and the
     expected fallback category accounts for all of them.
2. **Parity gate**: frames `0`, `frames / 2` and `frames - 1` are rendered on
   both the CPU reference and the GPU backend with `render_frame`. Each scene
   uses the same conformance-style tolerance model as the renderer conformance
   suite: a limit on the mean absolute per-channel difference and a limit on the
   share of outlier pixels (a pixel whose worst channel differs by more than
   `outlier_above`). Profiles are:

   | Profile | Mean ≤ | Outlier above | Outlier fraction ≤ | Used for |
   | --- | ---: | ---: | ---: | --- |
   | `PARITY_EXACT` | 0.5 | 2 | 0.00 | Whole-frame CPU fallbacks and integer-aligned output |
   | `PARITY_EDGES` | 1.0 | 32 | 0.02 | Curved paths, gradients and strokes |
   | `PARITY_COLOR` | 1.5 | 8 | 0.03 | Per-pixel color math and gradients |
   | `PARITY_SAMPLING` | 2.0 | 32 | 0.03 | Image sampling and blur kernels |
   | `PARITY_COMPLEX_EDGES` | 4.0 | 32 | 0.07 | 350 translucent stroked rects |
   | `PARITY_COMPLEX_COLOR` | 3.0 | 32 | 0.10 | Large overlapping blend layers |
   | `PARITY_COMPLEX_SAMPLING` | 4.0 | 32 | 0.09 | Dense scaled textures and CPU-island composites |
   | `PARITY_COMPLEX_TEXT` | 8.0 | 32 | 0.08 | 80 subpixel-scaled text nodes |

   The tolerance, its rationale, and each frame's mean, maximum channel
   difference and outlier fraction are recorded in the artifact. The validator
   caps tolerances at the conformance profiles so a scene cannot be widened
   arbitrarily. A missing text layer or shifted content shows up as a far
   higher mean difference and outlier fraction than antialiasing differences.
3. **Strict GPU gate**: one frame is rendered on a strict-mode backend. Scenes
   expected to be fully GPU-rendered must succeed; scenes with CPU islands or
   fallbacks must fail with an error naming the expected category or
   `cpu_island`. This proves the coverage counters and strict mode agree.
4. **Structural validator** (`benchmarks/check_gpu_bench.py`): checks schema,
   provenance fields, run layout (cold + alternating warm pairs), frame counts,
   FPS arithmetic, gate presence and recomputes the summary statistics and
   verdict from raw runs.

For a quoteable hardware claim, the validator is run with
`--require-hardware`: the adapter must not be software, the build must be
release, and there must be at least five warm pairs. Quoted figures should also
come from a clean commit and an idle machine.

## Running and validating

Short smoke run:

```sh
cargo run --release -p rust-motion-rasterizer --features gpu --example gpu_profile -- \
    --resolutions 720p --frames 3 --runs 2 --out target/gpu-bench-smoke.json
python3 benchmarks/check_gpu_bench.py target/gpu-bench-smoke.json
```

Full hardware run:

```sh
cargo run --release -p rust-motion-rasterizer --features gpu --example gpu_profile -- \
    --resolutions 720p,1080p,4k --frames 30 --runs 5 --out target/gpu-bench.json
python3 benchmarks/check_gpu_bench.py target/gpu-bench.json --require-hardware
```

The example prints one line per case and exits non-zero if correctness or
coverage gates fail. The Python validator is independent of the Rust summary
code and can be run in CI or on downloaded artifacts.

## Follow-up work

- Run each backend in its own child process for peak RSS and clean allocator
  state, while keeping the paired schedule.
- Add optional video decode/encode cases and media-source variation.
- Add a baseline/regression mode that compares two hardware-matched artifacts
  with a configurable tolerance, rather than comparing across machines.
- Extend the corpus with additional GPU filter/blend combinations and a larger
  CPU-island area sweep once the core matrix is stable.
