# 0009. The repository has no FFmpeg code, patch or tooling

- Status: Accepted
- Supersedes: the FFmpeg upstream target of [0004](0004-rmlc-built-in-lossless-codec.md)
- Completes: [0007](0007-remove-ffmpeg-cli.md)

## Context

[0007](0007-remove-ffmpeg-cli.md) removed the `ffmpeg-cli` feature and every subprocess the
product started. What was left still named or needed FFmpeg: compatibility stubs in the public API
and CLI, a libavformat/libavcodec patch for RMLC under `contrib/`, a fixture generator, a showcase
script, and benchmark scripts that used FFmpeg to decode and compare output.

## Decision

- Media support is what Rust Motion implements itself, plus platform APIs.
- The compatibility stubs are removed: `EncoderBackend::Ffmpeg`, `--encoder ffmpeg`, the
  `render_to_ffmpeg_pipe*` aliases, the `ffmpeg_cli`, `ffmpeg` and `ffprobe` fields of the doctor
  report and the ffprobe error variants of `MediaMetadataError`.
- The RMLC patch for FFmpeg is removed. RMLC is specified in
  [RMLC v1](../specifications/rmlc-v1.md); no upstream integration is planned.
- No build, test, benchmark or release step runs FFmpeg.
- Reference data that was once produced with FFmpeg stays. It is an independent oracle, it is
  committed, and how it was made is written next to it.
- Errors about something the built-in codecs do not cover carry
  `rust_motion_rasterizer::NOT_BUILT_IN`; the CLI maps them to exit code 3 as before.

## Consequences

- The removals break the 1.x API, CLI and JSON surfaces, so they ship in the next major version.
- VP9, AV1, ProRes, GIF video output, WebM/MKV containers and H.265 output outside macOS stay
  unavailable until they are implemented here.
- `scripts/make-showcase.sh` renders the MP4 only; the committed GIF cannot be regenerated until
  Rust Motion writes GIF itself.
- The WebCodecs contract smoke test needs its input files supplied by whoever runs it.
- The comparisons with Remotion that decoded video with FFmpeg are gone, together with the figures
  they produced. A new comparison needs a way to decode and score frames without FFmpeg.
- [0003](0003-remotion-compatibility-by-delegation.md) is unchanged: the optional Remotion bridge
  runs the user's own Remotion installation, which carries its own FFmpeg.
