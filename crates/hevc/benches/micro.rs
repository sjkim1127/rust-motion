//! Micro-benchmarks for `rust-motion-hevc`.
//!
//! The crate has no fixture of its own and the workspace has no HEVC encoder, so the input is the
//! small libx265 clip that already lives in the repository for the rasterizer tests
//! (`crates/rasterizer/tests/fixtures/hevc_64x48_10fps.mp4`: 64x48, 10 pictures, Main, IDR every
//! 5 pictures). The bench pulls the `hvcC` record and the `mdat` payload (4-byte length-prefixed
//! NAL units) out of the MP4 with a minimal box walk, then measures:
//!
//! - whole-clip decoding (CABAC, intra/inter prediction, transforms, deblocking, SAO, DPB) on the
//!   calling thread and with the default worker pool, throughput in pictures;
//! - the same in draft mode (in-loop filters skipped on non-reference pictures);
//! - VPS/SPS/PPS parsing (emulation-prevention removal + `Vps/Sps/Pps::parse`);
//! - decoder configuration from the `hvcC` record.
//!
//! The pictures are tiny, so the decode numbers are dominated by per-picture overhead rather than
//! per-sample work; they are useful for regressions, not as a pixel-rate figure.
//!
//! Run with: `cargo bench -p rust-motion-hevc --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_bitstream::unescape_rbsp;
use rust_motion_hevc::params::{Pps, Sps, Vps};
use rust_motion_hevc::Decoder;

const CLIP_MP4: &[u8] = include_bytes!("../../rasterizer/tests/fixtures/hevc_64x48_10fps.mp4");

/// `(type, payload)` of the ISO-BMFF boxes directly inside `data`.
fn boxes(data: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos + 8 <= data.len() {
        let size = u32::from_be_bytes(data[pos..pos + 4].try_into().expect("4 bytes")) as usize;
        let kind: [u8; 4] = data[pos + 4..pos + 8].try_into().expect("4 bytes");
        let (header, size) = match size {
            0 => (8, data.len() - pos),
            1 => {
                let large =
                    u64::from_be_bytes(data[pos + 8..pos + 16].try_into().expect("8 bytes"));
                (16, large as usize)
            }
            n => (8, n),
        };
        if size < header || pos + size > data.len() {
            break;
        }
        out.push((kind, &data[pos + header..pos + size]));
        pos += size;
    }
    out
}

/// `(hvcC payload, mdat payload)` of the fixture.
fn split_mp4(mp4: &[u8]) -> (&[u8], &[u8]) {
    let top = boxes(mp4);
    let mdat = top
        .iter()
        .find(|(k, _)| k == b"mdat")
        .map(|(_, p)| *p)
        .expect("mdat box");
    let moov = top
        .iter()
        .find(|(k, _)| k == b"moov")
        .map(|(_, p)| *p)
        .expect("moov box");
    // The hvcC box is nested deep inside stsd; locate it by its type and use its size field.
    let at = moov
        .windows(4)
        .position(|w| w == b"hvcC")
        .expect("hvcC box");
    let size = u32::from_be_bytes(moov[at - 4..at].try_into().expect("4 bytes")) as usize;
    (&moov[at + 4..at - 4 + size], mdat)
}

/// The VPS, SPS and PPS NAL units (with their 2-byte headers) from an `hvcC` record.
fn param_sets(hvcc: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut out = Vec::new();
    let mut pos = 23;
    for _ in 0..hvcc[22] {
        let n = u16::from_be_bytes([hvcc[pos + 1], hvcc[pos + 2]]) as usize;
        pos += 3;
        for _ in 0..n {
            let len = u16::from_be_bytes([hvcc[pos], hvcc[pos + 1]]) as usize;
            let nal = &hvcc[pos + 2..pos + 2 + len];
            out.push(((nal[0] >> 1) & 0x3f, nal.to_vec()));
            pos += 2 + len;
        }
    }
    out
}

fn decode_all(dec: &mut Decoder, mdat: &[u8]) -> usize {
    let mut n = dec.decode(mdat, 0).expect("clip decodes").len();
    n += dec.flush().len();
    n
}

fn hevc(c: &mut Criterion) {
    let mut group = c.benchmark_group("hevc");
    let (hvcc, mdat) = split_mp4(CLIP_MP4);

    let mut single = Decoder::with_threads(1);
    single.configure_hvcc(hvcc).expect("valid hvcC");
    let pictures = decode_all(&mut single, mdat);
    assert_eq!(pictures, 10, "fixture holds 10 pictures");

    group.throughput(Throughput::Elements(pictures as u64));
    group.bench_function("decode_64x48_10f_1thread", |b| {
        b.iter(|| black_box(decode_all(&mut single, black_box(mdat))))
    });

    let mut pooled = Decoder::from_hvcc(hvcc).expect("valid hvcC");
    group.bench_function("decode_64x48_10f_default_threads", |b| {
        b.iter(|| black_box(decode_all(&mut pooled, black_box(mdat))))
    });

    let mut draft = Decoder::with_threads(1);
    draft.configure_hvcc(hvcc).expect("valid hvcC");
    draft.set_draft(true);
    group.bench_function("decode_64x48_10f_1thread_draft", |b| {
        b.iter(|| black_box(decode_all(&mut draft, black_box(mdat))))
    });

    let sets = param_sets(hvcc);
    group.throughput(Throughput::Elements(sets.len() as u64));
    group.bench_function("parse_vps_sps_pps", |b| {
        b.iter(|| {
            let mut ok = 0;
            for (kind, nal) in &sets {
                let rbsp = unescape_rbsp(&nal[2..]);
                ok += match kind {
                    32 => Vps::parse(&rbsp).is_ok(),
                    33 => Sps::parse(&rbsp).is_ok(),
                    34 => Pps::parse(&rbsp).is_ok(),
                    _ => false,
                } as usize;
            }
            black_box(ok)
        })
    });

    group.throughput(Throughput::Bytes(hvcc.len() as u64));
    let mut cfg_dec = Decoder::with_threads(1);
    group.bench_function("configure_hvcc", |b| {
        b.iter(|| black_box(cfg_dec.configure_hvcc(black_box(hvcc)).is_ok()))
    });

    group.finish();
}

criterion_group!(benches, hevc);
criterion_main!(benches);
