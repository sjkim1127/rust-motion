//! Micro-benchmarks for `rust-motion-gif`.
//!
//! One case encodes flat frames in which a small block moves (exact colours, small changed
//! rectangles); the other encodes a gradient, which has to be quantized and dithered.
//! Run with: `cargo bench -p rust-motion-gif --bench micro`

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_gif::GifEncoder;
use std::hint::black_box;

const W: u32 = 160;
const H: u32 = 120;
const FRAMES: u32 = 8;

fn frames(colour: impl Fn(u32, u32, u32) -> [u8; 3]) -> Vec<Vec<u8>> {
    (0..FRAMES)
        .map(|frame| {
            (0..W * H)
                .flat_map(|i| {
                    let [red, green, blue] = colour(i % W, i / W, frame);
                    [red, green, blue, 255]
                })
                .collect()
        })
        .collect()
}

fn encode(frames: &[Vec<u8>]) -> Vec<u8> {
    let mut encoder = GifEncoder::new(Vec::new(), W, H, 25, 1).unwrap();
    for frame in frames {
        encoder.write_frame(black_box(frame)).unwrap();
    }
    encoder.finish().unwrap()
}

fn bench(criterion: &mut Criterion) {
    let moving_block = frames(|x, y, frame| {
        let inside = x.abs_diff(20 + frame * 12) < 16 && y.abs_diff(60) < 16;
        if inside {
            [240, 200, 40]
        } else {
            [16, 20, 32]
        }
    });
    let gradient = frames(|x, y, frame| [(x + frame) as u8, (y * 2) as u8, 160]);

    let mut group = criterion.benchmark_group("gif_encode");
    group.throughput(Throughput::Elements(u64::from(W * H * FRAMES)));
    group.bench_function("moving_block", |b| b.iter(|| encode(&moving_block)));
    group.bench_function("gradient", |b| b.iter(|| encode(&gradient)));
    group.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
