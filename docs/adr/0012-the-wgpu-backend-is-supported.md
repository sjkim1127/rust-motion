# ADR 0012: The `wgpu` GPU backend is supported

- Status: Accepted
- Date: 2026-12-26
- Pull requests: #344

## Context

The GPU backend was marked experimental. A GPU error could abort the process, and the stability
policy promised nothing for it, although the release binaries and the Python wheels already
included it. Errors now fail the render or fall back to the CPU (#344), and CI compares the
backend with the CPU reference on lavapipe, WARP and Metal.

## Decision

- `--backend gpu`, `--strict-gpu` and `WgpuBackend` as a `RasterizerBackend` are stable under the
  2.x policy, and the `gpu` feature is on by default in `rust-motion-cli`.
- The CPU rasterizer stays the reference and the default backend. GPU output matches it within
  the conformance tolerances, not byte for byte.
- Public items whose signatures name `wgpu` types follow the `wgpu` version and can change in a
  minor release. A `wgpu` upgrade therefore does not wait for a new major version.
- The native `metal` backend stays experimental.

## Consequences

- Removing or changing the stable GPU surface needs a major release.
- Builds of the CLI from source compile `wgpu` unless default features are turned off.
- AMD and Intel GPUs are not verified on hardware. The documentation says so until they are.
