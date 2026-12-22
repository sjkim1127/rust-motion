# ADR 0004: RMLC built-in lossless codec and FFmpeg upstream target

- Status: Accepted
- Date: 2026-12-16

## Context

Rust Motion can write lossless PNG stills but its video output is lossy: the built-in H.264
encoder converts RGBA frames to YUV 4:2:0 and compresses them, and the other video codecs need the
optional `ffmpeg-cli` feature. Users need a pixel-exact RGBA8 video output (alpha preserved) with
no external program, and a format that can later be read by ordinary players.

Existing options were considered: a PNG/APNG sequence (large, weak video playback), lossless
H.264 in MP4 (the built-in decoder does not support lossless, and 4:4:4 losses still apply), and
standard lossless archival codecs such as FFV1/MKV (requires a new MKV muxer and decoder, or
FFmpeg). A small self-owned codec gives complete control over the bitstream, the licence and the
dependency surface, at the cost of owning a normative specification, a reference decoder,
fuzzing and interoperability.

## Decision

Add a built-in lossless video output to the default build:

- A new pure-Rust crate `rust-motion-rmlc` implements the RMLC v1 codec and `.rmlc` container. It
  preserves RGBA8 frames exactly (alpha included) using a reversible YCoCg-R colour transform,
  median edge prediction or previous-frame delta prediction, and row-selected Rice coding. Its
  only runtime dependency is `thiserror`.
- The container is a 32-byte little-endian header plus length-prefixed frame records with IEEE
  CRC-32 per decoded frame. Frame 0 is intra; later frames choose intra or delta by smaller
  payload. There is no audio track, motion compensation or external library.
- The normative bitstream and container description lives in
  [docs/specifications/rmlc-v1.md](../specifications/rmlc-v1.md), independent of the Rust code.
- The rasterizer adds `VideoCodec::Lossless`, the CLI exposes `--codec lossless` (alias `rmlc`)
  and accepts `.rmlc` output. This path bypasses the RGBA-to-YUV conversion in the H.264 sink and
  is always served by the built-in encoder; it never routes through FFmpeg. Audio tracks are
  rejected with an error, and odd dimensions are allowed because there is no chroma subsampling.
- The reference implementation ships golden byte fixtures, property-based round-trip and
  corruption tests, a cargo-fuzz target under `crates/rmlc/fuzz`, and criterion micro-benchmarks.
- External playback is planned through upstream FFmpeg: a libavformat demuxer and libavcodec
  decoder written against the normative spec. Until such a demuxer/decoder is upstream, `.rmlc`
  is a lossless intermediate/archive format and players will not open it. The spec includes a
  non-normative FFmpeg packet mapping to make that work straightforward.

## Consequences

- The default build gains lossless video output on every platform with no FFmpeg and no new
  third-party runtime dependency.
- `.rmlc` files are not playable in VLC, mpv, browsers or other FFmpeg-based tools yet. Adding
  external playback requires a separate upstream FFmpeg contribution (spec review, clean C
  decoder or port, fuzz corpus, maintenance) or a transcode path to a standard format; this ADR
  does not claim player support.
- RMLC v1 carries no audio and uses a simple intra/delta design, so compression ratio and speed
  are modest compared with H.264/FFV1. It is intended for pixel-exact rendering intermediates,
  compositing hand-offs and archives, not for small delivery files.
- A new public file format and published crate now need versioning discipline: future bitstream
  changes require a new container version or a new spec revision, golden fixture updates, and
  compatibility tests for v1 files.
