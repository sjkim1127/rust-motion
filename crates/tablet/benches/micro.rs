//! Micro-benchmarks for `rust-motion-tablet`.
//!
//! The platform glue is not benchmarked (it needs a window server); these measure the pure,
//! per-event mapping that runs on every pen event at tablet rates (200+ Hz): AppKit `NSEvent`
//! field mapping, XInput2 valuator decoding and normalisation, sample sanitising, and recording a
//! stroke into a `rust_motion_paint::Stroke`. Each benchmark processes 10 000 synthetic events.
//!
//! Run with: `cargo bench -p rust-motion-tablet --bench micro`

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_paint::BrushSettings;
use rust_motion_tablet::appkit::{self, event_type, subtype, RawEvent};
use rust_motion_tablet::xi::{self, Device};
use rust_motion_tablet::{Sample, StrokeRecorder, Update};

const EVENTS: usize = 10_000;

/// A pen stroke as AppKit reports it: proximity in, drags with varying pressure and tilt, a
/// few hover moves, proximity out.
fn appkit_events() -> Vec<RawEvent> {
    (0..EVENTS)
        .map(|i| {
            let t = i as f64 / EVENTS as f64;
            if i % 2000 == 0 {
                RawEvent {
                    kind: event_type::TABLET_PROXIMITY,
                    device: if i % 4000 == 0 {
                        appkit::device::PEN
                    } else {
                        appkit::device::ERASER
                    },
                    entering: true,
                    ..Default::default()
                }
            } else {
                RawEvent {
                    kind: if i % 50 == 0 {
                        event_type::MOUSE_MOVED
                    } else {
                        event_type::LEFT_MOUSE_DRAGGED
                    },
                    subtype: subtype::TABLET_POINT,
                    pressure: (0.5 + 0.5 * (t * 40.0).sin()) as f32,
                    tilt: ((t * 7.0).cos() * 0.6, (t * 5.0).sin() * 0.4),
                    rotation: (t * 720.0) as f32,
                    ..Default::default()
                }
            }
        })
        .collect()
}

/// An XInput2 pen device (pressure 0..65535, tilt -64..63, rotation) and its raw events, each
/// carrying a varying subset of valuators as raw events do.
fn xi_setup() -> (Device, Vec<(Vec<u32>, Vec<f64>)>) {
    let device = Device::new(
        11,
        "Wacom Intuos Pro M Pen stylus",
        [
            (0, "Abs X".to_string(), 0.0, 44_800.0),
            (1, "Abs Y".to_string(), 0.0, 29_600.0),
            (2, "Abs Pressure".to_string(), 0.0, 65_535.0),
            (3, "Abs Tilt X".to_string(), -64.0, 63.0),
            (4, "Abs Tilt Y".to_string(), -64.0, 63.0),
            (5, "Abs Rotary Z".to_string(), -900.0, 899.0),
        ],
    );
    let events = (0..EVENTS)
        .map(|i| {
            let t = i as f64 / EVENTS as f64;
            let all = [
                t * 44_800.0,
                t * 29_600.0,
                32_768.0 + 30_000.0 * (t * 40.0).sin(),
                (t * 7.0).cos() * 50.0,
                (t * 5.0).sin() * 40.0,
                (t * 1800.0) % 1800.0 - 900.0,
            ];
            // Pressure and position change every event; tilt and rotation every few.
            let mask: u32 = match i % 4 {
                0 => 0b11_1111,
                1 => 0b00_0111,
                2 => 0b01_1111,
                _ => 0b00_0101,
            };
            let values = (0..6)
                .filter(|b| mask & (1 << b) != 0)
                .map(|b| all[b])
                .collect();
            (vec![mask], values)
        })
        .collect();
    (device, events)
}

fn samples() -> Vec<Sample> {
    (0..EVENTS)
        .map(|i| {
            let t = i as f32 / EVENTS as f32;
            Sample {
                // Some out-of-range and non-finite readings, as hostile drivers send.
                pressure: if i % 97 == 0 {
                    f32::NAN
                } else {
                    1.2 * (t * 40.0).sin().abs()
                },
                tilt_x: (t * 7.0).cos() * 100.0,
                tilt_y: (t * 5.0).sin() * 70.0,
                rotation: t * 1080.0 - 200.0,
                eraser: i % 2 == 0,
            }
        })
        .collect()
}

fn tablet(c: &mut Criterion) {
    let mut group = c.benchmark_group("tablet");
    group.throughput(Throughput::Elements(EVENTS as u64));

    let events = appkit_events();
    group.bench_function("appkit_handle_10k_events", |b| {
        b.iter(|| {
            let mut state = appkit::State::default();
            let mut pressure = 0.0f32;
            for e in &events {
                if let Update::Set(Some(s)) = state.handle(black_box(e)) {
                    pressure += s.pressure;
                }
            }
            black_box(pressure)
        })
    });

    let (device, xi_events) = xi_setup();
    group.bench_function("xi_valuators_handle_10k_events", |b| {
        let mut state = xi::State::default();
        state.set_devices([device.clone()]);
        b.iter(|| {
            let mut pressure = 0.0f32;
            for (mask, values) in &xi_events {
                let vals = xi::valuators(black_box(mask), black_box(values));
                if let Update::Set(Some(s)) = state.handle(11, vals) {
                    pressure += s.pressure;
                }
            }
            black_box(pressure)
        })
    });

    let raw = samples();
    group.bench_function("sample_sanitized_10k", |b| {
        b.iter(|| {
            let mut acc = 0.0f32;
            for s in &raw {
                let s = black_box(*s).sanitized();
                acc += s.pressure + s.rotation;
            }
            black_box(acc)
        })
    });

    let brush = BrushSettings::default();
    group.bench_function("record_stroke_10k_samples", |b| {
        b.iter(|| {
            let mut rec = StrokeRecorder::new();
            rec.start();
            for (i, s) in raw.iter().enumerate() {
                let t = i as f64;
                rec.record_sample(t * 0.1, 300.0 + (t * 0.01).sin() * 200.0, Some(*s), t * 4.0);
            }
            black_box(rec.finish(brush.clone()))
        })
    });

    group.finish();
}

criterion_group!(benches, tablet);
criterion_main!(benches);
