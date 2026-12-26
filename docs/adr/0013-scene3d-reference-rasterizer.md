# ADR 0013: Scene3D is defined by a shared draw list and a CPU reference rasterizer

- Status: Accepted
- Date: 2026-12-23

## Context

`SceneNode::Scene3D` was drawn by a painter's-algorithm renderer: faces sorted by average
depth, one flat colour per face, metallic, roughness and emissive ignored, faces that crossed
the near plane dropped, and `casts_shadows` without effect. GPU backends rendered it as a
bounded CPU island, and `wgpu` later repeated the same painter-sorted faces. A native GPU
renderer needs a definition of correct output that it can be tested against, and it must reach
that output without reimplementing every scene decision.

## Decision

- `scene3d::prepare` turns a `Scene3D` and a viewport into one backend-independent draw list:
  triangulated meshes, instances, materials, lights, shadow views, batches with their culling
  state, transparent draws in back-to-front order and wireframe edges expanded to triangles.
  Every backend draws this list.
- The CPU rasterizer (`scene3d::raster`) and the shading functions (`scene3d::shading`) define
  the output. The pipeline is reverse-Z depth, the top-left fill rule on 1/256-pixel positions,
  4× MSAA with the standard sample positions, one shading per pixel at its centre, and blending
  of premultiplied sRGB-encoded RGBA8. Lighting happens in linear light without tone mapping.
- Surfaces use GGX with height-correlated Smith visibility and Schlick Fresnel. Ambient light
  is a uniform environment approximated with Karis's split sum. Blinn-Phong materials keep
  their classic form. Shadows are depth maps filtered over 3×3 texels.
- A 3D viewport clips its content to its rectangle. Under a translation with a positive scale
  its edges snap to whole pixels; under any other transform it is rendered off screen and
  resampled, which only the CPU does.
- GPU backends implement the same pass and are compared with the reference, as
  [ADR 0001](0001-cpu-reference-renderer-is-the-test-oracle.md) requires.

## Consequences

- A change to the shading model or to a raster rule changes the CPU reference, every shader and
  the affected expectations together.
- GPU-only effects (screen-space ambient occlusion, ray tracing, temporal anti-aliasing) cannot
  be added to `Scene3D` without a new decision about how they are verified.
- Textures are not loaded yet; texture paths in materials are ignored.
- Transparent surfaces are ordered by the depth of their bounding box centre, so surfaces that
  intersect each other can blend in the wrong order.
- A frame has at most 16 shadow map layers (a point light uses six); lights past that limit
  cast no shadows.
