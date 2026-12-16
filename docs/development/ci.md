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

Remotion is not an oracle. The optional Remotion compatibility bridge is tested with fake
`@remotion/*` packages in the `Remotion Bridge` job, and the Remotion comparison scripts under
`benchmarks/` are not run in CI.

## Running the checks locally

`cargo xtask ci` runs the checks of the `Code Quality` and `Test` jobs with the same flags: rustfmt,
clippy, the workspace tests (through nextest with `.config/nextest.toml`'s `ci` profile when
nextest is installed), doctests, `cargo deny` and the micro-benchmark smoke run. It does not run
the GPU, visual, E2E, Remotion Bridge or WebAssembly jobs.

## Workflows

| Workflow | When | What |
|---|---|---|
| `ci.yml` | PRs, `main` | fmt and clippy, tests of the CI scripts and a check of relative links in Markdown files (`scripts/ci/check_doc_links.py`), workspace tests on Linux, macOS and Windows, the optional FFmpeg backend, GPU backends against the CPU reference (`GPU backend (...)`, with conformance reports and a benchmark smoke run as artifacts), the Remotion compatibility bridge tests and WebAssembly |
| `visual.yml` | PRs, `main` | renders 9 frames of the bundled compositions with the release CLI and compares them with the committed golden frames (`tests/compare_visual_golden.py`); the frames are uploaded only when the check fails |
| `e2e.yml` | PRs, `main`, tags | the CLI as a subprocess, including a rendered MP4 |
| `benchmark.yml` | manual, `bench/**` branches | `gpu_profile` A/B of the branch against a base commit; see below |
| `release.yml`, `pypi.yml` | `v*` tags, manual dry runs | gated on the CI checks of the tagged commit and, before publishing crates, on `cargo semver-checks` against crates.io; see [Releasing](releasing.md) |
| `security.yml` | dependency changes, daily | `cargo audit` for advisories, and `cargo deny` for licences, banned crates and sources (`deny.toml`) |
| `extended.yml` | weekly, manual, PRs that change it or a fuzz target | test coverage (`cargo llvm-cov`, a per-crate table in the run summary and an lcov artifact) and every `crates/*/fuzz` target from the crate's fixtures |
| `toolchain-canary.yml` | weekly | clippy on the newest stable Rust |

## Benchmarks

CI only checks that the benchmarks build and run: the `Micro-benchmark smoke` step of
`Test (ubuntu-latest)` runs every micro-benchmark once without timing, and the GPU backend jobs
run a short `gpu_profile` pass. How to measure and compare performance is described in
[Benchmarks](../performance/benchmarks.md).
