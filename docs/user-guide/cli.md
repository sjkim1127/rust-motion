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
  - `--strict-gpu`: Fail instead of rendering any part of a frame on the CPU. Needs `--backend gpu` or `auto` and a hardware adapter; see [backends](../architecture/backends.md#32-gpu--accelerated-wgpu-backend)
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

### 3.12 `studio`
A local web server with a browser page, on `127.0.0.1`, in one of two modes. What `--project` holds when the studio starts settles which:

| `--project` | Mode |
| --- | --- |
| A project, or nothing | [Project mode](#project-mode): edit it live, with a preview, undo and redo, over HTTP and WebSocket, for web frontends, scripts and agents |
| A [3D scene document](scene3d-documents.md) | [Scene mode](#scene-mode): see it drawn again on every save; the studio writes nothing |

```bash
rust-motion studio                                                  # a default project that cannot be saved
rust-motion studio --project video.rust_motion.json [--port 1420]   # edit a project
rust-motion studio --project scene.json                             # preview a 3D scene
```

The contents of the file decide, not its name. A project has at least one of the top-level keys `composition`, `settings`, `props`, `assets`, `tracks`, `events` and `voice_over_asset_id`, and a scene document at least one of `viewport`, `background`, `camera`, `lights` and `nodes`. The studio does not start, and says why, if the file

- is missing, cannot be read or is not a regular file,
- is not a JSON object (a script, for example),
- has keys of both kinds, or of neither,
- or is a project that is invalid or over the [limits](#limits).

A scene document only has to be recognizable: what is wrong inside it is shown on the page. The mode stays the same until the studio is restarted.

#### Trust model

The studio is for one user on their own machine. This holds for both modes and every route.

- It listens on `127.0.0.1` only.
- The `Host` of a request has to be `localhost`, `127.0.0.1` or `[::1]`, with any port, so that SSH port forwarding works. An `Origin` header, which browsers send, has to be `http://` followed by that same host. Everything else gets `403 Forbidden`, which stops web pages from other places, including DNS-rebinding pages. A web frontend therefore has to be served by the studio itself, or through a proxy that keeps `Origin` and `Host` equal. Scripts that send no `Origin` work.
- **There is no authentication.** No per-session token is issued: any process on the machine, including another user's, can read what the studio shows, and in project mode edit and save the project.
- A save writes the `--project` file and nothing else, and scene mode writes no file. The preview of a project uses the built-in compositions and reads no asset files; a scene is drawn with the glTF models that it names inside its own folder.
- Whatever is served from a frontend directory can do all of the above.

#### Project mode

Without `--project` the studio starts with a default project that cannot be saved. It opens a browser on its built-in page, or on `apps/studio/dist`, `apps/studio-web/dist` or `dist` under the current directory if one of them has an `index.html`.

```bash
curl -s http://127.0.0.1:1420/api/project/ops -H 'Content-Type: application/json' \
  -d '{"expected_revision": 0, "ops": [{"op": "patch_props", "patch": {"title": "Hi"}}]}'
curl -s -X POST http://127.0.0.1:1420/api/project/save
```

##### REST endpoints

| Request | Body | Answer |
| --- | --- | --- |
| `GET /api/status` | | `revision`, `dirty`, `can_undo`, `can_redo`, project path |
| `GET /api/compositions` | | Built-in composition IDs and operation names |
| `GET /api/project` | | The project and the session state |
| `POST /api/project/ops` | `{"ops": [...], "expected_revision": 3}` | The new state |
| `POST /api/project/undo`, `redo` | `{"expected_revision": 3}`, or none | The new state |
| `POST /api/project/save` | `{"expected_revision": 3, "force": false}`, or none | `path`, `revision` |
| `GET /api/frame?frame=10[&composition=ID]` | | `png_base64`, `revision`, `composition`, `cached` |

A body is a JSON object sent as `Content-Type: application/json`, and `expected_revision` and `force` are optional. A field that a request or an operation does not have is an error. An error is `{"ok": false, "code": "...", "error": "..."}`:

| `code` | Status | Meaning |
| --- | --- | --- |
| `invalid_request` | 400, 413, 415 | The request is not one of the protocol's, is too large, or is not sent as JSON |
| `invalid_op` | 400 | An operation is unknown, has a wrong or missing field, lists no change or names something that is not there |
| `validation_failed` | 400 | The edited project would not be valid |
| `limit_exceeded` | 400 | The edited project would be over a limit |
| `no_project_path` | 400 | Saving without `--project` |
| `forbidden` | 403 | Refused by the trust model |
| `project_mode` | 404 | A route of [scene mode](#scene-mode) |
| `conflict` | 409 | `expected_revision` is not the current revision |
| `nothing_to_undo`, `nothing_to_redo` | 409 | |
| `file_changed` | 409 | The file on disk is not what the studio last read or wrote |
| `save_failed`, `render_failed` | 500 | |

##### Operations

A batch in `ops` is atomic: all of it is applied, or none of it.

| `op` | Fields |
| --- | --- |
| `set_composition` | `composition` |
| `set_props` | `props` |
| `patch_props` | `patch`, a JSON Merge Patch (RFC 7396) |
| `update_settings` | At least one of `width`, `height`, `fps`, `duration`, `scale`, `crf`, `preset`, `frame_step`; `null` clears `crf` or `preset`. Change other settings with `replace_project` |
| `add_track` | `id` |
| `remove_track` | `track_id` |
| `add_clip` | `track_id`, `clip`: `{id, composition, start, duration, props}` |
| `update_clip` | `track_id`, `clip_id` and at least one of `composition`, `start`, `duration`, `props`, `props_patch` |
| `move_clip` | `from_track_id`, `to_track_id`, `clip_id`, `start` |
| `remove_clip` | `track_id`, `clip_id` |
| `upsert_event` | `id`, `frame` |
| `remove_event` | `id` |
| `replace_project` | `project`, a whole project |

##### Revisions and saving

- `revision` starts at 0 each time the studio starts, and goes up with every accepted batch, undo and redo, not with a save.
- `expected_revision` makes a request fail with `conflict` unless the session is at that revision. Without it, or with `null`, there is no check.
- A save replaces the file atomically, and writes through a symlink to its target.
- A save is refused with `file_changed` if the file differs from what the studio last read or wrote, also if it was removed. `"force": true` overwrites it. The check is made just before writing; it does not lock the file.
- There is no reload. To take over changes made on disk, restart the studio, which discards unsaved edits, or send the file's contents with `replace_project` and then save with `force`.

##### Limits

A project may be at most 16384 pixels wide or high, 67,108,864 pixels in all, and 8 MiB as compact JSON; a file over these limits does not open. An HTTP body or WebSocket message may be at most 9 MiB; a larger WebSocket message closes the connection. Undo and redo each keep up to 100 steps and 32 MiB. At most 4 frames are rendered at once.

##### WebSocket `/ws`

Messages are JSON objects. A `request_id` of any value is returned on the reply. A `seek` that succeeds has no reply of its own, only the frame.

| Send | Reply |
| --- | --- |
| `{"type": "get_project"}` | `project_updated` |
| `{"type": "apply_ops", "ops": [...], "expected_revision": 3}` | `ack` with `revision` |
| `{"type": "undo"}`, `{"type": "redo"}`, optionally with `expected_revision` | `ack` with `revision` |
| `{"type": "save"}`, optionally with `expected_revision` and `force` | `saved` with `path` and `revision` |
| `{"type": "seek", "frame": 42}` | A `frame` |
| `{"seek": 42, "composition": "HelloWorld"}`, either field alone too | A `frame`; `"composition": null` returns to the project's own |

A failed request gets `{"type": "error", "code": "...", "message": "..."}`, with the codes above or `invalid_json` for text that is not JSON.

The studio also sends, unasked:

- `project_updated`, with the project and the session state, on connecting and after every change or save by any client. Updates arrive in revision order. A client that falls behind misses intermediate ones but gets the newest. A reply to `get_project` can be newer than updates still on their way, so compare `revision`.
- `frame`, with `frame`, `revision`, `composition`, `cached` and the PNG in `data` as Base64, after a seek or an update. A render that has finished is always sent, even if a newer seek is waiting, and the next one shows the newest state. A frame can therefore be older than the last `project_updated`; its `revision` says which state it shows.

#### Scene mode

The studio reads the file five times a second or so, and draws it again when it, or a model file it names, changes. It never writes it. [Live preview](scene3d-documents.md#live-preview) describes the page.

| Request | Answer |
| --- | --- |
| `GET /api/status` | `"mode": "scene"`, the file as `project`, `revision` |
| `GET /api/scene` | `{revision, error, width, height, has_frame}`; `revision` grows with every change |
| `GET /api/scene/frame.png` | The last good picture, or 404 before there is one |

`/ws` sends `{"type": "scene", ...}` with the fields of `GET /api/scene`, once the file has been read and after every change. It takes no messages: each one is answered with `{"type": "error", "code": "scene_mode", "message": "..."}`, with its `request_id`. The routes of project mode (`/api/project` and below it, `/api/frame` and `/api/compositions`) answer 404 with the code `scene_mode`.

---

### 3.13 `mcp`
Lets an agent edit a project file over the [Model Context Protocol](https://modelcontextprotocol.io) while you watch the result in the browser.

```bash
rust-motion mcp --project video.rust_motion.json [--port 1421] [--open]
```

An MCP client starts this command and talks to it: MCP is read from stdin and written to stdout, and the process ends when stdin closes. The same process runs the [`studio`](#312-studio) server on the same editing session, so every edit of the agent reaches connected browsers like any other edit, and the agent sees the edits and undos made in the browser.

- `--project` has to exist and be a valid project. The smallest one is below.
- The preview is at `http://127.0.0.1:<port>`. Without `--port` the system picks a free port. The address is printed on stderr and returned by `project_get`; `--open` opens it in your browser.
- The preview server is the studio's, with its [HTTP](#rest-endpoints) and [WebSocket](#websocket-ws) API, [trust model](#trust-model) and [limits](#limits). It always serves the built-in page, which says when it has lost the server. It has no authentication: any process on the machine can read, edit and save the project.
- A line on stdin may be at most 9 MiB, like an HTTP body. A longer one, or one that is not UTF-8, is answered with an error and the server goes on.

```json
{
  "version": 1,
  "composition": "HelloWorld",
  "settings": { "width": 1280, "height": 720, "fps": 30, "duration": 150 }
}
```

#### Client configuration

Clients that read an `mcpServers` object, such as Claude Desktop (`claude_desktop_config.json`) or a Claude Code `.mcp.json`, take an entry like this. Use absolute paths, because the client chooses the working directory, and give the full path of `rust-motion` if the client does not find it.

```json
{
  "mcpServers": {
    "rust-motion": {
      "command": "rust-motion",
      "args": ["mcp", "--project", "/absolute/path/video.rust_motion.json", "--open"]
    }
  }
}
```

With Claude Code the same can be added from a shell:

```bash
claude mcp add rust-motion -- rust-motion mcp --project /absolute/path/video.rust_motion.json --open
```

#### Tools

| Tool | Arguments | Result |
| --- | --- | --- |
| `project_get` | | `revision`, `dirty`, `can_undo`, `can_redo`, the project and its file path, `preview_url`, `compositions`: each built-in one with the `name`, `type` and `default` of its props |
| `project_edit` | `ops`, `expected_revision` | The new `revision` and state, without the project |
| `project_undo`, `project_redo` | `expected_revision` | As `project_edit` |
| `project_save` | `expected_revision`, `force` | `path`, `revision` |
| `preview_frame` | `frame` (default 0), `max_side` (64 to 4096, default 1280) | A PNG image of the frame, with its `revision` and size |

Only `ops` is required. The operations, their atomicity, `expected_revision` and saving are those of the [studio](#operations). `project_save` writes the `--project` file and no other; `force` overwrites a file that changed on disk, which discards those changes. A composition ignores a prop it does not have, and takes its default for a value it cannot use. A `color` is `#rrggbb` or `#rrggbbaa`.

#### Editing at the same time

You can edit in the browser, or through the API, while the agent works. So that the agent does not take back, or replace wholesale, a change it has not been shown, these calls fail with `conflict` when they have no `expected_revision` and someone else has changed the project since the agent's last `project_get` (its own edits on top of what it has been shown do not count):

- `project_undo` and `project_redo`,
- a `project_edit` with `replace_project`, `set_props`, or `update_clip` with `props`.

The agent has to call `project_get` again; a preview does not count, because a picture does not show what is in the project. Other operations apply on top of your changes, and one that sets or removes the very thing you changed still does so. Undo takes back the newest change, whoever made it: once the agent has read yours, it can undo it.

#### Unsaved edits

When the process ends with edits that the project file does not hold, yours included, they are written to a new file beside it, `video.unsaved.rust_motion.json` for `video.rust_motion.json` (`unsaved-2`, `unsaved-3` and so on if that exists), and its path is printed on stderr. No file is overwritten and the project file is not touched. This happens when stdin closes and on `SIGINT` or `SIGTERM` (Ctrl+C on Windows), but not if the process is killed. Open the file with `--project`, or copy what you want from it.

`preview_frame` draws what the browser shows: built-in compositions, on the CPU reference renderer, without reading asset files. Once a project has tracks, frames are drawn from the clips, not from the project's `composition` and `props`. A picture with a side longer than `max_side` is scaled down.

A failed call has `isError` set and a text that starts with `Error: [code]`, with the [codes of the REST API](#rest-endpoints), among them `invalid_request` for arguments that are wrong. A failed edit changes nothing.

---

### 3.14 `scene3d`
Draws a [3D scene document](scene3d-documents.md) to a PNG with the CPU renderer.

```bash
rust-motion scene3d render scene.json -o scene.png
```

A document that does not resolve, or a model file that may not be read, exits with 4; a file that cannot be read or written, with 1. The output file is written only after the scene is drawn. With `--json`, the result has `ok`, `output`, `width` and `height`, or `ok` and `error`.
