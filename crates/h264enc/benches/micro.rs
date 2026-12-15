//! Micro-benchmarks for `rust-motion-h264enc`.
//!
//! Measures the encoder on deterministic synthetic 320x240 4:2:0 content (a smoothed LCG texture
//! panned by a few pixels per frame, so motion search has real work): IDR-only High/CABAC
//! pictures, steady-state P pictures for High/CABAC and Baseline/CAVLC, a short IBBP GOP from a
//! fresh encoder (construction + lookahead + B-frames + flush), and the 4x4 / 8x8 forward
//! transform + quantise + dequantise + inverse transform kernels. All encodes run single-threaded
//! (`threads = 1`) so results do not depend on the core count.
//!
//! Run with: `cargo bench -p rust-motion-h264enc --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_h264enc::transform::{
    dequant4, dequant8, fdct4, fdct8, idct4, idct8, quant4, quant8, Deadzone, QuantTables,
};
use rust_motion_h264enc::{Encoder, EncoderConfig, Profile, RateControl, YuvFrame};

const W: usize = 320;
const H: usize = 240;
/// Distinct input pictures cycled through by the steady-state benchmarks.
const CLIP: usize = 8;

struct Lcg(u32);

impl Lcg {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0 >> 8
    }
}

/// A smoothed random texture of `w x h` 8-bit samples.
fn texture(w: usize, h: usize, seed: u32) -> Vec<u8> {
    let mut rng = Lcg(seed);
    let noise: Vec<i32> = (0..w * h).map(|_| (rng.next() & 255) as i32).collect();
    let mut out = vec![0u8; w * h];
    for y in 0..h {
        for x in 0..w {
            let mut sum = 0;
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1), (2, 1), (1, 2)] {
                sum += noise[((y + dy) % h) * w + (x + dx) % w];
            }
            let ramp = ((x * 96) / w + (y * 64) / h) as i32;
            out[y * w + x] = (sum / 6 / 2 + ramp + 32).clamp(0, 255) as u8;
        }
    }
    out
}

struct Planes {
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
}

impl Planes {
    fn frame(&self) -> YuvFrame<'_> {
        YuvFrame {
            y: &self.y,
            u: &self.u,
            v: &self.v,
            y_stride: W,
            uv_stride: W / 2,
        }
    }
}

/// `CLIP` pictures panning across a larger texture by (3, 2) luma samples per frame.
fn clip() -> Vec<Planes> {
    let (tw, th) = (W + 64, H + 64);
    let ty = texture(tw, th, 1);
    let tu = texture(tw / 2, th / 2, 2);
    let tv = texture(tw / 2, th / 2, 3);
    (0..CLIP)
        .map(|t| {
            let (ox, oy) = (3 * t, 2 * t);
            let crop = |src: &[u8], sw: usize, w: usize, h: usize, ox: usize, oy: usize| {
                let mut p = Vec::with_capacity(w * h);
                for y in 0..h {
                    p.extend_from_slice(&src[(y + oy) * sw + ox..][..w]);
                }
                p
            };
            Planes {
                y: crop(&ty, tw, W, H, ox, oy),
                u: crop(&tu, tw / 2, W / 2, H / 2, ox / 2, oy / 2),
                v: crop(&tv, tw / 2, W / 2, H / 2, ox / 2, oy / 2),
            }
        })
        .collect()
}

fn config(profile: Profile, keyint: u32, bframes: u8, rate: RateControl) -> EncoderConfig {
    let mut cfg = EncoderConfig::new(W as u32, H as u32, 30, 1);
    cfg.profile = profile;
    cfg.keyint = keyint;
    cfg.bframes = bframes;
    cfg.rate = rate;
    cfg.threads = 1;
    cfg.scenecut = false;
    cfg
}

fn h264enc(c: &mut Criterion) {
    let mut group = c.benchmark_group("h264enc");
    let frames = clip();

    group.throughput(Throughput::Elements(1));
    for (name, profile, keyint) in [
        ("encode_idr_high_cabac_320x240", Profile::High, 1),
        ("encode_p_high_cabac_320x240", Profile::High, 100_000),
        (
            "encode_p_baseline_cavlc_320x240",
            Profile::Baseline,
            100_000,
        ),
    ] {
        let mut enc = Encoder::new(config(profile, keyint, 0, RateControl::Qp(26)))
            .expect("valid encoder config");
        // Prime the encoder so the P benchmarks start from a coded reference picture.
        enc.encode(&frames[0].frame(), 0).expect("frame fits");
        let mut pts = 1i64;
        group.bench_function(name, |b| {
            b.iter(|| {
                let f = &frames[pts as usize % CLIP];
                let packets = enc.encode(&f.frame(), pts).expect("frame fits");
                pts += 1;
                black_box(packets.len())
            })
        });
    }

    group.throughput(Throughput::Elements(CLIP as u64));
    group.bench_function("encode_gop8_ibbp_crf_320x240", |b| {
        b.iter(|| {
            let mut enc = Encoder::new(config(Profile::High, 250, 2, RateControl::Crf(23.0)))
                .expect("valid encoder config");
            let mut bytes = 0;
            for (i, f) in frames.iter().enumerate() {
                for p in enc.encode(&f.frame(), i as i64).expect("frame fits") {
                    bytes += p.data.len();
                }
            }
            for p in enc.flush() {
                bytes += p.data.len();
            }
            black_box(bytes)
        })
    });

    // Residual blocks: luma texture minus a flat predictor, like an intra/inter residual.
    let qt = QuantTables::new();
    let luma = &frames[0].y;
    let blocks4: Vec<[i32; 16]> = (0..1024)
        .map(|i| {
            let (bx, by) = ((i % 80) * 4, (i / 80) * 4);
            std::array::from_fn(|k| luma[(by + k / 4) * W + bx + k % 4] as i32 - 128)
        })
        .collect();
    let blocks8: Vec<[i32; 64]> = (0..256)
        .map(|i| {
            let (bx, by) = ((i % 40) * 8, (i / 40) * 8);
            std::array::from_fn(|k| luma[(by + k / 8) * W + bx + k % 8] as i32 - 128)
        })
        .collect();

    group.throughput(Throughput::Elements(blocks4.len() as u64));
    group.bench_function("transform4x4_quant_roundtrip_1024_blocks", |b| {
        b.iter(|| {
            let mut acc = 0i64;
            for blk in &blocks4 {
                let mut c = fdct4(black_box(blk));
                quant4(&mut c, &qt, 26, Deadzone::INTER, false);
                dequant4(&mut c, &qt, 26, false);
                acc += idct4(&c)[5] as i64;
            }
            black_box(acc)
        })
    });

    group.throughput(Throughput::Elements(blocks8.len() as u64));
    group.bench_function("transform8x8_quant_roundtrip_256_blocks", |b| {
        b.iter(|| {
            let mut acc = 0i64;
            for blk in &blocks8 {
                let mut c = fdct8(black_box(blk));
                quant8(&mut c, &qt, 26, Deadzone::INTER);
                dequant8(&mut c, &qt, 26);
                acc += idct8(&c)[9] as i64;
            }
            black_box(acc)
        })
    });

    group.finish();
}

criterion_group!(benches, h264enc);
criterion_main!(benches);
