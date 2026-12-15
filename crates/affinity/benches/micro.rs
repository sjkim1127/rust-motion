//! Micro-benchmarks for `rust-motion-affinity`.
//!
//! Measures the bounded Affinity reader on synthetic documents built with the
//! crate's `synth` builders (no real Affinity files needed): archive open +
//! checksummed `doc.dat` extraction for zlib and zstd entries, tagged object
//! stream parsing, the full document model read of a page with 400 parametric
//! shapes, and embedded-preview extraction with per-chunk CRC checks.
//!
//! Needs the `synth` feature. Run with:
//!
//! ```text
//! cargo bench -p rust-motion-affinity --features synth --bench micro
//! ```

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_affinity::synth::{self, tag, Method, F};
use rust_motion_affinity::{preview, read, stream, Archive, Limits};
use std::hint::black_box;

const SHAPES: u32 = 400;

const CLASSES: [&[u8; 4]; 8] = [
    b"ShNR", b"ShpE", b"ShPy", b"ShSt", b"ShPi", b"ShHt", b"ShCg", b"ShCl",
];

/// One shape node per class in rotation, laid out on a 20-column grid.
fn shape(i: u32) -> F {
    let id = 10 + 2 * i;
    let (x, y) = ((i % 20) as f64 * 48.0, (i / 20) as f64 * 48.0);
    F::Def(
        id,
        vec![tag(b"ShpN")],
        vec![
            (tag(b"Desc"), F::Str(format!("Shape {i}"))),
            (tag(b"ShpB"), F::F64s(vec![x, y, x + 40.0, y + 40.0])),
            (tag(b"Xfrm"), F::F64s(vec![1.0, 0.0, 2.0, 0.0, 1.0, 3.0])),
            (
                tag(b"Shpe"),
                F::Def(
                    id + 1,
                    vec![tag(CLASSES[i as usize % CLASSES.len()])],
                    vec![],
                ),
            ),
        ],
    )
}

fn doc_dat() -> Vec<u8> {
    let children: Vec<F> = (0..SHAPES).map(shape).collect();
    synth::stream(&[(
        tag(b"DocR"),
        F::Def(
            1,
            vec![tag(b"DocN")],
            vec![(
                tag(b"Chld"),
                F::Shared(vec![F::Def(
                    2,
                    vec![tag(b"Sprd")],
                    vec![
                        (tag(b"SprB"), F::F64s(vec![0.0, 0.0, 1000.0, 1000.0])),
                        (tag(b"Chld"), F::Shared(children)),
                    ],
                )]),
            )],
        ),
    )])
}

/// A structurally valid PNG (IHDR, one `idat_len`-byte IDAT, IEND) with correct CRCs.
fn png(idat_len: usize) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(data);
        let crc = crc32fast::hash(&out[start..]);
        out.extend(crc.to_be_bytes());
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend(256u32.to_be_bytes());
    ihdr.extend(256u32.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    let idat: Vec<u8> = (0..idat_len).map(|i| (i * 31 % 251) as u8).collect();
    chunk(&mut out, b"IDAT", &idat);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn benches(c: &mut Criterion) {
    let mut group = c.benchmark_group("affinity");
    let data = doc_dat();

    // Open the container and extract + checksum doc.dat, per compression method.
    for (name, method) in [("zlib", Method::Zlib), ("zstd", Method::Zstd)] {
        let file = synth::container(&[("doc.dat", &data, method)], None);
        group.throughput(Throughput::Bytes(data.len() as u64));
        group.bench_function(format!("archive_extract_doc_dat_{name}"), |b| {
            b.iter(|| {
                let mut archive = Archive::open(black_box(&file), Limits::default()).unwrap();
                archive.read("doc.dat").unwrap()
            })
        });
    }

    // Parse the tagged object stream of a 400-shape page.
    group.throughput(Throughput::Bytes(data.len() as u64));
    group.bench_function("stream_parse_400_shapes", |b| {
        b.iter(|| stream::parse(black_box(&data)).unwrap())
    });

    // Full read: archive, stream and document model with shape geometry.
    let file = synth::container(&[("doc.dat", &data, Method::Zlib)], None);
    group.throughput(Throughput::Elements(SHAPES as u64));
    group.bench_function("read_document_400_shapes", |b| {
        b.iter(|| read(black_box(&file), Limits::default()).unwrap())
    });

    // Embedded thumbnail lookup with CRC checks on a 64 KiB IDAT.
    let thumb = png(64 << 10);
    let with_preview = synth::container(&[("doc.dat", &data, Method::Stored)], Some(&thumb));
    group.throughput(Throughput::Bytes(thumb.len() as u64));
    group.bench_function("preview_extract_64k_png", |b| {
        b.iter(|| preview(black_box(&with_preview)).unwrap())
    });

    group.finish();
}

criterion_group!(micro, benches);
criterion_main!(micro);
