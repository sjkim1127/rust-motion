<p align="center">
  <a href="README.md">English</a> | <a href="README.ko.md">한국어</a> | <b>日本語</b> | <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <sub>この文書は <a href="README.md"><code>README.md</code></a> のコミット <a href="https://github.com/rust-motion/rust-motion/commit/bc5a64a0a5d620d85f985432aa8cd1bd3656c229"><code>bc5a64a</code></a> を基準に翻訳しました。内容に差異がある場合は英語の原文が優先されます。</sub>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/logo-dark.svg" />
    <img src="./assets/logo.svg" alt="Rust Motion" width="560" />
  </picture>
</p>

<p align="center">
  <b>ブラウザ不要で決定論的に動作する、プログラマブルな動画エンジン。フレームを Rust、Rhai、Python、または WebAssembly で記述し、ネイティブのマルチスレッド・ラスタライザでレンダリングします。既存の Remotion プロジェクトは任意の委譲ブリッジで実行できます。</b>
</p>

<p align="center">
  <a href="https://github.com/rust-motion/rust-motion/actions/workflows/ci.yml"><img src="https://github.com/rust-motion/rust-motion/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="#ライセンス"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-4ec9b0?style=flat-square" alt="License" /></a>
  <img src="https://img.shields.io/badge/version-2.0.0-6c63ff?style=flat-square" alt="Version 2.0.0" />
  <a href="docs/specifications/stability.md"><img src="https://img.shields.io/badge/API-SemVer%202.x-22c55e?style=flat-square" alt="SemVer 2.x" /></a>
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
- **多様なフロントエンド、単一のエンジン。** Rust、Rhai スクリプト、Python、WebAssembly のいずれも、同じ `Scene` IR を生成します。既存の Remotion プロジェクトは任意の委譲ブリッジを使用します。
- **充実した機能。** アニメーション(補間、スプリング、イージング)、トランジション、ノイズ、シェイプと SVG パス、テキストのフィットとレイアウト、キャプション(SRT/VTT/Whisper/ASS)、オーディオ DSP、チャート、カラーツールが、このワークスペース内の個別の crate として提供されます。
- **エージェントに優しい CLI。** JSON 出力モード、安定した終了コード、メディアアセット用のサンドボックス、`validate` / `inspect` / `doctor` コマンドを備えています。[CLI & Agent Reference](docs/user-guide/cli.md) を参照してください。 `rust-motion skill install` を実行すると、コーディングエージェントが使い方を学びます。 [`rust-motion mcp`](docs/user-guide/cli.md#313-mcp) を使うと、エージェントが MCP でプロジェクトを編集する様子をブラウザで見られます。

### Remotion との比較

Rust Motion は Remotion の完全な代替ではありません。両者は異なるトレードオフを選んでいます。

| | Remotion | Rust Motion |
|---|---|---|
| レンダリング | React が DOM をレンダリングし、ヘッドレス Chromium がフレームをキャプチャ | シーングラフをネイティブにラスタライズ(CPU、オプションで GPU) |
| 描画できるもの | ブラウザが描けるものすべて: CSS 全般、SVG、Canvas、Web フォント、React ライブラリ | Scene IR がサポートするもの: シェイプ、パス、テキスト、画像、動画、レイヤー、フィルター、ブレンドモード、Flexbox/Grid レイアウト |
| 制作方法 | TSX / React コンポーネント | Rust、Rhai、Python、または WebAssembly。既存の Remotion プロジェクトは任意の委譲ブリッジで実行 |
| ランタイム規模 | Node + Chromium | ネイティブバイナリ 1 つ |
| エコシステム | 大規模(Studio、Lambda、テンプレート、コミュニティ) | 若く小規模 |

任意の Web コンテンツや React エコシステムが必要なら Remotion を選んでください。シーンを Rust Motion のシーングラフで表現でき、メモリ、起動時間、決定性、1 台のマシンで多数のレンダリングを実行することを重視するなら Rust Motion を選んでください。既存の Remotion プロジェクトは任意の [Remotion 互換ブリッジ](docs/user-guide/remotion-compat.md)でほぼそのまま実行でき、そのモードでのみ Node.js と Chromium を使用します。何を測定し、何を測定していないかは[ベンチマーク](#ベンチマーク)を参照してください。

---

## ギャラリー

### 現在の Rust Motion で制作した作品

<p align="center">
  <img src="./assets/luna-moth-collage.jpg" alt="扇形模様の空と花畑の間で、羽に目を持つオオミズアオが石のアーチの上に浮かぶコラージュ" width="480" />
</p>

WGSL シェーダーを含む 1 本の Rhai スクリプト [`examples/luna-moth-collage.rhai`](examples/luna-moth-collage.rhai) で描いており、画像ファイルは使いません。シェーダーは GPU でしか実行されないため、`--backend gpu` が必要です。このリポジトリをチェックアウトしたディレクトリで実行してください。

```bash
cargo run --release -p rust-motion-cli -- render \
  --script examples/luna-moth-collage.rhai --backend gpu \
  --width 1080 --height 1350 --fps 30 --duration 120 -o luna-moth.mp4
```

出力は 1080x1350、4 秒の動画で、上の画像はその最初のフレームを縮小したものです。

### 実験的な 3D の目標画像

以下は今後の 3D 対応で目標とする画像です。[`examples/3d-art`](examples/3d-art) のプロトタイプレンダラーで描いたもので、**まだ Rust Motion エンジンでレンダリングしたものではありません**。画像、テクスチャ、メッシュのファイルは使っていません。

| ハート | クイリング | ゼリー |
|---|---|---|
| ![つやのある立体的なハートの列](assets/3d-art/hearts.jpg) | ![巻いた紙のコイルとリボン](assets/3d-art/quill.jpg) | ![さくらんぼをのせた虹色のゼリードーム](assets/3d-art/jelly.jpg) |
| **ガラス** | **花の束** | **おもちゃの生き物** |
| ![宙に浮かぶ透明なガラスの形状](assets/3d-art/glass.jpg) | ![つやのあるおもちゃの花とブロックの束](assets/3d-art/flower-cluster.jpg) | ![棒付きキャンディーを持つ小さなおもちゃの生き物](assets/3d-art/toy-creature.jpg) |

各プロジェクトの実行方法: [ハートとクイリング](examples/3d-art/hearts-quill/README.md)、[ゼリーとガラス](examples/3d-art/jelly-glass/README.md)、[花の束とおもちゃの生き物](examples/3d-art/toys/README.md)。

---

## ステータス

Rust Motion は [SemVer 2.x](docs/specifications/stability.md) に従います。

**安定(Stable):** `Scene` / `SceneNode` 型、`SceneEmitter` と時間コンテナ(`SceneSequence`、`SceneSeries`、`SceneLoop`、`SceneTransitionSeries`)、プロジェクトスキーマ、レンダラ API、CLI コマンド `render`、`render-project`、`validate`、`inspect`、`doctor`、`probe`、`serve`、`wgpu` GPU バックエンド(`--backend gpu`。CPU ラスタライザが引き続きリファレンスでありデフォルトです)、そして Python のバインディング。

**実験的(Experimental)**(マイナーリリースで変更される可能性があります):
- ブラウザワーカーバックエンド(`--backend browser`)、
- 任意の Remotion 互換ブリッジ(`rust-motion remotion ...`): ユーザーのプロジェクトにインストールされた Remotion パッケージと Node.js に委譲します、
- `rust-motion migrate`: Remotion の `.tsx` ファイル向けのヒューリスティックなスキャフォールダです。出力は忠実な移植ではなく、出発点として扱ってください。

---

## インストール

外部のメディアツールは不要で、使用されません。H.264 動画(AAC 音声を含む)は組み込みコードでエンコードされ、H.264 および HEVC の MP4 ファイルも組み込みコードでデコードされます(progressive 8-bit 4:2:0 H.264; 制限事項は[コーデックとコンテナのサポート](docs/user-guide/media-support.md)を参照)。アニメーション GIF 出力(`--codec gif`、`.gif`)とロスレス RGBA8 の RMLC 出力(`--codec lossless`、`.rmlc`)も組み込まれています。外部プレーヤーは RMLC を読み込めません。形式は [RMLC v1 仕様](docs/specifications/rmlc-v1.md)に記載されています。VP9、AV1、ProRes の出力、WebM/MKV コンテナおよび macOS 以外での H.265 出力はサポートされていません。[コーデックとコンテナのサポート](docs/user-guide/media-support.md)を参照し、`rust-motion doctor` で環境を確認してください。

### CLI

```bash
# Prebuilt binary (installs to ~/.local/bin; set RUST_MOTION_INSTALL_DIR to change)
curl -fsSL https://raw.githubusercontent.com/rust-motion/rust-motion/main/scripts/install.sh | bash

# From crates.io
cargo install --locked rust-motion-cli

# Homebrew (macOS, Linux x86-64)
brew install rust-motion/tap/rust-motion
```

### ライブラリ

```bash
pip install rust-motion             # Python 3.10-3.13
```

Rust では、必要なワークスペース crate(例: `rust-motion-composition` と `rust-motion-rasterizer`)に依存してください。

---

## クイックスタート

内蔵レジストリのコンポジションをレンダリングします。ほかのファイルは不要です。

```bash
rust-motion render --composition HelloWorld --output video.mp4
rust-motion list-compositions
```

または、Rhai のサンプルと JSON props をダウンロードしてレンダリングします。

```bash
curl -fsSLO https://raw.githubusercontent.com/rust-motion/rust-motion/main/examples/hello.rhai
curl -fsSLO https://raw.githubusercontent.com/rust-motion/rust-motion/main/examples/hello-props.json
rust-motion render \
  --script hello.rhai \
  --props hello-props.json \
  --output hello.mp4 \
  --width 1280 --height 720 --fps 30 --duration 90
```

主なフラグ: `--codec`(`h264`、`h265`、`vp9`、`av1`、`prores`、`gif`、`lossless`、`png`、`jpeg`、`webp`)、`--crf`、`--preset`、`--hw-accel`(デフォルトは `auto`)、`--concurrency`、`--frame-start` / `--frame-end`、`--audio <PATH>`(複数指定可)、そしてメディアアセットを読み込めるディレクトリを制限する `--sandbox-root <DIR>`。完全なリファレンスは [docs/user-guide/cli.md](docs/user-guide/cli.md) にあります。手順に沿った解説は [Quickstart](docs/user-guide/quickstart.md) と [Hello World tutorial](docs/user-guide/hello-world.md) を参照してください。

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

### Remotion プロジェクト — 任意の委譲ブリッジ

既存の Remotion プロジェクトは、任意の `rust-motion remotion` コマンドでほぼ変更せずにレンダリングできます。プロジェクトにインストールされた公式 Remotion パッケージ(`@remotion/bundler`、`@remotion/renderer`)が Node.js と Chromium を使ってバンドルとレンダリングを行うため、React DOM、CSS、`staticFile`、`delayRender`、トランジション、canvas/WebGL は Remotion 本来の動作に従います。

```bash
rust-motion remotion compositions src/index.ts
rust-motion remotion render src/index.ts --composition HelloWorld --output out/video.mp4
rust-motion remotion still src/index.ts --composition HelloWorld --output out/thumb.png --frame 30
```

この経路は任意であり、Node.js 18 以上、Remotion 4.x パッケージ、Remotion のブラウザ前提条件が必要です。Remotion のライセンスはユーザーのプロジェクトの責任です。ネイティブな Rust/Rhai/Python レンダラが既定で、Node.js や Chromium を起動しません。オプション、JSON 出力、終了コード、制限事項は [Remotion 互換ブリッジ](docs/user-guide/remotion-compat.md)を参照してください。

既存の Remotion コンポーネントからネイティブ移植の雛形を作るには(実験的):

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
rust_motion.render_script("hello.rhai", "output.mp4",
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

## ワークスペースの crate

ワークスペースには多数の crate がありますが、多くのユーザーが触れるのは次のものです。

| パッケージ | 目的 |
|---|---|
| [`rust-motion-cli`](crates/cli) | `rust-motion` バイナリ: render、serve、validate、inspect、probe、doctor、migrate。Rhai ランタイム |
| [`rust-motion-composition`](crates/composition) | `SceneEmitter`、シーケンス制御、タイムイベント、Taffy レイアウト、3D シーンヘルパー |
| [`rust-motion-rasterizer`](crates/rasterizer) | Scene IR、CPU(`tiny-skia`)および GPU(`wgpu`)ラスタライザ、フィルター、テキスト |
| [`rust-motion-typeface`](crates/typeface) | コードで描く内蔵書体: フォントファイルなしでラテン、ギリシャ、キリル文字、ハングルと記号を表示 |
| [`rust-motion-animation`](crates/animation) | 補間、スプリング物理、イージング、カラートランジション |
| [`rust-motion-transitions`](crates/transitions) | フェード、スライド、ワイプ、フリップ、アイリス、ズーム |
| [`rust-motion-shapes`](crates/shapes) / [`paths`](crates/paths) | プロシージャルなシェイプ。SVG パスの解析、長さ、ダッシュ、モーフィング |
| [`rust-motion-noise`](crates/noise) | Remotion 互換の simplex noise、fBm、turbulence |
| [`rust-motion-captions`](crates/captions) | SRT / VTT / Whisper / ASS のパースとアニメーションキャプション |
| [`rust-motion-media`](crates/media) | メディアのプローブ、サンプル抽出、オーディオ可視化 |
| [`rust-motion-audio-dsp`](crates/audio-dsp) | オーディオエフェクトとダイナミクス |
| [`rust-motion-charts`](crates/charts) | アニメーションする棒グラフ、折れ線グラフ、円グラフ |
| [`rust-motion-renderer`](crates/renderer) | フレームから動画へのエンコード(ピュア Rust H.264)、静的サーバー |
| [`rust-motion-h264enc`](crates/h264enc) / [`h264dec`](crates/h264dec) / [`hevc`](crates/hevc) | ピュア Rust の H.264 エンコーダ。H.264・HEVC デコーダ |
| [`rust-motion-aacenc`](crates/aacenc) | MP4 音声用のピュア Rust AAC-LC エンコーダ |
| [`rust-motion-project`](crates/project) | `.rust_motion.json` プロジェクトスキーマ([フォーマット](docs/specifications/project-format.md)) |
| [`rust-motion-python`](crates/python) | Python SDK(PyO3) |
| [`rust-motion-wasm`](crates/wasm) | WebAssembly ビルドとブラウザ内プレーヤー |

リポジトリには、コンピュータビジョンとカラー機能に使われる画像・色彩科学系の crate(`algo`、`color`、`cms`、`lensdb`、`psd`、`dng` など)も含まれています。

---

## ベンチマーク

各 crate にはマイクロベンチマーク(`cargo bench -p <crate> --bench micro`)があり、**Benchmark** ワークフローは変更前後の `gpu_profile` の時間を比較します。性能に関するメモは [`docs/performance/`](docs/performance/) に、以前の計測スクリプトは [`benchmarks/`](benchmarks/) にあります。ここに掲載していた Remotion との比較数値は、それを生成した FFmpeg ベースのスクリプトとともに削除しました。

---

## 開発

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
