//! Adversarial tests of the Scene3D CPU reference renderer: analytic pixel values, hostile
//! camera, light, transform, material and viewport values, shadows, viewport transforms and
//! the lowered render plan.

use super::frame::Viewport3D;
use super::geometry::MAX_SEGMENTS;
use super::prepare::{prepare, MAX_SHADOW_VIEWS};
use super::raster::render;
use super::*;
use crate::backend::{FrameConfig, RasterizerBackend};
use crate::camera3d::Material3D as BlinnMaterial;
use crate::mesh3d::{Mesh3D, Quat, Vec3};
use crate::render_ir::{lower_scene_to_plan, CpuReferenceExecutor, LowerOptions, RenderExecutor};
use crate::scene::{BlendMode, Color, Scene, SceneNode, Transform2D};
use crate::tiny_skia_backend::TinySkiaBackend;
use image::RgbaImage;
use std::sync::Arc;
use tiny_skia::{Pixmap, Transform};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// A premultiplied RGBA8 image.
struct Image {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl Image {
    fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * self.width + x) * 4) as usize;
        self.data[at..at + 4].try_into().expect("four channels")
    }

    fn positions(&self) -> impl Iterator<Item = (u32, u32)> {
        let (width, height) = (self.width, self.height);
        (0..height).flat_map(move |y| (0..width).map(move |x| (x, y)))
    }

    /// Colour channels never exceed alpha.
    fn assert_premultiplied(&self, what: &str) {
        for (x, y) in self.positions() {
            let [r, g, b, a] = self.at(x, y);
            assert!(
                r.max(g).max(b) <= a,
                "{what}: {x},{y} is not premultiplied: {:?}",
                [r, g, b, a]
            );
        }
    }
}

fn assert_close(actual: [u8; 4], expected: [u8; 4], tolerance: u8, what: &str) {
    assert!(
        (0..4).all(|i| actual[i].abs_diff(expected[i]) <= tolerance),
        "{what}: {actual:?} != {expected:?}"
    );
}

fn assert_same(actual: &Image, expected: &Image, tolerance: u8, what: &str) {
    assert_eq!(
        (actual.width, actual.height),
        (expected.width, expected.height)
    );
    for (x, y) in actual.positions() {
        assert_close(
            actual.at(x, y),
            expected.at(x, y),
            tolerance,
            &format!("{what} at {x},{y}"),
        );
    }
}

fn draw(scene: &Scene3D, width: u32, height: u32) -> Image {
    Image {
        width,
        height,
        data: render(&prepare(scene, &Viewport3D::full(width, height))),
    }
}

/// The scene drawn through the public entry point onto a `canvas`.
fn onto(scene: &Scene3D, rect: [f32; 4], transform: Transform, canvas: [u32; 2]) -> Image {
    let mut pixmap = Pixmap::new(canvas[0], canvas[1]).expect("canvas");
    let [x, y, w, h] = rect;
    render_scene3d_software(scene, x, y, w, h, 1.0, &mut pixmap, transform);
    Image {
        width: canvas[0],
        height: canvas[1],
        data: pixmap.take(),
    }
}

/// An orthographic camera looking down `-Z` with one world unit per pixel of a `height`
/// pixel tall target, and the origin in the middle.
fn flat_camera(height: u32) -> Scene3DCamera {
    Scene3DCamera::orthographic(
        Vec3::new(0.0, 0.0, 500.0),
        Vec3::default(),
        height as f32 / 2.0,
    )
}

fn scene_of(
    camera: Scene3DCamera,
    nodes: impl IntoIterator<Item = Node3D>,
    lights: impl IntoIterator<Item = Scene3DLight>,
) -> Scene3D {
    let mut scene = Scene3D::new().with_camera(camera);
    for node in nodes {
        scene.add_node(node);
    }
    for light in lights {
        scene.add_light(light);
    }
    scene
}

fn mesh_node(vertices: Vec<Vec3>, faces: Vec<Vec<usize>>, material: Material3D) -> Node3D {
    Node3D::new(
        Geometry3D::Mesh(Arc::new(Mesh3D::new(vertices, faces))),
        material,
    )
}

/// A rectangle facing `+Z` at depth `z`.
fn quad(x: [f32; 2], y: [f32; 2], z: f32, material: Material3D) -> Node3D {
    let vertices = vec![
        Vec3::new(x[0], y[0], z),
        Vec3::new(x[1], y[0], z),
        Vec3::new(x[1], y[1], z),
        Vec3::new(x[0], y[1], z),
    ];
    mesh_node(vertices, vec![vec![0, 1, 2, 3]], material)
}

fn matte(color: Color) -> Material3D {
    Material3D::pbr(color, 0.0, 1.0)
}

fn at(x: f32, y: f32, z: f32) -> Transform3D {
    Transform3D::from_translation(Vec3::new(x, y, z))
}

/// The sRGB byte of a linear value, computed independently of the renderer.
fn srgb_byte(linear: f64) -> u8 {
    let c = linear.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round() as u8
}

/// Radiance of a dielectric of roughness 1 and reflectance `albedo` under a light of
/// radiance 1, from the cosines between normal, light, view and half vector.
fn rough_dielectric(albedo: f64, n_l: f64, n_v: f64, v_h: f64) -> f64 {
    let f = 0.04 + 0.96 * (1.0 - v_h).powi(5);
    ((1.0 - f) * albedo + f * 0.5 / (n_l + n_v)) * n_l
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn range(&mut self, low: f32, high: f32) -> f32 {
        low + (high - low) * ((self.next() >> 40) as f32 / (1u64 << 24) as f32)
    }

    fn chance(&mut self, p: f32) -> bool {
        self.range(0.0, 1.0) < p
    }

    fn pick(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Lit, transparent, wireframe, shadowed: something of everything.
fn busy_scene() -> Scene3D {
    let camera =
        Scene3DCamera::perspective(Vec3::new(30.0, 60.0, 130.0), Vec3::new(0.0, 0.0, 0.0), 45.0);
    let glass = Material3D::Pbr(
        PbrMaterial::new(Color::rgba(80, 160, 255, 120), 0.1, 0.2).double_sided(true),
    );
    let nodes = [
        Node3D::new(
            Geometry3D::Plane {
                width: 160.0,
                height: 160.0,
                subdivisions: 2,
            },
            matte(Color::rgb(200, 200, 190)),
        )
        .with_transform(at(0.0, -20.0, 0.0)),
        Node3D::new(
            Geometry3D::Cube { size: 26.0 },
            Material3D::pbr(Color::rgb(220, 90, 40), 0.4, 0.35),
        )
        .with_transform(Transform3D {
            translation: Vec3::new(-25.0, 0.0, 10.0),
            rotation: Quat::from_euler(0.4, 0.6, 0.1),
            ..Transform3D::default()
        }),
        Node3D::new(
            Geometry3D::Sphere {
                radius: 18.0,
                rings: 16,
                sectors: 24,
            },
            glass,
        )
        .with_transform(at(20.0, 4.0, 20.0)),
        Node3D::new(
            Geometry3D::Torus {
                r_major: 30.0,
                r_minor: 6.0,
                segs_major: 20,
                segs_minor: 8,
            },
            Material3D::wireframe(Color::rgba(20, 220, 90, 180), 1.5),
        )
        .with_transform(at(0.0, 8.0, -20.0)),
    ];
    let casting = |mut light: Scene3DLight| {
        light.casts_shadows = true;
        light
    };
    let lights = [
        Scene3DLight::ambient(Color::WHITE, 0.25),
        casting(Scene3DLight::directional(
            Vec3::new(-0.4, -1.0, -0.3),
            Color::rgb(255, 240, 220),
            0.8,
        )),
        casting(Scene3DLight::point(
            Vec3::new(40.0, 50.0, 40.0),
            Color::rgb(120, 160, 255),
            1.5,
            300.0,
        )),
    ];
    let mut scene = scene_of(camera, nodes, lights);
    scene.background = Scene3DBackground::Solid {
        color: Color::rgba(12, 16, 40, 200),
    };
    scene
}

// ---------------------------------------------------------------------------
// Analytic values
// ---------------------------------------------------------------------------

#[test]
fn point_and_spot_falloff_match_the_analytic_values() {
    const SIZE: u32 = 64;
    let floor = quad([-40.0, 40.0], [-40.0, 40.0], 0.0, matte(Color::WHITE));
    let (height, range, decay) = (30.0f64, 90.0f64, 2.0f64);
    let position = Vec3::new(0.0, 0.0, height as f32);
    let point = Scene3DLight {
        decay: decay as f32,
        ..Scene3DLight::point(position, Color::WHITE, 1.0, range as f32)
    };
    let spot = Scene3DLight {
        decay: decay as f32,
        ..Scene3DLight::spot(
            position,
            Vec3::new(0.0, 0.0, -1.0),
            Color::WHITE,
            1.0,
            range as f32,
            15.0,
            30.0,
        )
    };
    for light in [point, spot] {
        let image = draw(
            &scene_of(flat_camera(SIZE), [floor.clone()], [light]),
            SIZE,
            SIZE,
        );
        for (x, y) in image.positions() {
            let wx = f64::from(x) + 0.5 - 32.0;
            let wy = 32.0 - (f64::from(y) + 0.5);
            let distance = (wx * wx + wy * wy + height * height).sqrt();
            let n_l = height / distance;
            let v_h = ((1.0 + n_l) / 2.0).sqrt();
            let mut falloff = (1.0 - distance / range).max(0.0).powf(decay);
            if light.light_type == Light3DType::Spot {
                let (inner, outer) = (15.0f64.to_radians().cos(), 30.0f64.to_radians().cos());
                falloff *= ((n_l - outer) / (inner - outer)).clamp(0.0, 1.0);
            }
            let byte = srgb_byte(rough_dielectric(1.0, n_l, 1.0, v_h) * falloff);
            assert_close(
                image.at(x, y),
                [byte, byte, byte, 255],
                1,
                &format!("{:?} at {x},{y}", light.light_type),
            );
        }
    }
}

#[test]
fn blinn_phong_adds_ambient_diffuse_and_specular() {
    const SIZE: u32 = 32;
    let material = Material3D::BlinnPhong(BlinnMaterial {
        ambient: 0.2,
        diffuse: 0.5,
        specular: 0.3,
        shininess: 8.0,
        accepts_lights: true,
        casts_shadows: true,
    });
    // The albedo of a Blinn-Phong surface comes from the instance colour.
    let floor =
        quad([-20.0, 20.0], [-20.0, 20.0], 0.0, material).with_instancing(InstancingBuffer::new(
            vec![InstanceTransform::default().with_color(Color::rgb(255, 0, 0))],
        ));
    let point = Scene3DLight {
        decay: 0.0,
        ..Scene3DLight::point(Vec3::new(0.0, 0.0, 20.0), Color::WHITE, 1.0, 1000.0)
    };
    let lights = [Scene3DLight::ambient(Color::WHITE, 0.5), point];
    let image = draw(&scene_of(flat_camera(SIZE), [floor], lights), SIZE, SIZE);
    for (x, y) in image.positions() {
        let wx = f64::from(x) + 0.5 - 16.0;
        let wy = 16.0 - (f64::from(y) + 0.5);
        let n_l = 20.0 / (wx * wx + wy * wy + 400.0).sqrt();
        let n_h = ((1.0 + n_l) / 2.0).sqrt();
        let specular = 0.3 * n_h.powi(8);
        let red = 0.2 * 0.5 + 0.5 * n_l + specular;
        let expected = [
            srgb_byte(red),
            srgb_byte(specular),
            srgb_byte(specular),
            255,
        ];
        assert_close(image.at(x, y), expected, 1, &format!("{x},{y}"));
    }
}

#[test]
fn metal_and_emissive_surfaces_match_the_analytic_values() {
    let facing = Scene3DLight::directional(Vec3::new(0.0, 0.0, -1.0), Color::WHITE, 1.0);
    // A rough metal reflects only its F0 lobe: a quarter of it at normal incidence.
    let metal = quad(
        [-8.0, 8.0],
        [-8.0, 8.0],
        0.0,
        Material3D::pbr(Color::rgb(255, 0, 0), 1.0, 1.0),
    );
    let image = draw(&scene_of(flat_camera(16), [metal], [facing]), 16, 16);
    assert_close(image.at(8, 8), [srgb_byte(0.25), 0, 0, 255], 1, "metal");

    let glow = PbrMaterial::new(Color::BLACK, 0.0, 1.0).with_emissive(Color::rgb(255, 0, 0), 0.5);
    let off = Scene3DLight::ambient(Color::WHITE, 0.0);
    let node = quad([-8.0, 8.0], [-8.0, 8.0], 0.0, Material3D::Pbr(glow));
    let image = draw(&scene_of(flat_camera(16), [node], [off]), 16, 16);
    assert_close(image.at(8, 8), [srgb_byte(0.5), 0, 0, 255], 1, "emissive");
}

#[test]
fn translucent_surfaces_blend_back_to_front_over_the_background() {
    let near = quad(
        [-8.0, 8.0],
        [-8.0, 8.0],
        10.0,
        Material3D::unlit(Color::rgba(255, 0, 0, 128)),
    );
    let far = quad(
        [-8.0, 8.0],
        [-8.0, 8.0],
        -10.0,
        Material3D::unlit(Color::rgba(0, 255, 0, 64)),
    );
    let mut scene = scene_of(flat_camera(16), [near, far], []);
    scene.background = Scene3DBackground::Solid {
        color: Color::rgba(0, 0, 200, 128),
    };
    // Premultiplied source-over in 8 bits, far surface first.
    let over = |dst: [u8; 4], color: [u8; 4]| -> [u8; 4] {
        let a = f64::from(color[3]) / 255.0;
        std::array::from_fn(|i| {
            let source = if i == 3 {
                a
            } else {
                f64::from(color[i]) / 255.0 * a
            };
            ((source + f64::from(dst[i]) / 255.0 * (1.0 - a)) * 255.0 + 0.5) as u8
        })
    };
    let background = [0, 0, 100, 128];
    let expected = over(over(background, [0, 255, 0, 64]), [255, 0, 0, 128]);
    let image = draw(&scene, 16, 16);
    assert_close(image.at(8, 8), expected, 0, "blend");
    assert_close(image.at(0, 0), expected, 0, "blend at the corner");
}

#[test]
fn a_huge_light_intensity_saturates_instead_of_turning_black() {
    let floor = quad([-8.0, 8.0], [-8.0, 8.0], 0.0, matte(Color::WHITE));
    let light = Scene3DLight::directional(Vec3::new(0.0, 0.0, -1.0), Color::WHITE, f32::MAX);
    let ambient = Scene3DLight::ambient(Color::WHITE, f32::MAX);
    let image = draw(
        &scene_of(flat_camera(16), [floor], [light, ambient]),
        16,
        16,
    );
    assert_eq!(image.at(8, 8), [255, 255, 255, 255]);
}

#[test]
fn a_point_light_with_a_range_below_one_fades_out_at_its_range() {
    // Scene documents use metres, where a range below one metre is common.
    const SIZE: u32 = 64;
    let floor = quad([-0.5, 0.5], [-0.5, 0.5], 0.0, matte(Color::WHITE));
    let (height, range) = (0.25f64, 0.5f64);
    let light = Scene3DLight {
        decay: 2.0,
        ..Scene3DLight::point(
            Vec3::new(0.0, 0.0, height as f32),
            Color::WHITE,
            1.0,
            range as f32,
        )
    };
    let camera = Scene3DCamera::orthographic(Vec3::new(0.0, 0.0, 5.0), Vec3::default(), 0.5);
    let image = draw(&scene_of(camera, [floor], [light]), SIZE, SIZE);
    for x in 32..SIZE {
        let wx = (f64::from(x) + 0.5 - 32.0) / 64.0;
        let wy = -0.5 / 64.0;
        let distance = (wx * wx + wy * wy + height * height).sqrt();
        let n_l = height / distance;
        let v_h = ((1.0 + n_l) / 2.0).sqrt();
        let falloff = (1.0 - distance / range).max(0.0).powi(2);
        let byte = srgb_byte(rough_dielectric(1.0, n_l, 1.0, v_h) * falloff);
        assert_close(image.at(x, 32), [byte, byte, byte, 255], 1, &format!("{x}"));
    }
}

// ---------------------------------------------------------------------------
// Clipping
// ---------------------------------------------------------------------------

#[test]
fn surfaces_around_the_camera_are_drawn_without_gaps_or_overlaps() {
    // Every ray from inside a closed double-sided shell meets it exactly once, so every
    // sample takes one translucent layer: a crack or an overlap shows up in the alpha.
    let glass = Material3D::Pbr(
        PbrMaterial::new(Color::rgba(255, 255, 255, 100), 0.0, 1.0).double_sided(true),
    );
    let mut rng = Rng(0x5eed_0001);
    for case in 0..60 {
        let geometry = if case % 2 == 0 {
            Geometry3D::Cube { size: 200.0 }
        } else {
            Geometry3D::Sphere {
                radius: 110.0,
                rings: 12,
                sectors: 20,
            }
        };
        let eye = Vec3::new(
            rng.range(-60.0, 60.0),
            rng.range(-60.0, 60.0),
            rng.range(-60.0, 60.0),
        );
        let target = Vec3::new(
            eye.x + rng.range(-1.0, 1.0),
            eye.y + rng.range(-1.0, 1.0),
            eye.z + rng.range(-1.0, 1.0),
        );
        let mut camera = Scene3DCamera::perspective(eye, target, rng.range(30.0, 150.0));
        camera.near_clip = rng.range(0.001, 2.0);
        let node = Node3D::new(geometry, glass.clone());
        let image = draw(&scene_of(camera, [node], []), 57, 43);
        for (x, y) in image.positions() {
            assert_eq!(image.at(x, y), [100; 4], "case {case} at {x},{y}");
        }
    }
}

#[test]
fn single_sided_surfaces_are_invisible_from_inside() {
    let camera = Scene3DCamera::perspective(Vec3::default(), Vec3::new(0.0, 0.0, -1.0), 90.0);
    let node = Node3D::new(Geometry3D::Cube { size: 100.0 }, matte(Color::WHITE));
    let image = draw(&scene_of(camera, [node], []), 32, 32);
    assert!(image.data.iter().all(|&b| b == 0));
}

#[test]
fn a_floor_is_cut_at_the_near_and_far_planes() {
    // Ten units above the floor with a 90 degree view, the floor at depth `d` falls on row
    // `32 + 320 / d` of 64: the far plane at 100 cuts it at 35.2, the near plane at 20 at 48.
    let mut camera = Scene3DCamera::perspective(
        Vec3::new(0.0, 10.0, 0.0),
        Vec3::new(0.0, 10.0, -100.0),
        90.0,
    );
    camera.near_clip = 20.0;
    camera.far_clip = 100.0;
    let floor = mesh_node(
        vec![
            Vec3::new(-1.0e5, 0.0, 0.0),
            Vec3::new(1.0e5, 0.0, 0.0),
            Vec3::new(1.0e5, 0.0, -1.0e5),
            Vec3::new(-1.0e5, 0.0, -1.0e5),
        ],
        vec![vec![0, 1, 2, 3]],
        Material3D::unlit(Color::WHITE),
    );
    let image = draw(&scene_of(camera, [floor], []), 64, 64);
    for x in [0, 32, 63] {
        assert_eq!(image.at(x, 34), [0; 4]);
        // Three of the four samples of row 35 lie below 35.2.
        assert_eq!(image.at(x, 35), [191; 4]);
        for y in 36..48 {
            assert_eq!(image.at(x, y), [255; 4], "{x},{y}");
        }
        assert_eq!(image.at(x, 48), [0; 4]);
    }
}

#[test]
fn an_infinite_far_plane_keeps_distant_geometry() {
    let mut camera =
        Scene3DCamera::perspective(Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 0.0, -1.0), 60.0);
    camera.far_clip = f32::INFINITY;
    let node = quad(
        [-1.0e5, 1.0e5],
        [-1.0e5, 1.0e5],
        -5.0e4,
        Material3D::unlit(Color::WHITE),
    );
    let image = draw(&scene_of(camera, [node], []), 16, 16);
    assert_eq!(image.at(8, 8), [255; 4]);
}

#[test]
fn an_infinite_far_plane_keeps_the_depth_order_of_an_orthographic_camera() {
    let mut camera = flat_camera(16);
    camera.far_clip = f32::INFINITY;
    // The farther quad is drawn first, so only the depth test can put the nearer one on top.
    let sheet = |z: f32, color: Color| quad([-8.0, 8.0], [-8.0, 8.0], z, Material3D::unlit(color));
    let nodes = [
        sheet(0.0, Color::rgb(0, 255, 0)),
        sheet(10.0, Color::rgb(255, 0, 0)),
    ];
    let image = draw(&scene_of(camera, nodes, []), 16, 16);
    assert_eq!(image.at(8, 8), [255, 0, 0, 255]);
}

// ---------------------------------------------------------------------------
// Transforms
// ---------------------------------------------------------------------------

/// A tetrahedron with outward faces; its edges are all hard.
fn tetrahedron(size: f32) -> (Vec<Vec3>, Vec<Vec<usize>>) {
    let v = |x: f32, y: f32, z: f32| Vec3::new(x * size, y * size, z * size);
    (
        vec![
            v(1.0, 1.0, 1.0),
            v(1.0, -1.0, -1.0),
            v(-1.0, 1.0, -1.0),
            v(-1.0, -1.0, 1.0),
        ],
        vec![vec![0, 1, 2], vec![0, 2, 3], vec![0, 3, 1], vec![1, 3, 2]],
    )
}

fn shaped_lights() -> [Scene3DLight; 3] {
    [
        Scene3DLight::ambient(Color::WHITE, 0.2),
        Scene3DLight::directional(Vec3::new(-0.4, -0.5, -1.0), Color::WHITE, 0.8),
        Scene3DLight::point(
            Vec3::new(30.0, 20.0, 40.0),
            Color::rgb(90, 140, 255),
            1.0,
            200.0,
        ),
    ]
}

#[test]
fn scaled_and_mirrored_transforms_match_baked_meshes() {
    let (vertices, faces) = tetrahedron(12.0);
    let rotation = Quat::from_euler(0.4, 0.7, 0.2);
    let scales = [
        [-1.0, 1.0, 1.0],
        [1.0, -1.0, 1.0],
        [1.0, 1.0, -1.0],
        [-1.0, -1.0, 1.0],
        [-1.0, -1.0, -1.0],
        [2.0, 0.5, 1.5],
        [-1.5, 0.8, 1.0],
    ];
    for [sx, sy, sz] in scales {
        for double_sided in [false, true] {
            let material = Material3D::Pbr(
                PbrMaterial::new(Color::rgb(230, 180, 90), 0.3, 0.4).double_sided(double_sided),
            );
            let transform = Transform3D {
                translation: Vec3::new(3.0, -2.0, 0.0),
                rotation,
                scale: Vec3::new(sx, sy, sz),
            };
            let scaled = mesh_node(vertices.clone(), faces.clone(), material.clone())
                .with_transform(transform);
            let baked_vertices = vertices
                .iter()
                .map(|v| Vec3::new(v.x * sx, v.y * sy, v.z * sz))
                .collect();
            let mut baked_faces = faces.clone();
            if sx * sy * sz < 0.0 {
                baked_faces.iter_mut().for_each(|face| face.reverse());
            }
            let baked =
                mesh_node(baked_vertices, baked_faces, material).with_transform(Transform3D {
                    scale: Vec3::new(1.0, 1.0, 1.0),
                    ..transform
                });
            let draw_one = |node| draw(&scene_of(flat_camera(64), [node], shaped_lights()), 64, 64);
            assert_same(
                &draw_one(scaled),
                &draw_one(baked),
                1,
                &format!("scale {sx} {sy} {sz}, double sided {double_sided}"),
            );
        }
    }
}

#[test]
fn a_mesh_modelled_in_other_units_looks_the_same_scaled_back() {
    let sphere = |radius: f32| Geometry3D::Sphere {
        radius,
        rings: 10,
        sectors: 16,
    };
    let material = Material3D::pbr(Color::rgb(230, 180, 90), 0.3, 0.4);
    let draw_one = |geometry: Geometry3D, scale: f32| {
        let node = Node3D::new(geometry, material.clone())
            .with_transform(Transform3D::from_scale(Vec3::new(scale, scale, scale)));
        draw(&scene_of(flat_camera(64), [node], shaped_lights()), 64, 64)
    };
    let (vertices, faces) = tetrahedron(12.0);
    let tetra = |k: f32| {
        let vertices = vertices
            .iter()
            .map(|v| Vec3::new(v.x * k, v.y * k, v.z * k))
            .collect();
        let mut faces = faces.clone();
        // A negative unit turns the mesh inside out unless its faces are reversed too.
        if k < 0.0 {
            faces.iter_mut().for_each(|face| face.reverse());
        }
        Geometry3D::Mesh(Arc::new(Mesh3D::new(vertices, faces)))
    };
    let sphere_reference = draw_one(sphere(24.0), 1.0);
    let tetra_reference = draw_one(tetra(1.0), 1.0);
    for k in [1.0e-8, 1.0e-4, 1.0e4, 1.0e8, 1.0e12] {
        assert_same(
            &draw_one(sphere(24.0 * k), 1.0 / k),
            &sphere_reference,
            1,
            &format!("sphere in units of {k}"),
        );
        assert_same(
            &draw_one(tetra(k), 1.0 / k),
            &tetra_reference,
            1,
            &format!("tetrahedron in units of {k}"),
        );
    }
    // The node mirrors the mesh back. The determinant of its scale is below the smallest
    // `f32`, and a power of two keeps the positions exact.
    let k = -(2.0f32.powi(53));
    assert_same(
        &draw_one(tetra(k), 1.0 / k),
        &tetra_reference,
        1,
        "tetrahedron in mirrored units",
    );
}

#[test]
fn light_and_up_vectors_of_any_length_point_the_same_way() {
    let node = |()| {
        Node3D::new(Geometry3D::Cube { size: 30.0 }, matte(Color::WHITE)).with_transform(
            Transform3D {
                rotation: Quat::from_euler(0.5, 0.4, 0.0),
                ..Transform3D::default()
            },
        )
    };
    let render_with = |up: Vec3, direction: Vec3| {
        let mut camera = flat_camera(48);
        camera.up = up;
        // Built from the fields, so that no constructor normalises the direction.
        let light = Scene3DLight {
            direction,
            ..Scene3DLight::default()
        };
        draw(&scene_of(camera, [node(())], [light]), 48, 48)
    };
    let reference = render_with(Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, -1.0, -1.0));
    for k in [1.0e-30, 1.0e-7, 1.0e7, 1.0e30] {
        let image = render_with(Vec3::new(0.0, k, 0.0), Vec3::new(0.0, -k, -k));
        assert_same(&image, &reference, 1, &format!("length {k}"));
        let built = draw(
            &scene_of(
                flat_camera(48),
                [node(())],
                [Scene3DLight::directional(
                    Vec3::new(0.0, -k, -k),
                    Color::WHITE,
                    1.0,
                )],
            ),
            48,
            48,
        );
        assert_same(&built, &reference, 1, &format!("constructor, length {k}"));
    }
}

#[test]
fn a_camera_looking_along_its_up_vector_still_sees_the_scene() {
    let cases = [
        (Vec3::new(0.0, 0.0, 500.0), Vec3::new(0.0, 0.0, 1.0)),
        (Vec3::new(0.0, 500.0, 0.0), Vec3::new(0.0, 1.0, 0.0)),
    ];
    for (position, up) in cases {
        let mut camera = Scene3DCamera::orthographic(position, Vec3::default(), 24.0);
        camera.up = up;
        let cube = Node3D::new(Geometry3D::Cube { size: 30.0 }, matte(Color::WHITE));
        let image = draw(&scene_of(camera, [cube], []), 48, 48);
        assert_eq!(image.at(24, 24), [255; 4], "up = {up:?}");
    }
}

#[test]
fn absurd_tessellation_is_limited() {
    // An affordable request above the limit first, so that a missing limit fails here
    // instead of exhausting memory below.
    let plane = |subdivisions| Geometry3D::Plane {
        width: 1.0,
        height: 1.0,
        subdivisions,
    };
    assert_eq!(
        plane(2000).to_mesh().faces.len(),
        MAX_SEGMENTS * MAX_SEGMENTS
    );
    let huge = [
        plane(u32::MAX),
        Geometry3D::Sphere {
            radius: 1.0,
            rings: usize::MAX,
            sectors: usize::MAX,
        },
        Geometry3D::Cylinder {
            radius: 1.0,
            height: 1.0,
            segments: usize::MAX,
        },
        Geometry3D::Torus {
            r_major: 1.0,
            r_minor: 0.2,
            segs_major: usize::MAX,
            segs_minor: usize::MAX,
        },
    ];
    for geometry in huge {
        let faces = geometry.to_mesh().faces.len();
        assert!(
            (1..=3 * MAX_SEGMENTS * MAX_SEGMENTS).contains(&faces),
            "{geometry:?}: {faces}"
        );
    }
    // Too coarse requests give the coarsest closed shape, not a slice of one.
    let coarse = [
        Geometry3D::Sphere {
            radius: 1.0,
            rings: 0,
            sectors: 0,
        },
        Geometry3D::Torus {
            r_major: 1.0,
            r_minor: 0.2,
            segs_major: 1,
            segs_minor: 0,
        },
    ];
    for geometry in coarse {
        let mesh = geometry.to_mesh();
        let spread = |axis: fn(&Vec3) -> f32| {
            let values = mesh.vertices.iter().map(axis);
            (
                values.clone().fold(f32::MAX, f32::min),
                values.fold(f32::MIN, f32::max),
            )
        };
        let (low, high) = spread(|v| v.x);
        assert!(low < -0.4 && high > 0.4, "{geometry:?}: {low} {high}");
        let (low, high) = spread(|v| v.z);
        assert!(low < -0.4 && high > 0.4, "{geometry:?}: {low} {high}");
    }
}

// ---------------------------------------------------------------------------
// Wireframe
// ---------------------------------------------------------------------------

#[test]
fn orthographic_wireframes_are_hidden_behind_surfaces() {
    let surface = quad(
        [-16.0, 16.0],
        [-16.0, 16.0],
        0.0,
        Material3D::unlit(Color::rgb(255, 0, 0)),
    );
    // Two units behind the surface.
    let lines = quad(
        [-8.0, 8.0],
        [-8.0, 8.0],
        -2.0,
        Material3D::wireframe(Color::rgb(0, 255, 0), 2.0),
    );
    let image = draw(&scene_of(flat_camera(64), [surface, lines], []), 64, 64);
    for (x, y) in image.positions() {
        assert_eq!(image.at(x, y)[1], 0, "green shows through at {x},{y}");
    }
}

#[test]
fn wireframes_stay_visible_on_their_own_surface() {
    let cube = |material| Node3D::new(Geometry3D::Cube { size: 32.0 }, material);
    let lines = Material3D::wireframe(Color::rgb(0, 255, 0), 2.0);
    let surface = Material3D::unlit(Color::rgb(255, 0, 0));
    let image = draw(
        &scene_of(
            flat_camera(64),
            [cube(surface.clone()), cube(lines.clone())],
            [],
        ),
        64,
        64,
    );
    for y in 17..47 {
        assert_eq!(image.at(16, y), [0, 255, 0, 255], "left edge at {y}");
        assert_eq!(image.at(47, y), [0, 255, 0, 255], "right edge at {y}");
    }
    // And seen at an angle, through both kinds of lens.
    let eye = Vec3::new(60.0, 50.0, 90.0);
    for camera in [
        Scene3DCamera::perspective(eye, Vec3::default(), 40.0),
        Scene3DCamera::orthographic(eye, Vec3::default(), 32.0),
    ] {
        let with = draw(
            &scene_of(camera, [cube(surface.clone()), cube(lines.clone())], []),
            64,
            64,
        );
        let alone = draw(&scene_of(camera, [cube(lines.clone())], []), 64, 64);
        let green = |image: &Image| {
            image
                .positions()
                .filter(|&(x, y)| image.at(x, y)[1] > 128)
                .count()
        };
        // Of the twelve edges, the three between visible faces show whole, the six on the
        // silhouette show their outer half and the three hidden ones do not show.
        let ratio = green(&with) as f32 / green(&alone) as f32;
        assert!(
            (0.4..0.65).contains(&ratio),
            "{}: {ratio}",
            camera.is_orthographic
        );
    }
}

// ---------------------------------------------------------------------------
// Viewports
// ---------------------------------------------------------------------------

#[test]
fn a_partly_off_canvas_viewport_matches_the_whole_one() {
    let scene = busy_scene();
    let whole = onto(
        &scene,
        [0.0, 0.0, 96.0, 72.0],
        Transform::identity(),
        [96, 72],
    );
    let placements: [[i32; 2]; 6] = [
        [-31, -17],
        [-70, -50],
        [-5, 20],
        [30, -60],
        [-64, 0],
        [0, 0],
    ];
    for [left, top] in placements {
        let canvas = onto(
            &scene,
            [left as f32, top as f32, 96.0, 72.0],
            Transform::identity(),
            [40, 36],
        );
        for (x, y) in canvas.positions() {
            let (u, v) = (x as i32 - left, y as i32 - top);
            let expected = if (0..96).contains(&u) && (0..72).contains(&v) {
                whole.at(u as u32, v as u32)
            } else {
                [0; 4]
            };
            assert_close(
                canvas.at(x, y),
                expected,
                1,
                &format!("{left},{top} at {x},{y}"),
            );
        }
    }
}

#[test]
fn a_gigantic_viewport_rasterizes_its_visible_part_only() {
    let scene = busy_scene();
    let image = onto(
        &scene,
        [-500_000.0, -500_000.0, 1_000_000.0, 1_000_000.0],
        Transform::identity(),
        [32, 24],
    );
    image.assert_premultiplied("gigantic viewport");
    assert!(image.data.iter().any(|&b| b != 0));
}

#[test]
fn flips_and_quarter_turns_of_a_viewport_turn_its_image() {
    const SIZE: u32 = 48;
    let side = SIZE as f32;
    let scene = busy_scene();
    let rect = [0.0, 0.0, side, side];
    let straight = onto(&scene, rect, Transform::identity(), [SIZE, SIZE]);
    let last = SIZE - 1;
    type Source = fn(u32, u32, u32) -> (u32, u32);
    let cases: [(&str, Transform, Source); 4] = [
        (
            "mirrored in x",
            Transform::from_row(-1.0, 0.0, 0.0, 1.0, side, 0.0),
            |x, y, last| (last - x, y),
        ),
        (
            "mirrored in y",
            Transform::from_row(1.0, 0.0, 0.0, -1.0, 0.0, side),
            |x, y, last| (x, last - y),
        ),
        (
            "quarter turn",
            Transform::from_row(0.0, 1.0, -1.0, 0.0, side, 0.0),
            |x, y, last| (y, last - x),
        ),
        (
            "half turn",
            Transform::from_row(-1.0, 0.0, 0.0, -1.0, side, side),
            |x, y, last| (last - x, last - y),
        ),
    ];
    for (name, transform, source) in cases {
        let turned = onto(&scene, rect, transform, [SIZE, SIZE]);
        for (x, y) in turned.positions() {
            let (u, v) = source(x, y, last);
            assert_close(
                turned.at(x, y),
                straight.at(u, v),
                1,
                &format!("{name} at {x},{y}"),
            );
        }
    }
}

#[test]
fn a_skewed_viewport_fills_its_parallelogram() {
    let mut scene = Scene3D::new();
    scene.background = Scene3DBackground::Solid {
        color: Color::rgb(10, 200, 30),
    };
    // The viewport [4, 6, 24, 20] under x' = x + y / 2.
    let skew = Transform::from_row(1.0, 0.0, 0.5, 1.0, 0.0, 0.0);
    let image = onto(&scene, [4.0, 6.0, 24.0, 20.0], skew, [48, 32]);
    for (x, y) in image.positions() {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let u = px - py / 2.0;
        // Away from the edges, which resampling softens.
        if (5.5..26.5).contains(&u) && (7.5..24.5).contains(&py) {
            assert_eq!(image.at(x, y), [10, 200, 30, 255], "inside at {x},{y}");
        } else if !(2.5..29.5).contains(&u) || !(4.5..27.5).contains(&py) {
            assert_eq!(image.at(x, y), [0; 4], "outside at {x},{y}");
        }
    }
}

#[test]
fn a_rotated_viewport_larger_than_the_canvas_keeps_its_proportions() {
    // A round ball in a wide viewport, turned by a quarter turn about the canvas centre.
    let camera = Scene3DCamera::orthographic(Vec3::new(0.0, 0.0, 500.0), Vec3::default(), 50.0);
    let ball = Node3D::new(
        Geometry3D::Sphere {
            radius: 24.0,
            rings: 24,
            sectors: 48,
        },
        Material3D::unlit(Color::WHITE),
    );
    let scene = scene_of(camera, [ball], []);
    let turn = Transform::from_rotate_at(90.0, 32.0, 32.0);
    let image = onto(&scene, [-168.0, -18.0, 400.0, 100.0], turn, [64, 64]);
    let covered: Vec<(u32, u32)> = image
        .positions()
        .filter(|&(x, y)| image.at(x, y)[3] > 127)
        .collect();
    assert!(!covered.is_empty());
    let extent = |values: Vec<u32>| {
        values.iter().max().expect("covered") - values.iter().min().expect("covered") + 1
    };
    let width = extent(covered.iter().map(|p| p.0).collect());
    let height = extent(covered.iter().map(|p| p.1).collect());
    assert!(
        width.abs_diff(height) <= 2 && width.abs_diff(48) <= 3,
        "{width} x {height}"
    );
}

#[test]
fn a_non_finite_transform_draws_nothing() {
    let scene = busy_scene();
    let rect = [0.0, 0.0, 32.0, 24.0];
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        for component in 0..6 {
            let mut row = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
            row[component] = bad;
            let [sx, ky, kx, sy, tx, ty] = row;
            let transform = Transform::from_row(sx, ky, kx, sy, tx, ty);
            let image = onto(&scene, rect, transform, [32, 24]);
            assert!(
                image.data.iter().all(|&b| b == 0),
                "component {component} = {bad}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Hostile values
// ---------------------------------------------------------------------------

const HOSTILE: [f32; 13] = [
    f32::NAN,
    f32::INFINITY,
    f32::NEG_INFINITY,
    f32::MAX,
    -f32::MAX,
    1.0e30,
    -1.0e30,
    1.0e-30,
    1.0e-45,
    0.0,
    -0.0,
    -1.0,
    1.0e9,
];

/// Every material kind and light type, small enough to draw hundreds of times.
fn hostile_base() -> Scene3D {
    let camera = Scene3DCamera::perspective(Vec3::new(0.0, 40.0, 120.0), Vec3::default(), 50.0);
    let blinn = Material3D::BlinnPhong(BlinnMaterial::default());
    let mut glow = PbrMaterial::new(Color::rgba(90, 200, 120, 140), 0.5, 0.5);
    glow.emissive_color = Color::rgb(30, 60, 90);
    glow.emissive_intensity = 1.0;
    glow.alpha_cutoff = None;
    let nodes = [
        Node3D::new(Geometry3D::Cube { size: 30.0 }, blinn).with_transform(at(-30.0, 0.0, 0.0)),
        Node3D::new(
            Geometry3D::Sphere {
                radius: 15.0,
                rings: 6,
                sectors: 8,
            },
            Material3D::Pbr(glow),
        ),
        Node3D::new(
            Geometry3D::Plane {
                width: 120.0,
                height: 120.0,
                subdivisions: 1,
            },
            matte(Color::WHITE),
        )
        .with_transform(at(0.0, -20.0, 0.0))
        .with_instancing(InstancingBuffer::new(vec![InstanceTransform::default()])),
        Node3D::new(
            Geometry3D::Cube { size: 20.0 },
            Material3D::wireframe(Color::rgb(255, 255, 0), 1.5),
        )
        .with_transform(at(30.0, 0.0, 0.0)),
    ];
    // Far away, so that the scene covers few texels of its shadow map: hundreds of renders
    // of a full map would make the test slow.
    let mut spot = Scene3DLight::spot(
        Vec3::new(200.0, 3000.0, 400.0),
        Vec3::new(-0.2, -3.0, -0.4),
        Color::WHITE,
        1.0,
        10_000.0,
        30.0,
        45.0,
    );
    spot.casts_shadows = true;
    let lights = [
        Scene3DLight::ambient(Color::WHITE, 0.2),
        Scene3DLight::directional(Vec3::new(0.2, -1.0, -0.4), Color::WHITE, 0.5),
        Scene3DLight::point(Vec3::new(-40.0, 40.0, 40.0), Color::WHITE, 0.5, 500.0),
        spot,
    ];
    scene_of(camera, nodes, lights)
}

fn pbr_of(scene: &mut Scene3D) -> &mut PbrMaterial {
    match &mut scene.nodes[1].material {
        Material3D::Pbr(material) => material,
        _ => unreachable!(),
    }
}

fn blinn_of(scene: &mut Scene3D) -> &mut BlinnMaterial {
    match &mut scene.nodes[0].material {
        Material3D::BlinnPhong(material) => material,
        _ => unreachable!(),
    }
}

/// A setter of one scene value, by name.
type Setter = (&'static str, fn(&mut Scene3D, f32));

fn splat(v: f32) -> Vec3 {
    Vec3::new(v, v, v)
}

fn setters() -> Vec<Setter> {
    vec![
        ("camera position x", |s, v| s.camera.position.x = v),
        ("camera position", |s, v| s.camera.position = splat(v)),
        ("camera target y", |s, v| s.camera.target.y = v),
        ("camera target", |s, v| s.camera.target = splat(v)),
        ("camera up", |s, v| s.camera.up = splat(v)),
        ("camera up y", |s, v| s.camera.up.y = v),
        ("camera fov", |s, v| s.camera.fov_y_deg = v),
        ("camera near", |s, v| s.camera.near_clip = v),
        ("camera far", |s, v| s.camera.far_clip = v),
        ("ortho scale", |s, v| {
            s.camera.is_orthographic = true;
            s.camera.ortho_scale = v;
        }),
        ("ambient intensity", |s, v| s.lights[0].intensity = v),
        ("directional intensity", |s, v| s.lights[1].intensity = v),
        ("directional direction x", |s, v| {
            s.lights[1].direction.x = v
        }),
        ("directional direction", |s, v| {
            s.lights[1].direction = splat(v)
        }),
        ("point intensity", |s, v| s.lights[2].intensity = v),
        ("point position x", |s, v| {
            s.lights[2].casts_shadows = true;
            s.lights[2].position.x = v;
        }),
        ("point position", |s, v| {
            s.lights[2].casts_shadows = true;
            s.lights[2].position = splat(v);
        }),
        ("point range", |s, v| {
            s.lights[2].casts_shadows = true;
            s.lights[2].range = v;
        }),
        ("point decay", |s, v| s.lights[2].decay = v),
        ("spot position y", |s, v| s.lights[3].position.y = v),
        ("spot direction", |s, v| s.lights[3].direction = splat(v)),
        ("spot range", |s, v| s.lights[3].range = v),
        ("spot intensity", |s, v| s.lights[3].intensity = v),
        ("spot inner cone", |s, v| {
            s.lights[3].inner_cone_angle_deg = v
        }),
        ("spot outer cone", |s, v| {
            s.lights[3].outer_cone_angle_deg = v
        }),
        ("translation x", |s, v| {
            s.nodes[1].transform.translation.x = v
        }),
        ("translation", |s, v| {
            s.nodes[2].transform.translation = splat(v)
        }),
        ("scale x", |s, v| s.nodes[0].transform.scale.x = v),
        ("scale", |s, v| s.nodes[1].transform.scale = splat(v)),
        ("floor scale", |s, v| s.nodes[2].transform.scale = splat(v)),
        ("line scale", |s, v| s.nodes[3].transform.scale = splat(v)),
        ("rotation x", |s, v| s.nodes[0].transform.rotation.x = v),
        ("rotation", |s, v| {
            s.nodes[0].transform.rotation = Quat::new(v, v, v, v);
        }),
        ("instance position", |s, v| {
            s.nodes[2].instancing.as_mut().expect("instanced").instances[0].position = splat(v);
        }),
        ("instance scale", |s, v| {
            s.nodes[2].instancing.as_mut().expect("instanced").instances[0].scale = splat(v);
        }),
        ("metallic", |s, v| pbr_of(s).metallic = v),
        ("roughness", |s, v| pbr_of(s).roughness = v),
        ("emissive intensity", |s, v| {
            pbr_of(s).emissive_intensity = v
        }),
        ("alpha cutoff", |s, v| pbr_of(s).alpha_cutoff = Some(v)),
        ("blinn ambient", |s, v| blinn_of(s).ambient = v),
        ("blinn diffuse", |s, v| blinn_of(s).diffuse = v),
        ("blinn specular", |s, v| blinn_of(s).specular = v),
        ("blinn shininess", |s, v| blinn_of(s).shininess = v),
        ("line width", |s, v| {
            if let Material3D::Wireframe(wire) = &mut s.nodes[3].material {
                wire.line_width = v;
            }
        }),
        ("cube size", |s, v| {
            s.nodes[0].geometry = Geometry3D::Cube { size: v };
        }),
        ("sphere radius", |s, v| {
            s.nodes[1].geometry = Geometry3D::Sphere {
                radius: v,
                rings: 6,
                sectors: 8,
            };
        }),
        ("plane width", |s, v| {
            s.nodes[2].geometry = Geometry3D::Plane {
                width: v,
                height: 40.0,
                subdivisions: 1,
            };
        }),
        ("mesh vertex", |s, v| {
            let (mut vertices, faces) = tetrahedron(12.0);
            vertices[0].x = v;
            s.nodes[0].geometry = Geometry3D::Mesh(Arc::new(Mesh3D::new(vertices, faces)));
        }),
    ]
}

#[test]
fn hostile_values_never_panic() {
    for (name, set) in setters() {
        for value in HOSTILE {
            let mut scene = hostile_base();
            set(&mut scene, value);
            draw(&scene, 40, 30).assert_premultiplied(&format!("{name} = {value}"));
        }
    }
}

#[test]
fn non_finite_values_fall_back_to_the_defaults() {
    let base = draw(&hostile_base(), 40, 30);
    // Each value replaced by NaN, next to the documented fallback for it.
    let fallbacks: [(&str, f32); 8] = [
        ("camera near", 0.1),
        ("camera far", 10_000.0),
        ("point decay", 2.0),
        ("point intensity", 0.0),
        ("point range", 0.0),
        ("metallic", 0.0),
        ("emissive intensity", 0.0),
        ("line width", 0.0),
    ];
    for (name, fallback) in fallbacks {
        let (_, set) = setters()
            .into_iter()
            .find(|(n, _)| *n == name)
            .expect("setter");
        let render_with = |value| {
            let mut scene = hostile_base();
            set(&mut scene, value);
            draw(&scene, 40, 30)
        };
        assert_same(&render_with(f32::NAN), &render_with(fallback), 0, name);
    }
    assert!(
        base.data.iter().any(|&b| b != 0),
        "the base scene is visible"
    );
}

#[test]
fn hostile_viewport_values_never_panic() {
    // Shadow maps do not depend on the viewport and would only make the test slow.
    let mut scene = busy_scene();
    for light in &mut scene.lights {
        light.casts_shadows = false;
    }
    for value in HOSTILE {
        for slot in 0..4 {
            let mut rect = [2.0, 3.0, 20.0, 16.0];
            rect[slot] = value;
            onto(&scene, rect, Transform::identity(), [24, 18])
                .assert_premultiplied(&format!("rect {slot} = {value}"));
        }
        for slot in 0..6 {
            let mut row = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
            row[slot] = value;
            let [sx, ky, kx, sy, tx, ty] = row;
            onto(
                &scene,
                [2.0, 3.0, 20.0, 16.0],
                Transform::from_row(sx, ky, kx, sy, tx, ty),
                [24, 18],
            )
            .assert_premultiplied(&format!("transform {slot} = {value}"));
        }
        let mut pixmap = Pixmap::new(24, 18).expect("canvas");
        render_scene3d_software(
            &scene,
            0.0,
            0.0,
            24.0,
            18.0,
            value,
            &mut pixmap,
            Transform::identity(),
        );
    }
}

#[test]
fn huge_geometry_never_panics() {
    let cameras = [
        Scene3DCamera::perspective(Vec3::new(0.0, 10.0, 0.0), Vec3::new(30.0, 0.0, -70.0), 60.0),
        Scene3DCamera::perspective(Vec3::new(3.0, 0.5, 7.0), Vec3::new(0.0, 0.5, -10.0), 90.0),
        Scene3DCamera::perspective(Vec3::new(0.0, 300.0, 400.0), Vec3::default(), 45.0),
        Scene3DCamera::orthographic(Vec3::new(10.0, 20.0, 30.0), Vec3::default(), 40.0),
    ];
    let sun = Scene3DLight {
        casts_shadows: true,
        ..Scene3DLight::default()
    };
    for camera in cameras {
        for exponent in [2, 5, 9, 12, 18, 30, 36] {
            let scale = 10.0f32.powi(exponent);
            let floor = Node3D::new(
                Geometry3D::Plane {
                    width: 100.0,
                    height: 100.0,
                    subdivisions: 1,
                },
                matte(Color::WHITE),
            )
            .with_transform(Transform3D {
                rotation: Quat::from_euler(0.001, 0.3, 0.002),
                scale: Vec3::new(scale, 1.0, scale),
                ..Transform3D::default()
            });
            let cube = Node3D::new(Geometry3D::Cube { size: 1.0 }, matte(Color::WHITE))
                .with_transform(Transform3D {
                    translation: Vec3::new(0.0, scale, -scale),
                    rotation: Quat::from_euler(0.3, 0.6, 0.9),
                    scale: splat(scale),
                });
            let lines = Node3D::new(
                Geometry3D::Cube { size: 1.0 },
                Material3D::wireframe(Color::WHITE, 2.0),
            )
            .with_transform(Transform3D::from_scale(splat(scale)));
            let scene = scene_of(camera, [floor, cube, lines], [sun]);
            draw(&scene, 64, 48).assert_premultiplied(&format!("scale {scale}"));
        }
    }
}

// ---------------------------------------------------------------------------
// Shadows
// ---------------------------------------------------------------------------

/// A floor of 64 by 64 units seen from above, one unit per pixel, with `nodes` over it.
fn floor_scene(nodes: Vec<Node3D>, light: Scene3DLight) -> Scene3D {
    let mut camera =
        Scene3DCamera::orthographic(Vec3::new(0.0, 500.0, 0.0), Vec3::new(0.0, 0.0, 0.0), 32.0);
    camera.up = Vec3::new(0.0, 0.0, 1.0);
    let floor = Node3D::new(
        Geometry3D::Plane {
            width: 64.0,
            height: 64.0,
            subdivisions: 1,
        },
        matte(Color::WHITE),
    );
    scene_of(
        camera,
        [floor].into_iter().chain(nodes),
        [Scene3DLight::ambient(Color::WHITE, 0.2), light],
    )
}

/// The scene without and with shadows.
fn without_and_with_shadows(scene: &Scene3D, size: u32) -> (Image, Image) {
    let with = |casts: bool| {
        let mut scene = scene.clone();
        for light in &mut scene.lights {
            light.casts_shadows = casts;
        }
        draw(&scene, size, size)
    };
    (with(false), with(true))
}

/// The pixels a shadow changes, which must all get darker.
fn shadowed_pixels(scene: &Scene3D, size: u32) -> Vec<(u32, u32)> {
    let (lit, shadowed) = without_and_with_shadows(scene, size);
    lit.positions()
        .filter(|&(x, y)| {
            let (a, b) = (lit.at(x, y), shadowed.at(x, y));
            assert!(b[0] <= a[0], "a shadow cannot add light at {x},{y}");
            a != b
        })
        .collect()
}

fn small_cube() -> Node3D {
    Node3D::new(Geometry3D::Cube { size: 10.0 }, matte(Color::WHITE))
        .with_transform(at(0.0, 20.0, 0.0))
}

#[test]
fn a_light_with_a_huge_range_still_casts_shadows() {
    let above = Vec3::new(0.0, 60.0, 0.0);
    for range in [1.0e6, 1.0e9, f32::INFINITY] {
        let point = Scene3DLight::point(above, Color::WHITE, 2.0, range);
        let spot = Scene3DLight::spot(
            above,
            Vec3::new(0.0, -1.0, 0.0),
            Color::WHITE,
            2.0,
            range,
            50.0,
            60.0,
        );
        for light in [point, spot] {
            let shadowed = shadowed_pixels(&floor_scene(vec![small_cube()], light), 64);
            assert!(
                shadowed.contains(&(25, 32)) && shadowed.contains(&(38, 32)),
                "range {range}, {:?}: {shadowed:?}",
                light.light_type
            );
        }
    }
}

#[test]
fn lit_surfaces_without_an_occluder_have_at_most_faint_acne() {
    let mut lights = Vec::new();
    for elevation in [90.0f32, 60.0, 45.0, 20.0, 8.0, 3.0] {
        let (sin, cos) = elevation.to_radians().sin_cos();
        lights.push(Scene3DLight::directional(
            Vec3::new(cos * 0.8, -sin, cos * 0.6),
            Color::WHITE,
            1.0,
        ));
    }
    for height in [80.0, 40.0, 10.0, 3.0] {
        let above = Vec3::new(5.0, height, -7.0);
        lights.push(Scene3DLight::point(above, Color::WHITE, 2.0, 500.0));
        lights.push(Scene3DLight::spot(
            above,
            Vec3::new(0.3, -1.0, 0.2),
            Color::WHITE,
            2.0,
            500.0,
            60.0,
            75.0,
        ));
    }
    let mut acne = Vec::new();
    for light in lights {
        // A floor alone casts nothing on itself, nor does a tilted one seen in perspective.
        let mut tilted = floor_scene(Vec::new(), light);
        tilted.nodes[0].transform.rotation = Quat::from_euler(0.5, 0.2, 0.3);
        tilted.camera =
            Scene3DCamera::perspective(Vec3::new(20.0, 80.0, 60.0), Vec3::default(), 40.0);
        let flat = floor_scene(Vec::new(), light);
        for (name, scene) in [("flat", flat), ("tilted", tilted)] {
            let (lit, shadowed) = without_and_with_shadows(&scene, 64);
            let differences: Vec<u8> = lit
                .positions()
                .map(|(x, y)| lit.at(x, y)[0].abs_diff(shadowed.at(x, y)[0]))
                .filter(|&d| d > 0)
                .collect();
            // Grazing light leaves a little acne, a few pixels slightly darker. Broken
            // biasing darkens large areas by much more than this.
            let worst = differences.iter().max().copied().unwrap_or(0);
            if worst > 12 || differences.len() > 40 {
                acne.push(format!(
                    "{name} {:?} {:?} {:?}: {} pixels, worst {worst}",
                    light.light_type,
                    light.direction,
                    light.position,
                    differences.len()
                ));
            }
        }
    }
    assert!(acne.is_empty(), "{}", acne.join("\n"));
}

#[test]
fn a_sphere_has_no_acne_on_its_lit_side() {
    let radius = 24.0f32;
    let ball = Node3D::new(
        Geometry3D::Sphere {
            radius,
            rings: 32,
            sectors: 64,
        },
        matte(Color::WHITE),
    );
    let directions = [[-0.3, -0.5, -1.0], [-1.0, -1.0, -0.2], [0.6, 0.0, -0.8]];
    for [dx, dy, dz] in directions {
        let light = Scene3DLight::directional(Vec3::new(dx, dy, dz), Color::WHITE, 1.0);
        let spot_position = Vec3::new(-dx * 90.0, -dy * 90.0, -dz * 90.0);
        let point = Scene3DLight::point(spot_position, Color::WHITE, 1.0, 1000.0);
        for light in [light, point] {
            let scene = scene_of(flat_camera(64), [ball.clone()], [light]);
            for (x, y) in shadowed_pixels(&scene, 64) {
                // Only the rim of the terminator may change.
                let px = x as f32 + 0.5 - 32.0;
                let py = 32.0 - (y as f32 + 0.5);
                let z = (radius * radius - px * px - py * py).max(0.0).sqrt();
                let normal = Vec3::new(px, py, z).normalize();
                let towards = match light.light_type {
                    Light3DType::Directional => Vec3::new(-dx, -dy, -dz),
                    _ => Vec3::new(
                        spot_position.x - px,
                        spot_position.y - py,
                        spot_position.z - z,
                    ),
                }
                .normalize();
                assert!(
                    normal.dot(towards) < 0.25,
                    "{:?}: acne at {x},{y}, n.l = {}",
                    light.light_type,
                    normal.dot(towards)
                );
            }
        }
    }
}

#[test]
fn a_resting_cube_has_a_shadow_that_touches_it() {
    let cube = Node3D::new(Geometry3D::Cube { size: 20.0 }, matte(Color::WHITE))
        .with_transform(at(0.0, 10.0, 0.0));
    // The light travels towards -X, screen right for this camera; the cube ends at column 42.
    let sun = Scene3DLight::directional(Vec3::new(-1.0, -1.0, 0.0), Color::WHITE, 1.0);
    let point = Scene3DLight::point(Vec3::new(60.0, 60.0, 0.0), Color::WHITE, 2.0, 500.0);
    for light in [sun, point] {
        let shadowed = shadowed_pixels(&floor_scene(vec![cube.clone()], light), 64);
        for y in 24..40 {
            assert!(
                shadowed.contains(&(42, y)) && shadowed.contains(&(43, y)),
                "{:?}: a gap at row {y}",
                light.light_type
            );
        }
    }
}

#[test]
fn geometry_that_takes_no_part_in_shadows_does_not_coarsen_them() {
    // A huge unlit sky dome around the scene neither casts nor receives shadows.
    let sky = Node3D::new(
        Geometry3D::Sphere {
            radius: 8000.0,
            rings: 8,
            sectors: 12,
        },
        Material3D::unlit(Color::rgb(30, 40, 90)),
    );
    let sun = Scene3DLight::directional(Vec3::new(1.0, -1.0, 0.0), Color::WHITE, 1.0);
    let without = shadowed_pixels(&floor_scene(vec![small_cube()], sun), 64);
    let with = shadowed_pixels(&floor_scene(vec![small_cube(), sky], sun), 64);
    assert!(!without.is_empty());
    assert_eq!(with, without);
}

#[test]
fn lights_beyond_the_shadow_view_limit_stay_unshadowed() {
    let point = |x: f32| {
        let mut light = Scene3DLight::point(Vec3::new(x, 60.0, 0.0), Color::WHITE, 0.5, 500.0);
        light.casts_shadows = true;
        light
    };
    let sun = Scene3DLight {
        casts_shadows: true,
        ..Scene3DLight::default()
    };
    let mut scene = floor_scene(vec![small_cube()], point(-20.0));
    for light in [point(0.0), point(20.0), sun, point(40.0)] {
        scene.add_light(light);
    }
    let frame = prepare(&scene, &Viewport3D::full(64, 64));
    let views: Vec<u32> = frame.lights.iter().map(|l| l.kind[2]).collect();
    // Ambient, two point lights, then only the directional light still fits.
    assert_eq!(views, [0, 6, 6, 0, 1, 0]);
    assert!(frame.shadow_views.len() <= MAX_SHADOW_VIEWS);
    draw(&scene, 64, 64).assert_premultiplied("many lights");
}

#[test]
fn a_light_sealed_inside_a_shell_lights_only_its_inside() {
    let shell = Node3D::new(
        Geometry3D::Sphere {
            radius: 12.0,
            rings: 24,
            sectors: 32,
        },
        Material3D::Pbr(PbrMaterial::new(Color::WHITE, 0.0, 1.0).double_sided(true)),
    )
    .with_transform(at(0.0, 20.0, 0.0));
    let mut bulb = Scene3DLight::point(Vec3::new(0.0, 20.0, 0.0), Color::WHITE, 2.0, 500.0);
    bulb.casts_shadows = true;

    // From outside, the floor gets the ambient light only.
    let dark = draw(&floor_scene(vec![shell.clone()], bulb), 64, 64);
    let ambient = draw(
        &floor_scene(
            vec![shell.clone()],
            Scene3DLight::ambient(Color::WHITE, 0.0),
        ),
        64,
        64,
    );
    for (x, y) in dark.positions() {
        assert_eq!(dark.at(x, y), ambient.at(x, y), "light leaks at {x},{y}");
    }

    // From inside, the shell does not shadow itself.
    let camera =
        Scene3DCamera::perspective(Vec3::new(0.0, 20.0, 4.0), Vec3::new(3.0, 18.0, -6.0), 110.0);
    let scene = scene_of(camera, [shell], [bulb]);
    let shadowed = shadowed_pixels(&scene, 64);
    assert!(shadowed.is_empty(), "{} acne pixels", shadowed.len());
}

// ---------------------------------------------------------------------------
// Lowered plan and determinism
// ---------------------------------------------------------------------------

fn lowered(backend: &TinySkiaBackend, scene: &Scene, config: &FrameConfig) -> RgbaImage {
    let executor = CpuReferenceExecutor::new(backend);
    let options = LowerOptions {
        max_texture_dimension_2d: 8192,
        capabilities: executor.capabilities().flags,
        msaa_samples: 1,
    };
    let plan = lower_scene_to_plan(scene, config, &options).expect("lowers");
    executor.execute_plan(&plan, config).expect("executes").0
}

fn assert_same_frame(planned: &RgbaImage, direct: &RgbaImage, tolerance: u8, what: &str) {
    for (x, y, pixel) in direct.enumerate_pixels() {
        let other = planned.get_pixel(x, y);
        assert!(
            (0..4).all(|i| pixel.0[i].abs_diff(other.0[i]) <= tolerance),
            "{what}: {x},{y}: direct {pixel:?}, lowered {other:?}"
        );
    }
}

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

fn layer(opacity: f32, blend_mode: BlendMode, children: Vec<SceneNode>) -> SceneNode {
    SceneNode::Layer {
        opacity,
        blend_mode,
        clip: None,
        mask: None,
        mask_mode: Default::default(),
        filters: Vec::new(),
        shadow: None,
        children,
    }
}

fn small_viewport(x: f32, y: f32, opacity: f32) -> SceneNode {
    let node = Node3D::new(
        Geometry3D::Cube { size: 150.0 },
        Material3D::pbr(Color::rgb(220, 90, 40), 0.2, 0.4),
    )
    .with_transform(Transform3D {
        rotation: Quat::from_euler(0.5, 0.6, 0.0),
        ..Transform3D::default()
    });
    let lights = [
        Scene3DLight::ambient(Color::WHITE, 0.3),
        Scene3DLight::directional(Vec3::new(-0.4, -1.0, -0.6), Color::WHITE, 0.9),
    ];
    let mut scene = scene_of(Scene3DCamera::default(), [node], lights);
    scene.background = Scene3DBackground::Solid {
        color: Color::rgba(0, 80, 90, 90),
    };
    SceneNode::Scene3D {
        x,
        y,
        w: 30.0,
        h: 22.0,
        scene: Box::new(scene),
        opacity,
    }
}

#[test]
fn blend_layers_after_a_3d_viewport_still_blend_with_it() {
    let backend = TinySkiaBackend::headless();
    let config = FrameConfig::new(48, 36, 0, 30.0);
    let grey = rect(4.0, 4.0, 36.0, 26.0, Color::rgb(128, 128, 128));
    for blend in [
        BlendMode::Multiply,
        BlendMode::Screen,
        BlendMode::Difference,
    ] {
        let scene = Scene {
            nodes: vec![
                rect(0.0, 0.0, 48.0, 36.0, Color::rgb(200, 40, 40)),
                small_viewport(6.0, 6.0, 1.0),
                layer(1.0, blend, vec![grey.clone()]),
            ],
        };
        // Also nested in the containers the CPU renderer draws straight through.
        let nested = Scene {
            nodes: vec![
                small_viewport(6.0, 6.0, 0.9),
                SceneNode::Group {
                    transform: Transform2D::translate(2.0, 1.0),
                    opacity: 1.0,
                    children: vec![layer(
                        1.0,
                        BlendMode::Normal,
                        vec![layer(0.8, blend, vec![grey.clone()])],
                    )],
                },
            ],
        };
        for scene in [scene, nested] {
            let direct = backend.render_frame(&scene, &config).expect("renders");
            let planned = lowered(&backend, &scene, &config);
            assert_same_frame(&planned, &direct, 2, &format!("{blend:?}"));
        }
    }
}

fn random_node(rng: &mut Rng, depth: u32) -> SceneNode {
    let color = |rng: &mut Rng| {
        let alpha = if rng.chance(0.5) {
            255
        } else {
            rng.pick(256) as u8
        };
        Color::rgba(
            rng.pick(256) as u8,
            rng.pick(256) as u8,
            rng.pick(256) as u8,
            alpha,
        )
    };
    let opacity = |rng: &mut Rng| match rng.pick(10) {
        0 => 0.0,
        1 => 1.5,
        2..=4 => rng.range(0.1, 0.9),
        _ => 1.0,
    };
    let kind = rng.pick(if depth < 3 { 10 } else { 5 });
    match kind {
        0 | 1 => rect(
            rng.range(-8.0, 40.0).round(),
            rng.range(-8.0, 30.0).round(),
            rng.range(4.0, 30.0).round(),
            rng.range(4.0, 24.0).round(),
            color(rng),
        ),
        2..=4 => small_viewport(rng.range(-20.0, 40.0), rng.range(-12.0, 28.0), opacity(rng)),
        _ => {
            let children = (0..1 + rng.pick(3))
                .map(|_| random_node(rng, depth + 1))
                .collect();
            let mut transform = Transform2D::translate(
                rng.range(-10.0, 10.0).round(),
                rng.range(-8.0, 8.0).round(),
            );
            if rng.chance(0.2) {
                transform = transform.with_scale(rng.range(0.6, 1.4), rng.range(0.6, 1.4));
            }
            if rng.chance(0.08) {
                transform = transform.with_rotate(rng.range(-40.0, 40.0));
            }
            if rng.chance(0.05) {
                transform = transform.with_scale(-1.0, 1.0).with_translate(-40.0, 0.0);
            }
            match kind {
                5 | 6 => SceneNode::Group {
                    transform,
                    opacity: opacity(rng),
                    children,
                },
                7 => SceneNode::NullObject {
                    id: None,
                    transform,
                    opacity: opacity(rng),
                    children,
                },
                _ => {
                    let blend = match rng.pick(8) {
                        0 => BlendMode::Multiply,
                        1 => BlendMode::Screen,
                        _ => BlendMode::Normal,
                    };
                    layer(opacity(rng), blend, children)
                }
            }
        }
    }
}

#[test]
fn random_nestings_lower_to_the_same_picture() {
    let backend = TinySkiaBackend::headless();
    let config = FrameConfig::new(48, 36, 0, 30.0);
    let mut rng = Rng(0x5eed_0002);
    for case in 0..150 {
        let scene = Scene {
            nodes: (0..1 + rng.pick(4))
                .map(|_| random_node(&mut rng, 0))
                .collect(),
        };
        let direct = backend.render_frame(&scene, &config).expect("renders");
        let planned = lowered(&backend, &scene, &config);
        // Splitting composites in more steps, each of which rounds.
        assert_same_frame(&planned, &direct, 3, &format!("case {case}: {scene:?}"));
    }
}

#[test]
fn rendering_does_not_depend_on_threads_or_repetition() {
    let scene = busy_scene();
    let viewport = Viewport3D::full(190, 310);
    let frame = prepare(&scene, &viewport);
    let first = render(&frame);
    assert!(first == render(&prepare(&scene, &viewport)));
    for threads in [1, 2, 7] {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .expect("pool");
        assert!(
            first == pool.install(|| render(&frame)),
            "{threads} threads"
        );
    }
}
