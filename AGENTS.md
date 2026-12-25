# AGENTS.md

Instructions for coding agents and contributors working in this repository. Human contributors
should also read [CONTRIBUTING.md](CONTRIBUTING.md).

## Project

Rust Motion is a programmatic video and graphics engine written in Rust. Compositions are
written in Rust, Rhai, Python, TypeScript or JSON, rendered by a CPU reference rasterizer
(tiny-skia) or a GPU backend (wgpu, Metal), and encoded by built-in codecs. The long-term
roadmap is issue #193 (an agent-first graphics and geometry engine).

## Language

- Everything in the repository is written in English. This covers code, identifiers, comments,
  documentation, error messages, log and CLI output, commit messages, pull requests, issues and
  design records.
- English is the canonical version of every document. The translated READMEs
  (`README.ko.md`, `README.ja.md`, `README.zh-CN.md`) follow `README.md` and must not add or
  contradict anything in it.
- Non-English text appears only as test data, for example the CJK strings that exercise text
  shaping.
- Report progress to the maintainer in the language they ask for.

## Layout

| Path | Contents |
|---|---|
| `Cargo.toml` | Virtual workspace manifest: members, shared package metadata, dependencies, lints and profiles |
| `xtask/`, `.cargo/config.toml` | Repository automation (`cargo xtask ci`) and Cargo aliases |
| `deny.toml`, `.config/nextest.toml` | cargo-deny policy and nextest profiles |
| `crates/` | All crates; see the groups below |
| `examples/` | Example compositions (Rhai, JSON, props files, templates) |
| `schemas/` | JSON schemas for project and composition files |
| `tests/visual_golden/` | Golden frames for the bundled compositions, checked by `visual.yml` |
| `benchmarks/` | Older benchmark harnesses and results; not run in CI |
| `scripts/ci/`, `scripts/release/` | CI helpers and the release preparation script |
| `orca.yaml`, `scripts/orca/`, `scripts/orca-vm/` | Orca workspace setup and optional per-workspace environments; see [scripts/orca-vm/README.md](scripts/orca-vm/README.md) |
| `packaging/` | Homebrew formula and other packaging |
| `docs/` | `user-guide/`, `specifications/`, `architecture/`, `adr/` (decision records), `performance/` and `development/`; [docs/README.md](docs/README.md) is the index |

The crates fall into these groups:

- **Rendering:** `rasterizer` (scene graph, CPU reference and GPU backends), `renderer`
  (frame pipeline and encoding), `typeface` (built-in fonts, drawn by code), `raster`, `vector`,
  `vex`, `paths`, `shapes`, `geom`, `paint`, `algo`, `color`, `cms`, `noise` and `inpaint`.
- **Timeline:** `animation`, `composition`, `transitions`, `captions`, `charts`, `project`,
  `doc` and `plugins`.
- **Media:** `media`, `media-core`, `media-container`, `media-hwaccel`, `bitstream`, `h264enc`,
  `h264dec`, `hevc`, `rmlc`, `gif`, `apv`, `aacenc`, `mxf` and `audio-dsp`.
- **File formats:** `psd`, `cfb`, `dng`, `affinity` and `lensdb`.
- **Front ends:** `cli` (the `rust-motion` binary), `mcp`, `python`, `wasm`, `ts` and `tablet`.

## Test oracle

The CPU reference renderer (`TinySkiaBackend`) defines correct output. GPU backends are
compared with it, and codecs and file formats are checked against their own reference files.
Remotion is not an oracle. See [docs/development/ci.md](docs/development/ci.md#test-oracle).

## Verification levels

Run the levels that match the change before opening a pull request. Report each check as
passed, failed, skipped or not run, with the reason; never report a check that did not run as
passing.

| Level | Command or workflow | When |
|---|---|---|
| L0 | `cargo fmt --all -- --check` and `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` | every change |
| L0 | `python3 scripts/ci/check_doc_links.py` | changes to Markdown files or moved files |
| L1 | `cargo nextest run --locked --workspace --exclude rust-motion-python --profile ci` (or `cargo test`), plus `cargo test --locked --workspace --exclude rust-motion-python --doc` | every change |
| L1 | `cargo test --locked -p rust-motion-rasterizer --features gpu --test conformance` and `--test gpu_cpu_parity` | rendering changes |
| L2 | `cargo deny check licenses bans sources` and `cargo audit` (`security.yml`) | dependency changes |
| L2 | `cargo semver-checks check-release -p <crate>` | public API changes; enforced by `release.yml` before publishing |
| L3 | `cargo bench -p <crate> --bench micro`, and the `gpu_profile` A/B in `benchmark.yml` | performance changes |
| L4 | `extended.yml`: coverage and fuzzing (`cargo +nightly fuzz run <target>` in `crates/<crate>`) | weekly; run the matching part locally when changing a parser |
| L5 | `e2e.yml`, `visual.yml` and the release gates in `release.yml` | every PR in CI; releases |

CI runs L0, L1, the dependency checks and a smoke run of every micro-benchmark on each pull
request; see [docs/development/ci.md](docs/development/ci.md).

`cargo xtask ci` runs L0, L1, `cargo deny` and the micro-benchmark smoke run locally, with the same
flags as CI, and prints a passed/failed/skipped/not-run summary. `cargo xtask ci --quick` runs L0
only. `cargo bench-smoke` runs only the micro-benchmark smoke run. Tests run through nextest use
`.config/nextest.toml`.

## Rules

- Do not rewrite working code without a reason. Prefer small, verified changes.
- Every fixed bug gets a regression test that fails without the fix.
- Do not claim a performance improvement without a reproducible measurement. State the
  benchmark, the inputs, the machine, the before and after numbers, and the spread between runs.
  Hosted CI runners have no GPU, so GPU numbers must come from a hardware adapter.
- New or changed `unsafe` code needs a `// SAFETY:` comment that says why it is sound, and a test that
  exercises it. Prefer `bytemuck` over pointer casts for GPU buffers.
- Tests and benchmarks use fixed seeds and pinned inputs. Correctness must not depend on wall
  clock time or thread scheduling.
- Fixtures that are regenerated from our own implementation are rewritten with
  `RUST_MOTION_BLESS=1`, for example
  `RUST_MOTION_BLESS=1 cargo test -p rust-motion-animation --test spring_fixtures`. Explain every
  regenerated fixture in the pull request.
- Update `CHANGELOG.md` under `## Unreleased` for every user-visible change.
- Record a decision that constrains future work (a new oracle, dependency policy, public format)
  as a new ADR in `docs/adr/`.
- Commit messages use the form `type(scope): summary`, for example
  `fix(captions): ...`, `perf(gpu): ...`, `ci: ...` or `chore(release): ...`.
- Pull requests follow [the template](.github/PULL_REQUEST_TEMPLATE.md): Summary, Changes, Test
  plan and Notes.

## Adding a crate

1. Create `crates/<name>` with a `Cargo.toml` that inherits `version`, `edition`, `license` and
   `repository` from the workspace and sets `[lints] workspace = true`.
2. Add it to `members` in the root `Cargo.toml`, and declare shared dependencies in
   `[workspace.dependencies]` and use them with `{ workspace = true }`.
3. Add `benches/micro.rs` (criterion, `harness = false`) for its hot paths, and put shared test
   helpers in `tests/common/mod.rs`.
4. If it is published, add it to `.github/release-crates.txt` after the crates it depends on
   (crates are published in that order); see [docs/development/releasing.md](docs/development/releasing.md).
