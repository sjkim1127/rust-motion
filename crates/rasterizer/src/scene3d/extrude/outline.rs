//! The boundary of the area that closed polylines fill under the SVG nonzero rule.
//!
//! Points are snapped to an integer grid, so that every orientation test is exact. Edges are
//! split until they only meet at shared end points and pass no vertex closer than half a
//! unit (iterated snap rounding), coincident edges are merged with their direction counted,
//! and an edge belongs to the boundary when the winding number is zero on exactly one of its
//! sides. Loops that still touch at a point are pulled apart on a finer grid; if slivers are
//! too thin for that, the outline is rebuilt on a coarser grid.

use super::path::P;
use super::{area2, orient, trace, Point};
use std::collections::BTreeMap;
use std::f64::consts::{PI, TAU};

/// Smallest shape drawn, in path units. Far below it the grid scale would overflow.
const MIN_EXTENT: f64 = 1.0e-12;
/// Largest number of coarse grid units across the shape, where intersections are found.
const COARSE_UNITS: f64 = 65_536.0;
/// Fine units per coarse unit; separating touching loops needs the finer grid. Fine
/// coordinates stay below 2²⁴, exact in `f32`, so distinct points give distinct vertices.
const FINE_PER_COARSE: i64 = 512;
/// Largest number of edge pairs compared in one pass.
const MAX_PAIR_CHECKS: u64 = 1 << 27;
/// Largest number of edges after splitting.
const MAX_EDGES: usize = 1 << 18;
const MAX_PASSES: usize = 16;
/// Distance a corner is moved to separate loops that touch, in fine units. Snap rounding keeps
/// everything else at least half a coarse unit away.
const PINCH_GAP: f64 = (FINE_PER_COARSE / 8) as f64;

/// Closed loops on an integer grid with the filled area on their left: outer loops run
/// counter-clockwise, holes clockwise. Loops neither cross nor touch.
pub(super) struct Outline {
    pub loops: Vec<Vec<Point>>,
    /// Grid units per path unit.
    pub units: f64,
    /// Centre of the bounding box of the loops, rounded to a grid point.
    pub centre: [f64; 2],
    /// Longer side of that box, in path units.
    pub size: f64,
}

/// The nonzero outline of `polylines`, or `None` if they enclose no area or are too complex.
pub(super) fn outline(polylines: &[Vec<P>]) -> Option<Outline> {
    let mut min = [f64::INFINITY; 2];
    let mut max = [f64::NEG_INFINITY; 2];
    for p in polylines.iter().flatten() {
        for axis in 0..2 {
            min[axis] = min[axis].min(p[axis]);
            max[axis] = max[axis].max(p[axis]);
        }
    }
    let extent = (max[0] - min[0]).max(max[1] - min[1]);
    if !(extent >= MIN_EXTENT && extent.is_finite()) {
        return None;
    }
    let origin = [(min[0] + max[0]) * 0.5, (min[1] + max[1]) * 0.5];
    // A power of two, so that integer and other binary coordinates stay exact.
    let coarse = (COARSE_UNITS / extent).log2().floor().exp2();
    for shrink in [1.0, 0.25, 0.0625] {
        let outline = on_grid(polylines, origin, coarse * shrink)?;
        if is_simple(&outline.loops) {
            return Some(outline);
        }
    }
    tracing::warn!("SVG path has contours too close together to extrude");
    None
}

/// The outline of `polylines` around `origin` on a grid of `coarse` units per path unit.
fn on_grid(polylines: &[Vec<P>], origin: P, coarse: f64) -> Option<Outline> {
    let snap = |p: P| Point {
        x: ((p[0] - origin[0]) * coarse).round() as i64,
        y: ((p[1] - origin[1]) * coarse).round() as i64,
    };

    let mut edges = Vec::new();
    for polyline in polylines {
        let mut points: Vec<Point> = polyline.iter().map(|&p| snap(p)).collect();
        points.dedup();
        while points.len() > 1 && points.first() == points.last() {
            points.pop();
        }
        if points.len() > 1 {
            edges.extend((0..points.len()).map(|i| [points[i], points[(i + 1) % points.len()]]));
        }
    }
    let edges = resolve(edges)?;
    let boundary = filled_boundary(&merge(&edges))?;

    let mut points: Vec<Point> = boundary.iter().flatten().copied().collect();
    points.sort_unstable();
    points.dedup();
    let id = |p: Point| points.binary_search(&p).unwrap_or_default();
    let links: Vec<[usize; 2]> = boundary.iter().map(|&[a, b]| [id(a), id(b)]).collect();
    let mut loops: Vec<Vec<Point>> = trace(&points, &links)
        .into_iter()
        .map(|cycle| {
            cycle
                .into_iter()
                .map(|i| Point {
                    x: points[i].x * FINE_PER_COARSE,
                    y: points[i].y * FINE_PER_COARSE,
                })
                .collect()
        })
        .collect();

    let units = coarse * FINE_PER_COARSE as f64;
    separate_pinches(&mut loops);
    for points in &mut loops {
        remove_collinear(points);
    }
    loops.retain(|l| l.len() >= 3 && area2(l) != 0);

    let mut low = [i64::MAX; 2];
    let mut high = [i64::MIN; 2];
    for p in loops.iter().flatten() {
        low = [low[0].min(p.x), low[1].min(p.y)];
        high = [high[0].max(p.x), high[1].max(p.y)];
    }
    (!loops.is_empty()).then(|| Outline {
        centre: [
            ((low[0] + high[0]) / 2) as f64,
            ((low[1] + high[1]) / 2) as f64,
        ],
        size: (high[0] - low[0]).max(high[1] - low[1]) as f64 / units,
        units,
        loops,
    })
}

/// Whether the loops neither cross, touch nor overlap, themselves or each other.
pub(super) fn is_simple(loops: &[Vec<Point>]) -> bool {
    let mut points: Vec<Point> = loops.iter().flatten().copied().collect();
    points.sort_unstable();
    if points.windows(2).any(|w| w[0] == w[1]) {
        return false;
    }
    let edges: Vec<[Point; 2]> = loops
        .iter()
        .flat_map(|l| (0..l.len()).map(move |i| [l[i], l[(i + 1) % l.len()]]))
        .collect();
    find_splits(&edges, false).is_some_and(|splits| splits.is_empty())
}

/// Split edges until they only meet at shared end points, snapping nearby edges onto vertices.
fn resolve(mut edges: Vec<[Point; 2]>) -> Option<Vec<[Point; 2]>> {
    for _ in 0..MAX_PASSES {
        if edges.len() > MAX_EDGES {
            break;
        }
        let splits = find_splits(&edges, true)?;
        if splits.is_empty() {
            return Some(edges);
        }
        edges = split(&edges, splits);
    }
    tracing::warn!("SVG path is too tangled to extrude");
    None
}

/// Where edges have to be split, as `(edge, point)` pairs, by sweep and prune. With `snap`,
/// also where an edge passes through the pixel of another edge's end point. `None` when the
/// search exceeds its budget.
fn find_splits(edges: &[[Point; 2]], snap: bool) -> Option<Vec<(usize, Point)>> {
    // Sweep along the axis in which the edges are shorter, so fewer pairs overlap.
    let spread = |axis: fn(Point) -> i64| -> i64 {
        edges.iter().map(|[a, b]| (axis(*a) - axis(*b)).abs()).sum()
    };
    let (along, across): (fn(Point) -> i64, fn(Point) -> i64) =
        if spread(|p| p.x) <= spread(|p| p.y) {
            (|p| p.x, |p| p.y)
        } else {
            (|p| p.y, |p| p.x)
        };
    let range = |e: &[Point; 2], axis: fn(Point) -> i64| {
        let (a, b) = (axis(e[0]), axis(e[1]));
        (a.min(b), a.max(b))
    };
    let mut order: Vec<usize> = (0..edges.len()).collect();
    order.sort_unstable_by_key(|&i| (range(&edges[i], along).0, i));

    let mut splits = Vec::new();
    let mut checks = 0u64;
    for (k, &i) in order.iter().enumerate() {
        let end = range(&edges[i], along).1;
        let (low, high) = range(&edges[i], across);
        for &j in &order[k + 1..] {
            if range(&edges[j], along).0 > end {
                break;
            }
            checks += 1;
            let (other_low, other_high) = range(&edges[j], across);
            if other_low <= high && other_high >= low {
                meet((i, edges[i]), (j, edges[j]), snap, &mut splits);
            }
        }
        if checks > MAX_PAIR_CHECKS || splits.len() > MAX_EDGES {
            tracing::warn!("SVG path has too many overlapping edges to extrude");
            return None;
        }
    }
    Some(splits)
}

/// The split points two edges need where they cross, touch or, with `snap`, pass within half a
/// unit of each other's end points.
fn meet(
    (i, [a, b]): (usize, [Point; 2]),
    (j, [c, d]): (usize, [Point; 2]),
    snap: bool,
    splits: &mut Vec<(usize, Point)>,
) {
    let (o1, o2) = (orient(a, b, c), orient(a, b, d));
    let (o3, o4) = (orient(c, d, a), orient(c, d, b));
    if o1.signum() * o2.signum() < 0 && o3.signum() * o4.signum() < 0 {
        // The exact crossing a + (b - a) o3 / (o3 - o4), rounded to the nearest grid point.
        let mut den = i128::from(o3) - i128::from(o4);
        let sign = den.signum();
        den *= sign;
        let round = |from: i64, to: i64| {
            let num = (i128::from(from) * den) + i128::from(o3) * sign * i128::from(to - from);
            (2 * num + den).div_euclid(2 * den) as i64
        };
        let x = Point {
            x: round(a.x, b.x),
            y: round(a.y, b.y),
        };
        for (edge, ends) in [(i, [a, b]), (j, [c, d])] {
            if !ends.contains(&x) {
                splits.push((edge, x));
            }
        }
        return;
    }
    for (side, p, edge, [from, to]) in [
        (o1, c, i, [a, b]),
        (o2, d, i, [a, b]),
        (o3, a, j, [c, d]),
        (o4, b, j, [c, d]),
    ] {
        let within = p != from
            && p != to
            && p.x >= from.x.min(to.x)
            && p.x <= from.x.max(to.x)
            && p.y >= from.y.min(to.y)
            && p.y <= from.y.max(to.y);
        // The line crosses the unit square around `p` if `p` is this close to it.
        let close = || {
            if snap {
                2 * side.abs() <= (to.x - from.x).abs() + (to.y - from.y).abs()
            } else {
                side == 0
            }
        };
        if within && close() {
            splits.push((edge, p));
        }
    }
}

fn split(edges: &[[Point; 2]], mut splits: Vec<(usize, Point)>) -> Vec<[Point; 2]> {
    let along = |edge: usize, p: Point| {
        let [a, b] = edges[edge];
        (p.x - a.x) * (b.x - a.x) + (p.y - a.y) * (b.y - a.y)
    };
    splits.sort_unstable_by_key(|&(edge, p)| (edge, along(edge, p), p));
    let mut out = Vec::with_capacity(edges.len() + splits.len());
    let mut next = 0;
    for (edge, &[a, b]) in edges.iter().enumerate() {
        let mut from = a;
        while next < splits.len() && splits[next].0 == edge {
            let p = splits[next].1;
            if p != from {
                out.push([from, p]);
                from = p;
            }
            next += 1;
        }
        if from != b {
            out.push([from, b]);
        }
    }
    out
}

/// Each distinct segment once, from its smaller to its larger end point, with the number of
/// edges running that way minus the number running back.
fn merge(edges: &[[Point; 2]]) -> Vec<(Point, Point, i64)> {
    let mut keyed: Vec<(Point, Point, i64)> = edges
        .iter()
        .map(|&[a, b]| if a < b { (a, b, 1) } else { (b, a, -1) })
        .collect();
    keyed.sort_unstable_by_key(|&(a, b, _)| (a, b));
    let mut out: Vec<(Point, Point, i64)> = Vec::with_capacity(keyed.len());
    for (a, b, weight) in keyed {
        match out.last_mut() {
            Some(last) if last.0 == a && last.1 == b => last.2 += weight,
            _ => out.push((a, b, weight)),
        }
    }
    out.retain(|segment| segment.2 != 0);
    out
}

/// The segments with a zero winding number on exactly one side, directed with the filled side
/// on their left, or `None` when finding them would take too many tests.
fn filled_boundary(segments: &[(Point, Point, i64)]) -> Option<Vec<[Point; 2]>> {
    if segments.is_empty() {
        return Some(Vec::new());
    }
    let transpose = |p: Point| Point { x: p.y, y: p.x };
    let transposed: Vec<(Point, Point, i64)> = segments
        .iter()
        .map(|&(a, b, weight)| (transpose(a), transpose(b), weight))
        .collect();
    // Winding numbers are counted along rays: cast them along the axis in which they meet
    // fewer segments, so that many edges side by side are only costly in both directions.
    let (along_x, along_y) = (Strips::new(segments), Strips::new(&transposed));
    if along_x.tests.min(along_y.tests) > MAX_PAIR_CHECKS {
        tracing::warn!("SVG path has too many long edges side by side to extrude");
        return None;
    }
    Some(if along_x.tests <= along_y.tests {
        boundary_by_rays(segments, &along_x)
    } else {
        // Transposing mirrors the figure, which puts the filled side on the right.
        boundary_by_rays(&transposed, &along_y)
            .into_iter()
            .map(|[a, b]| [transpose(b), transpose(a)])
            .collect()
    })
}

/// Horizontal strips of doubled y, which narrow down the segments a ray towards +x can meet.
struct Strips {
    low: i64,
    height: i64,
    count: usize,
    /// Segments tested when a ray is cast from every segment.
    tests: u64,
}

impl Strips {
    fn new(segments: &[(Point, Point, i64)]) -> Self {
        let ys = segments.iter().flat_map(|s| [2 * s.0.y, 2 * s.1.y]);
        let (low, high) = ys.fold((i64::MAX, i64::MIN), |(l, h), y| (l.min(y), h.max(y)));
        let count = (segments.len() as f64).sqrt().ceil().min(1024.0) as usize;
        let mut strips = Self {
            low,
            height: (high - low) / count as i64 + 1,
            count,
            tests: 0,
        };
        // How many segments cross each strip, from where they enter and leave.
        let mut load = vec![0i64; count + 1];
        for &(a, b, _) in segments {
            if a.y != b.y {
                load[strips.of(2 * a.y.min(b.y))] += 1;
                load[strips.of(2 * a.y.max(b.y)) + 1] -= 1;
            }
        }
        for i in 1..load.len() {
            load[i] += load[i - 1];
        }
        strips.tests = segments
            .iter()
            .map(|&(a, b, _)| load[strips.of(a.y + b.y)] as u64)
            .sum();
        strips
    }

    /// The strip of a doubled y within the range of the segments.
    fn of(&self, y: i64) -> usize {
        ((y - self.low) / self.height) as usize
    }
}

/// [`filled_boundary`] with rays towards +x, over the strips of `segments`.
fn boundary_by_rays(segments: &[(Point, Point, i64)], strips: &Strips) -> Vec<[Point; 2]> {
    let double = |p: Point| Point {
        x: 2 * p.x,
        y: 2 * p.y,
    };
    let mut buckets = vec![Vec::new(); strips.count];
    for (i, &(a, b, _)) in segments.iter().enumerate() {
        if a.y != b.y {
            let (from, to) = (2 * a.y.min(b.y), 2 * a.y.max(b.y));
            for bucket in &mut buckets[strips.of(from)..=strips.of(to)] {
                bucket.push(i);
            }
        }
    }

    let mut boundary = Vec::new();
    for (i, &(a, b, weight)) in segments.iter().enumerate() {
        // Winding number just beside the midpoint, at midpoint + (e, e²) for a tiny e: a ray
        // towards +x from there never crosses the segment itself.
        let mid = Point {
            x: a.x + b.x,
            y: a.y + b.y,
        };
        let mut winding = 0;
        for &other in &buckets[strips.of(mid.y)] {
            let (c, d, w) = segments[other];
            if other == i {
                continue;
            }
            let (c, d) = (double(c), double(d));
            if d.y > c.y {
                if c.y <= mid.y && mid.y < d.y && orient(c, d, mid) > 0 {
                    winding += w;
                }
            } else if d.y <= mid.y && mid.y < c.y && orient(c, d, mid) < 0 {
                winding -= w;
            }
        }
        // That point lies left of the segment if the segment runs down, or right if flat.
        let point_is_left = if a.y != b.y { b.y < a.y } else { b.x > a.x };
        let (left, right) = if point_is_left {
            (winding, winding - weight)
        } else {
            (winding + weight, winding)
        };
        match (left != 0, right != 0) {
            (true, false) => boundary.push([a, b]),
            (false, true) => boundary.push([b, a]),
            _ => {}
        }
    }
    boundary
}

/// Moves loop corners that share a position apart, each into the filled wedge it turns
/// around, so that loops which touch become separate.
fn separate_pinches(loops: &mut [Vec<Point>]) {
    let mut uses: BTreeMap<Point, u32> = BTreeMap::new();
    for &p in loops.iter().flatten() {
        *uses.entry(p).or_default() += 1;
    }
    for points in loops.iter_mut() {
        let n = points.len();
        *points = (0..n)
            .map(|i| {
                let v = points[i];
                if uses.get(&v).is_none_or(|&count| count < 2) {
                    return v;
                }
                let (last, next) = (points[(i + n - 1) % n], points[(i + 1) % n]);
                let toward = |p: Point| ((p.x - v.x) as f64, (p.y - v.y) as f64);
                let ((bx, by), (ox, oy)) = (toward(last), toward(next));
                // The filled wedge turns counter-clockwise from the next point to the last.
                let mut sweep = (ox * by - oy * bx).atan2(ox * bx + oy * by);
                if sweep <= 0.0 {
                    sweep += TAU;
                }
                let bisector = oy.atan2(ox) + sweep * 0.5;
                let moved = |reach: f64| Point {
                    x: v.x + (reach * bisector.cos()).round() as i64,
                    y: v.y + (reach * bisector.sin()).round() as i64,
                };
                let inside = |q: &Point| {
                    let (after, before) = (orient(v, next, *q) > 0, orient(v, last, *q) < 0);
                    if sweep < PI {
                        after && before
                    } else {
                        after || before
                    }
                };
                // Rounding can leave a narrow wedge; a step twice as long is less likely to.
                [PINCH_GAP, 2.0 * PINCH_GAP]
                    .into_iter()
                    .map(moved)
                    .find(inside)
                    .unwrap_or_else(|| moved(PINCH_GAP))
            })
            .collect();
    }
}

/// Drops repeated points and points on straight runs.
fn remove_collinear(points: &mut Vec<Point>) {
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    for &p in points.iter() {
        while out.len() >= 2 && orient(out[out.len() - 2], out[out.len() - 1], p) == 0 {
            out.pop();
        }
        if out.last() != Some(&p) {
            out.push(p);
        }
    }
    let mut first = 0;
    while out.len() - first >= 3 {
        let last = out.len() - 1;
        if out[last] == out[first] || orient(out[last - 1], out[last], out[first]) == 0 {
            out.pop();
        } else if orient(out[last], out[first], out[first + 1]) == 0 {
            first += 1;
        } else {
            break;
        }
    }
    out.drain(..first);
    *points = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x: f64, y: f64, side: f64) -> Vec<P> {
        vec![[x, y], [x + side, y], [x + side, y + side], [x, y + side]]
    }

    fn areas(outline: &Outline) -> Vec<f64> {
        let mut areas: Vec<f64> = outline
            .loops
            .iter()
            .map(|l| area2(l) as f64 / 2.0 / (outline.units * outline.units))
            .collect();
        areas.sort_by(f64::total_cmp);
        areas
    }

    fn assert_areas(polylines: &[Vec<P>], expected: &[f64]) {
        let outline = outline(polylines).expect("outline");
        assert!(is_simple(&outline.loops));
        let actual = areas(&outline);
        assert_eq!(actual.len(), expected.len(), "{actual:?}");
        for (a, e) in actual.iter().zip(expected) {
            assert!((a - e).abs() < 0.05, "{actual:?} != {expected:?}");
        }
    }

    #[test]
    fn nonzero_winding_decides_what_is_filled() {
        let outer = square(0.0, 0.0, 100.0);
        let mut hole = square(20.0, 20.0, 60.0);
        // Same direction: winding 2 inside, no hole.
        assert_areas(&[outer.clone(), hole.clone()], &[10_000.0]);
        hole.reverse();
        assert_areas(&[outer.clone(), hole.clone()], &[-3600.0, 10_000.0]);
        // An island inside the hole, in either direction.
        let mut island = square(40.0, 40.0, 20.0);
        for _ in 0..2 {
            assert_areas(
                &[outer.clone(), hole.clone(), island.clone()],
                &[-3600.0, 400.0, 10_000.0],
            );
            island.reverse();
        }
    }

    #[test]
    fn overlapping_and_abutting_subpaths_merge() {
        // Two overlapping squares.
        assert_areas(&[square(0.0, 0.0, 10.0), square(5.0, 5.0, 10.0)], &[175.0]);
        // Two squares sharing a side, and one sharing part of a side.
        assert_areas(&[square(0.0, 0.0, 10.0), square(10.0, 0.0, 10.0)], &[200.0]);
        assert_areas(&[square(0.0, 0.0, 10.0), square(10.0, 3.0, 4.0)], &[116.0]);
        // The same square twice, then once forwards and once backwards.
        assert_areas(&[square(0.0, 0.0, 10.0), square(0.0, 0.0, 10.0)], &[100.0]);
        let mut back = square(0.0, 0.0, 10.0);
        back.reverse();
        assert!(outline(&[square(0.0, 0.0, 10.0), back]).is_none());
    }

    #[test]
    fn crossings_and_touching_points_become_separate_loops() {
        // A bow tie: two triangles of opposite winding that meet in the middle.
        let bow_tie = vec![[0.0, 0.0], [10.0, 10.0], [10.0, 0.0], [0.0, 10.0]];
        assert_areas(&[bow_tie], &[25.0, 25.0]);
        // Squares touching at a corner.
        assert_areas(
            &[square(0.0, 0.0, 10.0), square(10.0, 10.0, 10.0)],
            &[100.0, 100.0],
        );
        // A hole touching the outer loop at one point.
        let hole = vec![[50.0, 0.0], [30.0, 30.0], [70.0, 30.0]];
        let outline = outline(&[square(0.0, 0.0, 100.0), hole]).expect("outline");
        assert_eq!(outline.loops.len(), 1);
        assert!(is_simple(&outline.loops));
    }

    #[test]
    fn a_five_pointed_star_fills_its_centre() {
        let star: Vec<P> = (0..5)
            .map(|i| {
                let a = f64::from(i * 2 % 5) * TAU / 5.0;
                [100.0 * a.sin(), 100.0 * a.cos()]
            })
            .collect();
        let outline = outline(&[star]).expect("outline");
        assert_eq!(outline.loops.len(), 1);
        assert_eq!(outline.loops[0].len(), 10);
        assert!(is_simple(&outline.loops));
    }

    #[test]
    fn straight_runs_lose_their_inner_points() {
        let square = vec![
            [0.0, 0.0],
            [5.0, 0.0],
            [10.0, 0.0],
            [10.0, 10.0],
            [5.0, 10.0],
            [0.0, 10.0],
            [0.0, 5.0],
        ];
        let outline = outline(&[square]).expect("outline");
        assert_eq!(outline.loops[0].len(), 4);
    }

    #[test]
    fn tall_bars_keep_their_holes() {
        // Far fewer edges are beside each other along x than along y here.
        let mut polylines = Vec::new();
        for i in 0..20 {
            let x = f64::from(i) * 3.0;
            polylines.push(vec![[x, 0.0], [x + 1.0, 0.0], [x + 1.0, 300.0], [x, 300.0]]);
            polylines.push(vec![
                [x + 0.25, 10.0],
                [x + 0.25, 290.0],
                [x + 0.75, 290.0],
                [x + 0.75, 10.0],
            ]);
        }
        let mut expected = vec![-140.0; 20];
        expected.extend([300.0; 20]);
        assert_areas(&polylines, &expected);
    }

    #[test]
    fn winding_tests_are_limited() {
        // Long segments along x and along y: rays along either axis meet thousands of them.
        let segments: Vec<(Point, Point, i64)> = (0..9000)
            .flat_map(|i| {
                [
                    (Point { x: 0, y: i }, Point { x: 100_000, y: i }, 1),
                    (Point { x: i, y: 0 }, Point { x: i, y: 100_000 }, 1),
                ]
            })
            .collect();
        assert!(filled_boundary(&segments).is_none());
    }

    #[test]
    fn lines_and_points_enclose_nothing() {
        for polyline in [
            vec![[1.0, 1.0]],
            vec![[0.0, 0.0], [10.0, 0.0]],
            vec![[0.0, 0.0], [10.0, 0.0], [20.0, 0.0]],
            vec![[0.0, 0.0], [10.0, 10.0], [0.0, 0.0]],
        ] {
            assert!(
                outline(std::slice::from_ref(&polyline)).is_none(),
                "{polyline:?}"
            );
        }
    }
}
