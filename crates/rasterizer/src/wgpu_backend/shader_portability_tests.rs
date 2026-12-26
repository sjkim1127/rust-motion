//! Static checks of the built-in WGSL for operations whose result depends on the
//! driver. They need no GPU, so they also guard the drivers CI cannot run.

use std::collections::BTreeSet;
use std::path::Path;

use naga::valid::{Capabilities, ValidationFlags, Validator};

use super::{color, compute, noise, pipeline, scene3d, vfx_compute};

/// Every built-in shader module as the backend hands it to wgpu, with the files
/// and constants it is made of.
fn built_in_shaders() -> Vec<(&'static [&'static str], String)> {
    macro_rules! files {
        ($($file:literal),*) => {
            [$((&[$file] as &[&str], include_str!($file).to_string())),*]
        };
    }
    macro_rules! constants {
        ($($module:ident::$name:ident),*) => {
            [$((&[stringify!($name)] as &[&str], $module::$name.to_string())),*]
        };
    }
    let mut shaders = Vec::new();
    shaders.extend(files![
        "crystallize.wgsl",
        "extrude.wgsl",
        "histogram.wgsl",
        "lens_blur.wgsl",
        "matte.wgsl",
        "morphology.wgsl",
        "oil_paint.wgsl",
        "photo.wgsl",
        "reduce_noise.wgsl",
        "relight.wgsl",
        "separable.wgsl",
        "shape_blur.wgsl",
        "variable.wgsl"
    ]);
    shaders.extend(constants![
        color::COLOR_WGSL,
        compute::APPLY_MASK_WGSL,
        compute::COMPUTE_WGSL,
        compute::EXTRA_FX_WGSL,
        compute::LUT3D_WGSL,
        compute::PHOTO_FX_WGSL,
        compute::RESAMPLE_WGSL,
        noise::NOISE_WGSL,
        vfx_compute::DISPLACEMENT_WGSL,
        vfx_compute::VFX_BASIC_WGSL,
        vfx_compute::VFX_DUAL_WGSL
    ]);
    macro_rules! entries {
        ($($entry:ident),*) => {
            [$((
                &["SHADER_COMMON", stringify!($entry)] as &[&str],
                format!("{}\n{}", pipeline::SHADER_COMMON, pipeline::$entry),
            )),*]
        };
    }
    shaders.extend(entries![
        SHADER_ANALYTIC_ENTRY,
        SHADER_IMAGE_ENTRY,
        SHADER_MESH_ENTRY,
        SHADER_TEXT_ENTRY
    ]);
    shaders.push((&["scene3d.wgsl"], scene3d::shader_source()));
    shaders
}

/// The line of every `%` in `source` whose operands are signed integers.
fn signed_remainders(source: &str) -> Vec<u32> {
    let module = naga::front::wgsl::parse_str(source).expect("shader parses");
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .expect("shader validates");
    let functions = module
        .functions
        .iter()
        .map(|(handle, function)| (function, &info[handle]));
    let entry_points = module
        .entry_points
        .iter()
        .enumerate()
        .map(|(index, entry)| (&entry.function, info.get_entry_point(index)));

    let mut lines = Vec::new();
    for (function, info) in functions.chain(entry_points) {
        for (handle, expression) in function.expressions.iter() {
            if let naga::Expression::Binary {
                op: naga::BinaryOperator::Modulo,
                left,
                ..
            } = *expression
            {
                let kind = info[left].ty.inner_with(&module.types).scalar_kind();
                if kind == Some(naga::ScalarKind::Sint) {
                    let span = function.expressions.get_span(handle);
                    lines.push(span.location(source).line_number);
                }
            }
        }
    }
    lines.sort_unstable();
    lines
}

/// The check below finds what it is meant to find.
#[test]
fn signed_remainders_are_detected() {
    let source = "
        fn scalar(a: i32, b: i32) -> i32 { return a % b; }
        fn vector(a: vec2<i32>) -> vec2<i32> { return a % 8; }
        fn others(a: u32, b: f32) -> f32 { return f32(a % 8u) + b % 8.0; }
    ";
    assert_eq!(signed_remainders(source), [2, 3]);
}

/// naga lowers a signed `%` to `OpSRem`, and Vulkan leaves its result undefined
/// when an operand is negative: NVIDIA returns something else than the CPU.
/// Shaders compute `a - a / b * b` instead.
#[test]
fn built_in_shaders_take_no_signed_remainder() {
    let found: Vec<String> = built_in_shaders()
        .iter()
        .flat_map(|(names, source)| {
            signed_remainders(source)
                .into_iter()
                .map(move |line| format!("{} line {line}", names.join(" + ")))
        })
        .collect();
    assert!(found.is_empty(), "signed `%` in:\n{}", found.join("\n"));
}

/// A shader added to the backend must also be added to the list above.
#[test]
fn every_built_in_shader_is_checked() {
    let listed: BTreeSet<String> = built_in_shaders()
        .iter()
        .flat_map(|(names, _)| names.iter().map(ToString::to_string))
        .collect();
    let mut expected = BTreeSet::new();
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/wgpu_backend");
    for entry in std::fs::read_dir(directory).expect("backend sources") {
        let path = entry.expect("directory entry").path();
        let name = path.file_name().expect("file name").to_string_lossy();
        match path.extension().and_then(|e| e.to_str()) {
            Some("wgsl") => {
                expected.insert(name.into_owned());
            }
            Some("rs") if !name.ends_with("tests.rs") => {
                let source = std::fs::read_to_string(&path).expect("source file");
                let parts: Vec<&str> = source.split(": &str = r#\"").collect();
                for pair in parts.windows(2) {
                    let body = pair[1].split("\"#").next().unwrap_or_default();
                    let attributes = ["@group(", "@compute", "@vertex", "@fragment"];
                    if attributes.iter().any(|a| body.contains(a)) {
                        let name = pair[0].rsplit(' ').next().unwrap_or_default();
                        expected.insert(name.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    let missing: Vec<&String> = expected.difference(&listed).collect();
    assert!(missing.is_empty(), "shaders not checked: {missing:?}");
}
