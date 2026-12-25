//! Scene fixtures, grouped by the operation they exercise.
//!
//! Every fixture is a pure function of the frame index and the generated assets,
//! so any backend must produce the same picture for it in any order.

use std::path::{Path, PathBuf};

use rust_motion_rasterizer::mesh3d::Vec3;
use rust_motion_rasterizer::scene::{ClipRegion, ImageFit, SceneShadow, TrackMatteMode};
use rust_motion_rasterizer::scene3d::{
    Geometry3D, InstancingBuffer, Material3D, Node3D, PbrMaterial, Scene3D, Scene3DCamera,
    Scene3DLight, Transform3D,
};
use rust_motion_rasterizer::{
    BlendMode, Color, GradientStop, MaskMode, Scene, SceneFilter, SceneNode, Transform2D,
};

pub const WIDTH: u32 = 192;
pub const HEIGHT: u32 = 128;
pub const FPS: f64 = 30.0;

/// What the WGPU backend is expected to do with a fixture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuPath {
    /// Rendered entirely on the GPU.
    Native,
    /// Not implemented on the GPU: part or all of the frame is rendered on the CPU.
    Cpu,
}

/// How far a backend may differ from the CPU reference.
#[derive(Debug, Clone, Copy)]
pub struct Tolerance {
    /// Mean absolute difference over all channels (0-255).
    pub mean: f64,
    /// A pixel is an outlier when any channel differs by more than this.
    pub outlier_above: u8,
    /// Largest share of outlier pixels.
    pub outliers: f64,
    pub rationale: &'static str,
}

/// Axis-aligned fills: no anti-aliased edges, only 8-bit rounding.
pub const EXACT: Tolerance = Tolerance {
    mean: 0.5,
    outlier_above: 2,
    outliers: 0.0,
    rationale: "integer-aligned fills and blends differ only by 8-bit rounding",
};
/// Curves, strokes and rotated edges.
pub const EDGES: Tolerance = Tolerance {
    mean: 1.0,
    outlier_above: 32,
    outliers: 0.02,
    rationale: "rasterizers anti-alias curved and slanted edges differently",
};
/// Gradients and per-pixel color math.
pub const COLOR: Tolerance = Tolerance {
    mean: 1.5,
    outlier_above: 8,
    outliers: 0.02,
    rationale: "per-pixel color math is evaluated in float on the GPU and in 8-bit on the CPU",
};
/// Native 3D viewports: lit in float on both sides, four coverage samples per pixel.
pub const SCENE_3D: Tolerance = Tolerance {
    mean: 0.5,
    outlier_above: 8,
    outliers: 0.01,
    rationale: "3D shading is float on both sides; a few edge samples can differ",
};
/// Image sampling and blur kernels.
pub const SAMPLING: Tolerance = Tolerance {
    mean: 2.0,
    outlier_above: 32,
    outliers: 0.02,
    rationale: "texture filtering and blur taps differ at sample boundaries",
};

pub struct Fixture {
    pub name: &'static str,
    pub category: &'static str,
    pub gpu: GpuPath,
    pub tolerance: Tolerance,
    pub build: fn(u32, &Assets) -> Scene,
}

/// Raster assets generated into a temporary directory.
pub struct Assets {
    pub checker: PathBuf,
    pub video: PathBuf,
}

impl Assets {
    pub fn create(dir: &Path) -> Self {
        let checker = dir.join("checker.png");
        image::RgbaImage::from_fn(32, 16, |x, y| {
            let on = (x / 8 + y / 8) % 2 == 0;
            let alpha = if x >= 24 { 128 } else { 255 };
            image::Rgba(if on {
                [230, 70, 40, alpha]
            } else {
                [30, 90, 220, alpha]
            })
        })
        .save(&checker)
        .expect("write checker asset");
        let video =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/h264_64x48_10fps.mp4");
        Self { checker, video }
    }

    fn checker(&self) -> String {
        self.checker.to_string_lossy().into_owned()
    }
}

pub fn rect(x: f32, y: f32, w: f32, h: f32, fill: Color) -> SceneNode {
    SceneNode::Rect {
        x,
        y,
        w,
        h,
        fill,
        stroke: None,
        stroke_width: 0.0,
        corner_radius: 0.0,
    }
}

pub fn background(color: Color) -> SceneNode {
    rect(0.0, 0.0, WIDTH as f32, HEIGHT as f32, color)
}

fn base() -> SceneNode {
    background(Color::rgb(24, 32, 52))
}

fn scene(nodes: Vec<SceneNode>) -> Scene {
    Scene { nodes }
}

fn shift(frame: u32) -> f32 {
    frame as f32 * 4.0
}

pub struct Layer {
    pub opacity: f32,
    pub blend_mode: BlendMode,
    pub clip: Option<ClipRegion>,
    pub mask: Option<Vec<SceneNode>>,
    pub mask_mode: MaskMode,
    pub filters: Vec<SceneFilter>,
    pub shadow: Option<SceneShadow>,
}

impl Default for Layer {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
            clip: None,
            mask: None,
            mask_mode: MaskMode::Alpha,
            filters: Vec::new(),
            shadow: None,
        }
    }
}

impl Layer {
    pub fn wrap(self, children: Vec<SceneNode>) -> SceneNode {
        SceneNode::Layer {
            opacity: self.opacity,
            blend_mode: self.blend_mode,
            clip: self.clip,
            mask: self.mask,
            mask_mode: self.mask_mode,
            filters: self.filters,
            shadow: self.shadow,
            children,
        }
    }
}

/// Three color patches: enough hue and luminance spread to expose color math.
fn swatches(frame: u32) -> Vec<SceneNode> {
    let x = 16.0 + shift(frame);
    vec![
        rect(x, 24.0, 48.0, 80.0, Color::rgb(230, 80, 40)),
        rect(x + 48.0, 24.0, 48.0, 80.0, Color::rgb(60, 190, 90)),
        rect(x + 96.0, 24.0, 48.0, 80.0, Color::rgb(70, 90, 230)),
    ]
}

fn filtered(filter: SceneFilter, frame: u32) -> Scene {
    scene(vec![
        base(),
        Layer {
            filters: vec![filter],
            ..Layer::default()
        }
        .wrap(swatches(frame)),
    ])
}

fn blended(mode: BlendMode, frame: u32) -> Scene {
    let mut nodes = vec![base()];
    nodes.extend(swatches(0));
    nodes.push(
        Layer {
            blend_mode: mode,
            opacity: 0.8,
            ..Layer::default()
        }
        .wrap(vec![rect(
            24.0 + shift(frame),
            48.0,
            120.0,
            40.0,
            Color::rgb(180, 180, 60),
        )]),
    );
    scene(nodes)
}

fn image_fit(fit: ImageFit, frame: u32, assets: &Assets) -> Scene {
    scene(vec![
        base(),
        SceneNode::Image {
            src: assets.checker(),
            x: 24.0 + shift(frame),
            y: 16.0,
            w: 64.0,
            h: 96.0,
            fit,
            opacity: 1.0,
        },
    ])
}

fn text(content: String, x: f32, y: f32, size: f32, weight: u16) -> SceneNode {
    SceneNode::Text {
        x,
        y,
        content,
        font_size: size,
        color: Color::WHITE,
        font_weight: weight,
        font_sources: Vec::new(),
    }
}

fn masked(mode: MaskMode, frame: u32) -> Scene {
    scene(vec![
        base(),
        Layer {
            mask: Some(vec![
                rect(32.0 + shift(frame), 32.0, 64.0, 64.0, Color::WHITE),
                rect(
                    96.0 + shift(frame),
                    32.0,
                    48.0,
                    64.0,
                    Color::rgb(128, 128, 128),
                ),
            ]),
            mask_mode: mode,
            ..Layer::default()
        }
        .wrap(swatches(0)),
    ])
}

fn scene3d(frame: u32) -> SceneNode {
    let mut content = Scene3D::new().with_camera(Scene3DCamera::perspective(
        Vec3::new(30.0, 40.0, 140.0),
        Vec3::new(0.0, 0.0, 0.0),
        45.0,
    ));
    content.add_light(Scene3DLight::ambient(Color::WHITE, 0.4));
    content.add_node(Node3D::new(
        Geometry3D::Cube {
            size: 40.0 + shift(frame),
        },
        Material3D::pbr(Color::rgb(65, 195, 240), 0.3, 0.4),
    ));
    SceneNode::Scene3D {
        x: 32.0,
        y: 16.0,
        w: 128.0,
        h: 96.0,
        scene: Box::new(content),
        opacity: 1.0,
    }
}

/// A 3D viewport at `[x, y, w, h]` around `content`.
fn viewport3d([x, y, w, h]: [f32; 4], content: Scene3D) -> SceneNode {
    SceneNode::Scene3D {
        x,
        y,
        w,
        h,
        scene: Box::new(content),
        opacity: 1.0,
    }
}

fn placed(geometry: Geometry3D, material: Material3D, [x, y, z]: [f32; 3], yaw: f32) -> Node3D {
    let mut transform = Transform3D::from_euler(0.35, yaw, 0.0);
    transform.translation = Vec3::new(x, y, z);
    Node3D::new(geometry, material).with_transform(transform)
}

fn sphere(radius: f32) -> Geometry3D {
    Geometry3D::Sphere {
        radius,
        rings: 16,
        sectors: 24,
    }
}

/// A camera, ambient light and one directional light.
fn stage(position: [f32; 3]) -> Scene3D {
    let [x, y, z] = position;
    let mut content = Scene3D::new().with_camera(Scene3DCamera::perspective(
        Vec3::new(x, y, z),
        Vec3::new(0.0, 0.0, 0.0),
        40.0,
    ));
    content.add_light(Scene3DLight::ambient(Color::WHITE, 0.25));
    content.add_light(Scene3DLight::directional(
        Vec3::new(-0.4, -0.8, -0.5),
        Color::WHITE,
        1.0,
    ));
    content
}

fn lit_spheres(frame: u32) -> SceneNode {
    let mut content = stage([0.0, 80.0, 260.0]);
    content.add_light(Scene3DLight::point(
        Vec3::new(80.0, 60.0, 100.0),
        Color::rgb(90, 160, 255),
        1.5,
        400.0,
    ));
    content.add_node(placed(
        sphere(38.0),
        Material3D::pbr(Color::rgb(220, 80, 60), 0.0, 0.35),
        [-60.0, 0.0, 0.0],
        0.0,
    ));
    content.add_node(placed(
        sphere(32.0),
        Material3D::pbr(Color::rgb(240, 200, 120), 1.0, 0.2),
        [55.0, 10.0, -20.0],
        0.0,
    ));
    content.add_node(placed(
        Geometry3D::Cube { size: 40.0 },
        Material3D::pbr(Color::rgb(70, 190, 110), 0.3, 0.6),
        [5.0, -30.0, 40.0],
        0.6 + shift(frame) * 0.05,
    ));
    viewport3d([4.0, 4.0, 184.0, 120.0], content)
}

fn translucent_3d(frame: u32) -> SceneNode {
    let mut content = stage([0.0, 60.0, 260.0]);
    content.add_node(placed(
        Geometry3D::Cube { size: 45.0 },
        Material3D::pbr(Color::rgb(230, 180, 40), 0.0, 0.5),
        [0.0, 0.0, -30.0],
        0.7,
    ));
    let two_sided = PbrMaterial::new(Color::rgba(80, 130, 255, 120), 0.1, 0.4).double_sided(true);
    content.add_node(placed(
        sphere(36.0),
        Material3D::Pbr(two_sided),
        [30.0, 0.0, 20.0],
        0.0,
    ));
    content.add_node(placed(
        Geometry3D::Cube { size: 50.0 },
        Material3D::unlit(Color::rgba(250, 90, 150, 100)),
        [-40.0, 0.0, 30.0],
        0.3 + shift(frame) * 0.05,
    ));
    viewport3d([16.0, 8.0, 160.0, 112.0], content)
}

fn shadowed_3d(frame: u32) -> SceneNode {
    let mut content = stage([0.0, 170.0, 220.0]);
    content.lights[1].casts_shadows = true;
    let mut lamp = Scene3DLight::point(Vec3::new(-50.0, 90.0, 20.0), Color::WHITE, 1.2, 400.0);
    lamp.casts_shadows = true;
    content.add_light(lamp);
    let matte = |color| Material3D::pbr(color, 0.0, 0.8);
    content.add_node(Node3D::new(
        Geometry3D::Plane {
            width: 260.0,
            height: 200.0,
            subdivisions: 1,
        },
        matte(Color::rgb(210, 210, 200)),
    ));
    content.add_node(placed(
        Geometry3D::Cube { size: 40.0 },
        matte(Color::rgb(220, 80, 60)),
        [-20.0, 35.0, 0.0],
        0.5 + shift(frame) * 0.05,
    ));
    content.add_node(placed(
        sphere(22.0),
        matte(Color::rgb(70, 130, 230)),
        [50.0, 25.0, 30.0],
        0.0,
    ));
    viewport3d([0.0, 0.0, 192.0, 128.0], content)
}

fn wireframe_instances(frame: u32) -> SceneNode {
    let mut content = stage([60.0, 110.0, 280.0]);
    content.add_node(
        Node3D::new(
            Geometry3D::Cube { size: 18.0 },
            Material3D::wireframe(Color::rgb(90, 255, 140), 2.0),
        )
        .with_instancing(InstancingBuffer::grid_3d(4, 2, 2, 42.0)),
    );
    content.add_node(
        Node3D::new(
            sphere(9.0),
            Material3D::pbr(Color::rgb(240, 120, 60), 0.2, 0.4),
        )
        .with_instancing(InstancingBuffer::ring(9, 90.0 + shift(frame))),
    );
    viewport3d([8.0, 4.0, 176.0, 120.0], content)
}

macro_rules! fixture {
    ($category:literal, $name:literal, $gpu:ident, $tolerance:expr, $build:expr) => {
        Fixture {
            category: $category,
            name: $name,
            gpu: GpuPath::$gpu,
            tolerance: $tolerance,
            build: $build,
        }
    };
}

pub fn all() -> Vec<Fixture> {
    vec![
        fixture!("geometry", "aligned_rects", Native, EXACT, |f, _| {
            scene(vec![
                base(),
                rect(16.0 + shift(f), 16.0, 64.0, 48.0, Color::rgb(235, 95, 45)),
            ])
        }),
        fixture!("geometry", "rounded_stroked_rect", Native, EDGES, |f, _| {
            scene(vec![
                base(),
                SceneNode::Rect {
                    x: 20.0 + shift(f),
                    y: 20.0,
                    w: 100.0,
                    h: 72.0,
                    fill: Color::rgb(235, 95, 45),
                    stroke: Some(Color::WHITE),
                    stroke_width: 4.0,
                    corner_radius: 14.0,
                },
            ])
        }),
        fixture!("geometry", "circle", Native, EDGES, |f, _| {
            scene(vec![
                base(),
                SceneNode::Circle {
                    cx: 80.0 + shift(f),
                    cy: 64.0,
                    r: 40.0,
                    fill: Color::rgb(40, 190, 220),
                    stroke: Some(Color::WHITE),
                    stroke_width: 3.0,
                },
            ])
        }),
        fixture!("geometry", "bezier_path", Native, EDGES, |f, _| {
            scene(vec![
                base(),
                SceneNode::Path {
                    d: format!(
                        "M {} 100 C 40 10 120 10 {} 60 L 150 110 Q 90 90 30 110 Z",
                        20.0 + shift(f),
                        140.0 + shift(f)
                    ),
                    fill: Some(Color::rgb(245, 190, 60)),
                    stroke: Some(Color::WHITE),
                    stroke_width: 3.0,
                    opacity: 1.0,
                },
            ])
        }),
        fixture!("text", "sizes_and_weights", Native, EDGES, |f, _| {
            scene(vec![
                base(),
                text(format!("Frame {f} AVgjy"), 8.0, 36.0, 24.0, 400),
                text("Bold 0123".into(), 8.0, 76.0, 28.0, 700),
                text("small print, 11px".into(), 8.0, 108.0, 11.0, 400),
            ])
        }),
        fixture!(
            "transform",
            "nested_translate_scale_rotate",
            Native,
            EDGES,
            |f, _| {
                scene(vec![
                    base(),
                    SceneNode::Group {
                        transform: Transform2D::translate(96.0, 64.0).with_rotate(10.0 + shift(f)),
                        opacity: 1.0,
                        children: vec![SceneNode::Group {
                            transform: Transform2D::scale(1.5, 0.75),
                            opacity: 0.8,
                            children: vec![rect(-32.0, -32.0, 64.0, 64.0, Color::rgb(235, 95, 45))],
                        }],
                    },
                ])
            }
        ),
        fixture!(
            "transform",
            "null_object_parenting",
            Native,
            EDGES,
            |f, _| {
                scene(vec![
                    base(),
                    SceneNode::NullObject {
                        id: Some("parent".into()),
                        transform: Transform2D::translate(40.0 + shift(f), 24.0),
                        opacity: 0.7,
                        children: vec![rect(0.0, 0.0, 64.0, 64.0, Color::rgb(60, 190, 90))],
                    },
                ])
            }
        ),
        fixture!("clipping", "rect_clip", Native, EDGES, |f, _| {
            scene(vec![
                base(),
                Layer {
                    clip: Some(ClipRegion::Rect {
                        x: 40.0,
                        y: 40.0,
                        w: 80.0 + shift(f),
                        h: 48.0,
                        corner_radius: 8.0,
                    }),
                    ..Layer::default()
                }
                .wrap(swatches(0)),
            ])
        }),
        fixture!("clipping", "path_clip", Native, EDGES, |f, _| {
            scene(vec![
                base(),
                Layer {
                    clip: Some(ClipRegion::Path {
                        d: format!("M 96 8 L {} 120 L 16 120 Z", 176.0 - shift(f)),
                    }),
                    ..Layer::default()
                }
                .wrap(swatches(0)),
            ])
        }),
        fixture!("mask", "alpha_mask", Native, EDGES, |f, _| masked(
            MaskMode::Alpha,
            f
        )),
        fixture!("mask", "inverted_alpha_mask", Native, EDGES, |f, _| {
            masked(MaskMode::AlphaInverted, f)
        }),
        fixture!("mask", "luminance_mask", Native, COLOR, |f, _| {
            masked(MaskMode::Luminance, f)
        }),
        fixture!("mask", "track_matte", Native, EDGES, |f, _| {
            scene(vec![
                base(),
                SceneNode::TrackMatte {
                    target: Box::new(rect(16.0, 16.0, 144.0, 96.0, Color::rgb(235, 95, 45))),
                    matte: Box::new(rect(48.0 + shift(f), 32.0, 64.0, 64.0, Color::WHITE)),
                    mode: TrackMatteMode::Alpha,
                },
            ])
        }),
        fixture!("alpha", "translucent_overlap", Native, EXACT, |f, _| {
            scene(vec![
                base(),
                rect(
                    16.0 + shift(f),
                    16.0,
                    80.0,
                    80.0,
                    Color::rgba(235, 95, 45, 160),
                ),
                rect(
                    64.0 + shift(f),
                    40.0,
                    80.0,
                    72.0,
                    Color::rgba(40, 190, 220, 96),
                ),
            ])
        }),
        fixture!("alpha", "nested_layer_opacity", Native, EXACT, |f, _| {
            scene(vec![
                base(),
                Layer {
                    opacity: 0.75,
                    ..Layer::default()
                }
                .wrap(vec![Layer {
                    opacity: 0.5,
                    ..Layer::default()
                }
                .wrap(swatches(f))]),
            ])
        }),
        fixture!("blend", "multiply", Native, COLOR, |f, _| blended(
            BlendMode::Multiply,
            f
        )),
        fixture!("blend", "screen", Native, COLOR, |f, _| blended(
            BlendMode::Screen,
            f
        )),
        fixture!("blend", "darken", Native, COLOR, |f, _| blended(
            BlendMode::Darken,
            f
        )),
        fixture!("blend", "lighten", Native, COLOR, |f, _| blended(
            BlendMode::Lighten,
            f
        )),
        fixture!(
            "blend",
            "nested_multiply_in_screen",
            Native,
            COLOR,
            |f, _| {
                scene(vec![
                    base(),
                    Layer {
                        blend_mode: BlendMode::Screen,
                        ..Layer::default()
                    }
                    .wrap(vec![
                        rect(16.0, 16.0, 128.0, 96.0, Color::rgb(90, 60, 140)),
                        Layer {
                            blend_mode: BlendMode::Multiply,
                            ..Layer::default()
                        }
                        .wrap(swatches(f)),
                    ]),
                ])
            }
        ),
        fixture!("blend", "overlay", Native, COLOR, |f, _| blended(
            BlendMode::Overlay,
            f
        )),
        fixture!("blend", "hard_light", Native, COLOR, |f, _| blended(
            BlendMode::HardLight,
            f
        )),
        fixture!("blend", "color_dodge", Native, COLOR, |f, _| blended(
            BlendMode::ColorDodge,
            f
        )),
        fixture!("blend", "color_burn", Native, COLOR, |f, _| blended(
            BlendMode::ColorBurn,
            f
        )),
        fixture!("blend", "soft_light", Native, COLOR, |f, _| blended(
            BlendMode::SoftLight,
            f
        )),
        fixture!("blend", "difference", Native, COLOR, |f, _| blended(
            BlendMode::Difference,
            f
        )),
        fixture!("blend", "exclusion", Native, COLOR, |f, _| blended(
            BlendMode::Exclusion,
            f
        )),
        fixture!("color", "linear_gradient", Native, COLOR, |f, _| {
            scene(vec![SceneNode::LinearGradient {
                x: 0.0,
                y: 0.0,
                w: WIDTH as f32,
                h: HEIGHT as f32,
                angle_deg: 30.0 + shift(f),
                stops: vec![
                    GradientStop {
                        position: 0.0,
                        color: Color::rgb(20, 20, 40),
                    },
                    GradientStop {
                        position: 0.4,
                        color: Color::rgb(40, 190, 220),
                    },
                    GradientStop {
                        position: 1.0,
                        color: Color::rgb(180, 40, 120),
                    },
                ],
            }])
        }),
        fixture!("color", "radial_gradient", Native, COLOR, |f, _| {
            scene(vec![
                base(),
                SceneNode::RadialGradient {
                    cx: 96.0,
                    cy: 64.0,
                    r: 48.0 + shift(f),
                    stops: vec![
                        GradientStop {
                            position: 0.0,
                            color: Color::rgba(255, 255, 255, 220),
                        },
                        GradientStop {
                            position: 1.0,
                            color: Color::rgba(255, 120, 40, 0),
                        },
                    ],
                },
            ])
        }),
        fixture!("color", "brightness", Native, COLOR, |f, _| {
            filtered(SceneFilter::Brightness { amount: 1.3 }, f)
        }),
        fixture!("color", "contrast", Native, COLOR, |f, _| {
            filtered(SceneFilter::Contrast { factor: 1.4 }, f)
        }),
        fixture!("color", "saturation", Native, COLOR, |f, _| {
            filtered(SceneFilter::Saturation { factor: 0.4 }, f)
        }),
        fixture!("color", "grayscale", Native, COLOR, |f, _| {
            filtered(SceneFilter::Grayscale { amount: 1.0 }, f)
        }),
        fixture!("color", "invert", Native, COLOR, |f, _| {
            filtered(SceneFilter::Invert { amount: 1.0 }, f)
        }),
        fixture!("color", "hue_rotate", Native, COLOR, |f, _| {
            filtered(SceneFilter::HueRotate { degrees: 75.0 }, f)
        }),
        fixture!("color", "tint", Native, COLOR, |f, _| {
            filtered(
                SceneFilter::Tint {
                    color: [255, 160, 40, 255],
                    amount: 0.5,
                },
                f,
            )
        }),
        fixture!("color", "duotone", Native, COLOR, |f, _| {
            filtered(
                SceneFilter::Duotone {
                    primary: [20, 30, 90, 255],
                    secondary: [250, 220, 140, 255],
                },
                f,
            )
        }),
        fixture!("color", "color_grading", Native, COLOR, |f, _| {
            filtered(
                SceneFilter::ColorGrading {
                    contrast: 1.1,
                    saturation: 1.2,
                    gamma: 0.9,
                    tint: None,
                },
                f,
            )
        }),
        fixture!("effect", "vignette", Native, COLOR, |f, _| {
            filtered(
                SceneFilter::Vignette {
                    offset: 0.4,
                    darkness: 0.7,
                    roundness: 1.0,
                },
                f,
            )
        }),
        fixture!("effect", "blur", Native, SAMPLING, |f, _| {
            filtered(SceneFilter::Blur { sigma: 3.0 }, f)
        }),
        fixture!("effect", "lut_3d", Native, COLOR, |f, _| {
            filtered(
                SceneFilter::Lut3D {
                    cube_content: "kodak_portra_400".into(),
                    amount: 0.85,
                    tetrahedral: true,
                },
                f,
            )
        }),
        fixture!("effect", "layer_shadow", Native, SAMPLING, |f, _| {
            scene(vec![
                base(),
                Layer {
                    shadow: Some(SceneShadow {
                        offset_x: 6.0,
                        offset_y: 8.0,
                        blur_sigma: 3.0,
                        color: Color::rgba(0, 0, 0, 180),
                    }),
                    ..Layer::default()
                }
                .wrap(swatches(f)),
            ])
        }),
        fixture!(
            "effect",
            "chromatic_aberration",
            Native,
            SAMPLING,
            |f, _| {
                filtered(
                    SceneFilter::ChromaticAberration {
                        offset_x: 3.0,
                        offset_y: 0.0,
                        angle_rad: 0.0,
                    },
                    f,
                )
            }
        ),
        fixture!("image", "fit_cover", Native, SAMPLING, |f, a| image_fit(
            ImageFit::Cover,
            f,
            a
        )),
        fixture!("image", "fit_contain", Native, SAMPLING, |f, a| {
            image_fit(ImageFit::Contain, f, a)
        }),
        fixture!("image", "fit_fill", Native, SAMPLING, |f, a| image_fit(
            ImageFit::Fill,
            f,
            a
        )),
        fixture!("image", "fit_none", Native, SAMPLING, |f, a| image_fit(
            ImageFit::None,
            f,
            a
        )),
        fixture!("image", "fit_scale_down", Native, SAMPLING, |f, a| {
            image_fit(ImageFit::ScaleDown, f, a)
        }),
        fixture!("video", "h264_frame", Native, SAMPLING, |f, a| {
            scene(vec![
                base(),
                SceneNode::Video {
                    src: a.video.to_string_lossy().into_owned(),
                    time: f64::from(f) * 0.1,
                    looped: false,
                    x: 32.0,
                    y: 16.0,
                    w: 128.0,
                    h: 96.0,
                    fit: ImageFit::Fill,
                    opacity: 1.0,
                    interpolation: Default::default(),
                    time_remap: None,
                },
            ])
        }),
        fixture!("mixed", "scene3d_between_2d", Native, SCENE_3D, |f, _| {
            scene(vec![
                base(),
                scene3d(f),
                rect(8.0, 96.0, 80.0, 24.0, Color::rgba(235, 95, 45, 200)),
            ])
        }),
        fixture!(
            "mixed",
            "scene3d_in_translucent_group",
            Native,
            SCENE_3D,
            |f, _| {
                scene(vec![
                    base(),
                    SceneNode::Group {
                        transform: Transform2D::translate(12.0 + shift(f), 6.0),
                        opacity: 0.6,
                        children: vec![
                            rect(0.0, 0.0, 60.0, 40.0, Color::rgb(235, 95, 45)),
                            lit_spheres(f),
                        ],
                    },
                ])
            }
        ),
        fixture!("scene3d", "pbr_lights", Native, SCENE_3D, |f, _| {
            scene(vec![base(), lit_spheres(f)])
        }),
        fixture!("scene3d", "transparency", Native, SCENE_3D, |f, _| {
            scene(vec![base(), translucent_3d(f)])
        }),
        fixture!("scene3d", "shadows", Native, SCENE_3D, |f, _| {
            scene(vec![base(), shadowed_3d(f)])
        }),
        fixture!(
            "scene3d",
            "wireframe_instances",
            Native,
            SCENE_3D,
            |f, _| { scene(vec![base(), wireframe_instances(f)]) }
        ),
        fixture!(
            "mixed",
            "fractal_noise_between_2d",
            Native,
            SAMPLING,
            |f, _| {
                scene(vec![
                    base(),
                    SceneNode::FractalNoise {
                        x: 16.0,
                        y: 16.0,
                        w: 128.0,
                        h: 96.0,
                        noise_type: Default::default(),
                        fractal_type: Default::default(),
                        contrast: 1.0,
                        brightness: 0.0,
                        complexity: 3,
                        scale_x: 40.0,
                        scale_y: 40.0,
                        evolution: f as f32 * 0.5,
                        seed: 7,
                        opacity: 0.9,
                    },
                    text("over noise".into(), 24.0, 72.0, 22.0, 700),
                ])
            }
        ),
    ]
}
