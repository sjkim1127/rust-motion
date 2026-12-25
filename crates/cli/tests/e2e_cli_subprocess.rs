//! E2E Subprocess Tests
//!
//! These tests build and invoke the real `rust-motion` CLI binary as a child process,
//! verifying end-to-end output correctness without calling any internal library functions.
//!
//! Each test:
//!   1. Spawns `rust-motion render …` as a subprocess via `std::process::Command`
//!   2. Asserts the process exit code
//!   3. Inspects the produced file's byte headers and, where it matters, `rust-motion probe`

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

// ── Helpers ──────────────────────────────────────────────────────────────────

/// Returns the path to the `rust-motion` CLI binary built for this test run.
///
/// Cargo builds the package's `[[bin]]` targets before its integration tests and passes
/// their paths at compile time, so this works under any target directory (for example
/// `cargo llvm-cov`'s) and never picks up a stale binary.
fn cli_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_rust-motion"))
}

/// Returns a unique temporary directory for the test.
fn tmp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("rust_motion_e2e_{}_{}", label, nanos));
    fs::create_dir_all(&dir).unwrap();
    dir
}

// ── Positive path tests ───────────────────────────────────────────────────────

/// Full pipeline: HelloWorld composition → MP4 via CPU rasterizer.
/// Asserts exit code 0 and valid `ftyp` MP4 container header.
#[test]
fn e2e_hello_world_mp4() {
    let dir = tmp_dir("hello_world_mp4");
    let output = dir.join("out.mp4");

    let status = Command::new(cli_bin())
        .args([
            "render",
            "--composition",
            "HelloWorld",
            "--output",
            output.to_str().unwrap(),
            "--width",
            "640",
            "--height",
            "360",
            "--fps",
            "30",
            "--duration",
            "30",
            "--codec",
            "h264",
            "--preset",
            "ultrafast",
            "--crf",
            "28",
        ])
        .status()
        .expect("Failed to spawn rust-motion CLI");

    assert!(
        status.success(),
        "rust-motion render exited with non-zero status: {status}"
    );
    assert!(output.exists(), "Output MP4 was not created at {output:?}");

    let bytes = fs::read(&output).unwrap();
    assert!(
        bytes.len() > 12,
        "Output MP4 is too small to contain headers"
    );
    assert_eq!(
        &bytes[4..8],
        b"ftyp",
        "MP4 file missing 'ftyp' atom — not a valid MPEG-4 container"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn e2e_gif_render_writes_an_animation() {
    use image::AnimationDecoder;

    let dir = tmp_dir("gif");
    let output = dir.join("out.gif");
    let result = Command::new(cli_bin())
        .args([
            "render",
            "--composition",
            "HelloWorld",
            "--output",
            output.to_str().unwrap(),
            "--width",
            "64",
            "--height",
            "36",
            "--fps",
            "10",
            "--duration",
            "5",
            "--codec",
            "gif",
        ])
        .output()
        .expect("Failed to spawn rust-motion CLI");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );

    let file = std::io::BufReader::new(fs::File::open(&output).expect("GIF output"));
    let frames = image::codecs::gif::GifDecoder::new(file)
        .expect("a GIF header")
        .into_frames()
        .collect_frames()
        .expect("GIF frames");
    assert_eq!(frames[0].buffer().dimensions(), (64, 36));
    // Identical frames share one image, so the duration is the thing to check.
    let milliseconds: u32 = frames
        .iter()
        .map(|frame| {
            let (numerator, denominator) = frame.delay().numer_denom_ms();
            numerator / denominator
        })
        .sum();
    assert_eq!(milliseconds, 500);

    let _ = fs::remove_dir_all(&dir);
}

/// Codecs the built-in encoder cannot produce fail with a clear error, exit code 3, and no output
/// file.
#[test]
fn e2e_unsupported_codecs_fail_clearly() {
    for (codec, file_name) in [
        ("vp9", "out.webm"),
        ("av1", "out_av1.webm"),
        ("prores", "out.mov"),
    ] {
        let dir = tmp_dir("unsupported_codec");
        let output = dir.join(file_name);
        let result = Command::new(cli_bin())
            .args([
                "render",
                "--composition",
                "HelloWorld",
                "--output",
                output.to_str().unwrap(),
                "--width",
                "64",
                "--height",
                "64",
                "--fps",
                "10",
                "--duration",
                "3",
                "--codec",
                codec,
            ])
            .output()
            .expect("Failed to spawn rust-motion CLI");
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert_eq!(
            result.status.code(),
            Some(3),
            "{codec} should exit with EXIT_MISSING_DEPENDENCY: {stderr}"
        );
        assert!(
            stderr.contains("not supported by the built-in codecs"),
            "{codec} error should explain why the codec is unavailable: {stderr}"
        );
        assert!(!output.exists(), "{codec} left an output file behind");
        let _ = fs::remove_dir_all(&dir);
    }
}

/// Single-frame still: HelloWorld composition → PNG.
/// Asserts exit code 0 and valid `\x89PNG` magic header.
#[test]
fn e2e_still_png_output() {
    let dir = tmp_dir("still_png");
    let output = dir.join("frame.png");

    let status = Command::new(cli_bin())
        .args([
            "render",
            "--composition",
            "HelloWorld",
            "--output",
            output.to_str().unwrap(),
            "--width",
            "640",
            "--height",
            "360",
            "--fps",
            "30",
            "--duration",
            "30",
            "--codec",
            "png",
            "--frame-start",
            "0",
        ])
        .status()
        .expect("Failed to spawn rust-motion CLI");

    assert!(
        status.success(),
        "rust-motion png render exited with non-zero status: {status}"
    );
    assert!(output.exists(), "Output PNG was not created at {output:?}");

    let bytes = fs::read(&output).unwrap();
    assert!(bytes.len() > 8, "Output PNG is too small");
    assert_eq!(
        &bytes[0..8],
        &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
        "PNG file missing PNG magic header"
    );

    let _ = fs::remove_dir_all(&dir);
}

// ── Negative path tests (must exit non-zero) ──────────────────────────────────

/// Mismatched codec/extension: `--codec h264` with `.gif` output must fail validation.
#[test]
fn e2e_invalid_codec_extension_fails() {
    let dir = tmp_dir("invalid_ext");
    let output = dir.join("out.gif"); // wrong extension for h264

    let status = Command::new(cli_bin())
        .args([
            "render",
            "--composition",
            "HelloWorld",
            "--output",
            output.to_str().unwrap(),
            "--width",
            "640",
            "--height",
            "360",
            "--fps",
            "30",
            "--duration",
            "30",
            "--codec",
            "h264",
        ])
        .status()
        .expect("Failed to spawn rust-motion CLI");

    assert!(
        !status.success(),
        "Expected non-zero exit for codec/extension mismatch, but got success"
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Zero duration must be rejected before an encoder is started.
#[test]
fn e2e_zero_duration_fails() {
    let dir = tmp_dir("zero_duration");
    let output = dir.join("out.mp4");

    let status = Command::new(cli_bin())
        .args([
            "render",
            "--composition",
            "HelloWorld",
            "--output",
            output.to_str().unwrap(),
            "--width",
            "640",
            "--height",
            "360",
            "--fps",
            "30",
            "--duration",
            "0",
        ])
        .status()
        .expect("Failed to spawn rust-motion CLI");

    assert!(
        !status.success(),
        "Expected non-zero exit for --duration 0, but got success"
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Unknown composition ID must produce a descriptive error and non-zero exit code.
#[test]
fn e2e_unknown_composition_fails() {
    let dir = tmp_dir("unknown_comp");
    let output = dir.join("out.mp4");

    let status = Command::new(cli_bin())
        .args([
            "render",
            "--composition",
            "ThisCompositionDoesNotExist",
            "--output",
            output.to_str().unwrap(),
            "--width",
            "640",
            "--height",
            "360",
            "--fps",
            "30",
            "--duration",
            "30",
        ])
        .status()
        .expect("Failed to spawn rust-motion CLI");

    assert!(
        !status.success(),
        "Expected non-zero exit for unknown composition, but got success"
    );

    let _ = fs::remove_dir_all(&dir);
}

/// Odd-dimension resolution must be rejected for H.264 encoding.
#[test]
fn e2e_odd_resolution_fails() {
    let dir = tmp_dir("odd_res");
    let output = dir.join("out.mp4");

    let status = Command::new(cli_bin())
        .args([
            "render",
            "--composition",
            "HelloWorld",
            "--output",
            output.to_str().unwrap(),
            "--width",
            "641",
            "--height",
            "360",
            "--fps",
            "30",
            "--duration",
            "30",
            "--codec",
            "h264",
        ])
        .status()
        .expect("Failed to spawn rust-motion CLI");

    assert!(
        !status.success(),
        "Expected non-zero exit for odd resolution with h264, but got success"
    );

    let _ = fs::remove_dir_all(&dir);
}

/// P0/P1 verification: with an empty PATH (no external program available),
/// `doctor --json` reports ok=true and `render` produces valid faststart MP4s via both
/// explicit `--encoder native` and default `--encoder auto` fallback.
#[test]
fn e2e_doctor_and_mp4_render_need_no_external_program() {
    let doctor = Command::new(cli_bin())
        .args(["doctor", "--json"])
        .env("PATH", "")
        .output()
        .expect("Failed to spawn rust-motion doctor with empty PATH");
    assert!(
        doctor.status.success(),
        "doctor should succeed with an empty PATH: stderr={}",
        String::from_utf8_lossy(&doctor.stderr)
    );
    let doc_json: serde_json::Value =
        serde_json::from_slice(&doctor.stdout).expect("doctor --json must return valid JSON");
    assert_eq!(doc_json["ok"], true);
    assert!(
        doc_json["native_encoders"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|v| v == "aac (pure-rust)")),
        "expected aac (pure-rust) in doctor native_encoders: {}",
        doc_json["native_encoders"]
    );
    assert!(doc_json["native_encoders"]
        .as_array()
        .is_some_and(|arr| !arr.is_empty()));
    assert!(doc_json["supported_codecs"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|v| v == "h264")));
    #[cfg(target_os = "macos")]
    assert!(
        doc_json["native_encoders"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|v| v == "aac (audiotoolbox)")),
        "expected aac (audiotoolbox) in macOS doctor native_encoders: {}",
        doc_json["native_encoders"]
    );

    let dir = tmp_dir("no_external_program");
    for (mode, encoder_arg) in [("auto", "auto"), ("native", "native")] {
        let output = dir.join(format!("out_{mode}.mp4"));
        let res = Command::new(cli_bin())
            .env("PATH", "")
            .args([
                "render",
                "--composition",
                "HelloWorld",
                "--encoder",
                encoder_arg,
                "--output",
                output.to_str().unwrap(),
                "--width",
                "160",
                "--height",
                "96",
                "--fps",
                "24",
                "--duration",
                "6",
                "--codec",
                "h264",
                "--preset",
                "fast",
                "--crf",
                "22",
            ])
            .output()
            .expect("Failed to spawn rust-motion render with empty PATH");
        assert!(
            res.status.success(),
            "render ({mode}) failed with an empty PATH: stderr={}",
            String::from_utf8_lossy(&res.stderr)
        );
        let bytes = fs::read(&output).unwrap();
        assert_eq!(&bytes[4..8], b"ftyp");
        let moov = bytes.windows(4).position(|w| w == b"moov").unwrap();
        let mdat = bytes.windows(4).position(|w| w == b"mdat").unwrap();
        assert!(moov < mdat);
        // The `avcC` box only exists inside an H.264 sample entry.
        assert!(bytes.windows(4).any(|w| w == b"avcC"));

        // P2 verification: probe, probe --full, and inspect succeed with an empty PATH.
        let native_probe = Command::new(cli_bin())
            .env("PATH", "")
            .args(["probe", output.to_str().unwrap()])
            .output()
            .expect("Failed to spawn rust-motion probe");
        assert!(
            native_probe.status.success(),
            "probe ({mode}) failed with an empty PATH: stderr={}",
            String::from_utf8_lossy(&native_probe.stderr)
        );
        let probe_json: serde_json::Value =
            serde_json::from_slice(&native_probe.stdout).expect("native probe stdout must be JSON");
        assert_eq!(probe_json["width"], 160);
        assert_eq!(probe_json["height"], 96);
        assert_eq!(probe_json["fps"], 24.0);
        assert_eq!(probe_json["duration_in_frames"], 6);

        let full_probe = Command::new(cli_bin())
            .env("PATH", "")
            .args(["probe", "--full", output.to_str().unwrap()])
            .output()
            .expect("Failed to spawn rust-motion probe --full");
        assert!(full_probe.status.success());
        let full_json: serde_json::Value = serde_json::from_slice(&full_probe.stdout).unwrap();
        assert_eq!(full_json["video"]["width"], 160);
        assert_eq!(full_json["video"]["height"], 96);

        let inspect_out = Command::new(cli_bin())
            .env("PATH", "")
            .args(["inspect", output.to_str().unwrap()])
            .output()
            .expect("Failed to spawn rust-motion inspect");
        assert!(inspect_out.status.success());
    }

    #[cfg(target_os = "macos")]
    {
        let vt_hevc_output = dir.join("out_vt_hevc.mp4");
        let res = Command::new(cli_bin())
            .env("PATH", "")
            .args([
                "render",
                "--composition",
                "HelloWorld",
                "--encoder",
                "native",
                "--codec",
                "h265",
                "--output",
                vt_hevc_output.to_str().unwrap(),
                "--width",
                "160",
                "--height",
                "96",
                "--fps",
                "24",
                "--duration",
                "6",
                "--crf",
                "22",
            ])
            .output()
            .expect("Failed to spawn VideoToolbox HEVC native render with empty PATH");
        assert!(
            res.status.success(),
            "VideoToolbox HEVC render failed with an empty PATH: stderr={}",
            String::from_utf8_lossy(&res.stderr)
        );
        let bytes = fs::read(&vt_hevc_output).unwrap();
        assert_eq!(&bytes[4..8], b"ftyp");
        assert!(bytes.windows(4).any(|w| w == b"hvcC"));
        assert!(bytes.windows(4).any(|w| w == b"hvc1"));

        let hevc_probe = Command::new(cli_bin())
            .env("PATH", "")
            .args(["probe", vt_hevc_output.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(hevc_probe.status.success());
        let hevc_json: serde_json::Value = serde_json::from_slice(&hevc_probe.stdout).unwrap();
        assert_eq!(hevc_json["width"], 160);
        assert_eq!(hevc_json["height"], 96);
        assert_eq!(hevc_json["fps"], 24.0);
        assert_eq!(hevc_json["duration_in_frames"], 6);
    }

    #[cfg(all(target_os = "macos", feature = "metal"))]
    {
        let metal_output = dir.join("out_metal_hevc.mp4");
        let res = Command::new(cli_bin())
            .env("PATH", "")
            .args([
                "render",
                "--composition",
                "HelloWorld",
                "--backend",
                "metal",
                "--encoder",
                "native",
                "--codec",
                "h265",
                "--output",
                metal_output.to_str().unwrap(),
                "--width",
                "160",
                "--height",
                "96",
                "--fps",
                "24",
                "--duration",
                "6",
                "--crf",
                "22",
            ])
            .output()
            .expect("Failed to spawn Metal HEVC native render with empty PATH");
        assert!(
            res.status.success(),
            "Metal HEVC render failed with an empty PATH: stderr={}",
            String::from_utf8_lossy(&res.stderr)
        );
        let bytes = fs::read(&metal_output).unwrap();
        assert_eq!(&bytes[4..8], b"ftyp");
        assert!(bytes.windows(4).any(|w| w == b"hvc1"));
    }

    let _ = fs::remove_dir_all(&dir);
}

/// A project with one second of silence as its audio asset, and nothing else to load.
fn project_with_audio(dir: &std::path::Path) -> PathBuf {
    let samples = 8_000u32;
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + samples * 2).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    // PCM, one channel, 8 kHz, 16 bit.
    wav.extend_from_slice(&[1, 0, 1, 0]);
    wav.extend_from_slice(&8_000u32.to_le_bytes());
    wav.extend_from_slice(&16_000u32.to_le_bytes());
    wav.extend_from_slice(&[2, 0, 16, 0]);
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(samples * 2).to_le_bytes());
    wav.resize(wav.len() + samples as usize * 2, 0);
    fs::write(dir.join("silence.wav"), wav).unwrap();
    let project = dir.join("project.json");
    fs::write(
        &project,
        r#"{
            "version": 1,
            "composition": "HelloWorld",
            "settings": { "width": 64, "height": 64, "fps": 10, "duration": 5 },
            "assets": [{ "id": "music", "kind": "audio", "path": "silence.wav" }]
        }"#,
    )
    .unwrap();
    project
}

#[test]
fn e2e_render_project_reads_media_only_inside_its_sandbox() {
    let dir = tmp_dir("project_sandbox");
    let elsewhere = tmp_dir("project_sandbox_elsewhere");
    let project = project_with_audio(&dir);
    let output = dir.join("out.mp4");
    let render = |extra: &[&str]| {
        Command::new(cli_bin())
            .arg("render-project")
            .arg(&project)
            .arg("--output")
            .arg(&output)
            .args(extra)
            .output()
            .unwrap()
    };

    let confined = render(&["--sandbox-root", elsewhere.to_str().unwrap()]);
    let stderr = String::from_utf8_lossy(&confined.stderr);
    assert!(!confined.status.success(), "{stderr}");
    assert!(stderr.contains("sandbox"), "{stderr}");

    for extra in [&[][..], &["--permissive"][..]] {
        let result = render(extra);
        assert!(
            result.status.success(),
            "{extra:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let _ = fs::remove_dir_all(dir);
    let _ = fs::remove_dir_all(elsewhere);
}
