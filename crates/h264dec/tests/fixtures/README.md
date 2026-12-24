# H.264 fixtures

Frozen reference data. Each `*.h264` file is an Annex-B stream encoded once with x264 from a
synthetic FFmpeg source; `expected.txt` holds `name WxH frames crc32`, where the CRC-32 is of the raw
yuv420p output of FFmpeg's decoder, recorded once. No build or test step runs FFmpeg or x264.

Sources: **T(WxH)** is `testsrc2=size=WxH:rate=25,noise=alls=8:allf=t,format=yuv420p` and **M** is
`mandelbrot=size=176x144:rate=10,noise=alls=12:allf=t+u,format=yuv420p`.

| Stream | Source | Frames | x264 options |
|---|---|---|---|
| `baseline_cavlc_96x64` | T(96x64) | 12 | `-profile:v baseline -x264-params keyint=8:bframes=0:cabac=0:ref=3:partitions=all` |
| `main_cabac_ip_96x64` | T(96x64) | 12 | `-profile:v main -x264-params keyint=8:bframes=0:ref=2:partitions=all` |
| `main_b_implicit_176x144` | M | 10 | `-profile:v main -preset slow -x264-params bframes=2:ref=3:partitions=all:8x8dct=0:direct=auto:weightb=1` |
| `high_b_spatial_176x144` | M | 10 | `-profile:v high -preset slow -x264-params bframes=3:b-pyramid=normal:ref=5:partitions=all:8x8dct=1:direct=spatial` |
| `high_b_temporal_176x144` | M | 10 | `-profile:v high -preset slow -x264-params bframes=3:ref=3:partitions=all:direct=temporal` |
| `main_weightp_96x64` | `mandelbrot=size=96x64:rate=10,fade=t=in:st=0:d=1.2,noise=alls=6:allf=t,format=yuv420p` | 12 | `-profile:v main -x264-params bframes=0:ref=3:weightp=2:keyint=30` |
| `high_crop_102x70` | T(102x70) | 10 | `-profile:v high -x264-params bframes=2:ref=3` |
| `high_tiny_18x18` | T(18x18) | 8 | `-profile:v high -x264-params bframes=2:ref=2` |
| `baseline_slices_constrained_176x144` | M | 8 | `-profile:v baseline -x264-params ref=4:partitions=all:cabac=0:slices=4:constrained-intra=1` |
| `high_cqm_jvt_176x144` | M | 8 | `-profile:v high -x264-params bframes=3:cqm=jvt:ref=3` |
| `high_deblock_offsets_128x96` | T(128x96) | 8 | `-profile:v high -x264-params bframes=2:deblock=-2,3:ref=2` |

Streams that the decoder must reject with `Error::Unsupported` (two frames each, not in
`expected.txt`):

| Stream | Source | x264 options |
|---|---|---|
| `unsupported_mbaff` | `testsrc2=size=32x32:rate=25,format=yuv420p` | `-x264-params interlaced=1` |
| `unsupported_yuv444` | `testsrc2=size=32x32:rate=25,format=yuv444p` | `-profile:v high444` |
| `unsupported_10bit` | `testsrc2=size=32x32:rate=25,format=yuv420p10le` | `-profile:v high10` |
| `unsupported_lossless` | `testsrc2=size=32x32:rate=25,format=yuv420p` | `-x264-params qp=0` |
