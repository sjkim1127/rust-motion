# CI

## Test oracle

The CPU reference renderer, `TinySkiaBackend`, defines what a frame should look like. Every other
check is relative to it:

- **The reference itself** is pinned by committed golden frames (`tests/visual_golden`, checked
  by `visual.yml`) and by golden cases with hand-computed pixels in the conformance suite
  (`crates/rasterizer/tests/conformance`).
- **Other backends** are compared with it on the same fixtures: WGPU (lavapipe on Linux, WARP on
  Windows, Metal on macOS) and the Metal executor in the conformance suite, plus the CPU/GPU
  parity and differential tests. A fixture declares whether WGPU must render it on the GPU;
  falling back to the CPU when it should not, or rendering on the GPU when it is declared
  CPU-only, fails the suite.
- **Codecs and file formats** are checked against their own reference implementations or
  reference files in their crates' tests (for example the HEVC and PSD crates).

Remotion is not an oracle. The Remotion-style TypeScript API is a front end, tested on its own
behaviour, and the Remotion comparison scripts under `benchmarks/` are not run in CI.

## Workflows

| Workflow | When | What |
|---|---|---|
| `ci.yml` | PRs, `main` | fmt and clippy, workspace tests on Linux, macOS and Windows, the optional FFmpeg backend, GPU backends against the CPU reference (`GPU backend (...)`, with conformance reports and a benchmark smoke run as artifacts), the TypeScript SDK and WebAssembly |
| `visual.yml` | PRs, `main` | renders the bundled compositions and compares them with the committed golden frames |
| `e2e.yml` | PRs, `main`, tags | the CLI as a subprocess, including a rendered MP4 |
| `benchmark.yml` | manual, `bench/**` branches | `gpu_profile` A/B of the branch against a base commit; see below |
| `release.yml`, `pypi.yml` | `v*` tags, manual dry runs | gated on the CI checks of the tagged commit; see [Releasing](RELEASING.md) |
| `security.yml` | dependency changes, daily | `cargo audit` |
| `toolchain-canary.yml` | weekly | clippy on the newest stable Rust |

## Benchmarks

`benchmark.yml` builds the `gpu_profile` example at the branch and at a base commit (default
`origin/main`), runs both on one runner in alternating rounds, and writes a table of warm FPS for
the CPU reference and the GPU path with the change and round-to-round spread
(`scripts/ci/bench_compare.py`). The raw artifacts are uploaded.

Hosted runners have no GPU: the GPU column runs on lavapipe and measures CPU time. For GPU
claims, run `gpu_profile` on a hardware adapter and compare the two commits the same way:

```bash
python3 scripts/ci/bench_compare.py --base base-*.json --head head-*.json
```

Quote a speedup only with the artifacts that back it, and against the CPU reference or the
previous commit, not against another machine.
