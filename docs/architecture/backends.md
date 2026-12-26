# Backend Capabilities and Compatibility Matrix

Rust Motion provides a multi-backend rendering architecture designed around deterministic evaluation, explicit tier contracts, and zero hidden fallbacks.

## 1. Backend Tiers

| Backend | Tier | Release Status | Determinism Guarantee | Primary Use Case |
| :--- | :--- | :--- | :--- | :--- |
| **`native`** | **Reference (Tier 1)** | **Supported (Production Ready)** | **100% Deterministic (Bit-exact CPU)** | Default CLI & server renders, CI/CD, headless automated pipelines |
| **`browser`** | **Compatibility (Tier 2)** | **Supported with Fallback** | Browser engine dependent | Complex Web/DOM animations, Remotion parity, Three.js/WebGL exports |
| **`auto`** | **Hybrid Orchestrator** | **Supported (Production Ready)** | Dynamic by sub-scene and machine | Automatic routing: the GPU backend when a hardware adapter works (otherwise Native) for motion graphics/subtitles, Chromium for Web/3D |
| **`gpu`** | **Accelerated (Tier 2)** | **Supported** | Hardware- & driver-dependent | Scenes made of shapes, text, images, video and the effects listed in section 3.2 |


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
| **Video Decoding** | H.264 and HEVC in MP4/MOV | Same | Same | Built-in decoders; other codecs and containers are not supported, see [media support](../user-guide/media-support.md) |
| **Lottie Vector Animations** | Supported | CPU Pre-raster | Supported | Headless vector rasterizer |
| **GIF Animations** | Supported | Supported | Supported | Frame-indexed playback |
| **Custom WGSL `Shader`** | Placeholder gradient; the source is not run | Runs the source | Not supported | See [ADR 0008](../adr/0008-shader-output-is-outside-the-cpu-oracle.md) |
| **Audio Keyframes & Mixing** | Supported | Supported (mixed on the CPU) | Supported | Mixed in Rust, encoded as AAC-LC into MP4 |
| **Filter Effects** | All filters | Opacity, Brightness, Contrast, Saturation, Grayscale, Invert, HueRotate, Tint, Duotone, ColorGrading, Vignette, `Blur`, `BoxBlur`, `Lut3D`, `ChromaticAberration`, `Twirl`, `Pinch`, `Spherize`, `Ripple`, `SurfaceBlur` (`r <= 16`), `UnsharpMask`/`HighPass`/`SmartSharpen` (`r <= 24`), `RadialBlur`, `DirectionalMotionBlur`, `CameraMotionBlur`, `LensCorrection`, `DisplacementMap`, `OpticalGlow`, `FilmEmulation`, and layer drop shadows (`SceneShadow`), including arbitrary chains and blend modes | Supported | See section 3.2 |
| **Blend Modes** | All | All 25 W3C/PSD modes (`Normal`, `Multiply`, `Screen`, `Darken`, `Lighten`, `Overlay`, `HardLight`, `ColorDodge`, `ColorBurn`, `SoftLight`, `Difference`, `Exclusion`, `LinearBurn`, `LinearDodge`, `VividLight`, `LinearLight`, `PinLight`, `HardMix`, `Subtract`, `Divide`, `DarkerColor`, `LighterColor`, `Hue`, `Saturation`, `Color`, `Luminosity`), inline and on offscreen layers (with `clip`/`mask`, all 4 `MaskMode`s, and `TrackMatte`) | Supported | `PassOp::Composite` and inline `Multiply` match W3C premultiplied formulas |
| **Transforms & Nodes** | Supported | 2D affine transforms, `NullObject`, `TrackMatte` (all 4 modes), `Scene3D` (depth-buffered pass, see section 3.2), `AnimatedStroke` (cached RGBA patch), `NonZero` and single-component `EvenOdd` (`Join`-linked) `VectorShape` GPU meshes, non-inverted boolean / multi-component `EvenOdd` `VectorShape` (cached RGBA patch), inverted `VectorShape` (fill mask + `AlphaInverted` compute, or a CPU-rasterized patch when nested or faded), top-level and nested `FractalNoise` (single-child, multi-child, rotated/scaled, filtered/clipped/masked/shadowed containers) | Supported | 2D affine transforms |

---

## 3. Detailed Backend Specifications

### 3.1 `native` — The 1.0 Reference Backend

- **Engine**: Pure Rust CPU rasterizer powered by `tiny-skia`, `cosmic-text`, and software encoders.
- **Determinism**: Fully deterministic across sequential, reverse, random-seek, repeated, and concurrent rendering. The same logical frame index always produces identical pixel output.
- **Dependencies**: None external. Zero GPU or display server required (runs seamlessly in headless Docker containers, GitHub Actions, AWS Lambda).
- **Concurrency**: Parallel worker pool with work-stealing frame dispatch.
- **Recommended for**: All production programmatic video generation workflows.

### 3.2 `gpu` — Accelerated WGPU Backend

- **Engine**: `wgpu` 22, using only the primary graphics APIs: Metal on macOS, Vulkan on Linux, Direct3D 12 or Vulkan on Windows. The OpenGL backend is never selected because the renderer needs compute shaders and storage buffers in vertex shaders. `WGPU_BACKEND` (for example `vulkan`, `dx12`, `metal`) and `WGPU_POWER_PREF` override the defaults.
- **Availability**: the `gpu` Cargo feature is off for library builds. The release CLI binaries and the Python wheels are built with it. Without a usable adapter (headless CI, containers, no driver) the backend fails to initialize; it does not render in software by accident.
- **Architecture**:
  - Double-buffered command submission and readback pipeline for `render_stream`, with lazy pipeline initialization (`OnceLock`), lazy `GpuFrameResources` / readback buffers, and opt-in disk persistence for `wgpu::PipelineCache` (`RMPC`).
  - Canonical `PlanCache` (LRU, invalidated on scene/device changes), byte-budgeted LRU `DagTexturePool` (default 128 MiB), opt-in hysteresis-guarded `AdaptiveScheduler`, and fatal `device_lost` handling.
  - GPU texture cache for images and video frames, and a text atlas that holds each rendered string. The atlas is reset between frames when it fills up, so text that changes every frame stays on the GPU. When one frame holds more text than the atlas (dense text at 4K, for example), the atlas doubles, from 2048² up to 8192² or the adapter's texture limit, instead of sending the frame to the CPU.
  - Layer effects are encoded back to back and the host waits only for the final readback.
  - `PassOp::Composite` executes `Normal` directly and all other 24 W3C/PSD blend modes through a lazy premultiplied backdrop-blend pipeline (`fs_premultiplied_blend`), unlocking GPU offscreen compositing for blended media layers (`Image`, `Video`, `Lottie`, `Gif`, `Emoji`, `VectorShape`, `AnimatedStroke`), overlapping translucent texture layers anywhere in a scene, and blended/faded `Blur` and `Lut3D` layers.
  - In `render_stream`, frames with layer effects or bounded CPU islands are pipelined like plain frames: the stream submits the frame's passes, queues the copy into a ring readback buffer and moves on to the next frame, so readback overlaps later work. Intermediate textures are pooled per frame size; a pooled texture is cleared when the pass that first writes it does not cover all of it. Bounded CPU islands of such frames render on worker threads, several frames at a time, and each frame goes to the GPU when its islands are ready.
  - A top-level `FractalNoise` node is a compute pass, not a CPU island: the shader ports the CPU generator (same hashes, octaves and rounding), so the GPU and CPU agree to within one level per channel.
  - A `Shader` node runs its WGSL anywhere in a scene: the shader is drawn into a texture that the raster pass samples like an image. The CPU reference cannot run shader source and draws a placeholder gradient, so shader output differs between the backends ([ADR 0008](../adr/0008-shader-output-is-outside-the-cpu-oracle.md)); a render that does so warns once. Every backend rejects source that does not compile ([ADR 0010](../adr/0010-shader-sources-are-checked-on-every-backend.md)).
  - Layers, groups and track mattes nest without limit. A layer that composites (opacity, blend mode, clip, mask, filters or shadow) is drawn on a surface of its own and composited once; the single raster pass applies an effect itself only when nothing the layer draws overlaps.
  - `Scene3D` viewports are drawn on the GPU from the same draw data as the CPU reference rasterizer: reverse Z, 4× MSAA resolved into the viewport's own texture, the reference shading model and shadow maps in a depth array. The multisampled attachments and shadow maps are kept between frames, and a frame uploads only its own geometry, lights and materials. Each viewport is its own pass, composited over what is behind it, also when it sits in groups or opaque layers. The CPU draws it instead when it is rotated, skewed or flipped by a group, or shares a translucent, masked, clipped, filtered, shadowed or blended layer with other content; inside a layer that costs a bounded CPU island. When content after a viewport uses a blend mode, the viewports are not separated from their groups at all, so that the blend still sees them. The Metal backend (`--backend metal`, macOS builds with the `metal` feature) has its own version of this pass, compared with the CPU reference in the same way.
- **Selection policy**:
  - `--backend native` (the default) always uses the CPU rasterizer, which is the deterministic reference.
  - `--backend auto` uses the GPU when a hardware adapter initializes and renders on the native backend otherwise. A software adapter (lavapipe, WARP, SwiftShader) counts as unavailable. When `auto` settles for the CPU it prints the reason to stderr and reports it as `backend_fallback_reason` in the `--json` render result.
  - `--backend gpu` never degrades silently: if no adapter works the command fails with the reason. A software adapter is accepted and a warning is logged.
  - `rust-motion doctor` and `rust-motion inspect --backends` show the adapter, graphics API, device type and driver.
- **Per-frame CPU fallback**: scenes the GPU path does not implement are rendered by the CPU rasterizer on worker threads while later frames continue, and the frames reach the encoder in order. Every such frame is counted (`cpu_fallback_frames` in the render statistics) with the last reason available as `last_cpu_fallback_reason()`. A scene (or bounded halo-aware CPU island) uses the CPU when it contains any of:
  - a layer filter outside the capability matrix (for example `Inpaint` or `WasmPlugin`). The filters that still need the CPU are pinned in `wgpu_backend/coverage_tests.rs`;
  - a `Scene3D` viewport that cannot get a pass of its own (see above) and cannot be drawn as a bounded island, such as one under a rotating group;
  - a frame, or a picture drawn in it, larger than the adapter's maximum texture size.
  A scene that falls back on every frame renders at CPU speed, and on the GPU path those frames use worker threads instead of the native backend's frame-parallel renderer, so `--backend native` can be faster for such compositions. Check `cpu_fallback_frames` before choosing.
- **Errors**: an error the device reports or `wgpu` panics with during a render, such as running out of memory, fails that render with `GPU error: ...` (`RasterError::Gpu`), and no frame rendered after it reaches the encoder. The backend then refuses further renders, because a rejected texture can stay in its caches; create a new one. `--backend auto` renders again on the native backend and reports the reason; `--backend gpu` and `--strict-gpu` report the error.
- **Fallback categories**: `WgpuBackend::fallback_breakdown()` counts whole-frame fallbacks as `texture_limit`, `offscreen_composite` or `unsupported_content`. Frames that render on the GPU with a bounded CPU island are counted apart, in `cpu_island_frames()`. With `--json`, a GPU render adds a `gpu` object to the result: the adapter, `gpu_frames`, `cpu_fallback_frames`, the breakdown under `fallback`, the last reason, and the island counts.
- **Strict GPU mode**: `--strict-gpu`, `RenderControl::with_strict_gpu` or `WgpuBackend::with_strict_gpu`. A frame that would use the CPU fallback or a CPU island fails with `RasterError::Frame`, which names the category and reason, instead of rendering. The CLI also refuses strict mode when the render would not use the GPU backend, and when the adapter is a software one. Use it to check that a composition is fully GPU-accelerated before relying on it.
- **Driver Caveats**: Driver-level floating point rounding differences may cause sub-pixel differences between different GPU hardware vendors (e.g. Apple Silicon vs NVIDIA vs AMD). `tests/gpu_cpu_parity.rs` bounds the mean per-channel difference from the CPU render; it does not promise identical bytes.
- **Hardware**: verified on Apple Silicon (Metal) and NVIDIA (Vulkan). AMD and Intel GPUs have not been verified; `rust-motion doctor` shows the adapter in use, and `--backend native` renders the same scene without one.
- **Test coverage**: unit tests, the CPU/GPU parity tests and the differential tests run in CI on Linux (lavapipe) and Windows (WARP) with `RUST_MOTION_REQUIRE_GPU=1`, so a missing driver fails the job. Software adapters verify correctness only; they say nothing about hardware speed. The macOS job runs them when the runner exposes a Metal device. Without an adapter the tests print a skip notice and pass, so a plain `cargo test` works everywhere.
- **Conformance suite**: `tests/conformance` renders fixtures for geometry, text, transforms, clipping, masks, alpha, blend modes, color filters, images, video and mixed fallback scenes on each backend, compares them with the CPU reference using per-operation tolerances, and checks hand-computed pixels, frame-order independence, cancellation and unsupported sizes. Set `RUST_MOTION_CONFORMANCE_DIR` to collect a JSON report per backend and diff images; CI uploads them as `conformance-*` artifacts.
- **Known differences**: none recorded. A bug the suite finds is listed in `tests/conformance/known.rs` until it is fixed.
  - The GPU scales images and video frames bilinearly, while the CPU resamples images with Lanczos3 and video with a triangle filter. Hard edges in a scaled image can differ by a few levels; the conformance tolerances allow for it.
  - Glyph and shape edges are not placed identically: they can sit about a pixel apart, so single pixels along an edge can differ strongly while filled areas agree.
  - `Darken` and `Lighten` read the destination, so each run of such draws ends the render pass and copies the frame once. Frames without them are unaffected.
- **Measuring**: the `gpu_profile` example; see [Benchmarks](../performance/benchmarks.md#gpu-benchmark).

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
