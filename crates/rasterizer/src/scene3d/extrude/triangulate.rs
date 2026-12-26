//! Triangulation of polygons with holes: a sweep cuts them into y-monotone pieces (de Berg
//! et al., Computational Geometry, chapter 3), each triangulated with a stack. No points are
//! added or dropped and every boundary edge ends up in exactly one triangle, so caps and
//! side walls meet exactly.

use super::{orient, trace, Point};
use std::cmp::Reverse;
use std::collections::HashMap;

/// Counter-clockwise triangles, as indices into `points`, covering the area left of `loops`:
/// outer loops counter-clockwise, holes clockwise, none crossing or touching.
pub(super) fn triangulate(points: &[Point], loops: &[Vec<usize>]) -> Vec<[usize; 3]> {
    let mut prev = vec![usize::MAX; points.len()];
    let mut next = vec![usize::MAX; points.len()];
    for cycle in loops {
        let n = cycle.len();
        for i in 0..n {
            next[cycle[i]] = cycle[(i + 1) % n];
            prev[cycle[i]] = cycle[(i + n - 1) % n];
        }
    }
    let vertices: Vec<usize> = (0..points.len())
        .filter(|&v| next[v] != usize::MAX)
        .collect();
    let mut edges: Vec<[usize; 2]> = vertices.iter().map(|&v| [v, next[v]]).collect();
    for [a, b] in diagonals(points, &prev, &next, &vertices) {
        edges.push([a, b]);
        edges.push([b, a]);
    }
    let mut triangles = Vec::with_capacity(vertices.len() + 2 * loops.len());
    for face in trace(points, &edges) {
        monotone(points, &face, &mut triangles);
    }
    remove_slivers(points, &mut triangles);
    triangles
}

/// The order of the sweep: higher first, then further left.
fn sweep_key(p: Point) -> (Reverse<i64>, i64) {
    (Reverse(p.y), p.x)
}

/// Diagonals that leave no vertex with both neighbours on one side inside the polygon.
fn diagonals(
    points: &[Point],
    prev: &[usize],
    next: &[usize],
    vertices: &[usize],
) -> Vec<[usize; 2]> {
    let mut order = vertices.to_vec();
    order.sort_unstable_by_key(|&v| sweep_key(points[v]));
    let below = |a: usize, b: usize| sweep_key(points[a]) > sweep_key(points[b]);
    // Edges with the inside on their right, named by their upper end and sorted left to
    // right; `left_of` counts those left of a point.
    let mut status: Vec<usize> = Vec::new();
    let left_of = |status: &[usize], p: Point| {
        status.partition_point(|&e| orient(points[e], points[next[e]], p) > 0)
    };
    let mut helper = vec![usize::MAX; points.len()];
    let mut merges = vec![false; points.len()];
    let mut out = Vec::new();
    for &v in &order {
        let (p, n) = (prev[v], next[v]);
        let convex = orient(points[p], points[v], points[n]) > 0;
        // A diagonal to the helper of an edge, if that helper is a merge vertex.
        let close = |out: &mut Vec<[usize; 2]>, merges: &[bool], helper: usize| {
            if helper != usize::MAX && merges[helper] {
                out.push([v, helper]);
            }
        };
        match (below(p, v), below(n, v)) {
            // Start and split vertices.
            (true, true) => {
                let mut at = left_of(&status, points[v]);
                if !convex && at > 0 {
                    let edge = status[at - 1];
                    out.push([v, helper[edge]]);
                    helper[edge] = v;
                }
                at = left_of(&status, points[v]);
                status.insert(at, v);
                helper[v] = v;
            }
            // End and merge vertices.
            (false, false) => {
                close(&mut out, &merges, helper[p]);
                status.retain(|&e| e != p);
                if !convex {
                    merges[v] = true;
                    let at = left_of(&status, points[v]);
                    if at > 0 {
                        let edge = status[at - 1];
                        close(&mut out, &merges, helper[edge]);
                        helper[edge] = v;
                    }
                }
            }
            // Going down: the inside is on the right.
            (false, true) => {
                close(&mut out, &merges, helper[p]);
                status.retain(|&e| e != p);
                let at = left_of(&status, points[v]);
                status.insert(at, v);
                helper[v] = v;
            }
            // Going up: the inside is on the left.
            (true, false) => {
                let at = left_of(&status, points[v]);
                if at > 0 {
                    let edge = status[at - 1];
                    close(&mut out, &merges, helper[edge]);
                    helper[edge] = v;
                }
            }
        }
    }
    out.retain(|&[_, b]| b != usize::MAX);
    out
}

/// Triangulate a y-monotone polygon given counter-clockwise.
fn monotone(points: &[Point], face: &[usize], out: &mut Vec<[usize; 3]>) {
    let n = face.len();
    if n < 4 {
        if n == 3 {
            out.push([face[0], face[1], face[2]]);
        }
        return;
    }
    let key = |i: usize| sweep_key(points[face[i]]);
    let top = (0..n).min_by_key(|&i| key(i)).unwrap_or(0);
    let bottom = (0..n).max_by_key(|&i| key(i)).unwrap_or(0);
    // Merge the two chains from the top: forwards along the face is the left one.
    let mut order = vec![(face[top], true)];
    let (mut left, mut right) = ((top + 1) % n, (top + n - 1) % n);
    while left != bottom || right != bottom {
        if right == bottom || (left != bottom && key(left) < key(right)) {
            order.push((face[left], true));
            left = (left + 1) % n;
        } else {
            order.push((face[right], false));
            right = (right + n - 1) % n;
        }
    }
    order.push((face[bottom], true));

    // A fan from `u` over two neighbours on the chain of the second one.
    let fan = |u: usize, a: (usize, bool), b: (usize, bool)| {
        if b.1 {
            [a.0, b.0, u]
        } else {
            [b.0, a.0, u]
        }
    };
    let mut stack = vec![order[0], order[1]];
    for j in 2..order.len() - 1 {
        let (u, side) = order[j];
        if stack.last().is_some_and(|last| last.1 != side) {
            out.extend(stack.windows(2).map(|pair| fan(u, pair[0], pair[1])));
            stack = vec![order[j - 1], order[j]];
        } else {
            let Some(mut last) = stack.pop() else {
                continue;
            };
            while let Some(&top) = stack.last() {
                // Cut off `last` while the diagonal from `u` to `top` is inside.
                let triangle = if side {
                    [top.0, last.0, u]
                } else {
                    [u, last.0, top.0]
                };
                let [a, b, c] = triangle.map(|i| points[i]);
                if orient(a, b, c) <= 0 {
                    break;
                }
                out.push(triangle);
                last = top;
                stack.pop();
            }
            stack.push(last);
            stack.push((u, side));
        }
    }
    let u = order[order.len() - 1].0;
    out.extend(stack.windows(2).map(|pair| fan(u, pair[0], pair[1])));
}

/// Replaces triangles without area, which collinear points can leave, by flipping the
/// diagonal along their longest side.
fn remove_slivers(points: &[Point], triangles: &mut [[usize; 3]]) {
    let flat = |t: [usize; 3]| orient(points[t[0]], points[t[1]], points[t[2]]) == 0;
    let mut queue: Vec<usize> = (0..triangles.len())
        .filter(|&i| flat(triangles[i]))
        .collect();
    if queue.is_empty() {
        return;
    }
    let sides = |t: [usize; 3]| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])];
    let mut owner = HashMap::new();
    for (i, &t) in triangles.iter().enumerate() {
        owner.extend(sides(t).map(|side| (side, i)));
    }
    let mut budget = 8 * triangles.len();
    while let Some(i) = queue.pop() {
        let t = triangles[i];
        if budget == 0 || !flat(t) {
            continue;
        }
        budget -= 1;
        let length = |k: usize| {
            let (a, b) = (points[t[k]], points[t[(k + 1) % 3]]);
            (a.x - b.x) * (a.x - b.x) + (a.y - b.y) * (a.y - b.y)
        };
        let longest = (0..3).max_by_key(|&k| length(k)).unwrap_or(0);
        let [a, b, c] = [t[longest], t[(longest + 1) % 3], t[(longest + 2) % 3]];
        // `c` lies on the side `a b`; split the neighbour across it at `c`.
        let Some(&j) = owner.get(&(b, a)) else {
            continue;
        };
        let Some(&d) = triangles[j].iter().find(|&&v| v != a && v != b) else {
            continue;
        };
        for side in sides(triangles[i]).into_iter().chain(sides(triangles[j])) {
            owner.remove(&side);
        }
        triangles[i] = [c, a, d];
        triangles[j] = [b, c, d];
        for k in [i, j] {
            owner.extend(sides(triangles[k]).map(|side| (side, k)));
            if flat(triangles[k]) {
                queue.push(k);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::area2;
    use super::*;

    /// Triangulates and checks that the triangles are counter-clockwise, cover the area of
    /// the loops exactly and share their sides exactly.
    fn check(loops: &[&[(i64, i64)]]) {
        let mut points = Vec::new();
        let mut cycles = Vec::new();
        let mut area = 0;
        for coordinates in loops {
            let start = points.len();
            points.extend(coordinates.iter().map(|&(x, y)| Point { x, y }));
            cycles.push((start..points.len()).collect::<Vec<_>>());
            area += area2(&points[start..]);
        }
        let triangles = triangulate(&points, &cycles);
        let mut sides = HashMap::new();
        let mut covered = 0;
        for &[a, b, c] in &triangles {
            let twice = orient(points[a], points[b], points[c]);
            assert!(twice > 0, "flat or clockwise {a} {b} {c} in {loops:?}");
            covered += i128::from(twice);
            for side in [(a, b), (b, c), (c, a)] {
                *sides.entry(side).or_insert(0) += 1;
            }
        }
        assert_eq!(covered, area, "{loops:?}");
        for cycle in &cycles {
            for i in 0..cycle.len() {
                let side = (cycle[i], cycle[(i + 1) % cycle.len()]);
                assert_eq!(
                    sides.remove(&side),
                    Some(1),
                    "boundary {side:?} in {loops:?}"
                );
            }
        }
        for (&(a, b), &count) in &sides {
            assert_eq!(count, 1, "{loops:?}");
            assert_eq!(
                sides.get(&(b, a)),
                Some(&1),
                "diagonal {a} {b} in {loops:?}"
            );
        }
    }

    #[test]
    fn polygons_with_holes_and_collinear_points() {
        check(&[&[(0, 0), (9, 0), (9, 9), (0, 9)]]);
        check(&[
            &[(0, 0), (9, 0), (9, 9), (0, 9)],
            &[(3, 3), (3, 6), (6, 6), (6, 3)],
        ]);
        // A comb with teeth up and down, all on the same heights.
        check(&[&[
            (0, 0),
            (2, 0),
            (2, 4),
            (4, 4),
            (4, 0),
            (6, 0),
            (6, 4),
            (8, 4),
            (8, 0),
            (10, 0),
            (10, 10),
            (8, 10),
            (8, 6),
            (6, 6),
            (6, 10),
            (4, 10),
            (4, 6),
            (2, 6),
            (2, 10),
            (0, 10),
        ]]);
        // Points along straight sides, on the chains and on the flat top and bottom.
        check(&[&[
            (0, 0),
            (2, 0),
            (4, 0),
            (6, 2),
            (8, 4),
            (8, 6),
            (8, 8),
            (4, 8),
            (0, 8),
            (0, 5),
            (0, 3),
        ]]);
        // Holes side by side and above each other, lined up.
        check(&[
            &[(0, 0), (20, 0), (20, 20), (0, 20)],
            &[(2, 2), (2, 6), (6, 6), (6, 2)],
            &[(8, 2), (8, 6), (12, 6), (12, 2)],
            &[(2, 8), (2, 12), (6, 12), (6, 8)],
            &[(14, 14), (16, 18), (18, 14), (16, 10)],
        ]);
    }

    #[test]
    fn random_star_polygons_with_holes() {
        let mut state = 0x9E37_79B9_u64;
        let mut random = move |bound: i64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (state >> 33) as i64 % bound
        };
        for _ in 0..300 {
            // Points at increasing angles around a centre make a simple polygon.
            let mut ring = |cx: i64, cy: i64, inner: i64, spread: i64| {
                let corners = 3 + random(20);
                (0..corners)
                    .map(|i| {
                        let angle = (i as f64 + 0.5) * std::f64::consts::TAU / corners as f64;
                        let radius = (inner + random(spread)) as f64;
                        (
                            cx + (radius * angle.cos()).round() as i64,
                            cy + (radius * angle.sin()).round() as i64,
                        )
                    })
                    .collect::<Vec<_>>()
            };
            let outer = ring(0, 0, 400, 600);
            let mut hole = ring(0, 0, 40, 60);
            hole.reverse();
            let points: Vec<Vec<Point>> = [&outer, &hole]
                .iter()
                .map(|l| l.iter().map(|&(x, y)| Point { x, y }).collect())
                .collect();
            if super::super::outline::is_simple(&points) {
                check(&[&outer, &hole]);
            }
        }
    }
}
