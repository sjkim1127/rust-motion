# VEX v1 Specification (experimental)

Status: **experimental P0** (2026-12-17). VEX is a working codename for Rust Motion's native
vector graphics and motion IR; see [ADR 0005](../adr/0005-vex-native-vector-motion-ir.md). The
format, crate (`rust-motion-vex`) and `rust-motion vector` CLI commands may change before they are
promoted to a standalone specification or SDK.

## 1. Overview

VEX is a typed, agent-friendly vector graphics and motion representation with three layers:

| Layer | File / API | Purpose |
|---|---|---|
| High-level IR (HIR) | `.vext` text DSL or `.vex.json` JSON (`schemas/vex-hir-v1.schema.json`) | Declarative scene graph, geometry, paints, transforms and integer-frame timeline. |
| Low-level IR (LIR) | `rust_motion_vex::Lir` | Flat typed tables, `PushLayer`/`Draw`/`PopLayer` command stream, resolved timeline targets. |
| Binary container | `.vex` (magic `VEXB`, version 1.0) | Deterministic, checksummed, versioned, aligned and fully validated storage of LIR. |

The pipeline is:

```text
.vext DSL  ─┐
.vex.json  ─┴─> parse -> HIR -> validate -> compile -> LIR -> encode -> .vex binary
                                                          └─ evaluate(frame) -> resolved draws
```

P0 provides parsing, validation, canonical formatting, compilation, binary encode/decode/inspect
and pure frame evaluation. Pixel rasterization into Rust Motion's CPU/GPU `Scene` backends is the
next milestone (P1); `rust_motion_vex::Frame` is the resolved draw list that P1 will lower.

Design properties:

- **No XML, CSS, DOM, URLs, scripting or network.** Every attribute has a typed value and unit;
  unsupported concepts fail with a diagnostic and, where useful, a hint.
- **Explicit rendering semantics:** painter's order, coordinate system, transform matrix, stroke
  parameters and interpolation formulas are defined in this document.
- **Agent-friendly contract:** stable `VEX_*` diagnostic codes, source spans with byte offset and
  1-based line/column, optional hints, JSON output, canonical formatting, JSON Schema and bounded
  resource limits.
- **Deterministic and parallel-friendly:** encoding is byte-for-byte deterministic for a given LIR;
  frame evaluation is a pure function of `(LIR, frame)` and is independent of order or threads.

## 2. Conventions and Files

| Input/target | Convention | Detection |
|---|---|---|
| VEX text DSL | `.vext` | `.vext` extension or non-binary text content; starts with `scene`. |
| JSON HIR | `.vex.json` | `.json` extension or first non-whitespace byte `{`. |
| Compiled binary | `.vex` | `VEXB` magic, or `.vex` extension when validating a possibly corrupt file. |

The CLI sniffs the `VEXB` magic first, then uses the extension (`.json` -> JSON, `.vext` -> DSL,
`.vex` -> binary), and for other extensions falls back to `{` -> JSON else DSL. A `.vex` file with a
bad magic is treated as a binary and reports `VEX_BINARY_MAGIC` (or `VEX_BINARY_TRUNCATED` if it is
shorter than the header).

All geometry coordinates are scene pixels, x to the right and y down, with the origin at the top
left. All numbers in HIR/LIR are finite IEEE-754 binary32 values; NaN and infinity are rejected.
The encoder canonicalises `-0.0` to `+0.0`. Colours are sRGB RGBA8 with straight alpha; text/JSON/DSL
spell them `#rrggbb` (implicit alpha 255) or `#rrggbbaa`, lowercase in canonical output.

## 3. High-level IR (HIR)

### 3.1 Scene

| Field | Type / default | Rules |
|---|---|---|
| `version` | integer, default `1` | Must equal `1`. |
| `width`, `height` | integer | `1..=16384`. |
| `fps` | `{ "num": u32, "den": u32 }`, default `30/1` | Both in `1..=1_000_000`, reduced to lowest terms, value in `0.001..=1000`. The DSL reduces `fps N/D` automatically; JSON HIR input must already be reduced. |
| `duration_frames` | integer, default `1` in DSL / required in JSON | `1..=1_000_000`. |
| `background` | colour, default `#00000000` | Clear colour drawn before root nodes. |
| `nodes` | array of nodes (required in JSON; empty when omitted in DSL) | Painter's order: index 0 is drawn first (bottom-most). |
| `animations` | array of animations, default `[]` | At most one animation per target node id. |

### 3.2 Nodes

Nodes are `group` or `shape` values. Every node has a globally unique `id` matching
`^[A-Za-z_][A-Za-z0-9_]{0,63}$`.

#### Common properties

| Property | Type / default | Notes |
|---|---|---|
| `transform` | `Transform`, all defaults | See §3.3. |
| `opacity` | f32, default `1` | Finite, `0 <= opacity <= 1`. Multiplies the parent group opacity. |

`group` has `children: [Node]` (default empty) and applies its transform and opacity to the
composed subtree.

`shape` has `geometry: Geometry`, optional `fill: Fill` and optional `stroke: Stroke`. Shapes with
neither fill nor stroke are valid and draw nothing.

#### Geometry

`Geometry` is tagged by `kind`:

| Kind | Fields | Rules |
|---|---|---|
| `rect` | `x`, `y` (default 0), `width`, `height`, `corner_radii` (default `[0,0,0,0]`) | `width > 0`, `height > 0`; each radius finite, `>= 0` and `<= min(width, height) / 2`. Radii order is clockwise from top-left: `[tl, tr, br, bl]`. |
| `circle` | `cx`, `cy` (default 0), `radius` | `radius > 0`. |
| `ellipse` | `cx`, `cy` (default 0), `rx`, `ry` | `rx > 0`, `ry > 0`. |
| `path` | `commands: [PathCommand]` | Non-empty; first command must be `move`. Commands are absolute. |

`PathCommand` is tagged by `op`:

- `move { x, y }` — starts a subpath.
- `line { x, y }` — requires an open subpath.
- `quad { cx, cy, x, y }` — quadratic Bézier, requires an open subpath.
- `cubic { c1x, c1y, c2x, c2y, x, y }` — cubic Bézier, requires an open subpath.
- `close` — closes the current subpath; requires an open subpath.

After `close`, a geometry command before a new `move` is invalid (`VEX_VALIDATE_PATH`). Arcs,
relative commands, implicit command repetition and CSS/SVG path strings are not part of v1.

#### Paint

`fill`:

| Field | Type / default | Rules |
|---|---|---|
| `color` | colour | Required. |
| `rule` | `"nonzero"` or `"evenodd"`, default `"nonzero"` | Fill rule. |

`stroke`:

| Field | Type / default | Rules |
|---|---|---|
| `color` | colour | Required. |
| `width` | f32 | Finite, `> 0`. |
| `cap` | `"butt"`, `"round"`, `"square"`, default `"butt"` | Line cap. |
| `join` | `"miter"`, `"round"`, `"bevel"`, default `"miter"` | Line join. |
| `miter_limit` | f32, default `4` | Finite, `>= 1`. |
| `dash` | array of f32, default `[]` | Alternating on/off lengths; even length; every value finite and `> 0`. Empty means solid. |
| `dash_offset` | f32, default `0` | Finite. |

### 3.3 Transform and coordinate semantics

`Transform` components and defaults:

| Field | Default |
|---|---|
| `translate_x`, `translate_y` | `0` |
| `scale_x`, `scale_y` | `1` |
| `rotate` (degrees, clockwise) | `0` |
| `origin_x`, `origin_y` | `0` |

The local affine matrix is:

```text
M = T(origin) * T(translate) * R(rotate) * S(scale) * T(-origin)
```

Equivalently, a point `p` is mapped to `p - origin`, scaled, rotated clockwise, then translated by
`(translate_x, translate_y)` and returned by `+ origin`. The matrix is stored as
`x' = a*x + c*y + tx`, `y' = b*x + d*y + ty`; its linear part is
`a = cos*scale_x`, `b = sin*scale_x`, `c = -sin*scale_y`, `d = cos*scale_y`,
`tx = origin_x + translate_x - (a*origin_x + c*origin_y)`,
`ty = origin_y + translate_y - (b*origin_x + d*origin_y)` (computed in f64 from the f32 components
and rounded to f32). A group's world matrix is `parent_world * group_local`, and a child's is
`parent_world * child_local`; opacity multiplies down the tree. Negative or zero scale values are
finite and allowed.

### 3.4 Timeline and animation

```json
{
  "target": "logo",
  "tracks": [
    {
      "channel": "opacity",
      "keyframes": [
        { "frame": 0, "value": 0, "easing": "ease_out" },
        { "frame": 30, "value": 1 }
      ]
    }
  ]
}
```

- `target` must name an existing node; each target has at most one `animation` object. `tracks` must
  be non-empty and channels unique within the animation.
- Channels: `opacity`, `translate_x`, `translate_y`, `scale_x`, `scale_y`, `rotate` (degrees),
  `fill_color`, `stroke_color`, `stroke_width`.
- Transform and opacity channels apply to groups and shapes. `fill_color` applies only to a shape
  with a fill; `stroke_color` and `stroke_width` apply only to a shape with a stroke.
- Every track has at least one keyframe. Frames are integers, strictly increasing within a track,
  and `< duration_frames` (`0 <= frame < duration_frames`). The composition timeline is
  `0..duration_frames`.
- Scalar channels (all except `fill_color` and `stroke_color`) take numeric keyframe values;
  colour channels take a colour value. Numeric values must be finite; `opacity` values are in
  `0..=1`; `stroke_width` values are `>= 0`.
- `easing` (`linear`, `ease_in`, `ease_out`, `ease_in_out`, `hold`; default `linear`) belongs to a
  keyframe and applies from that keyframe to the next. It is ignored on the last keyframe.
- Evaluation at integer frame `f`:
  - `f <= first.frame`: first keyframe value;
  - `f >= last.frame`: last keyframe value;
  - otherwise find the segment `[start, end)` containing `f`; let `t = (f - start.frame) / (end.frame - start.frame)` in f64, apply easing to `t`, and interpolate.
  - Easing formulas: `linear`: `t`; `ease_in`: `t^2`; `ease_out`: `t*(2-t)`;
    `ease_in_out`: `2t^2` for `t < 0.5`, otherwise `1 - 2(1-t)^2`; `hold`: `0`.
  - Scalar interpolation is `start + (end - start) * eased` in f64, rounded to f32. Colour
    interpolation applies the same linear interpolation independently to R, G, B and A, rounds to
    nearest integer (halves away from zero) and clamps to `0..=255`.
- Frame evaluation is pure and order-independent; all tracks are defined at every integer frame in
  the timeline, independent of whether other frames were evaluated.

## 4. Text DSL (`.vext`)

### 4.1 Lexical rules

- Whitespace separates tokens; `//` starts a line comment that runs to the next newline.
- Identifiers: ASCII letter or `_` followed by ASCII letters, digits or `_`.
- Numbers: optional leading `-`, decimal digits, optional `.digits` and optional exponent
  `[eE][+-]?digits`. There are no units, `+` prefixes, `NaN` or `infinity`; suffixing a number with
  letters (such as `10px`) is `VEX_PARSE_INVALID_NUMBER`.
- Dimensions in the scene header: unsigned decimal `WIDTHxHEIGHT`, e.g. `1920x1080`.
- Colours: `#` followed by exactly 6 or 8 hexadecimal digits. Other lengths or trailing
  alphanumerics are `VEX_PARSE_INVALID_COLOR`.
- Punctuation: `{`, `}`, `;`, `/` (rational frame rate) and `=` (keyframe values).
- Non-UTF-8 input is rejected as `VEX_PARSE_INVALID_UTF8`.

### 4.2 Scene and statements

```text
scene       = "scene", dimension, { scene_option }, "{", { top_statement }, "}", EOF ;
scene_option = "fps", uint, [ "/", uint ] | "frames", uint ;
background  = "background", color, ";" ;
top_statement = background | node | animate ;
```

`fps` and `frames` are optional and may appear once each in either order before `{`; defaults are
`30` and `1`. A `fps` fraction is reduced by the parser. `background` may appear at most once;
default transparent. Comments and whitespace are discarded by parsing.

Node declarations:

```text
group  <id> { <common properties> <child nodes> }
rect   <id> { x <n>; y <n>; width <n>; height <n>; radius <n> | <tl> <tr> <br> <bl>;
              [<common properties>] [fill ...;] [stroke ...;] }
circle <id> { center <cx> <cy>; radius <r>;
              [<common properties>] [fill ...;] [stroke ...;] }
ellipse <id> { center <cx> <cy>; rx <rx>; ry <ry>;
               [<common properties>] [fill ...;] [stroke ...;] }
path   <id> { (<path command>)*
              [<common properties>] [fill ...;] [stroke ...;] }
```

- Common property statements: `translate <x> <y>;`, `scale <sx> <sy>;`, `rotate <deg>;`,
  `origin <x> <y>;`, `opacity <v>;`.
- Each property may appear at most once in a node block. Transform/opacity statements and
  fill/stroke may appear in any order relative to geometry statements; geometry is stored in its
  typed fields regardless of statement order. Missing required fields (`rect` width/height,
  `circle` radius, `ellipse` rx/ry) are validation errors, and widths/radii/coordinates not
  supplied in the DSL default as documented in §3.2 (`rect` x/y, `circle`/`ellipse` center).
- Path commands: `move <x> <y>;`, `line <x> <y>;`, `quad <cx> <cy> <x> <y>;`,
  `cubic <c1x> <c1y> <c2x> <c2y> <x> <y>;`, `close;`. Commands are absolute; `arc` is rejected
  with a hint to use cubic commands.
- Fill statement: `fill <color> [nonzero|evenodd];` (rule defaults to `nonzero`).
- Stroke statement: `stroke <color>` followed, in any order, by clauses until `;`:
  `width <w>` (required), `cap butt|round|square`, `join miter|round|bevel`, `miter <f>`,
  `dash <n> <n> ...` (one or more numbers), `dash_offset <f>`. Each clause appears at most once.
- Node declarations may not appear inside shapes; `animate` is only allowed at scene top level.
- Rejected keywords such as `script`, `let`, `for`, `css` produce an `unexpected` diagnostic with
  a hint that VEX v1 is declarative and has no scripting/CSS.

Animation statements:

```text
animate <target-id> {
  <channel> {
    keyframe <frame> = <scalar-or-color> [easing];
    ...
  }
  ...
}
```

There is at most one `animate` block per target id and at most one track per channel in a block.
`easing` is one of `linear`, `ease_in`, `ease_out`, `ease_in_out`, `hold`; omitted means `linear`.
Colour channels require a colour literal; scalar channels require a number. `keyframe` statements
are in source order and are validated for strict frame order and value rules.

Example:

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
  }
}
```

A complete valid example is `examples/vex/logo.vext`.

### 4.3 Canonical formatting

`dsl::format_scene` / `vector fmt` produce one canonical representation for every valid HIR scene:

- The header is always explicit: `scene WxH fps F frames N {`; `fps` prints `num` when `den == 1`,
  otherwise `num/den`. The `background` line is always printed as the first statement.
- Two-space indentation per level. Top-level nodes and animations are separated by one blank line;
  group children are separated by blank lines, and a blank line separates group attributes from
  children when both exist. Lines end with `\n`; output ends with one trailing newline.
- Node attributes are printed in this order: `translate` (non-default), `scale` (non-default),
  `rotate` (non-zero), `origin` (non-zero), `opacity` (non-1), geometry lines, `fill`, `stroke`.
  Default transform/opacity values are omitted. Geometry lines are always printed:
  `x/y/width/height`, `radius` (`r` when all four radii are equal, otherwise `tl tr br bl`),
  `center cx cy; radius r;`, `center cx cy; rx rx; ry ry;`, or path commands in stored order.
- `fill` always prints `fill COLOR RULE;`. `stroke` always prints
  `stroke COLOR width W cap CAP join JOIN miter M` plus ` dash ...` when non-empty and
  ` dash_offset V` when non-zero, ending in `;`.
- Animations are printed in HIR order with one blank line between track blocks; tracks in HIR order
  with keyframes one per line. Easing is printed only when it is not `linear`. Keyframe values use
  the scalar number or lowercase colour.
- Colours are lowercase canonical (`#rrggbb` when alpha is 255, else `#rrggbbaa`). Numbers are the
  shortest decimal representation that parses back to the same f32 (`-0.0` prints as `0`).
- Comments and original spacing are not stored in HIR and are not preserved. Parsing a formatted
  scene yields the same HIR; `fmt` on an already canonical DSL file reports `changed: false`.

## 5. JSON HIR

JSON HIR uses the same typed model with `serde` field names shown in §3. Its schema is
[`schemas/vex-hir-v1.schema.json`](../../schemas/vex-hir-v1.schema.json)
(`$id` `https://rust_motion.dev/schema/vex/hir/v1.json`). Unknown fields at every level are
rejected with `VEX_JSON_SCHEMA`; invalid JSON syntax is `VEX_JSON_SYNTAX` with line/column
information. Colours are JSON strings, dimensions are objects, path commands are objects tagged
by `op`, and optional/defaulted fields may be omitted. Structural schema rules and semantic
validator rules both apply; the Rust validator is authoritative for cross-field and semantic
rules (unique ids, reduced fps, channel/paint compatibility, keyframe ordering, limits).

## 6. Validation and diagnostics

Validation returns a list of diagnostics, up to 100 per pass. Each diagnostic has:

```json
{
  "code": "VEX_VALIDATE_UNKNOWN_TARGET",
  "severity": "error",
  "message": "animation targets unknown node 'ghost'",
  "hint": "animate an id declared by a group or shape node",
  "span": { "offset": 92, "length": 5, "line": 5, "column": 11 }
}
```

`severity` is currently always `error`. `hint` and `span` are omitted when absent. For text inputs,
`span.offset` and `span.length` are UTF-8 byte positions and `line`/`column` are 1-based character
positions; `span` is absent for JSON semantic diagnostics and programmatic LIR errors unless the
parser recorded a source location. DSL semantic errors resolve the node declaration or animation
target/channel span through a source map.

Stable codes:

| Code | Meaning |
|---|---|
| `VEX_PARSE_UNEXPECTED_TOKEN` | Unexpected DSL token or keyword. |
| `VEX_PARSE_UNEXPECTED_EOF` | Unexpected end of DSL input. |
| `VEX_PARSE_INVALID_NUMBER` | Malformed number, integer range, non-finite, unit suffix, or number out of f32 range. |
| `VEX_PARSE_INVALID_COLOR` | Malformed `#rrggbb` / `#rrggbbaa` colour token. |
| `VEX_PARSE_INVALID_DIMENSION` | Malformed or overflowing `WIDTHxHEIGHT` scene dimension. |
| `VEX_PARSE_INVALID_UTF8` | Text input is not valid UTF-8. |
| `VEX_JSON_SYNTAX` | JSON syntax or premature end of input. |
| `VEX_JSON_SCHEMA` | JSON does not match the typed HIR shape (unknown field, wrong type, missing required field). |
| `VEX_VALIDATE_VERSION` | HIR `version` is not 1. |
| `VEX_VALIDATE_DIMENSIONS` | Scene width/height outside `1..=16384`. |
| `VEX_VALIDATE_FPS` | Frame rate is zero, unreduced, over the numerator/denominator limit, or outside `0.001..=1000`. |
| `VEX_VALIDATE_DURATION` | `duration_frames` outside `1..=1_000_000`. |
| `VEX_VALIDATE_ID` | Invalid node/layer id syntax or length. |
| `VEX_VALIDATE_DUPLICATE_ID` | Duplicate node id or layer label. |
| `VEX_VALIDATE_NUMBER` | Non-finite number or opacity outside `0..=1`. |
| `VEX_VALIDATE_GEOMETRY` | Invalid rect/circle/ellipse dimensions or radii, or missing geometry property. |
| `VEX_VALIDATE_PATH` | Invalid path command sequence (empty, before move, close without subpath). |
| `VEX_VALIDATE_PAINT` | Invalid stroke width, miter limit, dash array, dash offset, or missing stroke width. |
| `VEX_VALIDATE_ANIMATION` | Invalid animation/track/keyframe count, frame order/range, value type/range, or channel applicability. |
| `VEX_VALIDATE_UNKNOWN_TARGET` | Animation targets a missing node. |
| `VEX_VALIDATE_LIMIT` | A source, binary, node, depth, geometry, track, keyframe or other v1 limit is exceeded. |
| `VEX_VALIDATE_DUPLICATE_PROPERTY` | Duplicate DSL property, statement or stroke clause. |
| `VEX_VALIDATE_DUPLICATE_TRACK` | Duplicate animate block, channel track, or LIR track target. |
| `VEX_VALIDATE_STRUCTURE` | Invalid LIR structure/table reference or command nesting; CLI misuse such as compiling a binary or `fmt --write` on JSON. |
| `VEX_BINARY_MAGIC` | Missing `VEXB` magic. |
| `VEX_BINARY_VERSION` | Unsupported major/minor version (this build reads 1.0). |
| `VEX_BINARY_FLAGS` | Unsupported non-zero header or section flags. |
| `VEX_BINARY_TRUNCATED` | File/header/section/record shorter than declared. |
| `VEX_BINARY_CHECKSUM` | Header SHA-256 does not match section table and payload bytes. |
| `VEX_BINARY_SECTION` | Wrong section count/order/kind, size/count mismatch, scene count not 1, or malformed section table. |
| `VEX_BINARY_ALIGNMENT` | Section offset is not a multiple of 16. |
| `VEX_BINARY_UTF8` | String data or a referenced string is not valid UTF-8. |
| `VEX_BINARY_RANGE` | Record tag/index/range/value out of range, or decoded LIR fails validation. |
| `VEX_BINARY_TRAILING_BYTES` | Input has bytes beyond the declared file size or last section. |
| `VEX_BINARY_RESERVED_VALUE` | Non-zero reserved field/padding, or unused command field is non-zero where v1 requires zero. |
| `VEX_FRAME_OUT_OF_RANGE` | Frame index is `>= duration_frames`. |
| `VEX_IO_ERROR` | CLI file read/write/overwrite error. |

Limits (all checked deterministically; no input is trusted to fit in memory):

| Limit | Value |
|---|---|
| Text source (`DSL`/JSON) | 16 MiB (`16 * 1024 * 1024` bytes) |
| Binary input | 256 MiB |
| Scene width/height | `1..=16_384` pixels |
| `duration_frames` | `1..=1_000_000` |
| FPS numerator/denominator | `1..=1_000_000`, ratio `0.001..=1000` |
| Nodes (groups + shapes) | `100_000` |
| Group nesting depth | `128` |
| Id length | `64` bytes |
| Path commands per scene | `1_000_000` |
| Keyframes per scene | `1_000_000` |
| Tracks per scene | `100_000` |
| Stroke dash values per scene | `100_000` |
| Layers | `100_000` (one per HIR node) |
| Commands | `300_000` (`MAX_NODES * 3`) |

## 7. Low-level IR (LIR)

`compile_scene` validates HIR and lowers it deterministically:

- One layer and one transform are appended per node in node preorder (parents before children,
  siblings in HIR order). Each `Layer` has `{ label: id, transform: transform_index, opacity }`.
- A node emits `Command::PushLayer { layer }`. A group then emits its children's commands and
  `PopLayer`. A shape pushes its geometry into `geometries`, its optional fill and stroke into
  `fills`/`strokes`, emits `Draw { geometry, fill, stroke }` and `PopLayer`.
- Transforms, geometries (with inline path commands), fills, strokes and opacities are copied with
  `-0.0` normalised to `+0.0`.
- Each HIR animation track becomes a `LirTrack { target, keyframes }`; `target` is a
  `TrackTarget` whose index resolves to the target node's layer, transform, fill or stroke table
  entry according to the channel.
- Nodes execute in painter's order; the background is applied before the command stream.

`Lir` fields are `width`, `height`, `fps`, `duration_frames`, `background`, `transforms`, `layers`,
`geometries`, `fills`, `strokes`, `commands`, `tracks`. `Lir::stats()` reports counts for
inspection and tests.

### Frame evaluation

`evaluate_frame(lir, frame) -> Result<Frame, Diagnostic>` rejects `frame >= duration_frames`
with `VEX_FRAME_OUT_OF_RANGE`. It clones base tables, applies each track's keyframe value at
`frame`, then walks the command stream with a stack of `(Affine2D, opacity)`:

- `PushLayer` multiplies the parent matrix by the resolved local transform and the parent opacity
  by the layer opacity, then pushes the pair.
- `Draw` emits a `DrawOp { geometry, fill, stroke, transform, opacity }` with the top-of-stack
  transform and combined opacity; geometry/fill/stroke are cloned from resolved tables.
- `PopLayer` pops the scope. `Draw` outside a scope, unmatched `PopLayer` or unclosed scopes are
  structural errors (rejected by validation before evaluation).

The result `Frame { width, height, background, frame, draws }` contains resolved draws ready for
scene lowering in P1. Evaluation reads no clock, environment or mutable shared state and is safe to
run concurrently for different frames.

## 8. Binary Container v1 (`VEXB`)

All integer fields are unsigned little-endian; all floats are IEEE-754 binary32 little-endian.
Files have no external resources and are self-contained.

### 8.1 Header (64 bytes)

| Offset | Size | Field | Value |
|---:|---:|---|---|
| 0 | 4 | magic | ASCII `VEXB` (`56 45 58 42`). |
| 4 | 2 | major | `1`. |
| 6 | 2 | minor | `0`. |
| 8 | 4 | flags | `0`; any other value is `VEX_BINARY_FLAGS`. |
| 12 | 4 | section_count | `13`. |
| 16 | 4 | header_size | `64`. |
| 20 | 4 | reserved | `0`. |
| 24 | 8 | file_size | Total file length in bytes; must equal input length. |
| 32 | 32 | checksum | SHA-256 of file bytes from offset 64 (`HEADER_SIZE`) to `file_size`, i.e. section table + padding + section payloads. |

The header is followed by 13 section table entries (13 × 32 = 416 bytes), so section payloads start
at offset 480 (`DATA_START`), which is 16-byte aligned. A shorter input is `VEX_BINARY_TRUNCATED`;
a longer input is `VEX_BINARY_TRAILING_BYTES`; a checksum mismatch is `VEX_BINARY_CHECKSUM` (the
checksum is checked before structural section parsing, so modifying a valid file's payload reports
the checksum error unless the checksum is also updated).

### 8.2 Section table entry (32 bytes)

| Offset | Size | Field | Meaning |
|---:|---:|---|---|
| 0 | 4 | kind | Section id `1..=13` in canonical order. |
| 4 | 4 | flags | `0`. |
| 8 | 8 | offset | Absolute file offset; multiple of 16, `>= 480`; non-overlapping and in order. |
| 16 | 8 | size | Payload byte length; equals `count * record_size`. |
| 24 | 4 | count | Number of records (for `string_data`, number of bytes). |
| 28 | 4 | reserved | `0`. |

The canonical order and section ids:

| Id | Kind | Record size | Count meaning | Maximum count |
|---:|---|---:|---|---:|
| 1 | `scene` | 32 | 1 | 1 |
| 2 | `string_data` | 1 (byte) | bytes | 16 MiB |
| 3 | `string_refs` | 8 | string refs | 100,000 |
| 4 | `transforms` | 32 | transforms | 100,000 |
| 5 | `layers` | 16 | layers | 100,000 |
| 6 | `geometries` | 48 | geometries | 100,000 |
| 7 | `path_commands` | 32 | path commands | 1,000,000 |
| 8 | `fills` | 8 | fills | 100,000 |
| 9 | `strokes` | 32 | strokes | 100,000 |
| 10 | `dash_values` | 4 | f32 values | 100,000 |
| 11 | `commands` | 16 | commands | 300,000 |
| 12 | `tracks` | 16 | tracks | 100,000 |
| 13 | `keyframes` | 16 | keyframes | 1,000,000 |

Every section in the table is present even when empty. Section payloads are written in order, each
starting at a 16-byte boundary; alignment padding bytes must be zero and there are no trailing bytes
after the last section. Decoders reject wrong kind order, nonzero section flags/reserved/padding,
unaligned offsets, overlaps, size/count mismatches and trailing bytes.

### 8.3 Section records

#### `scene` (32 bytes, exactly 1 record)

| Offset | Size | Field |
|---:|---:|---|
| 0 | 4 | `width` u32 |
| 4 | 4 | `height` u32 |
| 8 | 4 | `fps_num` u32 |
| 12 | 4 | `fps_den` u32 |
| 16 | 4 | `duration_frames` u32 |
| 20 | 4 | reserved `0` |
| 24 | 4 | background RGBA bytes: `r, g, b, a` |
| 28 | 4 | zero padding |

#### `string_data` / `string_refs`

`string_data` is concatenated UTF-8 bytes. Each 8-byte `string_refs` record is `{ offset: u32,
length: u32 }`, a byte range into `string_data`. Encoders write one contiguous ref per layer in
layer order (the layer's `label_ref` is the ref index); labels are the HIR node ids. Decoders
validate every referenced range and UTF-8; `string_data` must itself be valid UTF-8.

#### `transforms` (32 bytes)

| Offset | Size | Field |
|---:|---:|---|
| 0 | 4 | `translate_x` f32 |
| 4 | 4 | `translate_y` f32 |
| 8 | 4 | `scale_x` f32 |
| 12 | 4 | `scale_y` f32 |
| 16 | 4 | `rotate` f32 (degrees) |
| 20 | 4 | `origin_x` f32 |
| 24 | 4 | `origin_y` f32 |
| 28 | 4 | reserved `0` |

#### `layers` (16 bytes)

| Offset | Size | Field |
|---:|---:|---|
| 0 | 4 | `label_ref` u32 (index into `string_refs`) |
| 4 | 4 | `transform` u32 (index into `transforms`) |
| 8 | 4 | `opacity` f32 |
| 12 | 4 | reserved `0` |

#### `geometries` (48 bytes)

| Offset | Size | Field |
|---:|---:|---|
| 0 | 4 | `tag`: `1` rect, `2` circle, `3` ellipse, `4` path |
| 4 | 4 | `path_start` u32 (path only; zero for others) |
| 8 | 4 | `path_count` u32 (path only; zero for others) |
| 12 | 4 | reserved `0` |
| 16 | 32 | `coords[8]` f32: eight values |

Coordinate meanings:

- rect: `[x, y, width, height, corner_radius_tl, corner_radius_tr, corner_radius_br,
  corner_radius_bl]`.
- circle: `[cx, cy, radius, 0, 0, 0, 0, 0]`.
- ellipse: `[cx, cy, rx, ry, 0, 0, 0, 0]`.
- path: all coordinates zero; `path_start..path_start + path_count` indexes `path_commands`.

Rect/circle/ellipse must have `path_start = 0` and `path_count = 0`; encoders write zero unused
coordinates. Path ranges must be in bounds.

#### `path_commands` (32 bytes)

| Offset | Size | Field |
|---:|---:|---|
| 0 | 4 | `tag`: `1` move, `2` line, `3` quad, `4` cubic, `5` close |
| 4 | 4 | reserved `0` |
| 8 | 24 | `coords[6]` f32: six values |

- move/line: `[x, y, 0, 0, 0, 0]`.
- quad: `[cx, cy, x, y, 0, 0]`.
- cubic: `[c1x, c1y, c2x, c2y, x, y]`.
- close: all six zero.

#### `fills` (8 bytes)

| Offset | Size | Field |
|---:|---:|---|
| 0 | 4 | `r, g, b, a` bytes |
| 4 | 1 | `rule`: `0` nonzero, `1` evenodd |
| 5 | 3 | zero padding |

#### `strokes` (32 bytes)

| Offset | Size | Field |
|---:|---:|---|
| 0 | 4 | `r, g, b, a` bytes |
| 4 | 1 | `cap`: `0` butt, `1` round, `2` square |
| 5 | 1 | `join`: `0` miter, `1` round, `2` bevel |
| 6 | 2 | zero padding |
| 8 | 4 | `width` f32 |
| 12 | 4 | `miter_limit` f32 |
| 16 | 4 | `dash_start` u32 (index into `dash_values`) |
| 20 | 4 | `dash_count` u32 |
| 24 | 4 | `dash_offset` f32 |
| 28 | 4 | reserved `0` |

The dash range must be in bounds. `dash_values` is an array of f32 values; strokes reference a
contiguous range (encoders write arrays contiguously in stroke order).

#### `commands` (16 bytes)

| Offset | Size | Field |
|---:|---:|---|
| 0 | 4 | `op`: `1` push_layer, `2` draw, `3` pop_layer |
| 4 | 4 | `a` |
| 8 | 4 | `b` |
| 12 | 4 | `c` |

- push_layer: `a = layer index`; `b = c = 0`.
- draw: `a = geometry index`, `b = fill index or 0xFFFFFFFF` for none, `c = stroke index or
  0xFFFFFFFF` for none.
- pop_layer: `a = b = c = 0`.

All table indices must be in range; the command stream must never pop an empty stack, draw outside
a layer scope, or end with unclosed scopes, and nesting must not exceed the depth limit. Decoders
reject non-zero unused fields. Encoders write commands in compiler order.

Records may share or overlap ranges of `path_commands`, `dash_values` and `keyframes`, and draws may
repeat a geometry or stroke. The path command, dash value and keyframe limits of section 8.2 apply to
the referenced totals, counting every reference, and not only to the size of the tables.

#### `tracks` (16 bytes)

| Offset | Size | Field |
|---:|---:|---|
| 0 | 4 | `target_kind` |
| 4 | 4 | `target_index` |
| 8 | 4 | `keyframe_start` u32 (index into `keyframes`) |
| 12 | 4 | `keyframe_count` u32 |

`target_kind`: `1` layer_opacity (layer index), `2` transform_translate_x, `3`
transform_translate_y, `4` transform_scale_x, `5` transform_scale_y, `6` transform_rotate (all
transform indices), `7` fill_color (fill index), `8` stroke_color, `9` stroke_width (stroke
indices). `target_index` must be in range for its table; the keyframe range must be in bounds; at
least one keyframe is required; duplicate resolved targets are invalid. Encoders write keyframes
contiguously per track in track order.

#### `keyframes` (16 bytes)

| Offset | Size | Field |
|---:|---:|---|
| 0 | 4 | `frame` u32 |
| 4 | 4 | `easing`: `0` linear, `1` ease_in, `2` ease_out, `3` ease_in_out, `4` hold |
| 8 | 4 | value bytes |
| 12 | 4 | reserved `0` |

For colour targets (`fill_color`, `stroke_color`) the value bytes are `r, g, b, a`; for scalar
targets they are an f32 little-endian value. Frames must be strictly increasing within a track and
`< duration_frames`; values and easing ids must be valid for the target.

### 8.4 Canonical encoding and validation

- Encoding validates the LIR, writes sections in the fixed id order, zeroes all padding and unused
  bytes, normalises `-0.0` to `+0.0`, writes `count = size / record_size`, computes the SHA-256
  header checksum over bytes from offset 64, and produces identical bytes for identical LIR.
- Decoding checks header magic/version/flags/size/reserved, checksum, section count/order/flags/
  offsets/alignment/size/count/reserved/padding/trailing bytes, validates UTF-8 and string ranges,
  decodes and range-checks all tables, then runs the same LIR validator (with metadata and limits)
  before returning `Lir`. Validation failure of decoded LIR is reported as `VEX_BINARY_RANGE`;
  malformed record tags/ranges are `VEX_BINARY_RANGE`/`VEX_BINARY_UTF8`/`VEX_BINARY_SECTION` etc.
- `binary::inspect` returns `ContainerInfo` (magic, version, flags, header/table/file sizes,
  header checksum hex, full-file SHA-256 hex, and `sections[]` with kind, id, offset, size, count,
  record_size and alignment) only after the file passes full decoding/validation.
- Decoders are not expected to execute code, follow URLs, decompress, or allocate beyond the
  bounded input size and record limits.

## 9. CLI Contract (`rust-motion vector`)

The `vector` command group is experimental but follows the existing `rust-motion` agent contract:
`--json` is global (or set `RUST_MOTION_JSON=1`), JSON output is one object on stdout, and human
errors go to stderr. Exit codes:

| Code | Meaning |
|---:|---|
| 0 | Success. |
| 1 | I/O/general error, including missing files or refusing to overwrite the input during compile (`VEX_IO_ERROR`). |
| 2 | Clap argument error (unknown flag/subcommand, missing positional). |
| 4 | Parse, semantic validation, schema or binary validation error. |

### Subcommands

```sh
# Validate a DSL, JSON HIR or binary file without writing output
rust-motion vector check <input> [--json]

# Compile DSL or JSON HIR to a .vex binary; output defaults to input with extension .vex
rust-motion vector compile <input> [--output <path>] [--json]

# Inspect a source or binary: scene metadata, tables, timeline tracks, sections
rust-motion vector inspect <input> [--json]

# Canonicalize DSL; print to stdout by default, or rewrite the DSL file in place with --write
rust-motion vector fmt <input> [--write] [--json]
```

- `check` accepts `.vext`, `.vex.json` and `.vex` (format auto-detected); reports `ok`, `valid`,
  `source_format`, `scene`, `stats` and `container` (`null` for text sources).
- `compile` accepts only text sources (DSL/JSON); binary input is rejected with
  `VEX_VALIDATE_STRUCTURE`. Default output replaces the input extension (including `.json` in
  `.vex.json`) with `.vex`; compilation refuses an output path that equals the input. A source
  that is already `.vex` with a bad magic is treated as binary. Success JSON contains `ok`,
  `input`, `output`, `source_format`, `binary_format` (`magic`, `major`, `minor`), `bytes`,
  `sha256` (of the complete binary), `scene` and `stats`.
- `inspect` accepts any format. Success JSON contains `ok`, `input`, `source_format`, `scene`,
  `stats`, `timeline` (`track_count`, `keyframe_count`, `tracks[]` with `target_kind`,
  `target_index`, `keyframe_count`) and `container` (the full `ContainerInfo` for binaries, `null`
  for text sources). Human output prints scene, table counts, timeline counts and, for binaries,
  container/version/hash and one line per section.
- `fmt` parses and validates text sources. Without `--write`, human mode prints the canonical DSL
  to stdout; JSON mode returns `{ ok, input, source_format, changed, source }` where `changed`
  compares canonical output to the original input text. With `--write` only DSL input is accepted
  (`VEX_VALIDATE_STRUCTURE` for JSON/binary), the file is rewritten only when changed, and the
  report is `{ ok, input, source_format: "dsl", changed }`.
- Failure JSON has `{ "ok": false, "input": "...", "diagnostics": [ ... ] }` using the diagnostic
  shape in §6. Human mode prints `error: <code>: <message> (line, column, byte offset); hint: ...`.
- `--help` and Clap errors exit with Clap's standard code (2).

## 10. Security, Limits and Agent Properties

- No scripting, macros, expressions, CSS selectors, external files, URLs, network access or
  plugins exist in VEX v1. The crate is pure data processing with no filesystem or clock access;
  the CLI is the only layer that reads/writes files.
- Parsing, validation, compilation and decoding are bounded by §6 limits and reject malformed,
  truncated, oversized, non-finite and non-UTF-8 input with structured diagnostics; no input path
  intentionally panics. The crate also denies `unsafe`, `unwrap`, `expect`, `panic`,
  `unimplemented`, `todo` and `unreachable` in non-test builds.
- All diagnostic codes, JSON field names and exit codes above are stable for the P0 contract.
  A future format-changing update will use a new binary version rather than reinterpreting v1
  fields.

## 11. P0 Limitations and Roadmap

P0 is the IR/compiler/format foundation. It does not yet rasterize pixels, import SVG/Lottie, lower
to `rust_motion_rasterizer::Scene`, optimize passes, run on GPU/WASM, or serve as a standalone SDK.
Animation v1 is intentionally limited to integer-frame scalar/colour channels with quadratic named
easings; path morphing and time remapping are future work.

Planned sequence: **P1** CPU reference lowering to `Scene` + PNG/still output and CPU golden tests
against the existing `TinySkiaBackend` oracle; **P2** SVG subset importer with differential
diagnostics and MCP tools; **P3** path morphing and expanded animation; **P4** direct GPU backend;
**P5** optimizer passes (constant folding, deduplication, path simplification, batching); **P6**
benchmark corpus (file size, parse/compile time, first-frame latency, frame throughput, memory and
rendering accuracy); **P7** standalone format/SDK decision and resolving the VEX name.

See the [vector IR user guide](../user-guide/vector-ir.md) for examples and the
[JSON Schema](../../schemas/vex-hir-v1.schema.json) for the machine-readable HIR contract.
