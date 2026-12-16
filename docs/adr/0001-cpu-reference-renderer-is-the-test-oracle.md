# ADR 0001: The CPU reference renderer is the test oracle

- Status: Accepted
- Date: 2026-12-15
- Pull requests: #277, #278

## Context

Rust Motion started as a Remotion-compatible renderer, and CI compared its output and its timing
with Remotion. As the project grew its own scene model, GPU backend and codecs, those
comparisons stopped answering the questions that matter: whether a frame is correct, and whether
a change made a backend faster or slower. Remotion needs Node.js and Chromium in CI, renders
through a browser whose output differs from ours by design, and its spring samples pinned our
animation to another implementation instead of to our own documented behaviour.

## Decision

The CPU reference renderer, `TinySkiaBackend`, defines what a frame should look like.

- The reference itself is pinned by committed golden frames (`tests/visual_golden`) and by
  conformance cases with hand-computed pixels.
- Every other backend (WGPU on Metal, Vulkan and DirectX, and the Metal executor) is compared
  with the reference on the same fixtures, with per-operation tolerances.
- Codecs and file formats are checked against their own reference implementations or reference
  files.
- Animation tests compare against fixtures frozen from our own output.
- Performance is measured as an A/B between two commits of this repository on one machine.

Remotion is not an oracle. The Remotion-style TypeScript API remains a front end, tested on its
own behaviour.

## Consequences

- CI no longer installs Node.js or Chromium for rendering checks, and no Remotion comparison
  runs in CI. The comparison scripts under `benchmarks/` remain for manual use.
- A bug in the reference renderer is a bug everywhere: it is fixed in the reference first, and
  the golden frames are regenerated in the same change.
- Speed claims compare commits or backends of this repository on the same machine, not this
  project with another one. See [Benchmarks](../performance/benchmarks.md).
- See [CI](../development/ci.md#test-oracle) for how the checks are run.
