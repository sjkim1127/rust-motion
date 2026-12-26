//! Extrusion of SVG path data into a closed 3D mesh.
//!
//! # Shape
//!
//! The path is filled as SVG fills it, with the nonzero rule: any number of subpaths, holes,
//! islands inside holes, either direction, open subpaths closed implicitly and overlaps
//! merged. SVG's y axis points down and the 3D one up, so the shape is flipped to look the
//! same on screen, and the bounding box of the filled area is centred on the origin. One
//! SVG unit is one world unit. The solid spans `-depth / 2 ≤ z ≤ depth / 2`, with the front
//! cap facing `+z`, towards the default camera.
//!
//! # Bevel
//!
//! `bevel_radius` rounds the edges of both caps with a quarter circle drawn in
//! `bevel_segments` steps (at most 32). The side walls keep the full outline and each cap is
//! the outline inset by the radius, with mitered corners. A radius of 0 or 0 segments
//! leaves sharp edges.
//!
//! The radius used is `min(bevel_radius, depth / 2, 0.95 · d)`, where `d` is the first inset
//! at which the mitered outline splits into pieces, touches itself or loses a contour. Edges
//! that only shrink to nothing on the way are merged, so a rounded corner tighter than the
//! radius becomes a sharp one instead of limiting the bevel. One radius applies to the whole
//! path, and a radius below 0.05% of the solid's longest extent draws sharp edges.
//!
//! With two or more segments, an extra edge loop on the caps and side walls, just beyond the
//! rounded part, keeps their normals flat under crease-angle smooth shading.
//!
//! # Invalid input
//!
//! Malformed path data, a depth that is not positive, numbers beyond ±10⁹, paths that fill
//! no area and paths too complex to process give an empty mesh.

mod inset;
mod outline;
mod path;
#[cfg(test)]
mod tests;
mod triangulate;

use crate::mesh3d::{Mesh3D, Vec3};
use inset::Inset;
use outline::Outline;
use std::f64::consts::FRAC_PI_2;

/// Largest number of points the curves of a path are flattened into.
const MAX_POINTS: usize = 1 << 16;
/// Fewer bevel steps are used if the mesh would need more vertices than this.
const MAX_VERTICES: usize = 1 << 20;
const MAX_BEVEL_SEGMENTS: usize = 32;
/// Largest depth accepted.
const MAX_DEPTH: f64 = 1.0e9;
/// Share of the first forbidden inset that a bevel may use.
const SAFETY: f64 = 0.95;
/// Distance of the extra edge loop on flat faces from a rounded bevel, relative to its
/// radius.
const MARGIN: f64 = 0.04;
/// Smallest bevel drawn, relative to the size of the solid.
const MIN_BEVEL: f64 = 5.0e-4;

/// A point on the integer grid that every predicate runs on. Coordinates stay within ±2²⁴,
/// so cross products cannot overflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Point {
    x: i64,
    y: i64,
}

/// Twice the signed area of the triangle `a b c`: positive if `c` is left of `a → b`.
fn orient(a: Point, b: Point, c: Point) -> i64 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

/// Twice the signed area of a loop: positive when counter-clockwise.
fn area2(points: &[Point]) -> i128 {
    (0..points.len())
        .map(|i| {
            let (a, b) = (points[i], points[(i + 1) % points.len()]);
            i128::from(a.x) * i128::from(b.y) - i128::from(b.x) * i128::from(a.y)
        })
        .sum()
}

/// Closed walks over directed edges between `points`. At a point with several outgoing edges
/// a walk takes the first one clockwise from where it came, so it keeps following the
/// boundary of the same face on its left, and walks never cross.
fn trace(points: &[Point], edges: &[[usize; 2]]) -> Vec<Vec<usize>> {
    let mut outgoing = vec![Vec::new(); points.len()];
    for (e, &[from, _]) in edges.iter().enumerate() {
        outgoing[from].push(e);
    }
    let direction =
        |from: usize, to: usize| (points[to].x - points[from].x, points[to].y - points[from].y);
    // Whether `a` comes before `b` turning clockwise from `back`, with `back` itself last.
    let clockwise = |back: (i64, i64), a: (i64, i64), b: (i64, i64)| {
        let cross = |u: (i64, i64), v: (i64, i64)| u.0 * v.1 - u.1 * v.0;
        let late = |d: (i64, i64)| {
            let side = cross(back, d);
            side > 0 || (side == 0 && back.0 * d.0 + back.1 * d.1 > 0)
        };
        match (late(a), late(b)) {
            (false, true) => true,
            (true, false) => false,
            _ => cross(a, b) < 0,
        }
    };

    let mut used = vec![false; edges.len()];
    let mut walks = Vec::new();
    for start in 0..edges.len() {
        if used[start] {
            continue;
        }
        let mut walk = Vec::new();
        let mut edge = start;
        loop {
            used[edge] = true;
            let [from, to] = edges[edge];
            walk.push(from);
            let back = direction(to, from);
            let next = outgoing[to].iter().copied().reduce(|best, e| {
                if clockwise(
                    back,
                    direction(to, edges[e][1]),
                    direction(to, edges[best][1]),
                ) {
                    e
                } else {
                    best
                }
            });
            match next {
                Some(next) if !used[next] => edge = next,
                _ => break,
            }
        }
        walks.push(walk);
    }
    walks
}

/// The solid of `svg_path`, `depth` deep along z. Faces wind counter-clockwise seen from
/// outside. See the module documentation for the exact rules.
pub(crate) fn extrude(
    svg_path: &str,
    depth: f32,
    bevel_radius: f32,
    bevel_segments: usize,
) -> Mesh3D {
    build(
        svg_path,
        f64::from(depth),
        f64::from(bevel_radius),
        bevel_segments,
    )
    .unwrap_or_default()
}

fn build(svg_path: &str, depth: f64, radius: f64, segments: usize) -> Option<Mesh3D> {
    if !(depth > 0.0 && depth <= MAX_DEPTH) {
        return None;
    }
    let polylines = path::flatten(svg_path, MAX_POINTS)?;
    let outline = outline::outline(&polylines)?;
    let points: usize = outline.loops.iter().map(Vec::len).sum();
    let segments = segments
        .min(MAX_BEVEL_SEGMENTS)
        .min((MAX_VERTICES / points).saturating_sub(6) / 2);
    let radius = if segments > 0 && radius > 0.0 {
        radius.min(depth * 0.5)
    } else {
        0.0
    };
    let (levels, rings) = bevel(&outline, depth * 0.5, radius, segments).unwrap_or_else(|| {
        let levels = profile(depth * 0.5, 0.0, 0.0, 0);
        let rings = vec![outline.loops.clone(); levels.len()];
        (levels, rings)
    });
    Some(mesh(&outline, &levels, &rings))
}

/// One ring of the profile: the outline inset by `inset` path units, at height `z`.
#[derive(Debug, Clone, Copy)]
struct Level {
    inset: f64,
    z: f64,
}

/// The rings from the back cap to the front cap: a quarter circle of `radius` in `segments`
/// steps at both ends, and `margin` away from it on the flat faces one more ring.
fn profile(half: f64, radius: f64, margin: f64, segments: usize) -> Vec<Level> {
    let level = |inset, z| Level { inset, z };
    if radius == 0.0 {
        return vec![level(0.0, -half), level(0.0, half)];
    }
    // From the side wall up to the front cap, then mirrored for the back.
    let mut front = Vec::with_capacity(segments + 3);
    if margin > 0.0 {
        front.push(level(0.0, (half - radius - margin).max(0.0)));
    }
    front.push(level(0.0, half - radius));
    for step in 1..segments {
        let angle = FRAC_PI_2 * step as f64 / segments as f64;
        front.push(level(
            radius * (1.0 - angle.cos()),
            half - radius + radius * angle.sin(),
        ));
    }
    front.push(level(radius, half));
    if margin > 0.0 {
        front.push(level(radius + margin, half));
    }
    let mut levels: Vec<Level> = front.iter().rev().map(|l| level(l.inset, -l.z)).collect();
    levels.extend(front);
    // Near the largest radius the side wall has no height left.
    levels.dedup_by(|b, a| a.inset == b.inset && (a.z - b.z).abs() <= half * 1.0e-12);
    levels
}

/// The beveled profile and the ring of each of its levels, or `None` for sharp edges.
fn bevel(
    outline: &Outline,
    half: f64,
    radius: f64,
    segments: usize,
) -> Option<(Vec<Level>, Vec<Vec<Vec<Point>>>)> {
    let smallest = MIN_BEVEL * outline.size.max(2.0 * half);
    if radius < smallest {
        return None;
    }
    // No inset reaches half the size of the outline, so this only bounds the search.
    let radius = radius.min(outline.size * 0.5);
    // Reaching radius / SAFETY also covers the extra loop at radius + margin.
    let inset = Inset::new(&outline.loops, radius * outline.units / SAFETY);
    let first = inset.limit().map(|first| first / outline.units);
    let mut radius = first.map_or(radius, |first| radius.min(SAFETY * first));
    // Rounding to the grid next to the limit can still pinch a ring; smaller radii do not.
    for _ in 0..4 {
        if radius < smallest {
            break;
        }
        let margin = match segments {
            0 | 1 => 0.0,
            _ => first.map_or(MARGIN * radius, |first| {
                (MARGIN * radius).min((first - radius) * 0.5)
            }),
        };
        let levels = profile(half, radius, margin, segments);
        let rings: Vec<Vec<Vec<Point>>> = levels
            .iter()
            .map(|level| {
                if level.inset == 0.0 {
                    outline.loops.clone()
                } else {
                    inset.ring(level.inset * outline.units)
                }
            })
            .collect();
        // The back half of the profile has the insets of the front half.
        let front = &rings[rings.len() / 2..];
        if front.iter().all(|ring| is_usable(ring, outline)) {
            return Some((levels, rings));
        }
        radius *= 0.5;
    }
    None
}

/// Whether an inset ring can be drawn: it stays within the outline's bounds, every loop still
/// turns the same way as in the outline, and loops neither cross nor touch.
fn is_usable(ring: &[Vec<Point>], outline: &Outline) -> bool {
    // Checked first: the exact predicates below assume points within these bounds.
    let half = outline.size * outline.units * 0.5 + 1.0;
    let within = |p: &Point| {
        (p.x as f64 - outline.centre[0]).abs() <= half
            && (p.y as f64 - outline.centre[1]).abs() <= half
    };
    if !ring.iter().flatten().all(within) {
        return false;
    }
    let distinct: Vec<Vec<Point>> = ring
        .iter()
        .map(|points| {
            let mut points = points.clone();
            points.dedup();
            while points.len() > 1 && points.first() == points.last() {
                points.pop();
            }
            points
        })
        .collect();
    distinct
        .iter()
        .zip(&outline.loops)
        .all(|(a, b)| a.len() >= 3 && area2(a).signum() == area2(b).signum())
        && outline::is_simple(&distinct)
}

/// Stitches the rings into side faces and closes the first and last one with caps.
fn mesh(outline: &Outline, levels: &[Level], rings: &[Vec<Vec<Point>>]) -> Mesh3D {
    let mut vertices = Vec::new();
    // Per level and loop, the vertex of every point of the outline.
    let ids: Vec<Vec<Vec<usize>>> = levels
        .iter()
        .zip(rings)
        .map(|(level, ring)| {
            ring.iter()
                .map(|points| {
                    let n = points.len();
                    // Points that an inset has merged share a vertex.
                    let repeats = |i: usize| points[i] == points[(i + n - 1) % n];
                    let start = (0..n).find(|&i| !repeats(i)).unwrap_or(0);
                    let mut ids = vec![0; n];
                    for i in (start..n).chain(0..start) {
                        if i == start || !repeats(i) {
                            let p = points[i];
                            vertices.push(Vec3::new(
                                ((p.x as f64 - outline.centre[0]) / outline.units) as f32,
                                ((p.y as f64 - outline.centre[1]) / outline.units) as f32,
                                level.z as f32,
                            ));
                        }
                        ids[i] = vertices.len() - 1;
                    }
                    ids
                })
                .collect()
        })
        .collect();

    let mut faces = Vec::new();
    for pair in ids.windows(2) {
        for (low, high) in pair[0].iter().zip(&pair[1]) {
            for i in 0..low.len() {
                let j = (i + 1) % low.len();
                let mut face = vec![low[i], low[j], high[j], high[i]];
                face.dedup();
                if face.first() == face.last() {
                    face.pop();
                }
                if face.len() >= 3 {
                    faces.push(face);
                }
            }
        }
    }

    // The front and back caps have the same outline, that of the last ring.
    let (mut points, mut front, mut back) = (Vec::new(), Vec::new(), Vec::new());
    let mut loops = Vec::new();
    let last = levels.len() - 1;
    for (l, ring) in rings[last].iter().enumerate() {
        let n = ring.len();
        let mut cycle = Vec::with_capacity(n);
        for i in 0..n {
            if ids[last][l][i] != ids[last][l][(i + n - 1) % n] {
                cycle.push(points.len());
                points.push(ring[i]);
                front.push(ids[last][l][i]);
                back.push(ids[0][l][i]);
            }
        }
        loops.push(cycle);
    }
    for [a, b, c] in triangulate::triangulate(&points, &loops) {
        faces.push(vec![front[a], front[b], front[c]]);
        faces.push(vec![back[a], back[c], back[b]]);
    }
    Mesh3D { vertices, faces }
}
