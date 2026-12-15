<p align="center">
  <a href="README.md">English</a> | <a href="README.ko.md">한국어</a> | <b>日本語</b> | <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <sub>この文書は <a href="README.md"><code>README.md</code></a> のコミット <a href="https://github.com/sjkim1127/rust-motion/commit/bc5a64a0a5d620d85f985432aa8cd1bd3656c229"><code>bc5a64a</code></a> を基準に翻訳しました。内容に差異がある場合は英語の原文が優先されます。</sub>
</p>

<p align="center">
  <img src="./assets/logo.svg" alt="Rust Motion" width="100%" />
</p>

<p align="center">
  <b>ブラウザ不要で決定論的に動作する、プログラマブルな動画エンジン。フレームを Rust、Rhai、Python、または Remotion スタイルの TypeScript API で記述し、ネイティブのマルチスレッド・ラスタライザでレンダリングします。</b>
</p>

<p align="center">
  <a href="https://github.com/sjkim1127/rust-motion/actions/workflows/ci.yml"><img src="https://github.com/sjkim1127/rust-motion/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="#ライセンス"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-4ec9b0?style=flat-square" alt="License" /></a>
  <img src="https://img.shields.io/badge/version-1.3.0-6c63ff?style=flat-square" alt="Version 1.3.0" />
  <a href="docs/specifications/stability.md"><img src="https://img.shields.io/badge/API-SemVer%201.x-22c55e?style=flat-square" alt="SemVer 1.x" /></a>
</p>

<p align="center">
  <img src="./assets/showcase.gif" alt="Rust Motion ショーケース: ロゴとタイトルがスプリングで登場し、コードカードが spring(frame, fps) をプロットする間、四角形がその値に追従し、下ではタイムラインの再生ヘッドが進みます" width="720" />
  <br />
  <sub>このバナーは単一の Rhai スクリプト <a href="./examples/showcase.rhai"><code>examples/showcase.rhai</code></a> を
  1080p60(300 フレーム)でネイティブレンダリングしたものです。
  <a href="./assets/showcase.mp4">MP4</a> ·
  <a href="./scripts/make-showcase.sh">生成方法</a></sub>
</p>

---

## Rust Motion を選ぶ理由

Rust Motion は、フレーム番号の関数を動画に変換します。Web ブラウザは動かしません。各フレームは型付きのシーングラフとして構築され、ネイティブにラスタライズされたあと、組み込みエンコーダでエンコードされます。H.264 MP4 の出力に外部プログラムは不要です。

- **ブラウザ不要。** Chromium、Puppeteer、Electron は不要です。起動はプロセスの立ち上げだけで、レンダリングは単一のネイティブプロセスで完結します。
- **決定論的。** CPU ラスタライザ(`tiny-skia`)がリファレンス実装です。順方向でも、逆順でも、ランダムな順序でレンダリングしても、同じフレームインデックスは常に同じピクセルを生成します。[Backend Capabilities](docs/architecture/backends.md) を参照してください。
- **並列。** フレームを複数のスレッドで同時にラスタライズし、順序どおりにエンコードします。オプションで `wgpu` GPU バックエンドとハードウェアエンコーダ(VideoToolbox、NVENC)も利用できます。
- **多様なフロントエンド、単一のエンジン。** Rust、Rhai スクリプト、Python、Remotion スタイルの TypeScript API、WebAssembly のいずれも、同じ `Scene` IR を生成します。
- **充実した機能。** アニメーション(補間、スプリング、イージング)、トランジション、ノイズ、シェイプと SVG パス、テキストのフィットとレイアウト、キャプション(SRT/VTT/Whisper/ASS)、オーディオ DSP、チャート、カラーツールが、このワークスペース内の個別の crate として提供されます。
- **エージェントに優しい CLI。** JSON 出力モード、安定した終了コード、メディアアセット用のサンドボックス、`validate` / `inspect` / `doctor` コマンドを備えています。[CLI & Agent Reference](docs/user-guide/cli.md) を参照してください。

### Remotion との比較

Rust Motion は Remotion の完全な代替ではありません。両者は異なるトレードオフを選んでいます。

| | Remotion | Rust Motion |
|---|---|---|
| レンダリング | React が DOM をレンダリングし、ヘッドレス Chromium がフレームをキャプチャ | シーングラフをネイティブにラスタライズ(CPU、オプションで GPU) |
| 描画できるもの | ブラウザが描けるものすべて: CSS 全般、SVG、Canvas、Web フォント、React ライブラリ | Scene IR がサポートするもの: シェイプ、パス、テキスト、画像、動画、レイヤー、フィルター、ブレンドモード、Flexbox/Grid レイアウト |
| 制作方法 | TSX / React コンポーネント | Rust、Rhai、Python、または TypeScript SDK(プレーンなオブジェクトで、JSX/React では**ありません**) |
| ランタイム規模 | Node + Chromium | ネイティブバイナリ 1 つ(FFmpeg はオプションの追加形式用) |
| エコシステム | 大規模(Studio、Lambda、テンプレート、コミュニティ) | 若く小規模 |

任意の Web コンテンツや React エコシステムが必要なら Remotion を選んでください。シーンを Rust Motion のシーングラフで表現でき、メモリ、起動時間、決定性、1 台のマシンで多数のレンダリングを実行することを重視するなら Rust Motion を選んでください。何を測定し、何を測定していないかは[ベンチマーク](#ベンチマーク)を参照してください。

---

## ステータス

Rust Motion は [SemVer 1.x](docs/specifications/stability.md) に従います。

**安定(Stable):** `Scene` / `SceneNode` 型、`SceneEmitter` と時間コンテナ(`SceneSequence`、`SceneSeries`、`SceneLoop`、`SceneTransitionSeries`)、プロジェクトスキーマ、レンダラ API、CLI コマンド `render`、`render-project`、`validate`、`inspect`、`doctor`、`probe`、`serve`、そして TypeScript と Python のバインディング。

**実験的(Experimental)**(マイナーリリースで変更される可能性があります):
- `wgpu` GPU バックエンド(CPU ラスタライザが引き続きリファレンスです)、
- ブラウザワーカーバックエンド(`--backend browser`)、
- `rust-motion migrate`: Remotion の `.tsx` ファイル向けのヒューリスティックなスキャフォールダです。出力は忠実な移植ではなく、出発点として扱ってください。

---

## インストール

FFmpeg や FFprobe は不要です。H.264 動画(AAC 音声を含む)は組み込みコードでエンコードされ、H.264 および HEVC の MP4 ファイルも組み込みコードでデコードされます(progressive 8-bit 4:2:0 H.264; 制限事項は[コーデックとコンテナのサポート](docs/user-guide/media-support.md)を参照)。VP9、AV1、ProRes、GIF、WebM/MKV および macOS 以外での H.265 出力には、オプションの `ffmpeg-cli` 機能を有効にしたビルドと `PATH` 上の FFmpeg が必要で、無効な場合はその旨を示すエラーで失敗します。[コーデックとコンテナのサポート](docs/user-guide/media-support.md)を参照し、`rust-motion doctor` で環境を確認してください。

### CLI

```bash
# Prebuilt binary (installs to ~/.local/bin; set RUST_MOTION_INSTALL_DIR to change)
curl -fsSL https://raw.githubusercontent.com/sjkim1127/rust-motion/main/scripts/install.sh | bash

# From crates.io
cargo install --locked rust-motion-cli

# macOS (Homebrew)
brew tap sjkim1127/tap && brew install rust-motion
```

### ライブラリ

```bash
npm install @rust-motion/remotion   # TypeScript SDK
pip install rust-motion             # Python 3.10-3.13
```

Rust では、必要なワークスペース crate(例: `rust-motion-composition` と `rust-motion-rasterizer`)に依存してください。

---

## クイックスタート

同梱の Rhai サンプルを、JSON の props を使って動画にレンダリングします。

```bash
rust-motion render \
  --script examples/hello.rhai \
  --props examples/hello-props.json \
  --output hello.mp4 \
  --width 1280 --height 720 --fps 30 --duration 90
```

または、組み込みレジストリのコンポジションをレンダリングします。

```bash
rust-motion list-compositions
rust-motion render --composition HelloWorld --output video.mp4 --duration 150
```

主なフラグ: `--codec`(`h264`、`h265`、`vp9`、`av1`、`prores`、`gif`、`png`、`jpeg`、`webp`)、`--crf`、`--preset`、`--hw-accel`(デフォルトは `auto`)、`--concurrency`、`--frame-start` / `--frame-end`、`--audio <PATH>`(複数指定可)、そしてメディアアセットを読み込めるディレクトリを制限する `--sandbox-root <DIR>`。完全なリファレンスは [docs/user-guide/cli.md](docs/user-guide/cli.md) にあります。手順に沿った解説は [Quickstart](docs/user-guide/quickstart.md) と [Hello World tutorial](docs/user-guide/hello-world.md) を参照してください。

---

## 動画の作り方

以下はいずれも同じエンジンを対象としています。ワークフローに合うものを選んでください。

### Rhai スクリプト — コンパイル不要のテンプレート

素早い反復とテンプレート化のためのサンドボックス化されたスクリプトです。これは `examples/hello.rhai` です。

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

自動フィットと折り返しに対応したテキストボックスも使えます。

```rhai
// x, y, width, height, text, font_size, min_font_size, max_lines, color, font_file, align
output.text_box(80.0, 120.0, 960.0, 200.0, props.title, 56.0, 24.0, 2, "#ffffff", "assets/Inter-Bold.ttf", "left");
```

### Rust — 型安全なシーン

`SceneEmitter` を実装して、1 フレームをシーンノードのリストとして記述します。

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

`SceneSequence`、`SceneSeries`、`SceneLoop`、`SceneTransitionSeries` で emitter を時間軸上に組み立て、Taffy ベースの `LayoutBox`(Flexbox と Grid)で子要素をレイアウトします。

### TypeScript — Remotion スタイルのヘルパーとレンダーブリッジ

`@rust-motion/remotion` は、Remotion スタイルのヘルパー(`interpolate`、`interpolateColors`、`spring`、`Easing`、`Sequence`、`Series`、`Loop`、`Freeze`、`useCurrentFrame`、`useVideoConfig`)と、ネイティブの `rust-motion` CLI を駆動する Node ブリッジ(`renderMedia`、`renderStill`)を提供します。

**あらかじめ知っておくべき制限:**
- ブリッジがレンダリングするのは、**ネイティブ(Rust)レジストリ**に存在するコンポジションです(`rust-motion list-compositions` を参照)。`Composition({ component })` で登録した TypeScript のコンポーネント関数はネイティブレンダラでは評価*されず*、レンダリングしようとすると明示的なエラーで失敗します。
- React や JSX のランタイムはないため、任意の DOM/CSS を使う既存の Remotion コンポーネントはそのままでは動作しません。
- 多くの Remotion API はまだ実装されていません(例: `staticFile`、`delayRender`、`registerRoot`、`Still`)。[compatibility matrix](docs/specifications/compatibility-matrix.md) を参照してください。
- `renderMedia` / `renderStill` は、バイナリが見つからない場合(インストールするか `RUST_MOTION_BIN` を設定してください)、コンポジションが不明な場合、または CLI が失敗した場合に reject されます。

```typescript
import { renderMedia, renderStill, getCompositions } from '@rust-motion/remotion/renderer';

console.log(await getCompositions()); // native compositions, e.g. HelloWorld, CyberpunkGrid

await renderMedia({
  composition: 'HelloWorld',          // a native composition
  outputLocation: 'out/video.mp4',
  codec: 'h264',
  hwAccel: 'auto',
  inputProps: { title: 'Hello from Node' },
  onProgress: ({ renderedFrames, totalFrames }) => console.log(`${renderedFrames}/${totalFrames}`),
});

await renderStill({ composition: 'HelloWorld', output: 'out/thumb.png', frame: 30 });
```

アニメーションヘルパーは単独でも使えます。たとえば Node スクリプトで値を計算できます。

```typescript
import { interpolate, spring } from '@rust-motion/remotion';

const opacity = interpolate(12, [0, 30], [0, 1], { extrapolateRight: 'clamp' });
const scale = spring({ frame: 12, fps: 30, config: { damping: 12, mass: 0.5, stiffness: 120 } });
```

詳細は [`crates/ts/README.md`](crates/ts/README.md) を参照してください。既存の Remotion コンポーネントからネイティブ移植の雛形を作るには(実験的):

```bash
rust-motion migrate Intro.tsx --target rust --output src/intro.rs   # or: rhai, python
```

[Remotion Migration Guide](docs/user-guide/migration-1.0.md) と [compatibility matrix](docs/specifications/compatibility-matrix.md) を参照してください。

### Python

```python
import rust_motion

# Render a registered composition
rust_motion.render("HelloWorld", "clip.mp4", props={"title": "Hello"},
                   width=1920, height=1080, fps=30.0, duration=90)

# Render a Rhai script
rust_motion.render_script("examples/hello.rhai", "output.mp4",
                          props={"title": "Hello", "subtitle": "From Python",
                                 "background": "#0f172a", "accent": "#6c63ff55"},
                          width=3840, height=2160, fps=60.0, duration=180,
                          hw_accel="auto")

# Still frame
rust_motion.render_still("HelloWorld", frame=30, output="thumbnail.png")
```

このモジュールは、`interpolate`、`spring`、`parse_srt` / `parse_vtt` / `parse_whisper`、`get_video_metadata`、`get_audio_spectrum` などのヘルパーも公開しています。[Python Guide](docs/user-guide/python.md) を参照してください。

### WebAssembly — ブラウザ内プレーヤー

`rust-motion-wasm` は、エンジンの数値計算とキャンバスプレーヤーを `wasm32-unknown-unknown` にコンパイルし、ブラウザでのタイムライン・スクラビングを可能にします。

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

`WasmPlayer` API の全体は [`crates/wasm/README.md`](crates/wasm/README.md) を参照してください。

---

## アーキテクチャ

```text
 ┌────────────────────────────────────────────────────────────────────────┐
 │                      Compositions & entry points                       │
 │   Rust │ Rhai │ Python │ TypeScript SDK │ WebAssembly │ Project (JSON)  │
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
     │ tiny-skia + Rayon       │           │ wgpu (experimental)     │
     │ (reference output)      │           │                         │
     └────────────┬────────────┘           └────────────┬────────────┘
                  └──────────────────┬──────────────────┘
                                     ▼  ordered frames
 ┌────────────────────────────────────────────────────────────────────────┐
 │ Encoder: built-in pure-Rust H.264 + MP4 (VideoToolbox H.264/HEVC on    │
 │ macOS); optional `ffmpeg-cli` feature: FFmpeg for VP9/AV1/ProRes/GIF   │
 │ Stills: PNG, JPEG, WebP                                                │
 └────────────────────────────────────────────────────────────────────────┘
```

---

## ワークスペースの crate

ワークスペースには多数の crate がありますが、多くのユーザーが触れるのは次のものです。

| パッケージ | 目的 |
|---|---|
| [`rust-motion-cli`](crates/cli) | `rust-motion` バイナリ: render、serve、validate、inspect、probe、doctor、migrate。Rhai ランタイム |
| [`rust-motion-composition`](crates/composition) | `SceneEmitter`、シーケンス制御、タイムイベント、Taffy レイアウト、3D シーンヘルパー |
| [`rust-motion-rasterizer`](crates/rasterizer) | Scene IR、CPU(`tiny-skia`)および GPU(`wgpu`)ラスタライザ、フィルター、テキスト |
| [`rust-motion-animation`](crates/animation) | 補間、スプリング物理、イージング、カラートランジション |
| [`rust-motion-transitions`](crates/transitions) | フェード、スライド、ワイプ、フリップ、アイリス、ズーム |
| [`rust-motion-shapes`](crates/shapes) / [`paths`](crates/paths) | プロシージャルなシェイプ。SVG パスの解析、長さ、ダッシュ、モーフィング |
| [`rust-motion-noise`](crates/noise) | Remotion 互換の simplex noise、fBm、turbulence |
| [`rust-motion-captions`](crates/captions) | SRT / VTT / Whisper / ASS のパースとアニメーションキャプション |
| [`rust-motion-media`](crates/media) | メディアのプローブ、サンプル抽出、オーディオ可視化 |
| [`rust-motion-audio-dsp`](crates/audio-dsp) | オーディオエフェクトとダイナミクス |
| [`rust-motion-charts`](crates/charts) | アニメーションする棒グラフ、折れ線グラフ、円グラフ |
| [`rust-motion-renderer`](crates/renderer) | フレームから動画へのエンコード(ピュア Rust H.264、オプションで FFmpeg)、静的サーバー |
| [`rust-motion-h264enc`](crates/h264enc) / [`h264dec`](crates/h264dec) / [`hevc`](crates/hevc) | ピュア Rust の H.264 エンコーダ。H.264・HEVC デコーダ |
| [`rust-motion-aacenc`](crates/aacenc) | MP4 音声用のピュア Rust AAC-LC エンコーダ |
| [`rust-motion-project`](crates/project) | `.rust_motion.json` プロジェクトスキーマ([フォーマット](docs/specifications/project-format.md)) |
| [`rust-motion-ts`](crates/ts) | TypeScript SDK(`@rust-motion/remotion`)とそのネイティブブリッジ |
| [`rust-motion-python`](crates/python) | Python SDK(PyO3) |
| [`rust-motion-wasm`](crates/wasm) | WebAssembly ビルドとブラウザ内プレーヤー |

リポジトリには、コンピュータビジョンとカラー機能に使われる画像・色彩科学系の crate(`algo`、`color`、`cms`、`lensdb`、`psd`、`dng` など)も含まれています。

---

## ベンチマーク

測定結果は [`benchmarks/`](benchmarks/) にあり、そこにあるスクリプトで再現できます。ここでは実際に測定した値のみを引用しています。方法論と注意事項(Apple Silicon、macOS)は [`BATTLE_REPORT.md`](benchmarks/BATTLE_REPORT.md) を参照してください。

| ワークロード | Remotion | Rust Motion |
|---|---|---|
| 720p スプリングシーン、4 ワーカー/スレッド — GitHub ホストの `ubuntu-24.04`(4 vCPU)、Remotion 4.0.547 | 16.949 s | 1.288 s(≈13.16 倍高速、5 回のペア実行の中央値) |
| 720p スプリングシーン、4 ワーカー/スレッド — Apple M4 Pro、Remotion 4.0.495(以前の測定) | 11.041 s | 2.192 s(≈5.04 倍高速、3 回のペア実行の中央値) |
| 720p スプリングシーン — ピーク RSS | 未測定 | 143.84 MB |
| 1080p テキスト/VFX シーン(180 フレーム) — レンダリング時間 | 未測定 | 9.683 s(≈18.6 FPS) |
| 1080p テキスト/VFX シーン — ピーク RSS | 未測定 | 277.77 MB |

最初の 2 行は同じワークロード(矩形 32 個、ウォームレンダリングとエンコード)であり、比率はマシンと Remotion のバージョンに大きく依存するため、一般的な高速化の主張ではなく目安として扱ってください。最初の行は **Benchmark** ワークフローで再現できます。レポート内のサーバーレスのコスト数値は、仮定した入力から得たモデル出力であり、測定値ではありません。実際の Remotion 実装に対するスプリングカーネルのマイクロベンチマークは [`benchmarks/README.md`](benchmarks/README.md) にあります。

---

## 開発

```bash
# Build and test the workspace (the Python crate needs a Python toolchain)
cargo test --workspace --exclude rust-motion-python

# Lint
cargo clippy --workspace --all-targets

# TypeScript SDK tests
node --test crates/ts/tests/*.test.mjs

# Verify version consistency before a release
./scripts/verify-release.sh
```

---

## ドキュメント

- [Quickstart](docs/user-guide/quickstart.md) と [Hello World tutorial](docs/user-guide/hello-world.md)
- [CLI & Agent Reference](docs/user-guide/cli.md) と [AI-first rendering](docs/specifications/ai-first-rendering.md)
- [Python Guide](docs/user-guide/python.md)
- [Remotion Migration Guide](docs/user-guide/migration-1.0.md) と [compatibility matrix](docs/specifications/compatibility-matrix.md)
- [Backend Capabilities](docs/architecture/backends.md) と [hybrid rendering](docs/architecture/hybrid-rendering.md)
- [Project Format](docs/specifications/project-format.md) と [time events](docs/user-guide/time-events.md)
- [API Stability](docs/specifications/stability.md)、[Security](docs/architecture/security.md)、[Release Runbook](docs/development/release-runbook.md)
- [Changelog](CHANGELOG.md)

---

## ライセンス

以下のいずれかのライセンスで提供されます。

- Apache License, Version 2.0 ([LICENSE](LICENSE) または http://www.apache.org/licenses/LICENSE-2.0)
- MIT license ([LICENSE-MIT](LICENSE-MIT) または http://opensource.org/licenses/MIT)

どちらを選択するかは利用者の任意です。
