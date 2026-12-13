//! Differential tests against the `ffmpeg` command line tools (x264 encodes, ffmpeg decodes).
//! Only built with `--features ffmpeg-cli`; they need `ffmpeg` with libx264 on `PATH`.
#![cfg(feature = "ffmpeg-cli")]

use rust_motion_h264dec::Decoder;
use std::process::Command;

fn ffmpeg(args: &[&str]) {
    let st = Command::new("ffmpeg")
        .args(["-y", "-v", "error"])
        .args(args)
        .status()
        .expect("ffmpeg on PATH");
    assert!(st.success(), "ffmpeg {args:?} failed");
}

fn check(name: &str, w: u32, h: u32, source: &str, frames: u32, x264: &[&str]) {
    let dir = std::env::temp_dir().join(format!("h264dec-diff-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("tmp dir");
    let stream = dir.join(format!("{name}.h264"));
    let reference = dir.join(format!("{name}.yuv"));
    let size = format!("{w}x{h}");
    let src = source.replace("SIZE", &size);
    let frames = frames.to_string();
    let mut args = vec![
        "-f",
        "lavfi",
        "-i",
        &src,
        "-frames:v",
        &frames,
        "-c:v",
        "libx264",
    ];
    args.extend_from_slice(x264);
    let stream_s = stream.to_str().expect("utf8");
    args.push(stream_s);
    ffmpeg(&args);
    ffmpeg(&[
        "-i",
        stream_s,
        "-f",
        "rawvideo",
        "-pix_fmt",
        "yuv420p",
        "-fps_mode",
        "passthrough",
        reference.to_str().expect("utf8"),
    ]);
    let expect = std::fs::read(&reference).expect("reference yuv");
    let data = std::fs::read(&stream).expect("stream");
    let mut dec = Decoder::new();
    let mut got = Vec::new();
    for p in dec
        .decode(&data, 0)
        .unwrap_or_else(|e| panic!("{name}: {e}"))
    {
        got.extend(p.to_yuv420());
    }
    for p in dec.flush() {
        got.extend(p.to_yuv420());
    }
    let fs = (w * h * 3 / 2) as usize;
    assert_eq!(got.len(), expect.len(), "{name}: frame count");
    if let Some(i) = got.iter().zip(&expect).position(|(a, b)| a != b) {
        panic!(
            "{name}: first difference in frame {} at byte {}",
            i / fs,
            i % fs
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

const TEST: &str = "testsrc2=size=SIZE:rate=25,noise=alls=10:allf=t,format=yuv420p";
const MAND: &str = "mandelbrot=size=SIZE:rate=25,noise=alls=12:allf=t+u,format=yuv420p";

#[test]
fn x264_configurations_match_ffmpeg() {
    let cases: &[(&str, u32, u32, &str, &[&str])] = &[
        (
            "base",
            64,
            48,
            TEST,
            &[
                "-profile:v",
                "baseline",
                "-x264-params",
                "cabac=0:bframes=0:ref=4:partitions=all",
            ],
        ),
        (
            "base_slices",
            160,
            96,
            MAND,
            &[
                "-profile:v",
                "baseline",
                "-x264-params",
                "cabac=0:slices=5:constrained-intra=1",
            ],
        ),
        (
            "main",
            176,
            144,
            MAND,
            &[
                "-profile:v",
                "main",
                "-x264-params",
                "bframes=3:ref=4:partitions=all:8x8dct=0",
            ],
        ),
        (
            "main_temporal",
            176,
            144,
            MAND,
            &[
                "-profile:v",
                "main",
                "-x264-params",
                "bframes=3:direct=temporal:weightb=1:b-pyramid=none",
            ],
        ),
        (
            "high",
            176,
            144,
            MAND,
            &[
                "-profile:v",
                "high",
                "-preset",
                "slow",
                "-x264-params",
                "bframes=3:b-pyramid=normal:ref=6",
            ],
        ),
        (
            "high_8x8_spatial",
            208,
            112,
            MAND,
            &[
                "-profile:v",
                "high",
                "-x264-params",
                "direct=spatial:8x8dct=1:ref=3:bframes=4",
            ],
        ),
        (
            "high_cqm",
            96,
            80,
            TEST,
            &["-profile:v", "high", "-x264-params", "cqm=flat:bframes=2"],
        ),
        (
            "high_cqm_jvt",
            96,
            80,
            TEST,
            &[
                "-profile:v",
                "high",
                "-x264-params",
                "cqm=jvt:bframes=2:qp=18",
            ],
        ),
        (
            "high_crop_odd",
            98,
            66,
            TEST,
            &["-profile:v", "high", "-x264-params", "bframes=2"],
        ),
        (
            "high_hq",
            128,
            96,
            MAND,
            &["-profile:v", "high", "-preset", "veryslow", "-crf", "12"],
        ),
        (
            "high_lq",
            128,
            96,
            MAND,
            &[
                "-profile:v",
                "high",
                "-crf",
                "42",
                "-x264-params",
                "bframes=3",
            ],
        ),
        (
            "high_nodeblock",
            96,
            64,
            TEST,
            &[
                "-profile:v",
                "high",
                "-x264-params",
                "no-deblock=1:bframes=2",
            ],
        ),
        (
            "high_deblock_off_pos",
            96,
            64,
            TEST,
            &[
                "-profile:v",
                "high",
                "-x264-params",
                "deblock=6,6:bframes=2",
            ],
        ),
        (
            "high_weightp",
            96,
            64,
            "mandelbrot=size=SIZE:rate=25,fade=t=in:st=0:d=1,format=yuv420p",
            &[
                "-profile:v",
                "high",
                "-x264-params",
                "weightp=2:bframes=0:ref=4",
            ],
        ),
        (
            "high_intra_refresh",
            96,
            64,
            TEST,
            &[
                "-profile:v",
                "high",
                "-x264-params",
                "intra-refresh=1:bframes=0",
            ],
        ),
        (
            "high_lowres",
            32,
            16,
            TEST,
            &["-profile:v", "high", "-x264-params", "bframes=2"],
        ),
    ];
    for &(name, w, h, src, args) in cases {
        check(name, w, h, src, 20, args);
    }
}
