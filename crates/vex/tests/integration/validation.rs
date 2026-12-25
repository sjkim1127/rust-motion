use rust_motion_vex::error::ErrorCode;
use rust_motion_vex::hir::{
    Animation, Channel, CircleGeometry, Easing, Fill, FillRule, FrameRate, Geometry, GroupNode,
    Keyframe, KeyframeValue, LineCap, LineJoin, Node, PathCommand, PathGeometry, RectGeometry,
    Scene, ShapeNode, Stroke, Track, Transform,
};
use rust_motion_vex::{json, validate_scene, Color};

const DSL_FIXTURE: &str = include_str!("../fixtures/logo.vext");
const JSON_FIXTURE: &str = include_str!("../fixtures/logo.vex.json");

#[test]
fn json_and_dsl_front_ends_produce_the_same_hir() {
    let from_dsl = rust_motion_vex::dsl::parse(DSL_FIXTURE).expect("dsl parses");
    let from_json = json::parse(JSON_FIXTURE).expect("json parses");
    assert_eq!(from_dsl, from_json);
}

#[test]
fn json_rejects_unknown_fields_at_every_level() {
    for (label, source) in [
        (
            "top-level",
            JSON_FIXTURE.replace("\"version\": 1,", "\"version\": 1, \"extra\": true,"),
        ),
        (
            "group",
            JSON_FIXTURE.replace("\"id\": \"hero\",", "\"id\": \"hero\", \"extra\": 1,"),
        ),
        (
            "shape",
            JSON_FIXTURE.replace("\"id\": \"logo\",", "\"id\": \"logo\", \"extra\": 1,"),
        ),
        (
            "geometry",
            JSON_FIXTURE.replace("\"radius\": 120", "\"radius\": 120, \"extra\": 1"),
        ),
        (
            "transform",
            JSON_FIXTURE.replace(
                "\"translate_x\": 120,",
                "\"translate_x\": 120, \"extra\": 1,",
            ),
        ),
        (
            "fill",
            JSON_FIXTURE.replace(
                "\"color\": \"#ff4d8d\" }",
                "\"color\": \"#ff4d8d\", \"extra\": 1 }",
            ),
        ),
        (
            "stroke",
            JSON_FIXTURE.replace("\"width\": 8,", "\"width\": 8, \"extra\": 1,"),
        ),
        (
            "animation",
            JSON_FIXTURE.replace(
                "\"target\": \"logo\",",
                "\"target\": \"logo\", \"extra\": 1,",
            ),
        ),
        (
            "path command",
            JSON_FIXTURE.replace(
                "\"op\": \"move\", \"x\": 0, \"y\": 720",
                "\"op\": \"move\", \"x\": 0, \"y\": 720, \"extra\": 1",
            ),
        ),
    ] {
        let error = json::parse(&source).expect_err(label);
        assert_eq!(
            error[0].code,
            ErrorCode::JsonSchema,
            "{label}: {}",
            error[0].message
        );
    }
}

#[test]
fn json_reports_syntax_errors_with_line_information() {
    let error = json::parse("{\n  \"version\": 1,\n  \"width\": \n}").expect_err("syntax error");
    assert_eq!(error[0].code, ErrorCode::JsonSyntax);
    assert!(error[0].span.unwrap().line >= 2);
}

#[test]
fn invalid_scene_values_report_validation_codes() {
    let mut scene = Scene::new(100, 100);
    scene.version = 2;
    scene.width = 0;
    scene.fps = FrameRate::new(60, 2);
    scene.duration_frames = 0;
    let diagnostics = validate_scene(&scene);
    let codes: Vec<ErrorCode> = diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.contains(&ErrorCode::ValidateVersion));
    assert!(codes.contains(&ErrorCode::ValidateDimensions));
    assert!(codes.contains(&ErrorCode::ValidateFps));
    assert!(codes.contains(&ErrorCode::ValidateDuration));

    let mut in_reduced = Scene::new(100, 100);
    in_reduced.fps = FrameRate::new(60, 2);
    let diagnostics = validate_scene(&in_reduced);
    assert!(diagnostics
        .iter()
        .any(|d| d.code == ErrorCode::ValidateFps && d.message.contains("lowest terms")));
}

#[test]
fn geometry_path_and_paint_rules_are_enforced() {
    let mut scene = Scene::new(100, 100);
    scene.nodes.push(Node::Shape(ShapeNode {
        id: "bad_rect".to_owned(),
        transform: Transform::default(),
        opacity: 1.0,
        geometry: Geometry::Rect(RectGeometry {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 20.0,
            corner_radii: [9.0, 0.0, 0.0, 0.0],
        }),
        fill: None,
        stroke: Some(Stroke {
            color: Color::WHITE,
            width: 0.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter_limit: 0.5,
            dash: vec![1.0],
            dash_offset: 0.0,
        }),
    }));
    scene.nodes.push(Node::Shape(ShapeNode {
        id: "bad_path".to_owned(),
        transform: Transform::default(),
        opacity: 1.0,
        geometry: Geometry::Path(PathGeometry {
            commands: vec![PathCommand::Line { x: 1.0, y: 2.0 }],
        }),
        fill: Some(Fill {
            color: Color::WHITE,
            rule: FillRule::NonZero,
        }),
        stroke: None,
    }));
    let diagnostics = validate_scene(&scene);
    let codes: Vec<ErrorCode> = diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.contains(&ErrorCode::ValidateGeometry));
    assert!(codes.contains(&ErrorCode::ValidatePaint));
    assert!(codes.contains(&ErrorCode::ValidatePath));
}

#[test]
fn animation_tracks_are_validated_against_targets_and_channels() {
    let mut scene = Scene::new(100, 100);
    scene.duration_frames = 10;
    scene.nodes.push(Node::Group(GroupNode {
        id: "group".to_owned(),
        transform: Transform::default(),
        opacity: 1.0,
        children: vec![Node::Shape(ShapeNode {
            id: "shape".to_owned(),
            transform: Transform::default(),
            opacity: 1.0,
            geometry: Geometry::Circle(CircleGeometry {
                cx: 50.0,
                cy: 50.0,
                radius: 10.0,
            }),
            fill: None,
            stroke: None,
        })],
    }));
    scene.animations.push(Animation {
        target: "shape".to_owned(),
        tracks: vec![
            Track {
                channel: Channel::FillColor,
                keyframes: vec![Keyframe {
                    frame: 0,
                    value: KeyframeValue::Color(Color::WHITE),
                    easing: Easing::Linear,
                }],
            },
            Track {
                channel: Channel::Opacity,
                keyframes: vec![
                    Keyframe {
                        frame: 5,
                        value: KeyframeValue::Scalar(0.5),
                        easing: Easing::Linear,
                    },
                    Keyframe {
                        frame: 5,
                        value: KeyframeValue::Scalar(2.0),
                        easing: Easing::EaseIn,
                    },
                ],
            },
            Track {
                channel: Channel::Opacity,
                keyframes: vec![],
            },
            Track {
                channel: Channel::Rotate,
                keyframes: vec![Keyframe {
                    frame: 10,
                    value: KeyframeValue::Scalar(90.0),
                    easing: Easing::Hold,
                }],
            },
        ],
    });
    scene.animations.push(Animation {
        target: "shape".to_owned(),
        tracks: vec![Track {
            channel: Channel::Opacity,
            keyframes: vec![Keyframe {
                frame: 0,
                value: KeyframeValue::Scalar(1.0),
                easing: Easing::Linear,
            }],
        }],
    });
    scene.animations.push(Animation {
        target: "missing".to_owned(),
        tracks: vec![Track {
            channel: Channel::Opacity,
            keyframes: vec![],
        }],
    });
    let diagnostics = validate_scene(&scene);
    let codes: Vec<ErrorCode> = diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.contains(&ErrorCode::ValidateAnimation));
    assert!(codes.contains(&ErrorCode::ValidateDuplicateTrack));
    assert!(codes.contains(&ErrorCode::ValidateUnknownTarget));
    assert!(diagnostics
        .iter()
        .any(|d| d.code == ErrorCode::ValidateDuplicateTrack
            && d.message.contains("duplicate animate block")));
    assert!(diagnostics.iter().any(
        |d| d.code == ErrorCode::ValidateAnimation && d.message.contains("fill_color requires")
    ));
    assert!(diagnostics
        .iter()
        .any(|d| d.code == ErrorCode::ValidateAnimation
            && d.message.contains("outside duration_frames")));
}
