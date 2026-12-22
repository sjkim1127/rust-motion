//! Micro-benchmarks for `rust-motion-vex`.
//!
//! Fixed in-memory DSL source is parsed, formatted, compiled, encoded, decoded and evaluated for
//! one frame. The benchmark covers the P0 IR pipeline hot paths without filesystem I/O.
//!
//! Run with: `cargo bench -p rust-motion-vex --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_vex::{binary, compile, dsl, eval};

const SOURCE: &str = r#"
scene 1920x1080 fps 30 frames 121 {
  background #101010;

  group hero {
    translate 0 0;
    scale 1 1;
    opacity 1;

    circle logo {
      center 960 540;
      radius 120;
      fill #ff4d8d;
      stroke #ffffff width 8 cap round join round miter 4;
    }

    path wave {
      move 0 720;
      cubic 240 600 480 840 720 720;
      quad 960 560 1200 720;
      close;
      fill #6ee7ff evenodd;
    }

    rect badge {
      x 80;
      y 80;
      width 360;
      height 96;
      radius 24;
      fill #1a1a24;
    }
  }

  animate logo {
    opacity {
      keyframe 0 = 0;
      keyframe 30 = 1 ease_out;
    }
    translate_x {
      keyframe 60 = 0;
      keyframe 120 = 120 ease_in_out;
    }
    fill_color {
      keyframe 0 = #ff4d8d;
      keyframe 120 = #6ee7ff;
    }
  }
}
"#;

fn vex(c: &mut Criterion) {
    let scene = dsl::parse(SOURCE).expect("fixture parses");
    let lir = compile::compile_scene(&scene).expect("fixture compiles");
    let bytes = binary::encode(&lir).expect("fixture encodes");

    let mut group = c.benchmark_group("vex");

    group.throughput(Throughput::Bytes(SOURCE.len() as u64));
    group.bench_function("dsl_parse", |b| {
        b.iter(|| black_box(dsl::parse(black_box(SOURCE)).expect("parses")))
    });
    group.bench_function("dsl_format", |b| {
        b.iter(|| black_box(dsl::format_scene(black_box(&scene))))
    });
    group.throughput(Throughput::Elements(scene.nodes.len() as u64));
    group.bench_function("compile", |b| {
        b.iter(|| black_box(compile::compile_scene(black_box(&scene)).expect("compiles")))
    });
    group.throughput(Throughput::Bytes(bytes.len() as u64));
    group.bench_function("binary_encode", |b| {
        b.iter(|| black_box(binary::encode(black_box(&lir)).expect("encodes")))
    });
    group.bench_function("binary_decode", |b| {
        b.iter(|| black_box(binary::decode(black_box(&bytes)).expect("decodes")))
    });
    group.throughput(Throughput::Elements(1));
    group.bench_function("evaluate_frame", |b| {
        b.iter(|| black_box(eval::evaluate_frame(black_box(&lir), 45).expect("evaluates")))
    });

    group.finish();
}

criterion_group!(benches, vex);
criterion_main!(benches);
