//! `rust-motion scene3d render`, run as a program.

use serde_json::{json, Value};
use std::path::Path;
use std::process::{Command, Output};
#[cfg(unix)]
use std::{
    process::Stdio,
    time::{Duration, Instant},
};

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
fn a_model_path_that_leaves_the_folder_is_refused_by_the_rule() {
    let dir = tempfile::tempdir().unwrap();
    let scene = |path: Value| {
        json!({"nodes": [{"id": "a", "shape": {"type": "gltf", "path": path}}]}).to_string()
    };
    let elsewhere = tempfile::tempdir().unwrap();
    // None of these files exists, and the refusal names the rule all the same.
    for path in [
        json!(elsewhere.path().join("nowhere/model.glb")),
        json!("../missing.glb"),
        json!("models/../../missing.glb"),
    ] {
        let output = render(dir.path(), &scene(path.clone()));

        let message = stderr(&output);
        assert_eq!(output.status.code(), Some(4), "{path}: {message}");
        assert!(
            message.contains("[asset]") && message.contains("outside"),
            "{path}: {message}"
        );
    }
}

/// A self-contained glTF of one triangle.
const TRIANGLE: &str = r#"{"asset":{"version":"2.0"},
    "buffers":[{"byteLength":36,"uri":"data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAA"}],
    "bufferViews":[{"buffer":0,"byteLength":36}],
    "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}],
    "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}]}"#;

#[test]
fn an_absolute_model_path_inside_the_scene_folder_is_drawn() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("model.gltf"), TRIANGLE).unwrap();
    let canonical = dir.path().canonicalize().unwrap();
    let scene = |model: &Path| {
        json!({"viewport": {"width": 64, "height": 64},
               "nodes": [{"id": "a", "shape": {"type": "gltf", "path": model}}]})
        .to_string()
    };
    // The folder as the caller wrote it, and with every link resolved.
    for (folder, model) in [
        (dir.path(), dir.path()),
        (dir.path(), canonical.as_path()),
        (canonical.as_path(), canonical.as_path()),
    ] {
        let file = folder.join("scene.json");
        std::fs::write(&file, scene(&model.join("model.gltf"))).unwrap();

        let output = Command::new(env!("CARGO_BIN_EXE_rust-motion"))
            .args(["scene3d", "render"])
            .arg(&file)
            .arg("-o")
            .arg(dir.path().join("out.png"))
            .output()
            .unwrap();

        assert!(output.status.success(), "{}", stderr(&output));
    }
    // The same from inside the folder, with the scene file named relatively.
    let output = render(dir.path(), &scene(&canonical.join("model.gltf")));
    assert!(output.status.success(), "{}", stderr(&output));
}

#[cfg(unix)]
#[test]
fn an_absolute_path_to_a_link_that_leads_out_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::write(elsewhere.path().join("model.gltf"), TRIANGLE).unwrap();
    for name in ["model.gltf", "absent.gltf"] {
        let link = dir.path().join(name);
        std::os::unix::fs::symlink(elsewhere.path().join(name), &link).unwrap();
        let scene = json!({"nodes": [{"id": "a", "shape": {"type": "gltf",
                           "path": dir.path().canonicalize().unwrap().join(name)}}]});

        let output = render(dir.path(), &scene.to_string());

        let message = stderr(&output);
        assert_eq!(output.status.code(), Some(4), "{name}: {message}");
        // The same words whether or not the target exists.
        assert!(
            message.contains("the file is outside the scene's folder"),
            "{name}: {message}"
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
