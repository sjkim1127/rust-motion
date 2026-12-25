use sha2::{Digest, Sha256};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn cli_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_rust-motion"))
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../vex/tests/fixtures")
        .join(name)
}

fn tmp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("rust_motion_vex_cli_{label}_{nanos}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(args: &[&str]) -> Output {
    Command::new(cli_bin())
        .args(args)
        .output()
        .expect("rust-motion CLI executes")
}

fn json_stdout(output: &Output) -> serde_json::Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(&stdout)
        .unwrap_or_else(|error| panic!("stdout is not JSON ({error}): {stdout}"))
}

#[test]
fn vector_check_reports_sources_and_env_json() {
    let dsl = fixture("logo.vext");
    let output = run(&["vector", "check", dsl.to_str().unwrap(), "--json"]);
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let report = json_stdout(&output);
    assert_eq!(report["ok"], true);
    assert_eq!(report["valid"], true);
    assert_eq!(report["source_format"], "dsl");
    assert_eq!(report["scene"]["width"], 1920);
    assert_eq!(report["scene"]["height"], 1080);
    assert_eq!(report["scene"]["fps"]["num"], 30);
    assert_eq!(report["scene"]["duration_frames"], 120);
    assert_eq!(report["scene"]["background"], "#101010");
    assert_eq!(report["stats"]["nodes"], 3);
    assert_eq!(report["stats"]["tracks"], 3);
    assert_eq!(report["stats"]["keyframes"], 6);
    assert_eq!(report["container"], serde_json::Value::Null);

    let json_hir = fixture("logo.vex.json");
    let output = run(&["vector", "check", json_hir.to_str().unwrap(), "--json"]);
    assert!(output.status.success());
    let report = json_stdout(&output);
    assert_eq!(report["source_format"], "json");
    assert_eq!(report["scene"]["width"], 1920);

    let output = Command::new(cli_bin())
        .args(["vector", "check", dsl.to_str().unwrap()])
        .env("RUST_MOTION_JSON", "1")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(json_stdout(&output)["ok"], true);

    let output = run(&["vector", "check", dsl.to_str().unwrap()]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.starts_with("OK: "));
    assert!(stdout.contains("1920x1080 @ 30/1 fps"));
}

#[test]
fn vector_compile_writes_deterministic_binary_for_dsl_and_json() {
    let dir = tmp_dir("compile");
    let dsl_source = fixture("logo.vext");
    let json_source = fixture("logo.vex.json");
    let dsl_copy = dir.join("logo.vext");
    let json_copy = dir.join("logo.vex.json");
    fs::copy(&dsl_source, &dsl_copy).unwrap();
    fs::copy(&json_source, &json_copy).unwrap();

    let output = run(&["vector", "compile", dsl_copy.to_str().unwrap(), "--json"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = json_stdout(&output);
    let default_output = dir.join("logo.vex");
    assert_eq!(report["ok"], true);
    assert_eq!(report["source_format"], "dsl");
    assert_eq!(report["output"], default_output.display().to_string());
    assert_eq!(report["binary_format"]["magic"], "VEXB");
    assert_eq!(report["binary_format"]["major"], 1);
    assert_eq!(report["binary_format"]["minor"], 0);
    let compiled = fs::read(&default_output).unwrap();
    assert_eq!(report["bytes"], compiled.len());
    let digest = hex(&Sha256::digest(&compiled));
    assert_eq!(report["sha256"], digest);
    assert_eq!(&compiled[0..4], b"VEXB");
    assert_eq!(report["scene"]["width"], 1920);
    assert_eq!(report["stats"]["commands"], 8);

    let json_output = dir.join("from_json.vex");
    let output = run(&[
        "vector",
        "compile",
        json_copy.to_str().unwrap(),
        "--output",
        json_output.to_str().unwrap(),
        "--json",
    ]);
    assert!(output.status.success());
    let json_report = json_stdout(&output);
    assert_eq!(json_report["source_format"], "json");
    assert_eq!(json_report["sha256"], digest);
    assert_eq!(fs::read(&json_output).unwrap(), compiled);

    let output = run(&["vector", "compile", dsl_copy.to_str().unwrap()]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Compiled "));
    assert!(stdout.contains(&digest));

    // An explicit output path that is the input is rejected instead of silently overwriting it.
    let output = run(&[
        "vector",
        "compile",
        dsl_copy.to_str().unwrap(),
        "--output",
        dsl_copy.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(1));
    let report = json_stdout(&output);
    assert_eq!(report["ok"], false);
    assert_eq!(report["diagnostics"][0]["code"], "VEX_IO_ERROR");

    // Binary input is not accepted as a source for compile.
    let output = run(&[
        "vector",
        "compile",
        default_output.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(4));
    assert_eq!(json_stdout(&output)["ok"], false);
}

#[test]
fn vector_inspect_reports_tables_timeline_and_sections() {
    let dir = tmp_dir("inspect");
    let source = dir.join("logo.vext");
    fs::copy(fixture("logo.vext"), &source).unwrap();
    assert!(run(&["vector", "compile", source.to_str().unwrap()])
        .status
        .success());
    let binary = dir.join("logo.vex");

    let output = run(&["vector", "inspect", binary.to_str().unwrap(), "--json"]);
    assert!(output.status.success());
    let report = json_stdout(&output);
    assert_eq!(report["ok"], true);
    assert_eq!(report["source_format"], "binary");
    assert_eq!(report["stats"]["nodes"], 3);
    assert_eq!(report["timeline"]["track_count"], 3);
    assert_eq!(report["timeline"]["keyframe_count"], 6);
    let tracks = report["timeline"]["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 3);
    assert_eq!(tracks[0]["target_kind"], "layer_opacity");
    assert_eq!(tracks[1]["target_kind"], "transform_translate_x");
    assert_eq!(tracks[2]["target_kind"], "fill_color");
    let container = &report["container"];
    assert_eq!(container["magic"], "VEXB");
    assert_eq!(container["version"]["major"], 1);
    assert_eq!(container["header_bytes"], 64);
    assert_eq!(container["section_table_bytes"], 416);
    let sections = container["sections"].as_array().unwrap();
    assert_eq!(sections.len(), 13);
    assert_eq!(sections[0]["kind"], "scene");
    assert_eq!(sections[12]["kind"], "keyframes");
    assert_eq!(
        container["file_bytes"],
        fs::metadata(&binary).unwrap().len()
    );

    let output = run(&["vector", "inspect", source.to_str().unwrap(), "--json"]);
    assert!(output.status.success());
    let source_report = json_stdout(&output);
    assert_eq!(source_report["source_format"], "dsl");
    assert_eq!(source_report["container"], serde_json::Value::Null);

    let output = run(&["vector", "inspect", binary.to_str().unwrap()]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("VEX scene:"));
    assert!(stdout.contains("Container: VEXB v1.0"));
    assert!(stdout.contains("Sections:"));
    assert!(stdout.contains("string_data"));
}

#[test]
fn vector_fmt_prints_and_writes_canonical_dsl() {
    let dir = tmp_dir("fmt");
    let source = dir.join("messy.vext");
    fs::write(
        &source,
        "scene 640x360 {\n  circle dot { radius 10; fill #ff0000; }\n}\n",
    )
    .unwrap();
    let canonical = "scene 640x360 fps 30 frames 1 {\n  background #00000000;\n\n  circle dot {\n    center 0 0;\n    radius 10;\n    fill #ff0000 nonzero;\n  }\n}\n";

    let output = run(&["vector", "fmt", source.to_str().unwrap()]);
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), canonical);

    let output = run(&["vector", "fmt", source.to_str().unwrap(), "--json"]);
    assert!(output.status.success());
    let report = json_stdout(&output);
    assert_eq!(report["ok"], true);
    assert_eq!(report["changed"], true);
    assert_eq!(report["source"], canonical);
    assert_eq!(
        fs::read_to_string(&source).unwrap(),
        "scene 640x360 {\n  circle dot { radius 10; fill #ff0000; }\n}\n"
    );

    let output = run(&[
        "vector",
        "fmt",
        source.to_str().unwrap(),
        "--write",
        "--json",
    ]);
    assert!(output.status.success());
    let report = json_stdout(&output);
    assert_eq!(report["changed"], true);
    assert_eq!(fs::read_to_string(&source).unwrap(), canonical);

    let output = run(&[
        "vector",
        "fmt",
        source.to_str().unwrap(),
        "--write",
        "--json",
    ]);
    assert!(output.status.success());
    assert_eq!(json_stdout(&output)["changed"], false);

    let json_hir = fixture("logo.vex.json");
    let output = run(&[
        "vector",
        "fmt",
        json_hir.to_str().unwrap(),
        "--write",
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(4));
    assert_eq!(
        json_stdout(&output)["diagnostics"][0]["code"],
        "VEX_VALIDATE_STRUCTURE"
    );
}

#[test]
fn vector_validation_failures_use_exit_code_4_and_spans() {
    let dir = tmp_dir("invalid");
    let bad = dir.join("bad.vext");
    fs::write(
        &bad,
        "scene 1920x1080 {\n  circle logo {\n    radius 10px;\n  }\n}\n",
    )
    .unwrap();
    let output = run(&["vector", "check", bad.to_str().unwrap(), "--json"]);
    assert_eq!(output.status.code(), Some(4));
    let report = json_stdout(&output);
    assert_eq!(report["ok"], false);
    let diagnostic = &report["diagnostics"][0];
    assert_eq!(diagnostic["code"], "VEX_PARSE_INVALID_NUMBER");
    assert_eq!(diagnostic["severity"], "error");
    assert_eq!(diagnostic["span"]["line"], 3);
    assert_eq!(diagnostic["span"]["column"], 12);
    assert!(diagnostic["hint"]
        .as_str()
        .unwrap()
        .contains("plain numbers"));

    let output = run(&["vector", "compile", bad.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(4));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("VEX_PARSE_INVALID_NUMBER"));

    let unknown = dir.join("unknown.vext");
    fs::write(
        &unknown,
        "scene 100x100 {\n  circle dot { radius 5; }\n  animate ghost {\n    opacity { keyframe 0 = 0; }\n  }\n}\n",
    )
    .unwrap();
    let output = run(&["vector", "check", unknown.to_str().unwrap(), "--json"]);
    assert_eq!(output.status.code(), Some(4));
    assert_eq!(
        json_stdout(&output)["diagnostics"][0]["code"],
        "VEX_VALIDATE_UNKNOWN_TARGET"
    );
}

#[test]
fn vector_binary_failures_are_structured_and_io_errors_exit_1() {
    let dir = tmp_dir("binary_errors");
    let source = dir.join("logo.vext");
    fs::copy(fixture("logo.vext"), &source).unwrap();
    assert!(run(&["vector", "compile", source.to_str().unwrap()])
        .status
        .success());
    let binary = dir.join("logo.vex");
    let compiled = fs::read(&binary).unwrap();

    let mut corrupted = compiled.clone();
    let last = corrupted.len() - 1;
    corrupted[last] ^= 0xff;
    let corrupted_path = dir.join("corrupt.vex");
    fs::write(&corrupted_path, corrupted).unwrap();
    let output = run(&[
        "vector",
        "check",
        corrupted_path.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(output.status.code(), Some(4));
    let report = json_stdout(&output);
    assert_eq!(report["diagnostics"][0]["code"], "VEX_BINARY_CHECKSUM");

    // A `.vex` file with a bad magic is treated as a binary, not as DSL text.
    let bad_magic = dir.join("bad-magic.vex");
    fs::write(&bad_magic, vec![b'X'; 128]).unwrap();
    let output = run(&["vector", "inspect", bad_magic.to_str().unwrap(), "--json"]);
    assert_eq!(output.status.code(), Some(4));
    assert_eq!(
        json_stdout(&output)["diagnostics"][0]["code"],
        "VEX_BINARY_MAGIC"
    );

    let missing = dir.join("missing.vext");
    let output = run(&["vector", "check", missing.to_str().unwrap(), "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let report = json_stdout(&output);
    assert_eq!(report["ok"], false);
    assert_eq!(report["diagnostics"][0]["code"], "VEX_IO_ERROR");

    let bad_json = dir.join("bad.vex.json");
    fs::write(&bad_json, "{\n  \"version\": 1,\n  \"width\": 100\n}\n").unwrap();
    let output = run(&["vector", "check", bad_json.to_str().unwrap(), "--json"]);
    assert_eq!(output.status.code(), Some(4));
    assert_eq!(
        json_stdout(&output)["diagnostics"][0]["code"],
        "VEX_JSON_SCHEMA"
    );
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
