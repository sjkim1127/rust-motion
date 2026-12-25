use crate::common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

/// The `rust-motion` binary Cargo built for this test run (see `e2e_cli_subprocess.rs`).
fn cli_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_rust-motion"))
}

fn tmp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("rust_motion_contract_{}_{}", label, nanos));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn test_cli_doctor_json_output() {
    let output = Command::new(cli_bin())
        .arg("doctor")
        .arg("--json")
        .output()
        .expect("doctor command executes");

    assert!(output.status.success(), "doctor command should succeed");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let val: serde_json::Value =
        serde_json::from_str(&stdout).expect("doctor output must be valid JSON");

    assert!(val.get("ok").is_some());
    assert!(val.get("temp_dir").is_some());
    assert!(val["temp_dir"]["writable"].as_bool().unwrap_or(false));
    assert!(val.get("supported_codecs").is_some());
}

#[test]
fn test_cli_doctor_env_json() {
    let output = Command::new(cli_bin())
        .arg("doctor")
        .env("RUST_MOTION_JSON", "1")
        .output()
        .expect("doctor command executes");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let val: serde_json::Value =
        serde_json::from_str(&stdout).expect("RUST_MOTION_JSON=1 must output valid JSON");
    assert!(val.get("ok").is_some());
}

#[test]
fn test_cli_inspect_backends_json() {
    let output = Command::new(cli_bin())
        .args(["inspect", "--backends", "--json"])
        .output()
        .expect("inspect backends executes");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let backends: Vec<serde_json::Value> =
        serde_json::from_str(&stdout).expect("backends output must be JSON array");

    let names: Vec<&str> = backends
        .iter()
        .filter_map(|b| b.get("name").and_then(|n| n.as_str()))
        .collect();
    assert!(names.contains(&"native"), "native backend must be present");
    assert!(names.contains(&"gpu"), "gpu backend must be present");
    assert!(names.contains(&"metal"), "metal backend must be present");
    assert!(
        names.contains(&"browser"),
        "browser backend must be present"
    );

    let native = backends.iter().find(|b| b["name"] == "native").unwrap();
    assert_eq!(native["tier"], "reference");
    assert_eq!(native["status"], "supported");
}

#[test]
fn test_cli_inspect_codecs_json() {
    let output = Command::new(cli_bin())
        .args(["inspect", "--codecs", "--json"])
        .output()
        .expect("inspect codecs executes");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let codecs: Vec<serde_json::Value> =
        serde_json::from_str(&stdout).expect("codecs output must be JSON array");

    let codec_names: Vec<&str> = codecs
        .iter()
        .filter_map(|c| c.get("codec").and_then(|n| n.as_str()))
        .collect();
    assert!(codec_names.contains(&"h264"));
    assert!(codec_names.contains(&"png"));
    assert!(codec_names.contains(&"webp"));
    let gif = codecs.iter().find(|c| c["codec"] == "gif").expect("gif");
    assert_eq!(gif["available"], true);
}

#[test]
fn test_cli_inspect_compositions_json() {
    let output = Command::new(cli_bin())
        .args(["inspect", "--compositions", "--json"])
        .output()
        .expect("inspect compositions executes");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let val: serde_json::Value =
        serde_json::from_str(&stdout).expect("compositions output must be JSON");
    assert_eq!(val["ok"], true);
    let comps = val["compositions"]
        .as_array()
        .expect("compositions is an array");
    let names: Vec<&str> = comps.iter().filter_map(|s| s.as_str()).collect();
    assert!(names.contains(&"HelloWorld"));
}

#[test]
fn test_cli_validate_composition_success() {
    let output = Command::new(cli_bin())
        .args(["validate", "--composition", "HelloWorld", "--json"])
        .output()
        .expect("validate command executes");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let val: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(val["ok"], true);
    assert_eq!(val["target_kind"], "composition");
    assert_eq!(val["target"], "HelloWorld");
}

#[test]
fn test_cli_validate_composition_failure_exit_code_4() {
    let output = Command::new(cli_bin())
        .args(["validate", "--composition", "DoesNotExist", "--json"])
        .output()
        .expect("validate command executes");

    assert_eq!(
        output.status.code(),
        Some(4),
        "validation error must exit with code 4 (EXIT_VALIDATION_ERROR)"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let val: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(val["ok"], false);
    assert!(!val["errors"].as_array().unwrap().is_empty());
}

#[test]
fn test_cli_validate_project_file_roundtrip() {
    let dir = tmp_dir("validate_proj");
    let proj_path = dir.join("test.rust_motion.json");
    let proj_json = serde_json::json!({
        "version": 1,
        "composition": "HelloWorld",
        "settings": {
            "width": 1280,
            "height": 720,
            "fps": 30.0,
            "duration": 60
        },
        "tracks": [],
        "assets": [],
        "events": []
    });
    fs::write(
        &proj_path,
        serde_json::to_string_pretty(&proj_json).unwrap(),
    )
    .unwrap();

    let output = Command::new(cli_bin())
        .args([
            "validate",
            "--project",
            proj_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("validate project executes");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let val: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(val["ok"], true);
    assert_eq!(val["target_kind"], "project");
    assert_eq!(val["details"]["width"], 1280);
    assert_eq!(val["details"]["height"], 720);
}

#[test]
fn test_cli_validate_invalid_project_fails_with_exit_code_4() {
    let dir = tmp_dir("validate_invalid_proj");
    let proj_path = dir.join("invalid.rust_motion.json");
    fs::write(&proj_path, "not a json").unwrap();

    let output = Command::new(cli_bin())
        .args([
            "validate",
            "--project",
            proj_path.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("validate invalid project executes");

    assert_eq!(
        output.status.code(),
        Some(4),
        "invalid project must exit with code 4"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let val: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(val["ok"], false);
}

#[test]
fn test_cli_inspect_project_file() {
    let dir = tmp_dir("inspect_proj");
    let proj_path = dir.join("project.rust_motion.json");
    let proj_json = serde_json::json!({
        "version": 1,
        "composition": "HelloWorld",
        "settings": {
            "width": 1920,
            "height": 1080,
            "fps": 60.0,
            "duration": 120
        },
        "tracks": [],
        "assets": [],
        "events": []
    });
    fs::write(
        &proj_path,
        serde_json::to_string_pretty(&proj_json).unwrap(),
    )
    .unwrap();

    let output = Command::new(cli_bin())
        .args(["inspect", proj_path.to_str().unwrap(), "--json"])
        .output()
        .expect("inspect project executes");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let val: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(val["version"], 1);
    assert_eq!(val["settings"]["width"], 1920);
    assert_eq!(val["settings"]["fps"], 60.0);
}

#[test]
fn font_build_writes_a_font_that_renders() {
    let dir = tmp_dir("font_build");
    let font = dir.join("Mine.ttf");
    let output = Command::new(cli_bin())
        .args([
            "font", "build", "--weight", "700", "--width", "90", "--name", "Mine", "--json",
        ])
        .arg("--output")
        .arg(&font)
        .output()
        .expect("font build executes");
    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON");
    assert_eq!(report["ok"], true);
    assert_eq!(report["weight"], 700);
    let bytes = fs::read(&font).unwrap();
    assert_eq!(report["bytes"], bytes.len());
    let cache = rust_motion_rasterizer::FontCache::bundled();
    cache
        .register_font_bytes("mine", bytes)
        .expect("the font loads");

    for (arguments, code) in [
        (vec!["font", "build", "--weight", "50"], 2),
        (vec!["font", "build", "--name", "Bad/Name", "--json"], 1),
        (
            vec!["font", "build", "--json", "--output", "missing/dir/a.ttf"],
            1,
        ),
    ] {
        let output = Command::new(cli_bin())
            .current_dir(&dir)
            .args(&arguments)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{arguments:?}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn font_convert_writes_a_reduced_true_type_font() {
    let dir = tmp_dir("font_convert");
    let input = dir.join("input.otf");
    fs::write(&input, common::layout_font(common::Outlines::Cff)).unwrap();
    fs::write(dir.join("words.txt"), "\u{FEFF}가\r\nfi").unwrap();
    let convert = |arguments: &[&str]| {
        Command::new(cli_bin())
            .current_dir(&dir)
            .args(["font", "convert", "--json"])
            .args(arguments)
            .output()
            .unwrap()
    };
    let input = input.to_str().unwrap();
    let output = convert(&[
        input,
        "--text",
        "A漢",
        "--text-file",
        "words.txt",
        "-o",
        "a.ttf",
    ]);
    assert!(output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON");
    assert_eq!(report["characters"], 4);
    assert_eq!(report["missing"], "漢");
    assert_eq!(report["name"], "Layout Test CFF");
    let bytes = fs::read(dir.join("a.ttf")).unwrap();
    assert_eq!(report["bytes"], bytes.len());
    rust_motion_rasterizer::FontCache::bundled()
        .register_font_bytes("reduced", bytes)
        .expect("the font loads");

    for arguments in [
        &["a.ttf", "-o", "a.ttf"][..],
        &["words.txt", "-o", "b.ttf"],
        &["missing.ttf", "-o", "b.ttf"],
        &[input, "--face", "1", "-o", "b.ttf"],
        &[input, "--text", "", "-o", "b.ttf"],
    ] {
        let output = convert(arguments);
        assert_eq!(output.status.code(), Some(1), "{arguments:?}");
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON");
        assert_eq!(report["ok"], false, "{arguments:?}");
        assert!(!dir.join("b.ttf").exists(), "{arguments:?}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn skill_install_keeps_a_changed_skill_unless_forced() {
    let dir = tmp_dir("skill_install");
    let skill = |arguments: &[&str]| {
        Command::new(cli_bin())
            .current_dir(&dir)
            .arg("skill")
            .args(arguments)
            .output()
            .unwrap()
    };
    let shown = skill(&["show"]).stdout;
    assert!(shown.starts_with(b"---\nname: rust-motion\n"));

    let path = dir.join(".claude/skills/rust-motion/SKILL.md");
    assert!(skill(&["install"]).status.success());
    assert_eq!(fs::read(&path).unwrap(), shown);
    assert!(skill(&["install"]).status.success());

    fs::write(&path, "my notes").unwrap();
    assert_eq!(skill(&["install"]).status.code(), Some(1));
    assert_eq!(fs::read(&path).unwrap(), b"my notes");
    assert!(skill(&["install", "--force"]).status.success());
    assert_eq!(fs::read(&path).unwrap(), shown);

    assert!(skill(&["install", "--dir", "agents"]).status.success());
    assert!(dir.join("agents/rust-motion/SKILL.md").exists());
    fs::remove_dir_all(dir).unwrap();
}

/// Writes a script that draws `body` into the frame's scene and returns the script's path.
fn scene_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(
        &path,
        format!(
            "fn render(ctx, props) {{\n    let output = scene();\n    {body}\n    output\n}}\n"
        ),
    )
    .unwrap();
    path
}

const PIXEL_SHADER: &str =
    r#"output.shader("return vec4<f32>(uv.x, uv.y, 0.5, 1.0);", #{ w: 64.0, h: 64.0 });"#;
const BROKEN_SHADER: &str = r#"output.shader("return nothing;", #{ w: 64.0, h: 64.0 });"#;

fn render_script(script: &Path, output: &Path, extra: &[&str]) -> Output {
    Command::new(cli_bin())
        .arg("render")
        .arg("--script")
        .arg(script)
        .arg("--output")
        .arg(output)
        .args(["--width", "64", "--height", "64", "--duration", "3"])
        .args(extra)
        .env("RUST_MOTION_JSON", "1")
        .output()
        .expect("render command executes")
}

fn render_report(output: &Output) -> serde_json::Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .find(|line| line.starts_with('{') && line.contains("\"ok\""))
        .unwrap_or_else(|| {
            panic!(
                "no JSON report; stdout: {stdout}\nstderr: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
    serde_json::from_str(line).unwrap()
}

#[test]
fn a_cpu_render_reports_the_shader_placeholder_once() {
    let dir = tmp_dir("shader_warning");
    let script = scene_script(&dir, "shader.rhai", PIXEL_SHADER);
    for (file, codec) in [("video.rmlc", "lossless"), ("still.png", "png")] {
        let output = render_script(&script, &dir.join(file), &["--codec", codec]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        let report = render_report(&output);
        let warnings = report["warnings"].as_array().expect("warnings array");
        assert_eq!(warnings.len(), 1, "{codec}: {report}");
        let warning = warnings[0].as_str().unwrap();
        assert!(warning.contains("shader()"), "{warning}");
        assert!(warning.contains("--backend gpu"), "{warning}");
        assert_eq!(stderr.matches(warning).count(), 1, "{codec}: {stderr}");
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_cpu_render_without_shaders_has_no_warnings() {
    let dir = tmp_dir("no_warning");
    let script = scene_script(
        &dir,
        "plain.rhai",
        r##"output.rect(0.0, 0.0, 8.0, 8.0, "#ffffff");"##,
    );
    let output = render_script(&script, &dir.join("still.png"), &["--codec", "png"]);
    assert!(output.status.success());
    assert_eq!(render_report(&output)["warnings"], serde_json::json!([]));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_cpu_render_rejects_a_shader_that_does_not_compile() {
    let dir = tmp_dir("shader_error");
    let script = scene_script(&dir, "broken.rhai", BROKEN_SHADER);
    for (file, codec) in [("video.rmlc", "lossless"), ("still.png", "png")] {
        let path = dir.join(file);
        let output = render_script(&script, &path, &["--codec", codec]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{codec}: {stderr}");
        assert!(stderr.contains("shader does not compile"), "{stderr}");
        assert!(!path.exists(), "{codec} left an output behind");
    }
    let _ = fs::remove_dir_all(dir);
}

fn validate(arguments: &[&std::ffi::OsStr]) -> (Option<i32>, serde_json::Value) {
    let output = Command::new(cli_bin())
        .args(["validate", "--json"])
        .args(arguments)
        .output()
        .expect("validate command executes");
    let report = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "validate output is not JSON ({error}): {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (output.status.code(), report)
}

fn validate_script(script: &Path, extra: &[&str]) -> (Option<i32>, serde_json::Value) {
    let mut arguments = vec![std::ffi::OsStr::new("--script"), script.as_os_str()];
    arguments.extend(extra.iter().map(std::ffi::OsStr::new));
    validate(&arguments)
}

#[test]
fn validate_rejects_a_shader_that_does_not_compile() {
    let dir = tmp_dir("validate_shader");
    let script = scene_script(&dir, "broken.rhai", BROKEN_SHADER);
    let (code, report) = validate_script(&script, &[]);
    assert_eq!(code, Some(4), "{report}");
    assert_eq!(report["ok"], false);
    assert!(
        report["errors"][0]
            .as_str()
            .unwrap()
            .contains("shader does not compile"),
        "{report}"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn validate_evaluates_every_frame_of_the_duration() {
    let dir = tmp_dir("validate_frames");
    let script = scene_script(
        &dir,
        "late.rhai",
        "if ctx.frame == 10 { missing_function(); }",
    );
    let (code, report) = validate_script(&script, &[]);
    assert_eq!(code, Some(4), "{report}");
    let error = report["errors"][0].as_str().unwrap();
    assert!(error.contains("frame 10"), "{error}");
    assert!(error.contains("missing_function"), "{error}");

    let (code, report) = validate_script(&script, &["--duration", "10"]);
    assert_eq!(code, Some(0), "{report}");
    assert_eq!(report["details"]["frames_evaluated"], 10);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn validate_takes_the_size_and_frame_rate_of_the_render() {
    let dir = tmp_dir("validate_size");
    let script = scene_script(
        &dir,
        "size.rhai",
        "if ctx.width != 320 || ctx.height != 180 || ctx.fps != 24.0 { missing_function(); }",
    );
    let (code, report) = validate_script(&script, &[]);
    assert_eq!(
        code,
        Some(4),
        "the defaults are 1920x1080 at 30 fps: {report}"
    );
    let (code, report) = validate_script(
        &script,
        &[
            "--width",
            "320",
            "--height",
            "180",
            "--fps",
            "24",
            "--duration",
            "2",
        ],
    );
    assert_eq!(code, Some(0), "{report}");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn validate_warns_about_the_shader_placeholder_once() {
    let dir = tmp_dir("validate_warning");
    let script = scene_script(&dir, "shader.rhai", PIXEL_SHADER);
    let (code, report) = validate_script(&script, &[]);
    assert_eq!(code, Some(0), "{report}");
    let warnings = report["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{report}");
    assert!(warnings[0].as_str().unwrap().contains("shader()"));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn validate_evaluates_compositions_and_projects() {
    let (code, report) = validate(&["--composition".as_ref(), "HelloWorld".as_ref()]);
    assert_eq!(code, Some(0), "{report}");
    assert_eq!(report["details"]["frames_evaluated"], 150);

    let dir = tmp_dir("validate_project");
    let path = dir.join("bad-props.rust_motion.json");
    fs::write(
        &path,
        serde_json::json!({
            "version": 1,
            "composition": "NoSuchComposition",
            "settings": {"width": 64, "height": 64, "fps": 30.0, "duration": 2},
        })
        .to_string(),
    )
    .unwrap();
    let (code, report) = validate(&["--project".as_ref(), path.as_os_str()]);
    assert_eq!(code, Some(4), "{report}");
    assert!(
        report["errors"][0]
            .as_str()
            .unwrap()
            .contains("NoSuchComposition"),
        "{report}"
    );
    let _ = fs::remove_dir_all(dir);
}

/// A script that reads a font from a directory beside its own renders with the sandbox options of
/// `render`, so `validate` takes them too.
#[test]
fn validate_takes_the_sandbox_of_the_render() {
    let dir = tmp_dir("validate_sandbox");
    let scripts = dir.join("scripts");
    let fonts = dir.join("fonts");
    fs::create_dir_all(&scripts).unwrap();
    fs::create_dir_all(&fonts).unwrap();
    let font = fonts.join("Built.ttf");
    fs::write(
        &font,
        rust_motion_typeface::text_font_for(Default::default(), "hi"),
    )
    .unwrap();
    let font = font.to_str().unwrap().replace('\\', "/");
    let script = scene_script(
        &scripts,
        "font.rhai",
        &format!(r#"measure_text("hi", 40.0, "{font}");"#),
    );

    let (code, report) = validate_script(&script, &[]);
    assert_eq!(
        code,
        Some(4),
        "the script's directory is the sandbox: {report}"
    );
    assert!(
        report["errors"][0]
            .as_str()
            .unwrap()
            .contains("outside allowed sandbox roots"),
        "{report}"
    );

    let fonts = fonts.to_str().unwrap();
    for allow in [
        &["--sandbox-root", fonts][..],
        &["--media-root", fonts],
        &["--permissive"],
    ] {
        let rendered = render_script(
            &script,
            &dir.join("still.png"),
            &[allow, &["--codec", "png"]].concat(),
        );
        assert!(
            rendered.status.success(),
            "{allow:?}: {}",
            String::from_utf8_lossy(&rendered.stderr)
        );
        let (code, report) = validate_script(&script, allow);
        assert_eq!(code, Some(0), "{allow:?}: {report}");
    }
    let _ = fs::remove_dir_all(dir);
}

/// `validate-project` checks the project file and its assets. A host application may register the
/// composition it names, which the CLI cannot know.
#[test]
fn validate_project_accepts_a_composition_a_host_registers() {
    let dir = tmp_dir("host_composition");
    let path = dir.join("host.rust_motion.json");
    fs::write(
        &path,
        serde_json::json!({
            "version": 1,
            "composition": "MyHostComposition",
            "settings": {"width": 64, "height": 64, "fps": 30.0, "duration": 2, "backend": "native"},
        })
        .to_string(),
    )
    .unwrap();
    let output = Command::new(cli_bin())
        .arg("validate-project")
        .arg(&path)
        .output()
        .expect("validate-project command executes");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let project: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(project["composition"], "MyHostComposition");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_project_file_named_without_a_directory_is_validated() {
    let dir = tmp_dir("bare_project");
    fs::write(dir.join("logo.txt"), "logo").unwrap();
    fs::write(
        dir.join("bare.rust_motion.json"),
        serde_json::json!({
            "version": 1,
            "composition": "HelloWorld",
            "settings": {"width": 64, "height": 64, "fps": 30.0, "duration": 2},
            "assets": [{"id": "logo", "path": "logo.txt"}],
        })
        .to_string(),
    )
    .unwrap();
    for arguments in [
        &["validate", "--project", "bare.rust_motion.json"][..],
        &["validate-project", "bare.rust_motion.json"],
    ] {
        let output = Command::new(cli_bin())
            .args(arguments)
            .current_dir(&dir)
            .output()
            .expect("command executes");
        assert!(
            output.status.success(),
            "{arguments:?}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let _ = fs::remove_dir_all(dir);
}

/// The completion records a render printed on stderr.
fn completion_records(output: &Output) -> Vec<serde_json::Value> {
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .filter(|line| line.contains("\"rust_motion_render\""))
        .map(|line| serde_json::from_str(line).expect("a completion record is one JSON line"))
        .collect()
}

/// Every output kind of `render --backend <backend>` prints one record with real values.
fn assert_one_completion_record_per_render(backend: &str, label: &str) {
    let dir = tmp_dir(&format!("completion_record_{backend}"));
    let script = scene_script(
        &dir,
        "plain.rhai",
        r##"output.rect(0.0, 0.0, 8.0, 8.0, "#ffffff");"##,
    );
    for (file, codec, frames) in [
        ("still.png", "png", 1),
        ("still.jpg", "jpeg", 1),
        ("still.webp", "webp", 1),
        ("video.mp4", "h264", 3),
        ("video.gif", "gif", 3),
        ("video.rmlc", "lossless", 3),
    ] {
        let output = render_script(
            &script,
            &dir.join(file),
            &[
                "--codec",
                codec,
                "--backend",
                backend,
                "--scale",
                "0.5",
                "--fps",
                "24",
            ],
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("GPU backend init failed") {
            eprintln!("skipped: no GPU adapter");
            break;
        }
        assert!(output.status.success(), "{codec}: {stderr}");
        let records = completion_records(&output);
        assert_eq!(records.len(), 1, "{codec}: {stderr}");
        let record = &records[0];
        assert_eq!(record["backend"], label, "{codec}: {record}");
        assert_eq!(record["encoded_frames"], frames, "{codec}: {record}");
        assert_eq!(record["resolution"], "32x32", "{codec}: {record}");
        assert_eq!(record["fps"], 24.0, "{codec}: {record}");
        assert!(
            record["elapsed_ms"].as_f64().unwrap() > 0.0,
            "{codec}: {record}"
        );
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn every_native_render_prints_one_completion_record() {
    assert_one_completion_record_per_render("native", "native");
}

#[cfg(feature = "gpu")]
#[test]
fn every_gpu_render_prints_one_completion_record() {
    assert_one_completion_record_per_render("gpu", "gpu");
}

#[cfg(all(target_os = "macos", feature = "metal"))]
#[test]
fn every_metal_render_prints_one_completion_record() {
    assert_one_completion_record_per_render("metal", "gpu");
}
