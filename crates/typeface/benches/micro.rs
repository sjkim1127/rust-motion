//! Building whole fonts and fonts for one text, which the renderer does when a style is first used.

use criterion::{criterion_group, criterion_main, Criterion};
use rust_motion_typeface::{fallback_font, fallback_font_for, text_font, text_font_for, Style};

fn typeface(c: &mut Criterion) {
    c.bench_function("typeface/text_font", |b| {
        b.iter(|| text_font(Style::REGULAR))
    });
    c.bench_function("typeface/fallback_font", |b| {
        b.iter(|| fallback_font(Style::REGULAR))
    });
    // What an animated weight costs per frame.
    let style = Style::new(650, 90).expect("valid style");
    let (latin, hangul) = ("Weight that changes", "굵기가 달라지는 글");
    c.bench_function("typeface/text_font_for", |b| {
        b.iter(|| text_font_for(style, latin))
    });
    c.bench_function("typeface/fallback_font_for", |b| {
        b.iter(|| fallback_font_for(style, hangul))
    });
}

criterion_group!(benches, typeface);
criterion_main!(benches);
