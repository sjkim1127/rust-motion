//! The GPU backend selected from the CLI must enforce the media sandbox.
#![cfg(all(feature = "gpu", feature = "rhai"))]

use rust_motion_cli::{execute_render_command, RenderBackend, RenderCodec, RenderRequest};
use rust_motion_rasterizer::WgpuBackend;
use std::path::{Path, PathBuf};

fn request(script: PathBuf, props: PathBuf, output: PathBuf, sandbox_root: &Path) -> RenderRequest {
    RenderRequest {
        composition: None,
        script: Some(script),
        props: Some(props),
        output,
        audio: Vec::new(),
        width: 16,
        height: 16,
        scale: 1.0,
        fps: 30.0,
        duration: 1,
        backend: RenderBackend::Gpu,
        codec: RenderCodec::Png,
        frame_start: 0,
        frame_end: Some(0),
        frame_step: 1,
        concurrency: None,
        timeout_seconds: None,
        crf: 18,
        preset: "fast".into(),
        hw_accel: rust_motion_rasterizer::HwAccel::Disabled,
        encoder: rust_motion_rasterizer::EncoderBackend::Auto,
        sandbox_roots: vec![sandbox_root.to_path_buf()],
        permissive: false,
    }
}

#[tokio::test]
async fn gpu_render_command_blocks_image_outside_sandbox_root() {
    if let Err(error) = WgpuBackend::new() {
        eprintln!("GPU backend unavailable; skipping GPU sandbox CLI test: {error}");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let secret = dir.path().join("secret.png");
    image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]))
        .save(&secret)
        .unwrap();
    let secret = secret.canonicalize().unwrap();
    let script = root.join("scene.rhai");
    std::fs::write(
        &script,
        r#"fn render(ctx, props) {
    let output = scene();
    output.image(0.0, 0.0, 16.0, 16.0, props.image, "fill", 1.0);
    output
}"#,
    )
    .unwrap();
    let props = root.join("props.json");
    std::fs::write(&props, serde_json::json!({ "image": secret }).to_string()).unwrap();
    let output = root.join("out.png");

    let result = execute_render_command(&request(script, props, output.clone(), &root)).await;

    let error = match result {
        Err(error) => format!("{error:#}"),
        Ok(()) => panic!(
            "outside image was rendered, first pixel: {:?}",
            image::open(&output).unwrap().to_rgba8().get_pixel(0, 0).0
        ),
    };
    assert!(
        error.contains("outside allowed sandbox roots"),
        "unexpected error: {error}"
    );
    assert!(!output.exists(), "no frame may be written");
}
