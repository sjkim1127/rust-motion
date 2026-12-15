//! Micro-benchmarks for the CLI library's in-process work, without rendering or encoding.
//!
//! Measured: parsing a full `render` command line with clap, compiling a Rhai composition
//! script, evaluating a compiled Rhai composition into a scene for one frame (no
//! rasterization), and transpiling a Remotion `.tsx` component to each migration target.
//!
//! Run:
//!   cargo bench -p rust-motion-cli --bench micro
//!
//! Smoke check (each benchmark runs once, no timing):
//!   cargo bench -p rust-motion-cli --bench micro -- --test

use std::fmt::Write as _;
use std::hint::black_box;

use clap::Parser;
use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};
use rust_motion_cli::{
    transpile_remotion, Cli, Composition, MigrationTarget, NativeCompositionContext,
    RhaiComposition,
};

/// A Rhai composition drawing `props.count` animated circles plus text.
const RHAI_SCRIPT: &str = r##"
fn render(ctx, props) {
    let output = scene();
    let width = ctx.width.to_float();
    let height = ctx.height.to_float();
    let t = ctx.frame.to_float();
    output.rect(0.0, 0.0, width, height, "#101018");

    let dots = scene();
    for i in 0..props.count {
        let fi = i.to_float();
        let x = interpolate(t + fi, 0.0, 120.0, 0.0, width);
        let y = height * 0.5 + (t * 0.1 + fi).sin() * height * 0.3;
        let r = 4.0 + (fi % 5.0);
        dots.circle(x % width, y, r, props.accent);
    }
    output.group(dots, 0.0, 0.0, 1.0, ctx.progress * 4.0, 1.0);
    output.text_bold(24.0, 48.0, props.title, 32.0, "#ffffff");
    output.text(24.0, 88.0, props.subtitle, 18.0, "#9ee7ff");
    output
}
"##;

/// A synthetic Remotion component with `sections` sequences, each with hooks and animations.
fn remotion_source(sections: usize) -> String {
    let mut tsx = String::from(
        "import { useCurrentFrame, useVideoConfig, interpolate, spring, Sequence, Loop } from 'remotion';\n\n\
         export const BenchVideo = () => {\n\
         \x20   const frame = useCurrentFrame();\n\
         \x20   const { fps, width, height } = useVideoConfig();\n",
    );
    for i in 0..sections {
        let start = i * 30;
        let _ = writeln!(
            tsx,
            "    const opacity{i} = interpolate(frame, [{start}, {}], [0, 1], {{ extrapolateRight: 'clamp' }});",
            start + 15
        );
        let _ = writeln!(
            tsx,
            "    const scale{i} = spring({{ frame: frame - {start}, fps }});"
        );
    }
    tsx.push_str("    return (\n        <AbsoluteFill>\n");
    for i in 0..sections {
        let _ = writeln!(
            tsx,
            "            <Sequence from={{{}}} durationInFrames={{30}}>\n                <div style={{{{ opacity: opacity{i} }}}}>Section {i}</div>\n            </Sequence>",
            i * 30
        );
        if i % 4 == 0 {
            let _ = writeln!(
                tsx,
                "            <Loop durationInFrames={{15}} times={{2}}>\n                <div>Badge {i}</div>\n            </Loop>"
            );
        }
    }
    tsx.push_str("        </AbsoluteFill>\n    );\n};\n");
    tsx
}

fn bench_cli(c: &mut Criterion) {
    let mut group = c.benchmark_group("cli");

    // clap: a render command line with most options set.
    let argv = [
        "rust-motion",
        "--json",
        "render",
        "--composition",
        "HelloWorld",
        "--output",
        "out/video.mp4",
        "--width",
        "1280",
        "--height",
        "720",
        "--scale",
        "0.5",
        "--fps",
        "60",
        "--duration",
        "300",
        "--backend",
        "native",
        "--codec",
        "h264",
        "--frame-start",
        "10",
        "--frame-end",
        "200",
        "--frame-step",
        "2",
        "--concurrency",
        "4",
        "--crf",
        "20",
        "--preset",
        "medium",
        "--sandbox-root",
        "assets",
        "--sandbox-root",
        "media",
    ];
    Cli::try_parse_from(argv).expect("argv parses");
    group.bench_function("parse_render_args", |b| {
        b.iter(|| Cli::try_parse_from(black_box(argv)).expect("argv parses"))
    });

    // Rhai: compile the script (engine setup, API registration, parse).
    group.throughput(Throughput::Bytes(RHAI_SCRIPT.len() as u64));
    group.bench_function("rhai_compile", |b| {
        b.iter(|| RhaiComposition::from_source("Bench", black_box(RHAI_SCRIPT)).expect("compiles"))
    });

    // Rhai: evaluate one frame of a prepared composition into a scene of ~200 nodes.
    let composition = RhaiComposition::from_source("Bench", RHAI_SCRIPT).expect("compiles");
    let props = serde_json::json!({
        "count": 200,
        "accent": "#ff7a59",
        "title": "Rust Motion",
        "subtitle": "micro-benchmark",
    });
    let context = NativeCompositionContext {
        width: 1280,
        height: 720,
        fps: 30.0,
        duration_in_frames: 300,
    };
    let prepared = composition.prepare(&props, context).expect("prepares");
    group.throughput(Throughput::Elements(1));
    group.bench_function("rhai_render_frame_200_nodes", |b| {
        b.iter(|| prepared.render(black_box(90)).expect("renders"))
    });

    // Remotion migration of a 24-section component to each target language.
    let tsx = remotion_source(24);
    group.throughput(Throughput::Bytes(tsx.len() as u64));
    for (name, target) in [
        ("rust", MigrationTarget::Rust),
        ("rhai", MigrationTarget::Rhai),
        ("python", MigrationTarget::Python),
    ] {
        group.bench_with_input(
            BenchmarkId::new("transpile_remotion", name),
            &tsx,
            |b, tsx| b.iter(|| transpile_remotion(black_box(tsx), target).expect("transpiles")),
        );
    }

    group.finish();
}

criterion_group!(benches, bench_cli);
criterion_main!(benches);
