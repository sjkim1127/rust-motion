//! Micro-benchmarks for `rust-motion-cfb`.
//!
//! Measures laying out a compound file with the writer (an AAF-like tree of
//! many small mini-stream entries, and one large regular stream), parsing a
//! file's header, FAT, mini FAT and directory, and reading streams back
//! through the sector and mini-sector chains.
//!
//! Run with: `cargo bench -p rust-motion-cfb --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, BatchSize, Criterion, Throughput};
use rust_motion_cfb::{CompoundFile, Version, Writer};

/// Storages in the AAF-like tree, each with one small "properties" stream.
const SMALL_NODES: usize = 512;
/// Size of the single large stream (regular sectors).
const BIG_STREAM: usize = 4 << 20;

fn pattern(n: usize, seed: u32) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        })
        .collect()
}

/// Many storages, each holding one sub-4 KiB stream (lives in the mini stream).
fn small_tree(version: Version) -> (Writer, Vec<String>, usize) {
    let mut w = Writer::new(version);
    let mut paths = Vec::with_capacity(SMALL_NODES);
    let mut bytes = 0;
    for i in 0..SMALL_NODES {
        let name = format!("Mobs-1901{{{i:x}}}");
        let s = w.storage(Writer::ROOT, &name, [3; 16]).expect("storage");
        let len = 64 + (i * 37) % 3000;
        bytes += len;
        w.stream(s, "properties", pattern(len, i as u32))
            .expect("stream");
        paths.push(format!("{name}/properties"));
    }
    (w, paths, bytes)
}

fn big_stream(version: Version) -> Writer {
    let mut w = Writer::new(version);
    w.stream(Writer::ROOT, "Essence", pattern(BIG_STREAM, 9))
        .expect("stream");
    w
}

fn cfb(c: &mut Criterion) {
    let mut group = c.benchmark_group("cfb");

    let (tree, paths, tree_bytes) = small_tree(Version::V4);
    group.throughput(Throughput::Bytes(tree_bytes as u64));
    group.bench_function("write_512_small_streams_v4", |b| {
        b.iter_batched(
            || tree.clone(),
            |w| black_box(w.finish()),
            BatchSize::LargeInput,
        )
    });

    let big = big_stream(Version::V3);
    group.throughput(Throughput::Bytes(BIG_STREAM as u64));
    group.bench_function("write_4mib_stream_v3", |b| {
        b.iter_batched(
            || big.clone(),
            |w| black_box(w.finish()),
            BatchSize::LargeInput,
        )
    });

    let tree_file = tree.clone().finish();
    group.throughput(Throughput::Bytes(tree_file.len() as u64));
    group.bench_function("open_512_entries_v4", |b| {
        b.iter(|| black_box(CompoundFile::open(black_box(&tree_file)).expect("open")))
    });

    let cf = CompoundFile::open(&tree_file).expect("open");
    group.throughput(Throughput::Bytes(tree_bytes as u64));
    group.bench_function("read_path_512_mini_streams", |b| {
        b.iter(|| {
            let mut total = 0;
            for p in &paths {
                total += cf.read_path(black_box(p)).expect("read").len();
            }
            black_box(total)
        })
    });

    let big_file = big.finish();
    let big_cf = CompoundFile::open(&big_file).expect("open");
    let id = big_cf.find("Essence").expect("find");
    group.throughput(Throughput::Bytes(BIG_STREAM as u64));
    group.bench_function("read_4mib_stream_v3", |b| {
        b.iter(|| black_box(big_cf.read(black_box(id)).expect("read")))
    });

    group.finish();
}

criterion_group!(benches, cfb);
criterion_main!(benches);
