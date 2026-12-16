# rust-motion-hevc

Clean-room, pure-Rust (no `unsafe`) H.265 / HEVC decoder, implemented from the public ITU-T
Rec. H.265 (ISO/IEC 23008-2) specification. It depends only on `rust-motion-bitstream`,
`thiserror`, and optionally `rayon` (default feature `threads`), and builds for
`wasm32-unknown-unknown`.

All syntax tables (the CABAC `initValue` tables arranged per `initType` following Table 9-4, default
scaling lists, `intraPredAngle` / `invAngle`, the chroma QP table, the deblocking beta'/tC' table,
the luma / chroma interpolation filter taps and the 32x32 DCT matrix) were extracted from the
specification text by a script that reads only the text of the ITU-T PDF (the script is not part
of this repository); the output is `src/spec_tables.rs`. Scan orders are
derived by the algorithms of 6.5.3-6.5.5. No code was taken or ported from FFmpeg, libde265, x265 or
the HM reference software; ffmpeg is only used as an external test oracle and libx265 only to
encode test clips.

## Status

| Area | Status |
|---|---|
| NAL / Annex-B / `hvcC` length-prefixed input | done |
| VPS, SPS (VUI, HRD skipped, scaling lists, st/lt RPS, PCM), PPS (tiles, WPP, deblocking control, scaling lists, list modification) | done |
| Slice segment header (all fields: st/lt RPS, list modification, pred weight table, entry points, header extension) | done |
| POC, RPS marking, missing-reference generation, RefPicList construction, DPB output / bumping (C.5.2) | done |
| CABAC: all Main / Main 10 syntax elements, WPP context sync, dependent slice context restore, tiles | done |
| Coding quadtree, CU (skip / intra / inter, AMP, PCM, transquant bypass), PU, transform tree | done |
| Intra: 35 modes, reference substitution, [1 2 1] filtering, strong intra smoothing, constrained intra | done |
| Inter: merge (spatial, temporal, combined bi-pred, zero), AMVP, TMVP, 8-tap / 4-tap interpolation, default and explicit weighted prediction | done |
| Scaling (flat and scaling lists), DCT 4..32, DST 4x4, transform skip, sign data hiding | done |
| Deblocking (bS, slice / tile boundary rules, PCM / bypass exemption), SAO (band / edge, boundary rules) | done |
| Frame-level multithreading (CTB-row granularity dependencies) | done |
| Draft mode (non-reference pictures skip deblocking / SAO; reduced-resolution playback only) | done |
| Tiles / WPP | parsed and decoded sequentially within a picture (parallelism is across pictures) |
| 4:2:2 / 4:4:4 / monochrome, range-extension tools (RExt), 12-bit+ with extended precision | not yet (`Error::Unsupported`) |
| SCC, multilayer (SHVC / MV-HEVC), 3D extensions | not supported (layers > 0 are ignored) |

## API

```rust
use rust_motion_hevc::{Decoder, Plane};

let mut dec = Decoder::new(); // or Decoder::with_threads(n), Decoder::from_hvcc(&hvcc)?
for (pts, access_unit) in access_units {
    for pic in dec.decode(access_unit, pts)? {
        // pic.width / pic.height (cropped), pic.bit_depth,
        // pic.y / pic.u / pic.v: Plane::U8(Vec<u8>) for 8-bit, Plane::U16(Vec<u16>) above,
        // pic.y_stride / pic.uv_stride, pic.pts, pic.poc, pic.key (IRAP), pic.color (VUI), pic.sar
    }
}
for pic in dec.flush() { /* ... */ }
if let Some(err) = dec.take_error() { /* error reported by a decoding thread */ }
// dec.set_draft(true): draft mode (playback at reduced resolution only)
```

`decode` expects whole access units (a buffer with several complete access units — e.g. an entire
Annex-B file — also works). RASL pictures following a CRA that starts the stream are skipped, as
ffmpeg does. `Decoder::stats()` returns counters of what was decoded (slice types, IDR/CRA, tiles,
WPP, weighted prediction, TMVP, SAO, block kinds...).

### Architecture

The calling thread parses parameter sets and slice headers and does POC / RPS / DPB bookkeeping;
the CTU layer of each picture runs as a job (rayon pool). A job reconstructs into private planes,
deblocks CTB row r once row r+1 is decoded, applies SAO to row r once row r+1 is deblocked, and
publishes final rows (samples + 16x16 compressed motion for TMVP) into the shared `Frame`
(`OnceLock` per CTB row). Motion compensation of later pictures blocks per row on exactly the
reference rows it reads. Samples are stored as `u8` for 8-bit pictures (half the memory traffic in
prediction reads, in-loop filters and output) and as `u16` above 8 bits: the slice decoder and the
filters are generic over the sample type (`picture::Sample`), monomorphised once per type.

Draft mode (`Decoder::set_draft(true)`, meant for playback at reduced resolution): sub-layer
non-reference pictures (TRAIL_N, RASL_N, ...) of the highest temporal sub-layer — no later picture
predicts from them, and TMVP reads only reference pictures — skip deblocking and SAO and are
flagged `Picture::draft`; every other picture is unchanged. libx265's non-reference B pictures are
such pictures.

Modules: `params` (VPS/SPS/PPS/tile layout), `slice` (NAL + slice header), `dpb` (POC, RPS, lists,
bumping), `cabac`, `slicedec` (CTU syntax + reconstruction), `mvpred` (merge / AMVP / TMVP),
`intra`, `inter`, `transform`, `filter` (deblocking, SAO, row publication).

## Tests

`cargo test -p rust-motion-hevc` runs the unit tests, the synthetic streams and the fuzz
regressions; it needs no ffmpeg. With the test-only `ffmpeg-cli` feature (ffmpeg on `PATH`) the
synthetic streams are also compared with ffmpeg's output; CI's optional FFmpeg job enables it.

- Unit tests: CABAC engine round trip against an encoder model and context initialisation, scan
  orders, DCT matrix properties, QpC, intra predictors, transform DC / bounded-region shortcuts,
  MV scaling, interpolation and weighted prediction against the specification formulas.
- Synthetic streams (`src/synth_tests.rs`): a small CABAC encoder writes streams with what libx265
  never produces — tiles (uniform and explicit spacing, loop filter across tiles on / off), PCM
  (with and without in-loop filtering), multiple slices, dependent slice segments (starting inside
  and at the start of a tile), long-term reference pictures, reference list modification. Expected
  output is known exactly where filters leave PCM samples alone.
- `tests/fuzz_regressions.rs`: inputs the fuzz targets found (`tests/fuzz_regressions/`) must be
  rejected or decoded without panicking.
- `fuzz/`: `cargo-fuzz` targets `annexb` (an Annex-B stream), `hvcc` (an `hvcC` record plus
  length-prefixed samples) and `params` (the VPS / SPS / PPS parsers); run
  `cargo +nightly fuzz run <target>` from `crates/hevc`.

## Performance

No intrinsics: the hot loops are written to auto-vectorise. The inverse transform sums contiguous
basis rows scaled by the non-zero coefficients only, with the block size a compile-time constant
so the loops vectorise (exact integer sums, so bit-exact; the `transform` unit tests check it
against the direct matrix product). Motion compensation reuses its reference windows between
blocks and filters taps outer / outputs inner; SAO runs in fixed-width lanes; runs of bypass bins
(signs, Rice suffixes, SAO / intra fields) decode with one division.

`cargo bench -p rust-motion-hevc --bench micro` (`benches/micro.rs`) decodes the 64x48 libx265
clip of the rasterizer tests (`crates/rasterizer/tests/fixtures/hevc_64x48_10fps.mp4`) on one
thread, on the default pool and in draft mode, and measures parameter-set parsing and `hvcC`
configuration. The pictures are tiny, so the numbers track per-picture overhead, not pixel rate.

## Known gaps

- 4:2:2 (Main 4:2:2 10, RExt) is the next step: chroma geometry is 4:2:0-specific in `slicedec`
  (chroma TU placement, second chroma cbf flags, Table 8-3 intra mode mapping), `inter` (vertical
  chroma MV scaling), `filter` (chroma edge spacing, QpC = Min(qPi, 51)) and `picture`. Range
  extension tools (implicit / explicit RDPCM, cross-component prediction, extended precision,
  persistent Rice adaptation, bypass alignment, chroma QP offset lists) are rejected with
  `Error::Unsupported`.
- Tiles and WPP substreams are decoded sequentially (entry points are parsed but the decoder finds
  substream starts itself); parallelism is at the picture level.
- Error concealment is minimal: missing references are replaced by grey pictures, undecodable
  slices leave grey / partial content.
- Real encoder output is covered by a single 64x48 libx265 clip
  (`crates/rasterizer/tests/fixtures/hevc_64x48_10fps.mp4`, which the rasterizer tests compare
  with frames FFmpeg decoded) and by the `ffmpeg-cli` comparison of the synthetic streams. Nothing
  covers the `pic_output_flag = 0` path or CRA handling after EOS; PCM, tiles and long-term
  references are covered by the synthetic streams only.
