//! Micro-benchmarks for `rust-motion-h264dec`.
//!
//! Measures whole-stream Annex-B decoding (NAL parsing, CAVLC/CABAC entropy decoding, intra/inter
//! prediction, inverse transforms, deblocking, DPB output) and reports throughput in pictures:
//!
//! - three of the crate's own x264 fixtures (`tests/fixtures`): Baseline CAVLC 96x64, Main CABAC
//!   96x64 and High with B-frames 176x144;
//! - two larger 320x240 streams (8 pictures each) produced at setup time by the workspace's own
//!   `rust-motion-h264enc` from deterministic panned-texture content: Baseline/CAVLC I+P and
//!   High/CABAC with B-frames.
//!
//! Each iteration feeds the full stream to one reused decoder and flushes it (which resets the
//! reference state, so the next iteration starts again at the IDR).
//!
//! Run with: `cargo bench -p rust-motion-h264dec --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_h264dec::Decoder;
use rust_motion_h264enc::{Encoder, EncoderConfig, Profile, RateControl, YuvFrame};

const BASELINE_CAVLC_96X64: &[u8] = include_bytes!("../tests/fixtures/baseline_cavlc_96x64.h264");
const MAIN_CABAC_96X64: &[u8] = include_bytes!("../tests/fixtures/main_cabac_ip_96x64.h264");
const HIGH_B_176X144: &[u8] = include_bytes!("../tests/fixtures/high_b_spatial_176x144.h264");

const W: usize = 320;
const H: usize = 240;
const FRAMES: usize = 8;

/// A smoothed LCG texture of `w x h` 8-bit samples.
fn texture(w: usize, h: usize, seed: u32) -> Vec<u8> {
    let mut s = seed;
    let noise: Vec<i32> = (0..w * h)
        .map(|_| {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((s >> 8) & 255) as i32
        })
        .collect();
    let mut out = vec![0u8; w * h];
    for y in 0..h {
        for x in 0..w {
            let sum = noise[y * w + x]
                + noise[y * w + (x + 1) % w]
                + noise[((y + 1) % h) * w + x]
                + noise[((y + 1) % h) * w + (x + 1) % w];
            let ramp = ((x * 96) / w + (y * 64) / h) as i32;
            out[y * w + x] = (sum / 8 + ramp + 32).clamp(0, 255) as u8;
        }
    }
    out
}

/// Encode `FRAMES` pictures panning over a texture with the workspace H.264 encoder.
fn synthetic_stream(profile: Profile, bframes: u8) -> Vec<u8> {
    let (tw, th) = (W + 64, H + 64);
    let ty = texture(tw, th, 1);
    let tc = texture(tw / 2, th / 2, 2);
    let crop = |src: &[u8], sw: usize, w: usize, h: usize, ox: usize, oy: usize| {
        let mut p = Vec::with_capacity(w * h);
        for y in 0..h {
            p.extend_from_slice(&src[(y + oy) * sw + ox..][..w]);
        }
        p
    };
    let mut cfg = EncoderConfig::new(W as u32, H as u32, 30, 1);
    cfg.profile = profile;
    cfg.bframes = bframes;
    cfg.rate = RateControl::Qp(26);
    cfg.threads = 1;
    cfg.scenecut = false;
    let mut enc = Encoder::new(cfg).expect("valid encoder config");
    let mut stream = Vec::new();
    for t in 0..FRAMES {
        let (ox, oy) = (3 * t, 2 * t);
        let y = crop(&ty, tw, W, H, ox, oy);
        let u = crop(&tc, tw / 2, W / 2, H / 2, ox / 2, oy / 2);
        let v = crop(&tc, tw / 2, W / 2, H / 2, oy / 2, ox / 2);
        let frame = YuvFrame {
            y: &y,
            u: &u,
            v: &v,
            y_stride: W,
            uv_stride: W / 2,
        };
        for p in enc.encode(&frame, t as i64).expect("frame fits") {
            stream.extend_from_slice(&p.data);
        }
    }
    for p in enc.flush() {
        stream.extend_from_slice(&p.data);
    }
    stream
}

/// Decode a whole Annex-B stream and flush; returns the number of output pictures.
fn decode_all(dec: &mut Decoder, stream: &[u8]) -> usize {
    let mut n = dec.decode(stream, 0).expect("stream decodes").len();
    n += dec.flush().len();
    n
}

fn h264dec(c: &mut Criterion) {
    let mut group = c.benchmark_group("h264dec");

    let synth_baseline = synthetic_stream(Profile::Baseline, 0);
    let synth_high_b = synthetic_stream(Profile::High, 2);

    let cases: [(&str, &[u8]); 5] = [
        ("decode_fixture_baseline_cavlc_96x64", BASELINE_CAVLC_96X64),
        ("decode_fixture_main_cabac_96x64", MAIN_CABAC_96X64),
        ("decode_fixture_high_bframes_176x144", HIGH_B_176X144),
        ("decode_synth_baseline_cavlc_320x240", &synth_baseline),
        ("decode_synth_high_cabac_bframes_320x240", &synth_high_b),
    ];
    for (name, stream) in cases {
        let mut dec = Decoder::new();
        let pictures = decode_all(&mut dec, stream);
        assert!(pictures > 0, "{name}: no pictures decoded");
        group.throughput(Throughput::Elements(pictures as u64));
        group.bench_function(name, |b| {
            b.iter(|| black_box(decode_all(&mut dec, black_box(stream))))
        });
    }

    group.finish();
}

criterion_group!(benches, h264dec);
criterion_main!(benches);
