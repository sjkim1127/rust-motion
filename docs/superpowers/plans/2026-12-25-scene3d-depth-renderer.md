# Depth-Buffered Scene3D Renderer Integration Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Land the depth-buffered Scene3D renderer (CPU reference, native `wgpu` and Metal passes,
extruded SVG paths) from `feat/gpu-scene3d` on top of current `main`.

**Architecture:** The branch `sjkim1127/scene3d-depth-renderer` starts at the head of
`feat/gpu-scene3d` and merges `origin/main`. `main` changed lowering and added a painter-sort GPU
path for `Scene3D` in the meantime, so the merge needs semantic fixes besides the text conflicts.

**Tech Stack:** Rust, tiny-skia, wgpu 22, Metal (`metal` feature), rayon, criterion.

**Spec:** `docs/superpowers/specs/2026-12-25-live-3d-studio-design.md` (on branch
`sjkim1127/live-3d-studio`, section 5.6).

## Global Constraints

- Follow `AGENTS.md`: English only, `CHANGELOG.md` under `## Unreleased`, every fixed bug gets a
  regression test that fails without the fix, no performance claim without a measurement.
- The CPU reference renderer defines correct output (ADR 0001).
- Stay on `wgpu` 22. No FFmpeg. No font files.
- ADR 0007 is taken on `main`; this renderer's ADR is **ADR 0010**.
- `render_scene3d_software` keeps its signature.

## Review Focus

1. A `--backend gpu` render that silently shows the old painter's-algorithm picture.
2. A viewport inside nested scaled, translated or rotated groups placed differently on GPU and CPU.
3. `--strict-gpu` refusing, or falling back to CPU islands for, a plain 3D scene.
4. A failed Metal command buffer returning a partly drawn frame as success.
5. A very large viewport ending in a panic or a device crash instead of an error.

---

### Task 1: Keep the uncommitted fixes of the original branch

- [ ] Apply the saved patch of the original worktree's uncommitted work, **without** the
  shader-run lowering (`render_ir/lower.rs`, `render_ir/lower/shader_runs.rs`,
  `render_ir/tests.rs` and their documentation sentences): `main` replaced that code.
  Keep the behavioural test `shader_scenes_draw_3d_viewports`.
- [ ] Commit in three commits: `fix(metal): fail a frame whose command buffer did not complete`,
  `fix(scene3d): use light ranges below one unit on the GPU passes`,
  `fix(scene3d): bound extrusion and mesh preparation`.

### Task 2: Merge `origin/main`

- [ ] `git merge origin/main`. Merge, do not rebase.

| File | Resolution |
|---|---|
| `CHANGELOG.md` | Keep both sides; rewrite `main`'s painter-sort `Scene3D` bullet. |
| `crates/rasterizer/Cargo.toml` | `metal = ["dep:metal", "dep:bytemuck"]`; do not restore `ffmpeg-cli`. |
| `benches/micro.rs` | Union of imports and groups. |
| `metal_backend/mod.rs` | Keep `main`'s lazy `OnceLock` fields and pooling; add the `scene3d` state. |
| `render_ir/lower.rs` | Keep `main`'s `PartitionItem` variants; iterate `split_scene3d` segments; offscreen condition is `has_offscreen_layer \|\| has_native_3d \|\| has_gpu_noise \|\| (has_bounded_island && gpu_node_count > 0)`. Do not revive removed helpers. |
| `render_ir/{mod,types,tests}.rs` | Keep both (no capability bit collides). |
| `scene3d/software_render.rs` | Take the branch file whole. |
| `wgpu_backend/tests.rs` | Use `main`'s `cpu_only_layer`; drop `island_layer_node`. |
| `tests/conformance/fixtures.rs` | Use the branch's `SCENE_3D` tolerance. |
| `docs/adr/README.md`, `docs/architecture/backends.md` | Keep `main`'s rows; describe the depth-buffered pass. |

### Task 3: Fix what merges cleanly but is wrong

Write each test first and watch it fail on the merged tree.

- [ ] Delete `main`'s painter arm for `SceneNode::Scene3D` in
  `wgpu_backend/compile/nodes.rs` so that compiling such a node returns `None` and the frame
  reaches the native pass. Test `strict_gpu_stream_draws_3d_viewports_natively`: a strict-GPU
  `render_stream` of a lit 3D scene succeeds with `cpu_island_frames() == 0` and matches the CPU
  reference within the `SCENE_3D` tolerance.
- [ ] Give `Scene3D` the capability that no backend draws inline by accident (the branch used
  `RASTER_EXTENDED`; `main` has `RASTER_2D_MESH`). Covered by the test above.
- [ ] In `render_ir/scene3d.rs`, compose group transforms with `pre_concat`, as `main` does since
  its transform-order fix. Test `nested_groups_place_a_3d_viewport_the_same_on_gpu_and_cpu`:
  a viewport inside `translate` > `scale` > `translate` groups; GPU equals CPU within the
  `SCENE_3D` tolerance and the drawn bounding box equals the composed rectangle.
- [ ] Update Metal test helpers to `main`'s texture functions, and make every command-buffer
  wait on `main` go through the status check, not only the sites the branch knew.
- [ ] Check texture dimension and sample limits before creating 3D attachments. Test
  `a_viewport_larger_than_the_device_limit_is_an_error`: an error, no panic.
- [ ] Test `a_cup_at_the_far_side_of_a_floor_is_drawn` in the scene-document tests: a document
  with a large floor and a cup `on` it near the far edge, drawn by `render_scene3d_software`,
  contains the cup's colour. It fails with the painter's algorithm.
- [ ] Look for any other silent mismatch between the branch and `main` (capability flags, layer
  trees, plan cache, device error handling) and fix it the same way.

### Task 4: Documents

- [ ] Rename the branch's ADR to `docs/adr/0010-scene3d-reference-rasterizer.md`, fix its title,
  index row and links.
- [ ] Record the look change as breaking in `CHANGELOG.md`; update `docs/architecture/backends.md`
  and `docs/user-guide/scene3d-rendering.md`.

### Task 5: Verify and measure

- [ ] Run and report: `cargo fmt --all -- --check`; `cargo clippy --locked --workspace
  --all-targets --all-features -- -D warnings`; the workspace tests excluding
  `rust-motion-python`; doctests; the rasterizer's `conformance`, `gpu_cpu_parity` and `--lib`
  tests with `--features gpu`; `--lib` with `--features metal`; `python3
  scripts/ci/check_doc_links.py`.
- [ ] Measure the CPU bench group `scene3d` and the `gpu_profile` scene `mixed_3d` (release
  binaries run directly, several runs). Report machine, load, numbers and spread. On a loaded
  machine say that the numbers are not a gate.
