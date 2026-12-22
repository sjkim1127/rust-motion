//! Micro-benchmarks for `rust-motion-rmlc`.
//!
//! Measures intra frame encode/decode and a short delta-coded sequence on deterministic
//! synthetic RGBA content. Run with: `cargo bench -p rust-motion-rmlc --bench micro`

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_rmlc::{FrameDecoder, FrameEncoder, FrameType};
use std::hint::black_box;

const W: u32 = 160;
const H: u32 = 120;
const FRAMES: u32 = 4;

fn frame(frame: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((W * H * 4) as usize);
    for y in 0..H {
        for x in 0..W {
            let block = ((x / 16 + y / 12) % 2) as u8;
            let r = (x * 255 / (W - 1)) as u8;
            let g = (y * 255 / (H - 1)) as u8;
            let b = block * 200 + frame as u8 * 4;
            let a = 255u8.saturating_sub(((x + y + frame) % 32) as u8);
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }
    rgba
}

fn intra_packet() -> (Vec<u8>, rust_motion_rmlc::EncodedFrame) {
    let input = frame(0);
    let mut encoder = FrameEncoder::new(W, H).unwrap();
    let encoded = encoder.encode(&input).unwrap();
    assert_eq!(encoded.frame_type, FrameType::Intra);
    (input, encoded)
}

fn delta_sequence() -> Vec<rust_motion_rmlc::EncodedFrame> {
    let mut encoder = FrameEncoder::new(W, H).unwrap();
    (0..FRAMES)
        .map(|index| encoder.encode(&frame(index)).unwrap())
        .collect()
}

fn benches(criterion: &mut Criterion) {
    let pixels = u64::from(W) * u64::from(H);
    let (intra_input, intra_encoded) = intra_packet();
    let packets = delta_sequence();

    let mut group = criterion.benchmark_group("rmlc");
    group.throughput(Throughput::Elements(pixels));

    group.bench_function("encode_intra", |bench| {
        bench.iter(|| {
            let mut encoder = FrameEncoder::new(W, H).unwrap();
            black_box(encoder.encode(black_box(&intra_input)).unwrap())
        });
    });

    group.bench_function("decode_intra", |bench| {
        bench.iter(|| {
            let mut decoder = FrameDecoder::new(W, H).unwrap();
            black_box(
                decoder
                    .decode(intra_encoded.frame_type, &intra_encoded.payload)
                    .unwrap(),
            )
        });
    });

    group.bench_function("encode_sequence", |bench| {
        bench.iter(|| {
            let mut encoder = FrameEncoder::new(W, H).unwrap();
            for index in 0..FRAMES {
                black_box(encoder.encode(&frame(index)).unwrap());
            }
        });
    });

    group.bench_function("decode_sequence", |bench| {
        bench.iter(|| {
            let mut decoder = FrameDecoder::new(W, H).unwrap();
            for packet in &packets {
                black_box(decoder.decode(packet.frame_type, &packet.payload).unwrap());
            }
        });
    });

    group.finish();
}

criterion_group!(benches_group, benches);
criterion_main!(benches_group);
