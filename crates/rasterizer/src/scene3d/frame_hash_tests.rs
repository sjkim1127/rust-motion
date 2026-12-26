//! Bit-exact reference frame hashes across scenes and Rayon thread counts.
//!
//! The CPU rasterizer is the test oracle for GPU backends, so optimizations must
//! preserve every byte of output regardless of thread scheduling.

use super::frame::Viewport3D;
use super::prepare::prepare;
use super::raster::render;
use super::{
    Geometry3D, InstanceTransform, InstancingBuffer, Material3D, Node3D, PbrMaterial, Scene3D,
    Scene3DCamera, Scene3DLight, Transform3D,
};
use crate::camera3d::Material3D as AeMaterial3D;
use crate::mesh3d::{Quat, Vec3};
use crate::scene::Color;
use crate::scene3d::material::MatCapMaterial;

/// 128-bit deterministic fingerprint (FNV-1a 64-bit + split-mix polynomial 64-bit).
fn fingerprint(bytes: &[u8]) -> (u64, u64) {
    let mut fnv: u64 = 0xcbf2_9ce4_8422_2325;
    let mut poly: u64 = 0x9e37_79b9_7f4a_7c15;
    for &b in bytes {
        fnv ^= u64::from(b);
        fnv = fnv.wrapping_mul(0x0100_0000_01b3);
        poly = poly
            .wrapping_mul(0xbf58_476d_1ce4_e5b9)
            .wrapping_add(u64::from(b) + 1);
    }
    (fnv, poly)
}

fn lit_scene(shadows: bool) -> Scene3D {
    let camera = Scene3DCamera::perspective(
        Vec3::new(140.0, 190.0, 330.0),
        Vec3::new(0.0, 0.0, 0.0),
        40.0,
    );
    let mut scene = Scene3D::new().with_camera(camera);
    let at = |x: f32, y: f32, z: f32| Transform3D::from_translation(Vec3::new(x, y, z));

    let floor = Geometry3D::Plane {
        width: 420.0,
        height: 420.0,
        subdivisions: 4,
    };
    let paint = Material3D::pbr(Color::rgb(210, 210, 200), 0.0, 0.8);
    scene.add_node(Node3D::new(floor, paint).with_transform(at(0.0, -22.0, 0.0)));

    let spheres = (0..36u8)
        .map(|i| {
            let (row, column) = (i / 6, i % 6);
            InstanceTransform::new(
                Vec3::new(
                    f32::from(column) * 44.0 - 110.0,
                    0.0,
                    f32::from(row) * 44.0 - 110.0,
                ),
                Quat::IDENTITY,
                Vec3::new(1.0, 1.0, 1.0),
            )
            .with_color(Color::rgb(60 + 30 * column, 90, 220 - 25 * row))
        })
        .collect();
    let ball = Geometry3D::Sphere {
        radius: 14.0,
        rings: 16,
        sectors: 24,
    };
    let metal = Material3D::pbr(Color::WHITE, 0.3, 0.35);
    scene.add_node(Node3D::new(ball, metal).with_instancing(InstancingBuffer::new(spheres)));

    let torus = Geometry3D::Torus {
        r_major: 90.0,
        r_minor: 10.0,
        segs_major: 64,
        segs_minor: 24,
    };
    let gold = Material3D::pbr(Color::rgb(230, 180, 60), 1.0, 0.25);
    scene.add_node(Node3D::new(torus, gold).with_transform(at(0.0, 50.0, 0.0)));

    let glass = Geometry3D::Sphere {
        radius: 45.0,
        rings: 24,
        sectors: 32,
    };
    let tint = Material3D::pbr(Color::rgba(90, 170, 255, 110), 0.1, 0.15);
    scene.add_node(Node3D::new(glass, tint).with_transform(at(40.0, 40.0, 80.0)));

    let lines = Material3D::wireframe(Color::rgb(40, 230, 120), 1.5);
    let cage = Geometry3D::Cube { size: 110.0 };
    scene.add_node(Node3D::new(cage, lines).with_transform(at(-90.0, 35.0, 90.0)));

    let mut sun =
        Scene3DLight::directional(Vec3::new(-0.4, -1.0, -0.3), Color::rgb(255, 240, 220), 0.7);
    let mut lamp = Scene3DLight::point(
        Vec3::new(80.0, 90.0, 80.0),
        Color::rgb(130, 170, 255),
        1.2,
        500.0,
    );
    let mut spot = Scene3DLight::spot(
        Vec3::new(-120.0, 160.0, 60.0),
        Vec3::new(0.6, -1.0, -0.3),
        Color::WHITE,
        0.8,
        600.0,
        20.0,
        35.0,
    );
    scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.2));
    for light in [&mut sun, &mut lamp, &mut spot] {
        light.casts_shadows = shadows;
        scene.add_light(*light);
    }
    scene
}

fn extruded_text_scene() -> Scene3D {
    let mut scene = Scene3D::new().with_camera(Scene3DCamera::perspective(
        Vec3::new(80.0, 40.0, 280.0),
        Vec3::new(0.0, 0.0, 0.0),
        40.0,
    ));
    let letter_d = "M0 0H40C80 0 100 22 100 50S80 100 40 100H0Z \
                    M20 20V80H40C62 80 80 68 80 50S62 20 40 20Z";
    let frame_path = "M0 0H100V100H0Z M30 30V70H70V30Z";
    scene.add_node(
        Node3D::new(
            Geometry3D::ExtrudedPath {
                svg_path: letter_d.to_string(),
                depth: 24.0,
                bevel_radius: 4.0,
                bevel_segments: 6,
            },
            Material3D::pbr(Color::rgb(240, 140, 70), 0.2, 0.35),
        )
        .with_transform(Transform3D::from_translation_rotation_scale(
            Vec3::new(-65.0, 0.0, 0.0),
            Quat::from_euler(0.15, 0.3, 0.0),
            Vec3::new(1.0, 1.0, 1.0),
        )),
    );
    scene.add_node(
        Node3D::new(
            Geometry3D::ExtrudedPath {
                svg_path: frame_path.to_string(),
                depth: 18.0,
                bevel_radius: 3.0,
                bevel_segments: 4,
            },
            Material3D::pbr(Color::rgb(80, 170, 240), 0.6, 0.25),
        )
        .with_transform(Transform3D::from_translation_rotation_scale(
            Vec3::new(65.0, 0.0, 0.0),
            Quat::from_euler(-0.1, -0.25, 0.05),
            Vec3::new(1.0, 1.0, 1.0),
        )),
    );
    let mut sun = Scene3DLight::directional(Vec3::new(-0.3, -0.7, -0.8), Color::WHITE, 1.1);
    sun.casts_shadows = true;
    scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.25));
    scene.add_light(sun);
    scene
}

fn mixed_materials_and_transparency_scene() -> Scene3D {
    let mut scene = Scene3D::new().with_camera(Scene3DCamera::perspective(
        Vec3::new(90.0, 70.0, 220.0),
        Vec3::new(0.0, 0.0, 0.0),
        42.0,
    ));
    scene.add_node(
        Node3D::new(
            Geometry3D::Cylinder {
                radius: 28.0,
                height: 70.0,
                segments: 24,
            },
            Material3D::BlinnPhong(AeMaterial3D {
                ambient: 0.25,
                diffuse: 0.8,
                specular: 0.7,
                shininess: 32.0,
                accepts_lights: true,
                casts_shadows: true,
            }),
        )
        .with_transform(Transform3D::from_translation(Vec3::new(-45.0, 0.0, -20.0))),
    );
    scene.add_node(
        Node3D::new(
            Geometry3D::Cube { size: 46.0 },
            Material3D::MatCap(MatCapMaterial {
                texture: String::new(),
                tint: Color::rgb(220, 180, 90),
            }),
        )
        .with_transform(Transform3D::from_translation_rotation_scale(
            Vec3::new(40.0, -5.0, -10.0),
            Quat::from_euler(0.4, 0.7, 0.2),
            Vec3::new(1.0, 1.0, 1.0),
        )),
    );
    scene.add_node(
        Node3D::new(
            Geometry3D::Plane {
                width: 140.0,
                height: 100.0,
                subdivisions: 2,
            },
            Material3D::Pbr(
                PbrMaterial::new(Color::rgba(255, 80, 120, 110), 0.1, 0.3).double_sided(true),
            ),
        )
        .with_transform(Transform3D::from_translation_rotation_scale(
            Vec3::new(0.0, 10.0, 20.0),
            Quat::from_euler(1.2, 0.2, 0.1),
            Vec3::new(1.0, 1.0, 1.0),
        )),
    );
    scene.add_node(
        Node3D::new(
            Geometry3D::Cube { size: 60.0 },
            Material3D::unlit(Color::rgba(100, 220, 255, 90)),
        )
        .with_transform(Transform3D::from_translation(Vec3::new(0.0, 0.0, 35.0))),
    );
    scene.add_node(
        Node3D::new(
            Geometry3D::Cube { size: 78.0 },
            Material3D::wireframe(Color::rgba(255, 255, 80, 180), 2.0),
        )
        .with_transform(Transform3D::from_translation(Vec3::new(-10.0, 10.0, 25.0))),
    );
    let mut dir = Scene3DLight::directional(Vec3::new(-0.5, -1.0, -0.4), Color::WHITE, 0.9);
    dir.casts_shadows = true;
    scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.2));
    scene.add_light(dir);
    scene
}

fn ortho_dir_shadow_scene() -> Scene3D {
    let mut camera = Scene3DCamera::orthographic(
        Vec3::new(0.0, 300.0, 180.0),
        Vec3::new(0.0, 0.0, 0.0),
        120.0,
    );
    camera.up = Vec3::new(0.0, 1.0, 0.0);
    let mut scene = Scene3D::new().with_camera(camera);
    scene.add_node(Node3D::new(
        Geometry3D::Plane {
            width: 240.0,
            height: 240.0,
            subdivisions: 4,
        },
        Material3D::pbr(Color::rgb(200, 200, 200), 0.0, 0.9),
    ));
    scene.add_node(
        Node3D::new(
            Geometry3D::Torus {
                r_major: 45.0,
                r_minor: 14.0,
                segs_major: 32,
                segs_minor: 16,
            },
            Material3D::pbr(Color::rgb(70, 150, 230), 0.4, 0.3),
        )
        .with_transform(Transform3D::from_translation_rotation_scale(
            Vec3::new(0.0, 28.0, 0.0),
            Quat::from_euler(0.6, 0.4, 0.0),
            Vec3::new(1.0, 1.0, 1.0),
        )),
    );
    let mut sun = Scene3DLight::directional(Vec3::new(0.5, -1.0, -0.3), Color::WHITE, 1.0);
    sun.casts_shadows = true;
    scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.15));
    scene.add_light(sun);
    scene
}

fn cases() -> Vec<(&'static str, Scene3D, Viewport3D, (u64, u64))> {
    vec![
        (
            "lit_no_shadows_320x180",
            lit_scene(false),
            Viewport3D::full(320, 180),
            (0x0de1_6009_d50b_8356, 0xab45_12c1_7290_4c78),
        ),
        (
            "lit_shadows_320x180",
            lit_scene(true),
            Viewport3D::full(320, 180),
            (0x201a_ecc7_7b3f_198d, 0x9d35_308d_eae4_9d31),
        ),
        (
            "lit_shadows_cropped",
            lit_scene(true),
            Viewport3D {
                width: 640,
                height: 360,
                crop_x: 110,
                crop_y: 70,
                crop_width: 220,
                crop_height: 150,
            },
            (0xdfd4_9f3a_5125_5b6b, 0x23c3_bf8b_49c1_4561),
        ),
        (
            "extruded_text_320x180",
            extruded_text_scene(),
            Viewport3D::full(320, 180),
            (0x8558_841c_1941_934c, 0x291d_78ec_e1bc_3abe),
        ),
        (
            "mixed_materials_320x180",
            mixed_materials_and_transparency_scene(),
            Viewport3D::full(320, 180),
            (0xe48b_adde_5dbe_8a58, 0xdd01_f6a5_ae85_35dc),
        ),
        (
            "ortho_dir_shadow_256x192",
            ortho_dir_shadow_scene(),
            Viewport3D::full(256, 192),
            (0x8dd0_f97e_ddc7_2de4, 0xe8eb_712b_6186_e88c),
        ),
    ]
}

#[test]
fn frame_hashes_are_bit_exact_across_thread_counts() {
    let pool1 = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .expect("pool 1");
    let pool2 = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .expect("pool 2");
    let pool4 = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .build()
        .expect("pool 4");

    for (name, scene, viewport, expected) in cases() {
        let frame = prepare(&scene, &viewport);
        let default_bytes = render(&frame);
        let default_hash = fingerprint(&default_bytes);
        let h1 = fingerprint(&pool1.install(|| render(&frame)));
        let h2 = fingerprint(&pool2.install(|| render(&frame)));
        let h4 = fingerprint(&pool4.install(|| render(&frame)));
        assert_eq!(default_hash, h1, "{name}: default vs 1 thread");
        assert_eq!(default_hash, h2, "{name}: default vs 2 threads");
        assert_eq!(default_hash, h4, "{name}: default vs 4 threads");
        assert_eq!(
            default_hash, expected,
            "{name}: hash mismatch (got {default_hash:#018x?}, expected {expected:#018x?})"
        );
    }
}
