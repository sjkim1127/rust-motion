# Contributing

Thank you for helping with Rust Motion. This file covers the development setup and the checks a
pull request has to pass. [AGENTS.md](AGENTS.md) has the repository layout and the project
rules, and applies to people as well as coding agents.

## Setup

- Rust: the toolchain is pinned in `rust-toolchain.toml`, and `rustup` installs it on first use.
- Linux needs `libssl-dev` (or your distribution's OpenSSL headers).
- Optional tools:
  - `cargo-nextest`, a faster test runner;
  - `cargo-deny` and `cargo-audit`, for dependency checks;
  - (No FFmpeg needed; the optional `ffmpeg-cli` backend has been removed.)
  - Node.js 22+, for the optional Remotion compatibility bridge tests (`crates/cli/tests/remotion_bridge.test.mjs`).

```bash
cargo build -p rust-motion-cli
cargo run -p rust-motion-cli -- --help
```

[docs/user-guide/quickstart.md](docs/user-guide/quickstart.md) walks through a first render.

## Before opening a pull request

Run the pull-request checks with:

```bash
cargo xtask ci           # rustfmt, clippy, tests, doctests, cargo deny, micro-benchmark smoke
cargo xtask ci --quick   # rustfmt and clippy only
```

It uses the same flags as CI and prints a summary of what passed, failed, was skipped (for
example when cargo-deny is not installed) or did not run. The individual commands are listed in
[AGENTS.md](AGENTS.md#verification-levels).

Depending on the change, also run:

- **Rendering:** the conformance suite and the CPU/GPU parity tests:
  `cargo test -p rust-motion-rasterizer --features gpu --test conformance --test gpu_cpu_parity`.
- **Dependencies:** `cargo deny check licenses bans sources` and `cargo audit`.
- **Performance:** the crate's micro-benchmarks before and after the change:
  `cargo bench -p <crate> --bench micro -- --save-baseline base` on the base commit, then
  `-- --baseline base` on yours. Include the numbers and the machine in the pull request.

[docs/development/ci.md](docs/development/ci.md) lists everything CI runs.

## Pull requests

- Keep each pull request to one coherent change, and fill in the template's Summary, Changes,
  Test plan and Notes.
- Add a regression test for every bug fix. It must fail without the fix.
- Add an entry under `## Unreleased` in `CHANGELOG.md` for user-visible changes.
- Write commit messages as `type(scope): summary`, for example `fix(captions): ...` or
  `perf(gpu): ...`.
- Write everything in English: code, comments, docs and messages.

## License

By contributing you agree that your contributions are licensed under the project's license,
MIT OR Apache-2.0, unless a crate states otherwise in its `Cargo.toml`.
