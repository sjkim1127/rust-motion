//! Binned-SAH BVH, built sequentially so the tree is the same on every run.
//!
//! Binned surface-area-heuristic construction is described by Ingo Wald, "On fast Construction of
//! SAH-based Bounding Volume Hierarchies", 2007. Traversal uses the slab test (Kay and Kajiya,
//! "Ray Tracing Complex Scenes", 1986).

use crate::math::{v3, V3};

#[derive(Clone, Copy)]
pub struct Aabb {
    pub min: V3,
    pub max: V3,
}

impl Aabb {
    pub const EMPTY: Aabb = Aabb {
        min: v3(f32::MAX, f32::MAX, f32::MAX),
        max: v3(f32::MIN, f32::MIN, f32::MIN),
    };
    pub fn grow(&mut self, p: V3) {
        self.min = self.min.min(p);
        self.max = self.max.max(p);
    }
    pub fn merge(&mut self, o: &Aabb) {
        self.min = self.min.min(o.min);
        self.max = self.max.max(o.max);
    }
    pub fn area(&self) -> f32 {
        let d = self.max - self.min;
        if d.x < 0.0 {
            return 0.0;
        }
        d.x * d.y + d.y * d.z + d.z * d.x
    }
    pub fn centre(&self) -> V3 {
        (self.min + self.max) * 0.5
    }
}

#[derive(Clone, Copy)]
struct Node {
    bounds: Aabb,
    /// Leaf: first primitive. Inner: index of the left child (right is left + 1).
    start: u32,
    count: u32,
}

pub struct Bvh {
    nodes: Vec<Node>,
    pub order: Vec<u32>,
}

const BINS: usize = 16;

impl Bvh {
    pub fn build(boxes: &[Aabb], leaf: usize) -> Bvh {
        let mut order: Vec<u32> = (0..boxes.len() as u32).collect();
        let centres: Vec<V3> = boxes.iter().map(Aabb::centre).collect();
        let mut nodes = vec![Node {
            bounds: Aabb::EMPTY,
            start: 0,
            count: boxes.len() as u32,
        }];
        let mut todo = vec![0usize];
        while let Some(n) = todo.pop() {
            let (start, count) = (nodes[n].start as usize, nodes[n].count as usize);
            let mut bounds = Aabb::EMPTY;
            let mut cb = Aabb::EMPTY;
            for &p in &order[start..start + count] {
                bounds.merge(&boxes[p as usize]);
                cb.grow(centres[p as usize]);
            }
            nodes[n].bounds = bounds;
            if count <= leaf {
                continue;
            }
            let ext = cb.max - cb.min;
            let axis = if ext.x > ext.y && ext.x > ext.z {
                0
            } else if ext.y > ext.z {
                1
            } else {
                2
            };
            let (lo, width) = (cb.min.axis(axis), ext.axis(axis));
            let mut mid = start + count / 2;
            if width > 1e-9 {
                let bin_of = |p: u32| {
                    (((centres[p as usize].axis(axis) - lo) / width * BINS as f32) as usize)
                        .min(BINS - 1)
                };
                let mut bins = [(Aabb::EMPTY, 0usize); BINS];
                for &p in &order[start..start + count] {
                    let b = &mut bins[bin_of(p)];
                    b.0.merge(&boxes[p as usize]);
                    b.1 += 1;
                }
                let mut right = [0.0f32; BINS];
                let (mut acc, mut num) = (Aabb::EMPTY, 0);
                for i in (1..BINS).rev() {
                    acc.merge(&bins[i].0);
                    num += bins[i].1;
                    right[i] = acc.area() * num as f32;
                }
                let (mut acc, mut num) = (Aabb::EMPTY, 0);
                let mut best = (f32::MAX, 0usize);
                for i in 1..BINS {
                    acc.merge(&bins[i - 1].0);
                    num += bins[i - 1].1;
                    let cost = acc.area() * num as f32 + right[i];
                    if num > 0 && num < count && cost < best.0 {
                        best = (cost, i);
                    }
                }
                if best.1 > 0 {
                    let slice = &mut order[start..start + count];
                    let mut i = 0;
                    for j in 0..slice.len() {
                        if bin_of(slice[j]) < best.1 {
                            slice.swap(i, j);
                            i += 1;
                        }
                    }
                    mid = start + i;
                }
            }
            let left = nodes.len() as u32;
            nodes.push(Node {
                bounds: Aabb::EMPTY,
                start: start as u32,
                count: (mid - start) as u32,
            });
            nodes.push(Node {
                bounds: Aabb::EMPTY,
                start: mid as u32,
                count: (start + count - mid) as u32,
            });
            nodes[n].start = left;
            nodes[n].count = 0;
            todo.push(left as usize);
            todo.push(left as usize + 1);
        }
        Bvh { nodes, order }
    }

    /// Calls `hit(first, count, t_max)` for every leaf the ray reaches. The callback returns the
    /// new `t_max`, or a negative value to stop (any-hit queries).
    pub fn walk(
        &self,
        o: V3,
        d: V3,
        mut t_max: f32,
        mut hit: impl FnMut(usize, usize, f32) -> f32,
    ) {
        let inv = v3(1.0 / d.x, 1.0 / d.y, 1.0 / d.z);
        let slab = |b: &Aabb, t_max: f32| -> f32 {
            let a = (b.min - o) * inv;
            let c = (b.max - o) * inv;
            let lo = a.min(c);
            let hi = a.max(c);
            let t0 = lo.x.max(lo.y).max(lo.z).max(0.0);
            let t1 = hi.x.min(hi.y).min(hi.z).min(t_max) * 1.000_000_4;
            if t0 <= t1 {
                t0
            } else {
                f32::MAX
            }
        };
        let mut stack = [(0u32, 0.0f32); 96];
        let mut sp = 0;
        let mut node = 0u32;
        if slab(&self.nodes[0].bounds, t_max) == f32::MAX {
            return;
        }
        loop {
            let n = &self.nodes[node as usize];
            if n.count > 0 {
                t_max = hit(n.start as usize, n.count as usize, t_max);
                if t_max < 0.0 {
                    return;
                }
            } else {
                let l = n.start;
                let tl = slab(&self.nodes[l as usize].bounds, t_max);
                let tr = slab(&self.nodes[l as usize + 1].bounds, t_max);
                let (near, tn, far, tf) = if tl <= tr {
                    (l, tl, l + 1, tr)
                } else {
                    (l + 1, tr, l, tl)
                };
                if tn != f32::MAX {
                    if tf != f32::MAX {
                        stack[sp] = (far, tf);
                        sp += 1;
                    }
                    node = near;
                    continue;
                }
            }
            loop {
                if sp == 0 {
                    return;
                }
                sp -= 1;
                if stack[sp].1 <= t_max {
                    node = stack[sp].0;
                    break;
                }
            }
        }
    }
}
