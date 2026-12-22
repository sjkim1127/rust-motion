# rust-motion-rmlc

Clean-room pure-Rust lossless RGBA8 video codec and container, version 1. It is the built-in
lossless output of Rust Motion (`rust-motion render --codec lossless --output out.rmlc`).

The normative bitstream and container description is
[docs/specifications/rmlc-v1.md](../../docs/specifications/rmlc-v1.md).

## What it does

- Preserves every RGBA8 byte exactly, including alpha; no YUV conversion or chroma subsampling.
- Reversible YCoCg-R colour transform on RGB, alpha coded as its own plane.
- Per-pixel median edge prediction for intra frames; per-frame choice between intra and
  previous-frame delta prediction, whichever produces the smaller payload.
- Row-selected Rice coding (k = 0..10) with 4-bit selectors; no lookup tables or external
  compression library.
- `.rmlc` container: 32-byte little-endian header, length-prefixed frame records, IEEE CRC-32
  per decoded frame.

## Limits (v1)

- RGBA8 only, no audio track, no inter-frame motion compensation, no random-access index beyond
  skipping length-prefixed records.
- Decoder validates dimensions (max 8192 per side, 8K UHD total), frame count (max 1,000,000),
  payload length, Rice parameters, plane ranges and trailing padding before committing
  previous-frame state.
- External players do not read `.rmlc` yet. The design target is an upstream FFmpeg/libavformat
  demuxer and libavcodec decoder built from the normative spec; until then use it as a lossless
  intermediate or archive and transcode for playback.

## Verification

- `tests/roundtrip.rs`: deterministic and property-based round-trips, corruption and header
  rejection tests.
- `tests/golden.rs` + `tests/fixtures/golden_8x6.rmlc` and `tests/fixtures/golden_33x17.rmlc`:
  committed golden container bytes (the second covers odd dimensions and 24000/1001 fps); regenerate
  with `RUST_MOTION_BLESS=1 cargo test -p rust-motion-rmlc --test golden`.
- `fuzz/`: `cargo +nightly fuzz run frame` from `crates/rmlc`.
- `benches/micro.rs`: encode/decode throughput; run
  `cargo bench -p rust-motion-rmlc --bench micro`.
