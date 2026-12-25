//! Instanced triangle meshes over a ground plane, lit by softboxes and a gradient sky.

use crate::bvh::{Aabb, Bvh};
use crate::math::{v3, Affine, V3};
use crate::rng::hash2;

#[derive(Clone, Copy)]
pub struct Material {
    pub base: V3,
    pub roughness: f32,
    pub f0: f32,
    /// Light that leaks through thin, curved parts: a cheap stand-in for subsurface scattering.
    pub glow: f32,
    /// Paper-fibre albedo variation.
    pub grain: f32,
}

/// Trilinear value noise in [0, 1].
fn noise(p: V3) -> f32 {
    let (fx, fy, fz) = (p.x.floor(), p.y.floor(), p.z.floor());
    let (tx, ty, tz) = (p.x - fx, p.y - fy, p.z - fz);
    let at = |i: i32, j: i32, k: i32| {
        let h = hash2(
            (fx as i32 + i) as u32,
            hash2((fy as i32 + j) as u32, (fz as i32 + k) as u32),
        );
        (h >> 8) as f32 / 16_777_216.0
    };
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let x = |j, k| mix(at(0, j, k), at(1, j, k), tx);
    mix(mix(x(0, 0), x(1, 0), ty), mix(x(0, 1), x(1, 1), ty), tz)
}

fn grained(mut m: Material, p: V3) -> Material {
    if m.grain > 0.0 {
        let n = noise(p * 95.0) * 0.6 + noise(p * 260.0) * 0.4;
        m.base *= 1.0 + m.grain * (n - 0.5);
    }
    m
}

#[derive(Default)]
pub struct MeshData {
    pub pos: Vec<V3>,
    pub nrm: Vec<V3>,
    /// Vertex indices and a material slot per triangle.
    pub tris: Vec<([u32; 3], u16)>,
}

impl MeshData {
    pub fn push(&mut self, p: V3, n: V3) -> u32 {
        self.pos.push(p);
        self.nrm.push(n);
        self.pos.len() as u32 - 1
    }
    pub fn tri(&mut self, a: u32, b: u32, c: u32, mat: u16) {
        self.tris.push(([a, b, c], mat));
    }
}

struct Tri {
    v0: V3,
    e1: V3,
    e2: V3,
    source: u32,
}

pub struct Mesh {
    data: MeshData,
    tris: Vec<Tri>,
    bvh: Bvh,
    bounds: Aabb,
}

impl Mesh {
    pub fn new(data: MeshData) -> Mesh {
        let boxes: Vec<Aabb> = data
            .tris
            .iter()
            .map(|(t, _)| {
                let mut b = Aabb::EMPTY;
                for &i in t {
                    b.grow(data.pos[i as usize]);
                }
                b
            })
            .collect();
        let bvh = Bvh::build(&boxes, 4);
        let mut bounds = Aabb::EMPTY;
        for b in &boxes {
            bounds.merge(b);
        }
        let tris = bvh
            .order
            .iter()
            .map(|&s| {
                let t = data.tris[s as usize].0;
                let v0 = data.pos[t[0] as usize];
                Tri {
                    v0,
                    e1: data.pos[t[1] as usize] - v0,
                    e2: data.pos[t[2] as usize] - v0,
                    source: s,
                }
            })
            .collect();
        Mesh {
            data,
            tris,
            bvh,
            bounds,
        }
    }

    pub fn triangle_count(&self) -> usize {
        self.tris.len()
    }

    /// Returns (t, triangle, u, v) of the nearest hit, or the first one when `any` is set.
    fn hit(&self, o: V3, d: V3, t_max: f32, any: bool) -> Option<(f32, usize, f32, f32)> {
        let mut best = None;
        self.bvh.walk(o, d, t_max, |first, count, mut t_max| {
            for (i, tri) in (first..).zip(&self.tris[first..first + count]) {
                // Ray-triangle test of Möller and Trumbore ("Fast, Minimum Storage Ray-Triangle
                // Intersection", 1997), with a small tolerance on the edges.
                let p = d.cross(tri.e2);
                let det = tri.e1.dot(p);
                if det == 0.0 {
                    continue;
                }
                let inv = 1.0 / det;
                let s = o - tri.v0;
                let u = s.dot(p) * inv;
                if !(-1e-6..=1.000_001).contains(&u) {
                    continue;
                }
                let q = s.cross(tri.e1);
                let v = d.dot(q) * inv;
                if v < -1e-6 || u + v > 1.000_001 {
                    continue;
                }
                let t = tri.e2.dot(q) * inv;
                if t > 0.0 && t < t_max {
                    t_max = t;
                    best = Some((t, i, u, v));
                    if any {
                        return -1.0;
                    }
                }
            }
            t_max
        });
        best
    }
}

struct Instance {
    mesh: usize,
    to_world: Affine,
    to_object: Affine,
    materials: Vec<Material>,
}

/// A rectangular softbox infinitely far away, with a soft edge.
pub struct Softbox {
    pub dir: V3,
    pub u: V3,
    pub v: V3,
    /// Half extents on the tangent plane at distance one.
    pub hu: f32,
    pub hv: f32,
    pub radiance: V3,
    /// Shows up in reflections but lights no diffuse surface (a studio "highlight card").
    pub reflect_only: bool,
}

impl Softbox {
    pub fn new(dir: V3, hu: f32, hv: f32, roll: f32, radiance: V3) -> Softbox {
        let dir = dir.norm();
        let up = if dir.z.abs() < 0.99 {
            v3(0.0, 0.0, 1.0)
        } else {
            v3(0.0, 1.0, 0.0)
        };
        let u = up.cross(dir).norm();
        let v = dir.cross(u);
        let (s, c) = (libm::sinf(roll), libm::cosf(roll));
        Softbox {
            dir,
            u: u * c + v * s,
            v: v * c - u * s,
            hu,
            hv,
            radiance,
            reflect_only: false,
        }
    }

    pub fn reflection_only(self) -> Softbox {
        Softbox {
            reflect_only: true,
            ..self
        }
    }

    fn radiance_at(&self, w: V3) -> V3 {
        let c = w.dot(self.dir);
        if c <= 0.0 {
            return V3::ZERO;
        }
        let a = w.dot(self.u) / (c * self.hu);
        let b = w.dot(self.v) / (c * self.hv);
        if a.abs() >= 1.0 || b.abs() >= 1.0 {
            return V3::ZERO;
        }
        // Superellipse with a soft rim: rounded catch-lights instead of hard rectangles.
        let (a2, b2) = (a * a, b * b);
        let t = ((1.0 - a2 * a2 - b2 * b2) * 1.8).clamp(0.0, 1.0);
        self.radiance * (t * t * (3.0 - 2.0 * t))
    }

    fn pdf(&self, w: V3) -> f32 {
        let c = w.dot(self.dir);
        if c <= 0.0 {
            return 0.0;
        }
        let a = w.dot(self.u) / (c * self.hu);
        let b = w.dot(self.v) / (c * self.hv);
        if a.abs() >= 1.0 || b.abs() >= 1.0 {
            return 0.0;
        }
        1.0 / (4.0 * self.hu * self.hv * c * c * c)
    }

    fn sample(&self, x: f32, y: f32) -> V3 {
        (self.dir + self.u * ((x * 2.0 - 1.0) * self.hu) + self.v * ((y * 2.0 - 1.0) * self.hv))
            .norm()
    }
}

pub struct Environment {
    /// Sky colour toward +Z and toward the horizon.
    pub zenith: V3,
    pub horizon: V3,
    pub boxes: Vec<Softbox>,
    weights: Vec<f32>,
}

impl Environment {
    pub fn new(zenith: V3, horizon: V3, boxes: Vec<Softbox>) -> Environment {
        let power: Vec<f32> = boxes
            .iter()
            .map(|b| b.radiance.lum() * b.hu * b.hv / (1.0 + b.hu * b.hv))
            .collect();
        let total: f32 = power.iter().sum();
        Environment {
            zenith,
            horizon,
            weights: power.iter().map(|p| p / total).collect(),
            boxes,
        }
    }

    fn sky(&self, w: V3) -> V3 {
        let t = w.z.clamp(0.0, 1.0);
        self.horizon.lerp(self.zenith, t)
    }

    /// The sky alone, which is found by BSDF sampling only.
    pub fn sky_radiance(&self, w: V3) -> V3 {
        self.sky(w)
    }

    /// The softboxes, which are also sampled directly, split into (lighting, reflection only).
    pub fn box_radiance(&self, w: V3) -> (V3, V3) {
        let (mut all, mut reflect) = (V3::ZERO, V3::ZERO);
        for b in &self.boxes {
            if b.reflect_only {
                reflect += b.radiance_at(w);
            } else {
                all += b.radiance_at(w);
            }
        }
        (all, reflect)
    }

    pub fn pdf(&self, w: V3) -> f32 {
        self.boxes
            .iter()
            .zip(&self.weights)
            .map(|(b, p)| p * b.pdf(w))
            .sum()
    }

    pub fn sample(&self, pick: f32, x: f32, y: f32) -> V3 {
        let mut acc = 0.0;
        for (b, p) in self.boxes.iter().zip(&self.weights) {
            acc += p;
            if pick < acc {
                return b.sample(x, y);
            }
        }
        self.boxes[self.boxes.len() - 1].sample(x, y)
    }
}

pub struct Ground {
    pub z: f32,
    pub material: Material,
    /// Optional second colour blended across the plane along `gradient`.
    pub other: V3,
    pub gradient: V3,
}

pub struct Hit {
    pub t: f32,
    pub p: V3,
    /// Geometric and shading normals, both facing the ray.
    pub ng: V3,
    pub ns: V3,
    pub material: Material,
}

pub struct Scene {
    meshes: Vec<Mesh>,
    instances: Vec<Instance>,
    tlas: Bvh,
    pub ground: Ground,
    pub env: Environment,
}

pub struct SceneBuilder {
    pub meshes: Vec<Mesh>,
    instances: Vec<Instance>,
}

impl SceneBuilder {
    pub fn new() -> SceneBuilder {
        SceneBuilder {
            meshes: Vec::new(),
            instances: Vec::new(),
        }
    }
    pub fn mesh(&mut self, data: MeshData) -> usize {
        self.meshes.push(Mesh::new(data));
        self.meshes.len() - 1
    }
    pub fn instance(&mut self, mesh: usize, to_world: Affine, materials: Vec<Material>) {
        self.instances.push(Instance {
            mesh,
            to_world,
            to_object: to_world.inverse(),
            materials,
        });
    }
    pub fn finish(self, ground: Ground, env: Environment) -> Scene {
        let boxes: Vec<Aabb> = self
            .instances
            .iter()
            .map(|i| {
                let b = self.meshes[i.mesh].bounds;
                let mut w = Aabb::EMPTY;
                for k in 0..8 {
                    w.grow(i.to_world.point(v3(
                        if k & 1 == 0 { b.min.x } else { b.max.x },
                        if k & 2 == 0 { b.min.y } else { b.max.y },
                        if k & 4 == 0 { b.min.z } else { b.max.z },
                    )));
                }
                w
            })
            .collect();
        Scene {
            tlas: Bvh::build(&boxes, 2),
            meshes: self.meshes,
            instances: self.instances,
            ground,
            env,
        }
    }
}

impl Scene {
    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }

    pub fn unique_triangles(&self) -> usize {
        self.meshes.iter().map(Mesh::triangle_count).sum()
    }

    pub fn intersect(&self, o: V3, d: V3) -> Option<Hit> {
        let mut t_ground = f32::MAX;
        if d.z < 0.0 && o.z > self.ground.z {
            t_ground = (self.ground.z - o.z) / d.z;
        }
        let mut best: Option<(f32, usize, usize, f32, f32)> = None;
        self.tlas.walk(o, d, t_ground, |first, count, mut t_max| {
            for i in first..first + count {
                let id = self.tlas.order[i] as usize;
                let inst = &self.instances[id];
                let (lo, ld) = (inst.to_object.point(o), inst.to_object.vector(d));
                if let Some((t, tri, u, v)) = self.meshes[inst.mesh].hit(lo, ld, t_max, false) {
                    t_max = t;
                    best = Some((t, id, tri, u, v));
                }
            }
            t_max
        });
        if let Some((t, id, tri, u, v)) = best {
            let inst = &self.instances[id];
            let mesh = &self.meshes[inst.mesh];
            let tri = &mesh.tris[tri];
            let (idx, slot) = mesh.data.tris[tri.source as usize];
            let n = mesh.data.nrm[idx[0] as usize] * (1.0 - u - v)
                + mesh.data.nrm[idx[1] as usize] * u
                + mesh.data.nrm[idx[2] as usize] * v;
            let mut ng = inst.to_object.transpose_vector(tri.e1.cross(tri.e2)).norm();
            let mut ns = inst.to_object.transpose_vector(n).norm();
            if ng.dot(d) > 0.0 {
                ng = -ng;
            }
            if ns.dot(ng) < 0.0 {
                ns = -ns;
            }
            return Some(Hit {
                t,
                p: o + d * t,
                ng,
                ns,
                material: grained(inst.materials[slot as usize], o + d * t),
            });
        }
        if t_ground < f32::MAX {
            let p = o + d * t_ground;
            let n = v3(0.0, 0.0, 1.0);
            let mut material = self.ground.material;
            let k = (p.dot(self.ground.gradient) + 0.5).clamp(0.0, 1.0);
            material.base = material
                .base
                .lerp(self.ground.other, k * k * (3.0 - 2.0 * k));
            return Some(Hit {
                t: t_ground,
                p,
                ng: n,
                ns: n,
                material: grained(material, p),
            });
        }
        None
    }

    pub fn occluded(&self, o: V3, d: V3) -> bool {
        if d.z < 0.0 && o.z > self.ground.z {
            return true;
        }
        let mut blocked = false;
        self.tlas.walk(o, d, f32::MAX, |first, count, t_max| {
            for i in first..first + count {
                let inst = &self.instances[self.tlas.order[i] as usize];
                let (lo, ld) = (inst.to_object.point(o), inst.to_object.vector(d));
                if self.meshes[inst.mesh].hit(lo, ld, t_max, true).is_some() {
                    blocked = true;
                    return -1.0;
                }
            }
            t_max
        });
        blocked
    }
}
