//! Which content the wgpu backend renders without the CPU.
//!
//! Every filter is rendered in strict GPU mode. The ones that still need the CPU are listed
//! below; a filter that moves to the GPU must be removed from its list, so the lists only
//! shrink. `WasmPlugin` is not listed: a WebAssembly plugin runs on the CPU by definition.

use super::*;
use crate::backend::{FrameConfig, RasterizerBackend};
use crate::scene::{Color, GradientStop, Scene, SceneFilter, SceneNode};
use rust_motion_algo::*;
use rust_motion_color::adjust::{Adjustment, CurvePoint, HueRange, LevelsChannel, ToneSpace};

const SIZE: u32 = 64;

fn content() -> Vec<SceneNode> {
    let stop = |position, r, g, b| GradientStop {
        position,
        color: Color::rgb(r, g, b),
    };
    vec![
        SceneNode::LinearGradient {
            x: 0.0,
            y: 0.0,
            w: SIZE as f32,
            h: SIZE as f32,
            angle_deg: 45.0,
            stops: vec![stop(0.0, 240, 30, 40), stop(1.0, 20, 200, 230)],
        },
        SceneNode::Rect {
            x: 12.0,
            y: 16.0,
            w: 36.0,
            h: 28.0,
            fill: Color::rgba(30, 220, 90, 180),
            stroke: None,
            stroke_width: 0.0,
            corner_radius: 0.0,
        },
    ]
}

fn filtered(filter: SceneFilter) -> Scene {
    Scene {
        nodes: vec![SceneNode::Layer {
            opacity: 1.0,
            blend_mode: crate::scene::BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: crate::scene::MaskMode::Alpha,
            filters: vec![filter],
            shadow: None,
            children: content(),
        }],
    }
}

/// The names of the cases that strict GPU mode refuses because they would use the CPU.
fn cpu_cases(cases: Vec<(String, Scene)>) -> Option<Vec<String>> {
    let Ok(backend) = WgpuBackend::new() else {
        assert!(
            !std::env::var("RUST_MOTION_REQUIRE_GPU").is_ok_and(|v| !v.is_empty() && v != "0"),
            "RUST_MOTION_REQUIRE_GPU is set but no GPU adapter works"
        );
        println!("GPU backend unavailable; skipping coverage test");
        return None;
    };
    let backend = backend.with_strict_gpu(true);
    let config = FrameConfig::new(SIZE, SIZE, 0, 30.0);
    let mut cpu = Vec::new();
    for (name, scene) in cases {
        if let Err(error) = backend.render_frame(&scene, &config) {
            let message = error.to_string();
            assert!(message.contains("strict GPU mode"), "{name}: {message}");
            cpu.push(name);
        }
    }
    cpu.sort();
    cpu.dedup();
    Some(cpu)
}

fn assert_cpu_list(cases: Vec<(String, Scene)>, expected: &[&str]) {
    let Some(actual) = cpu_cases(cases) else {
        return;
    };
    assert_eq!(actual, expected, "the set of CPU-rendered cases changed");
}

fn adjustments() -> Vec<Adjustment> {
    let levels = LevelsChannel {
        gamma: 1.4,
        ..LevelsChannel::default()
    };
    let curve = vec![
        CurvePoint {
            input: 0.0,
            output: 0.1,
        },
        CurvePoint {
            input: 0.5,
            output: 0.7,
        },
        CurvePoint {
            input: 1.0,
            output: 1.0,
        },
    ];
    let mut ranges = HueRange::defaults();
    ranges[0].hue = 40.0;
    vec![
        Adjustment::BrightnessContrast {
            brightness: 30.0,
            contrast: 20.0,
            legacy: false,
        },
        Adjustment::Levels {
            master: levels,
            per_channel: Default::default(),
            space: ToneSpace::Rgb,
            black: LevelsChannel::default(),
        },
        Adjustment::Curves {
            master: curve,
            per_channel: Default::default(),
            space: ToneSpace::Rgb,
            black: Vec::new(),
            pencil: false,
        },
        Adjustment::Exposure {
            exposure: 0.8,
            offset: 0.0,
            gamma: 1.0,
        },
        Adjustment::Vibrance {
            vibrance: 40.0,
            saturation: 10.0,
        },
        Adjustment::HueSaturation {
            hue: 30.0,
            saturation: 20.0,
            lightness: 0.0,
            colorize: false,
            ranges,
        },
        Adjustment::ColorBalance {
            shadows: [20.0, 0.0, -10.0],
            midtones: [0.0, 15.0, 0.0],
            highlights: [-10.0, 0.0, 20.0],
            preserve_luminosity: true,
        },
        Adjustment::BlackWhite {
            weights: [40.0, 60.0, 40.0, 60.0, 20.0, 80.0],
            tint: None,
        },
        Adjustment::PhotoFilter {
            color: [0.9, 0.5, 0.1],
            density: 0.5,
            preserve_luminosity: true,
        },
        Adjustment::ChannelMixer {
            matrix: [
                [0.6, 0.3, 0.1, 0.0],
                [0.1, 0.8, 0.1, 0.0],
                [0.2, 0.2, 0.6, 0.0],
            ],
            monochrome: false,
        },
        Adjustment::ColorLookup {
            name: "swap".into(),
            lut: Some(std::sync::Arc::new(
                (0..8)
                    .flat_map(|i| [(i >> 2 & 1) as f32, (i >> 1 & 1) as f32, (i & 1) as f32])
                    .collect(),
            )),
            size: 2,
            tetrahedral: false,
            dither: false,
        },
        Adjustment::Invert,
        Adjustment::Posterize { levels: 4 },
        Adjustment::Threshold { level: 0.5 },
        Adjustment::GradientMap {
            stops: vec![(0.0, [0.1, 0.0, 0.3]), (1.0, [1.0, 0.9, 0.4])],
            reverse: false,
            dither: false,
        },
        Adjustment::SelectiveColor {
            relative: true,
            adjustments: [[10.0, -20.0, 30.0, 0.0]; 9],
        },
    ]
}

/// Solid tiles of many colours and alphas: they rasterize identically on both
/// backends, so any difference after filtering comes from the filter.
pub(super) fn colour_tiles() -> Vec<SceneNode> {
    let mut seed = 0x2545_f491_u32;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed >> 24) as u8
    };
    (0..256_u32)
        .map(|i| {
            let (r, g, b) = (next(), next(), next());
            let alpha = match i % 4 {
                0 => 96,
                1 => 180,
                _ => 255,
            };
            let fill = match i {
                0 => Color::rgb(0, 0, 0),
                1 => Color::rgb(255, 255, 255),
                2 => Color::rgb(128, 128, 128),
                _ => Color::rgba(r, g, b, alpha),
            };
            SceneNode::Rect {
                x: (i % 16) as f32 * 4.0,
                y: (i / 16) as f32 * 4.0,
                w: 4.0,
                h: 4.0,
                fill,
                stroke: None,
                stroke_width: 0.0,
                corner_radius: 0.0,
            }
        })
        .collect()
}

/// Settings that reach the branches the sample adjustments leave out.
fn adjustment_variants() -> Vec<Adjustment> {
    let lut = |size: u32| {
        let step = |v: u32| v as f32 / (size - 1) as f32;
        let entries = (0..size.pow(3)).flat_map(|i| {
            let (r, g, b) = (i % size, i / size % size, i / size / size);
            [step(g), step(b) * step(b), 1.0 - step(r)]
        });
        Some(std::sync::Arc::new(entries.collect::<Vec<f32>>()))
    };
    let mut ranges = HueRange::defaults();
    ranges[3].saturation = 60.0;
    ranges[5].lightness = -40.0;
    vec![
        Adjustment::HueSaturation {
            hue: -80.0,
            saturation: -30.0,
            lightness: 25.0,
            colorize: false,
            ranges: HueRange::defaults(),
        },
        Adjustment::HueSaturation {
            hue: 0.0,
            saturation: 0.0,
            lightness: -15.0,
            colorize: false,
            ranges,
        },
        Adjustment::HueSaturation {
            hue: 210.0,
            saturation: 45.0,
            lightness: 10.0,
            colorize: true,
            ranges: HueRange::defaults(),
        },
        Adjustment::Vibrance {
            vibrance: -70.0,
            saturation: -20.0,
        },
        Adjustment::Vibrance {
            vibrance: 100.0,
            saturation: 0.0,
        },
        Adjustment::BlackWhite {
            weights: [120.0, -20.0, 40.0, 60.0, 200.0, 80.0],
            tint: Some([0.85, 0.7, 0.45]),
        },
        Adjustment::PhotoFilter {
            color: [0.1, 0.4, 0.95],
            density: 0.8,
            preserve_luminosity: false,
        },
        Adjustment::ChannelMixer {
            matrix: [[0.3, 0.59, 0.11, 0.05], [0.0; 4], [0.0; 4]],
            monochrome: true,
        },
        Adjustment::SelectiveColor {
            relative: false,
            adjustments: std::array::from_fn(|i| {
                let v = i as f32 * 9.0 - 36.0;
                [v, -v, v / 2.0, -v / 3.0]
            }),
        },
        Adjustment::GradientMap {
            stops: vec![
                (0.2, [0.9, 0.1, 0.1]),
                (0.5, [0.1, 0.8, 0.2]),
                (0.8, [0.2, 0.2, 0.9]),
            ],
            reverse: true,
            dither: true,
        },
        Adjustment::ColorLookup {
            name: "trilinear".into(),
            lut: lut(5),
            size: 5,
            tetrahedral: false,
            dither: true,
        },
        Adjustment::ColorLookup {
            name: "tetrahedral".into(),
            lut: lut(4),
            size: 4,
            tetrahedral: true,
            dither: false,
        },
    ]
}

#[test]
fn gpu_colour_adjustments_match_the_cpu_reference() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping adjustment parity test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let cpu = crate::tiny_skia_backend::TinySkiaBackend::headless();
    let config = FrameConfig::new(SIZE, SIZE, 0, 30.0);
    let mut failures = Vec::new();
    let converted = converted_space_adjustments().into_iter().map(|(_, a)| a);
    for adjustment in adjustments()
        .into_iter()
        .chain(adjustment_variants())
        .chain(converted)
    {
        let name = format!("{adjustment:?}");
        let name = &name[..name.len().min(90)];
        let mut scene = filtered(SceneFilter::Adjustment(Box::new(adjustment)));
        if let Some(SceneNode::Layer { children, .. }) = scene.nodes.first_mut() {
            *children = colour_tiles();
        }
        let expected = cpu.render_frame(&scene, &config).unwrap();
        match gpu.render_frame(&scene, &config) {
            Ok(actual) => {
                let max = actual
                    .as_raw()
                    .iter()
                    .zip(expected.as_raw())
                    .map(|(a, b)| a.abs_diff(*b))
                    .max()
                    .unwrap_or(0);
                if max > 1 {
                    failures.push(format!("{name}: differs by {max}"));
                }
            }
            Err(error) => failures.push(format!("{name}: {error}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `Levels` and `Curves` of CMYK and Lab documents.
fn converted_space_adjustments() -> Vec<(&'static str, Adjustment)> {
    let levels = |gamma, out_black| LevelsChannel {
        gamma,
        out_black,
        ..LevelsChannel::default()
    };
    let curve = |from: f32, middle: f32, to: f32| {
        [(0.0, from), (0.5, middle), (1.0, to)]
            .map(|(input, output)| CurvePoint { input, output })
            .to_vec()
    };
    let cmyk_levels = |master, per_channel, black| Adjustment::Levels {
        master,
        per_channel,
        space: ToneSpace::Cmyk,
        black,
    };
    let curves = |space, per_channel, black| Adjustment::Curves {
        master: Vec::new(),
        per_channel,
        space,
        black,
        pencil: false,
    };
    vec![
        (
            "Levels (CMYK)",
            cmyk_levels(levels(1.4, 0.0), Default::default(), Default::default()),
        ),
        (
            "Levels (CMYK) inks",
            cmyk_levels(
                LevelsChannel::default(),
                [levels(0.6, 0.2), levels(1.0, 0.0), levels(1.8, 0.0)],
                levels(1.0, 0.3),
            ),
        ),
        (
            "Curves (CMYK)",
            curves(
                ToneSpace::Cmyk,
                [curve(0.0, 0.8, 1.0), Vec::new(), curve(0.1, 0.3, 0.9)],
                curve(0.0, 0.3, 1.0),
            ),
        ),
        (
            "Curves (Lab)",
            curves(
                ToneSpace::Lab,
                [curve(0.2, 0.6, 1.0), Vec::new(), Vec::new()],
                Vec::new(),
            ),
        ),
        (
            "Curves (Lab) colour axes",
            curves(
                ToneSpace::Lab,
                [Vec::new(), curve(0.1, 0.65, 0.9), curve(0.0, 0.35, 1.0)],
                Vec::new(),
            ),
        ),
        (
            "Levels (Lab)",
            Adjustment::Levels {
                master: LevelsChannel::default(),
                per_channel: [levels(1.6, 0.0), levels(0.8, 0.1), levels(1.0, 0.0)],
                space: ToneSpace::Lab,
                black: LevelsChannel::default(),
            },
        ),
    ]
}

/// The GPU reads the same CMYK profile as the CPU reference: the one active on
/// the rendering thread, not always the built-in one.
#[test]
fn gpu_cmyk_adjustments_follow_the_active_profile() {
    use rust_motion_cms::synth::{cmyk_profile, CmykParams};
    use rust_motion_color::convert::{with_cmyk_space, CmykSpace};
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping CMYK profile test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let cpu = crate::tiny_skia_backend::TinySkiaBackend::headless();
    let config = FrameConfig::new(SIZE, SIZE, 0, 30.0);
    let bytes = cmyk_profile(&CmykParams {
        description: "Test Uncoated".into(),
        tvi: [0.26, 0.26, 0.26, 0.3],
        grid_a2b: 5,
        grid_b2a: 9,
        ..Default::default()
    })
    .to_bytes();
    let space = CmykSpace::for_profile(Some(&bytes)).expect("a CMYK profile");
    let (_, adjustment) = converted_space_adjustments().swap_remove(2);
    let mut scene = filtered(SceneFilter::Adjustment(Box::new(adjustment)));
    if let Some(SceneNode::Layer { children, .. }) = scene.nodes.first_mut() {
        *children = colour_tiles();
    }
    let built_in = cpu.render_frame(&scene, &config).unwrap();
    let (expected, actual) = with_cmyk_space(Some(&space), || {
        (
            cpu.render_frame(&scene, &config).unwrap(),
            gpu.render_frame(&scene, &config).unwrap(),
        )
    });
    let max_difference = |a: &image::RgbaImage, b: &image::RgbaImage| {
        a.as_raw()
            .iter()
            .zip(b.as_raw())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0)
    };
    assert!(
        max_difference(&expected, &built_in) > 8,
        "the test profile must change the result"
    );
    assert!(max_difference(&actual, &expected) <= 1);
}

fn scene_filters() -> Vec<(&'static str, SceneFilter)> {
    use crate::motion_blur::TemporalFilterKernel;
    use crate::vfx::{
        DisplacementChannel, DisplacementWrap, FractalNoiseType, FractalType, GlowBlendMode,
    };
    vec![
        ("blur", SceneFilter::Blur { sigma: 3.0 }),
        ("brightness", SceneFilter::Brightness { amount: 1.3 }),
        ("grayscale", SceneFilter::Grayscale { amount: 0.8 }),
        ("opacity", SceneFilter::Opacity { amount: 0.5 }),
        (
            "chromatic_aberration",
            SceneFilter::ChromaticAberration {
                offset_x: 3.0,
                offset_y: 1.0,
                angle_rad: 0.4,
            },
        ),
        (
            "vignette",
            SceneFilter::Vignette {
                offset: 0.3,
                darkness: 0.8,
                roundness: 0.5,
            },
        ),
        ("contrast", SceneFilter::Contrast { factor: 1.4 }),
        ("saturation", SceneFilter::Saturation { factor: 1.6 }),
        ("hue_rotate", SceneFilter::HueRotate { degrees: 70.0 }),
        ("invert", SceneFilter::Invert { amount: 0.9 }),
        (
            "tint",
            SceneFilter::Tint {
                color: [200, 80, 20, 255],
                amount: 0.6,
            },
        ),
        (
            "duotone",
            SceneFilter::Duotone {
                primary: [250, 220, 90, 255],
                secondary: [20, 10, 80, 255],
            },
        ),
        (
            "color_grading",
            SceneFilter::ColorGrading {
                contrast: 1.2,
                saturation: 1.3,
                gamma: 1.4,
                tint: Some([255, 180, 120, 100]),
            },
        ),
        (
            "color_key",
            SceneFilter::ColorKey {
                key_color: [30, 220, 90, 255],
                similarity: 0.3,
                smoothness: 0.2,
                spill_suppression: 0.5,
            },
        ),
        (
            "camera_motion_blur",
            SceneFilter::CameraMotionBlur {
                shutter_angle: 180.0,
                samples: 8,
                shutter_phase: -90.0,
                angle_deg: Some(20.0),
                kernel: TemporalFilterKernel::Triangle,
            },
        ),
        (
            "directional_motion_blur",
            SceneFilter::DirectionalMotionBlur {
                angle_deg: 30.0,
                length: 9.0,
                samples: 8,
                kernel: TemporalFilterKernel::Gaussian,
            },
        ),
        (
            "optical_glow",
            SceneFilter::OpticalGlow {
                threshold: 0.5,
                radius: 8.0,
                intensity: 1.0,
                anamorphic_ratio: 1.0,
                tint: None,
                blend_mode: GlowBlendMode::Screen,
            },
        ),
        (
            "displacement_map",
            SceneFilter::DisplacementMap {
                channel_x: DisplacementChannel::Red,
                channel_y: DisplacementChannel::Green,
                max_horizontal: 6.0,
                max_vertical: 6.0,
                wrap_mode: DisplacementWrap::Clamp,
                map_source: Some(vec![128; 4 * 4 * 4]),
                map_width: 4,
                map_height: 4,
            },
        ),
        (
            "fractal_noise",
            SceneFilter::FractalNoise {
                noise_type: FractalNoiseType::Perlin,
                fractal_type: FractalType::Basic,
                contrast: 1.0,
                brightness: 0.0,
                complexity: 3,
                scale_x: 32.0,
                scale_y: 32.0,
                evolution: 0.0,
                seed: 1,
                blend_mode: crate::scene::BlendMode::Normal,
                opacity: 0.5,
            },
        ),
        (
            "curves",
            SceneFilter::Curves {
                master: vec![[0.0, 0.1], [0.5, 0.7], [1.0, 1.0]],
                red: Vec::new(),
                green: Vec::new(),
                blue: Vec::new(),
            },
        ),
        (
            "levels",
            SceneFilter::Levels {
                in_black: 0.1,
                in_white: 0.9,
                gamma: 1.3,
                out_black: 0.05,
                out_white: 0.95,
            },
        ),
        (
            "vibrance",
            SceneFilter::Vibrance {
                vibrance: 40.0,
                saturation: 10.0,
            },
        ),
        (
            "color_balance",
            SceneFilter::ColorBalance {
                shadows: [20.0, 0.0, -10.0],
                midtones: [0.0, 15.0, 0.0],
                highlights: [-10.0, 0.0, 20.0],
                preserve_luminosity: true,
            },
        ),
        ("box_blur", SceneFilter::BoxBlur { radius: 3.0 }),
        (
            "radial_blur",
            SceneFilter::RadialBlur {
                amount: 20.0,
                spin: true,
                center_x: 0.5,
                center_y: 0.5,
            },
        ),
        (
            "surface_blur",
            SceneFilter::SurfaceBlur {
                radius: 4.0,
                threshold: 30.0,
            },
        ),
        (
            "surface_blur_wide",
            SceneFilter::SurfaceBlur {
                radius: 40.0,
                threshold: 30.0,
            },
        ),
        (
            "unsharp_mask",
            SceneFilter::UnsharpMask {
                amount: 150.0,
                radius: 2.0,
                threshold: 2.0,
            },
        ),
        (
            "smart_sharpen",
            SceneFilter::SmartSharpen {
                amount: 100.0,
                radius: 1.0,
                reduce_noise: 20.0,
            },
        ),
        ("high_pass", SceneFilter::HighPass { radius: 3.0 }),
        ("twirl", SceneFilter::Twirl { angle: 90.0 }),
        ("spherize", SceneFilter::Spherize { amount: 50.0 }),
        ("pinch", SceneFilter::Pinch { amount: 50.0 }),
        (
            "ripple",
            SceneFilter::Ripple {
                amount: 100.0,
                size: 10.0,
            },
        ),
        (
            "lut3d",
            SceneFilter::Lut3D {
                cube_content:
                    "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n".into(),
                amount: 0.8,
                tetrahedral: false,
            },
        ),
        (
            "lens_correction",
            SceneFilter::LensCorrection {
                distortion: [0.05, 0.0, 0.0, 0.0],
                vignette: [0.2, 0.0, 0.0],
                tca: [1.0, 1.0],
                center: [0.5, 0.5],
            },
        ),
        (
            "film_emulation",
            SceneFilter::FilmEmulation {
                grain_amount: 0.2,
                grain_size: 1.5,
                grain_roughness: 0.5,
                grain_seed: 7,
                halation_intensity: 0.4,
                halation_threshold: 0.6,
                halation_radius: 6.0,
                halation_color: [255, 80, 30, 255],
            },
        ),
        (
            "matte",
            SceneFilter::Matte {
                threshold: 0.5,
                temporal_smooth: 0.0,
            },
        ),
        (
            "inpaint",
            SceneFilter::Inpaint {
                hole_rect: [20.0, 20.0, 8.0, 8.0],
                patch_radius: 3,
            },
        ),
        (
            "temporal_denoise",
            SceneFilter::TemporalDenoise {
                strength: 0.5,
                motion_threshold: 0.1,
            },
        ),
    ]
}

/// Settings that reach the modes the sample photo filters leave out.
fn photo_filter_variants() -> Vec<FilterParams> {
    let offset = |undefined| FilterParams::Offset {
        horizontal: -9,
        vertical: 70,
        undefined,
    };
    let spherize = |amount, mode| FilterParams::Spherize { amount, mode };
    let wave = |wave_type, undefined| FilterParams::Wave {
        generators: 5,
        wavelength_min: 9.0,
        wavelength_max: 30.0,
        amplitude_min: 2.0,
        amplitude_max: 9.0,
        wave_type,
        undefined,
        seed: 11,
    };
    let mut variants = vec![
        offset(UndefinedAreas::Repeat),
        offset(UndefinedAreas::Transparent),
        // Wraps a negative row on a height that is not a power of two.
        offset(UndefinedAreas::Wrap),
        spherize(80.0, SpherizeMode::Normal),
        spherize(-45.0, SpherizeMode::VerticalOnly),
        FilterParams::Pinch { amount: -70.0 },
        FilterParams::Ripple {
            amount: -300.0,
            size: RippleSize::Large,
        },
        wave(WaveType::Sine, UndefinedAreas::Transparent),
        wave(WaveType::Square, UndefinedAreas::Wrap),
        FilterParams::DeInterlace {
            eliminate_even: true,
            interpolate: false,
        },
        FilterParams::DeInterlace {
            eliminate_even: false,
            interpolate: true,
        },
        FilterParams::HsbHsl {
            input: HsbModel::Hsb,
            output: HsbModel::Rgb,
        },
        FilterParams::HsbHsl {
            input: HsbModel::Hsl,
            output: HsbModel::Hsb,
        },
        FilterParams::Custom {
            kernel: (0..25).map(|i| (i % 7) as f32 - 2.0).collect(),
            scale: 11.0,
            offset: -20.0,
        },
        FilterParams::Shear {
            points: vec![[0.9, -0.6], [0.1, 0.2], [0.4, 0.9], [0.4, 0.1], [0.7, 0.0]],
            undefined: UndefinedAreas::Wrap,
        },
        FilterParams::ZigZag {
            amount: -80.0,
            ridges: 6.0,
            style: ZigZagStyle::OutFromCenter,
        },
        FilterParams::ZigZag {
            amount: 100.0,
            ridges: 3.0,
            style: ZigZagStyle::AroundCenter,
        },
    ];
    let noise = |distribution, monochromatic, seed| FilterParams::AddNoise {
        amount: 60.0,
        distribution,
        monochromatic,
        seed,
    };
    variants.extend([
        noise(Distribution::Uniform, true, u32::MAX),
        noise(Distribution::Gaussian, false, 0x9abc_def1),
        FilterParams::TraceContour {
            level: 77.5,
            upper: false,
        },
        FilterParams::Pointillize {
            cell_size: 11.0,
            seed: u32::MAX - 5,
            background: [0.5, 0.25, 0.75, 0.0],
        },
    ]);
    for kind in [
        MezzotintType::FineDots,
        MezzotintType::MediumDots,
        MezzotintType::CoarseDots,
        MezzotintType::ShortLines,
        MezzotintType::LongLines,
        MezzotintType::ShortStrokes,
        MezzotintType::MediumStrokes,
        MezzotintType::LongStrokes,
    ] {
        variants.push(FilterParams::Mezzotint { kind, seed: 77 });
    }
    // Both kernel forms, and a reach wider than the canvas.
    for radius in [0.0, 1.5, 4.0, 4.4, 9.0, 100.0] {
        variants.push(FilterParams::GaussianBlur { radius });
        variants.push(FilterParams::BoxBlur { radius });
    }
    for (angle, distance) in [(0.0, 0.2), (-57.0, 24.0), (90.0, 150.0)] {
        variants.push(FilterParams::MotionBlur { angle, distance });
    }
    for cell_size in [1.0, 7.4, 23.0, 1000.0] {
        variants.push(FilterParams::Mosaic { cell_size });
    }
    for preserve in [Preserve::Squareness, Preserve::Roundness] {
        for radius in [0.0, 6.7, 17.0, 100.0] {
            variants.push(FilterParams::Minimum { radius, preserve });
            variants.push(FilterParams::Maximum { radius, preserve });
        }
    }
    for radius in [0.0, 2.5, 20.0] {
        variants.push(FilterParams::HighPass { radius });
    }
    for (amount, radius, threshold) in [(150.0, 3.0, 0.0), (500.0, 1.2, 12.0), (80.0, 40.0, 3.0)] {
        variants.push(FilterParams::UnsharpMask {
            amount,
            radius,
            threshold,
        });
    }
    variants.push(FilterParams::SmartSharpen {
        amount: 220.0,
        radius: 2.0,
        reduce_noise: 40.0,
    });
    for (radius, threshold) in [(0.0, 30.0), (1.0, 4.0), (9.0, 60.0), (30.0, 255.0)] {
        variants.push(FilterParams::SurfaceBlur { radius, threshold });
    }
    for radius in [0.0, 1.0, 7.0, 30.0] {
        variants.push(FilterParams::Median { radius });
    }
    for (radius, threshold) in [(3.0, 10.0), (5.0, 0.0), (4.0, 64.0)] {
        variants.push(FilterParams::DustAndScratches { radius, threshold });
    }
    for mode in [DiffuseMode::DarkenOnly, DiffuseMode::LightenOnly] {
        variants.push(FilterParams::Diffuse {
            mode,
            seed: u32::MAX,
        });
    }
    // Every fill; whole, fractional and one-pixel tiles.
    for (count, max_offset, fill) in [
        (1, 40.0, TileFill::Background),
        (5, 99.0, TileFill::Foreground),
        (7, 30.0, TileFill::Inverse),
        (40, 0.0, TileFill::Unaltered),
        (99, 60.0, TileFill::Background),
    ] {
        variants.push(FilterParams::Tiles {
            count,
            max_offset,
            fill,
            foreground: [0.2, 0.9, 0.4, 1.0],
            background: [0.7, 0.1, 0.3, 0.5],
            seed: u32::MAX - 2,
        });
    }
    // Sparse and dense windows, and thresholds that differences hit exactly.
    for (radius, threshold, quality) in [
        (0.5, 100.0, BlurQuality::Medium),
        (4.0, 17.0, BlurQuality::High),
        (30.0, 51.0, BlurQuality::Low),
        (100.0, 85.0, BlurQuality::Medium),
        (9.0, 0.0, BlurQuality::High),
    ] {
        for mode in [
            SmartBlurMode::Normal,
            SmartBlurMode::EdgeOnly,
            SmartBlurMode::OverlayEdge,
        ] {
            variants.push(FilterParams::SmartBlur {
                radius,
                threshold,
                quality,
                mode,
            });
        }
    }
    // Every sample limit, no sweep, and a centre outside the canvas.
    for (amount, quality, center_x, center_y) in [
        (0.0, RadialQuality::Good, 0.5, 0.5),
        (100.0, RadialQuality::Draft, 0.0, 1.0),
        (7.0, RadialQuality::Good, 1.4, -0.2),
        (100.0, RadialQuality::Best, 0.25, 0.75),
    ] {
        for method in [RadialMethod::Spin, RadialMethod::Zoom] {
            variants.push(FilterParams::RadialBlur {
                amount,
                method,
                quality,
                center_x,
                center_y,
            });
        }
    }
    for (variance, strength, seed) in [(1.0, 1.0, 0), (64.0, 64.0, u32::MAX), (23.5, 7.0, 91)] {
        variants.push(FilterParams::Fibers {
            variance,
            strength,
            seed,
            foreground: [0.9, 0.2, 0.1, 1.0],
            background: [0.1, 0.4, 0.8, 1.0],
        });
    }
    // Every lens, centred, off centre and outside the canvas.
    for lens in [
        LensType::Zoom,
        LensType::Prime35,
        LensType::Prime105,
        LensType::MoviePrime,
    ] {
        for (brightness, center_x, center_y) in
            [(300.0, 0.5, 0.5), (140.0, 0.21, 0.8), (100.0, 1.3, -0.1)]
        {
            variants.push(FilterParams::LensFlare {
                brightness,
                center_x,
                center_y,
                lens,
            });
        }
    }
    let lit =
        |lights: Vec<Light>, gloss, texture, height, white_is_high| FilterParams::LightingEffects {
            lights,
            gloss,
            metallic: -40.0,
            exposure: 25.0,
            ambience: 30.0,
            texture,
            height,
            white_is_high,
        };
    let light = |kind, color, intensity| Light {
        kind,
        x: 0.2,
        y: 0.3,
        z: 0.4,
        target_x: 0.7,
        target_y: 0.6,
        angle: 135.0,
        elevation: 35.0,
        color,
        intensity,
        cone: 40.0,
        hotspot: 60.0,
        radius: 0.9,
    };
    let rig = vec![
        light(LightKind::Spot, [1.0, 0.8, 0.6], 70.0),
        light(LightKind::Point, [0.3, 0.5, 1.0], 55.0),
        light(LightKind::Infinite, [0.6, 1.0, 0.4], -30.0),
    ];
    // Every bump source, with no, flat and strong relief.
    for (gloss, texture, height, white_is_high) in [
        (0.0, TextureChannel::None, 50.0, true),
        (100.0, TextureChannel::Red, 100.0, true),
        (-100.0, TextureChannel::Green, 40.0, false),
        (40.0, TextureChannel::Blue, 100.0, false),
        (60.0, TextureChannel::Alpha, 80.0, true),
        (20.0, TextureChannel::Luminance, 0.0, true),
        (75.0, TextureChannel::Luminance, 90.0, true),
    ] {
        variants.push(lit(rig.clone(), gloss, texture, height, white_is_high));
    }
    variants.push(lit(Vec::new(), 0.0, TextureChannel::None, 0.0, true));
    // A varying map, stretched and tiled, with one and with four channels.
    let gradient = |ch: usize, width: i32, height: i32| {
        std::sync::Arc::new(Image {
            rect: rust_motion_geom::Rect::new(0, 0, width, height),
            ch,
            data: (0..width as usize * height as usize * ch)
                .map(|i| (i * 37 % 101) as f32 / 100.0)
                .collect(),
        })
    };
    for (stretch, undefined, map) in [
        (true, UndefinedAreas::Repeat, Some(gradient(4, 7, 5))),
        (
            false,
            UndefinedAreas::Transparent,
            Some(gradient(4, 13, 11)),
        ),
        (false, UndefinedAreas::Wrap, Some(gradient(1, 40, 3))),
        (true, UndefinedAreas::Transparent, Some(gradient(2, 1, 1))),
        (true, UndefinedAreas::Wrap, None),
    ] {
        variants.push(FilterParams::Displace {
            horizontal: 12.0,
            vertical: -7.5,
            stretch,
            undefined,
            map,
        });
    }
    let pin = |x, y, radius_x, radius_y, angle, blur_angle| SpinPin {
        x,
        y,
        radius_x,
        radius_y,
        angle,
        blur_angle,
    };
    // Overlapping ellipses (the first wins), turned ones and every arc length.
    for pins in [
        vec![
            pin(0.4, 0.5, 0.4, 0.2, 30.0, 40.0),
            pin(0.6, 0.5, 0.5, 0.5, 0.0, 360.0),
        ],
        vec![pin(0.5, 0.5, 2.0, 1.5, -70.0, 0.0)],
        vec![pin(1.1, -0.1, 0.9, 1.2, 200.0, 150.0)],
        Vec::new(),
    ] {
        variants.push(FilterParams::SpinBlur { pins });
    }
    let path = |points: &[[f32; 2]], speed, taper| BlurPath {
        points: points.to_vec(),
        speed,
        taper,
    };
    for paths in [
        vec![path(&[[0.0, 0.5], [1.0, 0.5]], 30.0, 0.0)],
        vec![
            path(&[[0.1, 0.1], [0.5, 0.9], [0.9, 0.2]], 200.0, 100.0),
            path(&[[0.8, 0.8], [0.2, 0.7]], -12.0, 40.0),
        ],
        vec![path(&[[0.5, 0.5]], 20.0, 0.0)],
        vec![path(&[[0.5, 0.5], [0.5, 0.5]], 20.0, 0.0)],
        Vec::new(),
    ] {
        variants.push(FilterParams::PathBlur { paths });
    }
    for method in [WindMethod::Wind, WindMethod::Blast, WindMethod::Stagger] {
        for from_right in [false, true] {
            variants.push(FilterParams::Wind {
                method,
                from_right,
                seed: 0x8000_0005,
            });
        }
    }
    for (max_radius, angles) in [
        (1.0, [45.0; 4]),
        (4.0, [0.0, 45.0, 90.0, 135.0]),
        (9.5, [15.0, 75.0, 30.0, 0.0]),
        (0.0, [-30.0, 200.0, 45.0, 45.0]),
    ] {
        variants.push(FilterParams::ColorHalftone { max_radius, angles });
    }
    for shape in [
        BlurShape::Circle,
        BlurShape::Ring,
        BlurShape::Square,
        BlurShape::Diamond,
        BlurShape::Triangle,
        BlurShape::Hexagon,
        BlurShape::Star,
        BlurShape::Heart,
        BlurShape::Cross,
    ] {
        for radius in [0.3, 1.0, 5.5, 80.0] {
            variants.push(FilterParams::ShapeBlur { radius, shape });
        }
    }
    let iris = |x, y, roundness, feather, angle, blur| rust_motion_algo::IrisPin {
        x,
        y,
        radius_x: 0.4,
        radius_y: 0.25,
        angle,
        roundness,
        feather,
        blur,
    };
    for pins in [
        Vec::new(),
        vec![iris(0.5, 0.5, 0.0, 0.0, 0.0, 0.2)],
        vec![iris(0.3, 0.6, 50.0, 0.5, 30.0, 9.0)],
        vec![
            iris(0.2, 0.2, 100.0, 0.9, -75.0, 25.0),
            iris(0.8, 0.7, 0.0, 0.25, 90.0, 25.0),
        ],
    ] {
        variants.push(FilterParams::IrisBlur { pins });
    }
    let field = |x, y, blur| rust_motion_algo::FieldPin { x, y, blur };
    for pins in [
        Vec::new(),
        vec![field(0.5, 0.5, 4.0)],
        vec![field(0.1, 0.2, 0.0), field(0.9, 0.8, 18.0)],
        vec![
            field(0.0, 0.0, 30.0),
            field(1.0, 0.0, 1.0),
            field(0.4, 1.2, 7.0),
        ],
    ] {
        variants.push(FilterParams::FieldBlur { pins });
    }
    for (blur, angle, focus, transition) in [
        (0.2, 0.0, 0.0, 0.1),
        (3.0, 30.0, 0.05, 0.2),
        (20.0, 90.0, 0.0, 0.0),
        (60.0, -60.0, 0.2, 0.5),
    ] {
        variants.push(FilterParams::TiltShift {
            blur,
            center_x: 0.4,
            center_y: 0.6,
            angle,
            focus,
            transition,
        });
    }
    for (angle, elevation, intensity, ambient, warmth, softness) in [
        (45.0, 40.0, 0.0, 55.0, 0.0, 25.0),
        (180.0, 10.0, 90.0, 12.0, 80.0, 1.0),
        (-90.0, 75.0, 100.0, 0.0, -80.0, 100.0),
        (0.0, 0.0, 60.0, 100.0, 10.0, 60.0),
    ] {
        variants.push(FilterParams::Relight {
            angle,
            elevation,
            intensity,
            ambient,
            warmth,
            softness,
        });
    }
    for (strength, preserve_details, reduce_color_noise, sharpen_details, jpeg) in [
        (0.0, 60.0, 0.0, 0.0, false),
        (0.0, 60.0, 0.0, 0.0, true),
        (10.0, 0.0, 0.0, 0.0, false),
        (2.0, 100.0, 100.0, 0.0, false),
        (0.0, 50.0, 70.0, 100.0, true),
    ] {
        variants.push(FilterParams::ReduceNoise {
            strength,
            preserve_details,
            reduce_color_noise,
            sharpen_details,
            remove_jpeg_artifact: jpeg,
        });
    }
    for (cell_size, seed) in [
        (0.0, 0),
        (2.0, 7),
        (5.3, 0x8000_0001),
        (17.0, 3),
        (90.0, 11),
    ] {
        variants.push(FilterParams::Crystallize { cell_size, seed });
    }
    for kind in [ExtrudeType::Blocks, ExtrudeType::Pyramids] {
        for (size, depth, level_based, solid_front, mask_incomplete) in [
            (2.0, 30.0, false, false, false),
            (7.0, 255.0, true, false, true),
            (16.0, 60.0, false, true, false),
            (255.0, 1.0, true, false, false),
        ] {
            variants.push(FilterParams::Extrude {
                kind,
                size,
                depth,
                level_based,
                solid_front,
                mask_incomplete,
                seed: 5,
            });
        }
    }
    for (radius, blades, curvature, depth, invert_depth, brightness, noise) in [
        (0.0, 6, 0.0, DepthSource::None, false, 0.0, 0.0),
        (1.5, 3, 0.0, DepthSource::Transparency, false, 100.0, 100.0),
        (9.0, 5, 100.0, DepthSource::Transparency, true, 40.0, 0.0),
        (37.0, 8, 50.0, DepthSource::LayerMask, false, 100.0, 30.0),
    ] {
        for (distribution, monochromatic) in [
            (Distribution::Uniform, false),
            (Distribution::Gaussian, true),
        ] {
            variants.push(FilterParams::LensBlur {
                radius,
                blades,
                curvature,
                rotation: 25.0,
                depth,
                focal_distance: 140.0,
                invert_depth,
                brightness,
                threshold: 120.0,
                noise,
                distribution,
                monochromatic,
                seed: 3,
                depth_map: None,
            });
        }
    }
    for (stylization, cleanliness, scale, bristle_detail, lighting, angle, shine) in [
        (0.1, 0.0, 0.1, 0.0, false, 0.0, 0.0),
        (10.0, 10.0, 10.0, 10.0, true, 135.0, 10.0),
        (6.7, 1.0, 2.0, 7.0, true, 20.0, 5.0),
    ] {
        variants.push(FilterParams::OilPaint {
            stylization,
            cleanliness,
            scale,
            bristle_detail,
            lighting,
            angle,
            shine,
        });
    }
    variants
}

/// A few tiles with transparency around and between them, away from most edges.
fn islands() -> Vec<SceneNode> {
    colour_tiles()
        .into_iter()
        .enumerate()
        .filter(|(i, _)| {
            let (x, y) = (i % 16, i / 16);
            (3..9).contains(&x) && (2..7).contains(&y) && (x != 6 || y != 4) || (x, y) == (14, 11)
        })
        .map(|(_, node)| node)
        .collect()
}

/// Every photo filter that has a GPU kernel, on flat tiles with mixed alphas.
#[test]
fn gpu_photo_filters_match_the_cpu_reference() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping photo filter parity test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let cpu = crate::tiny_skia_backend::TinySkiaBackend::headless();
    // Not square, so swapped axes cannot pass, and neither side a power of
    // two, where an unsigned remainder of a negative coordinate is also right.
    let config = FrameConfig::new(SIZE - 3, SIZE - 14, 0, 30.0);
    let mut failures = Vec::new();
    let cases = photo_filters().into_iter().chain(photo_filter_variants());
    for (params, content) in cases.flat_map(|p| [(p.clone(), colour_tiles()), (p, islands())]) {
        let name = format!("{params:?}");
        let name = &name[..name.len().min(90)];
        let mut scene = filtered(SceneFilter::PhotoFilter(Box::new(params)));
        if let Some(SceneNode::Layer { children, .. }) = scene.nodes.first_mut() {
            *children = content;
        }
        let Ok(actual) = gpu.render_frame(&scene, &config) else {
            continue;
        };
        let expected = cpu.render_frame(&scene, &config).unwrap();
        let differences: Vec<u8> = actual
            .as_raw()
            .iter()
            .zip(expected.as_raw())
            .map(|(a, b)| a.abs_diff(*b))
            .collect();
        let max = differences.iter().copied().max().unwrap_or(0);
        if max > 1 {
            let off = differences.iter().filter(|d| **d > 1).count();
            failures.push(format!("{name}: differs by {max} in {off} bytes"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A Surface Blur filter of the scene wider than the small kernel reaches.
#[test]
fn gpu_wide_surface_blur_matches_the_cpu() {
    assert_full_canvas_filter_parity(
        [(17.0, 30.0), (40.0, 0.0), (100.0, 120.0)]
            .map(|(radius, threshold)| SceneFilter::SurfaceBlur { radius, threshold })
            .to_vec(),
    );
}

/// The matte keys out the mean colour of the border of the canvas, and the
/// temporal denoiser of the scene leaves a single frame as it is.
#[test]
fn gpu_matte_and_temporal_denoise_match_the_cpu() {
    let mut filters = [0.0, 0.2, 0.5, 1.0]
        .map(|threshold| SceneFilter::Matte {
            threshold,
            temporal_smooth: 0.5,
        })
        .to_vec();
    filters.push(SceneFilter::TemporalDenoise {
        strength: 0.5,
        motion_threshold: 0.1,
    });
    assert_full_canvas_filter_parity(filters);
}

/// Windows that hold five pixels of one colour and four of another vary as
/// much as windows that hold them the other way round, so Facet's choice rests
/// on how each variance rounds.
#[test]
fn gpu_facet_breaks_variance_ties_like_the_cpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping Facet parity test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let cpu = crate::tiny_skia_backend::TinySkiaBackend::headless();
    let config = FrameConfig::new(SIZE, SIZE - 14, 0, 30.0);
    let colours = [
        [Color::rgb(200, 40, 90), Color::rgb(30, 170, 220)],
        [Color::rgb(250, 250, 250), Color::rgb(3, 3, 3)],
        [Color::rgb(91, 90, 17), Color::rgb(17, 90, 91)],
    ];
    for [first, second] in colours {
        let mut seed = 0x9e37_79b9_u32;
        let pixels = (0..SIZE * SIZE)
            .map(|i| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                SceneNode::Rect {
                    x: (i % SIZE) as f32,
                    y: (i / SIZE) as f32,
                    w: 1.0,
                    h: 1.0,
                    fill: if seed & 0x100 == 0 { first } else { second },
                    stroke: None,
                    stroke_width: 0.0,
                    corner_radius: 0.0,
                }
            })
            .collect();
        let mut scene = filtered(SceneFilter::PhotoFilter(Box::new(FilterParams::Facet)));
        if let Some(SceneNode::Layer { children, .. }) = scene.nodes.first_mut() {
            *children = pixels;
        }
        let actual = gpu.render_frame(&scene, &config).unwrap();
        let expected = cpu.render_frame(&scene, &config).unwrap();
        let off = actual
            .as_raw()
            .iter()
            .zip(expected.as_raw())
            .filter(|(a, b)| a.abs_diff(**b) > 1)
            .count();
        assert_eq!(off, 0, "{first:?}/{second:?}: {off} bytes differ");
    }
}

/// Compares a photo filter over content that covers the whole canvas.
fn assert_full_canvas_parity(params: Vec<FilterParams>) {
    assert_full_canvas_filter_parity(
        params
            .into_iter()
            .map(|params| SceneFilter::PhotoFilter(Box::new(params)))
            .collect(),
    );
}

/// Compares a filter over content that covers the whole canvas, where
/// the filters that work in cells read up to and beyond its edges.
fn assert_full_canvas_filter_parity(filters: Vec<SceneFilter>) {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping full canvas parity test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let cpu = crate::tiny_skia_backend::TinySkiaBackend::headless();
    let config = FrameConfig::new(163, 107, 0, 30.0);
    for filter in filters {
        let label = format!("{filter:?}");
        let mut scene = filtered(filter);
        if let Some(SceneNode::Layer { children, .. }) = scene.nodes.first_mut() {
            // The tiles stretched over the whole canvas.
            *children = colour_tiles()
                .into_iter()
                .map(|node| match node {
                    SceneNode::Rect {
                        x, y, w, h, fill, ..
                    } => SceneNode::Rect {
                        x: x * 3.0,
                        y: y * 2.0,
                        w: w * 3.0,
                        h: h * 2.0,
                        fill,
                        stroke: None,
                        stroke_width: 0.0,
                        corner_radius: 0.0,
                    },
                    other => other,
                })
                .collect();
        }
        let actual = gpu.render_frame(&scene, &config).unwrap();
        let expected = cpu.render_frame(&scene, &config).unwrap();
        let off = actual
            .as_raw()
            .iter()
            .zip(expected.as_raw())
            .filter(|(a, b)| a.abs_diff(**b) > 1)
            .count();
        assert_eq!(off, 0, "{label}: {off} bytes differ");
    }
}

/// Lens Blur repeats the edges of the canvas, and its widest iris spans more
/// of it than the content of the other tests covers.
#[test]
fn gpu_fractal_noise_filter_matches_the_cpu() {
    use crate::scene::BlendMode;
    use crate::vfx::{FractalNoiseType, FractalType};
    let noise = |noise_type, fractal_type, blend_mode, opacity| SceneFilter::FractalNoise {
        noise_type,
        fractal_type,
        contrast: 1.3,
        brightness: -0.05,
        complexity: 4,
        scale_x: 23.0,
        scale_y: 41.0,
        evolution: 0.7,
        seed: 9,
        blend_mode,
        opacity,
    };
    assert_full_canvas_filter_parity(vec![
        noise(
            FractalNoiseType::Perlin,
            FractalType::Basic,
            BlendMode::Normal,
            1.0,
        ),
        noise(
            FractalNoiseType::Simplex,
            FractalType::Turbulent,
            BlendMode::Multiply,
            0.6,
        ),
        noise(
            FractalNoiseType::Cellular,
            FractalType::Stringy,
            BlendMode::Screen,
            0.8,
        ),
        noise(
            FractalNoiseType::Perlin,
            FractalType::Turbulent,
            BlendMode::Overlay,
            1.4,
        ),
        noise(
            FractalNoiseType::Simplex,
            FractalType::Basic,
            BlendMode::SoftLight,
            0.5,
        ),
        noise(
            FractalNoiseType::Perlin,
            FractalType::Basic,
            BlendMode::Color,
            0.75,
        ),
    ]);
}

/// The CPU reference runs these scene filters as photo filters, so the GPU must
/// too, at every radius.
#[test]
fn gpu_scene_blurs_and_sharpens_match_the_cpu() {
    let mut filters = vec![
        SceneFilter::SurfaceBlur {
            radius: 9.0,
            threshold: 40.0,
        },
        SceneFilter::SurfaceBlur {
            radius: 0.0,
            threshold: 40.0,
        },
    ];
    for radius in [0.4, 3.0, 24.0, 40.0] {
        filters.push(SceneFilter::UnsharpMask {
            amount: 150.0,
            radius,
            threshold: 3.0,
        });
        filters.push(SceneFilter::HighPass { radius });
        filters.push(SceneFilter::SmartSharpen {
            amount: 180.0,
            radius,
            reduce_noise: 20.0,
        });
    }
    assert_full_canvas_filter_parity(filters);
}

#[test]
fn gpu_lens_blur_matches_the_cpu_up_to_the_edges() {
    assert_full_canvas_parity(
        [
            (12.0, DepthSource::None),
            (100.0, DepthSource::Transparency),
        ]
        .map(|(radius, depth)| FilterParams::LensBlur {
            radius,
            blades: 6,
            curvature: 10.0,
            rotation: 0.0,
            depth,
            focal_distance: 255.0,
            invert_depth: false,
            brightness: 100.0,
            threshold: 180.0,
            noise: 0.0,
            distribution: Distribution::Uniform,
            monochromatic: false,
            seed: 0,
            depth_map: None,
        })
        .to_vec(),
    );
}

/// Oil Paint's strokes follow edges beyond the canvas, where its edge repeats.
#[test]
fn gpu_oil_paint_matches_the_cpu_up_to_the_edges() {
    assert_full_canvas_parity(
        [(10.0, 0.0, 10.0), (4.0, 3.0, 1.0)]
            .map(|(stylization, cleanliness, scale)| FilterParams::OilPaint {
                stylization,
                cleanliness,
                scale,
                bristle_detail: 8.0,
                lighting: true,
                angle: 45.0,
                shine: 6.0,
            })
            .to_vec(),
    );
}

/// A Crystallize cell whose point is off the canvas takes the mean of its
/// pixels, which only shows where the content reaches the edges.
#[test]
fn gpu_crystallize_averages_cells_whose_point_is_off_the_canvas() {
    assert_full_canvas_parity(
        [(9.0, 1), (23.0, 5), (64.5, 2), (80.0, 9), (400.0, 4)]
            .map(|(cell_size, seed)| FilterParams::Crystallize { cell_size, seed })
            .to_vec(),
    );
}

/// Blocks hide each other and lean over the edges of the canvas, where the
/// cells are cut short.
#[test]
fn gpu_extrude_matches_the_cpu_up_to_the_edges() {
    let block = |size, depth, level_based, mask_incomplete| FilterParams::Extrude {
        kind: ExtrudeType::Blocks,
        size,
        depth,
        level_based,
        solid_front: false,
        mask_incomplete,
        seed: 11,
    };
    assert_full_canvas_parity(vec![
        block(2.0, 255.0, false, false),
        block(9.0, 255.0, true, false),
        block(23.0, 200.0, false, true),
        block(64.0, 255.0, false, false),
    ]);
}

/// Relight's blur and the distance between its height samples grow with the
/// canvas, and it samples the lighting beyond the edges of it.
#[test]
fn gpu_relight_matches_the_cpu_on_a_large_canvas() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping Relight parity test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let cpu = crate::tiny_skia_backend::TinySkiaBackend::headless();
    let config = FrameConfig::new(640, 360, 0, 30.0);
    for softness in [25.0, 100.0] {
        let mut scene = filtered(SceneFilter::PhotoFilter(Box::new(FilterParams::Relight {
            angle: 135.0,
            elevation: 30.0,
            intensity: 90.0,
            ambient: 20.0,
            warmth: 30.0,
            softness,
        })));
        if let Some(SceneNode::Layer { children, .. }) = scene.nodes.first_mut() {
            // Tiles against two edges of the canvas and clear of the others.
            *children = colour_tiles()
                .into_iter()
                .map(|node| match node {
                    SceneNode::Rect {
                        x, y, w, h, fill, ..
                    } => SceneNode::Rect {
                        x: x * 7.0,
                        y: y * 5.0,
                        w: w * 7.0,
                        h: h * 5.0,
                        fill,
                        stroke: None,
                        stroke_width: 0.0,
                        corner_radius: 0.0,
                    },
                    other => other,
                })
                .collect();
        }
        let actual = gpu.render_frame(&scene, &config).unwrap();
        let expected = cpu.render_frame(&scene, &config).unwrap();
        let off = actual
            .as_raw()
            .iter()
            .zip(expected.as_raw())
            .filter(|(a, b)| a.abs_diff(**b) > 1)
            .count();
        assert_eq!(off, 0, "softness {softness}: {off} bytes differ");
    }
}

#[test]
fn scene_filters_that_still_use_the_cpu() {
    let cases = scene_filters()
        .into_iter()
        .map(|(name, filter)| (name.to_string(), filtered(filter)))
        .collect();
    assert_cpu_list(cases, &["inpaint"]);
}

#[test]
fn every_adjustment_runs_on_the_gpu() {
    let named = |name: String, adjustment: Adjustment| {
        (
            name,
            filtered(SceneFilter::Adjustment(Box::new(adjustment))),
        )
    };
    let cases = adjustments()
        .into_iter()
        .map(|adjustment| named(adjustment.label().to_string(), adjustment))
        .chain(
            converted_space_adjustments()
                .into_iter()
                .map(|(name, adjustment)| named(name.to_string(), adjustment)),
        )
        .collect();
    assert_cpu_list(cases, &[]);
}

#[test]
fn every_photo_filter_runs_on_the_gpu() {
    let cases = photo_filters()
        .into_iter()
        .map(|params| {
            (
                params.label().to_string(),
                filtered(SceneFilter::PhotoFilter(Box::new(params))),
            )
        })
        .collect();
    assert_cpu_list(cases, &[]);
}

// Sample parameters, as in the filter tests of `rust-motion-algo`.

const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
const BLACK: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

fn map_image(v: [f32; 4]) -> std::sync::Arc<Image> {
    let r = rust_motion_geom::Rect::new(0, 0, 8, 8);
    std::sync::Arc::new(Image {
        rect: r,
        ch: 4,
        data: (0..64).flat_map(|_| v).collect(),
    })
}

fn photo_filters() -> Vec<FilterParams> {
    let mut filters = photo_filters_first();
    filters.extend(photo_filters_second());
    filters
}

fn photo_filters_first() -> Vec<FilterParams> {
    vec![
        FilterParams::GaussianBlur { radius: 2.5 },
        FilterParams::GaussianBlur { radius: 9.0 },
        FilterParams::BoxBlur { radius: 2.0 },
        FilterParams::BoxBlur { radius: 6.0 },
        FilterParams::MotionBlur {
            angle: 30.0,
            distance: 7.0,
        },
        FilterParams::RadialBlur {
            amount: 20.0,
            method: RadialMethod::Spin,
            quality: RadialQuality::Good,
            center_x: 0.5,
            center_y: 0.5,
        },
        FilterParams::RadialBlur {
            amount: 30.0,
            method: RadialMethod::Zoom,
            quality: RadialQuality::Good,
            center_x: 0.3,
            center_y: 0.6,
        },
        FilterParams::SurfaceBlur {
            radius: 3.0,
            threshold: 20.0,
        },
        FilterParams::UnsharpMask {
            amount: 150.0,
            radius: 1.5,
            threshold: 2.0,
        },
        FilterParams::SmartSharpen {
            amount: 100.0,
            radius: 1.0,
            reduce_noise: 20.0,
        },
        FilterParams::HighPass { radius: 3.0 },
        FilterParams::AddNoise {
            amount: 25.0,
            distribution: Distribution::Gaussian,
            monochromatic: false,
            seed: 3,
        },
        FilterParams::Median { radius: 2.0 },
        FilterParams::DustAndScratches {
            radius: 2.0,
            threshold: 10.0,
        },
        FilterParams::Minimum {
            radius: 1.0,
            preserve: Preserve::Squareness,
        },
        FilterParams::Maximum {
            radius: 2.0,
            preserve: Preserve::Squareness,
        },
        FilterParams::Minimum {
            radius: 2.5,
            preserve: Preserve::Roundness,
        },
        FilterParams::Maximum {
            radius: 3.0,
            preserve: Preserve::Roundness,
        },
        FilterParams::Offset {
            horizontal: 7,
            vertical: -3,
            undefined: UndefinedAreas::Wrap,
        },
        FilterParams::Mosaic { cell_size: 6.0 },
        FilterParams::Emboss {
            angle: 135.0,
            height: 2.0,
            amount: 100.0,
        },
        FilterParams::FindEdges,
        FilterParams::Solarize,
        FilterParams::Invert,
        FilterParams::Desaturate,
        FilterParams::Twirl { angle: 90.0 },
        FilterParams::Pinch { amount: 50.0 },
        FilterParams::Spherize {
            amount: -60.0,
            mode: SpherizeMode::HorizontalOnly,
        },
        FilterParams::Wave {
            generators: 3,
            wavelength_min: 5.0,
            wavelength_max: 20.0,
            amplitude_min: 1.0,
            amplitude_max: 4.0,
            wave_type: WaveType::Triangle,
            undefined: UndefinedAreas::Repeat,
            seed: 9,
        },
        FilterParams::Ripple {
            amount: 200.0,
            size: RippleSize::Small,
        },
        FilterParams::PolarCoordinates {
            mode: PolarMode::RectangularToPolar,
        },
        FilterParams::PolarCoordinates {
            mode: PolarMode::PolarToRectangular,
        },
    ]
}

fn photo_filters_second() -> Vec<FilterParams> {
    vec![
        FilterParams::ColorHalftone {
            max_radius: 4.0,
            angles: [108.0, 162.0, 90.0, 45.0],
        },
        FilterParams::Crystallize {
            cell_size: 6.0,
            seed: 1,
        },
        FilterParams::Facet,
        FilterParams::Fragment,
        FilterParams::Mezzotint {
            kind: MezzotintType::MediumLines,
            seed: 2,
        },
        FilterParams::Mezzotint {
            kind: MezzotintType::GrainyDots,
            seed: 2,
        },
        FilterParams::Pointillize {
            cell_size: 5.0,
            seed: 3,
            background: WHITE,
        },
        FilterParams::Diffuse {
            mode: DiffuseMode::Normal,
            seed: 4,
        },
        FilterParams::Diffuse {
            mode: DiffuseMode::Anisotropic,
            seed: 4,
        },
        FilterParams::Extrude {
            kind: ExtrudeType::Blocks,
            size: 6.0,
            depth: 20.0,
            level_based: false,
            solid_front: false,
            mask_incomplete: false,
            seed: 5,
        },
        FilterParams::Extrude {
            kind: ExtrudeType::Pyramids,
            size: 6.0,
            depth: 30.0,
            level_based: true,
            solid_front: false,
            mask_incomplete: true,
            seed: 5,
        },
        FilterParams::OilPaint {
            stylization: 3.0,
            cleanliness: 4.0,
            scale: 1.0,
            bristle_detail: 5.0,
            lighting: true,
            angle: -60.0,
            shine: 2.0,
        },
        FilterParams::Tiles {
            count: 4,
            max_offset: 20.0,
            fill: TileFill::Background,
            foreground: BLACK,
            background: WHITE,
            seed: 6,
        },
        FilterParams::TraceContour {
            level: 128.0,
            upper: true,
        },
        FilterParams::Wind {
            method: WindMethod::Blast,
            from_right: false,
            seed: 7,
        },
        FilterParams::Wind {
            method: WindMethod::Stagger,
            from_right: true,
            seed: 7,
        },
        FilterParams::Displace {
            horizontal: 10.0,
            vertical: 10.0,
            stretch: true,
            undefined: UndefinedAreas::Wrap,
            map: Some(map_image([0.8, 0.3, 0.5, 1.0])),
        },
        FilterParams::Shear {
            points: vec![[0.0, 0.0], [0.5, 0.3], [1.0, 0.0]],
            undefined: UndefinedAreas::Repeat,
        },
        FilterParams::ZigZag {
            amount: 50.0,
            ridges: 4.0,
            style: ZigZagStyle::PondRipples,
        },
        FilterParams::Fibers {
            variance: 16.0,
            strength: 4.0,
            seed: 8,
            foreground: BLACK,
            background: WHITE,
        },
        FilterParams::LensFlare {
            brightness: 100.0,
            center_x: 0.3,
            center_y: 0.3,
            lens: LensType::Zoom,
        },
        FilterParams::LightingEffects {
            lights: vec![Light::default()],
            gloss: 0.0,
            metallic: 0.0,
            exposure: 0.0,
            ambience: 10.0,
            texture: TextureChannel::Luminance,
            height: 50.0,
            white_is_high: true,
        },
        FilterParams::Relight {
            angle: 45.0,
            elevation: 40.0,
            intensity: 40.0,
            ambient: 55.0,
            warmth: 0.0,
            softness: 25.0,
        },
        FilterParams::ReduceNoise {
            strength: 6.0,
            preserve_details: 60.0,
            reduce_color_noise: 45.0,
            sharpen_details: 25.0,
            remove_jpeg_artifact: true,
        },
        FilterParams::SmartBlur {
            radius: 3.0,
            threshold: 40.0,
            quality: BlurQuality::High,
            mode: SmartBlurMode::Normal,
        },
        FilterParams::SmartBlur {
            radius: 3.0,
            threshold: 25.0,
            quality: BlurQuality::Low,
            mode: SmartBlurMode::OverlayEdge,
        },
        FilterParams::LensBlur {
            radius: 4.0,
            blades: 6,
            curvature: 20.0,
            rotation: 10.0,
            depth: DepthSource::None,
            focal_distance: 0.0,
            invert_depth: false,
            brightness: 30.0,
            threshold: 200.0,
            noise: 5.0,
            distribution: Distribution::Uniform,
            monochromatic: false,
            seed: 9,
            depth_map: None,
        },
        FilterParams::ShapeBlur {
            radius: 3.0,
            shape: BlurShape::Star,
        },
        FilterParams::TiltShift {
            blur: 6.0,
            center_x: 0.5,
            center_y: 0.5,
            angle: 0.0,
            focus: 0.1,
            transition: 0.2,
        },
        FilterParams::IrisBlur {
            pins: vec![IrisPin {
                blur: 6.0,
                ..IrisPin::default()
            }],
        },
        FilterParams::FieldBlur {
            pins: vec![
                FieldPin {
                    x: 0.2,
                    y: 0.2,
                    blur: 0.0,
                },
                FieldPin {
                    x: 0.8,
                    y: 0.8,
                    blur: 6.0,
                },
            ],
        },
        FilterParams::SpinBlur {
            pins: vec![SpinPin {
                blur_angle: 30.0,
                ..SpinPin::default()
            }],
        },
        FilterParams::PathBlur {
            paths: vec![BlurPath {
                points: vec![[0.1, 0.2], [0.9, 0.8]],
                speed: 8.0,
                taper: 30.0,
            }],
        },
        FilterParams::Custom {
            kernel: vec![
                0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -1.0, 0.0, 0.0, 0.0, -1.0, 5.0, -1.0, 0.0, 0.0,
                0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
            ],
            scale: 1.0,
            offset: 0.0,
        },
        FilterParams::HsbHsl {
            input: HsbModel::Rgb,
            output: HsbModel::Hsl,
        },
        FilterParams::ColorToAlpha {
            color: WHITE,
            transparency_threshold: 0.0,
            opacity_threshold: 1.0,
        },
        FilterParams::ColorToAlpha {
            color: [0.5, 0.25, 0.75, 1.0],
            transparency_threshold: 0.1,
            opacity_threshold: 0.9,
        },
        FilterParams::DeInterlace {
            eliminate_even: false,
            interpolate: true,
        },
        FilterParams::NtscColors,
    ]
}

/// A rectangle on whole pixels, which both renderers fill exactly.
fn pane(x: i32, y: i32, w: i32, h: i32, alpha: u8) -> SceneNode {
    SceneNode::Rect {
        x: x as f32,
        y: y as f32,
        w: w as f32,
        h: h as f32,
        fill: Color::rgba(30, 220, 90, alpha),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    }
}

/// `node` nested in layers, groups, masks and mattes in each of the ways the
/// GPU draws, over or beside `backdrop`.
fn nestings(
    node: &SceneNode,
    backdrop: &dyn Fn() -> SceneNode,
    turn: bool,
) -> Vec<(&'static str, Vec<SceneNode>)> {
    use crate::scene::*;
    let layer = |opacity: f32,
                 blend_mode: BlendMode,
                 clip: Option<ClipRegion>,
                 mask: Option<Vec<SceneNode>>,
                 mask_mode: MaskMode,
                 filters: Vec<SceneFilter>,
                 shadow: Option<SceneShadow>,
                 children: Vec<SceneNode>| SceneNode::Layer {
        opacity,
        blend_mode,
        clip,
        mask,
        mask_mode,
        filters,
        shadow,
        children,
    };
    let plain = |children| {
        layer(
            1.0,
            BlendMode::Normal,
            None,
            None,
            MaskMode::Alpha,
            vec![],
            None,
            children,
        )
    };
    let group = |sx: f32, rot: f32, opacity: f32, children| SceneNode::Group {
        transform: Transform2D {
            tx: 6.0,
            ty: 3.0,
            scale_x: sx,
            scale_y: sx,
            rotate_deg: rot,
        },
        opacity,
        children,
    };
    let clip_rect = ClipRegion::Rect {
        x: 5.0,
        y: 5.0,
        w: 40.0,
        h: 40.0,
        corner_radius: 4.0,
    };
    let six = || {
        (0..6)
            .map(|i| pane(i * 6, 4, 9, 30, 200))
            .collect::<Vec<_>>()
    };
    let shadow = SceneShadow {
        offset_x: 3.0,
        offset_y: 3.0,
        blur_sigma: 2.0,
        color: Color::rgba(0, 0, 0, 180),
    };
    let blur = SceneFilter::Blur { sigma: 2.0 };
    let gray = SceneFilter::Grayscale { amount: 1.0 };
    let normal = BlendMode::Normal;
    let alpha = MaskMode::Alpha;
    let n = || vec![node.clone()];
    let wrapped: Vec<(&str, Vec<SceneNode>)> = vec![
        ("top", n()),
        ("group", vec![group(1.0, 0.0, 1.0, n())]),
        (
            "group-turned",
            vec![group(
                if turn { 1.3 } else { 1.0 },
                if turn { 20.0 } else { 0.0 },
                0.7,
                n(),
            )],
        ),
        (
            "null",
            vec![SceneNode::NullObject {
                id: None,
                transform: Default::default(),
                opacity: 0.8,
                children: n(),
            }],
        ),
        ("layer", vec![plain(n())]),
        (
            "layer-half",
            vec![layer(0.5, normal, None, None, alpha, vec![], None, n())],
        ),
        (
            "layer-multiply",
            vec![
                backdrop(),
                layer(
                    1.0,
                    BlendMode::Multiply,
                    None,
                    None,
                    alpha,
                    vec![],
                    None,
                    n(),
                ),
            ],
        ),
        (
            "layer-luminosity",
            vec![
                backdrop(),
                layer(
                    1.0,
                    BlendMode::Luminosity,
                    None,
                    None,
                    alpha,
                    vec![],
                    None,
                    n(),
                ),
            ],
        ),
        (
            "layer-dissolve",
            vec![
                backdrop(),
                layer(
                    0.7,
                    BlendMode::Dissolve,
                    None,
                    None,
                    alpha,
                    vec![],
                    None,
                    n(),
                ),
            ],
        ),
        (
            "layer-passthrough",
            vec![
                backdrop(),
                layer(
                    0.7,
                    BlendMode::PassThrough,
                    None,
                    None,
                    alpha,
                    vec![],
                    None,
                    n(),
                ),
            ],
        ),
        (
            "layer-blur",
            vec![layer(
                1.0,
                normal,
                None,
                None,
                alpha,
                vec![blur.clone()],
                None,
                n(),
            )],
        ),
        (
            "layer-gray",
            vec![layer(
                1.0,
                normal,
                None,
                None,
                alpha,
                vec![gray.clone()],
                None,
                n(),
            )],
        ),
        (
            "layer-shadow",
            vec![layer(
                1.0,
                normal,
                None,
                None,
                alpha,
                vec![],
                Some(shadow.clone()),
                n(),
            )],
        ),
        (
            "layer-clip",
            vec![layer(
                1.0,
                normal,
                Some(clip_rect.clone()),
                None,
                alpha,
                vec![],
                None,
                n(),
            )],
        ),
        (
            "layer-mask",
            vec![layer(
                1.0,
                normal,
                None,
                Some(vec![pane(12, 6, 30, 40, 255)]),
                alpha,
                vec![],
                None,
                n(),
            )],
        ),
        (
            "layer-mask6",
            vec![layer(
                1.0,
                normal,
                None,
                Some(six()),
                MaskMode::LuminanceInverted,
                vec![],
                None,
                n(),
            )],
        ),
        (
            "as-mask",
            vec![layer(
                1.0,
                normal,
                None,
                Some(n()),
                alpha,
                vec![],
                None,
                vec![pane(12, 6, 30, 40, 255)],
            )],
        ),
        (
            "as-mask-blur",
            vec![layer(
                1.0,
                normal,
                None,
                Some(n()),
                alpha,
                vec![blur.clone()],
                None,
                vec![pane(12, 6, 30, 40, 255)],
            )],
        ),
        (
            // The group's opacity reaches the composite of the layer inside.
            "faded-group-of-blur",
            vec![group(
                1.0,
                0.0,
                0.6,
                vec![layer(
                    1.0,
                    normal,
                    None,
                    None,
                    alpha,
                    vec![blur.clone()],
                    None,
                    n(),
                )],
            )],
        ),
        (
            "nested-in-blur",
            vec![layer(
                1.0,
                normal,
                None,
                None,
                alpha,
                vec![blur.clone()],
                None,
                vec![
                    backdrop(),
                    layer(
                        0.6,
                        BlendMode::Screen,
                        None,
                        None,
                        alpha,
                        vec![gray.clone()],
                        None,
                        n(),
                    ),
                ],
            )],
        ),
        (
            "matte-target",
            vec![SceneNode::TrackMatte {
                target: Box::new(node.clone()),
                matte: Box::new(pane(12, 6, 30, 40, 255)),
                mode: TrackMatteMode::Alpha,
            }],
        ),
        (
            "matte-matte",
            vec![SceneNode::TrackMatte {
                target: Box::new(pane(12, 6, 30, 40, 255)),
                matte: Box::new(node.clone()),
                mode: TrackMatteMode::Luma,
            }],
        ),
        (
            "group-of-layer",
            vec![group(1.0, 0.0, 0.8, vec![plain(n())])],
        ),
        (
            "turned-group-of-blur",
            vec![group(
                1.2,
                15.0,
                1.0,
                vec![layer(
                    1.0,
                    normal,
                    None,
                    None,
                    alpha,
                    vec![blur.clone()],
                    None,
                    n(),
                )],
            )],
        ),
    ];
    wrapped
}

#[test]
fn every_nesting_of_layers_runs_on_the_gpu() {
    use crate::scene::*;
    let dir = std::env::temp_dir().join("rust-motion-coverage");
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("nesting.png");
    image::RgbaImage::from_pixel(8, 8, image::Rgba([200, 40, 90, 200]))
        .save(&png)
        .unwrap();
    let rect = |x: f32, radius: f32| SceneNode::Rect {
        x,
        y: 8.0,
        w: 30.0,
        h: 30.0,
        fill: Color::rgba(30, 220, 90, 200),
        stroke: Some(Color::rgb(255, 0, 0)),
        stroke_width: 2.0,
        corner_radius: radius,
    };
    let stops = || {
        vec![
            GradientStop {
                position: 0.0,
                color: Color::rgb(240, 30, 40),
            },
            GradientStop {
                position: 1.0,
                color: Color::rgb(20, 200, 230),
            },
        ]
    };
    let stroke = rust_motion_paint::Stroke {
        brush: rust_motion_paint::BrushSettings::default(),
        points: vec![
            rust_motion_paint::StrokePoint::new(8.0, 30.0, 0.5),
            rust_motion_paint::StrokePoint::new(50.0, 34.0, 1.0),
        ],
    };
    let vector = || {
        let path = rust_motion_doc::Path::new(vec![rust_motion_doc::Subpath::polygon(&[
            (16.0, 16.0),
            (48.0, 16.0),
            (30.0, 48.0),
        ])]);
        SceneNode::VectorShape {
            path,
            fill: Some(Color::rgb(230, 90, 60)),
            stroke_color: None,
            stroke_width: 0.0,
            opacity: 1.0,
        }
    };
    let nodes: Vec<(&str, SceneNode)> = vec![
        ("rect", rect(4.0, 6.0)),
        (
            "circle",
            SceneNode::Circle {
                cx: 30.0,
                cy: 30.0,
                r: 18.0,
                fill: Color::rgb(10, 20, 230),
                stroke: None,
                stroke_width: 0.0,
            },
        ),
        (
            "path",
            SceneNode::Path {
                d: "M 8 8 C 40 0 60 30 30 56 Z".into(),
                fill: Some(Color::rgb(200, 200, 10)),
                stroke: Some(Color::rgb(0, 0, 0)),
                stroke_width: 2.0,
                opacity: 0.8,
            },
        ),
        (
            "text",
            SceneNode::Text {
                x: 6.0,
                y: 30.0,
                content: "Ag".into(),
                font_size: 24.0,
                color: Color::rgb(0, 0, 0),
                font_weight: 400,
                font_sources: Vec::new(),
            },
        ),
        (
            "emoji",
            SceneNode::Emoji {
                emoji: "A".into(),
                x: 8.0,
                y: 8.0,
                size: 32.0,
                opacity: 1.0,
            },
        ),
        (
            "linear",
            SceneNode::LinearGradient {
                x: 4.0,
                y: 4.0,
                w: 50.0,
                h: 40.0,
                angle_deg: 30.0,
                stops: stops(),
            },
        ),
        (
            "radial",
            SceneNode::RadialGradient {
                cx: 30.0,
                cy: 30.0,
                r: 25.0,
                stops: stops(),
            },
        ),
        (
            "image",
            SceneNode::Image {
                src: png.to_string_lossy().into_owned(),
                x: 8.0,
                y: 8.0,
                w: 40.0,
                h: 30.0,
                fit: ImageFit::Fill,
                opacity: 0.9,
            },
        ),
        (
            "noise",
            SceneNode::FractalNoise {
                x: 4.0,
                y: 4.0,
                w: 40.0,
                h: 40.0,
                noise_type: Default::default(),
                fractal_type: Default::default(),
                contrast: 1.0,
                brightness: 0.0,
                complexity: 2,
                scale_x: 20.0,
                scale_y: 20.0,
                evolution: 0.0,
                seed: 1,
                opacity: 0.8,
            },
        ),
        (
            "stroke",
            SceneNode::AnimatedStroke {
                stroke,
                progress: 0.8,
                color: None,
                opacity: 0.9,
            },
        ),
        ("vector", vector()),
        ("inverted", {
            let mut node = vector();
            if let SceneNode::VectorShape { path, .. } = &mut node {
                path.inverted = true;
            }
            node
        }),
    ];
    let mut cases: Vec<_> = nodes
        .iter()
        .flat_map(|(name, node)| {
            nestings(node, &|| rect(20.0, 0.0), true)
                .into_iter()
                .map(move |(nesting, nodes)| (format!("{name}/{nesting}"), Scene { nodes }))
        })
        .collect();
    // One raster pass holds one path mask and one path clip.
    let path_masked = |d: &str, clip: bool| SceneNode::Layer {
        opacity: 1.0,
        blend_mode: BlendMode::Normal,
        clip: clip.then(|| ClipRegion::Path { d: d.into() }),
        mask: (!clip).then(|| {
            vec![SceneNode::Path {
                d: d.into(),
                fill: Some(Color::WHITE),
                stroke: None,
                stroke_width: 0.0,
                opacity: 1.0,
            }]
        }),
        mask_mode: MaskMode::Alpha,
        filters: vec![],
        shadow: None,
        children: vec![pane(4, 4, 40, 40, 255)],
    };
    for (name, clip) in [("two-path-masks", false), ("two-path-clips", true)] {
        let nodes = vec![
            path_masked("M 0 0 L 30 0 L 0 30 Z", clip),
            path_masked("M 50 50 L 20 50 L 50 20 Z", clip),
        ];
        cases.push((name.to_string(), Scene { nodes }));
    }
    assert_cpu_list(cases, &[]);
}

/// Layers, groups and mattes nested in each other composite on the GPU as on
/// the CPU. The content lies on whole pixels, so only the compositing differs.
#[test]
fn gpu_nested_layers_match_the_cpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping nested layer parity test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let cpu = crate::tiny_skia_backend::TinySkiaBackend::headless();
    let config = FrameConfig::new(SIZE, SIZE, 0, 30.0);
    let mut failures = Vec::new();
    let node = pane(6, 10, 34, 28, 180);
    for (nesting, nodes) in nestings(&node, &|| pane(20, 8, 30, 30, 230), false) {
        let scene = Scene { nodes };
        let expected = cpu.render_frame(&scene, &config).unwrap();
        let actual = gpu.render_frame(&scene, &config).unwrap();
        let max = actual
            .as_raw()
            .iter()
            .zip(expected.as_raw())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        if max > 2 {
            failures.push(format!("{nesting}: differs by {max}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A layer effect applies to the layer as a whole, so children that overlap
/// must not be faded, blended or masked one at a time.
#[test]
fn gpu_overlapping_children_match_the_cpu() {
    use crate::scene::*;
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping overlapping children parity test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let cpu = crate::tiny_skia_backend::TinySkiaBackend::headless();
    let config = FrameConfig::new(SIZE, SIZE, 0, 30.0);

    let layer = |opacity: f32,
                 blend_mode: BlendMode,
                 clip: Option<ClipRegion>,
                 mask: Option<Vec<SceneNode>>| SceneNode::Layer {
        opacity,
        blend_mode,
        clip,
        mask,
        mask_mode: MaskMode::Alpha,
        filters: vec![],
        shadow: None,
        children: vec![pane(6, 6, 30, 30, 160), pane(18, 18, 30, 30, 160)],
    };
    let normal = BlendMode::Normal;
    let cases = [
        ("opacity", vec![layer(0.5, normal, None, None)]),
        (
            "multiply",
            vec![
                pane(12, 0, 24, SIZE as i32, 230),
                layer(1.0, BlendMode::Multiply, None, None),
            ],
        ),
        (
            "mask",
            vec![layer(
                1.0,
                normal,
                None,
                Some(vec![pane(0, 0, 40, 40, 128)]),
            )],
        ),
        (
            // A clip edge half way across a pixel, through the overlap.
            "half-pixel-clip",
            vec![layer(
                1.0,
                normal,
                Some(ClipRegion::Rect {
                    x: 24.5,
                    y: 0.0,
                    w: 30.0,
                    h: 64.0,
                    corner_radius: 0.0,
                }),
                None,
            )],
        ),
        (
            // The group's opacity isolates the otherwise plain layer in it.
            "faded-group-of-plain-layer",
            vec![SceneNode::Group {
                transform: Transform2D::default(),
                opacity: 0.5,
                children: vec![layer(1.0, normal, None, None)],
            }],
        ),
        (
            // Noise passes draw their siblings with the group's opacity.
            "faded-group-of-noise-and-plain-layer",
            vec![SceneNode::Group {
                transform: Transform2D::default(),
                opacity: 0.5,
                children: vec![
                    SceneNode::FractalNoise {
                        x: 0.0,
                        y: 0.0,
                        w: 8.0,
                        h: 8.0,
                        noise_type: Default::default(),
                        fractal_type: Default::default(),
                        contrast: 1.0,
                        brightness: 0.0,
                        complexity: 2,
                        scale_x: 20.0,
                        scale_y: 20.0,
                        evolution: 0.0,
                        seed: 1,
                        opacity: 1.0,
                    },
                    layer(1.0, normal, None, None),
                ],
            }],
        ),
        (
            "group-of-faded-layer",
            vec![SceneNode::Group {
                transform: Transform2D::default(),
                opacity: 1.0,
                children: vec![layer(0.5, normal, None, None)],
            }],
        ),
    ];

    let mut failures = Vec::new();
    for (name, nodes) in cases {
        let scene = Scene { nodes };
        let expected = cpu.render_frame(&scene, &config).unwrap();
        let actual = gpu.render_frame(&scene, &config).unwrap();
        let max = actual
            .as_raw()
            .iter()
            .zip(expected.as_raw())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        if max > 2 {
            failures.push(format!("{name}: differs by {max}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_layer_of_one_shape_runs_its_photo_filter_on_the_gpu() {
    let cases = [
        (
            "surface-blur",
            SceneFilter::SurfaceBlur {
                radius: 17.0,
                threshold: 30.0,
            },
        ),
        (
            "pinch",
            SceneFilter::PhotoFilter(Box::new(rust_motion_algo::FilterParams::Pinch {
                amount: 25.0,
            })),
        ),
        ("high-pass", SceneFilter::HighPass { radius: 3.0 }),
    ]
    .into_iter()
    .map(|(name, filter)| {
        let scene = Scene {
            nodes: vec![SceneNode::Layer {
                opacity: 1.0,
                blend_mode: crate::scene::BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: vec![filter],
                shadow: None,
                children: vec![pane(8, 8, 32, 32, 255)],
            }],
        };
        (name.to_string(), scene)
    })
    .collect();
    assert_cpu_list(cases, &[]);
}

#[test]
fn wide_box_blurs_run_on_the_gpu_like_on_the_cpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping wide box blur test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let cpu = crate::tiny_skia_backend::TinySkiaBackend::headless();
    let config = FrameConfig::new(320, 200, 0, 30.0);
    for radius in [129.0, 600.0, 2000.0] {
        // The content touches two edges of the frame, which a box blur repeats.
        let scene = Scene {
            nodes: vec![SceneNode::Layer {
                opacity: 1.0,
                blend_mode: crate::scene::BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: crate::scene::MaskMode::Alpha,
                filters: vec![SceneFilter::BoxBlur { radius }],
                shadow: None,
                children: vec![pane(0, 0, 90, 70, 255), pane(150, 90, 90, 70, 160)],
            }],
        };
        let expected = cpu.render_frame(&scene, &config).unwrap();
        let actual = gpu
            .render_frame(&scene, &config)
            .unwrap_or_else(|error| panic!("radius {radius}: {error}"));
        let max = actual
            .as_raw()
            .iter()
            .zip(expected.as_raw())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        assert!(max <= 2, "radius {radius}: differs by {max}");
    }
}

/// The CPU rasterizes a vector shape's fill and stroke together and fades the
/// result, wherever the shape is nested.
#[test]
fn vector_shapes_match_the_cpu_wherever_they_are_nested() {
    use rust_motion_doc::{FillRule, Knot, Path, PathOp, Subpath};
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping vector shape parity test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let cpu = crate::tiny_skia_backend::TinySkiaBackend::headless();
    let config = FrameConfig::new(SIZE, SIZE, 0, 30.0);

    let shape = |inverted: bool, opacity: f32| SceneNode::VectorShape {
        path: Path {
            subpaths: vec![Subpath {
                closed: true,
                op: PathOp::Combine,
                knots: vec![
                    Knot::corner(16.0, 16.0),
                    Knot::corner(48.0, 16.0),
                    Knot::corner(48.0, 48.0),
                    Knot::corner(16.0, 48.0),
                ],
            }],
            fill_rule: FillRule::NonZero,
            inverted,
        },
        fill: Some(Color::rgb(235, 130, 50)),
        stroke_color: Some(Color::WHITE),
        stroke_width: 8.0,
        opacity,
    };
    let group = |node| SceneNode::Group {
        transform: crate::scene::Transform2D {
            tx: 6.0,
            ty: 3.0,
            ..Default::default()
        },
        opacity: 1.0,
        children: vec![node],
    };
    let mut empty = Path::new(Vec::new());
    empty.inverted = true;
    let cases = [
        ("faded", shape(false, 0.6)),
        ("inverted", shape(true, 1.0)),
        ("inverted-faded", shape(true, 0.6)),
        ("inverted-in-group", group(shape(true, 1.0))),
        (
            "inverted-empty",
            SceneNode::VectorShape {
                path: empty,
                fill: Some(Color::WHITE),
                stroke_color: None,
                stroke_width: 0.0,
                opacity: 1.0,
            },
        ),
    ];

    let mut failures = Vec::new();
    for (name, node) in cases {
        let scene = Scene { nodes: vec![node] };
        let expected = cpu.render_frame(&scene, &config).unwrap();
        match gpu.render_frame(&scene, &config) {
            Err(error) => failures.push(format!("{name}: {error}")),
            Ok(actual) => {
                let max = actual
                    .as_raw()
                    .iter()
                    .zip(expected.as_raw())
                    .map(|(a, b)| a.abs_diff(*b))
                    .max()
                    .unwrap_or(0);
                if max > 2 {
                    failures.push(format!("{name}: differs by {max}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The CPU composites Dissolve and Pass Through layers with the Normal formula,
/// without dithering.
#[test]
fn dissolve_and_pass_through_layers_match_the_cpu() {
    use crate::scene::*;
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping dissolve parity test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let cpu = crate::tiny_skia_backend::TinySkiaBackend::headless();
    let config = FrameConfig::new(SIZE, SIZE, 0, 30.0);

    let layer = |blend_mode, opacity, children| SceneNode::Layer {
        opacity,
        blend_mode,
        clip: None,
        mask: None,
        mask_mode: MaskMode::Alpha,
        filters: vec![],
        shadow: None,
        children,
    };
    let mut failures = Vec::new();
    for mode in [BlendMode::Dissolve, BlendMode::PassThrough] {
        let one = || vec![pane(8, 8, 32, 32, 180)];
        let two = || vec![pane(8, 8, 32, 32, 180), pane(20, 20, 32, 32, 180)];
        let cases = [
            ("one", layer(mode, 1.0, one())),
            ("faded", layer(mode, 0.6, one())),
            ("overlapping", layer(mode, 0.6, two())),
            (
                "in-group",
                SceneNode::Group {
                    transform: Transform2D::default(),
                    opacity: 0.8,
                    children: vec![layer(mode, 1.0, two())],
                },
            ),
        ];
        for (name, node) in cases {
            let scene = Scene {
                nodes: vec![pane(0, 0, 40, 64, 220), node],
            };
            let expected = cpu.render_frame(&scene, &config).unwrap();
            match gpu.render_frame(&scene, &config) {
                Err(error) => failures.push(format!("{mode:?}/{name}: {error}")),
                Ok(actual) => {
                    let max = actual
                        .as_raw()
                        .iter()
                        .zip(expected.as_raw())
                        .map(|(a, b)| a.abs_diff(*b))
                        .max()
                        .unwrap_or(0);
                    if max > 2 {
                        failures.push(format!("{mode:?}/{name}: differs by {max}"));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Spring animations overshoot, so opacity leaves 0..=1. The CPU multiplies
/// the opacities down the tree and clamps where it draws or composites.
#[test]
fn opacity_outside_the_unit_range_matches_the_cpu() {
    use crate::scene::*;
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping opacity range test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let cpu = crate::tiny_skia_backend::TinySkiaBackend::headless();
    let config = FrameConfig::new(SIZE, SIZE, 0, 30.0);

    let layer = |opacity: f32, filters: Vec<SceneFilter>, children| SceneNode::Layer {
        opacity,
        blend_mode: BlendMode::Normal,
        clip: None,
        mask: None,
        mask_mode: MaskMode::Alpha,
        filters,
        shadow: None,
        children,
    };
    let group = |opacity: f32, children| SceneNode::Group {
        transform: Default::default(),
        opacity,
        children,
    };
    let one = || vec![pane(8, 8, 32, 32, 180)];
    let blur = || vec![SceneFilter::Blur { sigma: 2.0 }];
    let emoji = |opacity| SceneNode::Emoji {
        emoji: "😀".into(),
        x: 4.0,
        y: 4.0,
        size: 40.0,
        opacity,
    };
    let square = |opacity| SceneNode::VectorShape {
        path: rust_motion_doc::Path::new(vec![rust_motion_doc::Subpath::polygon(&[
            (8.0, 8.0),
            (40.0, 8.0),
            (40.0, 40.0),
            (8.0, 40.0),
        ])]),
        fill: Some(Color::rgba(230, 90, 60, 180)),
        stroke_color: None,
        stroke_width: 0.0,
        opacity,
    };
    let stroke = |opacity| SceneNode::AnimatedStroke {
        stroke: crate::paint::Stroke {
            brush: crate::paint::BrushSettings {
                size: 10.0,
                color: [0.4, 0.2, 0.1, 1.0],
                ..Default::default()
            },
            points: vec![
                crate::paint::StrokePoint::new(8.0, 24.0, 0.5),
                crate::paint::StrokePoint::new(40.0, 24.0, 1.0),
            ],
        },
        progress: 1.0,
        color: None,
        opacity,
    };
    let noise = |opacity| SceneNode::FractalNoise {
        x: 8.0,
        y: 8.0,
        w: 32.0,
        h: 32.0,
        noise_type: Default::default(),
        fractal_type: Default::default(),
        contrast: 1.0,
        brightness: 0.0,
        complexity: 2,
        scale_x: 20.0,
        scale_y: 20.0,
        evolution: 0.0,
        seed: 1,
        opacity,
    };
    let mut failures = Vec::new();
    for o in [1.1f32, 2.0, -0.5] {
        let cases = [
            ("layer", layer(o, vec![], one())),
            ("layer-blur", layer(o, blur(), one())),
            ("group", group(o, one())),
            ("group-of-layer", group(o, vec![layer(1.0, vec![], one())])),
            ("group-of-blur", group(o, vec![layer(1.0, blur(), one())])),
            (
                "group-of-faded-layer",
                group(o, vec![layer(0.5, vec![], one())]),
            ),
            ("group-of-group", group(o, vec![group(0.5, one())])),
            ("emoji", emoji(o)),
            ("group-of-emoji", group(o, vec![emoji(1.0)])),
            // The content is clamped before the layer fades it.
            ("faded-layer-of-emoji", layer(0.5, vec![], vec![emoji(o)])),
            (
                "faded-layer-of-group",
                layer(0.5, vec![], vec![group(o, vec![emoji(1.0)])]),
            ),
            (
                "group-of-faded-layer-of-emoji",
                group(o, vec![layer(0.5, vec![], vec![emoji(1.0)])]),
            ),
            ("faded-group-of-emoji", group(0.5, vec![emoji(o)])),
            ("vector", square(o)),
            ("group-of-vector", group(o, vec![square(0.5)])),
            ("stroke", stroke(o)),
            ("noise", noise(o)),
            ("group-of-noise", group(o, vec![noise(0.5)])),
            ("faded-layer-of-noise", layer(0.5, vec![], vec![noise(o)])),
            // A group and its content share one clamp.
            ("faded-group-of-noise", group(0.5, vec![noise(o)])),
        ];
        for (name, node) in cases {
            let scene = Scene { nodes: vec![node] };
            let expected = cpu.render_frame(&scene, &config).unwrap();
            match gpu.render_frame(&scene, &config) {
                Err(error) => failures.push(format!("{o}/{name}: {error}")),
                Ok(actual) => {
                    let max = actual
                        .as_raw()
                        .iter()
                        .zip(expected.as_raw())
                        .map(|(a, b)| a.abs_diff(*b))
                        .max()
                        .unwrap_or(0);
                    if max > 2 {
                        failures.push(format!("{o}/{name}: differs by {max}"));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A shader of one colour, and the rectangle the CPU reference can draw in its
/// place: the CPU does not run shader source, so it cannot be the oracle for
/// the shader itself.
fn flat_shader(x: f32, y: f32, w: f32, h: f32, rgba: [u8; 4]) -> (SceneNode, SceneNode) {
    let [r, g, b, a] = rgba.map(|c| f32::from(c) / 255.0);
    let shader = SceneNode::Shader {
        x,
        y,
        w,
        h,
        source: format!("return vec4<f32>({r:?}, {g:?}, {b:?}, {a:?});"),
        time: 0.0,
        params: [0.0; 4],
        opacity: 1.0,
    };
    let rect = SceneNode::Rect {
        x,
        y,
        w,
        h,
        fill: Color::rgba(rgba[0], rgba[1], rgba[2], rgba[3]),
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    };
    (shader, rect)
}

#[test]
fn shaders_run_on_the_gpu_wherever_they_are_nested() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping nested shader test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let cpu = crate::tiny_skia_backend::TinySkiaBackend::headless();
    let config = FrameConfig::new(SIZE, SIZE, 0, 30.0);
    let backdrop = || pane(20, 8, 30, 30, 230);

    let mut failures = Vec::new();
    for rgba in [[230, 90, 60, 255], [40, 90, 230, 128]] {
        let (shader, rect) = flat_shader(6.0, 10.0, 34.0, 28.0, rgba);
        let shaders = nestings(&shader, &backdrop, false);
        let rects = nestings(&rect, &backdrop, false);
        // Between other nodes at the top of the scene.
        let around = |node: &SceneNode| vec![backdrop(), node.clone(), pane(2, 2, 12, 12, 200)];
        let cases = shaders
            .into_iter()
            .zip(rects)
            .chain([(("between", around(&shader)), ("between", around(&rect)))]);
        for ((nesting, shaded), (_, drawn)) in cases {
            let expected = cpu.render_frame(&Scene { nodes: drawn }, &config).unwrap();
            match gpu.render_frame(&Scene { nodes: shaded }, &config) {
                Err(error) => failures.push(format!("{}/{nesting}: {error}", rgba[3])),
                Ok(actual) => {
                    let max = actual
                        .as_raw()
                        .iter()
                        .zip(expected.as_raw())
                        .map(|(a, b)| a.abs_diff(*b))
                        .max()
                        .unwrap_or(0);
                    if max > 2 {
                        failures.push(format!("{}/{nesting}: differs by {max}", rgba[3]));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The shader sees coordinates of its own rectangle, which moves with the
/// group around it.
#[test]
fn a_nested_shader_keeps_its_own_coordinates() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping shader coordinate test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let config = FrameConfig::new(SIZE, SIZE, 0, 30.0);
    let scene = Scene {
        nodes: vec![SceneNode::Group {
            transform: crate::scene::Transform2D::translate(16.0, 8.0),
            opacity: 1.0,
            children: vec![SceneNode::Shader {
                x: 0.0,
                y: 0.0,
                w: 32.0,
                h: 16.0,
                source: "return vec4<f32>(in.uv.x, in.uv.y, 0.0, 1.0);".into(),
                time: 0.0,
                params: [0.0; 4],
                opacity: 1.0,
            }],
        }],
    };
    // A frame handed to the caller as a texture runs shaders too.
    let mut sunk = false;
    gpu.render_frame_gpu(&scene, &config, |_, _, _| sunk = true)
        .unwrap();
    assert!(sunk);
    let image = gpu.render_frame(&scene, &config).unwrap();
    // uv at the centre of the pixel (8, 4) of a 32 x 16 rectangle.
    let pixel = image.get_pixel(24, 12);
    assert!(pixel[0].abs_diff(68) <= 1, "u: {pixel:?}");
    assert!(pixel[1].abs_diff(72) <= 1, "v: {pixel:?}");
    assert_eq!(image.get_pixel(12, 12)[3], 0);
    assert_eq!(image.get_pixel(24, 28)[3], 0);
}

#[test]
fn a_shader_that_does_not_compile_is_an_error() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping invalid shader test");
        return;
    };
    let config = FrameConfig::new(SIZE, SIZE, 0, 30.0);
    let broken = SceneNode::Shader {
        x: 4.0,
        y: 4.0,
        w: 16.0,
        h: 16.0,
        source: "return nothing;".into(),
        time: 0.0,
        params: [0.0; 4],
        opacity: 1.0,
    };
    let grouped = SceneNode::Group {
        transform: Default::default(),
        opacity: 1.0,
        children: vec![broken.clone()],
    };
    for (name, nodes) in [("top", vec![broken]), ("group", vec![grouped])] {
        let result = gpu.render_frame(&Scene { nodes }, &config);
        assert!(result.is_err(), "{name}: rendered a broken shader");
    }
    // The backend stays usable.
    let scene = Scene {
        nodes: vec![pane(0, 0, 8, 8, 255)],
    };
    gpu.render_frame(&scene, &config).unwrap();
}

/// A map with more than 4 MiB of bytes, as a map the size of a video frame has.
#[test]
fn gpu_large_displacement_maps_match_the_cpu() {
    use crate::vfx::{DisplacementChannel, DisplacementWrap};
    let (width, height) = (1280u32, 960u32);
    let map: Vec<u8> = (0..width * height)
        .flat_map(|i| {
            let (x, y) = (i % width, i / width);
            [(x * 255 / width) as u8, (y * 255 / height) as u8, 128, 255]
        })
        .collect();
    assert_full_canvas_filter_parity(vec![SceneFilter::DisplacementMap {
        channel_x: DisplacementChannel::Red,
        channel_y: DisplacementChannel::Green,
        max_horizontal: 24.0,
        max_vertical: 16.0,
        wrap_mode: DisplacementWrap::Wrap,
        map_source: Some(map),
        map_width: width,
        map_height: height,
    }]);
}

/// Text whose bitmap is larger than the atlas starts out: a heading across a
/// 4K frame is wider, and a giant initial is taller.
#[test]
fn text_larger_than_the_atlas_runs_on_the_gpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping coverage test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    // With the fonts the GPU backend loads.
    let cpu = crate::tiny_skia_backend::TinySkiaBackend::new();
    for (content, font_size, width, height) in [
        ("MOTION ".repeat(6), 120.0, 3840, 200),
        ("Q".to_string(), 2400.0, 2200, 2600),
    ] {
        let scene = Scene {
            nodes: vec![SceneNode::Text {
                x: 8.0,
                y: height as f32 * 0.75,
                content,
                font_size,
                color: Color::WHITE,
                font_weight: 400,
                font_sources: Vec::new(),
            }],
        };
        let config = FrameConfig::new(width, height, 0, 30.0);
        let actual = gpu.render_frame(&scene, &config).unwrap();
        let expected = cpu.render_frame(&scene, &config).unwrap();
        let total: u64 = actual
            .as_raw()
            .iter()
            .zip(expected.as_raw())
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum();
        let mean = total as f64 / expected.as_raw().len() as f64;
        assert!(mean < 1.0, "{font_size}px: mean difference {mean}");
        // Glyphs, not the blocks drawn when no font is loaded.
        let inked = expected.pixels().filter(|pixel| pixel.0[3] > 0).count();
        assert!(inked > 0 && inked < (width * height / 2) as usize);
    }
}

/// Gradients with more stops than one instance carries are drawn as runs of
/// stops. Translucent colours show a pixel drawn twice or not at all, and the
/// hard edges sit where one run ends and the next begins.
#[test]
fn gradients_with_many_stops_match_the_cpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping coverage test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let cpu = crate::tiny_skia_backend::TinySkiaBackend::headless();
    let stops = |count: usize, hard_edges: &[usize]| -> Vec<GradientStop> {
        let mut positions: Vec<f32> = (0..count)
            .map(|i| 0.1 + 0.8 * i as f32 / (count - 1) as f32)
            .collect();
        for &edge in hard_edges {
            positions[edge] = positions[edge - 1];
        }
        positions
            .iter()
            .enumerate()
            .map(|(i, &position)| GradientStop {
                position,
                color: Color::rgba(
                    if i % 2 == 0 { 240 } else { 20 },
                    (i * 29 % 256) as u8,
                    if i % 3 == 0 { 220 } else { 40 },
                    160,
                ),
            })
            .collect()
    };
    let config = FrameConfig::new(256, 256, 0, 30.0);
    for count in [16, 17, 31, 32, 64] {
        let hard: Vec<usize> = [15, 31].into_iter().filter(|&edge| edge < count).collect();
        let gradients = [
            SceneNode::LinearGradient {
                x: 8.0,
                y: 8.0,
                w: 240.0,
                h: 240.0,
                angle_deg: 70.0,
                stops: stops(count, &hard),
            },
            SceneNode::RadialGradient {
                cx: 128.0,
                cy: 128.0,
                r: 120.0,
                stops: stops(count, &hard),
            },
        ];
        for gradient in gradients {
            let scene = Scene {
                nodes: vec![gradient],
            };
            let actual = gpu.render_frame(&scene, &config).unwrap();
            let expected = cpu.render_frame(&scene, &config).unwrap();
            let differences = actual
                .as_raw()
                .iter()
                .zip(expected.as_raw())
                .map(|(a, b)| a.abs_diff(*b));
            let total: u64 = differences.clone().map(u64::from).sum();
            let mean = total as f64 / expected.as_raw().len() as f64;
            let far = differences.filter(|&d| d > 24).count();
            assert!(
                mean < 0.5 && far == 0,
                "{count} stops: mean difference {mean}, {far} bytes over 24 levels off"
            );
        }
    }
}

/// Renders `nodes` over a backdrop on both renderers and counts the bytes more
/// than `tolerance` levels apart, or `None` if strict GPU mode refuses them.
fn bytes_apart(gpu: &WgpuBackend, nodes: Vec<SceneNode>, tolerance: u8) -> Option<usize> {
    let cpu = crate::tiny_skia_backend::TinySkiaBackend::new();
    let mut scene = Scene {
        nodes: vec![pane(4, 4, 100, 80, 255)],
    };
    scene.nodes.extend(nodes);
    let config = FrameConfig::new(160, 100, 0, 30.0);
    let expected = cpu.render_frame(&scene, &config).unwrap();
    let actual = gpu.render_frame(&scene, &config).ok()?;
    let apart = actual
        .as_raw()
        .iter()
        .zip(expected.as_raw())
        .filter(|(a, b)| a.abs_diff(**b) > tolerance);
    Some(apart.count())
}

fn label(content: &str) -> SceneNode {
    sized_label(content, 40.0)
}

fn sized_label(content: &str, font_size: f32) -> SceneNode {
    SceneNode::Text {
        x: 8.0,
        y: 60.0,
        content: content.into(),
        font_size,
        color: Color::WHITE,
        font_weight: 400,
        font_sources: Vec::new(),
    }
}

fn white_stops() -> Vec<GradientStop> {
    vec![GradientStop {
        position: 0.0,
        color: Color::WHITE,
    }]
}

/// A white pixel stretched over `w` by `h`.
fn picture(w: f32, h: f32) -> SceneNode {
    SceneNode::Image {
        src: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJ\
              AAAADUlEQVR42mP8/5+hHgAHggJ/PchI7wAAAABJRU5ErkJggg=="
            .into(),
        x: 40.0,
        y: 30.0,
        w,
        h,
        fit: crate::scene::ImageFit::Fill,
        opacity: 1.0,
    }
}

/// A box inside a layer clipped to `w` wide from `x`.
fn clipped(x: f32, w: f32, corner_radius: f32) -> SceneNode {
    SceneNode::Layer {
        opacity: 1.0,
        blend_mode: crate::scene::BlendMode::Normal,
        clip: Some(crate::scene::ClipRegion::Rect {
            x,
            y: 20.0,
            w,
            h: 40.0,
            corner_radius,
        }),
        mask: None,
        mask_mode: crate::scene::MaskMode::Alpha,
        filters: Vec::new(),
        shadow: None,
        children: vec![pane(20, 10, 80, 70, 255)],
    }
}

fn displaced(map: Vec<u8>) -> SceneNode {
    SceneNode::Layer {
        opacity: 1.0,
        blend_mode: crate::scene::BlendMode::Normal,
        clip: None,
        mask: None,
        mask_mode: crate::scene::MaskMode::Alpha,
        filters: vec![SceneFilter::DisplacementMap {
            channel_x: crate::vfx::DisplacementChannel::Red,
            channel_y: crate::vfx::DisplacementChannel::Green,
            max_horizontal: 4.0,
            max_vertical: 4.0,
            wrap_mode: crate::vfx::DisplacementWrap::Clamp,
            map_source: Some(map),
            map_width: 0,
            map_height: 0,
        }],
        shadow: None,
        children: vec![pane(30, 20, 60, 50, 255)],
    }
}

/// Nodes with nothing to draw, which animations pass through: the first frame
/// of a typewriter effect, a path not yet written, a box shrinking past zero.
#[test]
fn empty_and_degenerate_nodes_stay_on_the_gpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping coverage test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let path = |d: &str| SceneNode::Path {
        d: d.into(),
        fill: Some(Color::WHITE),
        stroke: Some(Color::rgb(200, 30, 30)),
        stroke_width: 3.0,
        opacity: 1.0,
    };
    let rect = |w: f32, h: f32| SceneNode::Rect {
        x: 40.0,
        y: 30.0,
        w,
        h,
        fill: Color::WHITE,
        stroke: Some(Color::rgb(200, 30, 30)),
        stroke_width: 4.0,
        corner_radius: 0.0,
    };
    let circle = |r: f32| SceneNode::Circle {
        cx: 60.0,
        cy: 40.0,
        r,
        fill: Color::WHITE,
        stroke: Some(Color::rgb(200, 30, 30)),
        stroke_width: 4.0,
    };
    let cases = [
        ("empty text", label("")),
        ("empty path", path("")),
        ("path of one move", path("M 30 30")),
        ("unreadable path", path("not a path")),
        ("negative width", rect(-20.0, 30.0)),
        ("negative height", rect(20.0, -30.0)),
        ("negative width, no stroke", pane(40, 30, -20, 30, 255)),
        (
            "negative linear gradient",
            SceneNode::LinearGradient {
                x: 40.0,
                y: 30.0,
                w: -20.0,
                h: 30.0,
                angle_deg: 0.0,
                stops: white_stops(),
            },
        ),
        (
            "negative radial gradient",
            SceneNode::RadialGradient {
                cx: 60.0,
                cy: 40.0,
                r: -12.0,
                stops: white_stops(),
            },
        ),
        ("negative image", picture(-20.0, 30.0)),
        ("empty image", picture(0.0, 30.0)),
        ("path of one point", path("M 30 30 L 30 30")),
        ("path of a move and a close", path("M 30 30 Z")),
        ("text of no size", sized_label("grow", 0.0)),
        (
            "emoji of no size",
            SceneNode::Emoji {
                emoji: "\u{1F389}".into(),
                x: 40.0,
                y: 30.0,
                size: 0.0,
                opacity: 1.0,
            },
        ),
        ("clip of no width", clipped(30.0, 0.0, 0.0)),
        ("clip of negative width", clipped(60.0, -20.0, 0.0)),
        ("clip of negative radius", clipped(30.0, 40.0, -3.0)),
        ("displacement by no map", displaced(Vec::new())),
        (
            "3D view of no width",
            SceneNode::Scene3D {
                x: 40.0,
                y: 30.0,
                w: 0.0,
                h: 30.0,
                scene: Default::default(),
                opacity: 1.0,
            },
        ),
    ];
    let failed: Vec<String> = cases
        .into_iter()
        .filter_map(|(name, node)| match bytes_apart(&gpu, vec![node], 2) {
            Some(0) => None,
            Some(apart) => Some(format!("{name}: {apart} bytes apart")),
            None => Some(format!("{name}: CPU")),
        })
        .collect();
    assert!(failed.is_empty(), "{failed:?}");

    // A negative radius is the same circle on the CPU. Its edge differs
    // between the renderers like that of any circle, so compare the GPU's own.
    let config = FrameConfig::new(160, 100, 0, 30.0);
    let render = |r: f32| {
        let scene = Scene {
            nodes: vec![circle(r)],
        };
        gpu.render_frame(&scene, &config).unwrap()
    };
    assert_eq!(render(-12.0).as_raw(), render(12.0).as_raw());
}

#[test]
fn text_with_emoji_matches_the_cpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping coverage test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let multiplied = SceneNode::Layer {
        opacity: 1.0,
        blend_mode: crate::scene::BlendMode::Multiply,
        clip: None,
        mask: None,
        mask_mode: crate::scene::MaskMode::Alpha,
        filters: Vec::new(),
        shadow: None,
        children: vec![label("\u{1F389}")],
    };
    for (name, node) in [("alone", label("\u{1F389}")), ("multiplied", multiplied)] {
        let apart = bytes_apart(&gpu, vec![node], 48).expect(name);
        assert!(apart < 200, "{name}: {apart} bytes apart");
    }

    // A line is drawn as the runs the CPU splits it into. The renderers place
    // text at a fraction of a pixel differently, so compare the GPU's own.
    let config = FrameConfig::new(160, 100, 0, 30.0);
    let render = |nodes: Vec<SceneNode>| gpu.render_frame(&Scene { nodes }, &config).unwrap();
    let runs = crate::tiny_skia_backend::render_node::split_emoji_runs(
        "Hi \u{1F389} ok",
        (8.0, 60.0),
        40.0,
        Color::WHITE,
        400,
        &[],
    );
    assert_eq!(runs.len(), 3);
    assert_eq!(
        render(vec![label("Hi \u{1F389} ok")]).as_raw(),
        render(runs).as_raw()
    );
}

/// A GIF played once, past its end or backwards, stays on the GPU.
#[test]
fn gifs_past_their_end_or_reversed_match_the_cpu() {
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame, RgbaImage};
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping coverage test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("two-frames.gif");
    let mut encoder = GifEncoder::new(std::fs::File::create(&path).unwrap());
    for color in [[255, 0, 0, 255], [0, 0, 255, 255]] {
        let image = RgbaImage::from_pixel(2, 2, image::Rgba(color));
        let delay = Delay::from_numer_denom_ms(100, 1);
        encoder
            .encode_frame(Frame::from_parts(image, 0, 0, delay))
            .unwrap();
    }
    drop(encoder);

    use crate::gif_cache::LoopBehavior::{Loop, Pause, Unmount};
    for (time, playback_rate, loop_behavior) in [
        (0.5, 1.0, Unmount),
        (0.15, -1.0, Loop),
        (0.15, -1.0, Pause),
        (0.15, 0.0, Loop),
        (-0.05, 1.0, Loop),
    ] {
        let gif = SceneNode::Gif {
            src: path.to_string_lossy().into_owned(),
            time,
            x: 20.0,
            y: 20.0,
            w: 40.0,
            h: 40.0,
            playback_rate,
            loop_behavior,
            fit: crate::scene::ImageFit::Fill,
            opacity: 1.0,
        };
        assert_eq!(
            bytes_apart(&gpu, vec![gif], 2),
            Some(0),
            "time {time} rate {playback_rate} {loop_behavior:?}"
        );
    }
}

/// A retimed or frame-blended video shows the same frame on both backends.
#[test]
fn retimed_and_blended_videos_match_the_cpu() {
    use crate::time_remap::FrameInterpolationMode::{FrameBlend, FrameRepeat, PixelMotion};
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping coverage test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let source = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/h264_64x48_10fps.mp4"
    );
    let mut remap = crate::time_remap::TimeRemapCurve::new();
    remap.add_point(0.0, 0.5).add_point(1.0, 0.9);

    // At 30 fps, 8.5 frames lies between samples of two different source frames.
    for (time, interpolation, time_remap) in [
        (0.0, FrameRepeat, Some(remap)),
        (8.5 / 30.0, FrameBlend, None),
        (8.5 / 30.0, PixelMotion, None),
    ] {
        let video = SceneNode::Video {
            src: source.to_string(),
            time,
            looped: false,
            x: 20.0,
            y: 20.0,
            w: 64.0,
            h: 48.0,
            fit: crate::scene::ImageFit::Fill,
            opacity: 1.0,
            interpolation,
            time_remap: time_remap.clone(),
        };
        assert_eq!(
            bytes_apart(&gpu, vec![video], 2),
            Some(0),
            "{interpolation:?} with remap {time_remap:?}"
        );
    }
}

/// Every audio visualizer style matches the CPU, also before the audio starts.
#[test]
fn audio_visualizers_match_the_cpu() {
    use crate::scene::VisualizerStyle;
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping coverage test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("square.wav");
    super::sandbox_tests::write_wav(&source);

    let styles = [
        VisualizerStyle::Bars {
            count: 16,
            gap: 2.0,
            radius: 1.0,
            mirror: false,
        },
        VisualizerStyle::Wave {
            stroke_width: 2.0,
            filled: true,
        },
        VisualizerStyle::Radial {
            radius: 12.0,
            bar_count: 24,
            bar_length: 14.0,
        },
    ];
    let visualizer =
        |x, color, style: &VisualizerStyle, time, opacity| SceneNode::AudioVisualizer {
            src: source.to_string_lossy().into_owned(),
            x,
            y: 20.0,
            width: 60.0,
            height: 60.0,
            color,
            style: style.clone(),
            time,
            opacity,
        };
    let white = Color::rgb(255, 255, 255);
    for style in &styles {
        for time in [0.5, -0.5] {
            assert_eq!(
                bytes_apart(&gpu, vec![visualizer(20.0, white, style, time, 1.0)], 2),
                Some(0),
                "{style:?} at {time}"
            );
        }
        // The same sound and size in two colours, the second one faded.
        let pair = vec![
            visualizer(10.0, white, style, 0.5, 1.0),
            visualizer(90.0, Color::rgb(0, 0, 160), style, 0.5, 0.5),
        ];
        assert_eq!(
            bytes_apart(&gpu, pair, 3),
            Some(0),
            "two colours of {style:?}"
        );
        let turned = SceneNode::Group {
            transform: crate::scene::Transform2D {
                tx: 70.0,
                ty: -10.0,
                scale_x: 1.25,
                scale_y: 0.8,
                rotate_deg: 20.0,
            },
            opacity: 1.0,
            children: vec![visualizer(0.0, white, style, 0.5, 1.0)],
        };
        assert_eq!(
            bytes_apart(&gpu, vec![turned], 3),
            Some(0),
            "turned {style:?}"
        );
    }
}

/// A Lottie animation with soft edges and a translucent fill matches the CPU.
#[test]
fn lottie_animations_match_the_cpu() {
    let Ok(gpu) = WgpuBackend::new() else {
        println!("GPU backend unavailable; skipping coverage test");
        return;
    };
    let gpu = gpu.with_strict_gpu(true);
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("dot.json");
    std::fs::write(
        &source,
        r#"{"v":"5.7.0","fr":30,"ip":0,"op":30,"w":100,"h":100,"layers":[{"ty":4,"nm":"dot",
        "ip":0,"op":30,"st":0,"ks":{},"shapes":[{"ty":"gr","it":[
        {"ty":"el","p":{"a":0,"k":[50,50]},"s":{"a":0,"k":[70,70]}},
        {"ty":"fl","c":{"a":0,"k":[1,1,0,1]},"o":{"a":0,"k":60}},
        {"ty":"tr","a":{"a":0,"k":[0,0]},"p":{"a":0,"k":[0,0]},"s":{"a":0,"k":[100,100]},
        "r":{"a":0,"k":0},"o":{"a":0,"k":100}}]}]}]}"#,
    )
    .unwrap();

    // Sizes at which the frame is not resampled: the CPU resizes media with
    // Lanczos3 and the GPU samples it.
    for (w, h, opacity) in [(50.0, 50.0, 1.0), (90.0, 50.0, 0.5)] {
        let lottie = SceneNode::Lottie {
            src: source.to_string_lossy().into_owned(),
            time: 0.1,
            x: 20.0,
            y: 20.0,
            w,
            h,
            playback_rate: 1.0,
            loop_behavior: crate::gif_cache::LoopBehavior::Loop,
            opacity,
        };
        assert_eq!(bytes_apart(&gpu, vec![lottie], 3), Some(0), "{w}x{h}");
    }
}
