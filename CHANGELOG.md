# Changelog

## Unreleased

### Breaking changes

- **Removed the TypeScript SDK**: the `rust-motion-ts` crate and the `@rust-motion/remotion` npm package are removed. It reimplemented a small subset of Remotion helpers and only rendered compositions in the native Rust registry; TypeScript components were never evaluated. Existing Remotion projects should use the optional compatibility bridge below, or port to native Rust/Rhai/Python (see `rust-motion migrate` and the [compatibility matrix](docs/specifications/compatibility-matrix.md)). See ADR 0003.
- **New `VideoCodec::Lossless` variant**: `rust_motion_rasterizer::VideoCodec` and `rust_motion_cli::RenderCodec` gain a `Lossless` variant for the RMLC output below. Code that matches these enums exhaustively needs a new arm.

### Added

- **GPU `AnimatedStroke` lowering, NV12 VideoToolbox preference, CLI Metal zero-copy routing, and Colab T4 benchmark docs**:
  - `WgpuBackend` now compiles `SceneNode::AnimatedStroke` into a tight cached RGBA patch (`DrawCommand::AnimatedStroke`, deterministic FNV-1a key covering stroke data, progress, and color override) and classifies it under `CapabilityFlags::RASTER_2D_IMAGE` instead of falling back whole-frame to the CPU.
  - `NativeVideoEncoder`'s `try_acquire_hardware_pixel_buffer` now prefers even-dimension `IOSurface`-backed `NV12` (`420v`) buffers over `BGRA8` so Metal converts RGBA→NV12 on the GPU before VideoToolbox encoding.
  - `rust-motion render --backend gpu --hw-accel videotoolbox` on macOS builds with `--features metal` now routes non-strict H.264/HEVC native video encodes directly through `MetalComputeExecutor` zero-copy without initializing `WgpuBackend`.
  - Documented Google Colab NVIDIA Tesla T4 Vulkan ICD setup (`libEGL_nvidia.so.0`), conformance/parity results, `RMPC` `PipelineCache` cold-start measurements (`2.55×–7.00×` faster first frame), and paired throughput in `docs/performance/benchmarks.md`.
- **GPU `VectorShape` lowering and `overdraw_stress` benchmark scene**: `WgpuBackend` now tessellates non-inverted, `NonZero` fill-rule `SceneNode::VectorShape` nodes composed of `Combine`/`Join` subpaths directly into GPU meshes (`CapabilityFlags::RASTER_2D_MESH`, zero CPU fallback), keeping boolean-op, inverted, and even-odd vector shapes on the CPU reference path. Added an `overdraw_stress` scene (120 overlapping full-canvas translucent vector shapes) to `examples/gpu_profile.rs` for direct overdraw benchmarking.
- **Full W3C/PSD GPU blend-mode coverage (25 modes) and Metal bi-planar stream dispatch**: extended `WgpuBackend`'s existing lazy `backdrop_blend_*` shader pipeline (codes `3..=25`, no new pipelines) to execute `LinearBurn`, `LinearDodge`, `VividLight`, `LinearLight`, `PinLight`, `HardMix`, `Subtract`, `Divide`, `DarkerColor`, `LighterColor`, `Hue`, `Saturation`, `Color`, and `Luminosity` natively on the GPU matching `rust-motion-color::blend`. `MetalComputeExecutor::render_stream` now dispatches automatically to `render_scene_into_biplanar_pixel_buffer` when a frame sink supplies an `NV12` or `P010` `HardwarePixelBuffer`.
- **Native Metal `Raster2D` analytic render pipeline (#163)**: added `crates/rasterizer/src/metal_backend/raster2d.rs` compiling an embedded MSL vertex/fragment pipeline (`vs_raster2d` / `fs_raster2d`) with premultiplied sRGB source-over blending. `MetalComputeExecutor` now executes `PassOp::Raster2D` scenes composed of `Rect` (rounded corners and strokes), `Circle`, `LinearGradient`, `RadialGradient` (up to 16 stops), transformed `Group`, and simple `Normal`-blend `Layer` nodes directly on the Apple Silicon GPU via `MTLRenderCommandEncoder` without CPU pixmap allocation or texture upload, falling back cleanly to `tiny-skia` for unsupported nodes or path masks. Added `native_raster2d_passes()` / `cpu_raster2d_passes()` counters and `metal_native_raster2d_matches_cpu_reference`.
- **Metal zero-copy NV12/P010 conversion for VideoToolbox (#164)**: `rust-motion-media-hwaccel` adds `HardwarePixelFormat`, `HardwarePixelBuffer::new_nv12` (`420v`/`420f`), `HardwarePixelBuffer::new_p010` (`x420`, upper 10 bits of 16-bit samples), explicit BT.709 CoreVideo buffer attachments via `CVBufferSetAttachment`, even-dimension validation, and `MetalTextureCache::bind_biplanar_textures` (`R8Unorm`/`RG8Unorm` and `R16Unorm`/`RG16Unorm`). `MetalComputeExecutor` adds BT.709 MSL compute kernels (`cs_rgba_to_nv12_y`, `cs_rgba_to_nv12_uv`, `cs_rgba_to_p010_y`, `cs_rgba_to_p010_uv`) and `render_scene_into_biplanar_pixel_buffer` to convert rendered frames directly into `IOSurface`-backed `CVPixelBuffer` planes without CPU readback.
- **Render IR plan cache, bounded DAG texture residency, and adaptive scheduling (#165)**: added `PlanCache` keyed on complete canonical keys (serialized scene bytes, dimensions, color space, device generation, and lowering options) with LRU entry/byte budgets and automatic invalidation on edits or device loss; replaced `WgpuBackend`'s unbounded `dag_textures` map with a byte-budgeted LRU `DagTexturePool` (default 128 MiB); and added `AdaptiveScheduler` with `ExecutionPolicy` (`Auto`, `ForceGpu`, `ForceCpu`) and hysteresis-guarded opt-in CPU/GPU switching (`WgpuBackend::with_execution_policy`, `with_adaptive_scheduling`, `with_plan_cache_budget`, `with_dag_texture_budget_bytes`, `plan_cache_stats`, `dag_texture_pool_bytes`, `dag_texture_pool_evictions`, `invalidate_plan_cache`).
- **GPU separable blend modes and WGPU `device_lost` handling (#165)**: `WgpuBackend` now executes `Overlay`, `HardLight`, `ColorDodge`, `ColorBurn`, `SoftLight`, `Difference`, and `Exclusion` natively on the GPU using the existing lazy `backdrop_blend_*` pipelines (W3C Compositing Level 1 formulas matching `tiny-skia`, no new pipelines created). `render_ir::lower` classifies all 11 GPU-supported blend modes under `CapabilityFlags::BLEND_BASIC`, and `conformance` promotes `blend/overlay` and `blend/difference` to `Native` while adding `hard_light`, `color_dodge`, `color_burn`, `soft_light`, and `exclusion`. `GpuContext` now registers `device.set_device_lost_callback`, exposes `WgpuBackend::is_device_lost()` and `device_lost_reason()`, returns `Err(RasterError::Init(...))` from render entry points after a fatal device-lost event (ignoring `Dropped` and `ReplacedCallback`), and skips saving the pipeline cache on drop if the device was lost.
- **GPU LUT3D and resampling compute kernels and halo-aware CPU islands (#162)**: Render IR adds `lut_3d` (trilinear and tetrahedral, matching `Lut3d::apply_to_pixmap`) and `resample` (pixel-center bilinear and Catmull-Rom bicubic, supporting dimension changes) across both `CpuReferenceExecutor` and `WgpuBackend`. Single-filter `SceneFilter::Lut3D` layers (including built-in presets such as `kodak_portra_400`, up to `65^3`) lower directly to `Raster2D → Compute(lut_3d) → Composite` with cached GPU storage buffers (`Arc<wgpu::Buffer>`, 4-entry LRU). `isolatable_cpu_node_bounds` now isolates normal-blend `SceneNode::Layer` nodes without clips/masks using exact halo expansion for finite-halo filters (`Blur`, `BoxBlur`, `SurfaceBlur`, `UnsharpMask`, `SmartSharpen`, `HighPass`, `ChromaticAberration`, `DirectionalMotionBlur`) and shadows (union of pre-shift blur halo and post-shift box). Canvas-coordinate filters (such as `Twirl` and `Vignette`) still fall back whole-frame. Added conformance fixture `effect/lut_3d` and unit/GPU parity tests.
- **VEX vector graphics and motion IR (experimental P0)**: new crate `rust-motion-vex` and `rust-motion vector check|compile|inspect|fmt` provide a typed HIR for groups, rectangles, circles, ellipses, paths, fills, strokes, transforms and integer-frame scalar/colour keyframe tracks; a declarative `.vext` DSL with canonical formatting and source-spanned `VEX_*` diagnostics; typed JSON HIR with `schemas/vex-hir-v1.schema.json`; deterministic HIR-to-LIR compilation and pure frame evaluation; and a versioned, checksummed, 16-byte-aligned VEX v1 binary container (`.vex`, magic `VEXB`) with full decode validation and section inspection. `--json` reports hashes, statistics, timeline tracks and container sections using the CLI's 0/1/2/4 exit-code contract. P0 does not rasterize pixels yet; CPU `Scene` lowering is the next milestone. Includes fixed golden/roundtrip/malformed tests, `crates/vex/fuzz` targets and a criterion micro-benchmark. See the [VEX v1 specification](docs/specifications/vex-v1.md), [vector IR guide](docs/user-guide/vector-ir.md) and ADR 0005.
- **Font fallback chains and WOFF/WOFF2 fonts**: text can now combine an ordered chain of fonts so each grapheme uses the first font in the chain that has a glyph for it (for example a Latin body font plus a CJK or symbol font). `RUST_MOTION_FONT_PATH` accepts a `:`/`;`-separated list of fallback fonts; Rhai adds `text_fonts(...)` and accepts font arrays in the `font:` style-map key, `text_box` font argument/style map and `measure_text` third argument. Native font loading also decodes WOFF 1.0 (with `flate2`) and WOFF 2.0 (pure-Rust `woff2-patched`) containers to SFNT, keeping the 128 MiB file/decoded-size safety limit and sandbox checks for every listed file. Tested with Latin + Korean/symbol fallback fixtures on the CPU renderer and in the CPU/GPU parity suite, and with WOFF/WOFF2 fixtures.
- **Built-in lossless video output (RMLC v1)**: `rust-motion render --codec lossless --output out.rmlc` (alias `--codec rmlc`, Python `codec="lossless"`/`"rmlc"`) writes a pixel-exact RGBA8 video without FFmpeg or any new third-party runtime dependency. The new `rust-motion-rmlc` crate implements the reversible YCoCg-R + median/delta prediction + row Rice codec and `.rmlc` container (32-byte header, length-prefixed frame records, per-frame CRC-32), preserving alpha, allowing odd dimensions and rejecting audio tracks. It bypasses the RGBA-to-YUV path and is always encoded natively. External players do not read `.rmlc` yet; an FFmpeg libavformat/libavcodec demuxer and decoder patch against FFmpeg master (`2a47545`) is prepared in `contrib/ffmpeg/` together with two FATE samples (8x6 and odd 33x17), a submission draft (`SUBMISSION.md`) and local verification (both `fate-rmlc` tests pass in normal and ASan/UBSan builds, C decoder fuzzing completed 1.15M runs without findings, malformed inputs and seeking tested). The patch was sent to `ffmpeg-devel@ffmpeg.org` and the samples were requested from `samples-request@ffmpeg.org`; the list message is awaiting moderator approval (sender not subscribed), so it is not yet in the archive or under review. Includes golden fixture, property/round-trip/corruption tests, a cargo-fuzz target, criterion micro-benchmarks and ADR 0004.
- **Fission demo**: `examples/fission-demo/` renders a 34.4 s, 1080p60 product demo for Fission from Rhai (`fission_demo.rhai`), using Fission's published `fission_cli` captures for every terminal line. The static backdrop is baked once (`bake_background.rhai` to `background.png`) and the script pre-tokenizes C lines and precomputes particle tables. On an Apple M4 Pro with `--backend gpu --hw-accel videotoolbox`, full 2064-frame renders went from 37.6 s elapsed with the default native encoder to about 9–10 s; the demo README records the profiling breakdown, before/after numbers and remaining CLI encoder/pre-pass bottlenecks.
- **Optional Remotion compatibility bridge**: `rust-motion remotion compositions|render|still` delegates bundling and rendering to the official `@remotion/bundler` and `@remotion/renderer` packages installed in a user's Remotion project through an embedded Node.js bridge. It supports `--props`, `--codec`, `--crf`, `--concurrency`, frame ranges, stills, `--json` envelopes and stable exit codes, with `--node` and `--browser-executable` overrides. The native Rust renderer stays the default and never starts Node.js or Chromium; Node.js 18+, Remotion 4.x packages and Remotion's browser prerequisites are optional and not bundled. The bridge is tested with fake `@remotion/*` packages in CI (`crates/cli/tests/remotion_bridge.test.mjs`). See [Remotion compatibility bridge](docs/user-guide/remotion-compat.md) and ADR 0003.

- **Micro-benchmarks for every crate**: each crate except `rust-motion-python` has a criterion suite in `benches/micro.rs`, run with `cargo bench -p <crate> --bench micro`. The suites cover 43 crates and time codecs, file formats, image and colour processing, vector and paint operations, animation, composition, captions and the front ends. Their inputs are fixed and built in memory. CI runs each benchmark once as a smoke test; see [docs/performance/benchmarks.md](docs/performance/benchmarks.md#micro-benchmarks).
- **Contributor and security docs**: `AGENTS.md` (layout, verification levels and project rules for contributors and coding agents), `CONTRIBUTING.md` and a root `SECURITY.md`.
- **`cargo xtask ci`** runs the pull-request checks locally with CI's flags and reports each as passed, failed, skipped or not run; `--quick` runs only rustfmt and clippy. `cargo bench-smoke` runs every micro-benchmark once. `.config/nextest.toml` holds the nextest settings shared by local runs and CI.
- **Licence and source checks**: `deny.toml` lists the allowed licences and package sources, and `security.yml` runs `cargo deny check licenses bans sources` next to `cargo audit`.
- **Extended checks** (`extended.yml`, weekly and on demand): test coverage with a per-crate table and an lcov artifact, Miri on the C ABI of the TypeScript bindings, and fuzzing of every `crates/*/fuzz` target.
- **Fuzz targets for the file and bitstream parsers**: `cargo-fuzz` packages in `crates/<crate>/fuzz` for PSD, CFB, DNG (including lossless JPEG), MXF, H.264 (Annex B and avcC), HEVC (Annex B, hvcC and parameter sets), ISO BMFF demuxing and APV, next to the existing Affinity targets. `extended.yml` runs them weekly.
- **Semver checks before publishing**: `release.yml` runs `cargo semver-checks` for every published crate against its latest crates.io release, and crates.io publishing waits for it.

### Changed

- **GPU cold-start and memory optimizations**: `WgpuBackend::new()` now defers secondary render pipelines, `path_mask`, all 12 non-normal blend pipelines, and all 5 compute pipelines via `OnceLock`, splits `SHADER_SRC` into `SHADER_COMMON` plus `analytic`/`mesh`/`image`/`text` modules (reducing eager initialization from 24 PSOs / 5 shader modules to 1 PSO / 1 analytic module), allocates `GpuFrameResources` ring slots and `GpuFrameSlot::readback` buffers lazily (halving single-frame VRAM and removing unused 8.3 MiB 1080p / 33 MiB 4K staging buffers from offscreen layers and GPU-native streams), reuses `GpuContext::default_sampler` in offscreen compositing, and enables opt-in disk persistence for `wgpu::PipelineCache` on drivers exposing `PIPELINE_CACHE` (Vulkan/DX12, validated with magic, version, `wgpu::util::pipeline_cache_key`, and FNV-1a checksum; `RUST_MOTION_GPU_CACHE_DIR` or OS cache dir). `FontCache` also allocates its 4 MiB `TextAtlas` lazily. Measured across 5 fresh processes (`gpu_profile --scenes media_images --resolutions 1080p --frames 5 --runs 1`, release, Apple M4 Pro / Metal): `init_ms` median dropped from `9.18 ms` (9.08–10.82) to `1.96 ms` (1.88–2.08) before adding lazy readback/cache, and `2.48 ms` (2.18–2.70) after; cold 5-frame wall time median dropped from `93.67 ms` (62.26–296.76) to `23.11 ms` (21.58–120.13).
- **CPU `box_blur`, Render IR blur, and photo-filter performance**: `tiny_skia_backend::filters::box_blur` now uses a row-major `O(H)` sliding window for its vertical pass, exact multiply-shift division (`kernel <= 257`), and avoids nested `rayon` fan-out when already inside a `rayon` worker. `render_ir::executor`'s CPU `separable_box_blur_h`/`v` kernels use the same `O(W·H)` sliding window and multiply-shift division. `apply_photo_filter` writes directly back into `pixmap.data_mut()` (removing a duplicate full-frame `Pixmap` allocation and memcpy), fast-paths `a == 0`/`a == 255` with exact integer premultiplication, and crops `UnsharpMask`/`SmartSharpen`/`HighPass`/`SurfaceBlur` to the tight non-transparent bounding box expanded by the filter's exact halo. Measured with `gpu_profile` (release, Apple M4 Pro, 14 CPU threads, 20 frames):
  - `vfx_blur_layer` CPU (3 paired runs): 1080p `171.6 fps` (159.4–184.0) → `305.4 fps` (276.4–317.6); 4K `32.7 fps` (30.3–34.7) → `82.1 fps` (78.3–85.4).
  - `mixed_unsharp` (22.8% island area, 100% GPU coverage; baseline 2 runs, after 3 runs): 1080p CPU `142.1` (111.4–142.1) → `419.9 fps` (414.6–436.2), GPU `68.1` (25.7–68.1) → `470.5 fps` (445.6–472.4); 4K CPU `5.1` (4.9–5.1) → `98.7 fps` (95.6–99.1), GPU `21.6` (12.2–21.6) → `136.7 fps` (127.1–137.3, `gpu_faster`).
- Removed dependencies that no crate used: `anyhow`, `serde`, `serde_json`, `thiserror`, `tokio`, `tracing`, `taffy` and `num-traits` from 12 crates, plus five unused internal crate dependencies (`rust-motion-ts` on composition, paths and shapes, `rust-motion-mcp` on color, `rust-motion-shapes` on animation). `num-traits` is no longer a workspace dependency. `rust-motion-bitstream` now inherits its version, edition and licence from the workspace like every other crate.
- The GPU backend's buffer uploads use `bytemuck::Pod` instead of raw pointer casts, so a padded struct can no longer reach the GPU as uninitialized bytes; this is now checked at compile time. Rendering is unchanged.
- `visual.yml` no longer posts a PR comment or uploads the snapshots on every run. The comment had the same fixed text every time and did not report the comparison. The golden-frame comparison is unchanged, and the frames are still uploaded when it fails.
- Removed the stale planning files `PROJECT.md`, `TEST_INFRA.md` and `TEST_READY.md`, and the unused root `data.json`.
- **Files written by Rust Motion name Rust Motion**, not FilmCraft or PhotoCraft (the projects several crates came from): the H.264 encoder's SEI user data (`rust-motion-h264enc <version> ...`), the MXF identification set (company and product `Rust Motion`), the DNG writer's camera model (`Rust Motion Synthetic`), and the descriptions of the built-in ICC profiles, including the shipped coated CMYK profile (now `profiles/rust-motion-coated-cmyk.icc`; only its description changed, the colour tables are byte-identical). `Builtin::from_id` also accepts `rustmotioncoatedcmyk`; `photocraftcoatedcmyk` still works. Environment variables read by tests and benchmarks are renamed from `PHOTOCRAFT_*` and `FILMCRAFT_*` to `RUST_MOTION_*`.
- The READMEs of `rust-motion-affinity`, `-cfb`, `-cms`, `-dng`, `-hevc` and `-psd`, and the crate docs that came with them, describe this repository: they use the real package names and no longer mention tests, examples, tools, crates or performance figures that exist only in the original projects. Two `rust-motion-cms` tests that asserted nothing were removed; its `moxcms` feature now does nothing and is kept only so builds that enable it still compile.
- **Documentation layout**: `docs/` is split into `user-guide/`, `specifications/`, `architecture/`, `performance/` and `development/`, with an index in [docs/README.md](docs/README.md); links in the READMEs and elsewhere point to the new paths. Benchmark instructions moved from the CI and backend pages to [docs/performance/benchmarks.md](docs/performance/benchmarks.md). Two architecture decision records in `docs/adr/` describe why the CPU reference renderer is the test oracle and why FFmpeg is optional. The stale `docs/engineering-state.md` and `docs/release-notes-v1.0.0.md` (the same text as the v1.0.0 GitHub release) were removed. CI checks that relative links in Markdown files resolve (`scripts/ci/check_doc_links.py`).

### Fixed

- **H.264 decoder**: a slice whose PPS pointed at an SPS with a different picture size than the rest of its picture wrote macroblocks past the end of the picture's buffers and panicked. Such slices are now rejected with `Error::Invalid`. A `frame_num` gap right after switching to an SPS with a smaller `MaxFrameNum` also panicked (an integer underflow) and is now handled, and picture order counts that overflow `i32` are rejected instead of panicking in debug builds and wrapping in release builds. All three were found by fuzzing.
- **HEVC decoder**: 26 syntax elements coded with an offset (`*_minus1`, `log2_diff_*`, `init_qp_minus26`, entry point offsets, ...) were added to without an overflow check. A corrupt stream panicked in debug builds, and in release builds the value wrapped to one that passed the range checks. Out-of-range values are now rejected with `Error::Invalid`. Found by fuzzing.
- **Captions**: `synthesize_speech` panicked in debug builds on text with five or more words, because the noise seed for each word overflowed. Release builds wrapped silently and are unchanged.

## 1.3.0 - 2026-12-15

### Added

- **GPU strict mode** (experimental): `rust-motion render --backend gpu --strict-gpu`, `RenderControl::with_strict_gpu` and `WgpuBackend::with_strict_gpu`. A frame that would render on the CPU fails, with the reason, instead of rendering. The CLI also refuses strict mode when the GPU backend is not in use or the adapter is a software one (#160).
- **GPU fallback categories**: `WgpuBackend::fallback_breakdown()` counts whole-frame CPU fallbacks as texture limit, offscreen compositing or unsupported content. The `--json` render result of a GPU render now includes a `gpu` object with the adapter, frame counts, fallback categories and CPU island counts (#160).
- **GPU benchmark artifact**: the `gpu_profile` example covers 720p, 1080p and 4K, cold and warm runs, paired CPU/GPU runs, and vector, text, image, effect and fallback scenes. It writes a JSON artifact with the commit, adapter and per-run measurements. CI uploads a short run (#160).
- **GPU profiling stages**: `FrameProfileSample` and `ProfilingSummary` add `scene_compile`, `encode_submit` and `cpu_render`, which split the old `compile_encode` stage. Frames that go through the multi-pass executor (blur and other layer effects) now record their submit time, GPU wait and readback copy. Before, they recorded almost nothing. The benchmark artifact reports the per-stage p50 as `stages_p50_ms`, and `--resolutions 8k` adds 7680×4320.

### Changed

- **GPU 2D shaders read only the instance fields they use.** The fragment shaders copied the whole per-draw instance record, about 1.4 KB, for every pixel. That made per-pixel cost, not the scene, the limit: a full-screen rectangle took 4.8 ms of GPU time at 4K on an Apple M4 Pro. Measured with the `gpu_profile` benchmark on that machine at 4K, before → after:
  - vector shapes: 124 → 415 fps (the CPU reference renders 178 fps);
  - images: 124 → 444 fps;
  - hue rotate: 176 → 503 fps.
  Rendered output is unchanged; the CPU/GPU parity and conformance tests pass as before.
- **GPU box blur cost no longer grows with the radius.** Each invocation now slides a running sum along a 64-pixel segment, instead of summing all 2r + 1 taps for every pixel. The radius scales with the frame size, so this matters most at 4K and above. The result is identical to the direct sum, byte for byte.
- **GPU multi-pass frames reuse their readback buffer.** They allocated a fresh staging buffer every frame (132 MB at 8K) and copied it row by row. Together with the blur and shader changes, a blurred layer on the same M4 Pro went from 51 to 145 fps at 4K (the CPU reference renders 27 fps), and renders at 32 fps at 8K (CPU: 2.5 fps).
- Taking the text atlas snapshot for a GPU frame no longer copies the whole atlas. The snapshot shares the pixels until the next insert.
- **GPU streams pipeline multi-pass frames.** `render_stream` waited for each frame with a blur or other layer effect, or with a bounded CPU island, before starting the next one. Now it submits the frame's passes and readback copy and moves on, like a single-pass frame, so readback overlaps the next frames. Intermediate textures are pooled per frame size instead of allocated per frame. A blurred layer on the same M4 Pro, before → after (CPU reference in brackets):
  - 4K: 145 → 262 fps (26 fps);
  - 8K: 32 → 61 fps (2.4 fps).
  Frames still reach the encoder in order, with the same bytes as `render_frame`. Scenes with a CPU island are limited by rendering the island on the CPU, and gain little.
- **GPU streams render bounded CPU islands on worker threads.** A multi-pass frame with a CPU island (a node the GPU path does not draw, such as a `Scene3D` node, inside an otherwise GPU frame) rendered the island on the stream thread, one frame at a time. Islands now render on worker threads, several frames at once, like whole-frame CPU fallbacks, and each frame goes to the GPU as soon as its islands are ready. Frames still reach the encoder in order, with the same bytes as `render_frame`.
- **The GPU backend generates fractal noise itself.** A top-level `FractalNoise` node was a CPU island: the CPU rendered the noise every frame and uploaded it. It is now a compute pass on the GPU that follows the CPU generator step for step. The `gpu_profile` noise scene (350 vector shapes and a noise node covering 7% of the frame) on a Colab NVIDIA L4, before → after (CPU reference in brackets):
  - 1080p: 133 → 948 fps (86 fps);
  - 4K: 40 → 295 fps (25 fps);
  - 8K: 10.6 → 76 fps (7.3 fps).
  The same scene without the noise renders at 1155, 313 and 79 fps, so the noise now costs little. On an Apple M4 Pro, 8 of the 9 noise and fractal type combinations match the CPU byte for byte; cellular turbulent noise differs by one level in 0.01% of bytes. `FractalNoise` inside a group or layer, and the fractal noise layer filter, still render on the CPU.
- CPU fractal noise picks lattice gradients with integer arithmetic, so the GPU can pick the same ones. The float version rounded up at 12 of the 16.7 million hash values; noise that uses one of those lattice points changes slightly.

- **CI uses our own CPU reference as the oracle.** Remotion is no longer run in CI. Rendering is checked against the tiny-skia CPU reference (golden frames and the conformance suite), and the manual benchmark workflow is now a `gpu_profile` A/B between two commits. Spring tests compare against fixtures generated by our own implementation instead of Remotion samples. The Remotion-style TypeScript API is unchanged (#277, #278).
- **Releases** wait for the GPU backend, visual snapshot and E2E CLI checks on the tagged commit, and attach that commit's conformance reports as `conformance-reports.zip` (#277).

### Fixed

- **GPU**: a stream larger than the adapter's texture limit now counts its frames as CPU fallbacks. They were not counted before.
- **GPU text**: a frame with more text than the 2048² text atlas holds rendered entirely on the CPU. The fallback reason gave no hint of this ("scene contains GPU-unsupported nodes or effects"). Dense text at 4K hit this on every frame. The atlas now grows, up to 8192² and the adapter's texture limit.
- **GPU**: a stream that failed or was cancelled with frames still in flight left their readback buffers mapped, and the next render on the same backend failed to submit.
- **GPU profiling**: in streams, the `compile_encode` stage included waiting for an older frame in flight, so it overstated encoding time. It now covers compiling and submitting only.

## 1.2.1 - 2026-12-14

### Changed

- Dependencies: `tiny-skia` 0.12, `resvg` 0.51, `taffy` 0.16, `reqwest` 0.13 and `metal` 0.33 (#230-#234). Rendering output is unchanged.
- **Composition**: `rust_motion_composition::layout::prelude` re-exports `taffy` 0.16. Code that uses those types directly may need updating: `Style::align_items` and `Style::justify_content` are no longer `Option`, and the default `Normal` replaces `None`.
- `reqwest` keeps the native TLS stack (OpenSSL on Linux) rather than 0.13's default, rustls with aws-lc-rs, which needs a C and CMake build.

## 1.2.0 - 2026-12-14

### Added

- **Metal backend** (`--backend metal`, macOS, cargo feature `metal`): a native Metal executor that hands frames to VideoToolbox through IOSurface without copying them back to the CPU. Release binaries are built without it (#163-#165, #225).
- **Render IR**: render passes are described as a graph (`render_ir`) that executors run, with WGPU compute kernels for blur and color matrix passes and CPU islands for passes a GPU executor does not implement (#161, #162, #225).
- New crates `rust-motion-media-core`, `rust-motion-media-container` and `rust-motion-media-hwaccel`: streaming MP4 mux, demux and probe, and VideoToolbox/AudioToolbox access (#225).
- CPU/WGPU/Metal differential and frame-order determinism tests (#166, #225).
- **Rhai**: `text` and `text_box` take an optional style map for outlines and drop shadows, and `measure_text` returns the size of a line (#253).
- **Rhai**: `ceil`, `pow`, `atan2`, and `floor`/`ceil`/`round` on integers (#251). `floor`, `round`, `abs`, `min` and `max` were already available.
- **Rasterizer**: `text_outline_path_with_policy`, `measure_text_line_with_policy` and `synthetic_bold_radius`.
- `docs/user-guide/rhai.md`: media time units (seconds), how scenes are passed to functions, text styling and fonts (#254).
- A warning when no loaded font has a character, so CJK text rendering as empty boxes is visible (#252).
- The font file limit is now 128 MiB instead of 32 MiB, so system CJK collections load (#252).
- **Rasterizer**: declarative 3D scene documents in `scene3d::document` (#249). Nodes are addressed by id and positioned by relation (`place.on`, `place.next_to`). The camera can frame nodes with a margin from a chosen view. `inspect` reports world bounds, screen boxes, frame clipping and bounding-box interpenetration, and `apply_patch` applies atomic edits. Unresolvable documents fail with typed errors (`missing_id`, `relation_cycle`, `empty_bounds`, and others). See `docs/user-guide/scene3d-documents.md`.
- **MCP**: `scene3d_create`, `scene3d_apply` and `scene3d_inspect` tools for those documents. glTF files are read through the media root sandbox. The tools do not render images.
- **Composition**: `Scene3DEmitter::from_scene`.
- `rust-motion-h264dec`: a clean-room pure-Rust H.264/AVC decoder (progressive 4:2:0 8-bit Baseline/Main/High: CAVLC and CABAC, I/P/B slices, 8x8 transform, scaling matrices, weighted prediction, direct prediction). The rasterizer uses it for H.264 MP4/MOV input on every platform (VideoToolbox is still tried first on macOS), so H.264 sources no longer need `ffmpeg-cli`. Interlaced, 4:2:2/4:4:4, high bit depth, lossless, FMO/ASO and `cabac_init_idc` 1/2 streams are reported as unsupported.
- `rust-motion-aacenc`: a pure-Rust AAC-LC encoder (long blocks, stereo/mono, no psychoacoustic model). Audio mixed into MP4 no longer needs macOS AudioToolbox or FFmpeg; AudioToolbox is still preferred on macOS.
- Committed H.264 and HEVC MP4 fixtures let the default tests exercise the built-in decoders without FFmpeg. A separate CI job runs the `ffmpeg-cli` tests.
- **GPU backend**: `--backend auto` uses the GPU when a hardware adapter initializes and falls back to the native CPU backend, printing the reason and reporting it as `backend_fallback_reason` in the `--json` render result. `--backend gpu` still fails if no adapter works. Software adapters (lavapipe, WARP, SwiftShader) do not count for `auto`. The default backend stays `native`.
- `rust-motion doctor` and `inspect --backends` report the GPU adapter, graphics API, device type and driver, and whether the binary was built with the `gpu` feature.
- Python: `backend="auto"`.
- `WgpuBackend::adapter_info`, `probe_gpu_adapter` and `GpuAdapterInfo`; the example `gpu_profile` prints per-stage GPU timings next to the CPU render of the same scene.
- A renderer conformance suite (`crates/rasterizer/tests/conformance`) for CPU, WGPU and Metal with JSON reports and diff images (#166). The backend differences it found are fixed in this release (see Fixed).
- CI job `GPU backend`: runs the GPU tests and the new CPU/GPU parity tests (`tests/gpu_cpu_parity.rs`) on Linux with lavapipe and on Windows with WARP, and on macOS when the runner has a Metal device. `RUST_MOTION_REQUIRE_GPU=1` makes a missing adapter fail instead of skip.

### Changed

- First crates.io release of `rust-motion-aacenc`, `-bitstream`, `-h264dec`, `-hevc`, `-media-container`, `-media-core` and `-media-hwaccel`, which the rasterizer and media crates now depend on.
- **MCP, breaking**: tool arguments are type and range checked. Requests that used to be adjusted silently now fail with an error that names the field: zero or negative durations, out-of-range grades, LUT preset names, caption styles other than `plain`, grading an unknown clip, and trimming a media clip before its source start (#156, #216).
- **MCP**: `clip_split` cuts only the requested clip, and split or inserted clips get unique ids (#153). The NLE timeline is canonical and a rejected edit changes nothing (#154). `render_composition` returns an unsupported error instead of reporting a render that never ran (#152). All in #216.
- **Preview server**: frames render on blocking threads, at most 4 at a time; a newer seek replaces a pending one, and failures show in the player (#157). A cached frame is served only while the script, props and every file the scene references are unchanged; the `notify` dependency is removed (#158). Both in #216.
- FFmpeg and FFprobe are no longer required and the default build never runs them. FFmpeg now lives behind the optional `ffmpeg-cli` cargo feature (`rust-motion-rasterizer`, `-media`, `-renderer`, `-composition`, `-cli`), which keeps VP9, AV1, ProRes, GIF, WebM/MKV, H.265 outside macOS and non-MP4 probing available. Without it those formats fail with an error that names the feature; `--encoder ffmpeg` does too. See `docs/user-guide/media-support.md`.
- `rust-motion doctor --json` gains an `ffmpeg_cli` field. Without the feature `ffmpeg` and `ffprobe` are always reported unavailable and are never executed.
- The built-in encoder only writes MP4 (`.mp4`, `.m4v`, `.mov`); other output extensions are rejected instead of getting MP4 bytes.
- `render_to_video`, `render_to_video_fallible` and `render_web_to_video_fallible` are the canonical names; `render_to_ffmpeg_pipe*` remain as aliases.
- Release CLI binaries and Python wheels are built with the `gpu` feature. The default backend is unchanged.
- The GPU backend only considers Metal, Vulkan and Direct3D 12 (not OpenGL), honors `WGPU_BACKEND` and `WGPU_POWER_PREF`, and reports an adapter that cannot run the renderer as an initialization error instead of a panic.
- GPU `render_stream` renders frames the GPU path cannot handle on CPU worker threads while later frames continue, instead of one at a time on the calling thread. Output order is unchanged.
- GPU layer-effect passes no longer wait for the GPU between passes; the host waits once, at readback.
- **MCP (`rust-motion-mcp`)**: `preview_frame` decodes image and video assets instead of drawing every clip as a block. Register files with the new `asset_import` tool; only files inside the server's media root (its working directory by default, unless that is the file system root) can be read.
- **MCP, breaking**: `clip_insert` rejects an `asset_id` that has not been registered with `asset_import`.
- **MCP**: preview results list `preview_kind` (`media`, `mixed` or `schematic`), the media, placeholder and omitted clips, and the preview's limitations. The preview is still not a final render.

### Fixed

- **Animation**: `KeyframeEase::influence` is always a percentage. 1% (and 0.5%) used to be read as 100% (50%); the minimum influence is now `MIN_INFLUENCE_PERCENT` (0.01%) (#235). `interpolate` no longer collapses strictly increasing ranges narrower than `f64::EPSILON` (#237).
- **Captions**: the SRT parser keeps numeric-only text and text that contains `-->` (#236).
- **Audio DSP**: `find_offset` keeps `lag` and `lag_fine` inside `SyncOptions::max_lag`, including for extreme bounds (#238).
- **Composition**: `TimeRange::overlaps` is false for empty (zero or negative duration) ranges, matching `intersect` (#239).
- **Rasterizer, breaking**: `OpticalFlowEngine::estimate_flow`, `blend_pixel_motion` and `interpolate_frames` return `Result<_, FrameSizeMismatch>` instead of indexing out of bounds when the two frames differ in size. `FrameRepeat` still accepts any sizes. Video frame interpolation falls back to the nearer source frame (#240).
- **Bitstream**: `BitReader::read_bits` and `read_bits_u64` return the new `BitError::InvalidWidth` for widths above 32 / 64 without consuming input, in `rust-motion-bitstream`, `rust-motion-apv` and `rust-motion-h264enc` (#241).
- **Raster, breaking**: `Rgba8Image::new` is replaced by the checked `Rgba8Image::try_new`, which returns `AllocationError` instead of wrapping the byte count (#242).
- **CMS**: `Curve::sample(1)` returns one sample at `x = 0` instead of NaN (#243).
- **Rasterizer**: `Geometry3D::to_mesh` winds cube, cylinder and torus faces outward. The Scene3D software renderer used to cull their near faces and draw the far ones, so overlapping objects were layered wrongly and lit from the inside. `Mesh3D::cube` and `Mesh3D::torus` keep their winding for the legacy screen-space renderer.
- GPU: gradients interpolated stop colors in linear light, so mid-gradient colors were brighter than the CPU render (mean difference of about 9-10 levels on a two-stop gradient). They now interpolate in sRGB like the CPU backend.
- GPU: a radial gradient filled its whole bounding square; it now fills the disc like the CPU backend.
- GPU: once the 2048x2048 text atlas filled up, every later frame with new text rendered on the CPU. The atlas is now reset and the frame retried.
- GPU profiling counted frames rendered through the mixed GPU/CPU plan twice.
- Metal: text using the default font rendered as solid blocks, because the executor rasterized with a font cache that loads no font. It now uses the bundled default font like the CPU backend.
- GPU: the `Screen` blend mode left out the destination color, so screened layers came out much darker than on the CPU. It now matches the CPU render.
- GPU: translucent `Darken` and `Lighten` layers differed from the CPU, because Min/Max blend states ignore source alpha. These draws now read a copy of the destination and match the CPU render.
- GPU: a `Vignette` layer filter darkened each shape toward its own edges. It is now measured across the whole frame, like the CPU layer.
- GPU: images and video frames were scaled with nearest sampling, which left hard pixel steps. They are now sampled bilinearly.

### Security

- The media sandbox (`--sandbox-root` / `--media-root`) also covers SVG image references, media loaded by the GPU backend, font sources, WASM plugin files and the fonts `text_box` reads. Under a sandboxed policy a font or plugin outside the allowed roots is now an error; the permissive default is unchanged (#227).
- Under a sandboxed policy, FFmpeg and FFprobe may only use the `file` protocol and demuxers that read nothing but the named file, so an HLS playlist, concat script or image-sequence pattern disguised as media cannot reach files outside the allowed roots (#228).

## 1.1.0 - 2026-11-23

### Added

- Remotion-style TypeScript SDK `@rust-motion/remotion` (`rust-motion-ts`): `interpolate`, `interpolateColors`, `spring`, `Easing`, `Sequence`, `Series`, `Loop`, `Freeze`, and a Node renderer bridge (`renderMedia`, `renderStill`, `getCompositions`, `selectComposition`) that runs the `rust-motion` CLI (#130).
- Deterministic scene authoring API in `rust-motion-composition`, with authored layer order preserved.
- Native 3D scene graph with PBR material types and a CPU software fallback.
- `rust-motion studio`: a lightweight web studio with hybrid native/browser rendering, and a headless Three.js worker for 1080p full-canvas capture.
- After Effects-style animation and compositing: expression engine (`wiggle`, `loopOut`, `loopIn`, `valueAtTime`, `linear`, `lookAt`), layer parenting and null objects, track mattes, shape layer modifiers (Trim Paths, Repeater, Wiggle, Round Corners), keyframe speed/value graphs with cubic Bezier interpolation, subframe motion blur, virtual 3D camera with point/spot lights and depth of field, Optical Glow, Displacement Map, Fractal Noise, and a particle emitter (#112-#119).
- Time remapping with optical-flow frame blending, and zero-drift media time with SMPTE drop-frame timecode (#120, #121).
- Pure-Rust codecs and containers: H.264 encoder (`rust-motion-h264enc`), H.265/HEVC 10-bit decoder, APV 10-16 bit codec, CinemaDNG sequence decoder, and an MXF (OP1a / OP-Atom) demuxer and writer (#104, #105, #122-#124).
- Document and interchange formats: PSD/PSB reader and writer with adjustment layers and blend modes (`rust-motion-psd`), Affinity documents (`rust-motion-affinity`), Compound File Binary (`rust-motion-cfb`), and AAF, EDL and FCPXML timeline interchange (#97, #99, #110, #130).
- Audio DSP engine (`rust-motion-audio-dsp`): parametric EQ, compressor, limiter, reverb, and true-peak metering (#96).
- Captions: SubStation Alpha (ASS) karaoke rendering and embedded speech synthesis (#98).
- Imaging and creative tools: natural-media paint engine with tablet recording and stroke write-on, vector boolean operations and mesh warping, image filter suite, RAW development with a lens calibration database and 3D LUTs, segmentation, matting and inpainting, multi-exposure HDR merge, panorama stitching, Ken Burns slideshows, image metadata (EXIF/XMP/IPTC/CR3/GPX), and Rec.2020 HDR scenes (#100, #101, #106-#109, #125, #127-#129).
- Sandboxed WebAssembly plugin host for custom visual effects (`rust-motion-plugins`, #126).
- Model Context Protocol server for agent-driven editing (`rust-motion-mcp`, #102). Not published to crates.io in this release.
- WebAssembly browser canvas player (`rust-motion-wasm`). Not published to crates.io in this release.
- `examples/showcase.rhai`, the README banner, and `scripts/make-showcase.sh` to regenerate it.

### Changed

- The engine is fully headless: Dioxus, webview, and the Tauri studio dependencies were removed (#130, #131). The stable CLI commands are unchanged.
- Every workspace crate opts into the workspace Clippy lints.
- Emojis were removed from documentation, sample data, and CLI output.
- First crates.io release of `rust-motion-affinity`, `-algo`, `-audio-dsp`, `-cfb`, `-cms`, `-color`, `-dng`, `-doc`, `-geom`, `-h264enc`, `-inpaint`, `-lensdb`, `-paint`, `-plugins`, `-psd`, `-raster`, `-tablet`, and `-vector`. `rust-motion-apv`, `-bitstream`, `-hevc`, `-mcp`, `-mxf`, and `-wasm` are marked `publish = false` for now.
- The Studio status endpoint and the MCP `serverInfo` report the crate version instead of a hard-coded `1.0.0`.

### Fixed

- The pure-Rust encoder fallback writes a real MP4 container instead of a raw Annex-B stream, uses an exact frame-rate ratio and BT.709 limited-range colour, and maps `--preset`; the FFmpeg path now converts and tags BT.709 the same way.
- Text glyphs are drawn at their em size. Previously they were about 27% too small relative to their advances, producing wide, uneven letter spacing.
- Text inside a group follows the group's translation, scale, and rotation in the CPU backend.
- SVG path data is parsed with the full grammar (relative commands, `S`/`T`, implicit repetition, compact numbers). Malformed paths draw up to the first error and log a warning instead of disappearing.
- TypeScript `renderMedia` / `renderStill` reject when the CLI cannot run, the composition is unknown, the render fails, or no file is produced; `renderStill` renders the requested frame and `inputProps` reach the CLI.
- Fractal Noise (simplex) uses all 12 gradient directions. A copy-paste error picked the same (y, z) gradients for 8 of 12 lattice hashes, making the noise anisotropic; noise output changes as a result.
- Clippy is clean with `--all-features -D warnings`, as the release workflow requires; a wall-clock throughput test in `rust-motion-audio-dsp` now runs only in optimised builds.
- Visual comparison help output formatting.

### Security

- Bumped `rustls` and npm development dependencies.

## 1.0.0 - 2026-10-13

### Added

- Frozen 1.0 public contracts, project schema specification (`.rust_motion.json` v1), and SemVer 1.x stability guarantees (#88).
- First-class CLI and autonomous AI agent interface with stable exit codes (0-5), machine-readable `--json` output, and `doctor`, `validate`, and `inspect` subcommands (#90).
- Renderer conformance test suite verifying bit-exact deterministic frame evaluation across sequential, reverse, random-seek, repeated, and concurrent multi-threaded access (#89).
- Documented backend capabilities matrix establishing native CPU rasterizer as the authoritative reference implementation (#89).
- Security policy, untrusted input sandboxing boundaries, and dependency vulnerability reachability analysis (`docs/architecture/security.md`, #91, #32).
- Release verification automation script (`scripts/verify-release.sh`) and reproducible release engineering runbook (`docs/development/release-runbook.md`, #91).
- Comprehensive documentation suite including Quickstart, Hello World tutorial, CLI reference, Python guide, and 1.0 Migration Guide (#92).

## 0.3.0 - 2026-10-13

### Added

- Interactive multitrack timeline editor in Studio with clip track assignment, duration adjustments, and playback synchronization (#52).
- Named time events (`TimeEvent`, `NamedTimeEvent`) and schema expansion in composition and project schemas.
- Structured preview cache stamps (`SourceStamp`, `FileStamp`) in `rust-motion serve` to prevent cache stamp collisions (#73).
- Bounded LRU byte-budget frame cache (`FrameCacheManager`) for rendered Lottie frames (#80).
- Precise fractional frame cache keys for Lottie rendering across differing composition/animation frame rates (#78).

### Fixed

- Isolated WebSocket seek and scrub state per connected client in `rust-motion serve`, preventing multi-client cross-talk (#74, #58).
- Rejected out-of-range WebSocket seek values exceeding `u32::MAX` in `rust-motion serve` (#72).
- Supported `i32::MIN` offsets in `SeriesSequence` calculations without integer overflow (#70).
- Prevented frame index wrap in `SceneSeries` when sequence durations boundary-align (#71).
- Enforced strict half-open duration interval (`time_secs >= total_duration_secs`) for Lottie unmount boundaries (#79).
- Aligned zero-duration `SceneLoop` behavior to match Remotion semantics (#81).
- Prevented panics when initializing spring animations with non-positive or invalid mass, damping, or stiffness (#82).
- Validated ducked audio parameters immediately upon Rhai script evaluation (#83).
- Preserved frame-varying volume keyframes during CLI native scene audio track inference (#84).
- Rebased nested scene audio start times through enclosing sequence emitters (`SceneSequence`) (#85).
- Parsed media metadata using the longest known track duration (#76).
- Preferred average frame rate (`avg_frame_rate`) over nominal frame rate (`r_frame_rate`) for variable frame rate (VFR) video containers with automatic fallback (#77).
- Renderer readiness check requires explicit successful health status before initiating render jobs (#75).

### Security

- Upgraded `rustls` to `0.23.45` to resolve TLS handshake message processing vulnerability RUSTSEC-2026-0285.

### Known limitations

- Remotion 4.0.495 compatibility gaps remain tracked in issues #4 and #5.
- Rust dependency advisories involving the Tauri, GLib, and WebKit version graph remain tracked in issue #32.

## 0.2.0 - 2026-09-24

### Fixed

- Native and GPU project renders preserve timeline clips, and saved project asset paths remain portable.
- Browser timeline hooks are scoped to each clip, and overlapping clips composite at the requested frame size.
- Partial exports honor their requested frame ranges and report progress; audio volume keyframes follow composition time.
- Concurrent render jobs use isolated temporary directories.
- Remote asset downloads reject unsafe destinations, revalidate redirects, and enforce per-asset and per-project byte limits.
- Studio's Tauri webview blocks external and lookalike-origin navigation while allowing the packaged app and local development server.

### Release

- Publish `rust-motion-project` and `rust-motion-charts` with the crates.io package graph. The release workflow checks its ordered package list against Cargo metadata.
- Build and publish Python wheels and the source distribution to PyPI from the same version tag.

### Known limitations

- Remotion 4.0.495 compatibility gaps remain tracked in issues #4 and #5.
- Rust dependency advisories involving the Tauri, GLib, and WebKit version graph remain tracked in issue #32.
