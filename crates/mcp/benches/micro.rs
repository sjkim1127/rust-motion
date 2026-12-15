//! Micro-benchmarks for the MCP server's request handling, without stdio.
//!
//! Measured: JSON-RPC dispatch through `McpServer::handle_message` (`tools/list` and a
//! `resources/read` of a populated timeline), building a timeline through `McpSession` edits
//! (each edit copies and re-exports the session, so cost grows with timeline size), the
//! schematic `preview_frame` (scene build, CPU raster, PNG encode, base64) and resolving a
//! declarative 3D scene with `scene3d_create`. No media files are read.
//!
//! Run:
//!   cargo bench -p rust-motion-mcp --bench micro
//!
//! Smoke check (each benchmark runs once, no timing):
//!   cargo bench -p rust-motion-mcp --bench micro -- --test

use std::hint::black_box;
use std::sync::{Arc, Mutex};

use criterion::{criterion_group, criterion_main, BatchSize, Criterion, Throughput};
use rust_motion_mcp::session::{ColorGradeParams, McpSession};
use rust_motion_mcp::McpServer;
use rust_motion_project::nle::TrackKind;
use serde_json::{json, Value};

const CLIPS: usize = 24;

fn new_project() -> McpSession {
    let mut session = McpSession::new();
    session
        .create_project("Bench", 1920, 1080, 30.0, 60.0)
        .expect("project");
    session
}

/// A project with a video track of placeholder clips and a title track of captions.
fn populate(session: &mut McpSession) {
    let video = session
        .add_track(TrackKind::Video, "Main")
        .expect("video track");
    let titles = session
        .add_track(TrackKind::Title, "Titles")
        .expect("title track");
    for i in 0..CLIPS {
        let start = i as f64 * 2.0;
        let clip = session
            .insert_clip(&video, &format!("shot {i}"), start, 2.0, None)
            .expect("clip");
        if i % 4 == 0 {
            session
                .apply_color_grade(
                    &clip,
                    ColorGradeParams {
                        exposure: Some(0.3),
                        contrast: Some(1.1),
                        saturation: Some(0.9),
                        gamma: None,
                        lut_cube: None,
                    },
                )
                .expect("grade");
        }
        if i % 3 == 0 {
            session
                .insert_caption(&titles, &format!("Caption {i}"), start, 1.5)
                .expect("caption");
        }
    }
}

/// A scene with a table, a row of chairs placed next to each other and items on the table.
fn scene_document(chairs: usize) -> Value {
    let mut nodes =
        vec![json!({ "id": "table", "shape": { "type": "box", "size": [2.4, 0.75, 1.0] } })];
    let mut previous = "table".to_string();
    for i in 0..chairs {
        let id = format!("chair{i}");
        nodes.push(json!({
            "id": id,
            "shape": { "type": "box", "size": [0.45, 0.9, 0.45] },
            "place": { "next_to": previous, "side": "right", "gap": 0.05 }
        }));
        nodes.push(json!({
            "id": format!("cup{i}"),
            "shape": { "type": "cylinder", "radius": 0.04, "height": 0.1 },
            "place": { "on": "table" }
        }));
        previous = id;
    }
    json!({ "nodes": nodes, "camera": { "frame": { "margin": 0.1 } } })
}

fn bench_mcp(c: &mut Criterion) {
    let mut group = c.benchmark_group("mcp");

    // JSON-RPC: list every tool with its input schema.
    let mut server = McpServer::new();
    let list = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
    group.bench_function("jsonrpc_tools_list", |b| {
        b.iter(|| server.handle_message(black_box(list)).expect("response"))
    });

    // JSON-RPC: read the populated timeline as a resource (pretty JSON of all tracks and clips).
    let mut session = new_project();
    populate(&mut session);
    let mut server = McpServer::with_session(Arc::new(Mutex::new(session)));
    let read = r#"{"jsonrpc":"2.0","id":2,"method":"resources/read","params":{"uri":"motion://timeline"}}"#;
    group.bench_function("jsonrpc_read_timeline_24_clips", |b| {
        b.iter(|| server.handle_message(black_box(read)).expect("response"))
    });

    // Session edits: two tracks, 24 clips, graded clips and captions on a fresh project.
    group.throughput(Throughput::Elements(CLIPS as u64));
    group.bench_function("build_timeline_24_clips", |b| {
        b.iter_batched_ref(new_project, populate, BatchSize::SmallInput)
    });

    // Schematic preview of the populated timeline at a small size.
    let mut session = new_project();
    populate(&mut session);
    group.throughput(Throughput::Elements(1));
    group.bench_function("preview_frame_schematic_160x90", |b| {
        b.iter(|| {
            session
                .render_frame_preview(black_box(6.5), 160, 90)
                .expect("preview")
        })
    });

    // Declarative 3D scene: parse, resolve relations and camera framing, inspect.
    let document = scene_document(8);
    let node_count = document["nodes"].as_array().map_or(0, Vec::len);
    let mut session = McpSession::new();
    group.throughput(Throughput::Elements(node_count as u64));
    group.bench_function("scene3d_create_17_nodes", |b| {
        b.iter_batched(
            || document.clone(),
            |document| session.scene3d_create(document).expect("scene"),
            BatchSize::SmallInput,
        )
    });

    group.finish();
}

criterion_group!(benches, bench_mcp);
criterion_main!(benches);
