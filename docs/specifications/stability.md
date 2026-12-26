# Rust Motion 2.x Stability & Compatibility Policy

## 1. Product Promise

> **Rust Motion is a stable, deterministic, browser-free programmatic video rendering platform for Rust, Python, and coding agents, with optional browser and GPU backends for explicitly documented capabilities.**

Throughout the `2.x` release series, Rust Motion guarantees semantic versioning (SemVer 2.0.0) compliance for external consumers building projects against the public Rust API, Python bindings, CLI, and project file schemas.

---

## 2. API Surface Classification

Rust Motion explicitly delineates between **Stable Public APIs**, **Experimental Capabilities**, and **Internal Implementation Details**.

### 2.1 Stable Public Surfaces (Guaranteed throughout 2.x)

Changes to these surfaces will be strictly backward-compatible across minor and patch releases (`2.x.y`):

| Surface | Modules / Crates | Scope |
|---|---|---|
| **Core Types** | `rust-motion-rasterizer` | `Scene`, `SceneNode`, `SceneFilter`, `Transform2D`, `Color`. |
| **Composition** | `rust-motion-composition` | Composition emitters (`SceneEmitter`), temporal containers (`SceneSequence`, `SceneSeries`, `SceneLoop`, `SceneTransitionSeries`), and named markers (`TimeEvent`, `NamedTimeEvent`). |
| **Media Emitters** | `rust-motion-media` | Native media nodes (`SceneVideo`, `SceneAudio`, `SceneImage`, `SceneGif`), and media metadata probing. |
| **Project Schema** | `rust-motion-project` | `Project`, `ProjectSettings`, `Track`, `Clip`, `Asset`, `NamedTimeEvent`, project file loading, editing, saving, and local asset resolution. |
| **Renderer** | `rust-motion-renderer` | Headless render invocation, render options, frame progress callbacks, and cancellation signals. |
| **GPU backend** | `rust-motion-rasterizer` (`gpu` feature), `rust-motion-cli` | `WgpuBackend` as a `RasterizerBackend`, its options and errors, `--backend gpu` and `--strict-gpu`. It matches the CPU reference within the conformance tolerances, not byte for byte ([ADR 0012](../adr/0012-the-wgpu-backend-is-supported.md)). |
| **CLI** | `rust-motion-cli` (`rust-motion`) | Stable commands: `render`, `render-project`, `validate`, `inspect`, `doctor`, `probe`, `serve`. Stable JSON modes and exit codes. |
| **Python Bindings** | `rust-motion` (PyPI) | Python module exports, composition contexts, project rendering functions, and CLI invocation. |

### 2.2 Experimental Capabilities

Features marked experimental may evolve across minor releases based on community feedback. They require explicit flags or module access:

- **APIs that name `wgpu` types** (`WgpuBackend::render_frame_gpu`, `WgpuBackend::render_stream_gpu` and `shader::WgpuShaderRunner`): they follow the `wgpu` version, so a minor release that upgrades `wgpu` can change them ([ADR 0012](../adr/0012-the-wgpu-backend-is-supported.md)).
- **Browser Worker Transport (`web_backend`)**: Headless WebCodecs execution via external browser workers.
- **Remotion Compatibility Bridge (`rust-motion remotion ...`)**: Delegates bundling and rendering to the official Remotion packages installed in a user project via Node.js. It requires Node.js, Remotion and Remotion's browser prerequisites; the native Rust renderer is not used in this mode. See [Remotion compatibility bridge](../user-guide/remotion-compat.md).
- **Remotion Transpiler (`rust-motion migrate`)**: Heuristic migration scaffolding for Remotion `.tsx` files.
- **MCP server library (`rust-motion-mcp`)**: the whole Rust API of the crate, including `McpServer`,
  `ToolProvider`, `ToolDef` and the session types. It is published so that the CLI can depend on it
  and may change in minor releases.
- **Experimental CLI flags**: Any argument prefixed or documented with `[EXPERIMENTAL]`.
- **VEX vector IR (`rust-motion-vex`, `rust-motion vector ...`)**: Typed vector graphics and motion
  HIR, DSL/JSON front ends, compiler, frame evaluator and VEX v1 binary container. P0 exposes
  validation, canonical formatting, compilation, inspection and preview-draw evaluation; rendering
  into the native scene pipeline and the standalone format/SDK are later milestones. The name VEX
  is a working codename. See [the VEX v1 specification](vex-v1.md).

### 2.3 Internal Implementation Details

The following are private and may change without notice:
- Internal memory cache key schemas and internal layout representations.
- Transient temporary directories and inter-process pipes.
- Private helper functions not exported at crate roots.

---

## 3. Deprecation Policy

Before any stable API is removed or replaced in future major versions:
1. The API will be marked `#[deprecated]` with a clear deprecation message and migration pointer in at least one minor release prior to removal.
2. The alternative API will be available in the same release.
3. No stable API will be removed during the `2.x` lifecycle.

Version 2.0.0 broke with 1.x in the ways listed under "Breaking changes" in the
[changelog](../../CHANGELOG.md). The removed TypeScript SDK and `ffmpeg-cli` backend were not
deprecated in an earlier release first.

---

## 4. Supported Platforms & Toolchains

### 4.1 Minimum Supported Rust Version (MSRV)
- **Rust 1.92** or newer; a dependency of the rasterizer requires it. CI builds with the version in `rust-toolchain.toml`.
- MSRV bumps will only occur in minor version releases (`2.x.0`) with clear release notes.

### 4.2 Python Compatibility
- Supported Python versions: **Python 3.10, 3.11, 3.12, 3.13**.
- Both source distribution (`sdist`) and pre-compiled wheels for supported platforms.

### 4.3 Operating Systems & Architectures
- **Linux**: `x86_64-unknown-linux-gnu` (glibc 2.17+ / manylinux2014), `aarch64-unknown-linux-gnu`.
- **macOS**: `x86_64-apple-darwin` (macOS 11+), `aarch64-apple-darwin` (Apple Silicon, macOS 11+).
- **Windows**: `x86_64-pc-windows-msvc` (Windows 10+).

### 4.4 External Runtime Dependencies
- No external program is required or used for native Rust/Rhai/Python renders. H.264 MP4 output (with AAC audio), RMLC lossless (`.rmlc`) output, H.264 and HEVC MP4 input, still images and the pure-Rust codec crates (`rust-motion-h264enc`, `rust-motion-h264dec`, `rust-motion-hevc`, `rust-motion-aacenc`, `rust-motion-apv`, `rust-motion-dng`, `rust-motion-mxf`) are all built in. See [Codec and container support](../user-guide/media-support.md).
- The optional Remotion compatibility bridge (`rust-motion remotion ...`) needs Node.js 18+, `@remotion/bundler` and `@remotion/renderer` installed in the user's project (plus Remotion's browser and media prerequisites). Those are not required by the default build and are not bundled with Rust Motion; see [Remotion compatibility bridge](../user-guide/remotion-compat.md).

## 5. Compatibility & Reference Matrix
- See [`docs/specifications/compatibility-matrix.md`](compatibility-matrix.md) for the complete Remotion 4.0.495 / 4.0.535 package compatibility table, Motion Canvas / Manim / MoviePy / Blender VSE gap closure inventory, and the native pure-Rust creative suite module directory.
