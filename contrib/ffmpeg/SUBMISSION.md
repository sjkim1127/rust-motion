# Upstream submission status and draft

Status: **submitted, awaiting moderator approval (not yet in the archive / not yet reviewed)**.

- **Sent:** 2026-12-16 by the patch author.
- **To:** `ffmpeg-devel@ffmpeg.org`
- **Subject:** `[PATCH] avcodec/rmlc,avformat/rmlc: add RMLC lossless decoder and demuxer`
- **Body:** the inline `git format-patch` output (commit message, `Signed-off-by` trailer,
  diffstat and full diff) in `text/plain` mode.
- **Attachments:** [`samples/rmlc/golden_8x6.rmlc`](samples/rmlc/golden_8x6.rmlc) (532 bytes)
  and [`samples/rmlc/golden_33x17.rmlc`](samples/rmlc/golden_33x17.rmlc) (7538 bytes).
- **Delivery status:** The message was sent. A reply from
  `ffmpeg-devel-bounces@ffmpeg.org` says *"Your message to ffmpeg-devel@ffmpeg.org awaits moderator
  approval"* because the sender is not subscribed to the list. The patch will appear in the
  ffmpeg-devel archive / Patchwork once a moderator approves it. No review comments have been
  received yet; review response is pending approval.
- **Samples:** a separate request was sent to `samples-request@ffmpeg.org` with the subject
  `RMLC v1 FATE samples (rmlc/golden_8x6.rmlc, rmlc/golden_33x17.rmlc)` and both sample files
  attached, asking for them to be added under `rmlc/` in the fate-suite (the fate-suite server
  itself requires an account; the direct `rsync` upload was refused with `Permission denied
  (publickey)`).

The email body that was sent (the `Signed-off-by` trailer is in the patch file):

```text
RMLC is a lossless RGBA8 video codec and container that preserves every
byte including alpha using a reversible YCoCg-R colour transform, median
edge prediction or previous-frame delta prediction, and row-selected Rice
coding. The normative bitstream/container specification and the reference
implementation are at:
https://github.com/sjkim1127/rust-motion/blob/main/docs/specifications/rmlc-v1.md

The demuxer exposes the 32-byte global header as codec extradata, emits one
packet per frame record (the 12-byte frame header plus payload), marks
intra frames with AV_PKT_FLAG_KEY, uses the fps_den/fps_num time base, rejects
trailing data, and seeks to the preceding intra frame. The decoder outputs
AV_PIX_FMT_RGBA, validates the record header, bitstream bounds and CRC-32,
and commits previous-frame state only after a frame decodes and verifies.

FATE tests rmlc-golden (8x6, 3 frames) and rmlc-odd (33x17, 4 frames,
24000/1001 fps). The samples are attached and will be uploaded to the
fate-suite under rmlc/.
```

## Remaining follow-up

1. Wait for ffmpeg-devel moderators to approve the held message (or subscribe the sending address
   to ffmpeg-devel and reply/resend with `[PATCH v2]` if asked).
2. Watch the ffmpeg-devel list / inbox and Patchwork for review comments, reply on-list, address
   comments, and send a v2 with updated local test/fuzz results.
3. Confirm with the fate-suite maintainers that `rmlc/golden_8x6.rmlc` and
   `rmlc/golden_33x17.rmlc` were uploaded to the fate-suite (request sent to
   `samples-request@ffmpeg.org`).
4. Once accepted upstream, external players (VLC, mpv, etc.) will pick it up through their next
   FFmpeg update; nothing changes for them until then.
