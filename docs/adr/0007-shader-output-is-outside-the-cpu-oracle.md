# ADR 0007: Custom shader output is outside the CPU oracle

- Status: Accepted
- Date: 2026-12-24
- Pull requests: not yet numbered

## Context

A `Shader` node carries WGSL source. The GPU backend runs it, but the CPU reference renderer
cannot: it draws a fixed placeholder gradient in its place. ADR 0001 makes the CPU reference the
oracle for every backend, and by that rule a shader inside a layer, group or track matte was
rendered on the CPU, which showed the placeholder instead of the shader the author wrote.

## Decision

The output of a shader's source is defined by the GPU backend that runs it, not by the CPU
reference.

- The `wgpu` backend runs a `Shader` wherever it appears in a scene, and never replaces it with
  the CPU placeholder to satisfy a comparison.
- Differential tests do not compare shader output with the CPU reference. Where the CPU is needed
  as an oracle for how a shader is placed, faded, blended or masked, the test uses a shader of one
  colour and draws a rectangle of that colour on the CPU.
- Everything around a shader still follows ADR 0001.

## Consequences

- A scene with a `Shader` looks different on `--backend native` and `--backend gpu`. This was
  already true for a shader at the top of a scene.
- Shader source that does not compile is an error on the GPU backend.
- Running shader source on the CPU would need a WGSL interpreter or compiler. A later record can
  supersede this one if the project adds one.
