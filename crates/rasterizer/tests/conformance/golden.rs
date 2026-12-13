//! Pixel values computed by hand from the compositing formulas.
//!
//! The differential fixtures compare against the CPU backend, so a bug shared by
//! both sides would pass them. These cases do not depend on any renderer.

use rust_motion_rasterizer::{BlendMode, Color, GradientStop, Scene, SceneFilter, SceneNode};

use crate::fixtures::{background, rect, Layer, HEIGHT, WIDTH};

pub struct Golden {
    pub name: &'static str,
    pub scene: Scene,
    /// `(x, y, expected RGBA)`.
    pub probes: Vec<(u32, u32, [u8; 4])>,
    /// Allowed difference per channel.
    pub tolerance: u8,
}

const DST: Color = Color::rgb(100, 200, 240);
const SRC: Color = Color::rgb(200, 100, 40);
const INSIDE: (u32, u32) = (48, 48);
const OUTSIDE: (u32, u32) = (160, 100);

fn patch(color: Color) -> SceneNode {
    rect(16.0, 16.0, 64.0, 64.0, color)
}

fn over_dst(name: &'static str, node: SceneNode, inside: [u8; 4], tolerance: u8) -> Golden {
    Golden {
        name,
        scene: Scene {
            nodes: vec![background(DST), node],
        },
        probes: vec![
            (INSIDE.0, INSIDE.1, inside),
            (OUTSIDE.0, OUTSIDE.1, [DST.r, DST.g, DST.b, 255]),
        ],
        tolerance,
    }
}

fn blend(name: &'static str, mode: BlendMode, inside: [u8; 4]) -> Golden {
    let node = Layer {
        blend_mode: mode,
        ..Layer::default()
    }
    .wrap(vec![patch(SRC)]);
    over_dst(name, node, inside, 1)
}

fn filter(name: &'static str, filter: SceneFilter, inside: [u8; 4]) -> Golden {
    let node = Layer {
        filters: vec![filter],
        ..Layer::default()
    }
    .wrap(vec![patch(SRC)]);
    over_dst(name, node, inside, 1)
}

pub fn all() -> Vec<Golden> {
    // Half of SRC plus half of DST, with alpha 128/255 for the color case.
    let half = [150, 150, 140, 255];
    vec![
        over_dst("opaque_fill", patch(SRC), [200, 100, 40, 255], 0),
        over_dst(
            "source_over_alpha_128",
            patch(Color::rgba(200, 100, 40, 128)),
            half,
            1,
        ),
        over_dst(
            "layer_opacity_half",
            Layer {
                opacity: 0.5,
                ..Layer::default()
            }
            .wrap(vec![patch(SRC)]),
            half,
            1,
        ),
        // s*d/255
        blend("multiply", BlendMode::Multiply, [78, 78, 38, 255]),
        // 255 - (255-s)*(255-d)/255
        blend("screen", BlendMode::Screen, [222, 222, 242, 255]),
        blend("darken", BlendMode::Darken, [100, 100, 40, 255]),
        blend("lighten", BlendMode::Lighten, [200, 200, 240, 255]),
        filter(
            "invert",
            SceneFilter::Invert { amount: 1.0 },
            [55, 155, 215, 255],
        ),
        filter(
            "brightness_half",
            SceneFilter::Brightness { amount: 0.5 },
            [100, 50, 20, 255],
        ),
        // Stops interpolate in sRGB, so the middle of black to white is mid gray.
        Golden {
            name: "gradient_midpoint",
            scene: Scene {
                nodes: vec![SceneNode::LinearGradient {
                    x: 0.0,
                    y: 0.0,
                    w: WIDTH as f32,
                    h: HEIGHT as f32,
                    angle_deg: 0.0,
                    stops: vec![
                        GradientStop {
                            position: 0.0,
                            color: Color::BLACK,
                        },
                        GradientStop {
                            position: 1.0,
                            color: Color::WHITE,
                        },
                    ],
                }],
            },
            probes: vec![(WIDTH / 2, HEIGHT / 2, [128, 128, 128, 255])],
            tolerance: 3,
        },
    ]
}
