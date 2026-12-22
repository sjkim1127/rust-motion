//! Building the fallback font, which the renderer does once per process when it needs it.

use criterion::{criterion_group, criterion_main, Criterion};

fn typeface(c: &mut Criterion) {
    c.bench_function("typeface/text_font", |b| {
        b.iter(rust_motion_typeface::text_font)
    });
    c.bench_function("typeface/fallback_font", |b| {
        b.iter(rust_motion_typeface::fallback_font)
    });
}

criterion_group!(benches, typeface);
criterion_main!(benches);
