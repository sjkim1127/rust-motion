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

## Running the checks locally

`cargo xtask ci` runs the checks of the `Code Quality` and `Test` jobs with the same flags: rustfmt,
clippy, the workspace tests (through nextest with `.config/nextest.toml`'s `ci` profile when
nextest is installed), doctests, `cargo deny` and the micro-benchmark smoke run. It does not run
the GPU, visual, E2E, TypeScript or WebAssembly jobs.

## Workflows

| Workflow | When | What |
|---|---|---|
| `ci.yml` | PRs, `main` | fmt and clippy, workspace tests on Linux, macOS and Windows, the optional FFmpeg backend, GPU backends against the CPU reference (`GPU backend (...)`, with conformance reports and a benchmark smoke run as artifacts), the TypeScript SDK and WebAssembly |
| `visual.yml` | PRs, `main` | renders 9 frames of the bundled compositions with the release CLI and compares them with the committed golden frames (`tests/compare_visual_golden.py`); the frames are uploaded only when the check fails |
| `e2e.yml` | PRs, `main`, tags | the CLI as a subprocess, including a rendered MP4 |
| `benchmark.yml` | manual, `bench/**` branches | `gpu_profile` A/B of the branch against a base commit; see below |
| `release.yml`, `pypi.yml` | `v*` tags, manual dry runs | gated on the CI checks of the tagged commit and, before publishing crates, on `cargo semver-checks` against crates.io; see [Releasing](RELEASING.md) |
| `security.yml` | dependency changes, daily | `cargo audit` for advisories, and `cargo deny` for licences, banned crates and sources (`deny.toml`) |
| `extended.yml` | weekly, manual, PRs that change it or a fuzz target | test coverage (`cargo llvm-cov`, a per-crate table in the run summary and an lcov artifact), Miri on the C ABI of the TypeScript bindings, and every `crates/*/fuzz` target from the crate's fixtures |
| `toolchain-canary.yml` | weekly | clippy on the newest stable Rust |

## Benchmarks

### Micro-benchmarks

Every crate except `rust-motion-python` has a criterion suite in `benches/micro.rs`. Each suite
has one group, named after the crate, that times that crate's hot paths on fixed, seeded,
in-memory inputs. The python crate is a `cdylib` only, so a benchmark has nothing to link
against; the crates it wraps cover it. The rasterizer also keeps `render_bench` for whole frames.

```bash
cargo bench -p rust-motion-color --bench micro                  # one crate
cargo bench -p rust-motion-psd --bench micro -- rle_decode      # filter by name
cargo bench -p rust-motion-affinity --features synth --bench micro
```

Criterion stores results in `target/criterion` and compares each run with the previous one on
the same machine. To compare two commits, run the suite at the base commit with
`-- --save-baseline base`, then at the change with `-- --baseline base`.

CI only checks that the suites still build and run: the `Micro-benchmark smoke` step of
`Test (ubuntu-latest)` runs every benchmark once in a debug build, without timing. Hosted runners
are too noisy for timing.

### GPU A/B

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
