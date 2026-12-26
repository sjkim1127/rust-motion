<p align="center">
  <a href="README.md">English</a> | <a href="README.ko.md">한국어</a> | <a href="README.ja.md">日本語</a> | <b>简体中文</b>
</p>

<p align="center">
  <sub>本文档基于 <a href="README.md"><code>README.md</code></a> 的提交 <a href="https://github.com/rust-motion/rust-motion/commit/bc5a64a0a5d620d85f985432aa8cd1bd3656c229"><code>bc5a64a</code></a> 翻译。如有出入,以英文原文为准。</sub>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/logo-dark.svg" />
    <img src="./assets/logo.svg" alt="Rust Motion" width="560" />
  </picture>
</p>

<p align="center">
  <b>一个无需浏览器、结果确定的程序化视频引擎。用 Rust、Rhai、Python 或 WebAssembly 描述帧,再由原生多线程光栅化器渲染;现有 Remotion 项目可以通过可选委托桥运行。</b>
</p>

<p align="center">
  <a href="https://github.com/rust-motion/rust-motion/actions/workflows/ci.yml"><img src="https://github.com/rust-motion/rust-motion/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="#许可证"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-4ec9b0?style=flat-square" alt="License" /></a>
  <img src="https://img.shields.io/badge/version-2.0.0-6c63ff?style=flat-square" alt="Version 2.0.0" />
  <a href="docs/specifications/stability.md"><img src="https://img.shields.io/badge/API-SemVer%202.x-22c55e?style=flat-square" alt="SemVer 2.x" /></a>
</p>

<p align="center">
  <img src="./assets/showcase.gif" alt="Rust Motion 展示:标志和标题以弹簧效果入场,代码卡片绘制 spring(frame, fps) 曲线的同时,一个方块跟随该值运动,下方是时间轴播放头在移动" width="720" />
  <br />
  <sub>这个横幅由单个 Rhai 脚本 <a href="./examples/showcase.rhai"><code>examples/showcase.rhai</code></a>
  以 1080p60(300 帧)原生渲染而成。
  <a href="./assets/showcase.mp4">MP4</a> ·
  <a href="./scripts/make-showcase.sh">生成方法</a></sub>
</p>

---

## 为什么选择 Rust Motion

Rust Motion 把"帧号的函数"变成视频。它不驱动 Web 浏览器:每一帧都被构建为带类型的场景图,以原生方式光栅化,然后由内置编码器完成编码。输出 H.264 MP4 不需要任何外部程序。

- **无需浏览器。** 不需要 Chromium、Puppeteer 或 Electron。启动只是一次进程启动,一次渲染只是一个原生进程。
- **结果确定。** CPU 光栅化器(`tiny-skia`)是参考实现:无论按顺序、倒序还是随机顺序渲染,相同的帧索引总是产生相同的像素。参见 [Backend Capabilities](docs/architecture/backends.md)。
- **并行。** 帧在多个线程上并发光栅化,并按顺序编码。另有可选的 `wgpu` GPU 后端和硬件编码器(VideoToolbox、NVENC)。
- **多种前端,同一个引擎。** Rust、Rhai 脚本、Python 以及 WebAssembly,都产生同一份 `Scene` IR。现有 Remotion 项目使用可选委托桥。
- **功能齐全。** 动画(插值、弹簧、缓动)、转场、噪声、形状与 SVG 路径、文本适配与布局、字幕(SRT/VTT/Whisper/ASS)、音频 DSP、图表以及色彩工具,都是本工作区中独立的 crate。
- **对智能体友好的 CLI。** 提供 JSON 输出模式、稳定的退出码、用于媒体资源的沙箱,以及 `validate` / `inspect` / `doctor` 命令。参见 [CLI & Agent Reference](docs/user-guide/cli.md)。 运行 `rust-motion skill install` 可让编程智能体学会使用它。 使用 [`rust-motion mcp`](docs/user-guide/cli.md#313-mcp),智能体通过 MCP 编辑项目时,你可以在浏览器中观看。

### 与 Remotion 的比较

Rust Motion 不是 Remotion 的即插即用替代品。两者做出了不同的取舍:

| | Remotion | Rust Motion |
|---|---|---|
| 渲染 | React 渲染 DOM;无头 Chromium 捕获帧 | 场景图以原生方式光栅化(CPU,可选 GPU) |
| 能绘制的内容 | 浏览器能绘制的一切:完整的 CSS、SVG、Canvas、Web 字体、React 库 | Scene IR 所支持的内容:形状、路径、文本、图像、视频、图层、滤镜、混合模式、Flexbox/Grid 布局 |
| 创作方式 | TSX / React 组件 | Rust、Rhai、Python 或 WebAssembly;现有 Remotion 项目可通过可选委托桥运行 |
| 运行时体量 | Node + Chromium | 一个原生二进制文件 |
| 生态 | 庞大(Studio、Lambda、模板、社区) | 年轻且规模小 |

如果你需要任意的 Web 内容或 React 生态,请选择 Remotion。如果场景可以用它的场景图表达,并且你在意内存、启动时间、确定性,或者想在一台机器上运行大量渲染,请选择 Rust Motion。现有 Remotion 项目仍可通过可选的 [Remotion 兼容桥](docs/user-guide/remotion-compat.md)几乎原样运行,该模式才需要 Node.js 与 Chromium。哪些已经测量、哪些尚未测量,参见[基准测试](#基准测试)。

---

## 画廊

### 用现在的 Rust Motion 制作

<p align="center">
  <img src="./assets/luna-moth-collage.jpg" alt="拼贴画:扇贝纹天空与花田之间,一只翅膀上长着眼睛的月形天蚕蛾悬在石拱门上方" width="480" />
</p>

整幅画由一个包含 WGSL 着色器的 Rhai 脚本 [`examples/luna-moth-collage.rhai`](examples/luna-moth-collage.rhai) 绘制,不使用任何图像文件。着色器只能在 GPU 上运行,因此需要 `--backend gpu`。请在本仓库的检出目录中运行:

```bash
cargo run --release -p rust-motion-cli -- render \
  --script examples/luna-moth-collage.rhai --backend gpu \
  --width 1080 --height 1350 --fps 30 --duration 120 -o luna-moth.mp4
```

输出为一段 1080x1350、时长 4 秒的视频,上图是它的第一帧(已缩小)。

### 实验性 3D 目标图像

下面这些图像是后续 3D 工作的目标。它们由 [`examples/3d-art`](examples/3d-art) 中的原型渲染器渲染,**目前还不是由 Rust Motion 引擎渲染的**,并且不使用任何图像、纹理或网格文件。

| 爱心 | 衍纸 | 果冻 |
|---|---|---|
| ![成排的光滑立体爱心](assets/3d-art/hearts.jpg) | ![卷起的纸圈和纸带](assets/3d-art/quill.jpg) | ![顶着樱桃的炫彩果冻](assets/3d-art/jelly.jpg) |
| **玻璃** | **花束** | **玩具小生物** |
| ![悬浮的透明玻璃造型](assets/3d-art/glass.jpg) | ![一簇光亮的玩具花朵和积木](assets/3d-art/flower-cluster.jpg) | ![拿着棒棒糖的小玩具生物](assets/3d-art/toy-creature.jpg) |

各项目的运行方法:[爱心与衍纸](examples/3d-art/hearts-quill/README.md)、[果冻与玻璃](examples/3d-art/jelly-glass/README.md)、[花束与玩具小生物](examples/3d-art/toys/README.md)。

---

## 状态

Rust Motion 遵循 [SemVer 2.x](docs/specifications/stability.md)。

**稳定(Stable):** `Scene` / `SceneNode` 类型,`SceneEmitter` 及时间容器(`SceneSequence`、`SceneSeries`、`SceneLoop`、`SceneTransitionSeries`),项目 schema,渲染器 API,CLI 命令 `render`、`render-project`、`validate`、`inspect`、`doctor`、`probe`、`serve`,`wgpu` GPU 后端(`--backend gpu`;CPU 光栅化器仍是参考实现,也是默认后端),以及 Python 绑定。

**实验性(Experimental)**(可能在次版本中变更):
- 浏览器 worker 后端(`--backend browser`),
- 可选的 Remotion 兼容桥(`rust-motion remotion ...`):委托给用户项目安装的 Remotion 包和 Node.js,
- `rust-motion migrate`:针对 Remotion `.tsx` 文件的启发式脚手架工具,请把它的输出当作起点,而不是忠实的移植。

---

## 安装

不需要也不使用任何外部媒体工具。H.264 视频(含 AAC 音频)由内置代码编码,H.264 和 HEVC MP4 文件也由内置代码解码(progressive 8-bit 4:2:0 H.264;限制见[编解码器与容器支持](docs/user-guide/media-support.md))。动画 GIF 输出(`--codec gif`、`.gif`)和无损 RGBA8 RMLC 输出(`--codec lossless`、`.rmlc`)也已内置。外部播放器无法读取 RMLC;其格式记录在 [RMLC v1 规范](docs/specifications/rmlc-v1.md)中。不支持 VP9、AV1 和 ProRes 输出、WebM/MKV 容器以及非 macOS 平台的 H.265 输出。参见[编解码器与容器支持](docs/user-guide/media-support.md),并可运行 `rust-motion doctor` 检查环境。

### CLI

```bash
# Prebuilt binary (installs to ~/.local/bin; set RUST_MOTION_INSTALL_DIR to change)
curl -fsSL https://raw.githubusercontent.com/rust-motion/rust-motion/main/scripts/install.sh | bash

# From crates.io
cargo install --locked rust-motion-cli

# Homebrew (macOS, Linux x86-64)
brew install rust-motion/tap/rust-motion
```

### 库

```bash
pip install rust-motion             # Python 3.10-3.13
```

在 Rust 中,依赖你需要的工作区 crate 即可(例如 `rust-motion-composition` 和 `rust-motion-rasterizer`)。

---

## 快速开始

渲染内置注册表中的合成。不需要其他文件:

```bash
rust-motion render --composition HelloWorld --output video.mp4
rust-motion list-compositions
```

或者下载 Rhai 示例及其 JSON props 并渲染:

```bash
curl -fsSLO https://raw.githubusercontent.com/rust-motion/rust-motion/main/examples/hello.rhai
curl -fsSLO https://raw.githubusercontent.com/rust-motion/rust-motion/main/examples/hello-props.json
rust-motion render \
  --script hello.rhai \
  --props hello-props.json \
  --output hello.mp4 \
  --width 1280 --height 720 --fps 30 --duration 90
```

常用参数:`--codec`(`h264`、`h265`、`vp9`、`av1`、`prores`、`gif`、`lossless`、`png`、`jpeg`、`webp`)、`--crf`、`--preset`、`--hw-accel`(默认 `auto`)、`--concurrency`、`--frame-start` / `--frame-end`、`--audio <PATH>`(可重复),以及用于限制可读取媒体资源目录的 `--sandbox-root <DIR>`。完整参考见 [docs/user-guide/cli.md](docs/user-guide/cli.md)。逐步指南请参见 [Quickstart](docs/user-guide/quickstart.md) 和 [Hello World tutorial](docs/user-guide/hello-world.md)。

---

## 制作视频

以下所有方式都面向同一个引擎。请选择适合你工作流的一种。

### Rhai 脚本 — 无需编译的模板

沙箱化的脚本,适合快速迭代和模板化。这是 `examples/hello.rhai`:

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

也可以使用支持自动适配和换行的文本框:

```rhai
// x, y, width, height, text, font_size, min_font_size, max_lines, color, font_file, align
output.text_box(80.0, 120.0, 960.0, 200.0, props.title, 56.0, 24.0, 2, "#ffffff", "assets/Inter-Bold.ttf", "left");
```

### Rust — 类型安全的场景

实现 `SceneEmitter`,把一帧描述为一组场景节点:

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

用 `SceneSequence`、`SceneSeries`、`SceneLoop` 和 `SceneTransitionSeries` 在时间上组合 emitter,并用基于 Taffy 的 `LayoutBox`(Flexbox 和 Grid)排布子元素。

### Remotion 项目 — 可选委托桥

现有 Remotion 项目可以通过可选的 `rust-motion remotion` 命令几乎不做修改地渲染。它通过 Node.js 和 Chromium 使用项目里安装的官方 Remotion 包(`@remotion/bundler`、`@remotion/renderer`)进行打包和渲染,因此 React DOM、CSS、`staticFile`、`delayRender`、转场以及 canvas/WebGL 都遵循 Remotion 自身的行为。

```bash
rust-motion remotion compositions src/index.ts
rust-motion remotion render src/index.ts --composition HelloWorld --output out/video.mp4
rust-motion remotion still src/index.ts --composition HelloWorld --output out/thumb.png --frame 30
```

这条路径是可选的,需要 Node.js 18+、Remotion 4.x 包以及 Remotion 的浏览器前提条件;Remotion 的许可证由你的项目负责。原生 Rust/Rhai/Python 渲染器仍是默认路径,从不启动 Node.js 或 Chromium。选项、JSON 输出、退出码和限制见 [Remotion 兼容桥](docs/user-guide/remotion-compat.md)。

若要从现有的 Remotion 组件生成原生移植的脚手架(实验性):

```bash
rust-motion migrate Intro.tsx --target rust --output src/intro.rs   # or: rhai, python
```

参见 [Remotion Migration Guide](docs/user-guide/migration-1.0.md) 和[兼容性矩阵](docs/specifications/compatibility-matrix.md)。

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

该模块还提供 `interpolate`、`spring`、`parse_srt` / `parse_vtt` / `parse_whisper`、`get_video_metadata` 和 `get_audio_spectrum` 等辅助函数。参见 [Python Guide](docs/user-guide/python.md)。

### WebAssembly — 浏览器内播放器

`rust-motion-wasm` 把引擎的数学运算和一个 canvas 播放器编译到 `wasm32-unknown-unknown`,用于在浏览器中拖动时间轴:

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

完整的 `WasmPlayer` API 见 [`crates/wasm/README.md`](crates/wasm/README.md)。

---

## 架构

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

## 工作区 crate

工作区包含许多 crate,大多数用户会接触到的有:

| 包 | 用途 |
|---|---|
| [`rust-motion-cli`](crates/cli) | `rust-motion` 二进制文件:render、serve、validate、inspect、probe、doctor、migrate;Rhai 运行时 |
| [`rust-motion-composition`](crates/composition) | `SceneEmitter`、序列编排、时间事件、Taffy 布局、3D 场景辅助 |
| [`rust-motion-rasterizer`](crates/rasterizer) | Scene IR、CPU(`tiny-skia`)和 GPU(`wgpu`)光栅化器、滤镜、文本 |
| [`rust-motion-typeface`](crates/typeface) | 由代码绘制的内置字体:无需字体文件即可显示拉丁、希腊、西里尔字母、韩文和符号 |
| [`rust-motion-animation`](crates/animation) | 插值、弹簧物理、缓动、颜色过渡 |
| [`rust-motion-transitions`](crates/transitions) | 淡入淡出、滑动、擦除、翻转、光圈、缩放 |
| [`rust-motion-shapes`](crates/shapes) / [`paths`](crates/paths) | 程序化形状;SVG 路径解析、长度、虚线、变形 |
| [`rust-motion-noise`](crates/noise) | 与 Remotion 兼容的 simplex noise、fBm、turbulence |
| [`rust-motion-captions`](crates/captions) | SRT / VTT / Whisper / ASS 解析与动画字幕 |
| [`rust-motion-media`](crates/media) | 媒体探测、样本提取、音频可视化 |
| [`rust-motion-audio-dsp`](crates/audio-dsp) | 音频效果与动态处理 |
| [`rust-motion-charts`](crates/charts) | 动画柱状图、折线图和饼图 |
| [`rust-motion-renderer`](crates/renderer) | 帧到视频的编码(纯 Rust H.264)、静态服务器 |
| [`rust-motion-h264enc`](crates/h264enc) / [`h264dec`](crates/h264dec) / [`hevc`](crates/hevc) | 纯 Rust H.264 编码器;H.264 与 HEVC 解码器 |
| [`rust-motion-aacenc`](crates/aacenc) | 用于 MP4 音频的纯 Rust AAC-LC 编码器 |
| [`rust-motion-project`](crates/project) | `.rust_motion.json` 项目 schema([格式](docs/specifications/project-format.md)) |
| [`rust-motion-python`](crates/python) | Python SDK(PyO3) |
| [`rust-motion-wasm`](crates/wasm) | WebAssembly 构建与浏览器内播放器 |

仓库中还包含用于计算机视觉和色彩功能的图像与色彩科学 crate(`algo`、`color`、`cms`、`lensdb`、`psd`、`dng` 等)。

---

## 基准测试

每个 crate 都有微基准测试(`cargo bench -p <crate> --bench micro`),**Benchmark** 工作流会比较变更前后的 `gpu_profile` 耗时。性能笔记见 [`docs/performance/`](docs/performance/),较早的测量脚本见 [`benchmarks/`](benchmarks/)。此前在这里列出的 Remotion 对比数据已随生成它们的基于 FFmpeg 的脚本一起删除。

---

## 开发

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

## 文档

- [Quickstart](docs/user-guide/quickstart.md) 和 [Hello World tutorial](docs/user-guide/hello-world.md)
- [CLI & Agent Reference](docs/user-guide/cli.md) 和 [AI-first rendering](docs/specifications/ai-first-rendering.md)
- [Python Guide](docs/user-guide/python.md)
- [Remotion Migration Guide](docs/user-guide/migration-1.0.md) 和[兼容性矩阵](docs/specifications/compatibility-matrix.md)
- [Backend Capabilities](docs/architecture/backends.md) 和 [hybrid rendering](docs/architecture/hybrid-rendering.md)
- [Project Format](docs/specifications/project-format.md) 和 [time events](docs/user-guide/time-events.md)
- [API Stability](docs/specifications/stability.md)、[Security](docs/architecture/security.md) 和 [Release Runbook](docs/development/release-runbook.md)
- [Changelog](CHANGELOG.md)

---

## 许可证

可在以下任一许可证下使用:

- Apache License, Version 2.0 ([LICENSE](LICENSE) 或 http://www.apache.org/licenses/LICENSE-2.0)
- MIT license ([LICENSE-MIT](LICENSE-MIT) 或 http://opensource.org/licenses/MIT)

由你任选其一。
