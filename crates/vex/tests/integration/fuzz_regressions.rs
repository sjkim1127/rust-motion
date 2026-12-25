//! Fixed malformed inputs that exercise the parser and binary decoder without panicking.
//!
//! These are deterministic regression seeds; the `fuzz/` package explores the same entry points
//! with libFuzzer in the extended workflow.

use rust_motion_vex::{binary, compile_scene, dsl, evaluate_frame, json};

const FIXTURE: &str = include_str!("../fixtures/logo.vext");

fn fixture_bytes() -> Vec<u8> {
    let scene = dsl::parse(FIXTURE).expect("fixture parses");
    let lir = compile_scene(&scene).expect("fixture compiles");
    binary::encode(&lir).expect("fixture encodes")
}

#[test]
fn truncated_and_mutated_binaries_never_panic() {
    let bytes = fixture_bytes();
    let cut_points = [
        0usize,
        1,
        3,
        4,
        8,
        32,
        63,
        64,
        65,
        127,
        255,
        479,
        480,
        bytes.len() / 2,
        bytes.len() - 1,
    ];
    for cut in cut_points {
        let _ = binary::decode(&bytes[..cut.min(bytes.len())]);
        let _ = binary::inspect(&bytes[..cut.min(bytes.len())]);
    }
    for (index, value) in [0x00u8, 0x01, 0x7f, 0x80, 0xff].into_iter().enumerate() {
        let mut mutated = bytes.clone();
        if !mutated.is_empty() {
            let position = (index * 97) % mutated.len();
            mutated[position] ^= value;
        }
        let _ = binary::decode(&mutated);
        let _ = binary::inspect(&mutated);
    }
    for pattern in [
        b"VEXB".as_slice(),
        b"VEXB\x01\x00".as_slice(),
        b"VEXB\x01\x00\x00\x00\x00\x00\x0d\x00\x00\x00\x40\x00\x00\x00".as_slice(),
        &[0xff; 64],
    ] {
        let _ = binary::decode(pattern);
        let _ = binary::inspect(pattern);
    }
}

#[test]
fn malformed_text_sources_never_panic() {
    let seeds = [
        "",
        "scene",
        "scene 0x0 {}",
        "scene 100x100 fps 0/0 frames 0 {}",
        "scene 100x100 { background; }",
        "scene 100x100 { circle { radius 1; } }",
        "scene 100x100 { circle a { radius -1; } }",
        "scene 100x100 { path p { close; close; } }",
        "scene 100x100 { path p { move 0 0; //",
        "scene 100x100 { animate a { opacity { keyframe 0 = 0; } } }",
        "scene 100x100 { group g { group g { } } }",
        "\0\u{feff}\u{1f600}",
    ];
    for seed in seeds {
        let _ = dsl::parse(seed);
        let _ = json::parse(seed);
    }
    // Arbitrary byte strings must not panic either; invalid UTF-8 is rejected before parsing.
    for byte in 0u8..=255 {
        let text = String::from_utf8(vec![byte]).unwrap_or_default();
        let _ = dsl::parse(&text);
        let _ = json::parse(&text);
    }
}

#[test]
fn valid_fixture_roundtrip_and_frame_evaluation_are_panic_free() {
    let scene = dsl::parse(FIXTURE).expect("fixture parses");
    let formatted = dsl::format_scene(&scene);
    assert_eq!(dsl::parse(&formatted).expect("reparses"), scene);
    let lir = compile_scene(&scene).expect("compiles");
    let bytes = binary::encode(&lir).expect("encodes");
    let decoded = binary::decode(&bytes).expect("decodes");
    for frame in [0, 1, 30, 90, 119] {
        assert_eq!(
            evaluate_frame(&decoded, frame).expect("frame"),
            evaluate_frame(&lir, frame).expect("frame")
        );
    }
}
