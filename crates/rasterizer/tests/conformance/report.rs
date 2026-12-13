//! Machine-readable results and image artifacts.
//!
//! Each backend writes `<dir>/<backend>.json`. Failing comparisons also write
//! `expected`, `actual` and amplified `diff` PNGs. `<dir>` is
//! `RUST_MOTION_CONFORMANCE_DIR`, or a directory under Cargo's test tmpdir.

use std::path::PathBuf;

use image::RgbaImage;
use serde::Serialize;

use crate::fixtures::Tolerance;

/// Operations #166 names that no fixture covers yet, with the reason.
const NOT_COVERED: &[&str] = &[
    "hdr: Scene output is 8-bit RGBA, there is no HDR render path to compare",
    "gif, lottie, emoji, audio visualizer: no fixture yet",
    "vector shape, animated stroke, custom shader nodes: no fixture yet",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pass,
    Fail,
    /// The backend used the CPU for this case; the output was still checked.
    Unsupported,
    /// A recorded backend bug; see `known.rs`.
    Known,
    /// The backend could not run here.
    Skipped,
}

#[derive(Debug, Serialize)]
pub struct Entry {
    pub name: String,
    pub category: String,
    pub frame: u32,
    pub status: Status,
    pub mean_abs_diff: f64,
    pub max_diff: u8,
    pub outlier_fraction: f64,
    pub tolerance_rationale: &'static str,
    pub detail: String,
}

impl Entry {
    pub fn new(
        name: impl Into<String>,
        category: impl Into<String>,
        frame: u32,
        status: Status,
        tolerance_rationale: &'static str,
    ) -> Self {
        Self {
            name: name.into(),
            category: category.into(),
            frame,
            status,
            mean_abs_diff: 0.0,
            max_diff: 0,
            outlier_fraction: 0.0,
            tolerance_rationale,
            detail: String::new(),
        }
    }

    /// The name `known.rs` refers to. Golden and fixture names overlap.
    pub fn key(&self) -> String {
        if self.category == "golden" {
            format!("golden:{}", self.name)
        } else {
            self.name.clone()
        }
    }

    /// Reclassify this result if `known.rs` records the case.
    pub fn apply_known(mut self, backend: &str) -> Self {
        let Some(known) = crate::known::find(backend, &self.key()) else {
            return self;
        };
        let measured = if self.category == "golden" {
            f64::from(self.max_diff)
        } else {
            self.mean_abs_diff
        };
        if self.status != Status::Fail {
            self.status = Status::Fail;
            self.detail = format!(
                "no longer diverges; remove it from known.rs ({})",
                known.reason
            );
        } else if measured <= known.limit {
            self.status = Status::Known;
            self.detail = known.reason.into();
        } else {
            self.detail = format!("worse than the recorded {}: {}", known.limit, self.detail);
        }
        self
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub backend: &'static str,
    pub adapter: String,
    pub not_covered: &'static [&'static str],
    pub entries: Vec<Entry>,
}

pub struct Diff {
    pub mean: f64,
    pub max: u8,
    pub outliers: f64,
}

pub fn diff(expected: &RgbaImage, actual: &RgbaImage, outlier_above: u8) -> Diff {
    assert_eq!(expected.dimensions(), actual.dimensions());
    let mut sum = 0u64;
    let mut max = 0u8;
    let mut outliers = 0u64;
    for (a, b) in expected.pixels().zip(actual.pixels()) {
        let mut worst = 0u8;
        for (x, y) in a.0.iter().zip(b.0) {
            let d = x.abs_diff(y);
            sum += u64::from(d);
            worst = worst.max(d);
        }
        max = max.max(worst);
        outliers += u64::from(worst > outlier_above);
    }
    let pixels = f64::from(expected.width()) * f64::from(expected.height());
    Diff {
        mean: sum as f64 / (pixels * 4.0),
        max,
        outliers: outliers as f64 / pixels,
    }
}

impl Diff {
    pub fn within(&self, tolerance: &Tolerance) -> bool {
        self.mean <= tolerance.mean && self.outliers <= tolerance.outliers
    }
}

fn output_dir() -> PathBuf {
    let dir = std::env::var_os("RUST_MOTION_CONFORMANCE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("conformance"));
    std::fs::create_dir_all(&dir).expect("create conformance output directory");
    dir
}

pub fn save_images(
    backend: &str,
    name: &str,
    frame: u32,
    expected: &RgbaImage,
    actual: &RgbaImage,
) -> PathBuf {
    let dir = output_dir();
    let stem = format!("{backend}-{name}-{frame}");
    let amplified = RgbaImage::from_fn(expected.width(), expected.height(), |x, y| {
        let a = expected.get_pixel(x, y).0;
        let b = actual.get_pixel(x, y).0;
        let alpha = a[3].abs_diff(b[3]);
        let channel = |i: usize| a[i].abs_diff(b[i]).max(alpha).saturating_mul(8);
        image::Rgba([channel(0), channel(1), channel(2), 255])
    });
    for (suffix, image) in [
        ("expected", expected),
        ("actual", actual),
        ("diff", &amplified),
    ] {
        image
            .save(dir.join(format!("{stem}-{suffix}.png")))
            .expect("write conformance image");
    }
    dir.join(format!("{stem}-diff.png"))
}

impl Report {
    pub fn new(backend: &'static str, adapter: impl Into<String>) -> Self {
        Self {
            backend,
            adapter: adapter.into(),
            not_covered: NOT_COVERED,
            entries: Vec::new(),
        }
    }

    /// Write the JSON report, print a summary and fail on any failed case.
    pub fn finish(mut self) {
        let seen: Vec<String> = self.entries.iter().map(|e| e.key()).collect();
        for name in crate::known::unused(self.backend, &seen) {
            if self.entries.iter().all(|e| e.status == Status::Skipped) {
                break;
            }
            self.entries.push(Entry {
                detail: "listed in known.rs but no such case exists".into(),
                ..Entry::new(name, "known", 0, Status::Fail, "")
            });
        }
        let path = output_dir().join(format!("{}.json", self.backend));
        std::fs::write(&path, serde_json::to_vec_pretty(&self).unwrap())
            .expect("write conformance report");
        let count = |status| self.entries.iter().filter(|e| e.status == status).count();
        eprintln!(
            "{} ({}): {} pass, {} fail, {} known, {} unsupported, {} skipped; report {}",
            self.backend,
            self.adapter,
            count(Status::Pass),
            count(Status::Fail),
            count(Status::Known),
            count(Status::Unsupported),
            count(Status::Skipped),
            path.display()
        );
        let failures: Vec<String> = self
            .entries
            .iter()
            .filter(|e| e.status == Status::Fail)
            .map(|e| {
                format!(
                    "{}/{} frame {}: mean {:.3}, max {}, outliers {:.4}: {}",
                    e.category,
                    e.name,
                    e.frame,
                    e.mean_abs_diff,
                    e.max_diff,
                    e.outlier_fraction,
                    e.detail
                )
            })
            .collect();
        assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    }
}
