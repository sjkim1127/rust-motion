#!/bin/sh
# Regenerates the Annex-B test streams in this directory and the reference YUV checksums.
# Requires ffmpeg with libx264 (only used here, never by the tests). Usage: sh gen.sh
set -e
cd "$(dirname "$0")"
T="testsrc2=size=%s:rate=25,noise=alls=8:allf=t,format=yuv420p"
M="mandelbrot=size=176x144:rate=10,noise=alls=12:allf=t+u,format=yuv420p"
enc() { # name source frames args...
  n=$1; src=$2; f=$3; shift 3
  ffmpeg -y -v error -f lavfi -i "$src" -frames:v "$f" -c:v libx264 "$@" "$n.h264"
}
enc baseline_cavlc_96x64 "$(printf $T 96x64)" 12 -profile:v baseline -x264-params keyint=8:bframes=0:cabac=0:ref=3:partitions=all
enc main_cabac_ip_96x64 "$(printf $T 96x64)" 12 -profile:v main -x264-params keyint=8:bframes=0:ref=2:partitions=all
enc main_b_implicit_176x144 "$M" 10 -profile:v main -preset slow -x264-params bframes=2:ref=3:partitions=all:8x8dct=0:direct=auto:weightb=1
enc high_b_spatial_176x144 "$M" 10 -profile:v high -preset slow -x264-params bframes=3:b-pyramid=normal:ref=5:partitions=all:8x8dct=1:direct=spatial
enc high_b_temporal_176x144 "$M" 10 -profile:v high -preset slow -x264-params bframes=3:ref=3:partitions=all:direct=temporal
enc main_weightp_96x64 "mandelbrot=size=96x64:rate=10,fade=t=in:st=0:d=1.2,noise=alls=6:allf=t,format=yuv420p" 12 -profile:v main -x264-params bframes=0:ref=3:weightp=2:keyint=30
enc high_crop_102x70 "$(printf $T 102x70)" 10 -profile:v high -x264-params bframes=2:ref=3
enc high_tiny_18x18 "$(printf $T 18x18)" 8 -profile:v high -x264-params bframes=2:ref=2
enc baseline_slices_constrained_176x144 "$M" 8 -profile:v baseline -x264-params ref=4:partitions=all:cabac=0:slices=4:constrained-intra=1
enc high_cqm_jvt_176x144 "$M" 8 -profile:v high -x264-params bframes=3:cqm=jvt:ref=3
enc high_deblock_offsets_128x96 "$(printf $T 128x96)" 8 -profile:v high -x264-params bframes=2:deblock=-2,3:ref=2
# Streams that must be rejected with Error::Unsupported
enc2() { n=$1; src=$2; shift 2; ffmpeg -y -v error -f lavfi -i "$src" -frames:v 2 -c:v libx264 "$@" "$n.h264"; }
enc2 unsupported_mbaff "testsrc2=size=32x32:rate=25,format=yuv420p" -x264-params interlaced=1
enc2 unsupported_yuv444 "testsrc2=size=32x32:rate=25,format=yuv444p" -profile:v high444
enc2 unsupported_10bit "testsrc2=size=32x32:rate=25,format=yuv420p10le" -profile:v high10
enc2 unsupported_lossless "testsrc2=size=32x32:rate=25,format=yuv420p" -x264-params qp=0
rm -f expected.txt
for f in *.h264; do
  case $f in unsupported_*) continue;; esac
  n=${f%.h264}
  ffmpeg -y -v error -i "$f" -f rawvideo -pix_fmt yuv420p -fps_mode passthrough "/tmp/$n.ref.yuv"
  info=$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0:s=x "$f")
  frames=$(( $(stat -f%z "/tmp/$n.ref.yuv" 2>/dev/null || stat -c%s "/tmp/$n.ref.yuv") / ( ${info%x*} * ${info#*x} * 3 / 2 ) ))
  crc=$(cargo run -q --release -p rust-motion-h264dec --example decode_yuv -- "$f" "/tmp/$n.out.yuv" 2>&1 | sed -n 's/.*crc32 //p')
  cmp "/tmp/$n.ref.yuv" "/tmp/$n.out.yuv"
  echo "$n $info $frames $crc" >> expected.txt
done
cat expected.txt
