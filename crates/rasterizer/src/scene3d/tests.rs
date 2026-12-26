use super::*;
use crate::mesh3d::Vec3;
use crate::scene::Color;
use tiny_skia::{Pixmap, Transform};

#[test]
fn test_scene3d_construction_and_hierarchy() {
    let mut scene = Scene3D::new()
        .with_camera(Scene3DCamera::perspective(
            Vec3::new(0.0, 100.0, 300.0),
            Vec3::new(0.0, 0.0, 0.0),
            45.0,
        ))
        .with_background(Scene3DBackground::Solid {
            color: Color::rgb(20, 24, 33),
        });

    scene.add_light(Scene3DLight::directional(
        Vec3::new(1.0, -2.0, -1.0),
        Color::WHITE,
        1.2,
    ));
    scene.add_light(Scene3DLight::point(
        Vec3::new(0.0, 50.0, 50.0),
        Color::rgb(255, 180, 100),
        2.0,
        500.0,
    ));

    let mut parent_node = Node3D::new(
        Geometry3D::Cube { size: 50.0 },
        Material3D::pbr(Color::rgb(255, 100, 50), 0.8, 0.2),
    )
    .with_id("cube_root")
    .with_transform(Transform3D::from_translation(Vec3::new(0.0, 10.0, 0.0)));

    let child_node = Node3D::new(
        Geometry3D::Sphere {
            radius: 15.0,
            rings: 12,
            sectors: 16,
        },
        Material3D::wireframe(Color::WHITE, 1.5),
    )
    .with_id("sphere_child")
    .with_transform(Transform3D::from_translation(Vec3::new(30.0, 0.0, 0.0)));

    parent_node.add_child(child_node);
    scene.add_node(parent_node);

    assert_eq!(scene.nodes.len(), 1);
    assert!(scene.find_node("cube_root").is_some());
    assert!(scene.find_node("sphere_child").is_some());
    assert!(scene.find_node("non_existent").is_none());

    let render_items = scene.collect_render_items();
    assert_eq!(render_items.len(), 2);
}

#[test]
fn test_geometry_to_mesh() {
    let plane = Geometry3D::Plane {
        width: 100.0,
        height: 100.0,
        subdivisions: 4,
    }
    .to_mesh();
    assert_eq!(plane.vertices.len(), 25); // (4+1) * (4+1)
    assert_eq!(plane.faces.len(), 16); // 4 * 4

    let cylinder = Geometry3D::Cylinder {
        radius: 20.0,
        height: 60.0,
        segments: 8,
    }
    .to_mesh();
    assert_eq!(cylinder.vertices.len(), 2 + 8 * 2); // 2 caps + 16 ring verts
    assert_eq!(cylinder.faces.len(), 8 + 8 + 8); // top, bottom, side quads
}

#[test]
fn test_instancing_generators() {
    let grid = InstancingBuffer::grid_3d(3, 3, 3, 20.0);
    assert_eq!(grid.instances.len(), 27);

    let ring = InstancingBuffer::ring(12, 100.0);
    assert_eq!(ring.instances.len(), 12);

    let sphere = InstancingBuffer::fibonacci_sphere(50, 150.0);
    assert_eq!(sphere.instances.len(), 50);
}

#[test]
fn test_scene3d_serialization() {
    let mut scene = Scene3D::new();
    scene.add_node(Node3D::new(
        Geometry3D::Torus {
            r_major: 40.0,
            r_minor: 12.0,
            segs_major: 16,
            segs_minor: 12,
        },
        Material3D::pbr(Color::rgb(0, 200, 255), 0.5, 0.5),
    ));

    let json = serde_json::to_string(&scene).expect("serialization failed");
    let deserialized: Scene3D = serde_json::from_str(&json).expect("deserialization failed");
    assert_eq!(deserialized.nodes.len(), 1);
}

#[test]
fn test_software_rasterizer_draws_pixels() {
    let mut scene = Scene3D::new()
        .with_camera(Scene3DCamera::perspective(
            Vec3::new(0.0, 0.0, 150.0),
            Vec3::new(0.0, 0.0, 0.0),
            60.0,
        ))
        .with_background(Scene3DBackground::Solid {
            color: Color::rgb(0, 0, 0),
        });

    scene.add_light(Scene3DLight::ambient(Color::WHITE, 0.5));
    scene.add_light(Scene3DLight::directional(
        Vec3::new(0.0, 0.0, -1.0),
        Color::WHITE,
        0.8,
    ));

    scene.add_node(Node3D::new(
        Geometry3D::Cube { size: 40.0 },
        Material3D::pbr(Color::rgb(255, 0, 0), 0.0, 1.0),
    ));

    let mut pixmap = Pixmap::new(200, 200).expect("pixmap creation failed");
    render_scene3d_software(
        &scene,
        0.0,
        0.0,
        200.0,
        200.0,
        1.0,
        &mut pixmap,
        Transform::identity(),
    );

    // Verify non-zero pixels were drawn in the center
    let center_px = pixmap.pixel(100, 100).expect("pixel lookup");
    assert!(
        center_px.red() > 0,
        "Center pixel should have red rendered cube"
    );
}

/// Every non-degenerate face of the built-in primitives must face away from the solid, or the
/// renderer culls the near side and draws the far side instead.
#[test]
fn primitive_faces_point_outward() {
    let shapes = [
        (Geometry3D::Cube { size: 2.0 }, 0.0),
        (
            Geometry3D::Sphere {
                radius: 1.0,
                rings: 8,
                sectors: 12,
            },
            0.0,
        ),
        (
            Geometry3D::Cylinder {
                radius: 1.0,
                height: 2.0,
                segments: 12,
            },
            0.0,
        ),
        (
            Geometry3D::Torus {
                r_major: 2.0,
                r_minor: 0.5,
                segs_major: 16,
                segs_minor: 8,
            },
            2.0,
        ),
    ];
    for (geometry, ring_radius) in shapes {
        let mesh = geometry.to_mesh();
        for face in &mesh.faces {
            let [a, b, c] = [face[0], face[1], face[2]].map(|i| mesh.vertices[i]);
            let normal = Vec3::new(b.x - a.x, b.y - a.y, b.z - a.z).cross(Vec3::new(
                c.x - a.x,
                c.y - a.y,
                c.z - a.z,
            ));
            if normal.length() < 1e-6 {
                continue; // collapsed pole quads
            }
            let n = face.len() as f32;
            let centroid = face.iter().fold(Vec3::default(), |acc, &i| {
                let v = mesh.vertices[i];
                Vec3::new(acc.x + v.x / n, acc.y + v.y / n, acc.z + v.z / n)
            });
            // The solid's interior near this face: the origin, or the torus' tube center line.
            let horizontal = (centroid.x * centroid.x + centroid.z * centroid.z).sqrt();
            let inner = if ring_radius > 0.0 && horizontal > 1e-6 {
                Vec3::new(
                    centroid.x / horizontal * ring_radius,
                    0.0,
                    centroid.z / horizontal * ring_radius,
                )
            } else {
                Vec3::default()
            };
            let away = Vec3::new(
                centroid.x - inner.x,
                centroid.y - inner.y,
                centroid.z - inner.z,
            );
            assert!(
                normal.dot(away) > 0.0,
                "{geometry:?}: face {face:?} points inward"
            );
        }
    }
}

#[test]
fn a_face_with_a_vertex_that_has_no_place_is_left_out() {
    let camera =
        Scene3DCamera::perspective(Vec3::new(0.0, 0.0, 3.0), Vec3::new(0.0, 0.0, 0.0), 45.0);
    for bad in [f32::NAN, f32::INFINITY] {
        let vertices = vec![
            Vec3::new(bad, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
        ];
        let mesh = crate::mesh3d::Mesh3D::new(vertices, vec![vec![0, 1, 2]]);
        let mut scene = Scene3D::new().with_camera(camera);
        scene.add_node(Node3D::new(
            Geometry3D::Mesh(std::sync::Arc::new(mesh)),
            Material3D::pbr(Color::WHITE, 0.0, 0.5),
        ));
        let mut pixmap = Pixmap::new(320, 240).expect("pixmap");

        render_scene3d_software(
            &scene,
            0.0,
            0.0,
            320.0,
            240.0,
            1.0,
            &mut pixmap,
            Transform::identity(),
        );

        assert!(pixmap.data().iter().all(|&byte| byte == 0), "{bad}");
        assert_eq!(
            camera.project_point(Vec3::new(bad, 0.0, 0.0), 320.0, 240.0),
            None,
            "{bad}"
        );
    }
}

/// Draw one triangle, seen from `(0, 0, 5)`, on an empty picture.
fn draw_triangle(vertices: [Vec3; 3], material: Material3D, width: u32, height: u32) -> Pixmap {
    let camera =
        Scene3DCamera::perspective(Vec3::new(0.0, 0.0, 5.0), Vec3::new(0.0, 0.0, 0.0), 45.0);
    let mesh = crate::mesh3d::Mesh3D::new(vertices.to_vec(), vec![vec![0, 1, 2]]);
    let mut scene = Scene3D::new().with_camera(camera);
    scene.add_node(Node3D::new(
        Geometry3D::Mesh(std::sync::Arc::new(mesh)),
        material,
    ));
    let mut pixmap = Pixmap::new(width, height).expect("pixmap");
    render_scene3d_software(
        &scene,
        0.0,
        0.0,
        width as f32,
        height as f32,
        1.0,
        &mut pixmap,
        Transform::identity(),
    );
    pixmap
}

#[test]
fn a_face_that_reaches_far_off_the_picture_is_drawn() {
    // tiny-skia panics on the uncut path. In a release build the unwinding panics again, which
    // ends the process.
    let pixmap = draw_triangle(
        [
            Vec3::new(-2.2, -1.0, 2.2),
            Vec3::new(-1.0, 2.0, 0.0),
            Vec3::new(2.0, 8_000_000.0, 1.0),
        ],
        Material3D::pbr(Color::WHITE, 0.0, 0.5),
        640,
        360,
    );

    assert!(pixmap.pixel(60, 100).expect("inside").alpha() > 0);
    assert_eq!(pixmap.pixel(400, 100).expect("outside").alpha(), 0);
}

#[test]
fn faces_with_vertices_anywhere_are_drawn_without_a_panic() {
    // A fixed xorshift sequence, so that every run draws the same triangles.
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut random = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for case in 0..4000 {
        let mut vertex = || {
            // Between a metre and a hundred thousand kilometres off the axis, in front of the
            // camera.
            let far = 10f32.powi((random() % 9) as i32);
            let mut signed = || (random() % 2001) as f32 / 1000.0 - 1.0;
            Vec3::new(signed() * far, signed() * far, signed() * 2.0)
        };
        let vertices = [vertex(), vertex(), vertex()];
        let material = if case % 4 == 0 {
            Material3D::Wireframe(WireframeMaterial {
                color: Color::WHITE,
                line_width: 3.0,
            })
        } else {
            Material3D::Pbr(PbrMaterial::default().double_sided(true))
        };
        draw_triangle(vertices, material, 64, 36);
    }
}
