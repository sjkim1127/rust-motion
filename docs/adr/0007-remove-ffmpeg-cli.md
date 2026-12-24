# ADR 0007: Remove the optional `ffmpeg-cli` backend

- Status: Accepted
- Date: 2026-12-24
- Supersedes: [ADR 0002](0002-built-in-codecs-ffmpeg-optional.md)

## Context

[ADR 0002](0002-built-in-codecs-ffmpeg-optional.md) kept FFmpeg and FFprobe behind an optional
`ffmpeg-cli` Cargo feature so builds that explicitly enabled it could export VP9, AV1, ProRes,
and GIF or probe/decode containers outside ISO-BMFF (MP4/MOV).

In practice, maintaining the subprocess backend duplicated encoding, probing, sandboxing, and
CI test paths across ten crates and kept an external-process parser boundary alive in the codebase.
The built-in codecs now cover the default workflows: pure-Rust H.264/MP4, pure-Rust AAC-LC,
built-in RMLC lossless (`.rmlc`), pure-Rust H.264/HEVC decoders, and Apple VideoToolbox /
AudioToolbox hardware acceleration on macOS.

## Decision

Remove the `ffmpeg-cli` Cargo feature, all FFmpeg/FFprobe subprocess code paths, the
`.github/actions/install-ffmpeg` action, and the `ffmpeg_cli` CI job across the workspace.

- `EncoderBackend::Ffmpeg` and `EncoderArg::Ffmpeg` remain in the public enums for source/CLI
  compatibility, but selecting them returns a clear error instead of spawning an external process.
- `DoctorReport::ffmpeg_cli` remains in the JSON schema and always reports `false`.
- Formats without a built-in encoder or decoder (VP9, AV1, ProRes, GIF video output, and non-MP4
  containers such as WebM/MKV/AVI) return an explicit error naming the limitation.

## Consequences

- Rust Motion has zero runtime FFmpeg/FFprobe subprocess code paths anywhere in the workspace.
- Exporting VP9, AV1, ProRes, or GIF video, encoding H.265 outside macOS VideoToolbox, and
  probing/decoding non-MP4/MOV video containers are no longer supported by `rust-motion`.
- The `render_bench` Remotion comparison and `benchmarks/docker/Dockerfile.rust-motion` no longer
  build with `--features ffmpeg-cli`.
- Future codec support (e.g., VP9, AV1, ProRes, GIF) must be implemented natively or through
  platform APIs rather than by shelling out to FFmpeg.
