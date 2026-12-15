//! Micro-benchmarks for `rust-motion-bitstream`.
//!
//! Measures the bit-level primitives every video codec in the workspace sits on: fixed-width
//! and Exp-Golomb reads and writes, RBSP emulation-prevention escaping and unescaping, Annex-B
//! NAL splitting and CRC-32. Inputs are deterministic (LCG-generated) and built outside the
//! timed loops.
//!
//! Run with: `cargo bench -p rust-motion-bitstream --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_bitstream::{annexb_nals, crc32, escape_rbsp, unescape_rbsp, BitReader, BitWriter};

/// Number of symbols written / read by the bit-level benchmarks.
const SYMBOLS: usize = 16 * 1024;

struct Lcg(u64);

impl Lcg {
    fn next_u32(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as u32
    }
}

/// Small, skewed values like the syntax elements of a slice (mostly short codes).
fn ue_values() -> Vec<u32> {
    let mut rng = Lcg(1);
    (0..SYMBOLS)
        .map(|_| {
            let r = rng.next_u32();
            r >> (20 + r % 12)
        })
        .collect()
}

/// Random bytes with a sprinkling of zero runs so escaping has work to do.
fn payload(len: usize) -> Vec<u8> {
    let mut rng = Lcg(7);
    (0..len)
        .map(|_| {
            let r = rng.next_u32();
            if r.is_multiple_of(5) {
                0
            } else {
                (r >> 8) as u8
            }
        })
        .collect()
}

fn bitstream(c: &mut Criterion) {
    let mut group = c.benchmark_group("bitstream");

    let values = ue_values();
    let fixed: Vec<(u32, u32)> = {
        let mut rng = Lcg(3);
        (0..SYMBOLS)
            .map(|_| {
                let n = 1 + rng.next_u32() % 24;
                (rng.next_u32() & ((1 << n) - 1), n)
            })
            .collect()
    };

    group.throughput(Throughput::Elements(SYMBOLS as u64));
    group.bench_function("write_bits_ue_se_16k", |b| {
        b.iter(|| {
            let mut w = BitWriter::new();
            for (&v, &(f, n)) in values.iter().zip(&fixed) {
                w.write_ue(v);
                w.write_se(v as i32 - 64);
                w.write_bits(f, n);
            }
            w.rbsp_trailing();
            black_box(w.finish())
        })
    });

    let encoded = {
        let mut w = BitWriter::new();
        for (&v, &(f, n)) in values.iter().zip(&fixed) {
            w.write_ue(v);
            w.write_se(v as i32 - 64);
            w.write_bits(f, n);
        }
        w.rbsp_trailing();
        w.finish()
    };
    group.bench_function("read_bits_ue_se_16k", |b| {
        b.iter(|| {
            let mut r = BitReader::new(black_box(&encoded));
            let mut acc = 0i64;
            for &(_, n) in &fixed {
                acc += i64::from(r.read_ue().unwrap_or(0));
                acc += i64::from(r.read_se().unwrap_or(0));
                acc += i64::from(r.read_bits(n).unwrap_or(0));
            }
            black_box(acc)
        })
    });

    let raw = payload(256 * 1024);
    let escaped = escape_rbsp(&raw);
    group.throughput(Throughput::Bytes(raw.len() as u64));
    group.bench_function("escape_rbsp_256k", |b| {
        b.iter(|| black_box(escape_rbsp(black_box(&raw))))
    });
    group.throughput(Throughput::Bytes(escaped.len() as u64));
    group.bench_function("unescape_rbsp_256k", |b| {
        b.iter(|| black_box(unescape_rbsp(black_box(&escaped))))
    });

    // 256 NAL units of ~1 KiB each behind 4-byte start codes.
    let stream: Vec<u8> = {
        let mut s = Vec::new();
        for i in 0..256 {
            s.extend_from_slice(&[0, 0, 0, 1, 0x41 + (i % 2) as u8]);
            s.extend_from_slice(&escape_rbsp(&payload(1000 + i * 3)));
        }
        s
    };
    group.throughput(Throughput::Bytes(stream.len() as u64));
    group.bench_function("annexb_nals_256_units", |b| {
        b.iter(|| black_box(annexb_nals(black_box(&stream)).len()))
    });

    group.throughput(Throughput::Bytes(raw.len() as u64));
    group.bench_function("crc32_256k", |b| {
        b.iter(|| black_box(crc32(black_box(&raw))))
    });

    group.finish();
}

criterion_group!(benches, bitstream);
criterion_main!(benches);
