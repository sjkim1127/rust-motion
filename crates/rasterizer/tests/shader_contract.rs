//! What the CPU rasterizer does with the WGSL of a `shader()` node: it does not run it, but it
//! rejects a source that does not compile, as the GPU backend does.

#[cfg(feature = "gpu")]
use rust_motion_rasterizer::validate_wgsl_shader;
use rust_motion_rasterizer::{
    render_still_fallible, render_to_video, FrameConfig, PipeConfig, RasterizerBackend,
    RenderControl, Scene, SceneNode, StillImageFormat, TinySkiaBackend, VideoCodec,
    SHADER_PLACEHOLDER_WARNING,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

fn shader(source: &str) -> Value {
    json!({"Shader": {"x": 0.0, "y": 0.0, "w": 32.0, "h": 32.0, "source": source}})
}

fn render(node: Value) -> Result<(), String> {
    let mut scene = Scene::new();
    scene.push(serde_json::from_value::<SceneNode>(node).expect("scene node"));
    TinySkiaBackend::headless()
        .render_frame(&scene, &FrameConfig::new(32, 32, 0, 30.0))
        .map(drop)
        .map_err(|error| error.to_string())
}

/// The containers a node can be nested in, including ones that never draw it.
fn nestings(node: Value) -> Vec<(&'static str, Value)> {
    let identity = json!({"tx": 0.0, "ty": 0.0, "scale_x": 1.0, "scale_y": 1.0, "rotate_deg": 0.0});
    let empty = json!({"Group": {"transform": identity, "opacity": 1.0, "children": []}});
    let mut invisible = node.clone();
    invisible["Shader"]["opacity"] = json!(0.0);
    let mut sizeless = node.clone();
    sizeless["Shader"]["w"] = json!(0.0);
    vec![
        ("top level", node.clone()),
        ("opacity 0", invisible),
        ("zero width", sizeless),
        (
            "hidden group",
            json!({"Group": {"transform": identity, "opacity": 0.0, "children": [node]}}),
        ),
        ("null object", json!({"NullObject": {"children": [node]}})),
        ("layer", json!({"Layer": {"children": [node]}})),
        (
            "layer mask",
            json!({"Layer": {"mask": [node], "children": []}}),
        ),
        (
            "track matte target",
            json!({"TrackMatte": {"target": node, "matte": empty}}),
        ),
        (
            "track matte matte",
            json!({"TrackMatte": {"target": empty, "matte": node}}),
        ),
    ]
}

#[test]
fn a_source_that_does_not_compile_is_an_error_wherever_it_is() {
    for (place, node) in nestings(shader("return nothing;")) {
        let error = render(node).expect_err(place);
        assert!(
            error.contains("shader does not compile"),
            "{place}: {error}"
        );
    }
}

/// Sources a GPU cannot build a pipeline from, with what is wrong with each.
const REJECTED: &[(&str, &str)] = &[
    ("syntax", "return vec4<f32>(1.0"),
    ("type", "return vec3<f32>(1.0);"),
    (
        "no fs_main",
        "@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
    ),
    (
        "no vs_main",
        "@vertex fn vertex() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); }
         @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
    ),
    (
        "output type",
        "@fragment fn fs_main() -> @location(0) vec3<f32> { return vec3<f32>(1.0); }",
    ),
    (
        "texture binding",
        "@group(0) @binding(1) var t: texture_2d<f32>;
         @fragment fn fs_main() -> @location(0) vec4<f32> {
             return textureLoad(t, vec2<i32>(0), 0);
         }",
    ),
    (
        "unknown input",
        "@fragment fn fs_main(@location(3) x: f32) -> @location(0) vec4<f32> {
             return vec4<f32>(x);
         }",
    ),
    (
        "vertex input",
        "@vertex fn vs_main(@location(0) p: vec2<f32>) -> @builtin(position) vec4<f32> {
             return vec4<f32>(p, 0.0, 1.0);
         }
         @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
    ),
    (
        "duplicate",
        "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }
         @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
    ),
];

/// Every form a source can take.
const ACCEPTED: &[&str] = &[
    "return vec4<f32>(uv, time, 1.0);",
    "return vec4<f32>(in.uv, resolution.x / u.resolution.y, params.w);",
    "@fragment fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
         return vec4<f32>(in.uv, u.time, u.params.x);
     }",
    "@fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
    "@vertex fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
         return vec4<f32>(f32(i), 0.0, 0.0, 1.0);
     }
     @fragment fn fs_main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }",
];

#[test]
fn sources_the_gpu_would_reject_are_errors() {
    for (problem, source) in REJECTED {
        let error = render(shader(source)).expect_err(problem);
        assert!(
            error.contains("shader does not compile"),
            "{problem}: {error}"
        );
    }
}

#[test]
fn every_form_of_source_still_renders() {
    // A blank source draws the placeholder, as before.
    for source in ["", "   \n"].iter().chain(ACCEPTED) {
        render(shader(source)).unwrap_or_else(|error| panic!("{source:?}: {error}"));
    }
}

fn shader_scene(opacity: f32) -> Scene {
    let mut node = shader(ACCEPTED[0]);
    node["Shader"]["opacity"] = json!(opacity);
    let mut scene = Scene::new();
    for _ in 0..2 {
        scene.push(serde_json::from_value::<SceneNode>(node.clone()).expect("scene node"));
    }
    scene
}

#[test]
fn the_placeholder_warning_is_held_once_until_it_is_taken() {
    let backend = TinySkiaBackend::headless();
    let config = FrameConfig::new(32, 32, 0, 30.0);
    backend.render_frame(&shader_scene(0.0), &config).unwrap();
    assert!(backend.take_warnings().is_empty(), "nothing was drawn");

    for _ in 0..2 {
        for _ in 0..3 {
            backend.render_frame(&shader_scene(1.0), &config).unwrap();
        }
        assert_eq!(backend.take_warnings(), [SHADER_PLACEHOLDER_WARNING]);
        assert!(backend.take_warnings().is_empty());
    }
}

#[test]
fn each_render_reports_the_placeholder_warning_once() {
    let dir = tempfile::tempdir().unwrap();
    let backend = TinySkiaBackend::headless();
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let control = RenderControl::new().with_warnings({
        let warnings = Arc::clone(&warnings);
        move |warning| warnings.lock().unwrap().push(warning.to_string())
    });
    // Raised before the renders below, and not theirs.
    backend
        .render_frame(&shader_scene(1.0), &FrameConfig::new(32, 32, 0, 30.0))
        .unwrap();

    let config = PipeConfig::new(32, 32, 30.0, 4, dir.path().join("video.rmlc"))
        .with_codec(VideoCodec::Lossless)
        .with_control(control.clone());
    for renders in 1..=2 {
        render_to_video(&backend, &config, |_| shader_scene(1.0)).unwrap();
        assert_eq!(warnings.lock().unwrap().len(), renders);
    }
    render_still_fallible(
        &backend,
        32,
        32,
        30.0,
        0,
        &dir.path().join("still.png"),
        StillImageFormat::Png,
        &control,
        |_| Ok::<_, String>(shader_scene(1.0)),
    )
    .unwrap();
    assert_eq!(*warnings.lock().unwrap(), [SHADER_PLACEHOLDER_WARNING; 3]);

    // A render without the placeholder reports nothing.
    render_to_video(&backend, &config, |_| Scene::new()).unwrap();
    assert_eq!(warnings.lock().unwrap().len(), 3);
}

/// `validate_wgsl_shader` has to agree with what the GPU accepts.
#[cfg(feature = "gpu")]
#[test]
fn the_validator_agrees_with_the_gpu_pipeline() {
    let runner = match rust_motion_rasterizer::WgpuShaderRunner::new() {
        Ok(runner) => runner,
        Err(error) => {
            // RUST_MOTION_REQUIRE_GPU makes the GPU CI jobs fail instead.
            assert!(
                !std::env::var("RUST_MOTION_REQUIRE_GPU").is_ok_and(|v| !v.is_empty() && v != "0"),
                "RUST_MOTION_REQUIRE_GPU is set but no GPU adapter works: {error}"
            );
            eprintln!("skipped: no GPU adapter ({error})");
            return;
        }
    };
    let cases = REJECTED
        .iter()
        .map(|&(_, source)| source)
        .chain(ACCEPTED.iter().copied());
    for source in cases {
        let gpu = runner.render(8, 8, 0.0, [0.0; 4], source);
        let cpu = validate_wgsl_shader(source);
        assert_eq!(
            gpu.is_ok(),
            cpu.is_ok(),
            "{source}\nGPU: {:?}\nvalidator: {:?}",
            gpu.err(),
            cpu.err()
        );
    }
}
