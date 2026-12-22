# FFmpeg integration for RMLC v1

This directory holds the FFmpeg/libavformat demuxer and libavcodec decoder patch for RMLC v1,
the codec specified in [docs/specifications/rmlc-v1.md](../../docs/specifications/rmlc-v1.md).
It is **not upstreamed yet**: unmodified FFmpeg, VLC, mpv and other FFmpeg-based players still
cannot open `.rmlc` files. The patch is prepared and locally verified so it can be submitted to
the FFmpeg project.

The FATE sample files are in [`samples/rmlc/`](samples/rmlc/):
`golden_8x6.rmlc` (for `fate-rmlc-golden`) and `golden_33x17.rmlc` (for `fate-rmlc-odd`). They
are byte-identical to the fixtures in `crates/rmlc/tests/fixtures/`. The patch was sent to
`ffmpeg-devel@ffmpeg.org` and a fate-suite sample request was sent to
`samples-request@ffmpeg.org`; see [`SUBMISSION.md`](SUBMISSION.md) for the sent message, the
moderator-approval bounce and the remaining follow-up steps.

## Contents

[`0001-avcodec-avformat-add-RMLC-lossless-decoder-and-demuxer.patch`](0001-avcodec-avformat-add-RMLC-lossless-decoder-and-demuxer.patch)
adds, against FFmpeg master at commit `2a47545`:

- `libavcodec/rmlc.h`: shared container header parser, dimension limits and payload bound.
- `libavcodec/rmlcdec.c`: `rmlc` decoder (`AV_CODEC_ID_RMLC`) emitting `AV_PIX_FMT_RGBA`.
  It parses the 12-byte frame record header, decodes YCoCg-R + MED/delta prediction + row Rice
  coding, validates CRC-32, keeps previous-frame context for delta frames, rejects malformed
  input without updating reference state, and resets that state on flush/seek.
- `libavformat/rmlcdemux.c`: `rmlc` demuxer (`.rmlc`, probe by magic/header). It exposes the
  32-byte global header as codec extradata, emits one `AVPacket` per frame record containing the
  complete record (12-byte header + payload), sets `AV_PKT_FLAG_KEY` for intra frames, assigns
  timestamps in the stream time base `fps_den/fps_num`, rejects trailing data, and can seek to
  the preceding intra frame.
- Registration in `libavcodec/{Makefile,allcodecs.c,codec_desc.c,codec_id.h}` and
  `libavformat/{Makefile,allformats.c}`, plus `doc/general_contents.texi` entries.
- `tests/fate/rmlc.mak`, `tests/ref/fate/rmlc-golden` and `tests/ref/fate/rmlc-odd`: decode
  `$(TARGET_SAMPLES)/rmlc/golden_8x6.rmlc` (8x6, 3 frames) and
  `$(TARGET_SAMPLES)/rmlc/golden_33x17.rmlc` (33x17 odd dimensions, 4 frames, 24000/1001 fps),
  checking frame CRCs and timestamps.
- `tools/target_dec_fuzzer.c`: cap `maxpixels` for RMLC so the decoder fuzzer stays bounded.

## Applying and testing

From an FFmpeg checkout:

```bash
git clone --depth 1 https://github.com/FFmpeg/FFmpeg.git
cd FFmpeg
git am /path/to/rust-motion/contrib/ffmpeg/0001-avcodec-avformat-add-RMLC-lossless-decoder-and-demuxer.patch

./configure --disable-everything --disable-doc --disable-x86asm \
  --enable-ffmpeg --enable-ffprobe \
  --enable-demuxer=rmlc --enable-decoder=rmlc \
  --enable-muxer=rawvideo,framecrc --enable-decoder=rawvideo \
  --enable-encoder=rawvideo,pcm_s16le --enable-protocol=file,pipe
make -j"$(nproc 2>/dev/null || sysctl -n hw.ncpu)" ffmpeg ffprobe

# Decode the Rust Motion golden fixture.
./ffmpeg -v error -y -i /path/to/rust-motion/crates/rmlc/tests/fixtures/golden_8x6.rmlc \
  -f rawvideo -pix_fmt rgba golden.rgba

# Run the FATE tests locally by placing both samples in a samples tree.
mkdir -p /tmp/fate-samples/rmlc
cp /path/to/rust-motion/contrib/ffmpeg/samples/rmlc/*.rmlc /tmp/fate-samples/rmlc/
make fate-rmlc SAMPLES=/tmp/fate-samples
```

The FATE sample server requires an account; the command documented in `doc/fate.texi` uploads with
`rsync ... fate-suite.ffmpeg.org:/home/samples/fate-suite/`. This environment has no account
(SSH permission is denied), so a sample request with both attachments was sent to
`samples-request@ffmpeg.org`; the actual fate-suite upload still needs a maintainer with an
account. The ffmpeg-devel patch message is likewise awaiting moderator approval because the
sender is not subscribed.

## Local verification performed

With the patch applied to FFmpeg master `2a47545` in a separate checkout:

- `ffprobe` reports codec `rmlc`, `8x6`, `pix_fmt=rgba`, `r_frame_rate=30/1`, `time_base=1/30`,
  `duration_ts=3`, `extradata_size=32`; the odd sample reports `33x17` at `24000/1001` fps.
- Decoding `golden_8x6.rmlc` to raw RGBA matches the expected 3-frame / 576-byte output byte for
  byte.
- Normal minimal build: `make fate-rmlc` passes (`TEST rmlc-golden`, `TEST rmlc-odd`); `make fate`
  without external samples runs 328 tests and exits 0.
- ASan+UBSan build (`--toolchain=clang-asan-ubsan`, same minimal configure): `make fate-rmlc`
  passes both tests with `ASAN_OPTIONS=detect_leaks=0`.
- C decoder fuzzer: built via `--enable-ossfuzz --toolchain=clang-asan-ubsan-fuzz` +
  `make tools/target_dec_rmlc_fuzzer`, seeded with crafted control trailers for both fixtures;
  1,153,940 executions in 181 s, 2,470 new corpus units, peak RSS 305 MB, no ASan/UBSan/libFuzzer
  findings.
- Corrupted payload/CRC, truncated header and trailing bytes are rejected with a decode/demux
  error and a non-zero exit code.
- Seeking (`-ss 0.0334 -frames:v 1`) returns a 192-byte frame from the preceding intra frame.
- The patched sources compile without warnings under the minimal configure above.

## Before upstream submission

- Post the patch to the FFmpeg development mailing list; see [`SUBMISSION.md`](SUBMISSION.md) for
  the prepared subject/body and the pending steps (SMTP/git identity setup and review responses).
  Maintainers may ask for changes to naming, packet layout, docs or the FATE test.
- Upload `samples/rmlc/golden_8x6.rmlc` and `samples/rmlc/golden_33x17.rmlc` to the FATE samples
  tree under `rmlc/` (requires a fate-suite account, or a mail to `samples-request`).
- Run the full FATE suite with the upstream fate-suite mirror and fuzzing in FFmpeg's CI
  environment before submission. This checkout ran `make fate` only for the minimal configure
  above without external samples; the external fate-suite mirror was not synced.
- A transcoding/muxing path in Rust Motion for standard playback formats remains separate work;
  this patch only enables FFmpeg-based players to decode `.rmlc` once accepted upstream.
