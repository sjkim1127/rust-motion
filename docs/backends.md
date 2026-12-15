# Backend Capabilities and Compatibility Matrix

Rust Motion provides a multi-backend rendering architecture designed around deterministic evaluation, explicit tier contracts, and zero hidden fallbacks.

## 1. Backend Tiers

| Backend | Tier | Release Status | Determinism Guarantee | Primary Use Case |
| :--- | :--- | :--- | :--- | :--- |
| **`native`** | **Reference (Tier 1)** | **Supported (Production Ready)** | **100% Deterministic (Bit-exact CPU)** | Default CLI & server renders, CI/CD, headless automated pipelines |
| **`browser`** | **Compatibility (Tier 2)** | **Supported with Fallback** | Browser engine dependent | Complex Web/DOM animations, Remotion parity, Three.js/WebGL exports |
| **`auto`** | **Hybrid Orchestrator** | **Supported (Production Ready)** | Dynamic by sub-scene and machine | Automatic routing: the GPU backend when a hardware adapter works (otherwise Native) for motion graphics/subtitles, Chromium for Web/3D |
| **`gpu`** | **Accelerated (Tier 2)** | **Experimental** | Hardware- & driver-dependent | Scenes made of shapes, text, images, video and the effects listed in section 3.2 |


---

## 2. Capability Matrix

| Feature / Primitive | `native` (CPU) | `gpu` (WGPU) | `browser` (Node/Chromium) | Notes |
| :--- | :---: | :---: | :---: | :--- |
| **Rectangles & Rounded Borders** | Supported | Supported | Supported | Native uses tiny-skia; GPU uses WGSL shaders |
| **Circles, Ellipses & Polygons** | Supported | Supported | Supported | Vector rasterization |
| **SVG Paths & Bezier Curves** | Supported | Supported | Supported | Native path flattening |
| **Linear & Radial Gradients** | Supported | Supported | Supported | Normalized UV space |
| **Text Layout & Shaping** | Supported | Via Glyph Atlas | Supported | Native uses Cosmyic/Fontdue; GPU uses texture atlas |
| **Image Decoding (PNG, JPG, WebP)**| Supported | Supported | Supported | Native image cache; GPU texture cache |
| **Video Decoding** | H.264 and HEVC in MP4/MOV | Same | Same | Built-in decoders; other codecs and containers (WebM, MKV, VP9, AV1) need the optional `ffmpeg-cli` feature, see [media support](media-support.md) |
| **Lottie Vector Animations** | Supported | CPU Pre-raster | Supported | Headless vector rasterizer |
| **GIF Animations** | Supported | Supported | Supported | Frame-indexed playback |
| **Audio Keyframes & Mixing** | Supported | Supported (mixed on the CPU) | Supported | Mixed in Rust, encoded as AAC-LC into MP4 |
| **Filter Effects** | All filters | Opacity, Brightness, Contrast, Saturation, Grayscale, Invert, HueRotate, Tint, Duotone, ColorGrading, Vignette, and a single Blur; other filters render that frame on the CPU | Supported | See section 3.2 |
| **Transforms (Rotate, Scale, 3D)** | Supported | 2D transforms; `Scene3D` renders on the CPU; top-level `FractalNoise` is generated on the GPU | Supported | 2D affine transforms |

---

## 3. Detailed Backend Specifications

### 3.1 `native` — The 1.0 Reference Backend

- **Engine**: Pure Rust CPU rasterizer powered by `tiny-skia`, `cosmic-text`, and software encoders.
- **Determinism**: Fully deterministic across sequential, reverse, random-seek, repeated, and concurrent rendering. The same logical frame index always produces identical pixel output.
- **Dependencies**: None external for H.264 MP4 output with AAC audio; FFmpeg only in `ffmpeg-cli` builds for extra codecs. Zero GPU or display server required (runs seamlessly in headless Docker containers, GitHub Actions, AWS Lambda).
- **Concurrency**: Parallel worker pool with work-stealing frame dispatch.
- **Recommended for**: All production programmatic video generation workflows.

### 3.2 `gpu` — Accelerated WGPU Backend

- **Engine**: `wgpu` 22, using only the primary graphics APIs: Metal on macOS, Vulkan on Linux, Direct3D 12 or Vulkan on Windows. The OpenGL backend is never selected because the renderer needs compute shaders and storage buffers in vertex shaders. `WGPU_BACKEND` (for example `vulkan`, `dx12`, `metal`) and `WGPU_POWER_PREF` override the defaults.
- **Availability**: the `gpu` Cargo feature is off for library builds. The release CLI binaries and the Python wheels are built with it. Without a usable adapter (headless CI, containers, no driver) the backend fails to initialize; it does not render in software by accident.
- **Architecture**:
  - Double-buffered command submission and readback pipeline for `render_stream`.
  - GPU texture cache for images and video frames, and a text atlas that holds each rendered string. The atlas is reset between frames when it fills up, so text that changes every frame stays on the GPU. When one frame holds more text than the atlas (dense text at 4K, for example), the atlas doubles, from 2048² up to 8192² or the adapter's texture limit, instead of sending the frame to the CPU.
  - Layer effects are encoded back to back and the host waits only for the final readback.
  - In `render_stream`, frames with layer effects or bounded CPU islands are pipelined like plain frames: the stream submits the frame's passes, queues the copy into a ring readback buffer and moves on to the next frame, so readback overlaps later work. Intermediate textures are pooled per frame size; a pooled texture is cleared when the pass that first writes it does not cover all of it. Bounded CPU islands of such frames render on worker threads, several frames at a time, and each frame goes to the GPU when its islands are ready.
  - A top-level `FractalNoise` node is a compute pass, not a CPU island: the shader ports the CPU generator (same hashes, octaves and rounding), so the GPU and CPU agree to within one level per channel.
- **Selection policy**:
  - `--backend native` (the default) always uses the CPU rasterizer, which is the deterministic reference.
  - `--backend auto` uses the GPU when a hardware adapter initializes and renders on the native backend otherwise. A software adapter (lavapipe, WARP, SwiftShader) counts as unavailable. When `auto` settles for the CPU it prints the reason to stderr and reports it as `backend_fallback_reason` in the `--json` render result.
  - `--backend gpu` never degrades silently: if no adapter works the command fails with the reason. A software adapter is accepted and a warning is logged.
  - `rust-motion doctor` and `rust-motion inspect --backends` show the adapter, graphics API, device type and driver.
- **Per-frame CPU fallback**: scenes the GPU path does not implement are rendered by the CPU rasterizer on worker threads while later frames continue, and the frames reach the encoder in order. Every such frame is counted (`cpu_fallback_frames` in the render statistics) with the last reason available as `last_cpu_fallback_reason()`. A scene is rendered on the CPU entirely when it contains any of:
  - a layer filter other than those in the capability matrix, or a layer shadow;
  - `Scene3D`, `AnimatedStroke` or `VectorShape` nodes, or `FractalNoise` inside a group or layer;
  - a blend mode other than Normal, Multiply, Screen, Darken and Lighten;
  - a frame larger than the adapter's maximum texture size.
  A scene that falls back on every frame renders at CPU speed, and on the GPU path those frames use worker threads instead of the native backend's frame-parallel renderer, so `--backend native` can be faster for such compositions. Check `cpu_fallback_frames` before choosing.
- **Fallback categories**: `WgpuBackend::fallback_breakdown()` counts whole-frame fallbacks as `texture_limit`, `offscreen_composite` or `unsupported_content`. Frames that render on the GPU with a bounded CPU island are counted apart, in `cpu_island_frames()`. With `--json`, a GPU render adds a `gpu` object to the result: the adapter, `gpu_frames`, `cpu_fallback_frames`, the breakdown under `fallback`, the last reason, and the island counts.
- **Strict GPU mode** (experimental): `--strict-gpu`, `RenderControl::with_strict_gpu` or `WgpuBackend::with_strict_gpu`. A frame that would use the CPU fallback or a CPU island fails with `RasterError::Frame`, which names the category and reason, instead of rendering. The CLI also refuses strict mode when the render would not use the GPU backend, and when the adapter is a software one. Use it to check that a composition is fully GPU-accelerated before relying on it.
- **Driver Caveats**: Driver-level floating point rounding differences may cause sub-pixel differences between different GPU hardware vendors (e.g. Apple Silicon vs NVIDIA vs AMD). `tests/gpu_cpu_parity.rs` bounds the mean per-channel difference from the CPU render; it does not promise identical bytes.
- **Test coverage**: unit tests, the CPU/GPU parity tests and the differential tests run in CI on Linux (lavapipe) and Windows (WARP) with `RUST_MOTION_REQUIRE_GPU=1`, so a missing driver fails the job. Software adapters verify correctness only; they say nothing about hardware speed. The macOS job runs them when the runner exposes a Metal device. Without an adapter the tests print a skip notice and pass, so a plain `cargo test` works everywhere.
- **Conformance suite**: `tests/conformance` renders fixtures for geometry, text, transforms, clipping, masks, alpha, blend modes, color filters, images, video and mixed fallback scenes on each backend, compares them with the CPU reference using per-operation tolerances, and checks hand-computed pixels, frame-order independence, cancellation and unsupported sizes. Set `RUST_MOTION_CONFORMANCE_DIR` to collect a JSON report per backend and diff images; CI uploads them as `conformance-*` artifacts.
- **Known differences**: none recorded. A bug the suite finds is listed in `tests/conformance/known.rs` until it is fixed.
  - The GPU scales images and video frames bilinearly, while the CPU resamples images with Lanczos3 and video with a triangle filter. Hard edges in a scaled image can differ by a few levels; the conformance tolerances allow for it.
  - `Darken` and `Lighten` read the destination, so each run of such draws ends the render pass and copies the frame once. Frames without them are unaffected.
- **Measuring**: the `gpu_profile` example writes a JSON benchmark artifact:

  ```sh
  cargo run --release -p rust-motion-rasterizer --features gpu --example gpu_profile -- \
      --resolutions 720p,1080p,4k --frames 30 --runs 3 --out gpu-bench.json
  ```

  - **Scenes**: vector shapes, text, images, a GPU blur layer, a GPU color effect, GPU fractal noise, a bounded CPU island (`Scene3D`) and a whole-frame CPU fallback. `--scenes` picks a subset.
  - **Runs**: each scene and resolution gets a cold run on fresh backends (GPU device creation is reported apart as `init_ms`), then `--runs` warm runs paired with the same inputs. Pairs alternate which backend goes first. The GPU side goes through `render_stream`, like `--backend gpu`. The CPU side renders frames in parallel on every core, like `--backend native`.
  - **Per run**: wall-clock FPS, frame-time p50/p95, upload and readback bytes, GPU frame coverage, fallback categories, CPU island area, GPU execution time from timestamp queries when the adapter has them, and the full stage profile.
  - **Stages**: `stages_p50_ms` gives the per-frame p50 of each host-side stage. `scene_compile` is turning the scene into draw lists or a pass plan, `encode_submit` is recording and submitting GPU commands, `cpu_render` is CPU fallback and island rendering, and `submission_wait` is waiting for the GPU. Stages of frames in flight overlap, so they need not add up to the frame interval.
  - `--resolutions 8k` adds 7680×4320. It is not in the default set because the CPU reference is slow at that size.
  - **Metadata**: commit, build profile, features, OS, architecture and adapter. Video encoding and hardware utilization are not measured, and the artifact says so.
  - **Summary**: a case is called `gpu_faster` or `cpu_faster` only with at least three warm pairs whose FPS ranges are more than 5% apart. Otherwise it is `inconclusive`.

  CI runs a short 720p pass on lavapipe and WARP and uploads it with the conformance artifacts. Those numbers check that the benchmark works; they say nothing about speed.

### 3.3 `browser` — Headless Browser & WebCodecs

- **Engine**: Headless Node.js process orchestrating Chromium workers via WebSocket / IPC.
- **Protocol**: Frame buffer transfer via shared memory or base64 WebCodecs packets.
- **Fallback Policy**: If Node.js or Chromium is missing from the environment, the CLI exits with exit code `3` (`EXIT_MISSING_DEPENDENCY`) or falls back to native when requested with `--fallback`.
- **Use Case**: Rendering web-first Remotion compositions or DOM-heavy layouts.

---

## 4. Conformance & Determinism Rules

1. **Frame Invariance**: Calling `render(frame_n)` must return the exact same image whether it was preceded by `frame_n - 1`, `frame_n + 10`, or no prior frames.
2. **State Isolation**: Stateful elements (such as particle emitters, physics engines, or springs) must be pure functions of the timestamp / frame number, never maintaining hidden mutable accumulators across render calls.
3. **Graceful Fallback**: Unsupported backend operations must never panic; they must record a structured fallback event and execute the reference fallback pipeline.
