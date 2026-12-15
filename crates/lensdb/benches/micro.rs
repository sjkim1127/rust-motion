//! Micro-benchmarks for `rust-motion-lensdb`.
//!
//! Measures parsing a synthetic lensfun-format database (64 cameras, 256
//! zoom lenses with distortion, TCA and vignetting calibrations; made-up
//! coefficients, generated in code), identifying a lens from EXIF strings,
//! evaluating the interpolated radial models, and fitting a shot's correction
//! to the DNG `WarpRectilinear` / `FixVignetteRadial` polynomials.
//!
//! Run with: `cargo bench -p rust-motion-lensdb --bench micro`

use std::fmt::Write as _;
use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use rust_motion_lensdb::{LensDb, Shot};

const CAMERAS: usize = 64;
const LENSES: usize = 256;
const RADII: usize = 1024;

/// A deterministic lensfun-format document.
fn database() -> String {
    let mut xml =
        String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<lensdatabase version=\"2\">\n");
    for m in 0..4 {
        let _ = writeln!(xml, "  <mount><name>Mount {m}</name></mount>");
    }
    for i in 0..CAMERAS {
        let _ = writeln!(
            xml,
            "  <camera><maker>Benchcam</maker><model>BC-{i}</model><mount>Mount {}</mount><cropfactor>{}</cropfactor></camera>",
            i % 4,
            if i % 2 == 0 { "1" } else { "1.5" }
        );
    }
    for i in 0..LENSES {
        let wide = 12 + (i % 24);
        let tele = wide * 3;
        let s = (i % 17) as f64 * 0.001;
        let _ = write!(
            xml,
            "  <lens>\n    <maker>Lensco</maker>\n    <model>Lensco {wide}-{tele}mm f/2.8 Series {i}</model>\n    <mount>Mount {}</mount>\n    <cropfactor>1</cropfactor>\n    <calibration>\n",
            i % 4
        );
        for (k, focal) in [wide, wide * 2, tele].into_iter().enumerate() {
            let a = 0.01 - s - k as f64 * 0.004;
            let _ = write!(
                xml,
                "      <distortion model=\"ptlens\" focal=\"{focal}\" a=\"{a}\" b=\"{}\" c=\"0.002\" />\n      <tca model=\"poly3\" focal=\"{focal}\" vr=\"1.0002\" vb=\"0.9998\" cr=\"0\" cb=\"0\" br=\"0.0001\" bb=\"-0.0001\" />\n",
                -0.03 + s
            );
            for (aperture, k1) in [(2.8, -0.55), (5.6, -0.3), (11.0, -0.15)] {
                let _ = writeln!(
                    xml,
                    "      <vignetting model=\"pa\" focal=\"{focal}\" aperture=\"{aperture}\" distance=\"1000\" k1=\"{k1}\" k2=\"0.12\" k3=\"-0.04\" />"
                );
            }
        }
        xml.push_str("    </calibration>\n  </lens>\n");
    }
    xml.push_str("</lensdatabase>\n");
    xml
}

fn lensdb(c: &mut Criterion) {
    let mut group = c.benchmark_group("lensdb");
    let xml = database();

    group.throughput(Throughput::Bytes(xml.len() as u64));
    group.bench_function("parse_256_lenses", |b| {
        b.iter(|| black_box(LensDb::parse(black_box(&xml)).expect("parse")))
    });

    let db = LensDb::parse(&xml).expect("parse");
    let camera = db.find_camera("Benchcam", "BC-7").expect("camera");
    group.throughput(Throughput::Elements(LENSES as u64));
    group.bench_function("find_lens_256", |b| {
        b.iter(|| {
            black_box(db.find_lens(
                Some("Lensco"),
                black_box("Lensco 19-57mm F2.8 Series 199"),
                Some(camera),
            ))
        })
    });

    let profile = &db.lenses[199];
    let radii: Vec<f64> = (0..RADII).map(|i| i as f64 / RADII as f64 * 1.4).collect();
    group.throughput(Throughput::Elements(RADII as u64));
    group.bench_function("distortion_tca_ratio_1024_radii", |b| {
        b.iter(|| {
            let mut acc = 0.0;
            for &r in &radii {
                let d = profile.distortion_ratio(40.0, r);
                acc += d * profile.tca_ratio(40.0, 0, r * d);
            }
            black_box(acc)
        })
    });

    group.bench_function("vignetting_attenuation_1024_radii", |b| {
        b.iter(|| {
            let mut acc = 0.0;
            for &r in &radii {
                acc += profile
                    .vignetting_attenuation(40.0, Some(4.0), Some(3.0), r)
                    .unwrap_or(1.0);
            }
            black_box(acc)
        })
    });

    let shot = Shot {
        focal: 40.0,
        aperture: Some(4.0),
        distance: Some(3.0),
        crop_factor: Some(1.0),
        width: 6000.0,
        height: 4000.0,
    };
    group.throughput(Throughput::Elements(1));
    group.bench_function("correction_fit", |b| {
        b.iter(|| black_box(profile.correction(black_box(&shot))))
    });

    group.finish();
}

criterion_group!(benches, lensdb);
criterion_main!(benches);
