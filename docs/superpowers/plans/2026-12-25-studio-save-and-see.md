# Studio "save and see" (stage 1a) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Saving a 3D scene document updates the picture in the browser, and an agent can render the same document to a PNG from the command line or through MCP.

**Architecture:** One function turns a resolved scene into a PNG with today's CPU renderer. The command line, the studio and the MCP server call it. The studio polls the scene file, keeps the last good picture, and tells open pages about each change over its WebSocket.

**Tech Stack:** Rust, `tiny-skia`, `axum` 0.8, `tokio`. No new third-party dependency.

**Spec:** `docs/superpowers/specs/2026-12-25-live-3d-studio-design.md` (stage 1a, section 6; safety, section 5.7)

## Global Constraints

- Everything in the repository is written in English.
- The studio listens on `127.0.0.1`. It refuses a foreign `Origin` or `Host` with 403.
- The 1a picture comes from today's CPU renderer. It is scaffolding, not the delivered look; the page says "CPU preview".
- A broken file shows its error over the last good frame. No silent fallback.
- No new third-party dependency, no font assets, no FFmpeg.
- Errors from a scene document read `[<code>] <message>`, the same text the MCP tools return.
- Commits are local, `type(scope): summary`, with the session's attribution line. Nothing is pushed.

**Calls made in this plan**

- `studio --project <file>.json` means a 3D scene document. Other files behave as before. Replaced when this stage met the live project editing of #347: what the file holds decides, not its name (see [the CLI guide](../../user-guide/cli.md#312-studio)).
- The MCP server ships as a `rust-motion-mcp` binary in the `mcp` crate. The spec says `rust-motion mcp`, but `rust-motion-mcp` is `publish = false`, so the published `rust-motion-cli` cannot depend on it. Publishing the crate is the maintainer's decision.
- MCP gets a `scene3d_render` tool that returns the picture, so an agent can look using tools alone.
- Stage 1.0 (the frame-rate spike) is not in this plan. Its gate needs an idle machine.

## Review Focus

1. A file read halfway through a save: no error flashes, the last good picture stays, the finished file appears (Task 4).
2. A file replaced by rename, or missing for a moment: watching continues and picks up the new file (Task 4).
3. A file that is already broken when the studio starts: the page shows the error, and fixing the file shows the picture without a restart (Task 4).
4. A web page from another site calling the studio, including over WebSocket: 403 (Tasks 3 and 4).
5. A glTF path that leaves the scene's folder: refused with `[asset]`, and an existing output file is left untouched (Task 2).

## File Structure

| File | Responsibility |
|---|---|
| `crates/rasterizer/src/scene3d/document/picture.rs` | resolved scene to PNG |
| `crates/cli/src/scene3d.rs` | read a scene file, load its assets, draw it; `scene3d render` |
| `crates/cli/src/studio_guard.rs` | refuse foreign `Host` and `Origin` |
| `crates/cli/src/studio_scene.rs`, `studio_scene.html` | watch the file, serve the picture and the page |
| `crates/mcp/src/main.rs` | stdio MCP server binary |

---

### Task 1: A resolved scene becomes a PNG

**Files:**
- Create: `crates/rasterizer/src/scene3d/document/picture.rs`
- Modify: `crates/rasterizer/src/scene3d/document/mod.rs` (declare and re-export)
- Test: `crates/rasterizer/src/scene3d/document/tests.rs`

**Interfaces:**
- Consumes: `resolve(&Scene3DDocument, loader) -> Result<ResolvedScene, DocumentError>`, `render_scene3d_software(scene, x, y, w, h, opacity, pixmap, transform)`.
- Produces:
  - `pub struct Picture { pub width: u32, pub height: u32, pub png: Vec<u8> }` (`Debug, Clone`)
  - `pub fn render_png(resolved: &ResolvedScene, max_side: Option<u32>) -> Result<Picture, String>`

- [ ] **Step 1: Write the failing tests**
  - `render_png_uses_the_viewport_and_draws_the_nodes`: viewport 320x180, background `#102030`, one box with color `#ff0000`, default camera. Decoded size is `(320, 180)`; pixel `(0, 0)` is `[16, 32, 48, 255]`; the centre pixel has `r > 2 * g` and `r > 2 * b`.
  - `render_png_shrinks_the_longer_side_to_max_side`: viewport 1600x900, `Some(320)` gives 320x180; viewport 900x1600 gives 180x320; `Some(4000)` leaves 1600x900.
- [ ] **Step 2: Run** `cargo test --locked -p rust-motion-rasterizer --lib scene3d::document::tests::render_png`. Expected: compile error, `render_png` not found.
- [ ] **Step 3: Implement `render_png`.** Scale both sides by `min(1, max_side / longer)`, round, never below 1. Draw into a `tiny_skia::Pixmap` with identity transform and opacity 1; `Pixmap::encode_png`.
- [ ] **Step 4: Run the same command.** Expected: 2 passed.
- [ ] **Step 5: Commit** `feat(scene3d): render a resolved scene document to PNG`

### Task 2: `rust-motion scene3d render`

**Files:**
- Create: `crates/cli/src/scene3d.rs`, `examples/scene3d/cup-table-lamp.json` (the example from `docs/user-guide/scene3d-documents.md`)
- Modify: `crates/cli/src/lib.rs`, `args.rs`, `main.rs`
- Test: `crates/cli/tests/scene3d_command_tests.rs`

**Interfaces:**
- Consumes: `render_png`, `gltf_mesh_from_bytes`, `DocumentError::code()`.
- Produces:
  - `pub const MAX_ASSET_BYTES: u64 = 256 * 1024 * 1024;`
  - `pub fn draw_scene(json: &str, asset_dir: &Path, max_side: Option<u32>) -> Result<Picture, String>`
  - `Commands::Scene3d { command: Scene3dCommands }`, `Scene3dCommands::Render { scene: PathBuf, output: PathBuf }` (`-o`, `--output`)

- [ ] **Step 1: Write the failing tests** (run the built binary, `env!("CARGO_BIN_EXE_rust-motion")`, in a temporary folder)
  - `renders_the_example_scene_to_png`: exit 0; the output decodes to 1280x720.
  - `a_broken_scene_exits_1_and_keeps_the_old_output`: input `{"nodes": [{"id": "a"}]`; the output holds the bytes `old`. Exit code 1, stderr contains `[parse]`, output still `old`.
  - `an_asset_outside_the_scene_folder_is_refused`: node shape `{"type": "gltf", "path": "../secret.glb"}` with that file present. Exit 1, stderr contains `[asset]`.
- [ ] **Step 2: Run** `cargo test --locked -p rust-motion-cli --test scene3d_command_tests`. Expected: FAIL, unrecognized subcommand `scene3d`.
- [ ] **Step 3: Implement.** The asset loader joins the path to `asset_dir`, canonicalizes, requires it to stay under the canonical `asset_dir`, and checks `MAX_ASSET_BYTES` before reading. Write the output only after drawing succeeds. `Commands` is exhaustive and public, so new variants are a breaking change; they ship in the unpublished 2.0.0.
- [ ] **Step 4: Run the same command.** Expected: 3 passed.
- [ ] **Step 5: Commit** `feat(cli): add scene3d render`

### Task 3: The studio refuses foreign callers

**Files:**
- Create: `crates/cli/src/studio_guard.rs`
- Modify: `crates/cli/src/studio.rs`, `lib.rs`
- Test: in `studio_guard.rs`, and `crates/cli/tests/studio_scene_tests.rs`

**Interfaces:**
- Produces:
  - `pub fn is_local_request(headers: &HeaderMap, port: u16) -> bool`
  - `pub async fn serve_studio(listener: tokio::net::TcpListener, project: Option<&Path>) -> anyhow::Result<()>` in `studio.rs`; `run_studio` binds, prints, opens the browser, then calls it. The port comes from `listener.local_addr()`, so `--port 0` works.

- [ ] **Step 1: Write the failing tests**
  - `accepts_the_local_names`: `Host` `localhost:1420` or `127.0.0.1:1420`, with no `Origin` or `http://` plus the same names.
  - `refuses_everything_else`: missing `Host`; `Host` `evil.example:1420`; `Host` `localhost:1421`; `Origin` `http://evil.example`; `Origin` `null`.
  - `a_foreign_host_gets_403` (integration): start `serve_studio` on port 0, send `GET /api/status` with `Host: evil.example` over a `TcpStream`; the status line contains `403`.
- [ ] **Step 2: Run** `cargo test --locked -p rust-motion-cli --lib studio_guard`. Expected: compile error.
- [ ] **Step 3: Implement** the check and apply it to every route with `axum::middleware::from_fn_with_state`.
- [ ] **Step 4: Run** both test targets. Expected: pass.
- [ ] **Step 5: Commit** `fix(cli): refuse foreign Host and Origin in studio`

### Task 4: The studio shows a scene file and follows it

**Files:**
- Create: `crates/cli/src/studio_scene.rs`, `crates/cli/src/studio_scene.html`
- Modify: `crates/cli/src/studio.rs`, `lib.rs`
- Test: in `studio_scene.rs`, and `crates/cli/tests/studio_scene_tests.rs`

**Interfaces:**
- Consumes: `draw_scene`, `serve_studio`.
- Produces:
  - `pub const POLL_INTERVAL: Duration` (200 ms), `pub const PREVIEW_MAX_SIDE: u32 = 1920`
  - `pub fn is_scene_file(path: &Path) -> bool` (extension `json`)
  - `pub struct SceneView { pub revision: u64, pub picture: Option<Arc<Picture>>, pub error: Option<String> }` (`Clone, Debug, Default`)
  - `pub struct SceneWatcher`; `SceneWatcher::new(path: &Path) -> Self`; `fn poll(&mut self) -> Option<SceneView>` returns the new view when it changed
  - Routes in scene mode: `/` serves the scene page (also when a `dist` folder exists); `GET /api/scene` returns `{"revision", "error", "width", "height", "has_frame"}`; `GET /api/scene/frame.png` returns the last good PNG with `Cache-Control: no-store`, or 404; `/ws` sends `{"type": "scene", ...the same fields}` on connect and on every change.

- [ ] **Step 1: Write the failing watcher tests** (call `poll` by hand; no sleeping)
  - `first_poll_draws_the_file`: revision 1, picture, no error. A second poll is `None`.
  - `a_half_written_file_is_not_reported`: write half the text, poll is `None`; write the full new text, poll gives revision 2 and no error.
  - `a_file_that_stays_broken_is_reported_and_keeps_the_picture`: two polls on the same broken text; the first is `None`, the second has `error` starting `[parse]` and the old picture.
  - `broken_at_start_then_fixed`: two polls give an error and no picture; after the fix, one poll gives a picture and no error.
  - `replaced_by_rename` and `missing_then_back`: the new content is drawn; a file missing on two polls is reported with the old picture kept.
- [ ] **Step 2: Write the failing integration tests**
  - `saving_the_file_changes_the_served_picture`: `/api/scene` reaches revision 1; `frame.png` starts with the PNG signature; after rewriting the file, revision 2 arrives within 10 s and the bytes differ.
  - `the_websocket_announces_changes_and_refuses_foreign_origins`: with `tokio-tungstenite`, a local client receives `type: scene`; a handshake with `Origin: http://evil.example` fails with 403.
  - `the_page_shows_errors_as_text`: `/` contains `textContent` and does not contain `innerHTML`.
- [ ] **Step 3: Run** `cargo test --locked -p rust-motion-cli --lib studio_scene` and `--test studio_scene_tests`. Expected: compile errors.
- [ ] **Step 4: Implement.** `poll` reads the whole file. Content that draws is applied at once; content that fails, including a read error, is applied only when the previous poll saw the same content. Catch a renderer panic inside `poll` and report it as an error. A background task runs `poll` under `spawn_blocking` every `POLL_INTERVAL` and publishes through `tokio::sync::watch`, so a slow page gets only the newest view. The page loads `frame.png?rev=N`, shows `error` over the picture with `textContent`, labels it "CPU preview", and reconnects every second.
- [ ] **Step 5: Run the same commands.** Expected: pass.
- [ ] **Step 6: Commit** `feat(cli): show and follow a 3D scene file in studio`

### Task 5: Agents can start the MCP server and look

**Files:**
- Create: `crates/mcp/src/main.rs`
- Modify: `crates/mcp/src/tools.rs`, `scene3d.rs`, `lib.rs`
- Test: `crates/mcp/tests/mcp_binary_tests.rs`, `crates/mcp/tests/scene3d_tools_tests.rs`

**Interfaces:**
- Consumes: `render_png`.
- Produces:
  - binary `rust-motion-mcp`: `McpServer::new().run_stdio(stdin.lock(), stdout.lock())`
  - tool `scene3d_render`, optional `max_side` (64 to 4096, default 1280); the result has a text part and an `image/png` part
  - `McpSession::scene3d_render(&self, max_side: u32) -> Result<Picture, String>`

- [ ] **Step 1: Write the failing tests**
  - `the_binary_answers_initialize_and_lists_the_scene_tools`: spawn `env!("CARGO_BIN_EXE_rust-motion-mcp")`, send `initialize` and `tools/list`, close stdin. Exit 0; every stdout line is JSON; the list contains `scene3d_render`.
  - `render_before_create_says_what_to_do`: `isError`, text contains `scene3d_create`.
  - `render_returns_an_image`: after `scene3d_create` with a 640x360 viewport, `content[1].mimeType` is `image/png` and decodes to 640x360; `max_side: 320` gives 320x180; `max_side: 10` is an error.
- [ ] **Step 2: Run** `cargo test --locked -p rust-motion-mcp`. Expected: FAIL.
- [ ] **Step 3: Implement.** Reuse the image content path in `lib.rs`; its summary line for this tool says `3D scene (CPU preview)`, not a frame number. Update any test that counts tools.
- [ ] **Step 4: Run the same command.** Expected: pass.
- [ ] **Step 5: Commit** `feat(mcp): add a server binary and scene3d_render`

### Task 6: Documentation and the gate

**Files:**
- Modify: `docs/user-guide/scene3d-documents.md` (Rendering; a new "Live preview" section; remove "The MCP server does not render 3D scenes to images"), `docs/user-guide/cli.md`, `CHANGELOG.md` (`## Unreleased`)

- [ ] **Step 1: Write the documentation**, with the three ways to see a scene: `rust-motion scene3d render scene.json -o scene.png`, `rust-motion studio --project scene.json`, and `cargo run -p rust-motion-mcp` (tool `scene3d_render`).
- [ ] **Step 2: Try it as a user.** Start the studio on the example, edit a colour, then break the file; save screenshots of the three states.
- [ ] **Step 3: Verify.** `cargo fmt --all -- --check`; `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings`; `python3 scripts/ci/check_doc_links.py`; `cargo nextest run --locked --workspace --exclude rust-motion-python --profile ci`; `cargo test --locked --workspace --exclude rust-motion-python --doc`. Report each as passed, failed, skipped or not run.
- [ ] **Step 4: Commit** `docs(scene3d): describe the live preview`
