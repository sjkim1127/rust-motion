//! SVG path to balloon mesh.
//!
//! The height comes from a Poisson problem, `lap(u) = -4` inside the outline and `u = 0` on it,
//! with `z = sqrt(u)`: a disc becomes an exact hemisphere and any other outline becomes the
//! matching soft cushion, without the ridge a distance-field extrusion leaves along the middle.
//! Ilya Baran and Jaakko Lehtinen describe this construction in "Notes on Inflating Curves", 2009.
//!
//! The equation is discretised with Shortley-Weller finite differences, which keep the boundary at
//! its true position between grid nodes, solved by red-black successive over-relaxation, and
//! triangulated with a marching-squares pass.

use crate::math::{v3, V3};
use crate::scene::MeshData;
use svgtypes::{SimplePathSegment, SimplifyingPathParser};

type P = [f32; 2];

/// Flattens one closed path into a polygon (the first sub-path only).
fn flatten(d: &str) -> Vec<P> {
    const STEPS: usize = 64;
    let mut out: Vec<P> = Vec::new();
    let mut cur = [0.0f32; 2];
    for seg in SimplifyingPathParser::from(d) {
        match seg.expect("valid path data") {
            SimplePathSegment::MoveTo { x, y } => {
                if !out.is_empty() {
                    break;
                }
                cur = [x as f32, y as f32];
                out.push(cur);
            }
            SimplePathSegment::LineTo { x, y } => {
                cur = [x as f32, y as f32];
                out.push(cur);
            }
            SimplePathSegment::CurveTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => {
                for i in 1..=STEPS {
                    let t = i as f32 / STEPS as f32;
                    let s = 1.0 - t;
                    let w = [s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t];
                    out.push([
                        w[0] * cur[0] + w[1] * x1 as f32 + w[2] * x2 as f32 + w[3] * x as f32,
                        w[0] * cur[1] + w[1] * y1 as f32 + w[2] * y2 as f32 + w[3] * y as f32,
                    ]);
                }
                cur = [x as f32, y as f32];
            }
            SimplePathSegment::Quadratic { x1, y1, x, y } => {
                for i in 1..=STEPS {
                    let t = i as f32 / STEPS as f32;
                    let s = 1.0 - t;
                    let w = [s * s, 2.0 * s * t, t * t];
                    out.push([
                        w[0] * cur[0] + w[1] * x1 as f32 + w[2] * x as f32,
                        w[0] * cur[1] + w[1] * y1 as f32 + w[2] * y as f32,
                    ]);
                }
                cur = [x as f32, y as f32];
            }
            SimplePathSegment::ClosePath => break,
        }
    }
    if out.len() > 1 {
        let (a, b) = (out[0], out[out.len() - 1]);
        if (a[0] - b[0]).abs() < 1e-5 && (a[1] - b[1]).abs() < 1e-5 {
            out.pop();
        }
    }
    out
}

/// Centres the polygon, flips SVG's y axis and scales it to width one.
fn normalise(mut p: Vec<P>) -> Vec<P> {
    let mut lo = [f32::MAX; 2];
    let mut hi = [f32::MIN; 2];
    for q in &p {
        for a in 0..2 {
            lo[a] = lo[a].min(q[a]);
            hi[a] = hi[a].max(q[a]);
        }
    }
    let s = 1.0 / (hi[0] - lo[0]);
    let c = [(lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5];
    for q in &mut p {
        *q = [(q[0] - c[0]) * s, (c[1] - q[1]) * s];
    }
    p
}

/// Positions where the outline crosses the line `axis == at`, sorted.
fn crossings(poly: &[P], axis: usize, at: f32) -> Vec<f32> {
    let other = 1 - axis;
    let mut out = Vec::new();
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        if (a[axis] > at) != (b[axis] > at) {
            let t = (at - a[axis]) / (b[axis] - a[axis]);
            out.push(a[other] + (b[other] - a[other]) * t);
        }
    }
    out.sort_by(f32::total_cmp);
    out
}

fn outward_normal(poly: &[P], q: P, ccw: bool) -> V3 {
    // Distance-weighted blend of the nearby edge normals, so corners stay smooth.
    let mut acc = V3::ZERO;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        let e = [b[0] - a[0], b[1] - a[1]];
        let l2 = e[0] * e[0] + e[1] * e[1];
        if l2 == 0.0 {
            continue;
        }
        let t = (((q[0] - a[0]) * e[0] + (q[1] - a[1]) * e[1]) / l2).clamp(0.0, 1.0);
        let d = [q[0] - a[0] - e[0] * t, q[1] - a[1] - e[1] * t];
        let dist = (d[0] * d[0] + d[1] * d[1]).sqrt();
        if dist < 0.012 {
            let w = 0.012 - dist;
            let n = v3(e[1], -e[0], 0.0).norm();
            acc += if ccw { n } else { -n } * (w * w * l2.sqrt());
        }
    }
    acc.norm()
}

/// Inflates an SVG path. The result has width one, lies in the XY plane and bulges `puff` toward
/// +Z and `puff * back` toward -Z.
pub fn inflate(path: &str, cells: usize, puff: f32, back: f32) -> MeshData {
    let poly = normalise(flatten(path));
    let area: f32 = (0..poly.len())
        .map(|i| {
            let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum();
    let ccw = area > 0.0;

    let h = 1.0 / cells as f32;
    let max_y = poly.iter().fold(0.0f32, |m, p| m.max(p[1].abs()));
    let nx = cells + 7;
    let ny = (2.0 * max_y / h).ceil() as usize + 7;
    // A tiny irrational-ish offset keeps grid lines off the outline's vertices.
    let x0 = -(nx as f32 - 1.0) * h * 0.5 + h * 0.013_7;
    let y0 = -(ny as f32 - 1.0) * h * 0.5 + h * 0.021_9;
    let xs: Vec<f32> = (0..nx).map(|i| x0 + i as f32 * h).collect();
    let ys: Vec<f32> = (0..ny).map(|j| y0 + j as f32 * h).collect();
    let rows: Vec<Vec<f32>> = ys.iter().map(|&y| crossings(&poly, 1, y)).collect();
    let cols: Vec<Vec<f32>> = xs.iter().map(|&x| crossings(&poly, 0, x)).collect();

    let mut inside = vec![false; nx * ny];
    for j in 0..ny {
        for i in 0..nx {
            inside[j * nx + i] = rows[j].iter().filter(|&&c| c < xs[i]).count() % 2 == 1;
        }
    }

    // Fraction of a cell from node (i, j) to the outline toward (di, dj).
    let theta = |i: usize, j: usize, di: isize, dj: isize| -> f32 {
        let (list, from, dir) = if di != 0 {
            (&rows[j], xs[i], di)
        } else {
            (&cols[i], ys[j], dj)
        };
        let mut best = f32::MAX;
        for &c in list {
            let d = (c - from) * dir as f32 / h;
            if d >= -1e-4 && d < best {
                best = d;
            }
        }
        if best > 1.0 {
            0.5
        } else {
            best.clamp(0.02, 1.0)
        }
    };

    // Shortley-Weller arms: (neighbour index, arm length) for W, E, S, N.
    let mut nodes: Vec<(usize, [(usize, f32); 4])> = Vec::new();
    const BOUND: usize = usize::MAX;
    for j in 1..ny - 1 {
        for i in 1..nx - 1 {
            let k = j * nx + i;
            if !inside[k] {
                continue;
            }
            let arm = |di: isize, dj: isize| {
                let q = (k as isize + di + dj * nx as isize) as usize;
                if inside[q] {
                    (q, 1.0)
                } else {
                    (BOUND, theta(i, j, di, dj))
                }
            };
            nodes.push((k, [arm(-1, 0), arm(1, 0), arm(0, -1), arm(0, 1)]));
        }
    }

    let mut u = vec![0.0f32; nx * ny];
    let omega = 2.0 / (1.0 + libm::sinf(std::f32::consts::PI / cells as f32));
    for _sweep in 0..cells * 4 {
        for colour in 0..2 {
            for &(k, a) in &nodes {
                if (k % nx + k / nx) % 2 != colour {
                    continue;
                }
                let val = |q: usize| if q == BOUND { 0.0 } else { u[q] };
                let (w, e, s, n) = (a[0].1 * h, a[1].1 * h, a[2].1 * h, a[3].1 * h);
                let cw = 2.0 / (w * (w + e));
                let ce = 2.0 / (e * (w + e));
                let cs = 2.0 / (s * (s + n));
                let cn = 2.0 / (n * (s + n));
                let diag = 2.0 / (w * e) + 2.0 / (s * n);
                let gs = (4.0
                    + cw * val(a[0].0)
                    + ce * val(a[1].0)
                    + cs * val(a[2].0)
                    + cn * val(a[3].0))
                    / diag;
                u[k] += omega * (gs - u[k]);
            }
        }
    }

    let mut mesh = MeshData::default();
    let mut front = vec![u32::MAX; nx * ny];
    let mut rear = vec![u32::MAX; nx * ny];
    for &(k, a) in &nodes {
        let (i, j) = (k % nx, k / nx);
        let val = |q: usize| if q == BOUND { 0.0 } else { u[q].max(0.0) };
        let (w, e, s, n) = (a[0].1 * h, a[1].1 * h, a[2].1 * h, a[3].1 * h);
        let c = u[k].max(0.0);
        let diff = |lo: f32, hi: f32, a: f32, b: f32| {
            (hi * a * a - lo * b * b + c * (b * b - a * a)) / (a * b * (a + b))
        };
        let ux = diff(val(a[0].0), val(a[1].0), w, e);
        let uy = diff(val(a[2].0), val(a[3].0), s, n);
        let z = c.sqrt() * puff;
        let nf = v3(-puff * ux, -puff * uy, 2.0 * c.sqrt()).norm();
        let nb = v3(-puff * back * ux, -puff * back * uy, -2.0 * c.sqrt()).norm();
        front[k] = mesh.push(v3(xs[i], ys[j], z), nf);
        rear[k] = mesh.push(v3(xs[i], ys[j], -z * back), nb);
    }

    // Outline vertices, one per crossed grid edge, shared by both faces.
    let mut edge_h = vec![u32::MAX; nx * ny];
    let mut edge_v = vec![u32::MAX; nx * ny];
    for j in 0..ny - 1 {
        for i in 0..nx - 1 {
            let k = j * nx + i;
            if inside[k] != inside[k + 1] {
                let x = if inside[k] {
                    xs[i] + theta(i, j, 1, 0) * h
                } else {
                    xs[i + 1] - theta(i + 1, j, -1, 0) * h
                };
                let n = outward_normal(&poly, [x, ys[j]], ccw);
                edge_h[k] = mesh.push(v3(x, ys[j], 0.0), n);
            }
            if inside[k] != inside[k + nx] {
                let y = if inside[k] {
                    ys[j] + theta(i, j, 0, 1) * h
                } else {
                    ys[j + 1] - theta(i, j + 1, 0, -1) * h
                };
                let n = outward_normal(&poly, [xs[i], y], ccw);
                edge_v[k] = mesh.push(v3(xs[i], y, 0.0), n);
            }
        }
    }

    // Marching squares, counter-clockwise seen from +Z.
    for j in 0..ny - 1 {
        for i in 0..nx - 1 {
            let k = j * nx + i;
            let corners = [k, k + 1, k + nx + 1, k + nx];
            let edges = [edge_h[k], edge_v[k + 1], edge_h[k + nx], edge_v[k]];
            for (face, flip) in [(&front, false), (&rear, true)] {
                let mut ring = [0u32; 8];
                let mut len = 0;
                for c in 0..4 {
                    if inside[corners[c]] {
                        ring[len] = face[corners[c]];
                        len += 1;
                    }
                    if inside[corners[c]] != inside[corners[(c + 1) % 4]] {
                        ring[len] = edges[c];
                        len += 1;
                    }
                }
                for t in 1..len.saturating_sub(1) {
                    if flip {
                        mesh.tri(ring[0], ring[t + 1], ring[t], 0);
                    } else {
                        mesh.tri(ring[0], ring[t], ring[t + 1], 0);
                    }
                }
            }
        }
    }
    mesh
}
