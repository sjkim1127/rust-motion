//! Scene model: shapes, finishes, objects, and the solvers that place them.

use crate::math::{v3, Xf, M3, V3};
use bytemuck::{Pod, Zeroable};

// ---------------------------------------------------------------- shapes

#[derive(Clone, Copy, Debug)]
pub enum Shape {
    Sphere(f32),
    Ellipsoid(V3),
    RoundBox(V3, f32),
    /// Two end points with their radii: a tapered capsule.
    RoundCone(V3, f32, V3, f32),
    Torus(f32, f32),
    Flower {
        petals: u32,
        length: f32,
        r_in: f32,
        r_out: f32,
        flat: f32,
        cup: f32,
        blend: f32,
    },
    Star {
        radius: f32,
        inner: f32,
        half: f32,
        bevel: f32,
        dome: f32,
    },
    Heart {
        size: f32,
        half: f32,
        bevel: f32,
        dome: f32,
    },
    Scallop {
        radius: f32,
        amp: f32,
        lobes: f32,
        half: f32,
        bevel: f32,
        dome: f32,
    },
    /// Part of a ring in the XY plane, centred on +Y. Aperture is a half angle in radians.
    Arc {
        aperture: f32,
        radius: f32,
        tube: f32,
    },
    Coil {
        radius: f32,
        tube: f32,
        pitch: f32,
        turns: f32,
    },
}

impl Shape {
    fn encode(self) -> (u32, [f32; 4], [f32; 4]) {
        match self {
            Shape::Sphere(r) => (0, [r, 0.0, 0.0, 0.0], [0.0; 4]),
            Shape::Ellipsoid(r) => (1, r.to4(0.0), [0.0; 4]),
            Shape::RoundBox(h, r) => (2, h.to4(r), [0.0; 4]),
            Shape::RoundCone(a, ra, b, rb) => (3, a.to4(ra), b.to4(rb)),
            Shape::Torus(r, t) => (4, [r, t, 0.0, 0.0], [0.0; 4]),
            Shape::Flower {
                petals,
                length,
                r_in,
                r_out,
                flat,
                cup,
                blend,
            } => (
                6,
                [petals as f32, length, r_in, r_out],
                [flat, cup, blend, 0.0],
            ),
            Shape::Star {
                radius,
                inner,
                half,
                bevel,
                dome,
            } => (7, [radius, inner, half, bevel], [dome, 0.0, 0.0, 0.0]),
            Shape::Heart {
                size,
                half,
                bevel,
                dome,
            } => (8, [size, half, bevel, dome], [0.0; 4]),
            Shape::Scallop {
                radius,
                amp,
                lobes,
                half,
                bevel,
                dome,
            } => (9, [radius, amp, lobes, half], [bevel, dome, 0.0, 0.0]),
            Shape::Arc {
                aperture,
                radius,
                tube,
            } => (10, [aperture, radius, tube, 0.0], [0.0; 4]),
            Shape::Coil {
                radius,
                tube,
                pitch,
                turns,
            } => (11, [radius, tube, pitch, turns], [0.0; 4]),
        }
    }

    /// Conservative local bounds as (centre, half extent).
    fn bounds(self) -> (V3, V3) {
        let cube = |r: f32| v3(r, r, r);
        match self {
            Shape::Sphere(r) => (V3::ZERO, cube(r)),
            Shape::Ellipsoid(r) => (V3::ZERO, r),
            Shape::RoundBox(h, _) => (V3::ZERO, h),
            Shape::RoundCone(a, ra, b, rb) => {
                let lo = (a - cube(ra)).min(b - cube(rb));
                let hi = (a + cube(ra)).max(b + cube(rb));
                ((lo + hi) * 0.5, (hi - lo) * 0.5)
            }
            Shape::Torus(r, t) => (V3::ZERO, v3(r + t, t, r + t)),
            Shape::Flower {
                length,
                r_in,
                r_out,
                flat,
                cup,
                ..
            } => {
                let reach = length + r_out;
                let z = r_in.max(r_out) * flat + cup * reach * reach;
                (V3::ZERO, v3(reach, reach, z))
            }
            Shape::Star {
                radius,
                half,
                bevel,
                dome,
                ..
            } => {
                let r = radius * 1.1 + bevel;
                (V3::ZERO, v3(r, r, half + dome + bevel))
            }
            Shape::Heart {
                size,
                half,
                bevel,
                dome,
            } => (V3::ZERO, v3(size * 0.75, size * 0.7, half + dome + bevel)),
            Shape::Scallop {
                radius,
                amp,
                half,
                bevel,
                dome,
                ..
            } => {
                let r = radius * (1.0 + amp) + 0.02;
                (V3::ZERO, v3(r, r, half + dome + bevel))
            }
            Shape::Arc { radius, tube, .. } => (V3::ZERO, v3(radius + tube, radius + tube, tube)),
            Shape::Coil {
                radius,
                tube,
                pitch,
                turns,
            } => (
                v3(0.0, pitch * turns * 0.5, 0.0),
                v3(radius + tube, pitch * turns * 0.5 + tube, radius + tube),
            ),
        }
    }

    fn step_scale(self) -> f32 {
        match self {
            Shape::Sphere(_)
            | Shape::RoundBox(..)
            | Shape::RoundCone(..)
            | Shape::Torus(..)
            | Shape::Arc { .. } => 1.0,
            Shape::Ellipsoid(_) => 0.9,
            Shape::Flower { cup, .. } => {
                if cup.abs() > 0.0 {
                    0.7
                } else {
                    0.9
                }
            }
            Shape::Star { .. } | Shape::Heart { .. } => 0.7,
            Shape::Scallop { .. } => 0.65,
            Shape::Coil { .. } => 0.8,
        }
    }

    /// CPU twin of the shader distance for the shapes that may host attachments.
    /// The ellipsoid and round box formulas are Inigo Quilez's (MIT), as in `shader.wgsl`.
    fn distance(self, p: V3) -> f32 {
        match self {
            Shape::Sphere(r) => p.len() - r,
            Shape::Ellipsoid(r) => {
                let k0 = v3(p.x / r.x, p.y / r.y, p.z / r.z).len();
                let k1 = v3(p.x / (r.x * r.x), p.y / (r.y * r.y), p.z / (r.z * r.z)).len();
                if k1 < 1e-6 {
                    -r.x.min(r.y).min(r.z)
                } else {
                    k0 * (k0 - 1.0) / k1
                }
            }
            Shape::RoundBox(h, r) => {
                let q = p.abs() - h + v3(r, r, r);
                q.max(V3::ZERO).len() + q.x.max(q.y.max(q.z)).min(0.0) - r
            }
            Shape::RoundCone(a, ra, b, rb) => {
                let ba = b - a;
                let t = ((p - a).dot(ba) / ba.dot(ba)).clamp(0.0, 1.0);
                (p - a - ba * t).len() - (ra + (rb - ra) * t)
            }
            _ => panic!("shape cannot host attachments"),
        }
    }
}

// ---------------------------------------------------------------- finishes

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Finish {
    /// Lacquered candy plastic.
    Gloss,
    /// Soft-touch vinyl.
    Vinyl,
    Chrome,
    /// Glossy pearl with view-dependent tint.
    Pearl,
    /// Translucent candy.
    Jelly,
    /// Self-lit.
    Lamp,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pattern {
    Plain,
    Stripes(f32),
    Dots(f32),
    Swirl(f32),
    Segments(f32),
}

/// sRGB hex to linear.
pub fn rgb(hex: u32) -> V3 {
    let f = |c: u32| {
        let c = (c & 0xff) as f32 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    v3(f(hex >> 16), f(hex >> 8), f(hex))
}

#[derive(Clone, Copy, Debug)]
pub struct Paint {
    pub color: u32,
    pub color2: u32,
    pub finish: Finish,
    pub pattern: Pattern,
    /// Lamp strength or jelly inner glow.
    pub glow: f32,
}

pub fn gloss(color: u32) -> Paint {
    paint(color, Finish::Gloss)
}

pub fn paint(color: u32, finish: Finish) -> Paint {
    Paint {
        color,
        color2: 0xffffff,
        finish,
        pattern: Pattern::Plain,
        glow: match finish {
            Finish::Lamp => 6.0,
            Finish::Jelly => 0.12,
            _ => 0.0,
        },
    }
}

impl Paint {
    pub fn with(mut self, pattern: Pattern, color2: u32) -> Paint {
        self.pattern = pattern;
        self.color2 = color2;
        self
    }
    pub fn glow(mut self, g: f32) -> Paint {
        self.glow = g;
        self
    }
}

// ---------------------------------------------------------------- objects

#[derive(Clone, Copy)]
pub enum Blend {
    Union,
    Smooth(f32),
}

#[derive(Clone)]
pub struct Part {
    pub shape: Shape,
    pub xf: Xf,
    pub paint: Paint,
    pub blend: Blend,
    pub decals: Vec<Spot>,
}

/// A painted ellipsoidal patch, positioned in the object's frame.
#[derive(Clone, Copy)]
pub struct Spot {
    pub xf: Xf,
    pub radii: V3,
    pub soft: f32,
    pub color: u32,
    pub opacity: f32,
}

#[derive(Clone)]
pub struct Obj {
    pub parts: Vec<Part>,
    pub xf: Xf,
    pub casts_shadow: bool,
}

impl Default for Obj {
    fn default() -> Self {
        Obj {
            parts: Vec::new(),
            xf: Xf::I,
            casts_shadow: true,
        }
    }
}

impl Obj {
    pub fn new() -> Obj {
        Obj::default()
    }
    pub fn add(mut self, shape: Shape, xf: Xf, paint: Paint) -> Obj {
        self.parts.push(Part {
            shape,
            xf,
            paint,
            blend: Blend::Union,
            decals: Vec::new(),
        });
        self
    }
    pub fn smooth(mut self, k: f32, shape: Shape, xf: Xf, paint: Paint) -> Obj {
        self = self.add(shape, xf, paint);
        self.parts.last_mut().unwrap().blend = Blend::Smooth(k);
        self
    }
    pub fn place(mut self, xf: Xf) -> Obj {
        self.xf = xf;
        self
    }

    /// Distance to the host's union in its own frame (CPU side).
    fn distance(&self, p: V3) -> f32 {
        let mut d = 1e9f32;
        for part in &self.parts {
            let q = part.xf.to_local(p);
            let dp = part.shape.distance(q);
            d = match part.blend {
                Blend::Union => d.min(dp),
                Blend::Smooth(k) => {
                    let h = (0.5 + 0.5 * (dp - d) / k).clamp(0.0, 1.0);
                    dp + (d - dp) * h - k * h * (1.0 - h)
                }
            };
        }
        d
    }

    /// Finds the skin of this object in a face-like direction: `yaw` turns right of
    /// front, `pitch` tilts up, both measured from `from`. Returns the surface frame
    /// whose +Z is the outward normal. This is what lets a description say
    /// "eyes on the face" without any coordinates.
    pub fn skin(&self, from: V3, yaw: f32, pitch: f32, lift: f32) -> Xf {
        let dir = M3::ry(yaw).mul(M3::rx(-pitch)).apply(V3::Z);
        let mut t = 8.0;
        for _ in 0..512 {
            let d = self.distance(from + dir * t);
            if d < 1e-4 {
                break;
            }
            t -= d.max(1e-4) * 0.8;
        }
        let p = from + dir * t;
        let e = 1e-3;
        let n = v3(
            self.distance(p + V3::X * e) - self.distance(p - V3::X * e),
            self.distance(p + V3::Y * e) - self.distance(p - V3::Y * e),
            self.distance(p + V3::Z * e) - self.distance(p - V3::Z * e),
        )
        .norm();
        Xf::new(p + n * lift, M3::facing(n, V3::Y))
    }

    pub fn aabb(&self) -> (V3, V3) {
        let mut lo = v3(1e9, 1e9, 1e9);
        let mut hi = -lo;
        for part in &self.parts {
            let w = self.xf.then(part.xf);
            let (c, h) = part.shape.bounds();
            let c = w.p + w.r.apply(c);
            let e = w.r.x.abs() * h.x + w.r.y.abs() * h.y + w.r.z.abs() * h.z;
            let pad = match part.blend {
                Blend::Smooth(k) => k * 0.3 + 0.01,
                _ => 0.01,
            };
            let e = e + v3(pad, pad, pad);
            lo = lo.min(c - e);
            hi = hi.max(c + e);
        }
        (lo, hi)
    }
}

// ---------------------------------------------------------------- lights, camera, studio

/// A rectangular softbox described by where it sits relative to the subject.
pub struct Softbox {
    /// Degrees around the subject, 0 = behind the camera, positive = camera right.
    pub around: f32,
    /// Degrees above the horizon.
    pub above: f32,
    pub distance: f32,
    pub size: (f32, f32),
    pub color: u32,
    pub power: f32,
}

pub struct Studio {
    pub floor: u32,
    pub wall: u32,
    pub floor_rough: f32,
    pub floor_f0: f32,
    pub cove_start: f32,
    pub cove_radius: f32,
    pub sky: u32,
    pub horizon: u32,
    pub ground: u32,
    pub ambient: f32,
    pub strips: f32,
    /// Self light of the distant backdrop.
    pub lift: f32,
    pub lights: Vec<Softbox>,
}

pub struct Lens {
    pub target: V3,
    /// Degrees around and above the target.
    pub around: f32,
    pub above: f32,
    pub distance: f32,
    pub fov_y: f32,
    pub aperture: f32,
    /// Point that must be sharp.
    pub focus_on: V3,
}

pub struct Scene {
    pub objects: Vec<Obj>,
    pub studio: Studio,
    pub lens: Lens,
    pub exposure: f32,
    pub bloom: f32,
}

pub fn orbit(around: f32, above: f32, distance: f32) -> V3 {
    let (sa, ca) = around.to_radians().sin_cos();
    let (se, ce) = above.to_radians().sin_cos();
    v3(sa * ce, se, ca * ce) * distance
}

// ---------------------------------------------------------------- GPU layout

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GpuPrim {
    r0: [f32; 4],
    r1: [f32; 4],
    r2: [f32; 4],
    a: [f32; 4],
    b: [f32; 4],
    info: [u32; 4],
    k: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GpuObj {
    bmin: [f32; 4],
    bmax: [f32; 4],
    info: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GpuMat {
    color: [f32; 4],
    color2: [f32; 4],
    info: [f32; 4],
    extra: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GpuDecal {
    r0: [f32; 4],
    r1: [f32; 4],
    r2: [f32; 4],
    radii: [f32; 4],
    color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GpuLight {
    center: [f32; 4],
    u: [f32; 4],
    v: [f32; 4],
    emit: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Globals {
    pub cam_origin: [f32; 4],
    pub cam_forward: [f32; 4],
    pub cam_right: [f32; 4],
    pub cam_up: [f32; 4],
    pub res: [u32; 4],
    pub counts: [u32; 4],
    env_top: [f32; 4],
    env_horizon: [f32; 4],
    env_bottom: [f32; 4],
    floor_color: [f32; 4],
    wall_color: [f32; 4],
    cyc: [f32; 4],
}

pub struct Packed {
    pub prims: Vec<GpuPrim>,
    pub objs: Vec<GpuObj>,
    pub mats: Vec<GpuMat>,
    pub decals: Vec<GpuDecal>,
    pub lights: Vec<GpuLight>,
    pub globals: Globals,
}

impl Scene {
    pub fn pack(&self, width: u32, height: u32, seed: u32) -> Packed {
        let mut prims = Vec::new();
        let mut objs = Vec::new();
        let mut mats = Vec::new();
        let mut decals = Vec::new();
        for obj in &self.objects {
            let first = prims.len() as u32;
            let mut step = 1.0f32;
            for part in &obj.parts {
                let w = obj.xf.then(part.xf);
                let rows = w.inverse_rows();
                let (ty, a, b) = part.shape.encode();
                let (op, k) = match part.blend {
                    Blend::Union => (0, 0.0),
                    Blend::Smooth(k) => (1, k.max(1e-4)),
                };
                step = step.min(part.shape.step_scale());
                let decal_start = decals.len() as u32;
                for s in &part.decals {
                    let w = obj.xf.then(s.xf);
                    let r = w.inverse_rows();
                    decals.push(GpuDecal {
                        r0: r[0],
                        r1: r[1],
                        r2: r[2],
                        radii: s.radii.to4(s.soft),
                        color: rgb(s.color).to4(s.opacity),
                    });
                }
                let p = part.paint;
                let (kind, rough, f0) = match p.finish {
                    Finish::Gloss => (0.0, 0.13, 0.05),
                    Finish::Vinyl => (0.0, 0.34, 0.045),
                    Finish::Chrome => (1.0, 0.09, 0.9),
                    Finish::Pearl => (0.0, 0.16, 0.08),
                    // for jelly the roughness slot carries the absorption density
                    Finish::Jelly => (2.0, 1.5, 0.04),
                    Finish::Lamp => (3.0, 1.0, 0.0),
                };
                let (pat, scale) = match p.pattern {
                    Pattern::Plain => (0, 0.0),
                    Pattern::Stripes(s) => (1, s),
                    Pattern::Dots(s) => (2, s),
                    Pattern::Swirl(s) => (3, s),
                    Pattern::Segments(s) => (4, s),
                };
                mats.push(GpuMat {
                    color: rgb(p.color).to4(rough),
                    color2: rgb(p.color2).to4(scale),
                    info: [kind, 1.45, p.glow, f0],
                    extra: [
                        pat,
                        decal_start,
                        part.decals.len() as u32,
                        u32::from(p.finish == Finish::Pearl),
                    ],
                });
                prims.push(GpuPrim {
                    r0: rows[0],
                    r1: rows[1],
                    r2: rows[2],
                    a,
                    b,
                    info: [ty, op, mats.len() as u32 - 1, 0],
                    k: [k, 0.0, 0.0, 0.0],
                });
            }
            let (lo, hi) = obj.aabb();
            objs.push(GpuObj {
                bmin: lo.to4(step),
                bmax: hi.to4(0.0),
                info: [
                    first,
                    prims.len() as u32 - first,
                    u32::from(!obj.casts_shadow),
                    0,
                ],
            });
        }
        if decals.is_empty() {
            decals.push(GpuDecal::zeroed());
        }

        let lens = &self.lens;
        let lights = self
            .studio
            .lights
            .iter()
            .map(|l| {
                let c = lens.target + orbit(l.around, l.above, l.distance);
                let frame = M3::facing(lens.target - c, V3::Y);
                GpuLight {
                    center: c.to4(0.0),
                    u: (frame.x * (l.size.0 * 0.5)).to4(0.0),
                    v: (frame.y * (l.size.1 * 0.5)).to4(0.0),
                    emit: (rgb(l.color) * l.power).to4(0.0),
                }
            })
            .collect::<Vec<_>>();

        let eye = lens.target + orbit(lens.around, lens.above, lens.distance);
        let fwd = (lens.target - eye).norm();
        let right = fwd.cross(V3::Y).norm();
        let up = right.cross(fwd);
        let th = (lens.fov_y.to_radians() * 0.5).tan();
        let focus = (lens.focus_on - eye).dot(fwd);
        let s = &self.studio;
        let amb = |c: u32| (rgb(c) * s.ambient).to4(0.0);
        let globals = Globals {
            cam_origin: eye.to4(lens.aperture),
            cam_forward: fwd.to4(focus),
            cam_right: right.to4(th * width as f32 / height as f32),
            cam_up: up.to4(th),
            res: [width, height, 0, height],
            counts: [objs.len() as u32, lights.len() as u32, 0, seed],
            env_top: {
                let mut c = amb(s.sky);
                c[3] = s.lift;
                c
            },
            env_horizon: amb(s.horizon),
            env_bottom: amb(s.ground),
            floor_color: rgb(s.floor).to4(s.floor_rough),
            wall_color: rgb(s.wall).to4(s.cove_start),
            cyc: [s.cove_radius, s.floor_f0, 0.0, s.strips],
        };
        Packed {
            prims,
            objs,
            mats,
            decals,
            lights,
            globals,
        }
    }
}
