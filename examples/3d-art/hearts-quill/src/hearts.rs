//! The `hearts` scene: a brick-laid pattern of one inflated heart path in candy colours.

use crate::inflate::inflate;
use crate::math::{hex, v3, Affine, V3};
use crate::post::Grade;
use crate::render::Camera;
use crate::rng::unit;
use crate::scene::{Environment, Ground, Material, Scene, SceneBuilder, Softbox};

/// Outline drawn for this example. The notch is filleted: a sharp inward corner inflates into a
/// narrow pinched slot.
pub const HEART: &str = "M 100 180 C 90 171 20 130 13 76 C 8 40 31 14 61 14 C 78 14 90 21 96 32 \
                         Q 100 38 104 32 C 110 21 122 14 139 14 C 169 14 192 40 187 76 \
                         C 180 130 110 171 100 180 Z";

pub fn build() -> (Scene, Camera, Grade) {
    let mut b = SceneBuilder::new();
    let heart = b.mesh(inflate(HEART, 300, 0.98, 0.62));

    let candy = [
        hex(0xe9233f), // cherry
        hex(0x1f8ff5), // sky
        hex(0xffa514), // tangerine
        hex(0x7b3fe4), // grape
        hex(0x12b981), // mint
        hex(0xff4f9a), // bubblegum
        hex(0xffcc12), // lemon
    ];
    let (pitch_x, pitch_y) = (1.45, 1.22);
    for row in -3i32..=3 {
        for col in -2i32..=2 {
            let odd = row.rem_euclid(2) == 1;
            let id = ((row + 8) * 16 + col + 8) as u32;
            let x = col as f32 * pitch_x + if odd { pitch_x * 0.5 } else { 0.0 };
            let y = row as f32 * pitch_y + 0.05;
            // Column in half pitches, so the six lattice neighbours always differ.
            let half = col * 2 + i32::from(odd);
            let pick = (half + row * 3 + 4).rem_euclid(7) as usize;
            let spin = if odd { -0.27 } else { 0.27 } + (unit(3, id) - 0.5) * 0.22;
            let (tx, ty) = ((unit(4, id) - 0.5) * 0.30, (unit(5, id) - 0.5) * 0.30);
            let size = 1.18 + (unit(6, id) - 0.5) * 0.08;
            b.instance(
                heart,
                Affine::srt(size, tx, ty, spin, v3(x, y, 0.17)),
                vec![Material {
                    base: candy[pick],
                    roughness: 0.16,
                    f0: 0.045,
                    glow: 0.025,
                    grain: 0.0,
                }],
            );
        }
    }

    let ground = Ground {
        z: 0.0,
        material: Material {
            base: hex(0xf9d4c2),
            roughness: 0.33,
            f0: 0.03,
            glow: 0.0,
            grain: 0.0,
        },
        other: hex(0xd6c6f4),
        gradient: v3(0.09, -0.13, 0.0),
    };
    let env = Environment::new(
        v3(0.44, 0.44, 0.50),
        v3(0.34, 0.28, 0.27),
        vec![
            // Key.
            Softbox::new(v3(-0.55, 0.62, 0.56), 0.36, 0.36, 0.0, v3(5.4, 5.0, 4.5)),
            // Long strip that draws the curved streaks.
            Softbox::new(v3(-0.30, 0.42, 0.86), 0.34, 0.045, -0.55, v3(9.0, 9.0, 9.0))
                .reflection_only(),
            // Small side catch-light.
            Softbox::new(
                v3(-0.80, 0.16, 0.58),
                0.065,
                0.065,
                0.0,
                v3(30.0, 30.0, 30.0),
            )
            .reflection_only(),
            // Cool rim from below right.
            Softbox::new(v3(0.72, -0.60, 0.35), 0.55, 0.10, 0.6, v3(4.0, 4.8, 6.2)),
        ],
    );
    let scene = b.finish(ground, env);
    let dist = 15.0;
    let cam = Camera {
        eye: v3(0.0, -dist * 0.10, dist),
        target: V3::ZERO,
        up: v3(0.0, 1.0, 0.0),
        fov: 2.0 * libm::atanf(2.78 / dist) * 180.0 / std::f32::consts::PI,
        aperture: 0.0,
        focus: dist,
    };
    let grade = Grade {
        exposure: 1.38,
        bloom: 0.35,
        vignette: 0.10,
        saturation: 1.06,
    };
    (scene, cam, grade)
}
