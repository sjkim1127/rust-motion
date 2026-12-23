use crate::mesh3d::{Mesh3D, Vec3};
use crate::scene::Color;
use crate::scene3d::frame::Viewport3D;
use crate::scene3d::mesh_data;
use crate::scene3d::prepare::prepare;
use crate::scene3d::raster::render;
use crate::scene3d::{Geometry3D, Material3D, Node3D, Scene3D, Scene3DCamera};
use std::collections::HashMap;

/// A square of side 100 with a square hole of side 40, in opposite directions.
const FRAME: &str = "M0 0H100V100H0Z M30 30V70H70V30Z";
/// A letter D with straight and curved parts and a counter.
const LETTER_D: &str = "M0 0H40C80 0 100 22 100 50S80 100 40 100H0Z \
                        M20 20V80H40C62 80 80 68 80 50S62 20 40 20Z";
const CIRCLE: &str = "M100 0A100 100 0 0 1 -100 0A100 100 0 0 1 100 0Z";

fn geometry(path: &str, depth: f32, bevel: f32, segments: usize) -> Geometry3D {
    Geometry3D::ExtrudedPath {
        svg_path: path.to_string(),
        depth,
        bevel_radius: bevel,
        bevel_segments: segments,
    }
}

fn solid(path: &str, depth: f32, bevel: f32, segments: usize) -> Mesh3D {
    geometry(path, depth, bevel, segments).to_mesh()
}

fn triangles(mesh: &Mesh3D) -> impl Iterator<Item = [Vec3; 3]> + '_ {
    mesh.faces.iter().flat_map(move |face| {
        (1..face.len() - 1).map(move |i| [face[0], face[i], face[i + 1]].map(|v| mesh.vertices[v]))
    })
}

/// Every edge between two positions is walked exactly once in each direction.
fn assert_closed(mesh: &Mesh3D, context: &str) {
    let key = |v: usize| {
        let p = mesh.vertices[v];
        [p.x, p.y, p.z].map(|c| (c + 0.0).to_bits())
    };
    let mut walks: HashMap<([u32; 3], [u32; 3]), u32> = HashMap::new();
    for face in &mesh.faces {
        assert!(face.len() >= 3, "{context}");
        for i in 0..face.len() {
            let side = (key(face[i]), key(face[(i + 1) % face.len()]));
            assert_ne!(side.0, side.1, "a face edge without length: {context}");
            *walks.entry(side).or_default() += 1;
        }
    }
    for (&(a, b), &count) in &walks {
        assert_eq!(count, 1, "an edge is walked {count} times: {context}");
        assert_eq!(walks.get(&(b, a)), Some(&1), "an open edge: {context}");
    }
}

/// Signed volume, positive when the faces wind counter-clockwise seen from outside.
fn volume(mesh: &Mesh3D) -> f64 {
    let wide = |v: Vec3| [f64::from(v.x), f64::from(v.y), f64::from(v.z)];
    triangles(mesh)
        .map(|t| {
            let [a, b, c] = t.map(wide);
            (a[0] * (b[1] * c[2] - b[2] * c[1])
                + a[1] * (b[2] * c[0] - b[0] * c[2])
                + a[2] * (b[0] * c[1] - b[1] * c[0]))
                / 6.0
        })
        .sum()
}

/// Area of the faces in the plane `z` that look towards `+z`.
fn cap_area(mesh: &Mesh3D, z: f32) -> f64 {
    triangles(mesh)
        .filter(|t| t.iter().all(|v| v.z == z))
        .map(|[a, b, c]| f64::from((b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)) * 0.5)
        .filter(|&area| area > 0.0)
        .sum()
}

/// Largest `|x|` and `|y|` among the vertices selected by `z`.
fn reach(mesh: &Mesh3D, z: impl Fn(f32) -> bool) -> [f32; 2] {
    mesh.vertices
        .iter()
        .filter(|v| z(v.z))
        .fold([0.0, 0.0], |[x, y], v| [x.max(v.x.abs()), y.max(v.y.abs())])
}

fn close(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} != {expected}"
    );
}

#[test]
fn a_square_becomes_a_centred_box() {
    let mesh = solid("M10 20h100v100h-100z", 20.0, 0.0, 0);
    assert_closed(&mesh, "box");
    close(volume(&mesh), 200_000.0, 1.0);
    assert_eq!(mesh.vertices.len(), 8);
    assert_eq!(mesh.faces.len(), 4 + 2 * 2);
    for v in &mesh.vertices {
        assert_eq!([v.x.abs(), v.y.abs(), v.z.abs()], [50.0, 50.0, 10.0]);
    }
}

#[test]
fn a_hole_is_cut_out_of_the_caps() {
    let mesh = solid(FRAME, 10.0, 0.0, 0);
    assert_closed(&mesh, "frame");
    close(cap_area(&mesh, 5.0), 10_000.0 - 1600.0, 0.5);
    close(volume(&mesh), 84_000.0, 5.0);
    // Back faces look towards -z and have the same area.
    let back: f64 = triangles(&mesh)
        .filter(|t| t.iter().all(|v| v.z == -5.0))
        .map(|[a, b, c]| f64::from((b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)) * 0.5)
        .sum();
    close(back, -8400.0, 0.5);

    let beveled = solid(FRAME, 20.0, 5.0, 4);
    assert_closed(&beveled, "beveled frame");
    close(cap_area(&beveled, 10.0), 90.0 * 90.0 - 50.0 * 50.0, 0.5);
}

#[test]
fn y_points_up_as_the_shape_looks_in_svg() {
    // An arrow head pointing up on screen.
    let mesh = solid("M50 0L100 100H0Z", 2.0, 0.0, 0);
    let apex = mesh
        .vertices
        .iter()
        .find(|v| v.x.abs() < 0.01)
        .expect("apex");
    close(f64::from(apex.y), 50.0, 0.01);
}

#[test]
fn direction_and_start_of_the_subpaths_do_not_matter() {
    let reversed = "M100 100V0H0V100Z M70 70H30V30H70Z";
    let reordered = "M30 30V70H70V30Z M0 0H100V100H0Z";
    for bevel in [0.0, 4.0] {
        let mesh = solid(FRAME, 20.0, bevel, 3);
        assert_eq!(mesh, solid(reversed, 20.0, bevel, 3));
        assert_eq!(mesh, solid(reordered, 20.0, bevel, 3));
    }
    let other_way = "M100 0A100 100 0 0 0 -100 0A100 100 0 0 0 100 0Z";
    assert_eq!(solid(CIRCLE, 20.0, 8.0, 4), solid(other_way, 20.0, 8.0, 4));
}

#[test]
fn a_bevel_rounds_the_cap_edges_with_a_quarter_circle() {
    let square = "M0 0H100V100H0Z";
    let mesh = solid(square, 40.0, 10.0, 4);
    assert_closed(&mesh, "beveled square");
    // The silhouette keeps the outline at the sides and draws the caps in by the radius.
    assert_eq!(reach(&mesh, |z| z.abs() <= 10.0), [50.0, 50.0]);
    let cap = reach(&mesh, |z| z.abs() == 20.0);
    close(f64::from(cap[0]), 40.0, 0.01);
    close(f64::from(cap[1]), 40.0, 0.01);
    // The rounded part is a quarter circle of the radius.
    let mut arc = 0;
    for v in &mesh.vertices {
        let inset = f64::from(50.0 - v.x.abs().max(v.y.abs()));
        let rise = f64::from(v.z.abs()) - 10.0;
        if rise > 0.0 && inset <= 10.01 {
            close((10.0 - inset).hypot(rise), 10.0, 0.01);
            arc += 1;
        }
    }
    assert_eq!(arc, 2 * 4 * 4);
    // Between the sharp box and the box inset on every side.
    let volume = volume(&mesh);
    assert!(
        volume < 400_000.0 && volume > 80.0 * 80.0 * 40.0,
        "{volume}"
    );

    // Without steps or radius the edges stay sharp.
    let sharp = solid(square, 40.0, 0.0, 0);
    assert_eq!(solid(square, 40.0, 10.0, 0), sharp);
    assert_eq!(solid(square, 40.0, 0.0, 4), sharp);
    assert_eq!(solid(square, 40.0, -3.0, 4), sharp);
    assert_eq!(solid(square, 40.0, f32::NAN, 4), sharp);

    // One step is a 45 degree chamfer.
    let chamfer = solid(square, 40.0, 10.0, 1);
    assert_closed(&chamfer, "chamfer");
    assert_eq!(chamfer.vertices.len(), 16);
    close(
        f64::from(reach(&chamfer, |z| z.abs() == 20.0)[0]),
        40.0,
        0.01,
    );
    close(
        f64::from(reach(&chamfer, |z| z.abs() == 10.0)[0]),
        50.0,
        0.01,
    );
}

#[test]
fn the_radius_is_at_most_half_the_depth() {
    let mesh = solid("M0 0H100V100H0Z", 10.0, 100.0, 4);
    assert_closed(&mesh, "half depth");
    close(f64::from(reach(&mesh, |z| z.abs() == 5.0)[0]), 45.0, 0.01);
    // Two halves of four square frusta between the insets of the 22.5 degree steps.
    close(volume(&mesh), 95_418.0, 5.0);
}

#[test]
fn the_radius_stops_before_the_outline_splits() {
    // A thin bar can only be inset to just under half its height.
    let bar = solid("M0 0H100V10H0Z", 100.0, 20.0, 4);
    assert_closed(&bar, "bar");
    let cap = reach(&bar, |z| z.abs() == 50.0);
    close(f64::from(cap[1]), 5.0 - 0.95 * 5.0, 0.01);
    close(f64::from(cap[0]), 50.0 - 0.95 * 5.0, 0.01);

    // Two squares joined by a neck 10 wide.
    let neck = solid("M0 0H100V45H200V0H300V100H200V55H100V100H0Z", 40.0, 10.0, 3);
    assert_closed(&neck, "neck");
    close(
        f64::from(reach(&neck, |z| z.abs() == 20.0)[0]),
        150.0 - 0.95 * 5.0,
        0.01,
    );

    // A hole that leaves a wall 6 wide.
    let wall = solid("M0 0H100V100H0Z M6 30V70H50V30Z", 40.0, 10.0, 3);
    assert_closed(&wall, "wall");
    close(
        f64::from(reach(&wall, |z| z.abs() == 20.0)[0]),
        50.0 - 0.95 * 3.0,
        0.01,
    );
}

#[test]
fn corners_tighter_than_the_radius_turn_sharp_instead_of_limiting_it() {
    let rounded = "M2 0H98A2 2 0 0 1 100 2V98A2 2 0 0 1 98 100H2A2 2 0 0 1 0 98V2A2 2 0 0 1 2 0Z";
    let mesh = solid(rounded, 40.0, 10.0, 4);
    assert_closed(&mesh, "rounded rectangle");
    let cap = reach(&mesh, |z| z.abs() == 20.0);
    close(f64::from(cap[0]), 40.0, 0.02);
    close(f64::from(cap[1]), 40.0, 0.02);
    close(cap_area(&mesh, 20.0), 80.0 * 80.0, 5.0);
}

#[test]
fn curved_outlines_shade_smoothly() {
    // Sharp edges: only the rims of the caps are hard, so every rim vertex has two normals.
    let mesh = solid(CIRCLE, 40.0, 0.0, 0);
    let built = mesh_data::build(&mesh);
    assert!(mesh.vertices.len() >= 2 * 72, "{}", mesh.vertices.len());
    assert_eq!(built.positions.len(), 2 * mesh.vertices.len());
    for (p, n) in built.positions.iter().zip(&built.normals) {
        if n.z.abs() < 0.5 {
            assert!(
                n.dot(Vec3::new(p.x, p.y, 0.0).normalize()) > 0.9999,
                "{p:?}"
            );
        }
    }

    // A bevel leaves no hard edge anywhere, and the caps stay flat.
    let beveled = solid(CIRCLE, 40.0, 8.0, 6);
    assert_closed(&beveled, "beveled circle");
    let built = mesh_data::build(&beveled);
    assert_eq!(built.positions.len(), beveled.vertices.len());
    // The rounded part ends at radius 92; the cap vertices are further in.
    let inner = |p: &Vec3| p.x.hypot(p.y) < 91.9;
    for (p, n) in built.positions.iter().zip(&built.normals) {
        if p.z.abs() == 20.0 && inner(p) {
            assert!(n.z.abs() > 0.99999, "a bent cap normal at {p:?}: {n:?}");
        }
    }

    // A letter has hard edges only at its four sharp corners.
    let letter = solid(LETTER_D, 30.0, 0.0, 0);
    assert_closed(&letter, "letter");
    let built = mesh_data::build(&letter);
    assert_eq!(built.positions.len(), 2 * letter.vertices.len() + 2 * 4);

    let corners = [(-50.0, -50.0), (-50.0, 50.0), (-30.0, -30.0), (-30.0, 30.0)];
    let beveled = solid(LETTER_D, 30.0, 4.0, 6);
    assert_closed(&beveled, "beveled letter");
    let built = mesh_data::build(&beveled);
    let mut normals: HashMap<[u32; 3], u32> = HashMap::new();
    for p in &built.positions {
        *normals
            .entry([p.x, p.y, p.z].map(f32::to_bits))
            .or_default() += 1;
    }
    for (bits, count) in normals {
        let [x, y, _] = bits.map(f32::from_bits);
        let at_corner = corners
            .iter()
            .any(|&(cx, cy): &(f32, f32)| (x - cx).hypot(y - cy) < 4.0 * 1.415);
        assert!(count == 1 || at_corner, "a hard edge at {x} {y}");
    }
}

#[test]
fn the_same_input_gives_the_same_mesh() {
    for bevel in [0.0, 4.0] {
        assert_eq!(
            solid(LETTER_D, 30.0, bevel, 5),
            solid(LETTER_D, 30.0, bevel, 5)
        );
    }
}

#[test]
fn input_without_area_draws_nothing() {
    for path in [
        "",
        "   ",
        "M 0 0",
        "M 5 5 Z",
        "M 0 0 L 10 0 L 20 0 Z",
        "M 0 0 L 10 10 Z",
        "M 0 0 L 10 0 L 0 0 Z M 3 3 h 0 v 0",
        "M NaN 0 L 10 10 L 0 10 Z",
        "M 0 0 L inf 0 L 10 10 Z",
        "garbage",
        "L 10 10",
        "M 0 0 L 10 0 L 10 10 Z nonsense",
        "M 0 0 L 1e30 0 L 1e30 1e30 Z",
        "M 0 0 A 1e30 1e30 0 0 1 10 10 Z",
        // Denormal sizes.
        "M 0 0 L 1e-320 0 L 0 1e-320 Z",
    ] {
        let mesh = solid(path, 10.0, 2.0, 3);
        assert_eq!(mesh, Mesh3D::default(), "{path:?}");
    }
    for depth in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        assert_eq!(solid(FRAME, depth, 2.0, 3), Mesh3D::default(), "{depth}");
    }
    let node = Node3D::new(geometry("", 10.0, 0.0, 0), Material3D::unlit(Color::WHITE));
    let mut scene = Scene3D::new();
    scene.add_node(node);
    let frame = prepare(&scene, &Viewport3D::full(16, 16));
    assert!(frame.instances.is_empty() && frame.indices.is_empty());
}

#[test]
fn degenerate_outlines_are_still_closed_solids() {
    for (path, depth) in [
        // Self-intersecting bow ties, also with every corner on a horizontal line.
        ("M0 0L10 10H10V0L0 10Z", 5.0),
        ("M0 0L10 10H0L10 0Z", 5.0),
        // Squares touching at a corner and a hole touching its outline.
        ("M0 0H10V10H0Z M10 10H20V20H10Z", 5.0),
        ("M0 0H100V100H0Z M50 0L30 30H70Z", 5.0),
        // Holes touching each other.
        ("M0 0H100V100H0Z M20 20V50H50V20Z M50 50V80H80V50Z", 5.0),
        // A very thin solid and a very deep one.
        ("M0 0H100V100H0Z", 1.0e-4),
        ("M0 0H1V1H0Z", 1.0e6),
        // Tiny and large shapes.
        ("M0 0H1e-6V1e-6H0Z", 1.0e-6),
        ("M0 0H9e8V9e8H0Z", 10.0),
        // A needle.
        ("M0 0L100 0.001L100 -0.001Z", 3.0),
    ] {
        for (bevel, segments) in [(0.0, 0), (2.0, 3), (1.0e30, usize::MAX)] {
            let mesh = solid(path, depth, bevel, segments);
            assert!(!mesh.faces.is_empty(), "{path}");
            assert_closed(&mesh, &format!("{path} {depth} {bevel} {segments}"));
            assert!(volume(&mesh) > 0.0, "{path} {depth} {bevel} {segments}");
        }
    }
}

#[test]
fn near_coincident_contours_stay_closed() {
    // Each of these once left open or zero-length edges.
    for path in [
        // Pulling loops apart at a touching point crossed a contour one grid unit away.
        "M1 2L7 6A2 8 30 1 0 6 1L3 7Q4 5 3 7L4 6L5 2Q3 3 6 0ZM4 1L0 3C7 1 0 6 1 2L6 7\
         A5 7 30 0 1 2 6A1 8 30 1 1 6 4C4 3 4 5 0 5Q6 1 2 4ZM4 5C5 1 0 1 0 6C6 2 6 0 7 6\
         C5 0 3 7 1 2Q2 7 3 1Q7 6 5 4Z",
        // Bevel ring points a few grid units apart became the same vertex.
        "M0 1Q3 3 0 0L3 3ZM1 0A2 3 30 0 0 1 1L2 0L0 2Z",
        // Slivers too thin to pull apart.
        "M2 0C2 2 0 1 1 1L2 0C0 2 0 2 2 2L2 0L1 0C0 2 0 2 2 0Q0 2 0 1Z",
    ] {
        for (bevel, segments) in [(0.0, 0), (0.3, 2), (50.0, 5)] {
            let mesh = solid(path, 10.0, bevel, segments);
            assert!(!mesh.faces.is_empty(), "{path}");
            assert_closed(&mesh, &format!("{path} bevel {bevel}"));
            assert!(volume(&mesh) > 0.0, "{path} bevel {bevel}");
        }
    }
}

#[test]
fn random_paths_give_closed_solids() {
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let mut random = move |bound: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % bound
    };
    let mut solids = 0;
    for case in 0..600 {
        // Small coordinate ranges make coincident points and overlapping edges common.
        let range = [4, 8, 1000][case % 3];
        let point =
            |random: &mut dyn FnMut(u64) -> u64| format!("{} {}", random(range), random(range));
        let mut path = String::new();
        for _ in 0..1 + random(3) {
            path += &format!("M{}", point(&mut random));
            for _ in 0..2 + random(7) {
                let kind = if case % 2 == 0 { 0 } else { random(5) };
                path += &match kind {
                    0 | 1 => format!("L{}", point(&mut random)),
                    2 => format!("Q{} {}", point(&mut random), point(&mut random)),
                    3 => format!(
                        "C{} {} {}",
                        point(&mut random),
                        point(&mut random),
                        point(&mut random)
                    ),
                    _ => format!(
                        "A{} {} 30 {} {} {}",
                        random(range) + 1,
                        random(range) + 1,
                        random(2),
                        random(2),
                        point(&mut random)
                    ),
                };
            }
            path += "Z";
        }
        for (bevel, segments) in [(0.0, 0), (0.3, 2), (50.0, 5)] {
            let mesh = solid(&path, 10.0, bevel, segments);
            if !mesh.faces.is_empty() {
                assert_closed(&mesh, &format!("{path} bevel {bevel}"));
                assert!(volume(&mesh) > 0.0, "{path} bevel {bevel}");
                solids += 1;
            }
        }
    }
    assert!(solids > 1500, "{solids}");
}

#[test]
fn an_extruded_ring_shows_its_hole() {
    const SIZE: u32 = 64;
    let ring = format!("{CIRCLE} M50 0A50 50 0 0 0 -50 0A50 50 0 0 0 50 0Z");
    for bevel in [0.0, 10.0] {
        let mut scene = Scene3D::new().with_camera(Scene3DCamera::orthographic(
            Vec3::new(0.0, 0.0, 500.0),
            Vec3::new(0.0, 0.0, 0.0),
            128.0,
        ));
        scene.add_node(Node3D::new(
            geometry(&ring, 40.0, bevel, 4),
            Material3D::unlit(Color::rgb(255, 0, 0)),
        ));
        let image = render(&prepare(&scene, &Viewport3D::full(SIZE, SIZE)));
        let pixel = |x: u32, y: u32| -> [u8; 4] {
            let at = ((y * SIZE + x) * 4) as usize;
            image[at..at + 4].try_into().expect("four channels")
        };
        // Four world units per pixel: the hole spans 12.5 pixels around the centre and the
        // ring reaches 25 pixels from it.
        for (x, y) in [(32, 32), (32, 22), (41, 32), (2, 2), (61, 32)] {
            assert_eq!(pixel(x, y), [0; 4], "{x},{y} bevel {bevel}");
        }
        for (x, y) in [(50, 32), (13, 32), (32, 13), (32, 50), (45, 45)] {
            assert_eq!(pixel(x, y), [255, 0, 0, 255], "{x},{y} bevel {bevel}");
        }
    }
}
