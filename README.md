<p align="center">
  <b>English</b> | <a href="README.ko.md">한국어</a> | <a href="README.ja.md">日本語</a> | <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/logo-dark.svg" />
    <img src="./assets/logo.svg" alt="Rust Motion" width="560" />
  </picture>
</p>

<p align="center">
  <b>A deterministic, browser-free engine for programmatic video. Describe frames in Rust, Rhai, Python, or WebAssembly and render them with a native multi-threaded rasterizer; existing Remotion projects can run through an optional delegated bridge.</b>
</p>

<p align="center">
  <a href="https://github.com/rust-motion/rust-motion/actions/workflows/ci.yml"><img src="https://github.com/rust-motion/rust-motion/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="#license"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-4ec9b0?style=flat-square" alt="License" /></a>
  <img src="https://img.shields.io/badge/version-2.0.0-6c63ff?style=flat-square" alt="Version 2.0.0" />
  <a href="docs/specifications/stability.md"><img src="https://img.shields.io/badge/API-SemVer%202.x-22c55e?style=flat-square" alt="SemVer 2.x" /></a>
</p>

<p align="center">
  <img src="./assets/showcase.gif" alt="Rust Motion showcase: the logo and title spring in, a code card plots spring(frame, fps) while a square follows the value, and a timeline playhead runs underneath" width="720" />
  <br />
  <sub>This banner is a single Rhai script, <a href="./examples/showcase.rhai"><code>examples/showcase.rhai</code></a>,
  rendered natively at 1080p60 (300 frames).
  <a href="./assets/showcase.mp4">MP4</a> ·
  <a href="./scripts/make-showcase.sh">how it is generated</a></sub>
</p>

---

## Why Rust Motion

Rust Motion turns a function of a frame number into video. It does not drive a web browser: each frame is built as a typed scene graph and rasterized natively, then encoded by a built-in encoder. H.264 MP4 output needs no external program.

- **No browser.** No Chromium, Puppeteer, or Electron. Start-up is a process launch, and a render is a single native process.
- **Deterministic.** The CPU rasterizer (`tiny-skia`) is the reference implementation: the same frame index always produces the same pixels, whether rendered sequentially, in reverse, or at random. See [Backend Capabilities](docs/architecture/backends.md).
- **Parallel.** Frames are rasterized concurrently across threads and encoded in order. An optional `wgpu` GPU backend and hardware encoders (VideoToolbox, NVENC) are available.
- **Many front ends, one engine.** Rust, Rhai scripts, Python and WebAssembly all produce the same `Scene` IR. Existing Remotion projects use an optional delegated bridge instead.
- **Batteries included.** Animation (interpolation, springs, easing), transitions, noise, shapes and SVG paths, text fitting and layout, captions (SRT/VTT/Whisper/ASS), audio DSP, charts, and color tools are separate crates in this workspace.
- **Agent-friendly CLI.** JSON output modes, stable exit codes, a sandbox for media assets, and `validate` / `inspect` / `doctor` commands. See [CLI & Agent Reference](docs/user-guide/cli.md). `rust-motion skill install` teaches your coding agent to use it. With [`rust-motion mcp`](docs/user-guide/cli.md#313-mcp), an agent edits a project over MCP while you watch it in the browser.

### How it compares to Remotion

Rust Motion is not a drop-in replacement for Remotion. The two make different trade-offs:

| | Remotion | Rust Motion |
|---|---|---|
| Rendering | React renders DOM; headless Chromium captures frames | Scene graph rasterized natively (CPU, optional GPU) |
| What you can draw | Anything a browser can: full CSS, SVG, Canvas, web fonts, React libraries | What the Scene IR supports: shapes, paths, text, images, video, layers, filters, blend modes, Flexbox/Grid layout |
| Authoring | TSX / React components | Rust, Rhai, Python, or WebAssembly; existing Remotion projects can run through the optional delegated bridge |
| Runtime footprint | Node + Chromium | One native binary |
| Ecosystem | Large (Studio, Lambda, templates, community) | Young and small |

Choose Remotion when you need arbitrary web content or the React ecosystem. Choose Rust Motion when scenes can be expressed in its scene graph and you care about memory, start-up time, determinism, or running many renders per machine. Existing Remotion projects can still run almost unchanged through the optional [Remotion compatibility bridge](docs/user-guide/remotion-compat.md), which delegates to the official Remotion renderer and requires Node.js and Chromium only in that mode. See [Benchmarks](#benchmarks) for what has and has not been measured.

---

## Gallery

### Made with Rust Motion today

<p align="center">
  <img src="./assets/luna-moth-collage.jpg" alt="Collage of a luna moth with eyes on its wings above a stone arch, between a scalloped sky and a flower meadow" width="480" />
</p>

One Rhai script, [`examples/luna-moth-collage.rhai`](examples/luna-moth-collage.rhai), with WGSL shaders and no image files. It needs `--backend gpu`, because shaders only run there. From a checkout of this repository:

```bash
cargo run --release -p rust-motion-cli -- render \
  --script examples/luna-moth-collage.rhai --backend gpu \
  --width 1080 --height 1350 --fps 30 --duration 120 -o luna-moth.mp4
```

The result is a 4-second 1080x1350 video; the image above is its first frame, scaled down.

### Experimental 3D targets

These images are targets for future 3D work. They are rendered by the prototype renderers in [`examples/3d-art`](examples/3d-art), **not by the Rust Motion engine yet**, with no image, texture or mesh files.

| Hearts | Quill | Jelly |
|---|---|---|
| ![Rows of glossy inflated hearts](assets/3d-art/hearts.jpg) | ![Coils and ribbons of rolled paper](assets/3d-art/quill.jpg) | ![An iridescent jelly dome with a cherry](assets/3d-art/jelly.jpg) |
| **Glass** | **Flower cluster** | **Toy creature** |
| ![Floating clear glass shapes](assets/3d-art/glass.jpg) | ![A cluster of glossy toy flowers and blocks](assets/3d-art/flower-cluster.jpg) | ![A small toy creature holding a lollipop](assets/3d-art/toy-creature.jpg) |

How to run each project: [hearts and quill](examples/3d-art/hearts-quill/README.md), [jelly and glass](examples/3d-art/jelly-glass/README.md), [flower cluster and toy creature](examples/3d-art/toys/README.md).

---

## Status

Rust Motion follows [SemVer 2.x](docs/specifications/stability.md).

**Stable:** `Scene` / `SceneNode` types, `SceneEmitter` and the temporal containers (`SceneSequence`, `SceneSeries`, `SceneLoop`, `SceneTransitionSeries`), the project schema, the renderer API, the CLI commands `render`, `render-project`, `validate`, `inspect`, `doctor`, `probe`, `serve`, the `wgpu` GPU backend (`--backend gpu`; the CPU rasterizer stays the reference and the default), and the Python bindings.

**Experimental** (may change in minor releases):
- the browser worker backend (`--backend browser`),
- the optional Remotion compatibility bridge (`rust-motion remotion ...`), which delegates to Node.js and the Remotion packages installed in the user's project,
- `rust-motion migrate`, a heuristic scaffolder for Remotion `.tsx` files — treat its output as a starting point, not a faithful port.

---

## Installation

No external media tool is needed or used. H.264 video (with AAC audio) is encoded by built-in code, and H.264 and HEVC MP4 files are decoded by built-in code (progressive 8-bit 4:2:0 H.264; see the limits in [Codec and container support](docs/user-guide/media-support.md)). Animated GIF output (`--codec gif`, `.gif`) and lossless RGBA8 RMLC output (`--codec lossless`, `.rmlc`) are also built in. External players cannot read RMLC; the format is documented in the [RMLC v1 specification](docs/specifications/rmlc-v1.md). VP9, AV1 and ProRes output, WebM/MKV containers and H.265 output outside macOS are not supported. See [Codec and container support](docs/user-guide/media-support.md). Run `rust-motion doctor` to check your setup.

### CLI

```bash
# Prebuilt binary (installs to ~/.local/bin; set RUST_MOTION_INSTALL_DIR to change)
curl -fsSL https://raw.githubusercontent.com/rust-motion/rust-motion/main/scripts/install.sh | bash

# From crates.io
cargo install --locked rust-motion-cli

# Homebrew (macOS, Linux x86-64)
brew install rust-motion/tap/rust-motion
```

### Libraries

```bash
pip install rust-motion             # Python 3.10-3.13
```

For Rust, depend on the workspace crates you need (for example `rust-motion-composition` and `rust-motion-rasterizer`).

---

## Quick start

Render a composition from the built-in registry. This needs no other files:

```bash
rust-motion render --composition HelloWorld --output video.mp4
rust-motion list-compositions
```

Or download the Rhai example and its JSON props, and render them:

```bash
curl -fsSLO https://raw.githubusercontent.com/rust-motion/rust-motion/main/examples/hello.rhai
curl -fsSLO https://raw.githubusercontent.com/rust-motion/rust-motion/main/examples/hello-props.json
rust-motion render \
  --script hello.rhai \
  --props hello-props.json \
  --output hello.mp4 \
  --width 1280 --height 720 --fps 30 --duration 90
```

Useful flags: `--codec` (`h264`, `h265`, `vp9`, `av1`, `prores`, `gif`, `lossless`, `png`, `jpeg`, `webp`), `--crf`, `--preset`, `--hw-accel` (`auto` by default), `--concurrency`, `--frame-start` / `--frame-end`, `--audio <PATH>` (repeatable), and `--sandbox-root <DIR>` to restrict which directories media assets can be read from. Full reference: [docs/user-guide/cli.md](docs/user-guide/cli.md). For a guided walkthrough see the [Quickstart](docs/user-guide/quickstart.md) and [Hello World tutorial](docs/user-guide/hello-world.md).

---

## Authoring a video

All of these target the same engine. Pick the one that fits your workflow.

### Rhai scripts — templates without compiling

See the [Rhai script reference](docs/user-guide/rhai.md) for time units, text styling and fonts.

Sandboxed scripts for fast iteration and templating. This is `examples/hello.rhai`:

```rhai
fn render(ctx, props) {
    let output = scene();
    let width = ctx.width.to_float();
    let height = ctx.height.to_float();

    output.rect(0.0, 0.0, width, height, props.background);

    let content = scene();
    let x = interpolate(
        ctx.frame.to_float(),
        0.0,
        (ctx.duration - 1).to_float(),
        -120.0,
        width * 0.12
    );
    content.circle(width * 0.5, height * 0.5, 96.0, props.accent);
    content.text_bold(x, height * 0.48, props.title, 56.0, "#ffffff");
    content.text(x, height * 0.58, props.subtitle, 24.0, "#9ee7ff");

    output.group(content, 0.0, 0.0, 1.0, ctx.progress * 4.0, 1.0);
    output
}
```

Text boxes with automatic fitting and wrapping are also available:

```rhai
// x, y, width, height, text, font_size, min_font_size, max_lines, color, font_file, align
output.text_box(80.0, 120.0, 960.0, 200.0, props.title, 56.0, 24.0, 2, "#ffffff", "assets/Inter-Bold.ttf", "left");
```

### Rust — type-safe scenes

Implement `SceneEmitter` to describe one frame as a list of scene nodes:

```rust
use rust_motion_animation::interpolate::{interpolate, ExtrapolateType, InterpolateOptions};
use rust_motion_animation::spring::{spring, SpringConfig};
use rust_motion_composition::{CompositionError, SceneEmitter, SceneFrameContext};
use rust_motion_rasterizer::{Color, Scene, SceneNode};
use serde_json::Value;

pub struct IntroCard;

impl SceneEmitter for IntroCard {
    fn emit(
        &self,
        ctx: SceneFrameContext,
        _props: &Value,
        scene: &mut Scene,
    ) -> Result<(), CompositionError> {
        let opacity = interpolate(
            ctx.frame as f64,
            &[0.0, 30.0],
            &[0.0, 1.0],
            InterpolateOptions {
                extrapolate_right: ExtrapolateType::Clamp,
                ..Default::default()
            },
        ) as f32;
        let scale = spring(ctx.frame, ctx.composition.fps, SpringConfig::default()) as f32;

        scene.push(SceneNode::Rect {
            x: 100.0,
            y: 100.0,
            w: 400.0 * scale,
            h: 200.0 * scale,
            fill: Color::rgba(255, 230, 0, (opacity * 255.0) as u8),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 16.0,
        });
        Ok(())
    }
}
```

Compose emitters in time with `SceneSequence`, `SceneSeries`, `SceneLoop`, and `SceneTransitionSeries`, and lay out children with the Taffy-based `LayoutBox` (Flexbox and Grid).

### Remotion projects — optional delegated bridge

Existing Remotion projects can be rendered almost unchanged through the optional `rust-motion remotion` commands. They bundle and render with the official Remotion packages (`@remotion/bundler` and `@remotion/renderer`) installed in your project, via Node.js and Chromium, so React DOM, CSS, `staticFile`, `delayRender`, transitions and canvas/WebGL follow Remotion's own behaviour.

```bash
rust-motion remotion compositions src/index.ts
rust-motion remotion render src/index.ts --composition HelloWorld --output out/video.mp4
rust-motion remotion still src/index.ts --composition HelloWorld --output out/thumb.png --frame 30
```

This path is optional and requires Node.js 18+, Remotion 4.x packages and Remotion's browser prerequisites; Remotion's licence is your project's responsibility. The native Rust/Rhai/Python renderer stays the default and never starts Node.js or Chromium. See the [Remotion compatibility bridge](docs/user-guide/remotion-compat.md) for options, JSON output, exit codes and limitations.

To scaffold a native port from an existing Remotion component (experimental):

```bash
rust-motion migrate Intro.tsx --target rust --output src/intro.rs   # or: rhai, python
```

See the [Remotion Migration Guide](docs/user-guide/migration-1.0.md) and the [compatibility matrix](docs/specifications/compatibility-matrix.md).

### Python

```python
import rust_motion

# Render a registered composition
rust_motion.render("HelloWorld", "clip.mp4", props={"title": "Hello"},
                   width=1920, height=1080, fps=30.0, duration=90)

# Render a Rhai script
rust_motion.render_script("hello.rhai", "output.mp4",
                          props={"title": "Hello", "subtitle": "From Python",
                                 "background": "#0f172a", "accent": "#6c63ff55"},
                          width=3840, height=2160, fps=60.0, duration=180,
                          hw_accel="auto")

# Still frame
rust_motion.render_still("HelloWorld", frame=30, output="thumbnail.png")
```

The module also exposes helpers such as `interpolate`, `spring`, `parse_srt` / `parse_vtt` / `parse_whisper`, `get_video_metadata`, and `get_audio_spectrum`. See the [Python Guide](docs/user-guide/python.md).

### WebAssembly — in-browser player

`rust-motion-wasm` compiles the engine's math and a canvas player to `wasm32-unknown-unknown` for timeline scrubbing in the browser:

```html
<canvas id="video-canvas"></canvas>
<input type="range" id="scrubber" min="0" max="149" value="0">

<script type="module">
  import init, { WasmPlayer } from './pkg/rust_motion_wasm.js';
  await init();

  // canvas id, width, height, fps, duration in frames
  const player = new WasmPlayer('video-canvas', 1280, 720, 30.0, 150);
  document.getElementById('scrubber').addEventListener('input', (e) => {
    player.seek(Number(e.target.value));
  });

  function loop(timestamp) {
    if (player.is_playing()) player.tick(timestamp);
    requestAnimationFrame(loop);
  }
  requestAnimationFrame(loop);
  player.play();
</script>
```

See [`crates/wasm/README.md`](crates/wasm/README.md) for the full `WasmPlayer` API.

---

## Architecture

```text
 ┌────────────────────────────────────────────────────────────────────────┐
 │                      Compositions & entry points                       │
 │   Rust │ Rhai │ Python │ WebAssembly │ Project (JSON)                   │
 └───────────────────────────────────┬────────────────────────────────────┘
                                     │ evaluate frame N
                                     ▼
 ┌────────────────────────────────────────────────────────────────────────┐
 │                   Deterministic scene graph (Scene IR)                 │
 │      Rect, Circle, Path, Text, Image, Video, Layer, Filter, Blend      │
 └───────────────────────────────────┬────────────────────────────────────┘
                  ┌──────────────────┴──────────────────┐
                  ▼                                     ▼
     ┌─────────────────────────┐           ┌─────────────────────────┐
     │ CPU rasterizer          │           │ GPU rasterizer          │
     │ tiny-skia + Rayon       │           │ wgpu                    │
     │ (reference output)      │           │                         │
     └────────────┬────────────┘           └────────────┬────────────┘
                  └──────────────────┬──────────────────┘
                                     ▼  ordered frames
 ┌────────────────────────────────────────────────────────────────────────┐
 │ Encoder: built-in pure-Rust H.264 + MP4 (VideoToolbox H.264/HEVC on    │
 │ macOS), animated GIF (.gif) and RMLC lossless (.rmlc)                  │
 │ Stills: PNG, JPEG, WebP                                                │
 └────────────────────────────────────────────────────────────────────────┘
```

---

## Workspace crates

The workspace has many crates; the ones most users touch are:

| Package | Purpose |
|---|---|
| [`rust-motion-cli`](crates/cli) | `rust-motion` binary: render, serve, validate, inspect, probe, doctor, migrate; Rhai runtime |
| [`rust-motion-composition`](crates/composition) | `SceneEmitter`, sequencing, time events, Taffy layout, 3D scene helpers |
| [`rust-motion-rasterizer`](crates/rasterizer) | Scene IR, CPU (`tiny-skia`) and GPU (`wgpu`) rasterizers, filters, text |
| [`rust-motion-typeface`](crates/typeface) | Built-in typefaces drawn by code: Latin, Greek, Cyrillic, Hangul and symbols without a font file |
| [`rust-motion-animation`](crates/animation) | Interpolation, spring physics, easing, color transitions |
| [`rust-motion-transitions`](crates/transitions) | Fade, slide, wipes, flip, iris, zoom |
| [`rust-motion-shapes`](crates/shapes) / [`paths`](crates/paths) | Procedural shapes; SVG path parsing, length, dashes, morphing |
| [`rust-motion-noise`](crates/noise) | Remotion-compatible simplex noise, fBm, turbulence |
| [`rust-motion-captions`](crates/captions) | SRT / VTT / Whisper / ASS parsing and animated captions |
| [`rust-motion-media`](crates/media) | Media probing, sample extraction, audio visualization |
| [`rust-motion-audio-dsp`](crates/audio-dsp) | Audio effects and dynamics |
| [`rust-motion-charts`](crates/charts) | Animated bar, line, and pie charts |
| [`rust-motion-renderer`](crates/renderer) | Frame-to-video encoding (pure-Rust H.264), static server |
| [`rust-motion-h264enc`](crates/h264enc) / [`h264dec`](crates/h264dec) / [`hevc`](crates/hevc) | Pure-Rust H.264 encoder; H.264 and HEVC decoders |
| [`rust-motion-aacenc`](crates/aacenc) | Pure-Rust AAC-LC encoder for MP4 audio |
| [`rust-motion-project`](crates/project) | `.rust_motion.json` project schema ([format](docs/specifications/project-format.md)) |
| [`rust-motion-python`](crates/python) | Python SDK (PyO3) |
| [`rust-motion-wasm`](crates/wasm) | WebAssembly build and in-browser player |

The repository also contains image and color-science crates (`algo`, `color`, `cms`, `lensdb`, `psd`, `dng`, and others) used for the computer-vision and color features.

---

## Benchmarks

Each crate has micro-benchmarks (`cargo bench -p <crate> --bench micro`), and the **Benchmark** workflow compares the `gpu_profile` timings of a change with those of its base. [`docs/performance/`](docs/performance/) holds performance notes and [`benchmarks/`](benchmarks/) older measurement scripts. The comparison figures against Remotion that used to be quoted here were removed together with the FFmpeg-based scripts that produced them.

---

## Development

```bash
# Build and test the workspace (the Python crate needs a Python toolchain)
cargo test --workspace --exclude rust-motion-python

# Lint
cargo clippy --workspace --all-targets

# Optional Remotion bridge tests (Node.js)
node --test crates/cli/tests/remotion_bridge.test.mjs

# Verify version consistency before a release
./scripts/verify-release.sh
```

---

## Documentation

- [Quickstart](docs/user-guide/quickstart.md) and [Hello World tutorial](docs/user-guide/hello-world.md)
- [CLI & Agent Reference](docs/user-guide/cli.md) and [AI-first rendering](docs/specifications/ai-first-rendering.md)
- [Python Guide](docs/user-guide/python.md)
- [Remotion compatibility bridge](docs/user-guide/remotion-compat.md), [Remotion Migration Guide](docs/user-guide/migration-1.0.md) and [compatibility matrix](docs/specifications/compatibility-matrix.md)
- [Backend Capabilities](docs/architecture/backends.md) and [hybrid rendering](docs/architecture/hybrid-rendering.md)
- [Project Format](docs/specifications/project-format.md) and [time events](docs/user-guide/time-events.md)
- [API Stability](docs/specifications/stability.md), [Security](docs/architecture/security.md), and [Release Runbook](docs/development/release-runbook.md)
- [Changelog](CHANGELOG.md)

---

## License

Licensed under either of:

- Apache License, Version 2.0 ([LICENSE](LICENSE) or http://www.apache.org/licenses/LICENSE-2.0)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or http://opensource.org/licenses/MIT)

at your option.
