//! Micro-benchmarks for `rust-motion-charts`.
//!
//! Measures native chart and diagram generation: declarative D3-style line,
//! bar and donut charts converted to scenes, Mermaid flowchart layout, SVG
//! parsing into scene nodes, and a D3 line script evaluated in the embedded
//! QuickJS engine (engine created once, outside the timed loop).
//!
//! Run with:
//!
//! ```text
//! cargo bench -p rust-motion-charts --bench micro
//! ```

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_charts::{
    parse_svg, render_mermaid, CurveType, D3BarChart, D3LineChart, D3PieChart, QuickJsEngine,
};
use rust_motion_rasterizer::Color;
use std::fmt::Write;
use std::hint::black_box;

fn line_points(n: usize) -> Vec<(f32, f32)> {
    (0..n)
        .map(|i| {
            let x = i as f32;
            (x, 50.0 + 40.0 * (x * 0.07).sin() + 10.0 * (x * 0.31).cos())
        })
        .collect()
}

fn mermaid_flowchart(nodes: usize) -> String {
    let mut code = String::from("graph LR\n");
    for i in 1..nodes {
        let parent = (i - 1) / 2;
        writeln!(
            code,
            "    N{parent}[Stage {parent}] -->|step {i}| N{i}(Stage {i})"
        )
        .unwrap();
    }
    code
}

fn synthetic_svg(groups: usize) -> String {
    let mut svg = String::from(r#"<svg width="1920" height="1080" viewBox="0 0 1920 1080">"#);
    for g in 0..groups {
        let (tx, ty) = ((g % 10) as f32 * 190.0, (g / 10) as f32 * 100.0);
        write!(
            svg,
            r##"<g transform="translate({tx},{ty})" opacity="0.9">
<rect x="4" y="4" width="120" height="60" rx="6" fill="#3b82f6" stroke="#1d4ed8" stroke-width="2"/>
<circle cx="150" cy="34" r="18" fill="#10b981"/>
<path d="M 0 80 L 40 70 L 80 90 L 120 75 Z" fill="none" stroke="#f59e0b" stroke-width="3"/>
<text x="10" y="40" font-size="14" fill="#ffffff">Item {g}</text>
</g>"##
        )
        .unwrap();
    }
    svg.push_str("</svg>");
    svg
}

fn benches(c: &mut Criterion) {
    let mut group = c.benchmark_group("charts");

    // 500-point monotone-X area chart.
    let line = D3LineChart::new(1920.0, 1080.0)
        .with_points(line_points(500))
        .with_curve(CurveType::MonotoneX)
        .with_stroke(Color::rgb(16, 185, 129), 3.0)
        .with_fill(true, None)
        .with_title("Throughput");
    group.throughput(Throughput::Elements(500));
    group.bench_function("line_chart_monotone_500pts_to_scene", |b| {
        b.iter(|| black_box(&line).to_scene())
    });

    // 24-bar chart.
    let bars: Vec<(String, f32)> = (0..24)
        .map(|i| (format!("M{i}"), 20.0 + ((i * 37) % 100) as f32))
        .collect();
    let bar = D3BarChart::new(1920.0, 1080.0).with_data(bars);
    group.throughput(Throughput::Elements(24));
    group.bench_function("bar_chart_24_to_scene", |b| {
        b.iter(|| black_box(&bar).to_scene())
    });

    // 12-slice donut chart.
    let slices: Vec<(String, f32)> = (0..12)
        .map(|i| (format!("S{i}"), 5.0 + (i * 3) as f32))
        .collect();
    let pie = D3PieChart::new(1080.0, 1080.0)
        .with_donut(0.55)
        .with_slices(slices);
    group.throughput(Throughput::Elements(12));
    group.bench_function("donut_chart_12_to_scene", |b| {
        b.iter(|| black_box(&pie).to_scene())
    });

    // 32-node binary-tree flowchart with labelled edges (parse + layout + emit).
    let flow = mermaid_flowchart(32);
    group.throughput(Throughput::Elements(32));
    group.bench_function("mermaid_flowchart_32_nodes", |b| {
        b.iter(|| render_mermaid(black_box(&flow), None).unwrap())
    });

    // 100 transformed groups x (rect, circle, path, text) = 400 SVG elements.
    let svg = synthetic_svg(100);
    group.throughput(Throughput::Bytes(svg.len() as u64));
    group.bench_function("parse_svg_400_elements", |b| {
        b.iter(|| parse_svg(black_box(&svg)).unwrap())
    });

    // D3 monotone line over 64 points evaluated in QuickJS, then parsed back.
    let engine = QuickJsEngine::new().unwrap();
    let data: Vec<serde_json::Value> = line_points(64)
        .into_iter()
        .map(|(x, y)| serde_json::json!({ "x": x, "y": y }))
        .collect();
    let script = r##"
        const svg = d3.select("svg").attr("width", 800).attr("height", 400);
        const x = d3.scaleLinear().domain([0, 63]).range([20, 780]);
        const y = d3.scaleLinear().domain([0, 100]).range([380, 20]);
        const line = d3.line().x(d => x(d.x)).y(d => y(d.y)).curve(d3.curveMonotoneX);
        svg.append("path").attr("d", line(data)).attr("stroke", "#3b82f6")
           .attr("stroke-width", 3).attr("fill", "none");
        return svg.html();
    "##;
    group.throughput(Throughput::Elements(64));
    group.bench_function("quickjs_eval_d3_line_64pts", |b| {
        b.iter(|| engine.eval_d3(black_box(script), &data).unwrap())
    });

    group.finish();
}

criterion_group!(micro, benches);
criterion_main!(micro);
