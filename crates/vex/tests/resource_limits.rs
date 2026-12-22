//! Hostile sources and binaries must hit a documented limit before they cost memory or stack.

use rust_motion_vex::binary::{decode, encode, inspect, HEADER_SIZE};
use rust_motion_vex::error::ErrorCode;
use rust_motion_vex::limits::{MAX_DEPTH, MAX_PATH_COMMANDS};
use rust_motion_vex::{compile_scene, dsl, Command, Lir};
use sha2::{Digest, Sha256};

fn nested_groups(groups: usize) -> String {
    let mut source = String::from("scene 10x10 { ");
    for index in 0..groups {
        source.push_str(&format!("group g{index} {{ "));
    }
    source.push_str("circle c { radius 1; fill #ffffff; } ");
    source.push_str(&"} ".repeat(groups + 1));
    source
}

fn compile(source: &str) -> Lir {
    compile_scene(&dsl::parse(source).expect("parses")).expect("compiles")
}

fn path(id: usize, lines: usize) -> String {
    let lines = "line 1 1; ".repeat(lines);
    format!("path p{id} {{ move 0 0; {lines} fill #ffffff; }} ")
}

/// Overwrite `fields` u32 values at `offset` in every record of a section, then fix the checksum.
fn patch_records(bytes: &mut [u8], kind: &str, offset: usize, fields: &[u32]) {
    let info = inspect(bytes).expect("valid before patching");
    let section = info.sections.iter().find(|s| s.kind == kind).unwrap();
    for record in 0..section.count as usize {
        let start = section.offset as usize + record * section.record_size as usize + offset;
        for (index, value) in fields.iter().enumerate() {
            bytes[start + index * 4..][..4].copy_from_slice(&value.to_le_bytes());
        }
    }
    let digest = Sha256::digest(&bytes[HEADER_SIZE..]);
    bytes[32..64].copy_from_slice(&digest);
}

#[test]
fn groups_at_the_depth_limit_compile_and_encode() {
    let lir = compile(&nested_groups(MAX_DEPTH));
    let bytes = encode(&lir).expect("encodes");
    assert_eq!(decode(&bytes).expect("decodes"), lir);
}

#[test]
fn groups_past_the_depth_limit_are_rejected() {
    let errors = dsl::parse(&nested_groups(MAX_DEPTH + 1)).unwrap_err();
    assert_eq!(errors[0].code, ErrorCode::ValidateLimit);
}

#[test]
fn deeply_nested_groups_do_not_overflow_the_stack() {
    let errors = dsl::parse(&nested_groups(50_000)).unwrap_err();
    assert_eq!(errors[0].code, ErrorCode::ValidateLimit);
    assert!(errors[0].span.is_some());
}

#[test]
fn paths_that_share_a_range_cannot_expand_past_the_command_limit() {
    const PATHS: usize = 60;
    const LINES: usize = 20_000;
    let mut source = String::from("scene 10x10 { ");
    source.push_str(&path(0, LINES));
    for id in 1..PATHS {
        source.push_str(&path(id, 1));
    }
    source.push('}');
    let mut bytes = encode(&compile(&source)).expect("encodes");
    patch_records(&mut bytes, "geometries", 4, &[0, LINES as u32 + 1]);
    let error = decode(&bytes).unwrap_err();
    assert_eq!(error.code, ErrorCode::ValidateLimit, "{error}");
}

#[test]
fn strokes_that_share_dashes_cannot_expand_past_the_dash_limit() {
    const SHAPES: usize = 60;
    const DASHES: usize = 2_000;
    let shape = |id: usize, dashes: usize| {
        let dashes = "1 ".repeat(dashes);
        format!("circle c{id} {{ radius 1; stroke #ffffff width 1 dash {dashes}; }} ")
    };
    let mut source = String::from("scene 10x10 { ");
    source.push_str(&shape(0, DASHES));
    for id in 1..SHAPES {
        source.push_str(&shape(id, 2));
    }
    source.push('}');
    let mut bytes = encode(&compile(&source)).expect("encodes");
    patch_records(&mut bytes, "strokes", 16, &[0, DASHES as u32]);
    let error = decode(&bytes).unwrap_err();
    assert_eq!(error.code, ErrorCode::ValidateLimit, "{error}");
}

#[test]
fn oversized_labels_are_rejected_before_they_are_copied() {
    let ids: String = (0..20)
        .map(|id| format!("group long_group_name_{id} {{ }} "))
        .collect();
    let mut bytes = encode(&compile(&format!("scene 10x10 {{ {ids} }}"))).expect("encodes");
    patch_records(&mut bytes, "string_refs", 0, &[0, 200]);
    let error = decode(&bytes).unwrap_err();
    assert_eq!(error.code, ErrorCode::ValidateLimit, "{error}");
}

#[test]
fn draws_that_repeat_a_path_cannot_expand_past_the_command_limit() {
    const LINES: usize = 10_000;
    let mut lir = compile(&format!("scene 10x10 {{ {} }}", path(0, LINES)));
    let draw = lir
        .commands
        .iter()
        .find(|command| matches!(command, Command::Draw { .. }))
        .unwrap()
        .clone();
    let repeats = MAX_PATH_COMMANDS / LINES + 1;
    lir.commands.splice(1..1, vec![draw; repeats]);
    assert_eq!(encode(&lir).unwrap_err().code, ErrorCode::ValidateLimit);
}
