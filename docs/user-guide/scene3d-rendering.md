# 3D scene rendering

A `Scene3D` is a camera, lights, a background and a tree of nodes. It is drawn into a rectangle
of the 2D timeline: the `SceneNode::Scene3D` node, `Scene3DEmitter` in compositions, or
`scene3d::render_scene3d_software` on a `tiny-skia` pixmap. This page describes what the CPU
reference renderer draws. To describe a scene by relations between objects instead of by
coordinates, see [3D scene documents](scene3d-documents.md).

The `wgpu` and Metal backends draw viewports from the same data and are compared with this
renderer by tests; [Backends](../architecture/backends.md) lists what still runs on the CPU.

The renderer rasterizes triangles with a depth buffer and 4× multisampling, and shades once
per pixel and triangle. The same scene gives the same bytes on every run, whatever the number of
threads.

## The viewport

A 3D viewport draws only inside its rectangle `[x, y, w, h]`: geometry and the background are
clipped to it. Under a translation and a positive scale the edges snap to whole pixels, and a
viewport with a side over 1,048,576 pixels draws nothing. Under a rotation, skew or flip the
viewport is drawn off screen and resampled onto the canvas. An off-screen image with more pixels
than a square twice the canvas's longer side is drawn at a lower resolution.

`Scene3DBackground::Solid` fills the rectangle. `Transparent`, the default, leaves what is
below visible. `Skybox` textures are not loaded and also leave it transparent.

## Camera

| Field | Meaning |
|---|---|
| `position`, `target`, `up` | Where the camera is, what it looks at, and which way is up. |
| `fov_y_deg` | Vertical field of view of the perspective camera, 1° to 179° (default 45°). |
| `is_orthographic`, `ortho_scale` | Parallel projection; `ortho_scale` is half the height of the view, in world units. |
| `near_clip`, `far_clip` | Depth range (defaults 0.1 and 10,000). The near plane is at least 0.001. An infinite far plane reaches as far as depth values do in perspective and means 10,000 for an orthographic camera. |

The aspect ratio is that of the viewport. Depth of field (`dof`) is ignored.

## Geometry

Segment counts of planes, spheres, cylinders and tori are clamped to what closes the shape and
to at most 1024 in each direction. Faces of a custom `Mesh3D` are convex polygons wound
counter-clockwise seen from the front; a concave face draws wrongly. Normals are smoothed across
faces that meet at 40° or less, and faces without area are dropped. Around a vertex shared by more
than 64 faces, faces with nearly the same direction are smoothed together, so the limit is exact
only to about 1° there.

`Geometry3D::ExtrudedPath` fills SVG path data with the nonzero rule, holes included, and extrudes
it along z from `-depth / 2` to `depth / 2`, centred on the origin and the same way up as on screen;
one SVG unit is one world unit. `bevel_radius` rounds the cap edges in `bevel_segments` steps (at
most 32), and either being 0 leaves them sharp. Invalid path data, a depth that is not positive or a
path without any area draws nothing.

`Geometry3D::GltfAsset` is not loaded and draws a 100-unit cube. Decode the file with
`scene3d::document::gltf_mesh_from_bytes` and use `Geometry3D::Mesh` instead.

## Materials

Texture fields of every material are ignored: no image files are loaded.

| Material | Appearance | Lit | Casts shadows |
|---|---|---|---|
| `Pbr` | Metallic-roughness: `base_color`, `metallic`, `roughness` (at least 0.045) and `emissive_color` × `emissive_intensity`. | Yes | Yes |
| `MatCap` | A matte surface of its `tint`; the MatCap image is not loaded. | Yes | Yes |
| `Unlit` | Its `color` as given. | No | No, and it receives none |
| `BlinnPhong` | The `ambient`, `diffuse`, `specular` and `shininess` terms on white, or on the instance colour. With `accepts_lights: false`, flat colour. | By `accepts_lights` | By `casts_shadows` |
| `Wireframe` | Every polygon edge as a line `line_width` pixels wide, in its `color`. | No | No |

Back faces are culled. Only `Pbr` has `double_sided`, which draws them with a flipped normal.
Mirroring a node with a negative scale keeps its front faces in front.

`alpha_cutoff` makes a `Pbr` surface either opaque (alpha at or above the cutoff) or absent.
An instance's `color_override` replaces the base colour, tint or line colour.

Wireframe lines are hidden behind opaque surfaces and show on the surface they lie on. On a
silhouette edge the surface covers the inner half of the line.

## Lights

Colours are lit in linear light and written in sRGB, clamped to white: there is no tone mapping.
A light of intensity 1 facing a white matte surface gives the surface about its own colour. A
scene without lights shows lit materials in their base colour.

| Light | Fields besides `color` and `intensity` |
|---|---|
| `Ambient` | None. Light from every direction; PBR surfaces also get an approximate environment reflection. |
| `Directional` | `direction`, the way the light travels. |
| `Point` | `position`, `range`, `decay`. |
| `Spot` | `position`, `direction`, `range`, `decay`, and the half-angles `inner_cone_angle_deg` and `outer_cone_angle_deg`. |

Point and spot light falls off as `(1 - distance / range)^decay` and ends at `range`, in world
units. It is not the inverse-square law, so intensity does not depend on the scale of the scene.

## Shadows

Set `casts_shadows` on a directional, point or spot light. Ambient light casts none, and neither
do translucent, unlit or wireframe surfaces. Translucent surfaces still receive shadows.

The limits of the shadow maps:

- A frame has at most 16 shadow views. A point light takes six and the others one; lights that
  no longer fit, in the order of `lights`, cast no shadow.
- A map is 2048 × 2048 texels when only directional lights cast shadows and take at most four
  views, and 1024 × 1024 otherwise. Edges are filtered over 3 × 3 texels.
- A directional map covers the box around all lit and shadow-casting geometry. One texel is
  the diagonal of that box divided by the map size, so a floor far larger than the scene makes
  every shadow coarse, and details smaller than a texel cast no shadow.
- A spot shadow covers at most a 170° cone. Outside it, the light is not shadowed.
- Geometry within 0.01 units of a point or spot light casts no shadow from it.
- A surface lit at a grazing angle can show faint self-shadowing (shadow acne).
- A shadow-casting light inside a closed opaque object is blocked by it. Draw a visible light
  bulb with an unlit material.

## Transparency

A surface is translucent when its colour's alpha is below 1. Opaque surfaces are drawn first.
Translucent instances follow from the farthest to the nearest, by the depth of the centre of
their bounding box, and a double-sided one draws its back faces before its front faces.
Translucent wireframes come last. Translucent surfaces do not hide each other in the depth
buffer.

The order is per instance, not per pixel: translucent objects that intersect or enclose each
other, and concave translucent meshes, can blend in the wrong order.

## Not drawn

Textures and skyboxes, depth of field, the `audio_modulation` of instancing and the
`clear_depth` flag have no effect.
