//! Micro-benchmarks for `rust-motion-mxf`.
//!
//! Works in memory on a synthetic OP1a clip written by the crate itself: 100 ProRes-shaped
//! pictures (64x36 descriptor, 16–24 KiB payloads) at 25 fps interleaved with 16-bit stereo PCM
//! (48 kHz, 4 s), with start timecode and index tables. Measured:
//!
//! - writing the clip with `MxfWriter` (KLV, header metadata, index tables, partitions);
//! - `open` (partition / primer / header metadata / index parsing and track resolution);
//! - reading every picture sample back via `MxfFile::read_sample`;
//! - `read_pcm` of the whole sound track (PCM decode to planar f32);
//! - `encode_pcm` of 4 s of 24-bit stereo audio (planar f32 to interleaved little-endian).
//!
//! Run with: `cargo bench -p rust-motion-mxf --bench micro`

use std::hint::black_box;
use std::io::Cursor;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_mxf::{
    encode_pcm, open, FrameInfo, MxfWriter, PackageIds, Pattern, PictureCoding, PictureDesc,
    Rational, SoundDesc, StartTimecode, TrackKind, WriterConfig,
};

const PICTURES: usize = 100;
const RATE: u32 = 48_000;
/// Sound sample frames per 25 fps edit unit.
const SPF: usize = RATE as usize / 25;

/// ProRes-shaped picture `i`: frame-size header + `icpf` + deterministic filler.
fn picture(i: usize) -> Vec<u8> {
    let len = 16 * 1024 + (i * 811) % (8 * 1024);
    let mut v = Vec::with_capacity(len);
    v.extend_from_slice(&(len as u32).to_be_bytes());
    v.extend_from_slice(b"icpf");
    let mut s = i as u32 | 1;
    while v.len() < len {
        s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        v.push((s >> 24) as u8);
    }
    v
}

/// One edit unit of 16-bit stereo PCM.
fn pcm16(unit: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(SPF * 4);
    for k in 0..SPF {
        let t = (unit * SPF + k) as f32 / RATE as f32;
        let s = ((std::f32::consts::TAU * 440.0 * t).sin() * 12_000.0) as i16;
        v.extend_from_slice(&s.to_le_bytes());
        v.extend_from_slice(&(-s).to_le_bytes());
    }
    v
}

fn config() -> WriterConfig {
    let rate = Rational::new(25, 1);
    let mut cfg = WriterConfig::new(
        Pattern::Op1a,
        rate,
        PackageIds::from_seed("bench", "Bench Clip"),
    );
    cfg.picture = Some(PictureDesc::new(
        PictureCoding::ProRes { profile: 3 },
        64,
        36,
    ));
    cfg.sound = vec![SoundDesc {
        sample_rate: RATE,
        channels: 2,
        bits: 16,
    }];
    cfg.timecode = Some(StartTimecode {
        frames: 90_000,
        rate,
        drop_frame: false,
    });
    cfg
}

fn write_clip(pictures: &[Vec<u8>], sound: &[Vec<u8>]) -> Vec<u8> {
    let mut w = MxfWriter::new(Cursor::new(Vec::new()), config()).expect("writer");
    for (p, s) in pictures.iter().zip(sound) {
        w.push_picture(p, FrameInfo::intra()).expect("picture");
        w.push_sound(0, s).expect("sound");
    }
    w.finish().expect("finish").into_inner()
}

fn mxf(c: &mut Criterion) {
    let mut group = c.benchmark_group("mxf");

    let pictures: Vec<Vec<u8>> = (0..PICTURES).map(picture).collect();
    let sound: Vec<Vec<u8>> = (0..PICTURES).map(pcm16).collect();
    let essence: u64 = pictures.iter().chain(&sound).map(|v| v.len() as u64).sum();

    group.throughput(Throughput::Bytes(essence));
    group.bench_function("write_op1a_100_pictures_pcm", |b| {
        b.iter(|| black_box(write_clip(black_box(&pictures), &sound).len()))
    });

    let file = write_clip(&pictures, &sound);
    group.throughput(Throughput::Bytes(file.len() as u64));
    group.bench_function("open_op1a_100_pictures_pcm", |b| {
        b.iter(|| black_box(open(black_box(&file)).expect("opens").tracks.len()))
    });

    let m = open(&file).expect("opens");
    let v = m.track_of_kind(TrackKind::Picture).expect("picture track");
    let a = m.track_of_kind(TrackKind::Sound).expect("sound track");
    assert_eq!(m.tracks[v].samples.len(), PICTURES);

    let picture_bytes: u64 = pictures.iter().map(|p| p.len() as u64).sum();
    group.throughput(Throughput::Bytes(picture_bytes));
    group.bench_function("read_all_picture_samples", |b| {
        b.iter(|| {
            let mut n = 0;
            for i in 0..PICTURES {
                n += m.read_sample(&file, v, i).expect("sample").len();
            }
            black_box(n)
        })
    });

    let frames = PICTURES * SPF;
    group.throughput(Throughput::Elements(frames as u64));
    group.bench_function("read_pcm_4s_stereo16", |b| {
        b.iter(|| black_box(m.read_pcm(&file, a, 0, frames).expect("pcm")[0].len()))
    });

    let planar: Vec<Vec<f32>> = (0..2)
        .map(|c| {
            (0..frames)
                .map(|k| (k as f32 * 0.013 + c as f32).sin() * 0.8)
                .collect()
        })
        .collect();
    group.bench_function("encode_pcm_4s_stereo24", |b| {
        b.iter(|| black_box(encode_pcm(black_box(&planar), 24).len()))
    });

    group.finish();
}

criterion_group!(benches, mxf);
criterion_main!(benches);
