# Remotion compatibility bridge (optional)

`rust-motion remotion ...` is an optional compatibility path for existing
[Remotion](https://www.remotion.dev/) projects. It delegates bundling and rendering to the
**official Remotion packages** installed in your project (`@remotion/bundler` and
`@remotion/renderer`), driven by a small Node.js bridge embedded in the Rust Motion CLI.

The native Rust renderer is untouched: it stays browser-free, deterministic and the default for
`rust-motion render`. Node.js, Remotion, Chromium and their prerequisites are only used when a
`remotion` subcommand runs. See [ADR 0003](../adr/0003-remotion-compatibility-by-delegation.md)
for why this is a separate delegated path instead of a TypeScript reimplementation of Remotion.

## Requirements

In the Remotion project directory (the directory with your `package.json`):

- Node.js 18 or newer on `PATH`, or `--node <PATH>` / `RUST_MOTION_NODE_BIN`;
- a Remotion 4.x project with `remotion`, `@remotion/bundler`, `@remotion/renderer`, `react` and
  `react-dom` installed:

```bash
npm install remotion @remotion/bundler @remotion/renderer react react-dom
```

- the browser (Chrome / Chrome Headless Shell) and any other prerequisites Remotion needs. Point
  Rust Motion at a specific browser with `--browser-executable <PATH>` if Remotion cannot find one
  automatically. Follow Remotion's own installation guide for its browser and media tools.

Remotion is not bundled with Rust Motion. Its licence is between you and Remotion; review it
before using Remotion in your organisation.

## Commands

### List compositions

```bash
rust-motion remotion compositions src/index.ts [--props props.json]
```

Bundles the project, calls `getCompositions()` from `@remotion/renderer`, and prints each
composition's id, dimensions, fps and duration. With `--json` it prints:

```json
{
  "ok": true,
  "remotion": true,
  "compositions": [
    { "id": "HelloWorld", "width": 1920, "height": 1080, "fps": 30, "durationInFrames": 150 }
  ]
}
```

### Render a video

```bash
rust-motion remotion render src/index.ts \
  --composition HelloWorld \
  --output out/video.mp4
```

Options:

| Option | Description |
| --- | --- |
| `-c, --composition <ID>` | Remotion composition id (required) |
| `-o, --output <PATH>` | Output file (default `out.mp4`); missing parent directories are created |
| `-p, --props <PATH>` | JSON object passed as Remotion `inputProps` |
| `--codec <NAME>` | Remotion codec name, passed through (default `h264`) |
| `--crf <N>` | Passed as Remotion `crf` |
| `--concurrency <N>` | Passed as Remotion `concurrency` |
| `--frame-start <N>` / `--frame-end <N>` | Passed as Remotion `frameRange`; `--frame-start` alone renders to the last frame |
| `--browser-executable <PATH>` | Browser binary passed to Remotion |
| `--log-level <LEVEL>` | Passed to Remotion (`error`, `warn`, `info`, `verbose`, …) |
| `--node <PATH>` | Node.js executable used for the bridge (default `node`) |

The command selects the composition with `selectComposition()` and renders it with
`renderMedia()`. Progress is printed to stderr in Rust Motion's usual format, and `--json`
prints one result object on stdout:

```json
{
  "ok": true,
  "remotion": true,
  "output": "out/video.mp4",
  "composition": {
    "id": "HelloWorld",
    "width": 1920,
    "height": 1080,
    "fps": 30,
    "durationInFrames": 150
  },
  "codec": "h264",
  "frames": 150
}
```

### Render a still

```bash
rust-motion remotion still src/index.ts \
  --composition HelloWorld \
  --output out/thumb.png \
  --frame 30
```

| Option | Description |
| --- | --- |
| `-c, --composition <ID>` | Remotion composition id (required) |
| `-o, --output <PATH>` | Output image (default `out.png`) |
| `--frame <N>` | Frame to render (default `0`) |
| `--image-format <FORMAT>` | `png`, `jpeg` or `webp`; defaults to the output extension (`jpg`/`jpeg` → `jpeg`, `webp` → `webp`, otherwise `png`) |
| `-p, --props <PATH>` | JSON object passed as Remotion `inputProps` |
| `--browser-executable <PATH>` | Browser binary passed to Remotion |
| `--log-level <LEVEL>` | Passed to Remotion |
| `--node <PATH>` | Node.js executable used for the bridge |

The still is rendered with `renderStill()`. `--json` returns the same envelope shape with
`output`, `composition`, `frame` and `imageFormat`.

## Exit codes and errors

The Remotion commands follow the CLI contract in [CLI reference](cli.md):

- `0` — bundle, render and output file succeeded;
- `1` — Remotion, the bundler or the renderer failed (the bridge includes Remotion's message);
- `2` — invalid command-line flags (from clap);
- `3` — missing dependency: Node.js is not runnable, or `@remotion/bundler` / `@remotion/renderer`
  cannot be found in the project;
- `4` — validation error before rendering: missing entry point, non-object props, invalid frame
  range or still format, missing browser executable.

In `--json` mode an error prints `{"ok": false, "error": "..."}` on stdout and the message on
stderr.

## How it works

1. Rust validates the arguments, resolves the entry point and writes a temporary copy of the
   embedded `remotion_bridge.mjs` script (or uses `RUST_MOTION_REMOTION_BRIDGE` when set).
2. The bridge is a Node.js process with the project directory as its module resolution base. It
   loads `@remotion/bundler` and `@remotion/renderer` from the project's `node_modules`.
3. `bundle({ entryPoint, outDir, rootDir })` builds the project into a temporary directory; the
   directory is removed when the command finishes, including on failure. The entry point is
   bundled from source, so `.ts`/`.tsx` components and their imports go through Remotion's normal
   webpack pipeline.
4. The bridge calls Remotion's public Node APIs and emits newline-delimited JSON events on
   stdout. Rust translates progress events to `[Rust Motion Progress] ...` lines on stderr and
   emits the final result or error in Rust Motion's formats.

The Rust Motion native rasterizer and encoder do not run in this mode: pixels, audio, progress and
output encoding come from Remotion's renderer.

## Limitations

- **Delegated, not native.** This mode needs Node.js, Chromium and Remotion's dependencies, and it
  does not get Rust Motion's browser-free, deterministic or native-speed guarantees.
- **Official Remotion ecosystem only.** Remotion Studio, Player, Lambda and other surrounding
  tooling are not wrapped; use them directly if you need them. The compatibility commands cover
  listing compositions, rendering video and rendering stills.
- **Project bundler overrides are not loaded automatically yet.** `remotion.config.ts` bundler
  overrides such as `webpackOverride` are not read by the bridge; projects that depend on custom
  bundler configuration need those settings supported in a future release or a standard entry
  point that needs no override.
- `--props` must be a JSON object; computed props can be produced by another tool and passed as a
  file.
- Remotion's version and its prerequisites are controlled by your project, not by Rust Motion.
  Passing Remotion-specific options beyond the flags listed above is not supported yet.
- The bridge is tested in CI with fake `@remotion/*` packages so the Node protocol and option
  mapping run everywhere. It has also been checked against a real Remotion 4.0.550 project on
  macOS with system Chrome for `compositions`, `render` and `still`. Real Remotion rendering
  requires Remotion's browser toolchain; Remotion is not a test oracle for Rust Motion.
