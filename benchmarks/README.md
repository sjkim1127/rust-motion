# Benchmarks

Older measurement scripts and their raw results. None of them runs in CI. Current performance
tooling is the per-crate micro-benchmarks and the `gpu_profile` A/B of the **Benchmark** workflow.
Run timings on an otherwise idle machine; they are not assertions in ordinary tests.

## Spring kernel

From the repository root, with Node 24 and Rust installed:

```sh
python3 benchmarks/compare-spring.py --output benchmarks/spring-after.json
```

This builds the Rust example in release mode and imports the TypeScript from
`vendor/remotion-4.0.495/packages/core/src/spring`. It runs five fresh processes
per engine/workload, alternating engine order. The cold case evaluates 300
frames without warmup. Other cases warm 10,000 calls, then time 100,000 calls.
The timer excludes process startup, module loading, and compilation on both
sides. Checksums must agree within 1e-6 before a speedup is reported.

Workloads cover a repeated frame, sequential playback, an explicit duration,
fractional random seeks, settling measurements, and 32 interleaved physics
configurations. Remotion's advance, calculation, and measurement caches remain
active, including during timed loops. `spring-before.json` records the working
tree before this optimization; rerunning the current code produces the optimized
results, not that historical baseline.

The optimization evaluates the oscillator at the equivalent elapsed time in
constant time, preserving Remotion's 64ms step cap and final fractional step.
Settling durations use a 64-entry cache per thread, avoiding a global lock.
Numerical validation includes 810 vendored spring samples, 48 settling durations,
and 2,700 comparisons against iterative physics spanning damping regimes,
frame rates, and fractional steps, with a 1e-9 tolerance.

## Browser rendering

The browser scripts use the pinned npm packages under `benchmarks/remotion`:

```sh
npm ci --prefix benchmarks/remotion --ignore-scripts --no-audit --no-fund
```

### Three.js lifecycle smoke test

`scripts/three-render-worker.mjs` demonstrates the
framework-free `setup/render/dispose` contract. With the Studio Vite server
running, validate composition registration, persistent scene state, frame
rendering, and screenshot capture with:

```sh
node benchmarks/browser/three-lifecycle-smoke.mjs
```

The native 3D emission path can be measured independently of rasterization
and encoding with:

```sh
cargo run --locked --release -p rust-motion-composition --example mesh3d_bench
```

### Transport measurements

To measure the persistent Three.js/Chromium transport under the same 1280x720,
180-frame workload, start the Studio Vite app and run:

```sh
node benchmarks/browser/three-worker-bench.mjs
```

The current PNG scaling snapshots are recorded in
`browser-three-{1w,2w,4w}.json`: 3.000s / 3.000s / 1.500s for 1 / 2 / 4
workers, or approximately 60 / 60 / 120 FPS equivalent, on the local Apple
Silicon host. This is a transport result for the bundled `three_preview`
composition, not a Remotion speedup claim. The near-linear gain appears only
once four isolated Chromium pages are available; two workers are saturated by
the composition or host.

Set `WORKERS=2` or `WORKERS=4` to measure persistent Chromium worker scaling;
each worker owns an isolated page and receives a different frame in each batch.

For transport comparisons, set `RUST_MOTION_BROWSER_IMAGE_FORMAT=jpeg` and
optionally `RUST_MOTION_BROWSER_JPEG_QUALITY=90`. On the reference M4 Pro
Three.js scene, JPEG quality 90 measured about 2x the PNG throughput (roughly
60 FPS versus 30 FPS), but remains opt-in because it is lossy.

To keep encoded frame bytes out of the JSON/base64 channel, set
`RUST_MOTION_BROWSER_TRANSPORT=file`. The worker writes a process-scoped
temporary PNG/JPEG and the Rust backend removes it after decoding. This mode is
useful for local Tauri/CLI jobs; the default remains JSON/base64 for maximum
portability.

For raw WebGL/Canvas RGBA frames, set `RUST_MOTION_BROWSER_TRANSPORT=rgba_file`.
The worker writes tightly packed RGBA8 bytes to a process-scoped temporary file
and returns only its path, avoiding base64 expansion while preserving lossless
pixel transport. The Rust backend removes the file after reading it.

On the local macOS arm64 host, a repeated 1280x720 / 30-frame / 3-repeat
measurement produced the following browser-only baseline (median sample):

| transport | workers | median | equivalent FPS |
| --- | ---: | ---: | ---: |
| PNG/base64 | 1 | 500.19 ms | 59.98 |
| PNG/base64 | 2 | 499.74 ms | 60.03 |
| PNG/base64 | 4 | 296.42 ms | 101.21 |
| raw RGBA file | 1 | 2339.47 ms | 12.82 |
| raw RGBA file | 2 | 1261.47 ms | 23.78 |
| raw RGBA file | 4 | 773.86 ms | 38.77 |

These numbers measure Chromium transport/render behavior only; they are not a
Remotion end-to-end comparison and should be re-run after renderer changes.

For browser compositions that intentionally render transparency, set
`RUST_MOTION_BROWSER_TRANSPARENT=1`. This forwards Remotion's `omitBackground`
behavior to Playwright for PNG frames; JPEG transport remains opaque by
definition.

Both native and browser backends expose bounded frame-resource caches. Set
`RUST_MOTION_IMAGE_CACHE_BYTES` for decoded native images (default 256 MiB) and
`RUST_MOTION_FRAME_CACHE_BYTES` for browser-rendered RGBA frames (default 512
MiB). These limits are useful when a Tauri window, Dioxus preview, and export
job share one process or machine; invalid and non-positive values use the
default.

Set `OUTPUT=benchmarks/browser-result.json` to persist the raw Chromium worker
sample report. The worker marks headless pages so the Studio preview loop cannot
race an explicit frame request. Validate browser media seeking and timeline
visibility with:

```bash
node benchmarks/browser/media-sync-smoke.mjs
```

### WebCodecs contract smoke test

`node benchmarks/browser/webcodecs-contract-smoke.mjs` reads six input files from the directory
named by `RUST_MOTION_WEBCODECS_FIXTURES`. Rust Motion does not write these formats, so bring your
own, each about one second long:

| File | Content |
|---|---|
| `audio.m4a` | AAC, 48 kHz, mono |
| `vp9.webm` | VP9 video, 160x90, 24 fps |
| `vp8.webm` | VP8 video, 160x90, 24 fps |
| `av1.webm` | AV1 video, 160x90, 24 fps |
| `opus.webm` | Opus audio only, 48 kHz, mono |
| `vp9-opus.webm` | the VP9 video and Opus audio together |

## Memory profiling

```sh
cargo build --locked --release -p rust-motion-composition --example render_bench
# Peak RSS of a command and its whole process tree.
python3 benchmarks/profile_memory.py -o mem_result.json -- target/release/examples/render_bench target/test.mp4 4
```

## OrbStack/Linux container validation

The native Docker image must be built with the Linux multi-stage Dockerfile;
do not copy `target/release/rust-motion` from macOS or Windows into the image.

Build and run a functional Linux smoke test from the repository root:

```sh
docker build --platform linux/arm64 -f benchmarks/docker/Dockerfile.rust-motion -t rust-motion:latest .
sh benchmarks/docker/smoke.sh
```

The smoke test renders 16 native H.264 frames inside the container and checks
the resulting MP4 with `rust-motion probe`. Set `IMAGE`, `PLATFORM`, or `OUT_DIR` to
test another image, architecture, or output directory.
From the repository root, OrbStack or Docker can build and execute it with:

```sh
docker build -f benchmarks/docker/Dockerfile.rust-motion -t rust-motion:local .
docker run --rm rust-motion:local render --help
```

The builder compiles `rust-motion-cli` against musl inside Linux with the built-in codecs.
