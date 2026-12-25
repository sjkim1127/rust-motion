use rust_motion_vex::error::ErrorCode;
use rust_motion_vex::hir::{
    Animation, Channel, CircleGeometry, Easing, FrameRate, Geometry, Keyframe, KeyframeValue, Node,
    Scene, ShapeNode, Track, Transform,
};
use rust_motion_vex::{
    compile_scene, dsl, evaluate_frame, Affine2D, Color, Command, Fill, FillRule,
};

const FIXTURE: &str = include_str!("../fixtures/logo.vext");

fn approx(actual: f32, expected: f64) {
    assert!(
        (f64::from(actual) - expected).abs() < 1e-4,
        "expected {expected}, got {actual}"
    );
}

#[test]
fn fixture_lowers_to_flat_tables_commands_and_targets() {
    let scene = dsl::parse(FIXTURE).expect("fixture");
    let lir = compile_scene(&scene).expect("compiles");
    let stats = lir.stats();
    assert_eq!(stats.nodes, 3);
    assert_eq!(stats.groups, 1);
    assert_eq!(stats.shapes, 2);
    assert_eq!(stats.layers, 3);
    assert_eq!(stats.transforms, 3);
    assert_eq!(stats.geometries, 2);
    assert_eq!(stats.fills, 2);
    assert_eq!(stats.strokes, 1);
    assert_eq!(stats.path_commands, 4);
    assert_eq!(stats.commands, 8);
    assert_eq!(stats.tracks, 3);
    assert_eq!(stats.keyframes, 6);

    assert_eq!(
        lir.commands,
        vec![
            Command::PushLayer { layer: 0 },
            Command::PushLayer { layer: 1 },
            Command::Draw {
                geometry: 0,
                fill: Some(0),
                stroke: Some(0),
            },
            Command::PopLayer,
            Command::PushLayer { layer: 2 },
            Command::Draw {
                geometry: 1,
                fill: Some(1),
                stroke: None,
            },
            Command::PopLayer,
            Command::PopLayer,
        ]
    );
    let labels: Vec<&str> = lir
        .layers
        .iter()
        .map(|layer| layer.label.as_str())
        .collect();
    assert_eq!(labels, vec!["hero", "logo", "wave"]);
    assert_eq!(lir.fps, FrameRate::new(30, 1));
}

#[test]
fn fixture_frames_evaluate_paint_transform_and_opacity() {
    let scene = dsl::parse(FIXTURE).expect("fixture");
    let lir = compile_scene(&scene).expect("compiles");

    let frame0 = evaluate_frame(&lir, 0).expect("frame 0");
    assert_eq!(frame0.width, 1920);
    assert_eq!(frame0.height, 1080);
    assert_eq!(frame0.draw_count(), 2);
    let logo = &frame0.draws[0];
    approx(logo.opacity, 0.0);
    assert_eq!(
        logo.fill.as_ref().unwrap().color,
        "#ff4d8d".parse::<Color>().unwrap()
    );
    let (x, y) = logo.transform.transform_point(960.0, 540.0);
    approx(x, 1080.0);
    approx(y, 540.0);
    assert!(matches!(logo.geometry, Geometry::Circle(_)));
    let wave = &frame0.draws[1];
    approx(wave.opacity, 0.9);
    assert_eq!(wave.fill.as_ref().unwrap().rule, FillRule::EvenOdd);
    assert!(matches!(wave.geometry, Geometry::Path(_)));
    assert_eq!(wave.stroke, None);

    let frame15 = evaluate_frame(&lir, 15).expect("frame 15");
    let logo = &frame15.draws[0];
    approx(logo.opacity, 0.9 * 0.75);
    approx(logo.transform.tx, 120.0 + 120.0 / 18.0);
    let (x, _) = logo.transform.transform_point(0.0, 0.0);
    approx(x, 120.0 + 120.0 / 18.0);
    assert_eq!(
        logo.fill.as_ref().unwrap().color,
        "#ed609b".parse::<Color>().unwrap()
    );

    let frame30 = evaluate_frame(&lir, 30).expect("frame 30");
    let logo = &frame30.draws[0];
    approx(logo.opacity, 0.9);
    let (x, _) = logo.transform.transform_point(0.0, 0.0);
    approx(x, 120.0 + 120.0 * 2.0 / 9.0);
    assert_eq!(
        logo.fill.as_ref().unwrap().color,
        "#b79ac6".parse::<Color>().unwrap()
    );

    let frame90 = evaluate_frame(&lir, 90).expect("frame 90");
    let logo = &frame90.draws[0];
    approx(logo.opacity, 0.9);
    let (x, _) = logo.transform.transform_point(0.0, 0.0);
    approx(x, 240.0);
}

#[test]
fn frame_evaluation_is_order_independent_repeatable_and_thread_safe() {
    let scene = dsl::parse(FIXTURE).expect("fixture");
    let lir = compile_scene(&scene).expect("compiles");
    let frames = [0u32, 7, 15, 30, 44, 60, 89, 119];
    let sequential: Vec<_> = frames
        .iter()
        .map(|&frame| evaluate_frame(&lir, frame).expect("evaluates"))
        .collect();

    let reverse: Vec<_> = frames
        .iter()
        .rev()
        .map(|&frame| evaluate_frame(&lir, frame).expect("evaluates"))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    assert_eq!(sequential, reverse);

    let parallel: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = frames
            .iter()
            .map(|&frame| {
                let lir = &lir;
                scope.spawn(move || (frame, evaluate_frame(lir, frame).expect("evaluates")))
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("worker"))
            .collect()
    });
    for (frame, result) in parallel {
        let index = frames.iter().position(|&value| value == frame).unwrap();
        assert_eq!(result, sequential[index]);
    }

    let lir_snapshot = lir.clone();
    let _ = evaluate_frame(&lir, 15).expect("evaluates");
    assert_eq!(lir, lir_snapshot, "evaluation must not mutate the LIR");
}

#[test]
fn frame_outside_duration_is_rejected() {
    let scene = dsl::parse(FIXTURE).expect("fixture");
    let lir = compile_scene(&scene).expect("compiles");
    let error = evaluate_frame(&lir, 120).expect_err("out of range");
    assert_eq!(error.code, ErrorCode::FrameOutOfRange);
    assert!(error.message.contains("120"));
}

#[test]
fn easing_curves_follow_the_documented_quadratic_formulas() {
    let easings = [
        ("linear", Easing::Linear),
        ("ease_in", Easing::EaseIn),
        ("ease_out", Easing::EaseOut),
        ("ease_in_out", Easing::EaseInOut),
        ("hold", Easing::Hold),
    ];
    let mut scene = Scene::new(200, 100);
    scene.fps = FrameRate::new(1, 1);
    scene.duration_frames = 11;
    let mut animations = Vec::new();
    for (name, easing) in &easings {
        scene.nodes.push(Node::Shape(ShapeNode {
            id: (*name).to_owned(),
            transform: Transform::default(),
            opacity: 1.0,
            geometry: Geometry::Circle(CircleGeometry {
                cx: 0.0,
                cy: 0.0,
                radius: 1.0,
            }),
            fill: Some(Fill {
                color: Color::WHITE,
                rule: FillRule::NonZero,
            }),
            stroke: None,
        }));
        animations.push(Animation {
            target: (*name).to_owned(),
            tracks: vec![Track {
                channel: Channel::TranslateX,
                keyframes: vec![
                    Keyframe {
                        frame: 0,
                        value: KeyframeValue::Scalar(0.0),
                        easing: *easing,
                    },
                    Keyframe {
                        frame: 10,
                        value: KeyframeValue::Scalar(100.0),
                        easing: Easing::Linear,
                    },
                ],
            }],
        });
    }
    scene.animations = animations;

    let lir = compile_scene(&scene).expect("compiles");
    let frame = evaluate_frame(&lir, 5).expect("frame 5");
    let tx = |index: usize| frame.draws[index].transform.tx;
    approx(tx(0), 50.0);
    approx(tx(1), 25.0);
    approx(tx(2), 75.0);
    approx(tx(3), 50.0);
    approx(tx(4), 0.0);

    // Before the first keyframe and after the last keyframe values are held.
    let early = evaluate_frame(&lir, 0).expect("frame 0");
    approx(early.draws[1].transform.tx, 0.0);
    let late = evaluate_frame(&lir, 10).expect("frame 10");
    approx(late.draws[1].transform.tx, 100.0);
}

#[test]
fn affine_transform_origin_scale_rotation_and_composition() {
    let transform = Transform {
        translate_x: 10.0,
        translate_y: 20.0,
        scale_x: 2.0,
        scale_y: 3.0,
        rotate: 90.0,
        origin_x: 5.0,
        origin_y: 5.0,
    };
    let matrix = Affine2D::from_transform(&transform);
    let (x, y) = matrix.transform_point(5.0, 5.0);
    approx(x, 15.0);
    approx(y, 25.0);

    let parent = Affine2D::from_transform(&Transform {
        translate_x: 120.0,
        translate_y: 0.0,
        ..Transform::default()
    });
    let combined = parent.concat(matrix);
    let (x, y) = combined.transform_point(5.0, 5.0);
    approx(x, 135.0);
    approx(y, 25.0);
}
