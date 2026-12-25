# CLI & Agent Interface Reference

The `rust-motion` CLI is a first-class product surface in Rust Motion 1.0, engineered for both human developers and autonomous AI coding agents.

---

## 0. Installation

### Standalone Shell Installer (Recommended for AI Agents & CI)
Downloads and extracts the pre-built binary for your OS and architecture (`linux-x86_64`, `macos-aarch64`, `macos-x86_64`):
```bash
curl -fsSL https://raw.githubusercontent.com/rust-motion/rust-motion/main/scripts/install.sh | bash
```
Set `RUST_MOTION_INSTALL_DIR` to change the destination (default: `~/.local/bin`).

### Homebrew (macOS, Linux x86-64)
```bash
brew install rust-motion/tap/rust-motion
```

### Python Package (PyPI)
```bash
pip install rust-motion
# or via uv:
uv tool install rust-motion
```

---

## 1. Exit Code Contract

All invocations return stable, predictable exit codes:

| Code | Constant | Meaning | Actionable Agent Response |
| :---: | :--- | :--- | :--- |
| **0** | `EXIT_SUCCESS` | Command completed successfully. | Proceed to next task. |
| **1** | `EXIT_GENERAL_ERROR` | Unhandled error during execution. | Inspect error message in log/JSON. |
| **2** | `EXIT_INVALID_ARGUMENTS`| Flag, option, or argument parse failure. | Correct command flags according to `--help`. |
| **3** | `EXIT_MISSING_DEPENDENCY`| A required capability is missing (an optional tool such as Node, or an unsupported codec/container). | Use a supported built-in codec (see [media support](media-support.md)) or install the required tool. |
| **4** | `EXIT_VALIDATION_ERROR` | Preflight schema, script, or asset validation error. | Fix asset paths or schema errors reported in JSON details. |
| **5** | `EXIT_TIMEOUT_OR_CANCELLED`| Execution exceeded `--timeout-seconds` or was cancelled. | Increase timeout or adjust complexity. |

---

## 2. Machine-Readable Mode (`--json` & `RUST_MOTION_JSON`)

To ensure AI coding agents never need to parse unstructured human logs:
- Pass the global flag `--json`.
- Or set the environment variable `RUST_MOTION_JSON=1`.

All structured outputs and error payloads conform to valid JSON schemas.

The result of `render` has a `warnings` array of strings. It names what was not rendered as
written, once for each render, however many frames it affects. For example, the CPU does not run
`shader()` source and draws a placeholder gradient; render with `--backend gpu` to run it. Such
warnings are also printed to stderr.

A `render` that succeeds also prints one completion record to stderr, with or without `--json`: a
single JSON line marked `"rust_motion_render": true`.

| Field | Meaning |
| :--- | :--- |
| `backend` | `native`, `gpu` (also the Metal backend) or `browser` |
| `elapsed_ms` | Time spent rendering, encoding and saving the output. Unlike `elapsed_ms` of the `--json` result, it leaves out loading the composition and setting up the backend |
| `encoded_frames` | Frames rendered: 1 for a still |
| `encoded_fps` | Frames rendered per second of `elapsed_ms` |
| `fps` | Frame rate of the output: that of the composition, divided by `--frame-step` |
| `resolution` | Size of the output, after `--scale` |
| `gpu_frames`, `cpu_fallback_frames` | Frames drawn on the GPU, and on the CPU in its place |
| `fallback_reason` | Why a frame used the CPU, or `null` when none did |

The other fields are cache counters and stage timings, which are 0 where a backend does not measure
them.

---

## 3. Subcommands

### 3.1 `doctor`
Inspects the host environment, optional `node` runtime, temp directory permissions, hardware acceleration, and supported codecs.

```bash
rust-motion doctor [--json]
```

Exit code: `0` if ready, `3` if critical dependencies are missing.

---

### 3.2 `validate`
Evaluates a composition the way `render` does, without drawing it or needing a GPU: it loads the
project file, Rhai script or registered composition and builds the scene of every frame. It reports
script errors, including those that only some frames reach, and `shader()` sources that do not
compile.

```bash
# Validate a project file
rust-motion validate --project project.rust_motion.json [--json]

# Validate a Rhai script and props file
rust-motion validate --script video.rhai --props props.json [--width 1280 --height 720 --fps 60 --duration 300] [--sandbox-root DIR] [--permissive] [--json]

# Validate a registered Rust composition
rust-motion validate --composition HelloWorld [--json]
```

`--width`, `--height`, `--fps` and `--duration` take the same values and defaults as for `render`
(1920, 1080, 30, 150). Pass what you render with, because a script sees them. A project file sets
its own.

A script may read files, such as fonts, from its own directory only. `--sandbox-root` (alias
`--media-root`, repeatable) and `--permissive` change that as they do for `render`.

The report lists `errors` and `warnings`, and `details.frames_evaluated` counts the frames that were
built. A `shader()` node adds a warning, because only the GPU backend runs its source. Projects with
the `browser` backend are checked against the schema and their assets only, with a warning.

Exit code: `0` if valid, `4` if invalid (`EXIT_VALIDATION_ERROR`). Warnings do not change it.

---

### 3.3 `inspect`
Discovers system capabilities, codec support, or inspects project and media files.

```bash
# Discover supported rendering backends and capabilities
rust-motion inspect --backends [--json]

# Discover supported codecs and hardware encoder availability
rust-motion inspect --codecs [--json]

# List all registered built-in compositions
rust-motion inspect --compositions [--json]

# Inspect a .rust_motion.json project file
rust-motion inspect project.rust_motion.json [--json]

# Inspect a media file (duration, streams, dimensions, codecs)
rust-motion inspect video.mp4 [--json]
```

---

### 3.4 `render`
Renders video or still images.

```bash
rust-motion render [OPTIONS]
```

#### Key Options:
- **Composition Source**:
  - `--composition <ID>`: Name of registered Rust composition.
  - `--script <PATH>`: Path to Rhai script ([Rhai reference](rhai.md)).
  - `--props <PATH>`: JSON props file.
- **Output**:
  - `-o, --output <PATH>`: Output media path (default: `out.mp4`).
  - `--codec <CODEC>`: `h264`, `hevc`, `vp9`, `av1`, `prores`, `gif` (looping animation, at most 50 fps), `lossless` (alias `rmlc`, writes `.rmlc`), `png`, `jpeg`, `webp`. See [media support](media-support.md) for which of these the built-in encoders write.
  - `--backend <BACKEND>`: `native` (default), `gpu`, `browser`.
- **Dimensions & Timing**:
  - `--width <U32>` (default: 1920)
  - `--height <U32>` (default: 1080)
  - `--fps <F64>` (default: 30.0)
  - `--duration <U32>`: Total frames (default: 150)
  - `--frame-start <U32>`: First frame (default: 0)
  - `--frame-end <U32>`: Last frame (inclusive)
  - `--frame-step <U32>`: Subsample every Nth frame (default: 1)
- **Performance & Encoding**:
  - `--concurrency <N>`: Worker thread count (default: CPU cores)
  - `--crf <U32>`: Quality CRF (default: 18)
  - `--preset <NAME>`: Encoder preset (default: "fast")
  - `--encoder <MODE>`: `auto` or `native` (both use the built-in encoder)
  - `--hw-accel <MODE>`: `auto`, `none`, `videotoolbox`, `vaapi`, `nvenc`, `qsv`, `d3d11va`
  - `--timeout-seconds <SECS>`: Abort render after timeout
  - `--profile`: Output telemetry and pipeline stage timings table
  - `--strict-gpu` [EXPERIMENTAL]: Fail instead of rendering any part of a frame on the CPU. Needs `--backend gpu` or `auto` and a hardware adapter; see [backends](../architecture/backends.md#32-gpu--accelerated-wgpu-backend)
- **Security & Sandboxing**:
  - `--sandbox-root <DIR>`: Permitted asset root directory (may be repeated)
  - `--permissive`: Disable sandbox isolation

---

### 3.5 `serve`
Launches the WebSocket preview server for Studio or custom live-editing environments.

```bash
rust-motion serve --script video.rhai --port 7890
```

---

### 3.6 `probe`
Probes audio/video container metadata and streams.

```bash
rust-motion probe video.mp4 [--full]
```

---

### 3.7 `migrate`
Scaffolds Remotion TypeScript components into Rust/Rhai templates.

```bash
rust-motion migrate -i RemotionComp.tsx -t rhai -o comp.rhai
```

---

### 3.8 `remotion` (optional compatibility bridge)
Renders existing Remotion projects by delegating to the official `@remotion/bundler` and
`@remotion/renderer` packages installed in the user's project through Node.js. The native Rust
renderer is not used in this mode.

```bash
rust-motion remotion compositions src/index.ts [--props props.json]
rust-motion remotion render src/index.ts --composition HelloWorld --output out.mp4
rust-motion remotion still src/index.ts --composition HelloWorld --output out.png --frame 30
```

Requires Node.js 18+, a Remotion 4.x project and Remotion's browser prerequisites; see
[Remotion compatibility bridge](remotion-compat.md) for the full option list, JSON output,
exit codes and limitations.

---

### 3.9 `vector` (experimental VEX IR)
Validates, formats, compiles and inspects Rust Motion's typed vector graphics and motion IR. Text
sources are canonical DSL (`.vext`) or JSON HIR (`.vex.json`); compiled files are checksummed VEX
v1 binaries (`.vex`). Every subcommand supports `--json` / `RUST_MOTION_JSON=1` and exits with
`0` on success, `1` for I/O/general errors, `2` for argument errors and `4` for parse, validation
or binary errors.

```bash
rust-motion vector check logo.vext --json       # parse + validate DSL/JSON/binary
rust-motion vector compile logo.vext -o logo.vex --json
rust-motion vector inspect logo.vex --json      # scene, tables, timeline, sections/checksums
rust-motion vector fmt logo.vext [--write] [--json]
```

`compile` defaults to the input path with extension `.vex` and reports byte count, full-file
SHA-256, scene metadata and table statistics. `inspect` reports section offsets/sizes/counts and
both the container checksum and full-file hash. JSON failures return
`{ "ok": false, "input": "...", "diagnostics": [{ "code": "VEX_...", "message": "...", "span": ... }] }`.
See [VEX vector IR](vector-ir.md) and the [VEX v1 specification](../specifications/vex-v1.md).

---

### 3.10 `font`
`font build` writes the built-in typeface to a TrueType file, in any weight from 100 to 900 and any width from 60 to 140 percent. The file has Latin, Greek, Cyrillic, Hangul and common symbols and can be installed or used in other programs. Rendering does not need it; scripts choose a style with [`weight` and `typeface`](rhai.md#weight-and-width).

```bash
rust-motion font build --weight 700 --width 90 --name "My Font" --output MyFont.ttf
```

With `--json`, the result has `output`, `name`, `weight`, `width` and `bytes`.

`font convert` turns a `.ttf`, `.otf`, `.ttc`, `.otc`, `.woff` or `.woff2` file into a TrueType file, and can keep only the characters that a video needs. A 55 MB Korean system font reduced to a short text takes about 170 KB, small enough to keep next to a script.

```bash
rust-motion font convert input.otf --output MyFont.ttf
rust-motion font convert input.ttc --face 2 --text "안녕하세요" --output MyFont.ttf
rust-motion font convert input.woff2 --text-file video.rhai --text-file props.json --output MyFont.ttf
```

- `--text` and `--text-file` keep the characters in a text or in UTF-8 files, together with their kerning and ligatures. The command compares the text in both fonts and fails if it would look different. Characters that the font does not have are listed.
- `--face` chooses a font of a collection, counted from 0. The output lists the fonts of the collection.
- CFF outlines (most `.otf` files) become TrueType outlines that differ by about 1/2000 of the font size.
- A variable font that is reduced or has CFF outlines keeps only its default style. Fonts that have only pictures, such as emoji fonts, are errors.

Make sure that the licence of the font allows converting it. A note appears if the font is marked as not to be embedded. With `--json`, the result has `output`, `name`, `face`, `faces` (names), `characters` (count), `missing`, `embedding`, `input_bytes` and `bytes`.

---

### 3.11 `skill`
Teaches coding agents to make videos with this command. The skill is a Markdown file with a workflow, a complete script, the drawing functions and common errors, and it matches the installed version.

```bash
rust-motion skill install                        # .claude/skills/rust-motion/SKILL.md
rust-motion skill install --dir .agents/skills   # for agents that read another folder
rust-motion skill show                           # print it
```

`install` does nothing if the same skill is there, and needs `--force` to replace a different one. Run it again after updating `rust-motion`.

---

### 3.12 `scene3d`
Draws a [3D scene document](scene3d-documents.md) to a PNG with the CPU renderer.

```bash
rust-motion scene3d render scene.json -o scene.png
```

A document that does not resolve, or a model file that may not be read, exits with 4; a file that cannot be read or written, with 1. The output file is written only after the scene is drawn. With `--json`, the result has `ok`, `output`, `width` and `height`, or `ok` and `error`.

---

### 3.13 `studio`
Opens a browser preview on `127.0.0.1`.

```bash
rust-motion studio                        # the built-in compositions, port 1420
rust-motion studio --project scene.json   # a 3D scene document, redrawn on every save
```

See [Live preview](scene3d-documents.md#live-preview) for what the scene page shows.
