# rust-motion-h264dec

Clean-room, pure-Rust (no `unsafe`) H.264 / AVC decoder, implemented from the public ITU-T Rec. H.264
(ISO/IEC 14496-10) specification. No code was taken or ported from FFmpeg, libavcodec, libde265, symphonia
or any other decoder; the `ffmpeg` / `ffprobe` executables are only used as external test oracles and
fixture generators (x264 encodes, FFmpeg's decoded output as the reference).

The crate reuses the normative constant tables, the intra predictors and the inverse transforms of
`rust-motion-h264enc` (CABAC state tables and context initialisation values, CAVLC code tables, zig-zag
scans, quantisation and deblocking tables, intra 4x4/8x8/16x16/chroma prediction, 4x4/8x8 IDCT) and the bit
reader of `rust-motion-bitstream`.

## Supported

- Baseline, Main and High profile streams: progressive frames (`frame_mbs_only_flag` = 1, or frame pictures
  of a stream with `frame_mbs_only_flag` = 0 and no MBAFF), 4:2:0, 8 bits.
- Entropy coding: CAVLC; CABAC with `cabac_init_idc` 0 (what x264 and most encoders write).
- I, P and B slices; Intra 4x4 / 8x8 / 16x16 / I_PCM; P_L0 16x16 ... 4x4, P_Skip; B partitions, B_Skip,
  B_Direct_16x16 and direct sub-macroblocks with spatial and temporal direct prediction (and
  `direct_8x8_inference_flag`).
- Quarter-sample luma / eighth-sample chroma interpolation, multiple reference pictures, reference list
  modification, sliding-window and MMCO reference marking (long-term pictures included), frame_num gap
  handling (non-existing frames are copies of the newest picture).
- Weighted prediction: explicit (P) and implicit (B); explicit B prediction is implemented from the standard.
- Residual: 4x4 and 8x8 transforms, Intra16x16 / chroma DC transforms, flat and custom (SPS / PPS) scaling
  matrices including default lists and fall-back rules.
- In-loop deblocking filter (`disable_deblocking_filter_idc` 0/1/2, slice offsets), multiple slices per
  picture, constrained intra prediction.
- POC types 0, 1 and 2; DPB bumping with output reordering driven by VUI `max_num_reorder_frames` /
  `max_dec_frame_buffering` (or the level limit); frame cropping; VUI colour description and sample aspect
  ratio.
- Input: `avcC` (`Decoder::configure_avcc`) with length-prefixed access units, or Annex-B byte streams.

## Not supported

These are reported as `Error::Unsupported` (never decoded incorrectly):

- field pictures (PAFF) and MBAFF (interlaced coding);
- FMO (slice groups) and ASO, data partitioning (NAL types 2-4), SP and SI slices;
- chroma formats other than 4:2:0 (4:0:0, 4:2:2, 4:4:4), separate colour planes, bit depths above 8,
  lossless transform bypass;
- CABAC streams with `cabac_init_idc` 1 or 2 (the context tables of `rust-motion-h264enc` only exist for
  idc 0).

Other behaviour to know about:

- SVC / MVC: only the base layer / base view is decoded; extension NAL units (types 14, 15, 20) are ignored.
- Redundant slices (`redundant_pic_cnt` > 0) are ignored.
- `no_output_of_prior_pics_flag` is not honoured: pictures before an IDR are always output.
- Corrupt streams give an error (`decode` still processes the remaining NAL units, then returns the first
  error); a picture with missing macroblocks is concealed by copying the newest reference picture.
- Decoding is single-threaded.

## Tested

- `tests/fixtures`: 11 x264 streams (see `tests/fixtures/gen.sh`) whose YUV CRC-32 equals the output of the
  `ffmpeg` command line decoder, decoded both as Annex-B and as `avcC` + length-prefixed access units;
  `unsupported_*` streams that must be rejected.
- `tests/robustness.rs`: truncation, bit flips and random bytes (no panic, no hang), a hand-built CAVLC I_PCM
  picture (also verified against FFmpeg once).
- `tests/fixtures.rs` exercises the committed H.264 fixtures without FFmpeg (the `ffmpeg-cli`
  differential test was removed with ADR 0007).
  configurations (sizes, profiles, partitions, B-pyramid, direct modes, weighted prediction, scaling
  matrices, deblocking settings, slices) compared byte for byte with FFmpeg.
- Not verified against an encoder: explicit weighted bi-prediction (`weighted_bipred_idc` = 1) and CABAC
  I_PCM macroblocks (no available encoder emits them); both follow the standard.

## API

```rust
use rust_motion_h264dec::Decoder;

let mut dec = Decoder::from_avcc(&avcc_box_payload)?; // or Decoder::new() for Annex-B
for (pts, sample) in samples {
    for pic in dec.decode(&sample, pts)? {
        // pic.y / pic.u / pic.v: tightly packed 8-bit planes, cropped, in output order
    }
}
for pic in dec.flush() { /* remaining pictures */ }
```
