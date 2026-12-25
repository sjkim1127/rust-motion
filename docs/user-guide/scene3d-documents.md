# 3D scene documents

A scene document describes a 3D scene by what is in it and how objects relate. The engine works out
the transforms and the camera, then reports facts about the result. An agent writes "the cup rests on
the table" instead of computing coordinates and projections.

This is the first slice of [#249](https://github.com/rust-motion/rust-motion/issues/249). The Rust API
is `rust_motion_rasterizer::scene3d::document`, and the MCP server exposes it as `scene3d_create`,
`scene3d_apply`, `scene3d_inspect` and `scene3d_render`.

## Conventions

- World units are meters. +Y is up, and the scene is right-handed.
- The `front` view looks from +Z toward -Z. Primitives are centered on their own origin.
- Nodes form a flat list, and every node has a unique `id` of at most 256 bytes.
- Relations and camera targets refer to nodes by `id`.
- Unknown fields are rejected, so a typo is an error, not a silently ignored field.

## Example

```json
{
  "viewport": { "width": 1280, "height": 720 },
  "nodes": [
    { "id": "table", "shape": { "type": "box", "size": [1.2, 0.75, 0.8] },
      "material": { "color": "#8b5a2b" } },
    { "id": "cup", "shape": { "type": "cylinder", "radius": 0.04, "height": 0.1 },
      "material": { "color": "#c0392b" }, "place": { "on": "table" } },
    { "id": "lamp", "shape": { "type": "cylinder", "radius": 0.1, "height": 1.4 },
      "place": { "next_to": "table", "side": "left", "gap": 0.1 } }
  ],
  "camera": { "frame": { "margin": 0.1 } }
}
```

The only numbers here are sizes, the 10 cm gap and the 10% margin. No object has a position.

## Fields

| Field | Meaning |
|---|---|
| `version` | Optional. Must be `1`. |
| `viewport` | `{width, height}` in pixels. Defaults to 1920×1080. Framing and screen facts use its aspect ratio. |
| `background` | CSS color. Transparent when absent. |
| `camera` | `fov_y_deg` (45), `near` (0.01), `far` (1000). Then either `frame` or `position` with `target`. With neither, the camera frames every node. |
| `lights` | List of `ambient`, `directional` (`direction`) or `point` (`position`, `range`) lights. When absent, a default ambient plus directional rig is used. An empty list means unlit flat colors. |
| `nodes[].shape` | `box` (`size: [w, h, d]`), `sphere` (`radius`), `cylinder` (`radius`, `height`), `torus` (`major_radius`, `minor_radius`), `plane` (`width`, `depth`), or `gltf` (`path`). |
| `nodes[].material` | `color` (CSS), `metallic`, `roughness`. |
| `nodes[].position` | Explicit translation. Cannot be combined with `place`. |
| `nodes[].rotation_deg` | Rotation in degrees about the world X, then Y, then Z axes. |
| `nodes[].scale` | A number or `[x, y, z]`, applied on top of the shape's dimensions. |
| `nodes[].place` | A relation to another node. See below. |

### Model files

A `gltf` shape names a `.glb` file or a self-contained `.gltf` file, read in its own units (glTF
uses meters).

The path is relative to the scene file's folder, or through MCP to the server's media root. An
absolute path is accepted when it names something inside that folder, however the folder is written
in it, such as through `/tmp` for `/private/tmp` on macOS. On Windows it must start on the drive or
network share of that folder, as the folder is given or as it resolves: one that reaches the folder
from another, such as through `subst` or a mapped drive, is refused without being looked up. `.`
and `..` are worked out from the text of the path, so `..` after a symlink leads back to the folder
that holds the link, not to the parent of the link's target. A relative path that climbs out of the
folder is refused from its text alone, before anything on disk is looked up for it. Every other
path that leads outside is refused in the same words whether or not anything is there.

The file must be a regular file of at most 256 MiB. Its `POSITION` values must be finite numbers,
every accessor must lie inside its `bufferView`, and only the first buffer of a GLB may leave out
its `uri`. Animations and skins are not read.

## Relations

Relations are resolved from the world-space axis-aligned bounds of the meshes, after rotation and
scale. Each node has at most one relation, and chains are resolved in dependency order.

| Relation | Result |
|---|---|
| `{"on": "table"}` | The node's bottom rests on the top of `table`'s bounds, centered on it. `offset: [dx, dz]` shifts it horizontally. |
| `{"next_to": "table", "side": "left", "gap": 0.1}` | The node stands beside `table` on the same floor level, `gap` meters away, centered along the other horizontal axis. `side` is `left` (-X), `right` (+X), `front` (+Z) or `back` (-Z). |
| `camera.frame` | `targets` (all nodes when empty), `margin` (an empty border on each side, as a fraction of the frame, `0 <= m < 0.5`), and `view` (`front`, `back`, `left`, `right`, `top` or `three_quarter`). The camera looks at the center of the targets' combined bounds along `view`. It sits at the smallest distance that keeps every bound corner inside the margin. |

Requests that cannot be resolved fail with a typed error and never fall back to a default:

| Code | Cause |
|---|---|
| `missing_id` | A relation, camera target or patch names a node that does not exist. |
| `relation_cycle` | Relations form a cycle, such as `a` on `b` and `b` next to `a`. |
| `empty_bounds` | A relation or framing target has no geometry. |
| `conflicting_placement` | A node sets both `position` and `place`. |
| `invalid_value` | A value is out of range, a color cannot be parsed, or the camera is set both ways. |
| `invalid_id` | An id is empty, duplicated or longer than 256 bytes. |
| `asset` | A glTF file cannot be read, lies outside the scene's folder or the media root, is not a regular file, or does not decode. |
| `parse` | The JSON does not match the schema. |
| `unsupported_version` | The document's `version` is not `1`. |

## Inspection

`inspect` (and every MCP tool result) reports:

- **Camera:** position, target, field of view, clip planes, and the framing request with its targets made explicit.
- **Each node:**
  - world bounds, size and center
  - screen box: the projected mesh vertices, in pixels from the top-left
  - frame coverage
  - `in_frame` (`full`, `partial` or `none`), and whether the frame edge or the near or far plane clips it
- **`out_of_frame`:** the ids that are not entirely in frame.
- **`interpenetrations`:** pairs whose bounds overlap by more than 0.1 mm on every axis. Bounds that only touch, like a cup resting on a table, are not reported. Only the first 1000 pairs, in document order, are listed; when there are more, `notes` gives the total.

Numbers are rounded: meters to 0.01 mm, pixels to 0.01 px, fractions to 1e-4. Reports therefore
compare equal across platforms. A golden report is checked in at
`crates/rasterizer/tests/fixtures/scene3d/cup_table_lamp.inspect.json`, and CI compares it on Linux,
macOS and Windows.

The report also lists these limits in its `notes`:

- Bounds are axis-aligned boxes, so rotated or concave shapes can report overlap their meshes do not have.
- Occlusion between nodes is not computed.

## Patches

`apply_patch` (MCP `scene3d_apply`) runs a list of operations on a copy of the document. The copy
replaces the document only when every operation succeeds and the result resolves. A failing
operation is named by its index, and the document stays unchanged.

| Operation | Effect |
|---|---|
| `{"op": "add", "node": {...}}` | Add a node with a new id. |
| `{"op": "remove", "id": "lamp"}` | Remove a node and drop it from the framing targets. Nodes placed against it must be re-placed in the same patch. |
| `{"op": "set", "id": "cup", "path": "material.color", "value": "#2980b9"}` | Replace one field by its dotted path, of at most 8 segments. `null` clears an optional field, such as `place`. Ids cannot be changed. |
| `{"op": "place", "id": "cup", "on": "shelf", "offset": [0.1, 0]}` | Rest a node on another. This clears its `position`. |
| `{"op": "next_to", "id": "lamp", "target": "table", "side": "right", "gap": 0.2}` | Stand a node beside another. This clears its `position`. |
| `{"op": "frame_camera", "targets": [...], "margin": 0.1, "view": "front"}` | Frame nodes. |
| `{"op": "set_camera", "position": [...], "target": [...], "fov_y_deg": 35}` | Place the camera explicitly. |

The MCP result also lists the ids that were added, moved or resized (`changed`), and those that were
removed (`removed`).

## Rendering

There are three ways to see a document. All of them use the CPU renderer.

| How | What you get |
|---|---|
| `rust-motion scene3d render scene.json -o scene.png` | one PNG at the viewport size |
| `rust-motion studio --project scene.json` | a browser page that follows the file |
| MCP tool `scene3d_render` | the picture in the tool result |

This renderer is a preview, not a finished look. It draws whole flat-shaded faces from far to near:

- A large face, such as a floor or a table top, can be painted over objects that rest on it, so they
  disappear from the picture.
- A face with a corner behind the camera, nearer than `camera.near` or farther than `camera.far`
  (1000 m by default) is left out.
- There are no shadows, surfaces that cross each other can be drawn in the wrong order, and thin
  seams show between faces.

An object missing from the picture may still be in the scene. Check positions, contact and framing
with the facts that `scene3d_inspect` and `scene3d_apply` report, not with the picture.

In Rust, `render_png(&resolved, None)` returns the PNG. `ResolvedScene::scene` is an ordinary
`Scene3D`, so you can also draw it with `render_scene3d_software`, or put it on a composition with
`Scene3DEmitter::from_scene`. Scene documents are not placed on the MCP timeline yet.

### Live preview

```bash
rust-motion studio --project scene.json
```

The studio takes a `--project` file for a scene document by what it holds, not by its name: it has at
least one of the top-level keys `viewport`, `background`, `camera`, `lights` and `nodes`, and none of
a project's, such as `composition` or `settings`. It does not start on a file that is missing or is
not a JSON object. It opens `http://localhost:1420`, and the picture changes when you save the file.
When the file cannot be drawn, even because it stopped being JSON, the page keeps the last good
picture and shows the error over it. A model file that appears or changes is drawn too. The picture is
at most 1920 pixels on its longer side.

The studio listens on `127.0.0.1` and refuses what a web page from elsewhere could send (see
[the trust model](cli.md#trust-model)), so other web pages cannot read your scene. A program can read
the same state, and [the CLI guide](cli.md#scene-mode) describes the WebSocket:

| Request | Answer |
|---|---|
| `GET /api/scene` | `{revision, error, width, height, has_frame}`; `revision` grows with every change |
| `GET /api/scene/frame.png` | the last good picture, or 404 before there is one |

[`examples/scene3d/cup-table-lamp.json`](../../examples/scene3d/cup-table-lamp.json) is a scene to
start from.

### MCP server

The server is not published on crates.io, so build it from a checkout of this repository:

```bash
cargo build --release -p rust-motion-mcp
```

It speaks MCP over standard input and output, so give your client the path of
`target/release/rust-motion-mcp` as the command. The folder it is started in is its media root: a
`gltf` path must lie inside it. `scene3d_render` takes `max_side`, from 64 to 4096 (default 1280).

## Not implemented

These parts of #249 are not implemented:

- Occlusion fractions and object-ID masks.
- Intent-level animation (`turntable`, `orbit`, `move_to`, `follow_path`).
- `align`, `distribute`, `array` and `look_at`.
- A Rhai builder.
- Mesh-level collision.
- A constraint solver.

The issue also asks to measure whether this interface needs fewer tokens and edit iterations than
the screen-space Rhai 3D functions. That comparison has not been run, so this page makes no
efficiency claim.
