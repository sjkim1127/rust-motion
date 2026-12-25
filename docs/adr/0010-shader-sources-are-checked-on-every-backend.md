# ADR 0010: Every backend checks shader sources

- Status: Accepted
- Date: 2026-12-25
- Pull requests: not yet opened

## Context

ADR 0008 lets the CPU rasterizer draw a placeholder for a `shader()` node. It did so without a
word, and only the GPU backend ever compiled the source. A script with a broken shader therefore
rendered and validated successfully on the default backend, and the output did not show what the
author had written.

## Decision

- Whether a shader source is accepted does not depend on the backend. Every backend checks every
  `Shader` node of a frame, visible or not, with one validator, `validate_wgsl_shader`, before
  drawing. A source that does not compile is an error. The check uses `naga` and needs no GPU.
- The validator applies the interface of the GPU backend's shader pipeline: its entry points,
  its one uniform binding and its colour target.
- A blank source is accepted, so that it keeps rendering on the CPU as before. The GPU backend
  still rejects it when it builds the pipeline.
- The CPU rasterizer keeps the placeholder of ADR 0008 and reports it as a warning, at most once
  per render. Backends hand warnings to callers through `RasterizerBackend::take_warnings`, and
  the render functions pass them to `RenderControl::with_warnings`.
- `rust-motion validate` produces the scenes of every frame the way `render` does and applies the
  same validator. It never needs a GPU.

## Consequences

- A script whose shader does not compile now fails on the CPU backend, where it used to render the
  placeholder.
- The validator must follow the shader pipeline: a change to the pipeline's bindings, entry points
  or target format changes `validate_wgsl_shader` with it. An adapter-backed test compares the two.
- `naga` is a direct dependency of the rasterizer, at the version `wgpu` uses.
- Warnings are collected on the backend, because `render_frame` has no place for them. Renders that
  run at the same time on one backend share them; a caller that needs them apart uses one backend
  for each render, as the CLI, the Python binding and `serve` do.
- A backend that draws a stand-in for any other node should report it the same way.
