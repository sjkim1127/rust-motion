use rust_motion_vex::error::ErrorCode;
use rust_motion_vex::{dsl, Easing, KeyframeValue};

const FIXTURE: &str = include_str!("../fixtures/logo.vext");

#[test]
fn fixture_parses_and_canonical_format_is_stable() {
    let scene = dsl::parse(FIXTURE).expect("fixture parses");
    assert_eq!(scene.width, 1920);
    assert_eq!(scene.height, 1080);
    assert_eq!(scene.fps.num, 30);
    assert_eq!(scene.duration_frames, 120);
    assert_eq!(scene.nodes.len(), 1);
    assert_eq!(scene.animations.len(), 1);
    assert_eq!(scene.animations[0].tracks.len(), 3);
    assert_eq!(
        scene.animations[0].tracks[0].keyframes[0].easing,
        Easing::EaseOut
    );
    assert_eq!(
        scene.animations[0].tracks[2].keyframes[0].value,
        KeyframeValue::Color("#ff4d8d".parse().unwrap())
    );

    let formatted = dsl::format_scene(&scene);
    assert_eq!(formatted, FIXTURE, "fixture is the canonical form");
    assert_eq!(dsl::parse(&formatted).expect("reparses"), scene);
}

#[test]
fn defaults_and_comments_are_supported() {
    let source = r#"
// A single-frame static scene with defaults.
scene 640x360 {
  circle dot { // trailing comment
    center 320 180;
    radius 40;
    fill #ff4d8d;
  }
}
"#;
    let scene = dsl::parse(source).expect("parses defaults");
    assert_eq!(scene.fps.num, 30);
    assert_eq!(scene.fps.den, 1);
    assert_eq!(scene.duration_frames, 1);
    assert_eq!(scene.background.to_hex(), "#00000000");

    let canonical = dsl::format_scene(&scene);
    assert_eq!(
        canonical,
        "scene 640x360 fps 30 frames 1 {\n  background #00000000;\n\n  circle dot {\n    center 320 180;\n    radius 40;\n    fill #ff4d8d nonzero;\n  }\n}\n"
    );
}

#[test]
fn rational_fps_is_normalized() {
    let scene = dsl::parse("scene 100x100 fps 60000/2002 {}").expect("parses");
    assert_eq!(scene.fps.num, 30000);
    assert_eq!(scene.fps.den, 1001);
    let formatted = dsl::format_scene(&scene);
    assert!(formatted.starts_with("scene 100x100 fps 30000/1001 frames 1 {"));
}

#[test]
fn syntax_errors_have_stable_codes_and_spans() {
    let error = dsl::parse("scene 1920x1080 {\n  circle logo {\n    radius 10px;\n  }\n}\n")
        .expect_err("unit suffix is rejected");
    assert_eq!(error.len(), 1);
    assert_eq!(error[0].code, ErrorCode::ParseInvalidNumber);
    assert_eq!(error[0].span.unwrap().line, 3);
    assert!(error[0].message.contains("units"));

    let error = dsl::parse("scene 1920x1080 { circle c { fill #ff00; } }")
        .expect_err("short colour is rejected");
    assert_eq!(error[0].code, ErrorCode::ParseInvalidColor);

    let error = dsl::parse("scene 1920x1080 { circle c { fill #ff00; } }")
        .expect_err("short colour is rejected");
    assert_eq!(error[0].code, ErrorCode::ParseInvalidColor);

    let error = dsl::parse("scene 1920x1080 { circle c { fill #ff0000;")
        .expect_err("missing braces are rejected");
    assert_eq!(error[0].code, ErrorCode::ParseUnexpectedEof);

    let error = dsl::parse("scene 1920x1080 { script run; }").expect_err("scripting is rejected");
    assert_eq!(error[0].code, ErrorCode::ParseUnexpectedToken);
    assert!(error[0].hint.as_deref().unwrap().contains("no scripting"));
}

#[test]
fn duplicate_ids_and_properties_are_rejected_with_spans() {
    let error = dsl::parse(
        "scene 100x100 {\n  circle dot { radius 5; }\n  rect dot { width 10; height 10; }\n}\n",
    )
    .expect_err("duplicate id");
    assert_eq!(error[0].code, ErrorCode::ValidateDuplicateId);
    assert_eq!(error[0].span.unwrap().line, 3);

    let error = dsl::parse("scene 100x100 { circle dot { radius 5; radius 6; } }")
        .expect_err("duplicate property");
    assert_eq!(error[0].code, ErrorCode::ValidateDuplicateProperty);
    assert_eq!(error[0].span.unwrap().line, 1);
}

#[test]
fn semantic_validation_uses_source_spans() {
    let error = dsl::parse(
        "scene 100x100 {\n  circle dot {\n    radius 0;\n  }\n  animate dot {\n    opacity {\n      keyframe 0 = 0;\n    }\n  }\n}\n",
    )
    .expect_err("zero radius invalid");
    assert_eq!(error[0].code, ErrorCode::ValidateGeometry);
    let span = error[0].span.unwrap();
    assert_eq!(span.line, 2);
    assert_eq!(span.column, 10);

    let error = dsl::parse(
        "scene 100x100 {\n  circle dot {\n    radius 5;\n  }\n  animate ghost {\n    opacity {\n      keyframe 0 = 0;\n    }\n  }\n}\n",
    )
    .expect_err("unknown target invalid");
    assert_eq!(error[0].code, ErrorCode::ValidateUnknownTarget);
    assert_eq!(error[0].span.unwrap().line, 5);
}
