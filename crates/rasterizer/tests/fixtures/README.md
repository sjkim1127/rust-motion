# Test fixtures

These files let the default test suite decode real media without FFmpeg.

- `hevc_64x48_10fps.mp4`: 64x48, 10 fps, 10 frames, HEVC Main in MP4 (`hvc1`), keyframe every 5 frames.
  Generated once with:
  `ffmpeg -f lavfi -i testsrc2=size=64x48:rate=10:duration=1 -c:v libx265 -x265-params log-level=error:keyint=5:bframes=0 -tag:v hvc1 -pix_fmt yuv420p -movflags +faststart hevc_64x48_10fps.mp4`
- `hevc_64x48_10fps_frames_0_2_5.rgba`: reference RGBA frames 0, 2 and 5 (3 x 64 x 48 x 4 bytes) of that
  clip as decoded by FFmpeg (`-f rawvideo -pix_fmt rgba`). Tests compare the built-in decoder to them with a
  tolerance, because YUV to RGB conversion differs slightly.

FFmpeg is only needed to regenerate them.
- `h264_64x48_10fps.mp4`: 64x48, 10 fps, 10 frames, H.264 High in MP4 (`avc1`) with B-frames
  (`bframes=2`), keyframe every 5 frames. Generated once with:
  `ffmpeg -f lavfi -i testsrc2=size=64x48:rate=10:duration=1 -c:v libx264 -profile:v high -x264-params keyint=5:bframes=2:ref=2 -pix_fmt yuv420p -movflags +faststart h264_64x48_10fps.mp4`
- `h264_64x48_10fps_frames_0_2_5.rgba`: reference RGBA frames 0, 2 and 5 of that clip as decoded by FFmpeg
  (`-vf "select='eq(n,0)+eq(n,2)+eq(n,5)'" -fps_mode passthrough -f rawvideo -pix_fmt rgba`).
