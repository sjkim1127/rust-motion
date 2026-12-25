//! Minimal vector math, rigid transforms and a seeded generator.

use std::ops::{Add, Mul, Neg, Sub};

#[derive(Clone, Copy, Debug, Default)]
pub struct V3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

pub const fn v3(x: f32, y: f32, z: f32) -> V3 {
    V3 { x, y, z }
}

impl V3 {
    pub const ZERO: V3 = v3(0.0, 0.0, 0.0);
    pub const X: V3 = v3(1.0, 0.0, 0.0);
    pub const Y: V3 = v3(0.0, 1.0, 0.0);
    pub const Z: V3 = v3(0.0, 0.0, 1.0);

    pub fn dot(self, o: V3) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    pub fn cross(self, o: V3) -> V3 {
        v3(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }
    pub fn len(self) -> f32 {
        self.dot(self).sqrt()
    }
    pub fn norm(self) -> V3 {
        self * (1.0 / self.len().max(1e-9))
    }
    pub fn abs(self) -> V3 {
        v3(self.x.abs(), self.y.abs(), self.z.abs())
    }
    pub fn min(self, o: V3) -> V3 {
        v3(self.x.min(o.x), self.y.min(o.y), self.z.min(o.z))
    }
    pub fn max(self, o: V3) -> V3 {
        v3(self.x.max(o.x), self.y.max(o.y), self.z.max(o.z))
    }
    pub fn to4(self, w: f32) -> [f32; 4] {
        [self.x, self.y, self.z, w]
    }
}

impl Add for V3 {
    type Output = V3;
    fn add(self, o: V3) -> V3 {
        v3(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}
impl Sub for V3 {
    type Output = V3;
    fn sub(self, o: V3) -> V3 {
        v3(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}
impl Mul<f32> for V3 {
    type Output = V3;
    fn mul(self, s: f32) -> V3 {
        v3(self.x * s, self.y * s, self.z * s)
    }
}
impl Neg for V3 {
    type Output = V3;
    fn neg(self) -> V3 {
        v3(-self.x, -self.y, -self.z)
    }
}

/// Rotation stored as the world directions of the local axes.
#[derive(Clone, Copy, Debug)]
pub struct M3 {
    pub x: V3,
    pub y: V3,
    pub z: V3,
}

impl M3 {
    pub const I: M3 = M3 {
        x: V3::X,
        y: V3::Y,
        z: V3::Z,
    };

    pub fn apply(self, v: V3) -> V3 {
        self.x * v.x + self.y * v.y + self.z * v.z
    }
    pub fn inv_apply(self, v: V3) -> V3 {
        v3(self.x.dot(v), self.y.dot(v), self.z.dot(v))
    }
    pub fn mul(self, o: M3) -> M3 {
        M3 {
            x: self.apply(o.x),
            y: self.apply(o.y),
            z: self.apply(o.z),
        }
    }
    fn axis(a: V3, deg: f32) -> M3 {
        let (s, c) = deg.to_radians().sin_cos();
        let rot = |v: V3| v * c + a.cross(v) * s + a * (a.dot(v) * (1.0 - c));
        M3 {
            x: rot(V3::X),
            y: rot(V3::Y),
            z: rot(V3::Z),
        }
    }
    pub fn rx(deg: f32) -> M3 {
        Self::axis(V3::X, deg)
    }
    pub fn ry(deg: f32) -> M3 {
        Self::axis(V3::Y, deg)
    }
    pub fn rz(deg: f32) -> M3 {
        Self::axis(V3::Z, deg)
    }
    /// Yaw, then pitch, then roll (degrees).
    pub fn ypr(yaw: f32, pitch: f32, roll: f32) -> M3 {
        Self::ry(yaw).mul(Self::rx(pitch)).mul(Self::rz(roll))
    }
    /// Local +Z looks along `fwd`, local +Y stays as close to `up` as possible.
    pub fn facing(fwd: V3, up: V3) -> M3 {
        let z = fwd.norm();
        let mut x = up.cross(z);
        if x.len() < 1e-5 {
            x = V3::X.cross(z).cross(z);
        }
        let x = x.norm();
        M3 {
            x,
            y: z.cross(x),
            z,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Xf {
    pub p: V3,
    pub r: M3,
}

impl Xf {
    pub const I: Xf = Xf {
        p: V3::ZERO,
        r: M3::I,
    };
    pub fn at(p: V3) -> Xf {
        Xf { p, r: M3::I }
    }
    pub fn new(p: V3, r: M3) -> Xf {
        Xf { p, r }
    }
    pub fn then(self, child: Xf) -> Xf {
        Xf {
            p: self.p + self.r.apply(child.p),
            r: self.r.mul(child.r),
        }
    }
    pub fn to_local(self, p: V3) -> V3 {
        self.r.inv_apply(p - self.p)
    }
    /// Rows of the world-to-local matrix, translation in `w`.
    pub fn inverse_rows(self) -> [[f32; 4]; 3] {
        let r = self.r;
        [
            r.x.to4(-r.x.dot(self.p)),
            r.y.to4(-r.y.dot(self.p)),
            r.z.to4(-r.z.dot(self.p)),
        ]
    }
}

/// SplitMix64 (Sebastiano Vigna, public domain): fixed seeds give fixed layouts.
pub struct Rng(pub u64);

impl Rng {
    pub fn next_f32(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        (z >> 40) as f32 / (1u64 << 24) as f32
    }
    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next_f32()
    }
}
