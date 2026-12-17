# ADR 0004: VEX — a native typed vector graphics and motion IR

- Status: Accepted (experimental; P0 scope)
- Date: 2026-12-17

## Context

Rust Motion renders vector motion graphics today through authored Rust/Rhai/Python scenes and
front ends such as SVG, Lottie and document formats. Those paths generate a runtime
`rust_motion_rasterizer::Scene` directly. `Scene` and `SceneNode` are a stable 1.x public API and
are not a versioned, validated program format: there is no typed, standalone vector+motion
representation that a coding agent can write, inspect, compile ahead of time, store in a checksummed
binary, and execute later on another backend.

Several existing crates cover parts of the problem but not this layer:

- `rust-motion-vector` rasterizes `rust-motion-doc` paths, fill/stroke and boolean operations for
  document editing;
- `rust-motion-paths` parses SVG path strings and provides morphing/metrics helpers;
- `rust-motion-shapes` builds primitive geometry for compositions;
- `rust-motion-rasterizer` owns the reference `Scene` IR and CPU/GPU backends.

A file format aimed at agents needs properties that XML/CSS or DOM-derived formats do not give
directly: typed attributes with units, no scripting or network by default, stable machine-readable
diagnostic codes and source spans, a JSON Schema, deterministic canonical output, bounded parsing,
and frame evaluation that is independent of evaluation order so frames can be rendered in parallel.
It should start as a native Rust Motion component with a real user, not as a new public standard.

The name **VEX** (Vector Execution) is a working codename. A crates.io search found an existing
`vex` 2.1.1 crate (a 3D math library), several `vex-*` packages, and VEX Robotics/VEXcode. The crate
uses the repository-prefixed package name `rust-motion-vex` and the CLI namespace
`rust-motion vector`; the name and trademark must be rechecked before any standalone format or SDK
is published.

## Decision

Add one experimental crate, `crates/vex` (`rust-motion-vex`), and the CLI namespace
`rust-motion vector`. It defines the VEX v1 IR, compiler, and binary container internally first.

The pipeline is:

```text
VEX text DSL (.vext)  ─┐
JSON HIR (.vex.json)  ─┼─> Typed HIR ──validate──> compile ──> Flat LIR ──encode──> VEX v1 binary (.vex)
future SVG/Lottie    ─┘                                                 └─evaluate─> frame draws
```

1. **High-level IR (HIR)** is a typed scene graph and integer-frame timeline. It supports groups,
   shapes (`rect`, `circle`, `ellipse`, `path`), component transforms, fill/stroke paints and
   per-channel keyframe tracks. It has no XML, CSS, DOM, URL or script values. Geometry and paint
   types are intentionally aligned with existing Rust Motion concepts (fill rules, stroke caps,
   joins, dash arrays, transforms, exact frame timing) so the future CPU lowering is mechanical.
2. **Text DSL and canonical formatter** are separate from the runtime format. The DSL is a small
   declarative language (`scene 1920x1080 fps 30 frames 120 { ... }`) with comments, source spans
   and a single canonical formatting for each valid HIR scene. Scripting and CSS-like properties
   are rejected with hints.
3. **JSON HIR** is the language-neutral input form of the same model, constrained by
   `schemas/vex-hir-v1.schema.json`. Both front ends produce the same validated HIR.
4. **Validation** is deterministic and returns stable `VEX_*` codes, optional hints and spans.
   Limits cap source/binary size, dimensions, duration, nodes, depth, path commands, dash values,
   tracks and keyframes so hostile input cannot cause unbounded work.
5. **Low-level IR (LIR)** flattens the scene into typed tables (transforms, layers, geometries,
   paths, fills, strokes, dashes), a flat `PushLayer` / `Draw` / `PopLayer` command stream and
   timeline tracks with resolved table targets. Groups become explicit command scopes.
6. **Binary v1** is a fixed header (`VEXB`, major 1, minor 0, flags, section count, header size,
   file size and SHA-256), a 32-byte-per-entry section table for 13 fixed sections, 16-byte
   alignment, zeroed padding, little-endian fixed-width records and reserved fields that must be
   zero. Encoding is deterministic. Decoding verifies magic/version/flags/file size, checksum,
   section layout, ranges, UTF-8, reserved values, record tags, and then runs the same LIR
   validation before returning data. The header carries a scene record section rather than
   backend-specific fields.
7. **Frame evaluation** is a pure function of LIR and an integer composition frame. It resolves
   tracks, composes layer transforms and opacities and emits resolved draw operations. It never
   mutates shared state, reads wall-clock time or depends on evaluation order.

### P0 scope (this change)

- HIR, DSL lexer/parser/canonical formatter, JSON HIR parser, schema, validator.
- LIR, HIR-to-LIR compiler, deterministic frame evaluator.
- Binary v1 encoder/decoder/inspector with structured binary error codes.
- CLI: `vector check`, `vector compile`, `vector inspect`, `vector fmt`, with `--json` envelopes
  and the existing 0/1/2/4 exit-code contract.
- Fixed fixtures and golden/canonical round-trip tests, malformed-input regressions, a `fuzz/`
  package for the binary decoder and DSL parser, and a criterion micro-benchmark.
- Specification `docs/specifications/vex-v1.md`, user guide, ADR and changelog.

### Deliberately deferred

- **P1**: lowering resolved HIR/LIR frames to `rust_motion_rasterizer::Scene` for
  `TinySkiaBackend` (CPU reference oracle) and PNG/frame output. `SceneNode` will not be changed to
  add VEX variants; VEX lowers into existing `Scene` values.
- **P2**: isolated SVG importer (subset with explicit diagnostics for unsupported CSS, SMIL and
  filters) and MCP tool wrappers.
- **P3**: path morphing and broader animation/easing features beyond the v1 integer-frame baseline.
- **P4**: direct GPU backend; **P5**: optimizer passes (constant folding, deduplication, path
  simplification, batching); **P6**: benchmark corpus and measurements; **P7**: standalone format
  and SDK decision, including resolving the VEX name.
- Direct `.vex` rendering from the CLI, browser/WASM execution, external resource tables, and
  script front ends.

## Consequences

- Coding agents get one typed vector+motion model with a declarative DSL, JSON Schema, stable
  diagnostics, canonical formatting, deterministic binaries and frame-independent evaluation,
  without a browser, XML, CSS or scripting runtime.
- The existing stable `Scene`/`SceneNode` surface is untouched. The CPU reference renderer remains
  the pixel oracle; VEX rendering will be tested against it once lowering lands.
- The crate and `vector` CLI commands are experimental during the P0 phase and may evolve; the
  stability policy lists them as experimental, and breaking format changes bump the binary version
  or are documented before any stability promise.
- Because the binary format includes a fixed v1 section set, adding new record kinds or scene
  metadata later requires a version change or a documented compatible minor extension rather than
  changing field meanings.
- The crate is added to the workspace, release crate list (before the published CLI that depends
  on it), changelog and docs index. Fuzz targets are picked up by the existing extended workflow
  automatically.
- The CLI's `vector` commands inherit the existing JSON/exit-code contract; future MCP tools can
  wrap the same library calls without re-parsing diagnostics.
