//! Files a script reads while it is evaluated must stay inside the media sandbox.
#![cfg(feature = "rhai")]

use rust_motion_cli::{execute_render_command, RenderBackend, RenderCodec, RenderRequest};
use std::path::{Path, PathBuf};

/// Lays a text box out on a scene it throws away, so only the layout step, not
/// the rasterizer, ever touches the font.
const SCRIPT: &str = r##"
fn render(ctx, props) {
    let discarded = scene();
    discarded.text_box(0.0, 0.0, 16.0, 16.0, "Hi", 8.0, 4.0, 1, "#ffffff", props.font, "center");
    scene()
}
"##;

/// Render one frame of [`SCRIPT`] with a font at `font`, under the default
/// sandbox of a script located in `root`.
async fn render_with_font(root: &Path, font: &Path) -> anyhow::Result<()> {
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../rasterizer/assets/fonts/NotoSans-Regular.ttf"),
        font,
    )?;
    let script = root.join("scene.rhai");
    std::fs::write(&script, SCRIPT)?;
    let props = root.join("props.json");
    std::fs::write(&props, serde_json::json!({ "font": font }).to_string())?;
    execute_render_command(&RenderRequest {
        composition: None,
        script: Some(script),
        props: Some(props),
        output: root.join("out.png"),
        audio: Vec::new(),
        width: 16,
        height: 16,
        scale: 1.0,
        fps: 30.0,
        duration: 1,
        backend: RenderBackend::Native,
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
        sandbox_roots: Vec::new(),
        permissive: false,
    })
    .await
}

/// A temporary directory with a script `root` and an `outside` sibling.
fn sandbox() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    let outside = dir.path().join("outside");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&outside).unwrap();
    let root = root.canonicalize().unwrap();
    let outside = outside.canonicalize().unwrap();
    (dir, root, outside)
}

#[tokio::test]
async fn script_text_box_cannot_read_a_font_outside_the_sandbox() {
    let (_dir, root, outside) = sandbox();

    let result = render_with_font(&root, &outside.join("secret.ttf")).await;

    let error = format!(
        "{:#}",
        result.expect_err("the script laid out text with a font outside the sandbox")
    );
    assert!(
        error.contains("outside allowed sandbox roots"),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn script_text_box_can_read_a_font_inside_the_sandbox() {
    let (_dir, root, _outside) = sandbox();

    render_with_font(&root, &root.join("inner.ttf"))
        .await
        .unwrap();
}
