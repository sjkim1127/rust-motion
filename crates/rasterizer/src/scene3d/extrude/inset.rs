//! Mitered inward offset of an outline, computed as a wavefront: every edge moves into the
//! filled side at unit speed and vertices travel along the mitered bisectors. An edge that
//! shrinks to nothing merges its two ends into one vertex (an edge event). The first offset
//! at which the wavefront would split, touch itself or lose a loop is its limit.
//!
//! All lengths are in grid units.

use super::Point;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// Tolerance of the contact tests.
const EPS: f64 = 1.0e-6;
/// Edges tested for contact before the offset is given up.
const MAX_CONTACT_TESTS: u64 = 1 << 26;
/// Box references a grid holds at most; it gets coarser rather than hold more.
const MAX_GRID_ENTRIES: usize = 1 << 22;

type P = [f64; 2];

#[derive(Debug, Clone, Copy)]
struct Vertex {
    /// Position at offset `born`; the vertex exists until offset `died`.
    origin: P,
    born: f64,
    died: f64,
    velocity: P,
    prev: usize,
    next: usize,
    edge_in: usize,
    edge_out: usize,
    /// The vertex this one merged into.
    successor: usize,
    ring: usize,
}

/// The line `normal · p = level + offset`; `normal` points to the filled side.
#[derive(Debug, Clone, Copy)]
struct Edge {
    normal: P,
    tangent: P,
    level: f64,
}

/// The offset at which the edge from `from` to `to` shrinks to nothing.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Collapse {
    at: f64,
    from: usize,
    to: usize,
}

impl Eq for Collapse {}

impl Ord for Collapse {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.at
            .total_cmp(&other.at)
            .then_with(|| (self.from, self.to).cmp(&(other.from, other.to)))
    }
}

impl PartialOrd for Collapse {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

pub(super) struct Inset {
    edges: Vec<Edge>,
    /// The first vertices are those of the outline, loop by loop; merged ones follow.
    vertices: Vec<Vertex>,
    sizes: Vec<usize>,
    limit: Option<f64>,
}

impl Inset {
    /// The wavefront of `loops` up to the offset `reach`.
    pub(super) fn new(loops: &[Vec<Point>], reach: f64) -> Self {
        let mut inset = Self {
            edges: Vec::new(),
            vertices: Vec::new(),
            sizes: loops.iter().map(Vec::len).collect(),
            limit: None,
        };
        let float = |p: Point| [p.x as f64, p.y as f64];
        for (ring, points) in loops.iter().enumerate() {
            let first = inset.vertices.len();
            let n = points.len();
            for i in 0..n {
                let (a, b) = (float(points[i]), float(points[(i + 1) % n]));
                let length = (b[0] - a[0]).hypot(b[1] - a[1]);
                let tangent = [(b[0] - a[0]) / length, (b[1] - a[1]) / length];
                let normal = [-tangent[1], tangent[0]];
                inset.edges.push(Edge {
                    normal,
                    tangent,
                    level: dot(normal, a),
                });
                inset.vertices.push(Vertex {
                    origin: a,
                    born: 0.0,
                    died: f64::INFINITY,
                    velocity: [0.0; 2],
                    prev: first + (i + n - 1) % n,
                    next: first + (i + 1) % n,
                    edge_in: first + (i + n - 1) % n,
                    edge_out: first + i,
                    successor: usize::MAX,
                    ring,
                });
            }
        }
        for v in 0..inset.vertices.len() {
            let vertex = inset.vertices[v];
            let normals = [vertex.edge_in, vertex.edge_out].map(|e| inset.edges[e].normal);
            match miter(normals[0], normals[1]) {
                Some(velocity) => inset.vertices[v].velocity = velocity,
                None => inset.limit_at(0.0),
            }
        }
        if inset.limit.is_none() {
            inset.merge_edges(reach);
            inset.find_contacts(reach);
        }
        inset
    }

    /// The first offset that is not allowed, if there is one within `reach`.
    pub(super) fn limit(&self) -> Option<f64> {
        self.limit
    }

    /// Every outline vertex at `offset`, which must not exceed the limit. Merged vertices
    /// coincide.
    pub(super) fn ring(&self, offset: f64) -> Vec<Vec<Point>> {
        // A successor always has a larger index than the vertices merged into it.
        let mut current: Vec<usize> = (0..self.vertices.len()).collect();
        for v in (0..self.vertices.len()).rev() {
            if self.vertices[v].died <= offset {
                current[v] = current[self.vertices[v].successor];
            }
        }
        let mut id = 0;
        self.sizes
            .iter()
            .map(|&n| {
                let ring = (id..id + n)
                    .map(|v| {
                        let p = self.position(current[v], offset);
                        Point {
                            x: p[0].round() as i64,
                            y: p[1].round() as i64,
                        }
                    })
                    .collect();
                id += n;
                ring
            })
            .collect()
    }

    fn limit_at(&mut self, offset: f64) {
        self.limit = Some(self.limit.map_or(offset, |limit| limit.min(offset)));
    }

    fn position(&self, v: usize, offset: f64) -> P {
        let vertex = &self.vertices[v];
        let t = offset - vertex.born;
        [
            vertex.origin[0] + vertex.velocity[0] * t,
            vertex.origin[1] + vertex.velocity[1] * t,
        ]
    }

    /// Queue the collapse of the edge that leaves `from`.
    fn schedule(&self, from: usize, reach: f64, queue: &mut BinaryHeap<Reverse<Collapse>>) {
        let u = &self.vertices[from];
        let to = u.next;
        let v = &self.vertices[to];
        let tangent = self.edges[u.edge_out].tangent;
        let now = u.born.max(v.born);
        let length = dot(
            sub(self.position(to, now), self.position(from, now)),
            tangent,
        );
        let rate = dot(sub(v.velocity, u.velocity), tangent);
        if rate < -1.0e-12 {
            let at = now + length.max(0.0) / -rate;
            if at <= reach {
                queue.push(Reverse(Collapse { at, from, to }));
            }
        }
    }

    fn merge_edges(&mut self, reach: f64) {
        let mut sizes = self.sizes.clone();
        let mut queue = BinaryHeap::new();
        for v in 0..self.vertices.len() {
            self.schedule(v, reach, &mut queue);
        }
        while let Some(Reverse(Collapse { at, from, to })) = queue.pop() {
            let (u, v) = (self.vertices[from], self.vertices[to]);
            if u.died.is_finite() || v.died.is_finite() || u.next != to {
                continue;
            }
            // A loop of three loses its area with its first edge.
            if sizes[u.ring] <= 3 {
                self.limit_at(at);
                return;
            }
            let normals = [u.edge_in, v.edge_out].map(|e| self.edges[e].normal);
            let Some(velocity) = miter(normals[0], normals[1]) else {
                self.limit_at(at);
                return;
            };
            let (a, b) = (self.position(from, at), self.position(to, at));
            let merged = self.vertices.len();
            self.vertices.push(Vertex {
                origin: [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5],
                born: at,
                died: f64::INFINITY,
                velocity,
                prev: u.prev,
                next: v.next,
                edge_in: u.edge_in,
                edge_out: v.edge_out,
                successor: usize::MAX,
                ring: u.ring,
            });
            for dead in [from, to] {
                self.vertices[dead].died = at;
                self.vertices[dead].successor = merged;
            }
            self.vertices[u.prev].next = merged;
            self.vertices[v.next].prev = merged;
            sizes[u.ring] -= 1;
            self.schedule(u.prev, reach, &mut queue);
            self.schedule(merged, reach, &mut queue);
        }
    }

    /// Limit the offset at the first contact of a reflex vertex with an edge that is not its
    /// own. Only reflex vertices can split a wavefront.
    fn find_contacts(&mut self, reach: f64) {
        let end = self.limit.unwrap_or(reach);
        // The vertices that ever start and end each edge, oldest first.
        let mut starts = vec![Vec::new(); self.edges.len()];
        let mut ends = vec![Vec::new(); self.edges.len()];
        // The area each edge sweeps.
        let mut swept = vec![Bounds::EMPTY; self.edges.len()];
        let mut paths = vec![Bounds::EMPTY; self.vertices.len()];
        for (v, vertex) in self.vertices.iter().enumerate() {
            if vertex.born > end {
                continue;
            }
            starts[vertex.edge_out].push(v);
            ends[vertex.edge_in].push(v);
            paths[v].add(vertex.origin);
            paths[v].add(self.position(v, vertex.died.min(end)));
            for e in [vertex.edge_in, vertex.edge_out] {
                swept[e].join(&paths[v]);
            }
        }
        let grid = Grid::new(&swept);
        let mut seen = vec![usize::MAX; self.edges.len()];
        let mut tests = 0u64;
        let mut limit = self.limit;
        for (v, vertex) in self.vertices.iter().enumerate() {
            let [into, out] = [vertex.edge_in, vertex.edge_out].map(|e| self.edges[e].tangent);
            let reflex = into[0] * out[1] - into[1] * out[0] < -1.0e-12;
            if vertex.born > end || !reflex {
                continue;
            }
            let until = vertex.died.min(limit.unwrap_or(reach));
            grid.query(&paths[v], |e| {
                tests += 1;
                if seen[e] == v || e == vertex.edge_in || e == vertex.edge_out {
                    return;
                }
                seen[e] = v;
                if let Some(at) = self.contact(v, e, until, &starts[e], &ends[e]) {
                    limit = Some(limit.map_or(at, |l: f64| l.min(at)));
                }
            });
            if tests > MAX_CONTACT_TESTS {
                limit = Some(0.0);
                break;
            }
        }
        self.limit = limit;
    }

    /// The offset at which vertex `v` touches edge `e`, if it does so up to `until`.
    fn contact(
        &self,
        v: usize,
        e: usize,
        until: f64,
        starts: &[usize],
        ends: &[usize],
    ) -> Option<f64> {
        let vertex = &self.vertices[v];
        let edge = &self.edges[e];
        // The distance ahead of the edge changes by `normal · velocity - 1` per unit offset.
        let distance = dot(edge.normal, vertex.origin) - edge.level - vertex.born;
        let rate = dot(edge.normal, vertex.velocity) - 1.0;
        if distance < -EPS || rate > -1.0e-12 {
            return None;
        }
        let at = vertex.born + distance.max(0.0) / -rate;
        // A contact at the moment the vertex merges is part of that edge event.
        if at > until || at >= vertex.died - EPS {
            return None;
        }
        let alive = |list: &[usize]| {
            list.iter().rev().copied().find(|&i| {
                let other = &self.vertices[i];
                other.born <= at + EPS && at <= other.died + EPS
            })
        };
        let (start, end) = (alive(starts)?, alive(ends)?);
        let from_start = sub(self.position(v, at), self.position(start, at));
        let along = dot(from_start, edge.tangent);
        let length = dot(
            sub(self.position(end, at), self.position(start, at)),
            edge.tangent,
        );
        (along >= -EPS && along <= length + EPS).then_some(at)
    }
}

/// The velocity of the vertex between edges with these normals, or `None` if they fold back
/// onto each other.
fn miter(a: P, b: P) -> Option<P> {
    let denominator = 1.0 + dot(a, b);
    (denominator > 1.0e-9).then(|| [(a[0] + b[0]) / denominator, (a[1] + b[1]) / denominator])
}

fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}

#[derive(Debug, Clone, Copy)]
struct Bounds {
    min: P,
    max: P,
}

impl Bounds {
    const EMPTY: Self = Self {
        min: [f64::INFINITY; 2],
        max: [f64::NEG_INFINITY; 2],
    };

    fn add(&mut self, p: P) {
        for axis in 0..2 {
            self.min[axis] = self.min[axis].min(p[axis]);
            self.max[axis] = self.max[axis].max(p[axis]);
        }
    }

    fn join(&mut self, other: &Self) {
        self.add(other.min);
        self.add(other.max);
    }

    fn is_empty(&self) -> bool {
        self.min[0] > self.max[0]
    }
}

/// A uniform grid of boxes, to find the edges near a vertex.
struct Grid {
    bounds: Bounds,
    cell: f64,
    side: usize,
    cells: Vec<Vec<usize>>,
}

impl Grid {
    fn new(boxes: &[Bounds]) -> Self {
        let mut bounds = Bounds::EMPTY;
        for b in boxes.iter().filter(|b| !b.is_empty()) {
            bounds.join(b);
        }
        let side = ((boxes.len() as f64).sqrt().ceil() as usize).clamp(1, 256);
        let extent = (bounds.max[0] - bounds.min[0]).max(bounds.max[1] - bounds.min[1]);
        let mut grid = Self {
            bounds,
            cell: (extent / side as f64).max(1.0),
            side,
            cells: Vec::new(),
        };
        // Long boxes cover many cells each: halve the resolution until they fit the budget.
        while grid.side > 1 && grid.entries(boxes) > MAX_GRID_ENTRIES {
            grid.side /= 2;
            grid.cell = (extent / grid.side as f64).max(1.0);
        }
        grid.cells = vec![Vec::new(); grid.side * grid.side];
        for (i, b) in boxes.iter().enumerate() {
            if !b.is_empty() {
                let [x, y] = grid.span(b);
                for row in y.0..=y.1 {
                    for column in x.0..=x.1 {
                        grid.cells[row * grid.side + column].push(i);
                    }
                }
            }
        }
        grid
    }

    /// The box references the cells would hold.
    fn entries(&self, boxes: &[Bounds]) -> usize {
        boxes.iter().filter(|b| !b.is_empty()).fold(0, |sum, b| {
            let [x, y] = self.span(b);
            sum.saturating_add((x.1 - x.0 + 1) * (y.1 - y.0 + 1))
        })
    }

    /// The columns and rows a box covers.
    fn span(&self, b: &Bounds) -> [(usize, usize); 2] {
        let index = |value: f64, axis: usize| {
            (((value - self.bounds.min[axis]) / self.cell) as usize).min(self.side - 1)
        };
        [0, 1].map(|axis| (index(b.min[axis], axis), index(b.max[axis], axis)))
    }

    /// Every box in the cells `b` covers; a box may be reported more than once.
    fn query(&self, b: &Bounds, mut found: impl FnMut(usize)) {
        if b.is_empty() || self.bounds.is_empty() {
            return;
        }
        let [x, y] = self.span(b);
        for row in y.0..=y.1 {
            for column in x.0..=x.1 {
                for &i in &self.cells[row * self.side + column] {
                    found(i);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::orient;
    use super::*;

    fn points(coordinates: &[(i64, i64)]) -> Vec<Point> {
        coordinates.iter().map(|&(x, y)| Point { x, y }).collect()
    }

    #[test]
    fn a_square_keeps_its_shape_until_it_vanishes() {
        let square = points(&[(0, 0), (1000, 0), (1000, 1000), (0, 1000)]);
        let inset = Inset::new(&[square], 2000.0);
        let limit = inset.limit().expect("the square collapses");
        assert!((limit - 500.0).abs() < 1.0e-6, "{limit}");
        assert_eq!(
            inset.ring(100.0),
            [points(&[(100, 100), (900, 100), (900, 900), (100, 900)])]
        );
    }

    #[test]
    fn short_edges_merge_and_the_offset_continues() {
        // A square with one corner cut off by an edge that vanishes early.
        let cut = points(&[(0, 0), (1000, 0), (1000, 990), (990, 1000), (0, 1000)]);
        let inset = Inset::new(&[cut], 300.0);
        assert_eq!(inset.limit(), None);
        let ring = inset.ring(300.0);
        assert_eq!(ring[0][2], ring[0][3]);
        assert_eq!(ring[0][2], Point { x: 700, y: 700 });
    }

    #[test]
    fn a_narrow_neck_limits_the_offset() {
        // Two squares joined by a bar 100 wide.
        let dumbbell = points(&[
            (0, 0),
            (1000, 0),
            (1000, 450),
            (2000, 450),
            (2000, 0),
            (3000, 0),
            (3000, 1000),
            (2000, 1000),
            (2000, 550),
            (1000, 550),
            (1000, 1000),
            (0, 1000),
        ]);
        // A right turn in a counter-clockwise loop is a reflex corner.
        assert!(dumbbell.windows(3).any(|w| orient(w[0], w[1], w[2]) < 0));
        let limit = Inset::new(&[dumbbell], 400.0).limit().expect("splits");
        assert!((limit - 50.0).abs() < 1.0e-6, "{limit}");
    }

    #[test]
    fn a_hole_near_the_edge_limits_the_offset() {
        let outer = points(&[(0, 0), (1000, 0), (1000, 1000), (0, 1000)]);
        // Clockwise, 60 from the left side and far from the others.
        let hole = points(&[(60, 300), (60, 700), (600, 700), (600, 300)]);
        let limit = Inset::new(&[outer, hole], 200.0)
            .limit()
            .expect("meets the hole");
        assert!((limit - 30.0).abs() < 1.0e-6, "{limit}");
    }

    #[test]
    fn long_boxes_do_not_fill_the_grid() {
        let whole = Bounds {
            min: [0.0; 2],
            max: [1.0e6; 2],
        };
        let grid = Grid::new(&vec![whole; 4000]);
        let entries: usize = grid.cells.iter().map(Vec::len).sum();
        assert!(entries <= MAX_GRID_ENTRIES, "{entries}");
        let mut found = vec![false; 4000];
        grid.query(&whole, |i| found[i] = true);
        assert!(found.iter().all(|&f| f));
    }

    #[test]
    fn a_reflex_corner_that_stays_clear_does_not_limit() {
        // An L shape with arms 500 wide can be inset by up to 250.
        let shape = points(&[
            (0, 0),
            (1000, 0),
            (1000, 500),
            (500, 500),
            (500, 1000),
            (0, 1000),
        ]);
        assert_eq!(
            Inset::new(std::slice::from_ref(&shape), 200.0).limit(),
            None
        );
        let limit = Inset::new(&[shape], 400.0).limit().expect("narrow arms");
        assert!((limit - 250.0).abs() < 1.0e-6, "{limit}");
    }
}
