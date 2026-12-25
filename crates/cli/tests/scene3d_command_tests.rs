//! `rust-motion scene3d render`, run as a program.

use serde_json::{json, Value};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn render(dir: &Path, scene: &str) -> Output {
    std::fs::write(dir.join("scene.json"), scene).unwrap();
    Command::new(env!("CARGO_BIN_EXE_rust-motion"))
        .args(["scene3d", "render", "scene.json", "-o", "out.png"])
        .current_dir(dir)
        .output()
        .unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn renders_the_example_scene_to_png() {
    let dir = tempfile::tempdir().unwrap();
    let example =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/scene3d/cup-table-lamp.json");

    let output = render(dir.path(), &std::fs::read_to_string(example).unwrap());

    assert!(output.status.success(), "{}", stderr(&output));
    let picture = image::open(dir.path().join("out.png")).unwrap();
    assert_eq!((picture.width(), picture.height()), (1280, 720));
}

#[test]
fn a_broken_scene_exits_4_and_keeps_the_old_output() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("out.png"), b"old").unwrap();

    let output = render(dir.path(), r#"{"nodes": [{"id": "a"}]"#);

    assert_eq!(output.status.code(), Some(4), "{}", stderr(&output));
    assert!(stderr(&output).contains("[parse]"), "{}", stderr(&output));
    assert_eq!(std::fs::read(dir.path().join("out.png")).unwrap(), b"old");
}

#[test]
fn an_asset_outside_the_scene_folder_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let scene_dir = dir.path().join("scene");
    std::fs::create_dir(&scene_dir).unwrap();
    std::fs::write(dir.path().join("secret.glb"), b"glTF").unwrap();

    let output = render(
        &scene_dir,
        r#"{"nodes": [{"id": "a", "shape": {"type": "gltf", "path": "../secret.glb"}}]}"#,
    );

    assert_eq!(output.status.code(), Some(4), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("[asset]") && stderr(&output).contains("outside"),
        "{}",
        stderr(&output)
    );
    assert!(!scene_dir.join("out.png").exists());
}

#[test]
fn a_model_path_is_judged_by_its_text_before_the_disk_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let scene = |path: Value| {
        json!({"nodes": [{"id": "a", "shape": {"type": "gltf", "path": path}}]}).to_string()
    };
    // Neither file exists, so looking one up would say that and not name the rule.
    for (path, rule) in [
        (json!(dir.path().join("nowhere/model.glb")), "relative"),
        (json!("../missing.glb"), "outside"),
        (json!("models/../../missing.glb"), "outside"),
    ] {
        let output = render(dir.path(), &scene(path.clone()));

        let message = stderr(&output);
        assert_eq!(output.status.code(), Some(4), "{path}: {message}");
        assert!(
            message.contains("[asset]") && message.contains(rule),
            "{path}: {message}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_model_that_is_not_a_regular_file_is_refused_without_reading_it() {
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("fifo.gltf");
    assert!(Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap()
        .success());
    std::fs::write(
        dir.path().join("scene.json"),
        r#"{"nodes": [{"id": "a", "shape": {"type": "gltf", "path": "fifo.gltf"}}]}"#,
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_rust-motion"))
        .args(["scene3d", "render", "scene.json", "-o", "out.png"])
        .current_dir(dir.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // Nobody ever writes to the FIFO, so a program that reads it never ends.
    let deadline = Instant::now() + Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            child.kill().unwrap();
            panic!("still reading the FIFO after a minute");
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    let output = child.wait_with_output().unwrap();
    let message = stderr(&output);
    assert_eq!(output.status.code(), Some(4), "{message}");
    assert!(
        message.contains("[asset]") && message.contains("not a file"),
        "{message}"
    );
}

#[test]
fn json_mode_reports_the_picture_and_the_error_as_json() {
    let dir = tempfile::tempdir().unwrap();
    let run = |scene: &str| {
        std::fs::write(dir.path().join("scene.json"), scene).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_rust-motion"))
            .args(["--json", "scene3d", "render", "scene.json", "-o", "out.png"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&output.stdout).expect("JSON on stdout");
        (output.status.code(), report)
    };

    let (code, done) = run(r#"{"viewport": {"width": 64, "height": 36},
            "nodes": [{"id": "a", "shape": {"type": "sphere", "radius": 1.0}}]}"#);
    assert_eq!(code, Some(0), "{done}");
    assert_eq!(
        done,
        json!({"ok": true, "output": "out.png", "width": 64, "height": 36})
    );

    let (code, failed) = run("{");
    assert_eq!(code, Some(4), "{failed}");
    assert_eq!(failed["ok"], false);
    assert!(
        failed["error"].as_str().unwrap().starts_with("[parse]"),
        "{failed}"
    );
}

#[test]
fn a_file_that_cannot_be_read_or_written_exits_1() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("out.png")).unwrap();

    let unwritable = render(
        dir.path(),
        r#"{"nodes": [{"id": "a", "shape": {"type": "sphere", "radius": 1.0}}]}"#,
    );
    let missing = Command::new(env!("CARGO_BIN_EXE_rust-motion"))
        .args(["scene3d", "render", "nothing.json", "-o", "other.png"])
        .current_dir(dir.path())
        .output()
        .unwrap();

    assert_eq!(unwritable.status.code(), Some(1), "{}", stderr(&unwritable));
    assert!(
        stderr(&unwritable).contains("cannot write"),
        "{}",
        stderr(&unwritable)
    );
    assert_eq!(missing.status.code(), Some(1), "{}", stderr(&missing));
    assert!(
        stderr(&missing).contains("cannot read"),
        "{}",
        stderr(&missing)
    );
}
