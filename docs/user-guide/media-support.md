# Codec and container support

Rust Motion encodes and decodes media with code that ships in the binary. No external media program is
required or started.

This page lists what Rust Motion supports. A format that is not listed as supported fails with an error
that names the limitation; it is never replaced silently by another codec.

## Output (encoding)

| Output | Status |
|---|---|
| H.264 video in MP4 (`.mp4`, `.m4v`, `.mov`) | Built-in pure-Rust encoder, every platform; VideoToolbox on macOS |
| H.265 / HEVC in MP4 | macOS only, through VideoToolbox |
| Animated GIF (`.gif`) | Built-in pure-Rust encoder (`rust-motion-gif`), every platform |
| VP9, AV1, ProRes, WebM, MKV | Not supported (returns an error) |
| Lossless RGBA8 in RMLC (`.rmlc`) | Built-in pure-Rust encoder (`rust-motion-rmlc`), every platform |
| AAC audio muxed into MP4 | macOS AudioToolbox, or the built-in pure-Rust AAC-LC encoder |
| Opus / PCM audio | Not supported (returns an error) |
| PNG, JPEG, WebP stills | Built in |

Notes on the built-in encoders:

- The built-in H.264 and H.265 encoders only write MP4. An output path that does not end in `.mp4`, `.m4v`
  or `.mov` is rejected.
- With `--preset slow`, `slower`, `veryslow` or `placebo` the H.264 encoder uses B-frames. The MP4 then
  carries an edit list for the video track, so that every frame is presented and the first one at time 0.
- `--codec gif` writes a GIF89a animation that loops forever:
  - Each image has its own palette of 256 entries. Up to 255 colours are stored exactly; more are reduced
    by median cut with ordered dithering, which changes colours visibly in some places.
  - A pixel whose colour moves by no more than one level per channel is not stored again, so even a frame
    with 255 colours or fewer can be shown up to 1 of 255 off per channel.
  - The animation is opaque (alpha is ignored) and accepts odd dimensions.
  - There is no audio. Audio tracks of the composition are left out with a warning; `--audio` is an error.
  - GIF delays are hundredths of a second and browsers slow down delays below two, so at most 50 frames per
    second are stored. A faster render leaves frames out and keeps its duration to within 2/100 s.
- `--codec lossless` (alias `rmlc`) writes the RMLC v1 container (`.rmlc`) and preserves every RGBA8
  byte, including alpha. It accepts odd dimensions, fails if `--audio` or the scene supplies an audio
  track, and always uses the built-in encoder. The format is specified in
  [RMLC v1](../specifications/rmlc-v1.md) and described in ADR 0004. External players cannot open
  `.rmlc` files.
- The mixed audio track is stereo, 48 kHz, 192 kbit/s AAC-LC. The pure-Rust AAC encoder uses long blocks only
  (no TNS, PNS, LTP, SBR or psychoacoustic model). Its output carries the usual AAC priming delay of 1024
  samples, which no edit list declares, so a player may start the audio about 21 ms late. The AudioToolbox
  encoder on macOS is used when available.
- Audio is mixed in Rust (delay, trim, loop, playback rate, volume keyframes, sum with clipping at ±1.0).
- Tracks are decoded with `symphonia` with the WAV, MP3, AAC, MP4/M4A and PCM readers enabled. Other audio
  formats (for example FLAC or Ogg) are not decoded.
- Hardware selection: `--hw-accel videotoolbox` is honoured on macOS.

## Input (decoding and probing)

| Input | Status |
|---|---|
| HEVC in MP4/MOV | Built-in pure-Rust decoder, every platform |
| H.264 in MP4/MOV | Built-in pure-Rust decoder (`rust-motion-h264dec`), every platform; VideoToolbox is tried first on macOS |
| VP9, AV1, ProRes, MPEG-4 Part 2, other codecs in MP4/MOV | Not supported (returns an error) |
| WebM, MKV, AVI, GIF-as-video and other containers | Not supported (returns an error) |
| RMLC (`.rmlc`) | Library API only (`rust-motion-rmlc`); not wired into CLI input, probing or scene video |
| Probing metadata | Built-in ISO-BMFF (MP4/MOV) probe |
| Audio files (WAV, MP3, AAC, MP4/M4A) | Built-in |
| Still images, animated GIF and Lottie as scene images | Built in (not video decoding) |

On macOS an H.264 stream is first offered to VideoToolbox, then to the built-in decoder. VideoToolbox
rejects some H.264 and HEVC streams (for example sub-macroblock sizes); the built-in decoder handles
those H.264 streams. HEVC tries the built-in decoder first.

### Built-in H.264 decoder: what it covers

Supported: Baseline, Main and High profile streams that are progressive, 4:2:0 and 8-bit: CAVLC and CABAC
(`cabac_init_idc` 0), I, P and B slices, all intra and inter partition sizes, multiple reference frames,
reference list modification, sliding-window and MMCO reference marking, explicit weighted prediction (P),
implicit weighted bi-prediction, spatial and temporal direct prediction, the 8x8 transform, scaling matrices,
I_PCM, multiple slices per picture, constrained intra prediction, deblocking with slice offsets, frame
cropping, POC types 0, 1 and 2, `avcC` + length-prefixed samples and Annex-B input, and output reordering from
the VUI `max_num_reorder_frames` / DPB size.

Not supported (reported as `Unsupported`, never decoded wrongly): interlaced coding (field pictures, MBAFF),
FMO / ASO, data partitioning, SP / SI slices, 4:0:0, 4:2:2 and 4:4:4, bit depths above 8, lossless
(`qpprime_y_zero_transform_bypass_flag`), and CABAC streams with `cabac_init_idc` 1 or 2. SVC and MVC streams
decode their base layer only (extension NAL units are ignored); redundant slices are ignored. Explicit
weighted bi-prediction (`weighted_bipred_idc` 1) and CABAC I_PCM are implemented but could not be checked
against an encoder that produces them. See `crates/h264dec/README.md`.

## Sandbox

With a media sandbox (`--sandbox-root`), the built-in MP4 reader and the audio decoders open only the file
they are given; they have no playlist, concat-script or image-sequence input (see
[security](../architecture/security.md)).

## How this is tested

The test suite uses no external media program. Small H.264 and HEVC MP4 fixtures and reference frames are
committed under `crates/rasterizer/tests/fixtures/`.
