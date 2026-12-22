# Codec and container support

Rust Motion encodes and decodes media with code that ships in the binary. FFmpeg and FFprobe are **not**
required, and the default build never starts them. They exist only behind the optional `ffmpeg-cli`
cargo feature, for formats the built-in code does not cover.

This page lists what each build does. It describes what the code does; it makes no claims about speed or
output quality. A format that is not listed as supported fails with an error that names the missing
capability, it is never replaced silently by another codec.

## Output (encoding)

| Output | Default build | With `ffmpeg-cli` |
|---|---|---|
| H.264 video in MP4 (`.mp4`, `.m4v`, `.mov`) | Built-in pure-Rust encoder, every platform | Same, or FFmpeg (`libx264`, NVENC, VideoToolbox) |
| H.265 / HEVC in MP4 | macOS only, through VideoToolbox | FFmpeg (`libx265`, NVENC, VideoToolbox) on every platform |
| VP9, AV1, ProRes | Error | FFmpeg (`libvpx-vp9`, `libsvtav1`/`libaom-av1`, `prores_ks`) |
| GIF, WebM, MKV | Error | FFmpeg |
| Lossless RGBA8 in RMLC (`.rmlc`) | Built-in pure-Rust encoder (`rust-motion-rmlc`), every platform | Same |
| AAC audio muxed into MP4 | macOS AudioToolbox, or the built-in pure-Rust AAC-LC encoder | Same, or FFmpeg `aac` |
| Opus / PCM audio (VP9, AV1, ProRes outputs) | Error | FFmpeg |
| PNG, JPEG, WebP stills | Built in | Built in |

Notes on the built-in encoders:

- The built-in lossy video encoder only writes MP4. An output path that does not end in `.mp4`, `.m4v`
  or `.mov` is rejected.
- `--codec lossless` (alias `rmlc`) writes the RMLC v1 container (`.rmlc`) and preserves every RGBA8
  byte, including alpha. It accepts odd dimensions, fails if `--audio` or the scene supplies an audio
  track, and always uses the built-in encoder (FFmpeg is never invoked for it). The format is specified in
  [RMLC v1](../specifications/rmlc-v1.md) and described in ADR 0004. External players cannot open
  `.rmlc` files yet: an FFmpeg libavformat demuxer and libavcodec decoder patch is prepared in
  [`contrib/ffmpeg/`](../../contrib/ffmpeg/README.md) and has not been upstreamed, so until then `.rmlc`
  is a lossless intermediate or archive format.
- The mixed audio track is stereo, 48 kHz, 192 kbit/s AAC-LC. The pure-Rust AAC encoder uses long blocks only
  (no TNS, PNS, LTP, SBR or psychoacoustic model). Its output carries the usual AAC priming delay of 1024
  samples and no edit list, so a player may start the audio about 21 ms late. The AudioToolbox encoder on
  macOS is used when available.
- Audio is mixed in Rust (delay, trim, loop, playback rate, volume keyframes, sum with clipping at ±1.0).
- Tracks are decoded with `symphonia` with the WAV, MP3, AAC, MP4/M4A and PCM readers enabled. Other audio
  formats (for example FLAC or Ogg) are not decoded by default builds.
- Hardware selection: `--hw-accel videotoolbox` is honoured on macOS. NVENC, VAAPI, QSV and D3D11VA are only
  reachable through FFmpeg.

## Input (decoding and probing)

| Input | Default build | With `ffmpeg-cli` |
|---|---|---|
| HEVC in MP4/MOV | Built-in pure-Rust decoder, every platform | Same |
| H.264 in MP4/MOV | Built-in pure-Rust decoder (`rust-motion-h264dec`), every platform; VideoToolbox is tried first on macOS | FFmpeg for streams the built-in decoder rejects |
| VP9, AV1, ProRes, MPEG-4 Part 2, other codecs in MP4/MOV | Error | FFmpeg |
| WebM, MKV, AVI, GIF-as-video and other containers | Error | FFmpeg |
| RMLC (`.rmlc`) | Library API only (`rust-motion-rmlc`); not wired into CLI input, probing or scene video | Same |
| Probing metadata | Built-in ISO-BMFF (MP4/MOV) probe | `ffprobe` for other containers |
| Audio files (WAV, MP3, AAC, MP4/M4A) | Built-in | Same |
| Still images, animated GIF and Lottie as scene images | Built in (not video decoding) | Built in |

On macOS an H.264 stream is first offered to VideoToolbox, then to the built-in decoder, then (with
`ffmpeg-cli`) to FFmpeg. VideoToolbox rejects some H.264 and HEVC streams (for example sub-macroblock sizes);
the built-in decoder handles those H.264 streams. HEVC tries the built-in decoder first.

### Built-in H.264 decoder: what it covers

Supported: Baseline, Main and High profile streams that are progressive, 4:2:0 and 8-bit: CAVLC and CABAC
(`cabac_init_idc` 0), I, P and B slices, all intra and inter partition sizes, multiple reference frames,
reference list modification, sliding-window and MMCO reference marking, explicit weighted prediction (P),
implicit weighted bi-prediction, spatial and temporal direct prediction, the 8x8 transform, scaling matrices,
I_PCM, multiple slices per picture, constrained intra prediction, deblocking with slice offsets, frame
cropping, POC types 0, 1 and 2, `avcC` + length-prefixed samples and Annex-B input, and output reordering from
the VUI `max_num_reorder_frames` / DPB size. Its output was compared byte for byte with FFmpeg's decoder on
x264-encoded test streams (see `crates/h264dec/tests/fixtures`).

Not supported (reported as `Unsupported`, never decoded wrongly): interlaced coding (field pictures, MBAFF),
FMO / ASO, data partitioning, SP / SI slices, 4:0:0, 4:2:2 and 4:4:4, bit depths above 8, lossless
(`qpprime_y_zero_transform_bypass_flag`), and CABAC streams with `cabac_init_idc` 1 or 2. SVC and MVC streams
decode their base layer only (extension NAL units are ignored); redundant slices are ignored. Explicit
weighted bi-prediction (`weighted_bipred_idc` 1) and CABAC I_PCM are implemented but could not be checked
against an encoder that produces them. See `crates/h264dec/README.md`.

## Enabling the FFmpeg backend

`ffmpeg-cli` is off by default, and the prebuilt binaries, the Homebrew formula and the Python and npm
packages are built without it. To use it, build the CLI yourself and make sure `ffmpeg` and `ffprobe` are
on `PATH`:

```bash
cargo install --locked rust-motion-cli --features ffmpeg-cli
rust-motion doctor
```

In such a build `--encoder auto` uses FFmpeg when it is found and the built-in encoder otherwise,
`--encoder ffmpeg` requires FFmpeg, and `--encoder native` always uses the built-in encoder. In a default
build `--encoder ffmpeg` fails with an error that names the missing feature.

Library users enable the same feature on the crates they depend on: `rust-motion-rasterizer`,
`rust-motion-media`, `rust-motion-renderer`, or all of them through `rust-motion-cli`.

## Sandbox

With a media sandbox (`--sandbox-root`), the built-in MP4 reader and the audio decoders open only the file
they are given; they have no playlist, concat-script or image-sequence input. In `ffmpeg-cli` builds FFmpeg
and FFprobe are restricted to the `file` protocol and an allowlist of demuxers that read nothing but the
named file (see [security](../architecture/security.md)).

## How this is tested

The default test suite uses no external program. Small H.264 and HEVC MP4 fixtures and reference frames are
committed under `crates/rasterizer/tests/fixtures/`. The tests that need FFmpeg to generate inputs or to
cross-check output are compiled only with `ffmpeg-cli`, and CI runs them in a separate job that installs
FFmpeg.
