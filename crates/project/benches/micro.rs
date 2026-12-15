//! Micro-benchmarks for `rust-motion-project`.
//!
//! Measures project (de)serialization with full validation, NLE edit
//! operations on a long track, FCPXML and CMX3600 EDL interchange round trips,
//! and video-scope analysis of an RGBA frame. Everything runs in memory.
//!
//! Run with:
//!
//! ```text
//! cargo bench -p rust-motion-project --bench micro
//! ```

use criterion::{criterion_group, criterion_main, BatchSize, Criterion, Throughput};
use rust_motion_project::{
    analyze_frame_scopes, export_cmx3600_edl, export_fcpxml, insert_clip, parse_cmx3600_edl,
    parse_fcpxml, ripple_delete, split_clip_at, trim_clip, NleClip, NleTimeline, NleTrack, Project,
    TrackKind, TrimEdge, TrimMode,
};
use serde_json::json;
use std::hint::black_box;

const TRACKS: usize = 8;
const CLIPS_PER_TRACK: usize = 50;

fn project_json() -> String {
    let assets: Vec<_> = (0..40)
        .map(|i| {
            json!({
                "id": format!("asset-{i}"),
                "path": format!("media/clip-{i}.mp4"),
                "kind": if i % 4 == 0 { "audio" } else { "video" },
                "sha256": format!("{:064x}", i * 7919 + 1),
            })
        })
        .collect();
    let tracks: Vec<_> = (0..TRACKS)
        .map(|t| {
            let clips: Vec<_> = (0..CLIPS_PER_TRACK)
                .map(|c| {
                    json!({
                        "id": format!("t{t}c{c}"),
                        "composition": "SpringRects",
                        "start": c * 60,
                        "duration": 60,
                        "props": {
                            "src": format!("asset://asset-{}", (t * CLIPS_PER_TRACK + c) % 40),
                            "opacity": 0.8,
                            "title": format!("Shot {c}"),
                            "keyframes": [0, 15, 30, 45],
                        },
                    })
                })
                .collect();
            json!({ "id": format!("track-{t}"), "clips": clips })
        })
        .collect();
    let events: Vec<_> = (0..20)
        .map(|i| json!({ "id": format!("event-{i}"), "frame": i * 100 }))
        .collect();
    serde_json::to_string(&json!({
        "version": 1,
        "composition": "Timeline",
        "settings": { "width": 3840, "height": 2160, "fps": 60.0, "duration": 3000, "crf": 18 },
        "props": { "theme": "dark", "logo": "asset://asset-1" },
        "assets": assets,
        "tracks": tracks,
        "events": events,
        "voice_over_asset_id": "asset-0",
    }))
    .unwrap()
}

fn nle_track(id: &str, clips: u32) -> NleTrack {
    let mut track = NleTrack::new(id, id, TrackKind::Video);
    for i in 0..clips {
        let mut clip = NleClip::new(format!("{id}-{i}"), format!("Shot {i}"), i * 48, 48, i * 7);
        clip.asset_id = Some(format!("reel-{}", i % 9));
        track.clips.push(clip);
    }
    track
}

fn nle_timeline(tracks: usize, clips: u32) -> NleTimeline {
    let mut timeline = NleTimeline::new("Bench", 25.0, 1920, 1080);
    for t in 0..tracks {
        timeline
            .tracks
            .push(nle_track(&format!("V{}", t + 1), clips));
    }
    timeline.update_duration();
    timeline
}

fn benches(c: &mut Criterion) {
    let mut group = c.benchmark_group("project");

    // 8 tracks x 50 clips, 40 assets, 20 events: parse + validate (incl. asset refs).
    let source = project_json();
    group.throughput(Throughput::Bytes(source.len() as u64));
    group.bench_function("from_json_str_400_clips", |b| {
        b.iter(|| Project::from_json_str(black_box(&source)).unwrap())
    });

    // Same project serialized back to JSON.
    let project = Project::from_json_str(&source).unwrap();
    group.bench_function("to_json_400_clips", |b| {
        b.iter(|| serde_json::to_string(black_box(&project)).unwrap())
    });

    // Insert, split, trim and ripple-delete on a 300-clip track (fresh clone per iteration).
    let track = nle_track("V1", 300);
    group.throughput(Throughput::Elements(4));
    group.bench_function("nle_edits_on_300_clip_track", |b| {
        b.iter_batched(
            || track.clone(),
            |mut track| {
                insert_clip(&mut track, 7_210, NleClip::new("ins", "Insert", 0, 30, 0)).unwrap();
                split_clip_at(&mut track, 4_820).unwrap();
                trim_clip(&mut track, 10, TrimEdge::Out, -12, TrimMode::Ripple).unwrap();
                ripple_delete(&mut track, 150).unwrap();
                track
            },
            BatchSize::SmallInput,
        )
    });

    // FCPXML export + parse for 3 tracks x 100 clips.
    let timeline = nle_timeline(3, 100);
    group.throughput(Throughput::Elements(300));
    group.bench_function("fcpxml_roundtrip_300_clips", |b| {
        b.iter(|| parse_fcpxml(&export_fcpxml(black_box(&timeline))).unwrap())
    });

    // CMX3600 EDL export + parse for the same timeline.
    group.bench_function("edl_roundtrip_300_clips", |b| {
        b.iter(|| {
            parse_cmx3600_edl(&export_cmx3600_edl(black_box(&timeline), "Bench"), 25.0).unwrap()
        })
    });

    // Histogram, waveform, RGB parade and vectorscope of a 480x270 RGBA gradient frame.
    let (w, h) = (480u32, 270u32);
    let frame: Vec<u8> = (0..w * h)
        .flat_map(|i| {
            let (x, y) = (i % w, i / w);
            [
                (x * 255 / w) as u8,
                (y * 255 / h) as u8,
                ((x + y) % 256) as u8,
                255,
            ]
        })
        .collect();
    group.throughput(Throughput::Elements((w * h) as u64));
    group.bench_function("analyze_frame_scopes_480x270", |b| {
        b.iter(|| analyze_frame_scopes(black_box(&frame), w, h, 256, 256))
    });

    group.finish();
}

criterion_group!(micro, benches);
criterion_main!(micro);
