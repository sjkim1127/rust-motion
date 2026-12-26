<p align="center">
  <a href="README.md">English</a> | <b>한국어</b> | <a href="README.ja.md">日本語</a> | <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <sub>이 문서는 <a href="README.md"><code>README.md</code></a>의 커밋 <a href="https://github.com/rust-motion/rust-motion/commit/bc5a64a0a5d620d85f985432aa8cd1bd3656c229"><code>bc5a64a</code></a>를 기준으로 번역했습니다. 내용이 다르면 영어 원문이 우선합니다.</sub>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/logo-dark.svg" />
    <img src="./assets/logo.svg" alt="Rust Motion" width="560" />
  </picture>
</p>

<p align="center">
  <b>브라우저 없이 결정적으로 동작하는 프로그래밍 방식 영상 엔진. Rust, Rhai, Python 또는 WebAssembly로 프레임을 기술하면 네이티브 멀티스레드 래스터라이저가 렌더링합니다. 기존 Remotion 프로젝트는 선택적 위임 브리지로 실행할 수 있습니다.</b>
</p>

<p align="center">
  <a href="https://github.com/rust-motion/rust-motion/actions/workflows/ci.yml"><img src="https://github.com/rust-motion/rust-motion/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="#라이선스"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-4ec9b0?style=flat-square" alt="License" /></a>
  <img src="https://img.shields.io/badge/version-2.0.0-6c63ff?style=flat-square" alt="Version 2.0.0" />
  <a href="docs/specifications/stability.md"><img src="https://img.shields.io/badge/API-SemVer%202.x-22c55e?style=flat-square" alt="SemVer 2.x" /></a>
</p>

<p align="center">
  <img src="./assets/showcase.gif" alt="Rust Motion 쇼케이스: 로고와 제목이 스프링 효과로 등장하고, 코드 카드가 spring(frame, fps)을 그래프로 그리는 동안 사각형이 그 값을 따라가며, 아래에서는 타임라인 재생 헤드가 움직입니다" width="720" />
  <br />
  <sub>이 배너는 단일 Rhai 스크립트 <a href="./examples/showcase.rhai"><code>examples/showcase.rhai</code></a>를
  1080p60(300프레임)으로 네이티브 렌더링한 결과입니다.
  <a href="./assets/showcase.mp4">MP4</a> ·
  <a href="./scripts/make-showcase.sh">생성 방법</a></sub>
</p>

---

## Rust Motion을 쓰는 이유

Rust Motion은 프레임 번호의 함수를 영상으로 바꿉니다. 웹 브라우저를 구동하지 않습니다. 각 프레임은 타입이 있는 씬 그래프로 만들어져 네이티브로 래스터화된 뒤 내장 인코더로 인코딩됩니다. H.264 MP4 출력에는 외부 프로그램이 필요 없습니다.

- **브라우저가 필요 없습니다.** Chromium, Puppeteer, Electron이 필요 없습니다. 시작은 프로세스 실행 한 번이고, 렌더링은 네이티브 프로세스 하나로 이루어집니다.
- **결정적입니다.** CPU 래스터라이저(`tiny-skia`)가 기준 구현입니다. 순차적으로, 역순으로, 또는 임의의 순서로 렌더링하더라도 같은 프레임 인덱스는 항상 같은 픽셀을 만듭니다. [Backend Capabilities](docs/architecture/backends.md)를 참고하세요.
- **병렬입니다.** 프레임을 여러 스레드에서 동시에 래스터화하고 순서대로 인코딩합니다. 선택 사항으로 `wgpu` GPU 백엔드와 하드웨어 인코더(VideoToolbox, NVENC)를 사용할 수 있습니다.
- **여러 프런트엔드, 하나의 엔진.** Rust, Rhai 스크립트, Python, WebAssembly가 모두 같은 `Scene` IR을 만들어 냅니다. 기존 Remotion 프로젝트는 선택적 위임 브리지를 사용합니다.
- **기능이 풍부합니다.** 애니메이션(보간, 스프링, 이징), 전환 효과, 노이즈, 도형과 SVG 경로, 텍스트 맞춤과 레이아웃, 자막(SRT/VTT/Whisper/ASS), 오디오 DSP, 차트, 색상 도구가 이 워크스페이스의 별도 crate로 제공됩니다.
- **에이전트 친화적인 CLI.** JSON 출력 모드, 안정적인 종료 코드, 미디어 에셋용 샌드박스, `validate` / `inspect` / `doctor` 명령을 제공합니다. [CLI & Agent Reference](docs/user-guide/cli.md)를 참고하세요. `rust-motion skill install`을 실행하면 코딩 에이전트가 사용법을 익힙니다. [`rust-motion mcp`](docs/user-guide/cli.md#313-mcp)를 사용하면 에이전트가 MCP로 프로젝트를 편집하는 동안 브라우저에서 지켜볼 수 있습니다.

### Remotion과의 비교

Rust Motion은 Remotion을 그대로 대체하는 제품이 아닙니다. 두 도구는 서로 다른 트레이드오프를 선택했습니다.

| | Remotion | Rust Motion |
|---|---|---|
| 렌더링 | React가 DOM을 렌더링하고 헤드리스 Chromium이 프레임을 캡처 | 씬 그래프를 네이티브로 래스터화(CPU, 선택적으로 GPU) |
| 그릴 수 있는 것 | 브라우저가 그릴 수 있는 모든 것: 전체 CSS, SVG, Canvas, 웹 폰트, React 라이브러리 | Scene IR이 지원하는 것: 도형, 경로, 텍스트, 이미지, 비디오, 레이어, 필터, 블렌드 모드, Flexbox/Grid 레이아웃 |
| 작성 방식 | TSX / React 컴포넌트 | Rust, Rhai, Python 또는 WebAssembly. 기존 Remotion 프로젝트는 선택적 위임 브리지로 실행 |
| 런타임 규모 | Node + Chromium | 네이티브 바이너리 하나 |
| 생태계 | 큼(Studio, Lambda, 템플릿, 커뮤니티) | 아직 젊고 작음 |

임의의 웹 콘텐츠나 React 생태계가 필요하다면 Remotion을 선택하세요. 장면을 Rust Motion의 씬 그래프로 표현할 수 있고, 메모리, 시작 시간, 결정성, 한 머신에서 여러 렌더링을 돌리는 것이 중요하다면 Rust Motion을 선택하세요. 기존 Remotion 프로젝트는 선택적 [Remotion 호환 브리지](docs/user-guide/remotion-compat.md)로 거의 그대로 실행할 수 있으며, 이 모드에서만 Node.js와 Chromium을 사용합니다. 무엇을 측정했고 무엇을 측정하지 않았는지는 [벤치마크](#벤치마크)를 참고하세요.

---

## 갤러리

### 지금 Rust Motion으로 만든 작품

<p align="center">
  <img src="./assets/luna-moth-collage.jpg" alt="부채꼴 무늬 하늘과 꽃밭 사이, 돌 아치 위에 날개에 눈이 있는 달나방이 떠 있는 콜라주" width="480" />
</p>

WGSL 셰이더를 담은 Rhai 스크립트 하나([`examples/luna-moth-collage.rhai`](examples/luna-moth-collage.rhai))로 만들었으며, 이미지 파일은 쓰지 않습니다. 셰이더는 GPU에서만 실행되므로 `--backend gpu`가 필요합니다. 이 저장소를 체크아웃한 디렉터리에서 실행하세요.

```bash
cargo run --release -p rust-motion-cli -- render \
  --script examples/luna-moth-collage.rhai --backend gpu \
  --width 1080 --height 1350 --fps 30 --duration 120 -o luna-moth.mp4
```

결과물은 1080x1350 크기의 4초짜리 영상이며, 위 이미지는 첫 프레임을 축소한 것입니다.

### 실험적 3D 목표 이미지

아래 이미지는 앞으로의 3D 작업이 목표로 삼는 이미지입니다. [`examples/3d-art`](examples/3d-art)의 프로토타입 렌더러가 렌더링한 것이며 **아직 Rust Motion 엔진이 렌더링한 것이 아닙니다**. 이미지, 텍스처, 메시 파일은 쓰지 않습니다.

| 하트 | 퀼링 | 젤리 |
|---|---|---|
| ![줄지어 놓인 윤기 나는 입체 하트](assets/3d-art/hearts.jpg) | ![돌돌 말린 종이 코일과 리본](assets/3d-art/quill.jpg) | ![체리를 올린 무지갯빛 젤리 돔](assets/3d-art/jelly.jpg) |
| **유리** | **꽃 뭉치** | **장난감 생물** |
| ![공중에 떠 있는 투명한 유리 도형](assets/3d-art/glass.jpg) | ![윤기 나는 장난감 꽃과 블록 뭉치](assets/3d-art/flower-cluster.jpg) | ![막대사탕을 든 작은 장난감 생물](assets/3d-art/toy-creature.jpg) |

각 프로젝트 실행 방법: [하트와 퀼링](examples/3d-art/hearts-quill/README.md), [젤리와 유리](examples/3d-art/jelly-glass/README.md), [꽃 뭉치와 장난감 생물](examples/3d-art/toys/README.md).

---

## 상태

Rust Motion은 [SemVer 2.x](docs/specifications/stability.md)를 따릅니다.

**안정(Stable):** `Scene` / `SceneNode` 타입, `SceneEmitter`와 시간 컨테이너(`SceneSequence`, `SceneSeries`, `SceneLoop`, `SceneTransitionSeries`), 프로젝트 스키마, 렌더러 API, CLI 명령 `render`, `render-project`, `validate`, `inspect`, `doctor`, `probe`, `serve`, `wgpu` GPU 백엔드(`--backend gpu`, CPU 래스터라이저가 계속 기준이자 기본값입니다), 그리고 Python 바인딩.

**실험적(Experimental)**(마이너 릴리스에서 바뀔 수 있음):
- 브라우저 워커 백엔드(`--backend browser`),
- 선택적 Remotion 호환 브리지(`rust-motion remotion ...`): 사용자 프로젝트에 설치된 Remotion 패키지와 Node.js에 위임합니다,
- `rust-motion migrate`: Remotion `.tsx` 파일을 위한 휴리스틱 스캐폴딩 도구입니다. 출력은 충실한 포팅이 아니라 시작점으로 취급하세요.

---

## 설치

외부 미디어 도구는 필요하지 않으며 사용되지 않습니다. H.264 비디오(AAC 오디오 포함)는 내장 코드로 인코딩되며, H.264 및 HEVC MP4 파일도 내장 코드로 디코딩됩니다(progressive 8-bit 4:2:0 H.264; 제한 사항은 [코덱 및 컨테이너 지원](docs/user-guide/media-support.md) 참고). 애니메이션 GIF 출력(`--codec gif`, `.gif`)과 무손실 RGBA8 RMLC 출력(`--codec lossless`, `.rmlc`)도 내장되어 있습니다. 외부 플레이어는 RMLC를 읽지 못하며, 형식은 [RMLC v1 명세](docs/specifications/rmlc-v1.md)에 기술되어 있습니다. VP9, AV1, ProRes 출력, WebM/MKV 컨테이너 및 macOS 외 플랫폼의 H.265 출력은 지원되지 않습니다. [코덱 및 컨테이너 지원](docs/user-guide/media-support.md)을 참고하고 `rust-motion doctor`로 환경을 확인하세요.

### CLI

```bash
# Prebuilt binary (installs to ~/.local/bin; set RUST_MOTION_INSTALL_DIR to change)
curl -fsSL https://raw.githubusercontent.com/rust-motion/rust-motion/main/scripts/install.sh | bash

# From crates.io
cargo install --locked rust-motion-cli

# Homebrew (macOS, Linux x86-64)
brew install rust-motion/tap/rust-motion
```

### 라이브러리

```bash
pip install rust-motion             # Python 3.10-3.13
```

Rust에서는 필요한 워크스페이스 crate(예: `rust-motion-composition`, `rust-motion-rasterizer`)에 의존하면 됩니다.

---

## 빠른 시작

내장 레지스트리의 컴포지션을 렌더링합니다. 다른 파일은 필요 없습니다.

```bash
rust-motion render --composition HelloWorld --output video.mp4
rust-motion list-compositions
```

또는 Rhai 예제와 JSON props를 내려받아 렌더링합니다.

```bash
curl -fsSLO https://raw.githubusercontent.com/rust-motion/rust-motion/main/examples/hello.rhai
curl -fsSLO https://raw.githubusercontent.com/rust-motion/rust-motion/main/examples/hello-props.json
rust-motion render \
  --script hello.rhai \
  --props hello-props.json \
  --output hello.mp4 \
  --width 1280 --height 720 --fps 30 --duration 90
```

유용한 플래그: `--codec`(`h264`, `h265`, `vp9`, `av1`, `prores`, `gif`, `lossless`, `png`, `jpeg`, `webp`), `--crf`, `--preset`, `--hw-accel`(기본값은 `auto`), `--concurrency`, `--frame-start` / `--frame-end`, `--audio <PATH>`(반복 가능), 그리고 미디어 에셋을 읽을 수 있는 디렉터리를 제한하는 `--sandbox-root <DIR>`. 전체 레퍼런스는 [docs/user-guide/cli.md](docs/user-guide/cli.md)에 있습니다. 단계별 안내는 [Quickstart](docs/user-guide/quickstart.md)와 [Hello World tutorial](docs/user-guide/hello-world.md)을 참고하세요.

---

## 영상 제작하기

아래 방식은 모두 같은 엔진을 대상으로 합니다. 작업 방식에 맞는 것을 고르세요.

### Rhai 스크립트 — 컴파일 없이 쓰는 템플릿

빠른 반복 작업과 템플릿 작성을 위한 샌드박스 스크립트입니다. 다음은 `examples/hello.rhai`입니다.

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

자동 맞춤과 줄바꿈을 지원하는 텍스트 박스도 사용할 수 있습니다.

```rhai
// x, y, width, height, text, font_size, min_font_size, max_lines, color, font_file, align
output.text_box(80.0, 120.0, 960.0, 200.0, props.title, 56.0, 24.0, 2, "#ffffff", "assets/Inter-Bold.ttf", "left");
```

### Rust — 타입 안전한 씬

`SceneEmitter`를 구현하여 한 프레임을 씬 노드 목록으로 기술합니다.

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

`SceneSequence`, `SceneSeries`, `SceneLoop`, `SceneTransitionSeries`로 emitter를 시간축 위에 구성하고, Taffy 기반 `LayoutBox`(Flexbox와 Grid)로 자식 요소를 배치합니다.

### Remotion 프로젝트 — 선택적 위임 브리지

기존 Remotion 프로젝트는 선택적 `rust-motion remotion` 명령으로 거의 수정 없이 렌더링할 수 있습니다. 프로젝트에 설치된 공식 Remotion 패키지(`@remotion/bundler`, `@remotion/renderer`)가 Node.js와 Chromium으로 번들링과 렌더링을 수행하므로 React DOM, CSS, `staticFile`, `delayRender`, 전환, canvas/WebGL이 Remotion의 동작을 그대로 따릅니다.

```bash
rust-motion remotion compositions src/index.ts
rust-motion remotion render src/index.ts --composition HelloWorld --output out/video.mp4
rust-motion remotion still src/index.ts --composition HelloWorld --output out/thumb.png --frame 30
```

이 경로는 선택 사항이며 Node.js 18+, Remotion 4.x 패키지, Remotion의 브라우저 사전 요구 사항이 필요합니다. Remotion 라이선스는 사용자 프로젝트의 책임입니다. 네이티브 Rust/Rhai/Python 렌더러가 기본이며 Node.js나 Chromium을 실행하지 않습니다. 옵션, JSON 출력, 종료 코드, 제한 사항은 [Remotion 호환 브리지](docs/user-guide/remotion-compat.md)를 참고하세요.

기존 Remotion 컴포넌트에서 네이티브 포트의 뼈대를 만들려면(실험적):

```bash
rust-motion migrate Intro.tsx --target rust --output src/intro.rs   # or: rhai, python
```

[Remotion Migration Guide](docs/user-guide/migration-1.0.md)와 [compatibility matrix](docs/specifications/compatibility-matrix.md)를 참고하세요.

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

이 모듈은 `interpolate`, `spring`, `parse_srt` / `parse_vtt` / `parse_whisper`, `get_video_metadata`, `get_audio_spectrum` 같은 헬퍼도 제공합니다. [Python Guide](docs/user-guide/python.md)를 참고하세요.

### WebAssembly — 브라우저 내 플레이어

`rust-motion-wasm`은 엔진의 수학 연산과 캔버스 플레이어를 `wasm32-unknown-unknown`으로 컴파일하여 브라우저에서 타임라인 스크러빙을 가능하게 합니다.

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

`WasmPlayer` API 전체는 [`crates/wasm/README.md`](crates/wasm/README.md)를 참고하세요.

---

## 아키텍처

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

## 워크스페이스 crate

워크스페이스에는 많은 crate가 있으며, 대부분의 사용자가 다루는 것은 다음과 같습니다.

| 패키지 | 용도 |
|---|---|
| [`rust-motion-cli`](crates/cli) | `rust-motion` 바이너리: render, serve, validate, inspect, probe, doctor, migrate. Rhai 런타임 |
| [`rust-motion-composition`](crates/composition) | `SceneEmitter`, 시퀀싱, 시간 이벤트, Taffy 레이아웃, 3D 씬 헬퍼 |
| [`rust-motion-rasterizer`](crates/rasterizer) | Scene IR, CPU(`tiny-skia`) 및 GPU(`wgpu`) 래스터라이저, 필터, 텍스트 |
| [`rust-motion-typeface`](crates/typeface) | 코드로 그리는 내장 서체: 폰트 파일 없이 라틴, 그리스, 키릴 문자와 한글, 기호 표시 |
| [`rust-motion-animation`](crates/animation) | 보간, 스프링 물리, 이징, 색상 전환 |
| [`rust-motion-transitions`](crates/transitions) | 페이드, 슬라이드, 와이프, 플립, 아이리스, 줌 |
| [`rust-motion-shapes`](crates/shapes) / [`paths`](crates/paths) | 절차적 도형. SVG 경로 파싱, 길이, 대시, 모핑 |
| [`rust-motion-noise`](crates/noise) | Remotion 호환 simplex noise, fBm, turbulence |
| [`rust-motion-captions`](crates/captions) | SRT / VTT / Whisper / ASS 파싱과 애니메이션 자막 |
| [`rust-motion-media`](crates/media) | 미디어 프로빙, 샘플 추출, 오디오 시각화 |
| [`rust-motion-audio-dsp`](crates/audio-dsp) | 오디오 이펙트와 다이내믹스 |
| [`rust-motion-charts`](crates/charts) | 애니메이션 막대, 선, 원형 차트 |
| [`rust-motion-renderer`](crates/renderer) | 프레임을 영상으로 인코딩(순수 Rust H.264), 정적 서버 |
| [`rust-motion-h264enc`](crates/h264enc) / [`h264dec`](crates/h264dec) / [`hevc`](crates/hevc) | 순수 Rust H.264 인코더. H.264 및 HEVC 디코더 |
| [`rust-motion-aacenc`](crates/aacenc) | MP4 오디오용 순수 Rust AAC-LC 인코더 |
| [`rust-motion-project`](crates/project) | `.rust_motion.json` 프로젝트 스키마([형식](docs/specifications/project-format.md)) |
| [`rust-motion-python`](crates/python) | Python SDK(PyO3) |
| [`rust-motion-wasm`](crates/wasm) | WebAssembly 빌드와 브라우저 내 플레이어 |

저장소에는 컴퓨터 비전과 색상 기능에 쓰이는 이미지 및 색채 과학 crate(`algo`, `color`, `cms`, `lensdb`, `psd`, `dng` 등)도 들어 있습니다.

---

## 벤치마크

각 crate에는 마이크로 벤치마크(`cargo bench -p <crate> --bench micro`)가 있고, **Benchmark** 워크플로는 변경 전후의 `gpu_profile` 시간을 비교합니다. 성능 노트는 [`docs/performance/`](docs/performance/)에, 이전의 측정 스크립트는 [`benchmarks/`](benchmarks/)에 있습니다. 여기에 실었던 Remotion 비교 수치는 이를 만든 FFmpeg 기반 스크립트와 함께 삭제했습니다.

---

## 개발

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

## 문서

- [Quickstart](docs/user-guide/quickstart.md) 및 [Hello World tutorial](docs/user-guide/hello-world.md)
- [CLI & Agent Reference](docs/user-guide/cli.md) 및 [AI-first rendering](docs/specifications/ai-first-rendering.md)
- [Python Guide](docs/user-guide/python.md)
- [Remotion Migration Guide](docs/user-guide/migration-1.0.md) 및 [compatibility matrix](docs/specifications/compatibility-matrix.md)
- [Backend Capabilities](docs/architecture/backends.md) 및 [hybrid rendering](docs/architecture/hybrid-rendering.md)
- [Project Format](docs/specifications/project-format.md) 및 [time events](docs/user-guide/time-events.md)
- [API Stability](docs/specifications/stability.md), [Security](docs/architecture/security.md), [Release Runbook](docs/development/release-runbook.md)
- [Changelog](CHANGELOG.md)

---

## 라이선스

다음 중 하나를 선택하여 사용할 수 있습니다.

- Apache License, Version 2.0 ([LICENSE](LICENSE) 또는 http://www.apache.org/licenses/LICENSE-2.0)
- MIT license ([LICENSE-MIT](LICENSE-MIT) 또는 http://opensource.org/licenses/MIT)

둘 중 원하는 쪽을 선택할 수 있습니다.
