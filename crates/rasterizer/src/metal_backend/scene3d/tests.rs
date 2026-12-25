//! Parity of the Metal Scene3D pass with the CPU reference (`scene3d::raster`), and of the
//! Metal executor with the CPU frame renderer.

use super::*;
use crate::backend::{FrameConfig, RasterizerBackend};
use crate::mesh3d::{Quat, Vec3};
use crate::render_ir::{lower_scene_to_plan, ExecutionPlan, LowerOptions, PassOp, RenderExecutor};
use crate::scene::{Color, Scene, SceneNode, Transform2D};
use crate::scene3d::raster;
use crate::scene3d::{
    Geometry3D, InstanceTransform, InstancingBuffer, Material3D, Node3D, PbrMaterial,
    Scene3DBackground, Scene3DCamera, Scene3DLight, Transform3D,
};
use crate::tiny_skia_backend::TinySkiaBackend;
use crate::MetalComputeExecutor;
use metal::MTLCommandBufferStatus;
use std::f32::consts::FRAC_PI_2;

const WIDTH: u32 = 240;
const HEIGHT: u32 = 180;

/// `None`, with a note, on machines without a Metal device.
fn executor() -> Option<MetalComputeExecutor> {
    if Device::system_default().is_none() {
        eprintln!("skipping: no Metal device");
        return None;
    }
    Some(MetalComputeExecutor::new().expect("Metal executor"))
}

// ---------------------------------------------------------------------------
// Comparison
// ---------------------------------------------------------------------------

/// Differences between two RGBA8 images of the same size.
#[derive(Debug)]
struct Diff {
    max: u8,
    /// Mean absolute difference per channel.
    mean: f64,
    /// Pixels with a channel more than [`ROUNDING`] apart.
    outliers: usize,
    pixels: usize,
}

/// Rounding differences between fixed-function and CPU quantisation, blending and resolve.
const ROUNDING: u8 = 2;
/// Largest mean channel difference of a 3D viewport.
const VIEWPORT_MEAN: f64 = 0.05;
/// The same for whole frames, whose 2D compositing rounds differently too.
const FRAME_MEAN: f64 = 0.1;

fn diff(a: &[u8], b: &[u8]) -> Diff {
    assert_eq!(a.len(), b.len());
    let mut max = 0;
    let mut sum = 0u64;
    let mut outliers = 0;
    for (p, q) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
        let worst = (0..4).map(|i| p[i].abs_diff(q[i])).max().unwrap_or(0);
        max = max.max(worst);
        sum += (0..4).map(|i| u64::from(p[i].abs_diff(q[i]))).sum::<u64>();
        outliers += usize::from(worst > ROUNDING);
    }
    Diff {
        max,
        mean: sum as f64 / a.len() as f64,
        outliers,
        pixels: a.len() / 4,
    }
}

/// At most 0.05% of the pixels may differ by more than [`ROUNDING`], and the mean difference
/// is bounded. Measured on an Apple M4 Pro:
///
/// - 3D viewports: at most 1 per channel and a mean of at most 0.0015, except 2 pixels of one
///   cropped viewport (0.009% of it, at most 37 apart). That fits one sample on an edge
///   falling on the other side: the crop is baked into the projection, so vertices round
///   differently before they snap to the subpixel grid.
/// - whole frames: a mean of at most 0.036, from 2D compositing.
///
/// The margins are for the rounding and snapping of other GPUs. The largest difference of a
/// single pixel is not bounded, because one edge sample can flip it a long way.
fn assert_close(name: &str, d: &Diff, max_mean: f64) {
    let few_outliers = d.outliers * 2000 <= d.pixels;
    assert!(few_outliers && d.mean <= max_mean, "{name}: {d:?}");
}

/// Draw `frame` with `scene3d` into a fresh texture and read it back.
fn draw_metal(
    executor: &MetalComputeExecutor,
    scene3d: &MetalScene3d,
    frame: &Scene3DFrame,
) -> Vec<u8> {
    let target = executor.new_shared_texture(frame.width, frame.height, COLOR_FORMAT);
    let cmd = executor.queue.new_command_buffer();
    scene3d
        .encode_frame(&executor.device, cmd, &target, frame)
        .expect("encode");
    cmd.commit();
    cmd.wait_until_completed();
    assert_eq!(cmd.status(), MTLCommandBufferStatus::Completed);
    executor.readback_rgba(&target, frame.width, frame.height)
}

/// Compare a scene drawn in a full `WIDTH × HEIGHT` viewport.
fn assert_parity(executor: &MetalComputeExecutor, name: &str, scene: &Scene3D) {
    assert_viewport_parity(executor, name, scene, Viewport3D::full(WIDTH, HEIGHT));
}

/// Compare the crop of `viewport` as the CPU and Metal draw it.
fn assert_viewport_parity(
    executor: &MetalComputeExecutor,
    name: &str,
    scene: &Scene3D,
    viewport: Viewport3D,
) {
    let frame = prepare(scene, &viewport);
    let cpu = raster::render(&frame);
    // Guard against comparing two empty images.
    let drawn = cpu.chunks_exact(4).filter(|p| *p != frame.clear).count();
    assert!(
        drawn * 50 > cpu.len() / 4,
        "{name}: only {drawn} pixels drawn"
    );
    let metal = draw_metal(executor, &executor.scene3d, &frame);
    let d = diff(&cpu, &metal);
    eprintln!("{name}: {d:?}");
    assert_close(name, &d, VIEWPORT_MEAN);
}

// ---------------------------------------------------------------------------
// Scenes
// ---------------------------------------------------------------------------

fn v(x: f32, y: f32, z: f32) -> Vec3 {
    Vec3::new(x, y, z)
}

fn at(geometry: Geometry3D, material: Material3D, position: Vec3) -> Node3D {
    Node3D::new(geometry, material).with_transform(Transform3D::from_translation(position))
}

fn turned(geometry: Geometry3D, material: Material3D, position: Vec3, turn: Quat) -> Node3D {
    Node3D::new(geometry, material).with_transform(Transform3D::from_translation_rotation_scale(
        position,
        turn,
        v(1.0, 1.0, 1.0),
    ))
}

fn sphere(radius: f32) -> Geometry3D {
    Geometry3D::Sphere {
        radius,
        rings: 24,
        sectors: 32,
    }
}

fn torus(r_major: f32, r_minor: f32) -> Geometry3D {
    Geometry3D::Torus {
        r_major,
        r_minor,
        segs_major: 32,
        segs_minor: 16,
    }
}

fn plane(side: f32) -> Geometry3D {
    Geometry3D::Plane {
        width: side,
        height: side,
        subdivisions: 2,
    }
}

/// An empty scene seen from the front and slightly above.
fn stage() -> Scene3D {
    Scene3D::new()
        .with_camera(Scene3DCamera::perspective(
            v(40.0, 80.0, 220.0),
            v(0.0, -5.0, 0.0),
            42.0,
        ))
        .with_background(Scene3DBackground::Solid {
            color: Color::rgb(18, 22, 30),
        })
}

/// One light of every kind, without shadows.
fn studio_lights(scene: &mut Scene3D) {
    scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.25));
    scene.add_light(Scene3DLight::directional(
        v(-0.5, -1.0, -0.6),
        Color::rgb(255, 244, 230),
        1.1,
    ));
    scene.add_light(Scene3DLight::point(
        v(-80.0, 40.0, 60.0),
        Color::rgb(120, 170, 255),
        1.5,
        400.0,
    ));
    scene.add_light(Scene3DLight::spot(
        v(90.0, 150.0, 40.0),
        v(-0.5, -1.0, -0.25),
        Color::rgb(255, 160, 90),
        2.0,
        600.0,
        14.0,
        28.0,
    ));
}

fn pbr_scene() -> Scene3D {
    let mut scene = stage();
    studio_lights(&mut scene);
    scene.add_node(at(
        plane(260.0),
        Material3D::pbr(Color::rgb(150, 150, 160), 0.0, 0.8),
        v(0.0, -40.0, 0.0),
    ));
    scene.add_node(at(
        sphere(28.0),
        Material3D::pbr(Color::rgb(255, 196, 60), 1.0, 0.18),
        v(-55.0, -12.0, 10.0),
    ));
    scene.add_node(turned(
        Geometry3D::Cube { size: 40.0 },
        Material3D::pbr(Color::rgb(70, 160, 255), 0.1, 0.55),
        v(10.0, -16.0, 30.0),
        Quat::from_euler(0.3, 0.7, 0.0),
    ));
    scene.add_node(turned(
        torus(30.0, 9.0),
        Material3D::pbr(Color::rgb(220, 80, 60), 0.7, 0.35),
        v(55.0, 5.0, -20.0),
        Quat::from_euler(1.1, 0.2, 0.3),
    ));
    scene.add_node(at(
        Geometry3D::Cylinder {
            radius: 14.0,
            height: 50.0,
            segments: 24,
        },
        Material3D::Pbr(
            PbrMaterial::new(Color::rgb(40, 40, 48), 0.0, 0.3)
                .with_emissive(Color::rgb(60, 220, 140), 0.6),
        ),
        v(-5.0, -15.0, -50.0),
    ));
    scene.add_node(at(
        sphere(13.0),
        Material3D::matcap("unused.png", Color::rgb(200, 120, 220)),
        v(70.0, -27.0, 45.0),
    ));
    scene
}

fn instancing_scene() -> Scene3D {
    let mut scene = stage();
    studio_lights(&mut scene);
    let grid = (0..18u8)
        .map(|i| {
            let (column, row) = (f32::from(i % 6), f32::from(i / 6));
            InstanceTransform::new(
                v(column * 30.0 - 75.0, -35.0 + row * 9.0, row * 34.0 - 40.0),
                Quat::from_euler(0.2 * f32::from(i), 0.35 * f32::from(i), 0.0),
                v(1.0, 1.0 + 0.15 * f32::from(i % 3), 1.0),
            )
            .with_color(Color::rgb(40 + i * 11, 220 - i * 9, 90 + i * 7))
        })
        .collect();
    scene.add_node(
        Node3D::new(
            Geometry3D::Cube { size: 16.0 },
            Material3D::pbr(Color::WHITE, 0.2, 0.45),
        )
        .with_instancing(InstancingBuffer::new(grid)),
    );
    // Mirroring instances turn their front faces clockwise on screen.
    let mirrored = [(-45.0, -1.0, 1.0), (0.0, 1.0, -1.0), (45.0, -1.0, 1.0)]
        .map(|(x, sx, sy)| {
            InstanceTransform::new(
                v(x, 28.0, 0.0),
                Quat::from_euler(1.0, 0.4, x * 0.02),
                v(sx, sy, 1.0),
            )
        })
        .to_vec();
    scene.add_node(
        Node3D::new(
            torus(16.0, 6.0),
            Material3D::pbr(Color::rgb(240, 130, 50), 0.5, 0.3),
        )
        .with_instancing(InstancingBuffer::new(mirrored)),
    );
    scene.add_node(
        at(
            sphere(7.0),
            Material3D::pbr(Color::rgb(120, 200, 255), 0.0, 0.5),
            v(0.0, -10.0, 0.0),
        )
        .with_instancing(InstancingBuffer::ring(14, 90.0)),
    );
    scene
}

fn transparency_scene() -> Scene3D {
    let mut scene = stage();
    scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.35));
    scene.add_light(Scene3DLight::directional(
        v(-0.3, -0.8, -1.0),
        Color::WHITE,
        1.0,
    ));
    scene.add_light(Scene3DLight::point(
        v(60.0, 40.0, 80.0),
        Color::rgb(255, 210, 160),
        1.2,
        400.0,
    ));
    scene.add_node(at(
        plane(240.0),
        Material3D::pbr(Color::rgb(130, 140, 150), 0.0, 0.7),
        v(0.0, -45.0, 0.0),
    ));
    scene.add_node(at(
        sphere(18.0),
        Material3D::pbr(Color::rgb(250, 90, 60), 0.2, 0.4),
        v(-35.0, -15.0, 0.0),
    ));
    scene.add_node(turned(
        Geometry3D::Cube { size: 55.0 },
        Material3D::Pbr(
            PbrMaterial::new(Color::rgba(90, 180, 255, 90), 0.0, 0.3).double_sided(true),
        ),
        v(-35.0, -15.0, 0.0),
        Quat::from_euler(0.2, 0.6, 0.0),
    ));
    scene.add_node(
        at(
            sphere(16.0),
            Material3D::pbr(Color::rgba(120, 255, 140, 120), 0.0, 0.25),
            v(40.0, -10.0, 0.0),
        )
        .with_instancing(InstancingBuffer::grid_3d(2, 1, 3, 22.0)),
    );
    // A double-sided wall seen from behind, so its normal flips, and a translucent quad.
    scene.add_node(turned(
        plane(70.0),
        Material3D::Pbr(PbrMaterial::new(Color::rgb(230, 220, 90), 0.0, 0.6).double_sided(true)),
        v(20.0, 0.0, -60.0),
        Quat::from_axis_angle(v(1.0, 0.0, 0.0), -FRAC_PI_2),
    ));
    scene.add_node(turned(
        plane(50.0),
        Material3D::unlit(Color::rgba(255, 60, 200, 100)),
        v(15.0, 10.0, 45.0),
        Quat::from_axis_angle(v(1.0, 0.0, 0.0), FRAC_PI_2),
    ));
    let mirrored = InstanceTransform::new(
        v(5.0, 35.0, 10.0),
        Quat::from_euler(1.2, 0.3, 0.0),
        v(-1.0, 1.0, 1.0),
    );
    scene.add_node(
        Node3D::new(
            torus(24.0, 8.0),
            Material3D::Pbr(
                PbrMaterial::new(Color::rgba(255, 255, 255, 140), 0.6, 0.2).double_sided(true),
            ),
        )
        .with_instancing(InstancingBuffer::new(vec![mirrored])),
    );
    scene
}

fn unlit_scene() -> Scene3D {
    let mut scene = stage().with_background(Scene3DBackground::Transparent);
    scene.add_node(turned(
        Geometry3D::Cube { size: 55.0 },
        Material3D::unlit(Color::rgb(230, 60, 90)),
        v(-40.0, 0.0, 0.0),
        Quat::from_euler(0.4, 0.5, 0.1),
    ));
    scene.add_node(at(
        sphere(30.0),
        Material3D::unlit(Color::rgba(50, 200, 120, 255)),
        v(30.0, -5.0, -20.0),
    ));
    scene.add_node(turned(
        torus(36.0, 10.0),
        Material3D::unlit(Color::rgba(80, 120, 255, 150)),
        v(10.0, 5.0, 30.0),
        Quat::from_euler(1.0, 0.0, 0.3),
    ));
    scene
}

fn blinn_scene() -> Scene3D {
    let mut scene = stage();
    studio_lights(&mut scene);
    let surface = |shininess: f32, accepts_lights: bool| {
        Material3D::BlinnPhong(crate::camera3d::Material3D {
            ambient: 0.25,
            diffuse: 0.7,
            specular: 0.6,
            shininess,
            accepts_lights,
            casts_shadows: true,
        })
    };
    let tinted = |node: Node3D, color: Color| {
        node.with_instancing(InstancingBuffer::new(vec![
            InstanceTransform::default().with_color(color)
        ]))
    };
    scene.add_node(tinted(
        at(plane(260.0), surface(8.0, true), v(0.0, -40.0, 0.0)),
        Color::rgb(160, 160, 170),
    ));
    scene.add_node(tinted(
        at(sphere(30.0), surface(48.0, true), v(-45.0, -8.0, 0.0)),
        Color::rgb(220, 90, 70),
    ));
    scene.add_node(tinted(
        turned(
            torus(30.0, 10.0),
            surface(200.0, true),
            v(35.0, 0.0, -10.0),
            Quat::from_euler(1.0, 0.3, 0.2),
        ),
        Color::rgb(70, 130, 230),
    ));
    scene.add_node(tinted(
        at(
            Geometry3D::Cube { size: 24.0 },
            surface(1.0, false),
            v(5.0, -28.0, 55.0),
        ),
        Color::rgb(240, 240, 100),
    ));
    scene
}

fn wireframe_scene() -> Scene3D {
    let mut scene = stage();
    scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.3));
    scene.add_light(Scene3DLight::directional(
        v(-0.4, -0.7, -1.0),
        Color::WHITE,
        0.9,
    ));
    scene.add_node(at(
        sphere(26.0),
        Material3D::pbr(Color::rgb(200, 90, 90), 0.0, 0.6),
        v(-30.0, 0.0, 0.0),
    ));
    scene.add_node(turned(
        Geometry3D::Cube { size: 58.0 },
        Material3D::wireframe(Color::rgb(80, 255, 120), 2.0),
        v(-30.0, 0.0, 0.0),
        Quat::from_euler(0.3, 0.5, 0.0),
    ));
    scene.add_node(at(
        Geometry3D::Sphere {
            radius: 30.0,
            rings: 10,
            sectors: 14,
        },
        Material3D::wireframe(Color::WHITE, 1.0),
        v(45.0, -5.0, 0.0),
    ));
    scene.add_node(turned(
        torus(45.0, 12.0),
        Material3D::wireframe(Color::rgba(90, 160, 255, 140), 3.5),
        v(0.0, 0.0, 10.0),
        Quat::from_euler(1.2, 0.0, 0.2),
    ));
    scene
}

/// A floor with objects above it, lit by `light`.
fn shadow_scene(lights: &[Scene3DLight]) -> Scene3D {
    let mut scene = Scene3D::new()
        .with_camera(Scene3DCamera::perspective(
            v(0.0, 170.0, 190.0),
            v(0.0, -20.0, 0.0),
            42.0,
        ))
        .with_background(Scene3DBackground::Solid {
            color: Color::rgb(10, 10, 14),
        });
    scene.add_node(at(
        plane(280.0),
        Material3D::pbr(Color::rgb(220, 220, 220), 0.0, 0.9),
        v(0.0, -35.0, 0.0),
    ));
    scene.add_node(turned(
        Geometry3D::Cube { size: 30.0 },
        Material3D::pbr(Color::rgb(90, 170, 250), 0.0, 0.5),
        v(-35.0, 0.0, 0.0),
        Quat::from_euler(0.4, 0.6, 0.0),
    ));
    scene.add_node(turned(
        torus(22.0, 7.0),
        Material3D::pbr(Color::rgb(250, 140, 70), 0.4, 0.4),
        v(40.0, 5.0, -10.0),
        Quat::from_euler(0.5, 0.0, 0.4),
    ));
    scene.add_node(at(
        sphere(14.0),
        Material3D::BlinnPhong(Default::default()),
        v(5.0, -12.0, 45.0),
    ));
    scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.2));
    for &light in lights {
        let mut light = light;
        light.casts_shadows = true;
        scene.add_light(light);
    }
    scene
}

fn directional_shadow() -> Scene3DLight {
    Scene3DLight::directional(v(-0.6, -1.0, -0.35), Color::WHITE, 1.0)
}

fn spot_shadow() -> Scene3DLight {
    Scene3DLight::spot(
        v(-60.0, 130.0, 70.0),
        v(0.4, -1.0, -0.45),
        Color::rgb(255, 230, 200),
        3.0,
        700.0,
        25.0,
        42.0,
    )
}

fn point_shadow() -> Scene3DLight {
    Scene3DLight::point(v(5.0, 70.0, 10.0), Color::rgb(210, 230, 255), 2.5, 500.0)
}

/// Quads and cubes seen by an orthographic camera, one world unit per pixel.
fn ortho_scene() -> Scene3D {
    let mut scene = Scene3D::new().with_camera(Scene3DCamera::orthographic(
        v(0.0, 0.0, 500.0),
        v(0.0, 0.0, 0.0),
        HEIGHT as f32 / 2.0,
    ));
    scene.add_light(Scene3DLight::default());
    scene.add_node(turned(
        Geometry3D::Cube { size: 70.0 },
        Material3D::pbr(Color::rgb(200, 200, 90), 0.3, 0.3),
        v(-50.0, 0.0, 0.0),
        Quat::from_euler(0.6, 0.8, 0.0),
    ));
    scene.add_node(turned(
        plane(80.0),
        Material3D::pbr(Color::rgb(90, 200, 200), 0.0, 0.4),
        v(50.0, 0.0, 0.0),
        Quat::from_axis_angle(v(1.0, 0.0, 0.0), FRAC_PI_2),
    ));
    scene
}

// ---------------------------------------------------------------------------
// 3D surfaces
// ---------------------------------------------------------------------------

/// Modelled in metres, as scene documents are, with light ranges below one unit.
fn short_range_scene() -> Scene3D {
    let mut scene = Scene3D::new().with_camera(Scene3DCamera::perspective(
        v(0.0, 1.1, 1.4),
        v(0.0, 0.0, 0.0),
        40.0,
    ));
    let white = Material3D::pbr(Color::WHITE, 0.0, 1.0);
    scene.add_node(at(plane(2.0), white, v(0.0, 0.0, 0.0)));
    let ball = Material3D::pbr(Color::rgb(200, 90, 60), 0.0, 0.6);
    scene.add_node(at(sphere(0.15), ball, v(0.0, 0.15, 0.0)));
    scene.add_light(Scene3DLight::point(
        v(-0.3, 0.45, 0.2),
        Color::WHITE,
        2.0,
        0.8,
    ));
    scene.add_light(Scene3DLight::spot(
        v(0.4, 0.6, 0.3),
        v(-0.5, -1.0, -0.4),
        Color::rgb(120, 170, 255),
        3.0,
        0.9,
        20.0,
        35.0,
    ));
    scene
}

#[test]
fn surfaces_and_wireframes_match_the_cpu_reference() {
    let Some(executor) = executor() else {
        return;
    };
    let mut unlit_pbr = pbr_scene();
    unlit_pbr.lights.clear();
    for (name, scene) in [
        ("pbr", pbr_scene()),
        ("instancing", instancing_scene()),
        ("transparency", transparency_scene()),
        ("unlit", unlit_scene()),
        ("blinn_phong", blinn_scene()),
        ("wireframe", wireframe_scene()),
        ("no_lights", unlit_pbr),
        ("orthographic", ortho_scene()),
        ("short_range_lights", short_range_scene()),
    ] {
        assert_parity(&executor, name, &scene);
    }
}

#[test]
fn shadows_match_the_cpu_reference() {
    let Some(executor) = executor() else {
        return;
    };
    let all = [directional_shadow(), spot_shadow(), point_shadow()];
    for (name, lights) in [
        ("directional_shadow", &all[..1]),
        ("spot_shadow", &all[1..2]),
        ("point_shadow", &all[2..]),
        ("mixed_shadows", &all[..]),
    ] {
        let scene = shadow_scene(lights);
        assert_parity(&executor, name, &scene);
    }
}

#[test]
fn crops_of_large_viewports_match_the_cpu_reference() {
    let Some(executor) = executor() else {
        return;
    };
    let crop = |width, height, crop_x, crop_y| Viewport3D {
        width,
        height,
        crop_x,
        crop_y,
        crop_width: WIDTH,
        crop_height: HEIGHT,
    };
    for (name, scene, viewport) in [
        ("crop_small", instancing_scene(), crop(320, 240, 37, 21)),
        ("crop_8k", pbr_scene(), crop(7680, 4320, 2000, 2100)),
        (
            "crop_8k_wireframe",
            wireframe_scene(),
            crop(7680, 4320, 2600, 1900),
        ),
    ] {
        assert_viewport_parity(&executor, name, &scene, viewport);
    }
}

#[test]
fn pooled_targets_serve_changing_sizes_and_shadow_layers() {
    let Some(executor) = executor() else {
        return;
    };
    let small = Viewport3D::full(160, 120);
    let large = Viewport3D::full(WIDTH, HEIGHT);
    for (name, scene, viewport) in [
        ("pool_spot", shadow_scene(&[spot_shadow()]), large),
        (
            "pool_point_more_layers",
            shadow_scene(&[point_shadow()]),
            small,
        ),
        (
            "pool_spot_fewer_layers",
            shadow_scene(&[spot_shadow()]),
            large,
        ),
        (
            "pool_directional_large_maps",
            shadow_scene(&[directional_shadow()]),
            small,
        ),
        ("pool_point_again", shadow_scene(&[point_shadow()]), large),
    ] {
        assert_viewport_parity(&executor, name, &scene, viewport);
    }
    let targets = executor.scene3d.targets.lock().expect("targets");
    let mut sizes: Vec<_> = targets.msaa.iter().map(|msaa| msaa.size).collect();
    sizes.sort_unstable();
    assert_eq!(sizes, [[160, 120], [WIDTH, HEIGHT]]);
    // Ordinary frames keep their MSAA samples in tile memory where the GPU can.
    let Some(Ok(state)) = executor.scene3d.state.get() else {
        panic!("no Scene3D state");
    };
    assert!(targets
        .msaa
        .iter()
        .all(|msaa| msaa.memoryless == state.memoryless));
    let mut shadows: Vec<_> = targets.shadows.iter().map(|a| (a.side, a.layers)).collect();
    shadows.sort_unstable();
    assert_eq!(shadows, [(1024, 6), (2048, 1)]);
}

#[test]
fn private_msaa_targets_draw_the_same_image() {
    let Some(executor) = executor() else {
        return;
    };
    let private = MetalScene3d::default();
    let mut state = State::new(&executor.device).expect("state");
    state.memoryless = false;
    assert!(private.state.set(Ok(state)).is_ok());
    let frame = prepare(&transparency_scene(), &Viewport3D::full(WIDTH, HEIGHT));
    let backed = draw_metal(&executor, &private, &frame);
    let memoryless = draw_metal(&executor, &executor.scene3d, &frame);
    let d = diff(&backed, &memoryless);
    assert_eq!(d.max, 0, "{d:?}");
}

/// 64 000 spheres of 1 536 triangles.
fn dense_scene() -> Scene3D {
    let mut scene = stage();
    studio_lights(&mut scene);
    scene.add_node(
        Node3D::new(
            sphere(1.2),
            Material3D::pbr(Color::rgb(200, 150, 90), 0.2, 0.5),
        )
        .with_instancing(InstancingBuffer::grid_3d(80, 40, 20, 1.5)),
    );
    scene
}

/// The command buffer fails if this much geometry is drawn into memoryless targets.
#[test]
fn very_dense_geometry_draws_into_backed_targets() {
    let Some(executor) = executor() else {
        return;
    };
    let frame = prepare(&dense_scene(), &Viewport3D::full(3840, 2160));
    assert!(triangles(&frame) > 90_000_000);
    // `draw_metal` checks that the command buffer completed.
    let image = draw_metal(&executor, &executor.scene3d, &frame);
    assert!(image.chunks_exact(4).any(|p| p != frame.clear));
    let targets = executor.scene3d.targets.lock().expect("targets");
    assert!(targets.msaa.iter().all(|msaa| !msaa.memoryless));
}

/// The GPU leaves the targets of a command buffer it gives up on half drawn. The frame must
/// then fail instead of returning that image.
#[test]
fn a_failed_command_buffer_is_an_error() {
    let Some(executor) = executor() else {
        return;
    };
    // Draw the dense pass into memoryless targets after all, which overflows the tiler.
    let mut state = State::new(&executor.device).expect("state");
    state.max_memoryless_triangles = u64::MAX;
    assert!(executor.scene3d.state.set(Ok(state)).is_ok());

    let mut canvas = Scene::new();
    canvas.push(SceneNode::Scene3D {
        x: 0.0,
        y: 0.0,
        w: 3840.0,
        h: 2160.0,
        scene: Box::new(dense_scene()),
        opacity: 1.0,
    });
    let config = FrameConfig::new(3840, 2160, 0, 30.0);
    match executor.render_frame(&canvas, &config) {
        Err(error) => assert!(error.to_string().contains("did not complete"), "{error}"),
        // A GPU with room for the whole pass completes it, and then the frame is whole.
        Ok(image) => {
            let frame = prepare(&dense_scene(), &Viewport3D::full(3840, 2160));
            let backed = draw_metal(&executor, &MetalScene3d::default(), &frame);
            let d = diff(&backed, image.as_raw());
            assert_eq!(d.outliers, 0, "{d:?}");
        }
    }
}

#[test]
fn a_target_of_the_wrong_size_is_rejected() {
    let Some(executor) = executor() else {
        return;
    };
    let target = executor.new_shared_texture(32, 32, COLOR_FORMAT);
    let cmd = executor.queue.new_command_buffer();
    let result = executor.scene3d.encode(
        &executor.device,
        cmd,
        &target,
        &pbr_scene(),
        &Viewport3D::full(64, 32),
    );
    assert_eq!(
        result,
        Err("3D viewport does not match its target".to_string())
    );
}

// ---------------------------------------------------------------------------
// Frames through the executor
// ---------------------------------------------------------------------------

const CANVAS: (u32, u32) = (256, 192);

fn rect(x: f32, y: f32, w: f32, h: f32, fill: Color) -> SceneNode {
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

fn viewport_node(x: f32, y: f32, scene: Scene3D, opacity: f32) -> SceneNode {
    SceneNode::Scene3D {
        x,
        y,
        w: WIDTH as f32,
        h: HEIGHT as f32,
        scene: Box::new(scene),
        opacity,
    }
}

fn lower(executor: &MetalComputeExecutor, canvas: &Scene, config: &FrameConfig) -> ExecutionPlan {
    let caps = <MetalComputeExecutor as RenderExecutor>::capabilities(executor);
    let options = LowerOptions {
        max_texture_dimension_2d: caps.max_texture_dimension_2d,
        capabilities: caps.flags,
        msaa_samples: 1,
    };
    lower_scene_to_plan(canvas, config, &options).expect("plan")
}

/// Render `nodes` through the Metal executor and the CPU frame renderer, checking that the
/// plan draws `viewports` 3D viewports natively and needs no CPU island.
fn assert_frame_parity(
    executor: &MetalComputeExecutor,
    name: &str,
    nodes: Vec<SceneNode>,
    viewports: usize,
) {
    let mut canvas = Scene::new();
    for node in nodes {
        canvas.push(node);
    }
    let config = FrameConfig::new(CANVAS.0, CANVAS.1, 0, 30.0);
    let plan = lower(executor, &canvas, &config);
    let count = |matches: fn(&PassOp) -> bool| {
        plan.graph
            .passes
            .iter()
            .filter(|pass| matches(&pass.op))
            .count()
    };
    assert_eq!(
        count(|op| matches!(op, PassOp::CpuIsland { .. })),
        0,
        "{name}"
    );
    assert_eq!(
        count(|op| matches!(op, PassOp::Scene3D { .. })),
        viewports,
        "{name}"
    );

    let (metal, report) = executor.execute_plan(&plan, &config).expect("Metal frame");
    assert_eq!(report.cpu_island_passes, 0, "{name}");
    assert_eq!(executor.cpu_raster2d_passes(), 0, "{name}");
    let cpu = TinySkiaBackend::headless()
        .render_frame(&canvas, &config)
        .expect("CPU frame");
    let d = diff(cpu.as_raw(), metal.as_raw());
    eprintln!("{name}: {d:?}");
    assert_close(name, &d, FRAME_MEAN);
}

#[test]
fn frames_with_viewports_match_the_cpu_renderer() {
    let Some(executor) = executor() else {
        return;
    };
    let background = || rect(0.0, 0.0, 256.0, 192.0, Color::rgb(40, 60, 90));
    let overlay = || rect(12.0, 140.0, 80.0, 30.0, Color::rgba(250, 250, 250, 200));
    assert_frame_parity(
        &executor,
        "off_canvas",
        vec![
            background(),
            viewport_node(-70.0, 60.0, pbr_scene(), 1.0),
            overlay(),
            viewport_node(150.0, -100.0, shadow_scene(&[spot_shadow()]), 1.0),
        ],
        2,
    );
    assert_frame_parity(
        &executor,
        "translucent_group",
        vec![
            background(),
            SceneNode::Group {
                transform: Transform2D::translate(12.0, 8.0),
                opacity: 0.5,
                children: vec![
                    rect(4.0, 4.0, 60.0, 60.0, Color::rgb(240, 200, 40)),
                    viewport_node(0.0, 0.0, transparency_scene(), 0.8),
                    rect(100.0, 90.0, 90.0, 40.0, Color::rgb(30, 220, 120)),
                ],
            },
            overlay(),
        ],
        1,
    );
    // A transparent background composites the 3D surface over the canvas behind it.
    assert_frame_parity(
        &executor,
        "transparent_background",
        vec![background(), viewport_node(8.0, 6.0, unlit_scene(), 1.0)],
        1,
    );
}

#[test]
fn a_viewport_larger_than_the_device_limit_is_an_error() {
    let Some(executor) = executor() else {
        return;
    };
    // The limit is checked first, so this target is never drawn into.
    let target = executor.new_shared_texture(1, 1, COLOR_FORMAT);
    let cmd = executor.queue.new_command_buffer();
    for (width, height) in [(MAX_DIMENSION + 1, 1), (1, MAX_DIMENSION + 1)] {
        let frame = prepare(&Scene3D::new(), &Viewport3D::full(width, height));
        let error = executor
            .scene3d
            .encode_frame(&executor.device, cmd, &target, &frame)
            .expect_err("oversized viewport");
        assert!(error.contains("limit"), "{width}x{height}: {error}");
    }
}

/// Render a scene whose viewport shares a translucent layer, so it costs a bounded CPU
/// island, and check the Metal frame against the CPU one.
fn assert_island_parity(executor: &MetalComputeExecutor, name: &str, children: Vec<SceneNode>) {
    let canvas = Scene {
        nodes: vec![
            rect(0.0, 0.0, 256.0, 192.0, Color::rgb(40, 60, 90)),
            SceneNode::Layer {
                opacity: 0.6,
                blend_mode: crate::scene::BlendMode::Normal,
                clip: None,
                mask: None,
                mask_mode: Default::default(),
                filters: Vec::new(),
                shadow: None,
                children,
            },
        ],
    };
    let config = FrameConfig::new(CANVAS.0, CANVAS.1, 0, 30.0);
    let plan = lower(executor, &canvas, &config);
    let islands = plan
        .graph
        .passes
        .iter()
        .filter(|pass| {
            matches!(
                pass.op,
                PassOp::CpuIsland {
                    bounds: Some(_),
                    ..
                }
            )
        })
        .count();
    assert_eq!(islands, 1, "{name}");
    let (metal, _) = executor.execute_plan(&plan, &config).expect("Metal frame");
    let cpu = TinySkiaBackend::headless()
        .render_frame(&canvas, &config)
        .expect("CPU frame");
    let d = diff(cpu.as_raw(), metal.as_raw());
    eprintln!("{name}: {d:?}");
    assert_close(name, &d, FRAME_MEAN);
}

/// A fine grid facing the camera, which blurs visibly when drawn at a lower resolution.
fn grid_scene() -> Scene3D {
    let mut scene = Scene3D::new().with_camera(Scene3DCamera::perspective(
        v(0.0, 0.0, 400.0),
        v(0.0, 0.0, 0.0),
        45.0,
    ));
    scene.background = Scene3DBackground::Solid {
        color: Color::WHITE,
    };
    scene.add_node(turned(
        Geometry3D::Plane {
            width: 600.0,
            height: 450.0,
            subdivisions: 40,
        },
        Material3D::wireframe(Color::BLACK, 1.0),
        v(0.0, 0.0, 0.0),
        Quat::from_euler(FRAC_PI_2, 0.0, 0.0),
    ));
    scene
}

fn null_object(transform: Transform2D, children: Vec<SceneNode>) -> SceneNode {
    SceneNode::NullObject {
        id: Some("rig".into()),
        transform,
        opacity: 1.0,
        children,
    }
}

#[test]
fn islands_under_a_null_object_match_the_cpu_renderer() {
    let Some(executor) = executor() else {
        return;
    };
    let marker = || rect(0.0, 0.0, 10.0, 10.0, Color::WHITE);
    for (name, content) in [
        ("viewport", viewport_node(0.0, 0.0, unlit_scene(), 1.0)),
        (
            "rectangle",
            rect(0.0, 0.0, 70.0, 50.0, Color::rgb(220, 40, 40)),
        ),
    ] {
        assert_island_parity(
            &executor,
            name,
            vec![null_object(
                Transform2D::translate(80.0, 40.0),
                vec![content, marker()],
            )],
        );
    }
    // Turned and mostly off the canvas, so the island around it is small.
    assert_island_parity(
        &executor,
        "turned viewport",
        vec![
            null_object(
                Transform2D::translate(-185.0, -165.0).with_rotate(10.0),
                vec![viewport_node(0.0, 0.0, grid_scene(), 1.0)],
            ),
            marker(),
        ],
    );
}

#[test]
fn viewports_of_non_finite_opacity_match_the_cpu_renderer() {
    let Some(executor) = executor() else {
        return;
    };
    for (name, opacity) in [("NaN", f32::NAN), ("infinity", f32::INFINITY)] {
        assert_frame_parity(
            &executor,
            name,
            vec![viewport_node(8.0, 6.0, unlit_scene(), opacity)],
            1,
        );
    }
}

#[test]
fn a_frame_larger_than_the_device_limit_is_an_error() {
    let Some(executor) = executor() else {
        return;
    };
    let fill = || rect(0.0, 0.0, 8.0, 8.0, Color::WHITE);
    let viewport = || viewport_node(0.0, 0.0, Scene3D::new(), 1.0);
    for (width, height) in [(MAX_DIMENSION + 1, 8), (8, MAX_DIMENSION + 1)] {
        for (name, node) in [("rectangle", fill()), ("viewport", viewport())] {
            let config = FrameConfig::new(width, height, 0, 30.0);
            let error = executor
                .render_frame(&Scene { nodes: vec![node] }, &config)
                .expect_err("oversized frame");
            assert!(
                error.to_string().contains("limit"),
                "{name} at {width}x{height}: {error}"
            );
        }
    }
}
