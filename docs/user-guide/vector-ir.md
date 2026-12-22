# VEX Vector IR and Motion Compiler (experimental)

VEX is Rust Motion's typed, agent-friendly vector graphics and motion IR. It is a working codename
for an experimental P0 feature: a declarative text DSL (`.vext`) or JSON HIR (`.vex.json`) compiles
to flat LIR and a checksummed, versioned binary (`.vex`), with canonical formatting, structured
diagnostics and pure per-frame evaluation. It is not an SVG replacement standard yet and does not
rasterize pixels in P0; see the [VEX v1 specification](../specifications/vex-v1.md) and
[ADR 0005](../adr/0005-vex-native-vector-motion-ir.md) for scope and roadmap.

## Quick start

Write `logo.vext`:

```text
scene 1920x1080 fps 30 frames 120 {
  background #101010;

  group hero {
    translate 120 0;
    opacity 0.9;

    circle logo {
      center 960 540;
      radius 120;
      fill #ff4d8d nonzero;
      stroke #ffffff width 8 cap round join round miter 4;
    }

    path wave {
      move 0 720;
      cubic 240 600 480 840 720 720;
      quad 960 560 1200 720;
      close;
      fill #6ee7ff evenodd;
    }
  }

  animate logo {
    opacity {
      keyframe 0 = 0 ease_out;
      keyframe 30 = 1;
    }

    translate_x {
      keyframe 0 = 0 ease_in_out;
      keyframe 90 = 120;
    }

    fill_color {
      keyframe 0 = #ff4d8d ease_in_out;
      keyframe 60 = #6ee7ff;
    }
  }
}
```

A complete copy is in `examples/vex/logo.vext`. The same model is accepted as JSON HIR described by
[`schemas/vex-hir-v1.schema.json`](../../schemas/vex-hir-v1.schema.json).

## CLI commands

All `vector` commands accept the global `--json` flag (or `RUST_MOTION_JSON=1`) and follow the
existing exit-code contract: `0` success, `1` I/O/general error, `2` argument error, `4`
parse/validation/binary error.

```sh
# Parse and validate DSL, JSON HIR, or a compiled binary without writing output.
rust-motion vector check examples/vex/logo.vext --json

# Compile DSL or JSON HIR to VEX v1 binary. Output defaults to logo.vex.
rust-motion vector compile examples/vex/logo.vext --output logo.vex --json

# Inspect scene metadata, table counts, timeline tracks, and binary sections.
rust-motion vector inspect logo.vex --json

# Print canonical DSL, or rewrite a DSL file in place.
rust-motion vector fmt examples/vex/logo.vext
rust-motion vector fmt examples/vex/logo.vext --write --json
```

Failure output in JSON mode is a single object:

```json
{
  "ok": false,
  "input": "logo.vext",
  "diagnostics": [
    {
      "code": "VEX_PARSE_INVALID_NUMBER",
      "severity": "error",
      "message": "invalid number suffix; VEX numbers have no units",
      "hint": "write pixel values as plain numbers, for example 120",
      "span": { "offset": 45, "length": 2, "line": 3, "column": 12 }
    }
  ]
}
```

Codes are stable `VEX_*` identifiers, `span` uses UTF-8 byte offsets plus 1-based line and column,
and hints suggest the fix. `vector compile --json` returns the full-file `sha256`; `vector inspect`
returns container version, SHA-256 checksums, and all section offsets/sizes/counts.

## What is in the DSL

- `scene WIDTHxHEIGHT [fps N[/D]] [frames N] { ... }` with default `fps 30`, `frames 1` and an
  explicit `background #rrggbb[aa];` statement.
- Nodes: `group`, `rect`, `circle`, `ellipse`, `path`. Every node id is unique and stable.
- Typed transforms: `translate x y;`, `scale sx sy;`, `rotate degrees;`, `origin x y;`,
  `opacity v;`. Groups compose transforms/opacity onto their children.
- Paint: `fill #color [nonzero|evenodd];` and
  `stroke #color width W cap ... join ... miter M [dash ...] [dash_offset ...];`.
- Paths: absolute `move x y;`, `line x y;`, `quad cx cy x y;`, `cubic c1x c1y c2x c2y x y;`,
  `close;` commands. No arcs, relative commands or SVG `d` strings.
- Animation: top-level `animate <node-id> { <channel> { keyframe FRAME = VALUE [EASING]; } }` with
  channels `opacity`, `translate_x`, `translate_y`, `scale_x`, `scale_y`, `rotate`, `fill_color`,
  `stroke_color`, `stroke_width`; easings `linear`, `ease_in`, `ease_out`, `ease_in_out`, `hold`;
  zero-based integer frames, strictly increasing within a track.
- Comments use `//` to end of line. Numbers have no units; unsupported CSS/script/XML concepts fail
  with a diagnostic and hint. There are no external resources, URLs, scripts or network access.

`vector fmt` has one canonical output per valid scene: full explicit header, fixed property order,
defaults omitted, lowercase colours, complete fill/stroke lines, and a trailing newline. Formatting
drops comments and original whitespace.

## Rust API

The crate is `rust-motion-vex`:

```rust
use rust_motion_vex::{binary, compile, dsl, eval};

let scene = dsl::parse(include_str!("../../examples/vex/logo.vext")).expect("valid DSL");
let lir = compile::compile_scene(&scene).expect("valid HIR");
let bytes = binary::encode(&lir).expect("encodes");
let decoded = binary::decode(&bytes).expect("bytes are a valid VEX v1 container");
let frame = eval::evaluate_frame(&decoded, 15).expect("frame 15 is in range");
assert_eq!(frame.draw_count(), 2);
```

`dsl::format_scene(&scene)` returns canonical text; `json::parse` accepts typed JSON HIR;
`validate_scene`/`validate_lir` return all diagnostics; `binary::inspect` returns container
metadata; `eval::evaluate_frame` is pure, order-independent and thread-safe.

## Current limitations (P0)

VEX P0 does not render pixels yet: it validates, compiles, inspects and evaluates a frame into
resolved draw operations (`Frame`), but lowering into Rust Motion's CPU `Scene`/`TinySkiaBackend`
is P1. SVG/Lottie importers, direct GPU/WASM execution, optimizer passes, path morphing, MCP tools
and benchmark suites are later milestones. The `rust-motion-vex` crate and `rust-motion vector`
commands are experimental and may evolve; do not treat the binary format as a frozen public
standard yet.
