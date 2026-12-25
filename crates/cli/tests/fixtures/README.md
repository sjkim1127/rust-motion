# Fixtures

- `h264_aac_64x64_5fps.mp4`: 64x64, 5 fps, 1 s, H.264 High (with B-frames) + AAC-LC 48 kHz sine in MP4.
  Generated once with:
  `ffmpeg -f lavfi -i testsrc2=size=64x64:rate=5:duration=1 -f lavfi -i sine=frequency=440:sample_rate=48000:duration=1 -shortest -c:v libx264 -profile:v high -x264-params bframes=2 -pix_fmt yuv420p -c:a aac -b:a 64k -movflags +faststart h264_aac_64x64_5fps.mp4`
  It lets the default test suite read an H.264 source with the built-in decoder, with no external tool.
