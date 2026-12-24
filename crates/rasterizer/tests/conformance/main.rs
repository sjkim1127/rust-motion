//! Renderer conformance suite (#166): the CPU backend is the reference, WGPU and
//! Metal are compared with it, and hand-computed pixels check all of them.
//!
//! Run everything, with a report in `./conformance`:
//!
//! ```text
//! RUST_MOTION_CONFORMANCE_DIR=$PWD/conformance \
//!   cargo test -p rust-motion-rasterizer --features gpu,metal --test conformance
//! ```
//!
//! Without a GPU adapter the GPU reports mark every case as skipped. Set
//! `RUST_MOTION_REQUIRE_GPU=1` to turn that into a failure.

// Without a GPU feature only the CPU cases run, so the comparison metadata is unused.
#![cfg_attr(
    not(any(feature = "gpu", all(target_os = "macos", feature = "metal"))),
    allow(dead_code)
)]

mod fixtures;
mod golden;
mod known;
mod report;

use fixtures::{Assets, FPS, HEIGHT, WIDTH};
use image::RgbaImage;
use report::{Entry, Report, Status};
use rust_motion_rasterizer::backend::{FrameConfig, FrameSink, RasterizerBackend};
use rust_motion_rasterizer::{RasterError, TinySkiaBackend};

const FRAMES: [u32; 2] = [0, 3];

fn config(frame: u32) -> FrameConfig {
    FrameConfig::new(WIDTH, HEIGHT, frame, FPS)
}

fn assets() -> (tempfile::TempDir, Assets) {
    let dir = tempfile::tempdir().expect("temporary asset directory");
    let assets = Assets::create(dir.path());
    (dir, assets)
}

#[cfg(any(feature = "gpu", all(target_os = "macos", feature = "metal")))]
/// What a backend did with a frame, beyond the pixels.
struct Path {
    /// Frames (or parts of frames) rendered on the CPU so far.
    cpu_frames: u64,
    reason: Option<String>,
}

fn golden_entries(report: &mut Report, backend: &dyn RasterizerBackend) {
    for case in golden::all() {
        let mut entry = Entry::new(
            case.name,
            "golden",
            0,
            Status::Pass,
            "hand-computed value, allowed one rounding step per channel",
        );
        match backend.render_frame(&case.scene, &config(0)) {
            Ok(image) => {
                for (x, y, expected) in case.probes {
                    let actual = image.get_pixel(x, y).0;
                    let worst = (0..4).map(|i| actual[i].abs_diff(expected[i])).max();
                    let worst = worst.unwrap_or(0);
                    entry.max_diff = entry.max_diff.max(worst);
                    if worst > case.tolerance {
                        entry.status = Status::Fail;
                        entry.detail =
                            format!("pixel ({x}, {y}): {actual:?}, expected {expected:?}");
                    }
                }
            }
            Err(error) => {
                entry.status = Status::Fail;
                entry.detail = error.to_string();
            }
        }
        report.entries.push(entry.apply_known(report.backend));
    }
}

#[cfg(any(feature = "gpu", all(target_os = "macos", feature = "metal")))]
/// Compare `backend` with the CPU reference on every fixture.
///
/// With `enforce_path`, a fixture must take the path it declares: a silent
/// fallback would otherwise compare the CPU with itself and pass.
fn fixture_entries(
    report: &mut Report,
    backend: &dyn RasterizerBackend,
    path: &dyn Fn() -> Path,
    enforce_path: bool,
) {
    let cpu = TinySkiaBackend::new();
    let (_dir, assets) = assets();
    for fixture in fixtures::all() {
        for frame in FRAMES {
            let entry = compare(
                report.backend,
                &fixture,
                frame,
                &assets,
                &cpu,
                backend,
                path,
                enforce_path,
            );
            report.entries.push(entry.apply_known(report.backend));
        }
    }
}

#[cfg(any(feature = "gpu", all(target_os = "macos", feature = "metal")))]
#[allow(clippy::too_many_arguments)]
fn compare(
    backend_name: &str,
    fixture: &fixtures::Fixture,
    frame: u32,
    assets: &Assets,
    cpu: &TinySkiaBackend,
    backend: &dyn RasterizerBackend,
    path: &dyn Fn() -> Path,
    enforce_path: bool,
) -> Entry {
    let mut entry = Entry::new(
        fixture.name,
        fixture.category,
        frame,
        Status::Fail,
        fixture.tolerance.rationale,
    );
    let scene = (fixture.build)(frame, assets);
    let expected = match cpu.render_frame(&scene, &config(frame)) {
        Ok(image) => image,
        Err(error) => {
            entry.detail = format!("CPU reference: {error}");
            return entry;
        }
    };
    let before = path().cpu_frames;
    let actual = match backend.render_frame(&scene, &config(frame)) {
        Ok(image) => image,
        Err(error) => {
            entry.detail = error.to_string();
            return entry;
        }
    };
    let after = path();
    let used_cpu = after.cpu_frames > before;
    let difference = report::diff(&expected, &actual, fixture.tolerance.outlier_above);
    entry.mean_abs_diff = difference.mean;
    entry.max_diff = difference.max;
    entry.outlier_fraction = difference.outliers;

    let declared_cpu = fixture.gpu == fixtures::GpuPath::Cpu;
    if !difference.within(&fixture.tolerance) {
        let image = report::save_images(backend_name, fixture.name, frame, &expected, &actual);
        entry.detail = format!("outside tolerance, see {}", image.display());
    } else if enforce_path && used_cpu && !declared_cpu {
        entry.detail = format!("fell back to the CPU: {:?}", after.reason);
    } else if enforce_path && !used_cpu && declared_cpu {
        entry.detail = "declared CPU-only but rendered on the GPU; update the fixture".into();
    } else if used_cpu {
        entry.status = Status::Unsupported;
        entry.detail = after.reason.unwrap_or_default();
    } else {
        entry.status = Status::Pass;
    }
    entry
}

fn matching(image: &RgbaImage, sequential: &RgbaImage, other: &RgbaImage) -> &'static str {
    if image == sequential {
        "matches the sequential render"
    } else if image == other {
        "matches the differing render"
    } else {
        "matches neither"
    }
}

/// Where two renders of one case differ, and which other case the unexpected
/// pixels came from, so that a failure seen only on a CI adapter can be traced.
fn describe_mismatch(
    case: usize,
    actual: &RgbaImage,
    sequential: &[RgbaImage],
    labels: &[String],
) -> String {
    let expected = &sequential[case];
    let differing: Vec<(u32, u32)> = expected
        .enumerate_pixels()
        .filter(|(x, y, pixel)| actual.get_pixel(*x, *y) != *pixel)
        .map(|(x, y, _)| (x, y))
        .collect();
    let Some(&(first_x, first_y)) = differing.first() else {
        return format!(
            "sizes differ: {:?} instead of {:?}",
            actual.dimensions(),
            expected.dimensions()
        );
    };
    let max_delta = differing
        .iter()
        .flat_map(|&(x, y)| {
            let (a, b) = (actual.get_pixel(x, y).0, expected.get_pixel(x, y).0);
            std::array::from_fn::<u8, 4, _>(|c| a[c].abs_diff(b[c]))
        })
        .max()
        .unwrap_or(0);
    let min = differing
        .iter()
        .fold((first_x, first_y), |m, p| (m.0.min(p.0), m.1.min(p.1)));
    let max = differing
        .iter()
        .fold((first_x, first_y), |m, p| (m.0.max(p.0), m.1.max(p.1)));
    let source = sequential
        .iter()
        .enumerate()
        .filter(|(other, image)| *other != case && image.dimensions() == actual.dimensions())
        .map(|(other, image)| {
            let same = differing
                .iter()
                .filter(|&&(x, y)| image.get_pixel(x, y) == actual.get_pixel(x, y))
                .count();
            (same, other)
        })
        .max()
        .map_or_else(
            || "none".to_owned(),
            |(same, other)| format!("{} ({same} of them)", labels[other]),
        );
    format!(
        "{} pixels differ between {min:?} and {max:?}, by up to {max_delta}\n\
         first at ({first_x}, {first_y}): {:?} instead of {:?}\n\
         closest other case for those pixels: {source}",
        differing.len(),
        actual.get_pixel(first_x, first_y).0,
        expected.get_pixel(first_x, first_y).0,
    )
}

/// Frames must not depend on what was rendered before them or at the same time.
fn assert_order_independent<B: RasterizerBackend + Sync>(backend: &B) {
    let (_dir, assets) = assets();
    let cases: Vec<(&str, u32, rust_motion_rasterizer::Scene)> = fixtures::all()
        .iter()
        .flat_map(|f| FRAMES.map(|frame| (f.name, frame, (f.build)(frame, &assets))))
        .collect();
    let render = |i: usize| {
        let (_, frame, scene) = &cases[i];
        backend.render_frame(scene, &config(*frame)).unwrap()
    };
    let sequential: Vec<_> = (0..cases.len()).map(render).collect();
    let labels: Vec<String> = cases
        .iter()
        .map(|(name, frame, _)| format!("'{name}' frame {frame}"))
        .collect();
    let check = |order: &str, i: usize| {
        let (_, frame, scene) = &cases[i];
        let actual = render(i);
        assert!(
            actual == sequential[i],
            "{order} render of {} differs from the sequential one\n{}\n\
             rendered again: {}\nCPU reference: {}",
            labels[i],
            describe_mismatch(i, &actual, &sequential, &labels),
            matching(&render(i), &sequential[i], &actual),
            matching(
                &TinySkiaBackend::default()
                    .render_frame(scene, &config(*frame))
                    .unwrap(),
                &sequential[i],
                &actual
            ),
        );
    };
    let count = cases.len();
    (0..count).rev().for_each(|i| check("reverse", i));
    // A fixed permutation: 37 is prime and larger than no factor of `count`.
    assert_ne!(count % 37, 0);
    (0..count).for_each(|i| check("shuffled", (i * 37) % count));
    (0..count).for_each(|i| {
        check("repeated", i);
        check("repeated", i);
    });
    std::thread::scope(|scope| {
        for worker in 0..4 {
            let check = &check;
            scope.spawn(move || {
                (0..count)
                    .skip(worker)
                    .step_by(4)
                    .for_each(|i| check("concurrent", i));
            });
        }
    });
}

struct CancelAt {
    frame: u32,
    delivered: Vec<u32>,
}

impl FrameSink for CancelAt {
    fn consume(&mut self, frame: u32, _rgba: &[u8]) -> Result<(), RasterError> {
        if frame == self.frame {
            return Err(RasterError::Cancelled);
        }
        self.delivered.push(frame);
        Ok(())
    }
}

/// A cancelled stream stops with the sink's error and leaves the backend usable,
/// including while frames are still in flight.
fn assert_cancellation_is_clean(backend: &dyn RasterizerBackend) {
    let (_dir, assets) = assets();
    let fixtures = fixtures::all();
    // Mix supported and CPU-fallback scenes so both kinds are in flight.
    let scene_for = |frame: u32| {
        let name = ["aligned_rects", "blur", "overlay"][frame as usize % 3];
        let fixture = fixtures.iter().find(|f| f.name == name).unwrap();
        (fixture.build)(frame, &assets)
    };
    let mut sink = CancelAt {
        frame: 4,
        delivered: Vec::new(),
    };
    let result = backend.render_stream(16, &|f| Ok(scene_for(f)), &config, &mut sink);
    assert!(
        matches!(result, Err(RasterError::Cancelled)),
        "expected the sink's cancellation, got {result:?}"
    );
    assert_eq!(sink.delivered, [0, 1, 2, 3]);

    let mut sink = CancelAt {
        frame: u32::MAX,
        delivered: Vec::new(),
    };
    backend
        .render_stream(6, &|f| Ok(scene_for(f)), &config, &mut sink)
        .expect("backend must work after a cancelled stream");
    assert_eq!(sink.delivered, [0, 1, 2, 3, 4, 5]);
}

/// Sizes nothing can render must be errors, not panics or empty frames.
fn assert_rejects_empty_frames(backend: &dyn RasterizerBackend) {
    let scene = rust_motion_rasterizer::Scene {
        nodes: vec![fixtures::background(rust_motion_rasterizer::Color::WHITE)],
    };
    for (width, height) in [(0, HEIGHT), (WIDTH, 0)] {
        let result = backend.render_frame(&scene, &FrameConfig::new(width, height, 0, FPS));
        assert!(result.is_err(), "{width}x{height} was accepted");
    }
}

#[test]
fn every_fixture_draws_something() {
    let cpu = TinySkiaBackend::new();
    let (_dir, assets) = assets();
    let mut names = std::collections::HashSet::new();
    for fixture in fixtures::all() {
        assert!(
            names.insert(fixture.name),
            "duplicate fixture {}",
            fixture.name
        );
        let image = cpu
            .render_frame(&(fixture.build)(0, &assets), &config(0))
            .unwrap();
        let first = *image.get_pixel(0, 0);
        assert!(
            image.pixels().any(|p| *p != first),
            "'{}' renders a flat image and would compare nothing",
            fixture.name
        );
    }
}

#[test]
fn cpu_conformance() {
    let cpu = TinySkiaBackend::new();
    let mut report = Report::new("cpu", "tiny-skia");
    golden_entries(&mut report, &cpu);
    assert_order_independent(&cpu);
    assert_cancellation_is_clean(&cpu);
    assert_rejects_empty_frames(&cpu);
    report.finish();
}

#[cfg(feature = "gpu")]
#[test]
fn wgpu_conformance() {
    use rust_motion_rasterizer::WgpuBackend;

    let gpu = match WgpuBackend::new() {
        Ok(gpu) => gpu,
        Err(error) => return skip("wgpu", error),
    };
    let info = gpu.adapter_info();
    let mut report = Report::new(
        "wgpu",
        format!("{} ({}, {})", info.name, info.backend, info.device_type),
    );
    golden_entries(&mut report, &gpu);
    let path = || Path {
        cpu_frames: gpu.render_stats().cpu_fallback_frames + gpu.cpu_island_frames(),
        reason: gpu.last_cpu_fallback_reason(),
    };
    fixture_entries(&mut report, &gpu, &path, true);
    assert_order_independent(&gpu);
    assert_cancellation_is_clean(&gpu);
    assert_rejects_empty_frames(&gpu);
    assert_oversized_frames_match_cpu(&gpu);
    report.finish();
}

/// Wider than any adapter's texture limit: the frame must still render.
#[cfg(feature = "gpu")]
fn assert_oversized_frames_match_cpu(backend: &dyn RasterizerBackend) {
    let scene = rust_motion_rasterizer::Scene {
        nodes: vec![fixtures::rect(
            8.0,
            0.0,
            64.0,
            4.0,
            rust_motion_rasterizer::Color::WHITE,
        )],
    };
    let config = FrameConfig::new(70_000, 4, 0, FPS);
    let expected = TinySkiaBackend::new()
        .render_frame(&scene, &config)
        .expect("CPU render of a wide frame");
    let actual = backend
        .render_frame(&scene, &config)
        .expect("oversized frames fall back to the CPU");
    assert!(actual == expected, "oversized frame differs from the CPU");
}

#[cfg(all(target_os = "macos", feature = "metal"))]
#[test]
fn metal_conformance() {
    use rust_motion_rasterizer::MetalComputeExecutor;

    let metal = match MetalComputeExecutor::new() {
        Ok(metal) => metal,
        Err(error) => return skip("metal", error),
    };
    let mut report = Report::new("metal", "system default device");
    golden_entries(&mut report, &metal);
    // The Metal executor rasterizes 2D content on the CPU, so it declares no
    // per-fixture path; frames without any GPU pass are reported as unsupported.
    let path = || Path {
        cpu_frames: RasterizerBackend::render_stats(&metal).cpu_fallback_frames,
        reason: Some("no Metal pass; rasterized on the CPU".into()),
    };
    fixture_entries(&mut report, &metal, &path, false);
    assert_order_independent(&metal);
    assert_cancellation_is_clean(&metal);
    assert_rejects_empty_frames(&metal);
    report.finish();
}

#[cfg(any(feature = "gpu", all(target_os = "macos", feature = "metal")))]
fn skip(backend: &'static str, error: impl std::fmt::Display) {
    assert!(
        !std::env::var("RUST_MOTION_REQUIRE_GPU").is_ok_and(|v| !v.is_empty() && v != "0"),
        "RUST_MOTION_REQUIRE_GPU is set but {backend} does not initialize: {error}"
    );
    let mut report = Report::new(backend, "none");
    let cases = fixtures::all();
    for fixture in cases {
        report.entries.push(Entry {
            detail: error.to_string(),
            ..Entry::new(
                fixture.name,
                fixture.category,
                0,
                Status::Skipped,
                fixture.tolerance.rationale,
            )
        });
    }
    report.finish();
}
