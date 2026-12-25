//! Triangle meshes with smooth or hard vertex normals, built from a polygon [`Mesh3D`].

use crate::mesh3d::{Mesh3D, Vec3};
use std::collections::{HashMap, HashSet};

/// Faces meeting at a larger angle than this keep a hard edge.
pub(crate) const CREASE_ANGLE_DEG: f32 = 40.0;
/// A vertex shared by more faces than this smooths them in groups of similar direction.
const MAX_SEPARATE_FACES: usize = 64;
/// Steps per unit of the face normals that form one such group, about a degree apart.
const GROUP_STEPS: f32 = 64.0;
/// Steps per unit of the smoothed normals that share a vertex.
const VERTEX_STEPS: f32 = 1024.0;

/// A triangulated mesh ready for drawing.
#[derive(Debug, Clone, Default)]
pub(crate) struct TriMesh {
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    /// Triangle list.
    pub indices: Vec<u32>,
    /// Each polygon edge once, for wireframe drawing.
    pub edges: Vec<[Vec3; 2]>,
    pub min: Vec3,
    pub max: Vec3,
}

/// Triangulate `mesh` (faces are fans of convex polygons) and compute normals.
///
/// Vertices at the same position are welded first, so a UV seam does not leave a hard
/// edge, and faces with a zero-length side or no area are dropped.
pub(crate) fn build(mesh: &Mesh3D) -> TriMesh {
    let mut out = TriMesh::default();
    let (mut min, mut max) = (
        Vec3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY),
        Vec3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY),
    );
    for v in mesh.vertices.iter().filter(|v| finite(v)) {
        min = Vec3::new(min.x.min(v.x), min.y.min(v.y), min.z.min(v.z));
        max = Vec3::new(max.x.max(v.x), max.y.max(v.y), max.z.max(v.z));
    }
    if !finite(&min) || !finite(&max) {
        return out;
    }
    let extent = (max.x - min.x).max(max.y - min.y).max(max.z - min.z);
    let welded = weld(mesh, (extent * 1.0e-5).max(f32::MIN_POSITIVE));
    // Normals are computed on a unit-sized copy of the mesh, so that they do not depend on
    // the units it is modelled in.
    let to_unit = 1.0 / extent.max(f32::MIN_POSITIVE);
    let unit: Vec<Vec3> = mesh
        .vertices
        .iter()
        .map(|&v| scale(sub(v, min), to_unit))
        .collect();

    // Faces as cycles of welded ids paired with their source vertex.
    let mut faces: Vec<(Vec<(u32, usize)>, Vec3)> = Vec::with_capacity(mesh.faces.len());
    for face in &mesh.faces {
        if face
            .iter()
            .any(|&i| mesh.vertices.get(i).is_none_or(|v| !finite(v)))
        {
            continue;
        }
        let mut cycle: Vec<(u32, usize)> = Vec::with_capacity(face.len());
        for &i in face {
            if cycle.last().is_none_or(|&(id, _)| id != welded[i]) {
                cycle.push((welded[i], i));
            }
        }
        while cycle.len() > 1 && cycle.first().map(|c| c.0) == cycle.last().map(|c| c.0) {
            cycle.pop();
        }
        if cycle.len() < 3 {
            continue;
        }
        let normal = newell_normal(&unit, &cycle);
        let length = normal.length();
        if length <= 1.0e-12 {
            continue;
        }
        faces.push((cycle, scale(normal, 1.0 / length)));
    }

    // Per welded vertex, the normal of each face around it, and that normal weighted by the
    // face's corner angle.
    let mut around: HashMap<u32, Vec<(Vec3, Vec3)>> = HashMap::new();
    for (cycle, face_normal) in &faces {
        let n = cycle.len();
        for k in 0..n {
            let here = unit[cycle[k].1];
            let prev = sub(unit[cycle[(k + n - 1) % n].1], here).normalize();
            let next = sub(unit[cycle[(k + 1) % n].1], here).normalize();
            let angle = prev.dot(next).clamp(-1.0, 1.0).acos();
            let entry = (*face_normal, scale(*face_normal, angle));
            around.entry(cycle[k].0).or_default().push(entry);
        }
    }
    // Smoothing a vertex takes time quadratic in the number of faces around it. Where there
    // are very many, as at the centre of a cap, those with nearly the same normal are summed.
    for entries in around.values_mut() {
        if entries.len() > MAX_SEPARATE_FACES {
            *entries = merge_by_direction(entries);
        }
    }

    let crease = CREASE_ANGLE_DEG.to_radians().cos();
    let mut vertex_of: HashMap<(u32, [i32; 3]), u32> = HashMap::new();
    let mut edges: HashSet<(u32, u32)> = HashSet::new();
    let mut corners = Vec::new();
    for (cycle, face_normal) in &faces {
        corners.clear();
        for &(id, source) in cycle {
            let mut normal = Vec3::default();
            for &(direction, sum) in &around[&id] {
                if face_normal.dot(direction) >= crease {
                    normal = add(normal, sum);
                }
            }
            let normal = if normal.length() > 1.0e-6 {
                normal.normalize()
            } else {
                *face_normal
            };
            let key = (id, quantize(normal, VERTEX_STEPS));
            let index = *vertex_of.entry(key).or_insert_with(|| {
                out.positions.push(mesh.vertices[source]);
                out.normals.push(normal);
                (out.positions.len() - 1) as u32
            });
            corners.push(index);
        }
        for i in 1..corners.len() - 1 {
            out.indices
                .extend_from_slice(&[corners[0], corners[i], corners[i + 1]]);
        }
        let n = cycle.len();
        for k in 0..n {
            let (a, b) = (cycle[k], cycle[(k + 1) % n]);
            if edges.insert((a.0.min(b.0), a.0.max(b.0))) {
                out.edges.push([mesh.vertices[a.1], mesh.vertices[b.1]]);
            }
        }
    }
    out.min = min;
    out.max = max;
    out
}

/// Adds up the weighted normals whose face normals fall into the same step, each group
/// standing for the direction of its first face.
fn merge_by_direction(entries: &[(Vec3, Vec3)]) -> Vec<(Vec3, Vec3)> {
    let mut groups: Vec<(Vec3, Vec3)> = Vec::new();
    let mut group_of = HashMap::new();
    for &(direction, sum) in entries {
        let group = *group_of
            .entry(quantize(direction, GROUP_STEPS))
            .or_insert_with(|| {
                groups.push((direction, Vec3::default()));
                groups.len() - 1
            });
        groups[group].1 = add(groups[group].1, sum);
    }
    groups
}

/// The first vertex id within `tolerance` of each vertex.
fn weld(mesh: &Mesh3D, tolerance: f32) -> Vec<u32> {
    let cell = f64::from(tolerance) * 4.0;
    let key = |v: Vec3| [v.x, v.y, v.z].map(|c| (f64::from(c) / cell).floor() as i64);
    let mut grid: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
    let mut ids = Vec::with_capacity(mesh.vertices.len());
    for (i, &v) in mesh.vertices.iter().enumerate() {
        // Such a vertex matches nothing, and every one of them would land in the same cell.
        if !finite(&v) {
            ids.push(i as u32);
            continue;
        }
        let home = key(v);
        let mut found = None;
        'search: for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let near = [
                        home[0].saturating_add(dx),
                        home[1].saturating_add(dy),
                        home[2].saturating_add(dz),
                    ];
                    for &j in grid.get(&near).into_iter().flatten() {
                        let d = sub(mesh.vertices[j], v);
                        if d.x.abs() <= tolerance
                            && d.y.abs() <= tolerance
                            && d.z.abs() <= tolerance
                        {
                            found = Some(j as u32);
                            break 'search;
                        }
                    }
                }
            }
        }
        match found {
            Some(id) => ids.push(id),
            None => {
                grid.entry(home).or_default().push(i);
                ids.push(i as u32);
            }
        }
    }
    ids
}

/// Newell's method: twice the area-weighted normal of a polygon.
fn newell_normal(vertices: &[Vec3], cycle: &[(u32, usize)]) -> Vec3 {
    let origin = vertices[cycle[0].1];
    let mut sum = Vec3::default();
    for k in 1..cycle.len() - 1 {
        let a = sub(vertices[cycle[k].1], origin);
        let b = sub(vertices[cycle[k + 1].1], origin);
        sum = add(sum, a.cross(b));
    }
    sum
}

fn finite(v: &Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

fn quantize(n: Vec3, steps: f32) -> [i32; 3] {
    [n.x, n.y, n.z].map(|c| (c * steps).round() as i32)
}

fn add(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x + b.x, a.y + b.y, a.z + b.z)
}

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x - b.x, a.y - b.y, a.z - b.z)
}

fn scale(a: Vec3, s: f32) -> Vec3 {
    Vec3::new(a.x * s, a.y * s, a.z * s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene3d::Geometry3D;

    #[test]
    fn a_cube_keeps_hard_edges() {
        let cube = build(&Geometry3D::Cube { size: 2.0 }.to_mesh());
        assert_eq!(cube.indices.len(), 36);
        assert_eq!(cube.positions.len(), 24, "three normals per corner");
        assert_eq!(cube.edges.len(), 12);
        for n in &cube.normals {
            let axis = [n.x.abs(), n.y.abs(), n.z.abs()];
            assert!(axis.iter().any(|&c| (c - 1.0).abs() < 1.0e-6), "{n:?}");
        }
    }

    #[test]
    fn a_sphere_is_smooth_across_its_seam_and_poles() {
        let mesh = build(
            &Geometry3D::Sphere {
                radius: 5.0,
                rings: 16,
                sectors: 32,
            }
            .to_mesh(),
        );
        // One vertex per position: 15 rings of 32 plus the two poles.
        assert_eq!(mesh.positions.len(), 15 * 32 + 2);
        for (p, n) in mesh.positions.iter().zip(&mesh.normals) {
            assert!(p.normalize().dot(*n) > 0.99, "{p:?} {n:?}");
        }
    }

    #[test]
    fn a_fan_of_many_faces_is_built_quickly() {
        // Smoothing the centre used to take time quadratic in the number of faces around it.
        const SIDES: usize = 100_000;
        let mut mesh = Mesh3D {
            vertices: vec![Vec3::new(0.0, 0.0, 0.0)],
            faces: (0..SIDES)
                .map(|i| vec![0, 1 + i, 1 + (i + 1) % SIDES])
                .collect(),
        };
        mesh.vertices.extend((0..SIDES).map(|i| {
            let angle = std::f32::consts::TAU * i as f32 / SIDES as f32;
            Vec3::new(angle.cos(), angle.sin(), 0.0)
        }));
        let built = build(&mesh);
        assert_eq!(built.positions.len(), SIDES + 1);
        assert_eq!(built.indices.len(), 3 * SIDES);
        for n in &built.normals {
            assert!((n.z - 1.0).abs() < 1.0e-6, "{n:?}");
        }
    }

    #[test]
    fn vertices_that_are_not_finite_do_not_slow_welding() {
        // They match nothing, and used to pile up in one cell of the welding grid.
        const STRAYS: usize = 200_000;
        let mut vertices = vec![Vec3::new(f32::NAN, 0.0, 0.0); STRAYS];
        vertices.extend([
            Vec3::new(0.0, 0.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::new(0.0, 1.0, 0.0),
        ]);
        let built = build(&Mesh3D {
            vertices,
            faces: vec![vec![STRAYS, STRAYS + 1, STRAYS + 2]],
        });
        assert_eq!(built.indices, [0, 1, 2]);
    }
}
