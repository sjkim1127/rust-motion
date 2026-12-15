//! Spring values frozen from this crate's own output, so a change to the spring is a
//! deliberate fixture update rather than a silent drift. To regenerate after an intended change:
//!
//! ```text
//! RUST_MOTION_BLESS=1 cargo test -p rust-motion-animation --test spring_fixtures
//! ```

use rust_motion_animation::{
    measure_spring, spring, spring_with_options, SpringConfig, SpringError, SpringOptions,
};

const SPRING_FIXTURE: &str = "tests/fixtures/spring.tsv";
const MEASURE_FIXTURE: &str = "tests/fixtures/measure_spring.tsv";
/// Platform `exp`/`sin`/`cos` may differ in the last bits; frozen values are compared within this.
const TOLERANCE: f64 = 1e-9;

fn configs() -> Vec<SpringConfig> {
    let default = SpringConfig::default();
    vec![
        default.clone(),
        SpringConfig {
            damping: 200.0,
            ..default.clone()
        },
        SpringConfig {
            damping: 6.0,
            mass: 2.0,
            stiffness: 80.0,
            ..default.clone()
        },
        SpringConfig {
            overshoot_clamping: true,
            ..default
        },
    ]
}

fn options() -> Vec<SpringOptions> {
    let default = SpringOptions::default();
    vec![
        default.clone(),
        SpringOptions {
            duration_in_frames: Some(10.0),
            ..default.clone()
        },
        SpringOptions {
            duration_in_frames: Some(45.0),
            delay: 12.5,
            ..default.clone()
        },
        SpringOptions {
            reverse: true,
            ..default.clone()
        },
        SpringOptions {
            duration_in_frames: Some(10.0),
            delay: 5.0,
            reverse: true,
            ..default.clone()
        },
        SpringOptions {
            from: -50.0,
            to: 200.0,
            ..default.clone()
        },
        SpringOptions {
            duration_in_frames: Some(20.0),
            duration_rest_threshold: 0.001,
            ..default
        },
    ]
}

const FPS: [f64; 3] = [15.0, 30.0, 59.94];

fn config_columns(config: &SpringConfig) -> String {
    format!(
        "{}\t{}\t{}\t{}",
        config.damping, config.mass, config.stiffness, config.overshoot_clamping
    )
}

/// Inputs (all columns but the last) and the value, per fixture row.
fn spring_rows() -> Vec<(String, f64)> {
    let mut rows = Vec::new();
    for fps in FPS {
        for config in configs() {
            for options in options() {
                for frame in [-2.0, 0.0, 0.5, 1.0, 5.0, 9.5, 10.0, 15.0, 28.0, 60.0] {
                    let inputs = format!(
                        "{fps}\t{}\t{frame}\t{}\t{}\t{}\t{}\t{}\t{}",
                        config_columns(&config),
                        options.from,
                        options.to,
                        options
                            .duration_in_frames
                            .map_or(String::new(), |d| d.to_string()),
                        options.duration_rest_threshold,
                        options.delay,
                        options.reverse,
                    );
                    let value =
                        spring_with_options(frame, fps, config.clone(), options.clone()).unwrap();
                    rows.push((inputs, value));
                }
            }
        }
    }
    rows
}

fn measure_rows() -> Vec<(String, f64)> {
    let mut rows = Vec::new();
    for fps in FPS {
        for config in configs() {
            for threshold in [0.001, 0.005, 0.05, 1.0] {
                let inputs = format!("{fps}\t{}\t{threshold}", config_columns(&config));
                rows.push((inputs, measure_spring(fps, &config, threshold).unwrap()));
            }
        }
    }
    rows
}

/// Compare `rows` with the fixture at `path`, or rewrite it when `RUST_MOTION_BLESS` is set.
fn check_fixture(path: &str, header: &str, rows: &[(String, f64)]) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
    if std::env::var_os("RUST_MOTION_BLESS").is_some() {
        let mut text = format!(
            "# Frozen output of rust_motion_animation; see tests/spring_fixtures.rs to regenerate.\n{header}\n"
        );
        for (inputs, value) in rows {
            text.push_str(&format!("{inputs}\t{value}\n"));
        }
        std::fs::write(&path, text).unwrap();
        return;
    }
    let text = std::fs::read_to_string(&path).unwrap();
    let frozen: Vec<_> = text.lines().filter(|l| !l.starts_with('#')).collect();
    assert_eq!(
        frozen.len(),
        rows.len(),
        "{}: fixture rows differ from the generated grid; regenerate it",
        path.display()
    );
    for (line, (inputs, value)) in frozen.iter().zip(rows) {
        let (frozen_inputs, frozen_value) = line.rsplit_once('\t').unwrap();
        assert_eq!(
            frozen_inputs, inputs,
            "fixture inputs changed; regenerate it"
        );
        let frozen_value: f64 = frozen_value.parse().unwrap();
        assert!(
            (value - frozen_value).abs() < TOLERANCE,
            "{inputs}: frozen {frozen_value}, now {value}"
        );
    }
}

#[test]
fn spring_values_match_the_frozen_fixture() {
    check_fixture(
        SPRING_FIXTURE,
        "# fps damping mass stiffness clamp frame from to duration threshold delay reverse value",
        &spring_rows(),
    );
}

#[test]
fn settling_times_match_the_frozen_fixture() {
    check_fixture(
        MEASURE_FIXTURE,
        "# fps damping mass stiffness clamp threshold frames",
        &measure_rows(),
    );
}

#[test]
fn legacy_api_keeps_integer_frame_values() {
    for frame in 0..120 {
        let config = SpringConfig::default();
        assert_eq!(
            spring(frame, 30.0, config.clone()),
            spring_with_options(frame as f64, 30.0, config, SpringOptions::default()).unwrap()
        );
    }
}

#[test]
fn overshoot_clamping_respects_both_range_directions() {
    for (from, to) in [(100.0, 200.0), (200.0, 100.0), (-50.0, -100.0)] {
        for frame in 0..60 {
            let value = spring_with_options(
                frame as f64,
                30.0,
                SpringConfig {
                    overshoot_clamping: true,
                    ..Default::default()
                },
                SpringOptions {
                    from,
                    to,
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(value >= from.min(to) && value <= from.max(to));
            if frame == 0 {
                assert_eq!(value, from);
            }
        }
    }
}

#[test]
fn duration_and_reverse_endpoints_include_delay() {
    for reverse in [false, true] {
        let options = SpringOptions {
            from: 100.0,
            to: -100.0,
            delay: 12.5,
            duration_in_frames: Some(10.0),
            reverse,
            ..Default::default()
        };
        let at = |frame| {
            spring_with_options(frame, 30.0, SpringConfig::default(), options.clone()).unwrap()
        };
        assert_eq!(at(0.0), if reverse { -100.0 } else { 100.0 });
        assert_eq!(at(30.0), if reverse { 100.0 } else { -100.0 });
        let shifted = SpringOptions {
            delay: 0.0,
            ..options
        };
        assert_eq!(
            at(17.5),
            spring_with_options(5.0, 30.0, SpringConfig::default(), shifted).unwrap()
        );
    }
}

#[test]
fn invalid_inputs_return_errors_without_unbounded_work() {
    let default = SpringConfig::default();
    for fps in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(
            measure_spring(fps, &default, 0.005),
            Err(SpringError::InvalidFps)
        );
    }
    for value in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        for config in [
            SpringConfig {
                damping: value,
                ..default.clone()
            },
            SpringConfig {
                mass: value,
                ..default.clone()
            },
            SpringConfig {
                stiffness: value,
                ..default.clone()
            },
        ] {
            assert_eq!(
                measure_spring(30.0, &config, 0.005),
                Err(SpringError::InvalidConfig)
            );
        }
    }
    for duration in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(
            spring_with_options(
                1.0,
                30.0,
                default.clone(),
                SpringOptions {
                    duration_in_frames: Some(duration),
                    ..Default::default()
                }
            ),
            Err(SpringError::InvalidDuration)
        );
    }
    for threshold in [0.0, 1.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(
            spring_with_options(
                1.0,
                30.0,
                default.clone(),
                SpringOptions {
                    reverse: true,
                    duration_rest_threshold: threshold,
                    ..Default::default()
                }
            ),
            Err(SpringError::InvalidThreshold)
        );
    }
    assert_eq!(measure_spring(30.0, &default, 0.0).unwrap(), f64::INFINITY);
    assert_eq!(measure_spring(30.0, &default, 1.0).unwrap(), 0.0);
    assert_eq!(
        spring_with_options(f64::NAN, 30.0, default.clone(), SpringOptions::default()),
        Err(SpringError::InvalidFrame)
    );
    assert_eq!(
        spring_with_options(1e12, 30.0, default.clone(), SpringOptions::default()),
        Err(SpringError::CalculationLimit)
    );
    assert_eq!(
        measure_spring(
            30.0,
            &SpringConfig {
                damping: 1e-12,
                ..default
            },
            0.005
        ),
        Err(SpringError::CalculationLimit)
    );
}

#[test]
fn numerical_overflow_is_reported_instead_of_becoming_a_valid_frame() {
    let run = |frame, options| spring_with_options(frame, 30.0, SpringConfig::default(), options);
    assert_eq!(
        run(
            0.0,
            SpringOptions {
                duration_in_frames: Some(f64::from_bits(1)),
                ..Default::default()
            }
        ),
        Err(SpringError::NonFiniteResult)
    );
    assert_eq!(
        run(
            f64::MAX,
            SpringOptions {
                delay: -f64::MAX,
                ..Default::default()
            }
        ),
        Err(SpringError::NonFiniteResult)
    );
    assert_eq!(
        run(
            0.0,
            SpringOptions {
                from: -f64::MAX,
                to: f64::MAX,
                ..Default::default()
            }
        ),
        Err(SpringError::InvalidRange)
    );
    assert_eq!(
        run(
            0.0,
            SpringOptions {
                delay: f64::NAN,
                ..Default::default()
            }
        ),
        Err(SpringError::InvalidDelay)
    );
}
