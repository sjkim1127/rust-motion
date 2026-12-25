//! Small vector math. Every transcendental goes through `libm` so that results do not depend on
//! the platform's math library.

use std::ops::{Add, AddAssign, Div, Mul, MulAssign, Neg, Sub};

pub const PI: f32 = std::f32::consts::PI;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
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
    pub fn splat(v: f32) -> V3 {
        v3(v, v, v)
    }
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
        let l = self.len();
        if l > 0.0 {
            self / l
        } else {
            v3(0.0, 0.0, 1.0)
        }
    }
    pub fn min(self, o: V3) -> V3 {
        v3(self.x.min(o.x), self.y.min(o.y), self.z.min(o.z))
    }
    pub fn max(self, o: V3) -> V3 {
        v3(self.x.max(o.x), self.y.max(o.y), self.z.max(o.z))
    }
    pub fn max_comp(self) -> f32 {
        self.x.max(self.y).max(self.z)
    }
    pub fn lum(self) -> f32 {
        0.2126 * self.x + 0.7152 * self.y + 0.0722 * self.z
    }
    pub fn lerp(self, o: V3, t: f32) -> V3 {
        self + (o - self) * t
    }
    pub fn axis(self, i: usize) -> f32 {
        match i {
            0 => self.x,
            1 => self.y,
            _ => self.z,
        }
    }
}

impl Add for V3 {
    type Output = V3;
    fn add(self, o: V3) -> V3 {
        v3(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}
impl AddAssign for V3 {
    fn add_assign(&mut self, o: V3) {
        *self = *self + o;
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
impl Mul<V3> for V3 {
    type Output = V3;
    fn mul(self, o: V3) -> V3 {
        v3(self.x * o.x, self.y * o.y, self.z * o.z)
    }
}
impl MulAssign<V3> for V3 {
    fn mul_assign(&mut self, o: V3) {
        *self = *self * o;
    }
}
impl MulAssign<f32> for V3 {
    fn mul_assign(&mut self, s: f32) {
        *self = *self * s;
    }
}
impl Div<f32> for V3 {
    type Output = V3;
    fn div(self, s: f32) -> V3 {
        v3(self.x / s, self.y / s, self.z / s)
    }
}
impl Neg for V3 {
    type Output = V3;
    fn neg(self) -> V3 {
        v3(-self.x, -self.y, -self.z)
    }
}

/// Affine transform: `p' = m * p + t`, with `m` stored as three columns.
#[derive(Clone, Copy, Debug)]
pub struct Affine {
    pub c0: V3,
    pub c1: V3,
    pub c2: V3,
    pub t: V3,
}

impl Affine {
    /// Uniform scale, then rotation about X, Y and Z (radians), then translation.
    pub fn srt(scale: f32, rx: f32, ry: f32, rz: f32, t: V3) -> Affine {
        let rot = |p: V3| {
            let (sx, cx) = (libm::sinf(rx), libm::cosf(rx));
            let (sy, cy) = (libm::sinf(ry), libm::cosf(ry));
            let (sz, cz) = (libm::sinf(rz), libm::cosf(rz));
            // Spin in the plane first so the tilt is applied to the spun shape.
            let p = v3(cz * p.x - sz * p.y, sz * p.x + cz * p.y, p.z);
            let p = v3(p.x, cx * p.y - sx * p.z, sx * p.y + cx * p.z);
            v3(cy * p.x + sy * p.z, p.y, -sy * p.x + cy * p.z)
        };
        Affine {
            c0: rot(v3(scale, 0.0, 0.0)),
            c1: rot(v3(0.0, scale, 0.0)),
            c2: rot(v3(0.0, 0.0, scale)),
            t,
        }
    }
    pub fn vector(&self, v: V3) -> V3 {
        self.c0 * v.x + self.c1 * v.y + self.c2 * v.z
    }
    pub fn point(&self, p: V3) -> V3 {
        self.vector(p) + self.t
    }
    pub fn inverse(&self) -> Affine {
        let r0 = self.c1.cross(self.c2);
        let r1 = self.c2.cross(self.c0);
        let r2 = self.c0.cross(self.c1);
        let det = self.c0.dot(r0);
        let inv = 1.0 / det;
        let inverse = Affine {
            c0: v3(r0.x, r1.x, r2.x) * inv,
            c1: v3(r0.y, r1.y, r2.y) * inv,
            c2: v3(r0.z, r1.z, r2.z) * inv,
            t: V3::ZERO,
        };
        Affine {
            t: -inverse.vector(self.t),
            ..inverse
        }
    }
    /// Applies the transpose of the linear part (used on the inverse to transform normals).
    pub fn transpose_vector(&self, v: V3) -> V3 {
        v3(self.c0.dot(v), self.c1.dot(v), self.c2.dot(v))
    }
}

/// Two unit vectors that complete the unit vector `n` to a right-handed orthonormal frame
/// `(t, b, n)`.
///
/// One Gram-Schmidt step: take a coordinate axis that is far from parallel to `n`, remove its
/// component along `n` and normalize the rest. The third axis is `n x t`.
pub fn basis(n: V3) -> (V3, V3) {
    let helper = if n.x.abs() < 0.5 {
        v3(1.0, 0.0, 0.0)
    } else {
        v3(0.0, 1.0, 0.0)
    };
    let t = (helper - n * n.dot(helper)).norm();
    (t, n.cross(t))
}

/// sRGB hex colour to linear RGB.
pub fn hex(c: u32) -> V3 {
    let f = |v: u32| {
        let s = v as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            libm::powf((s + 0.055) / 1.055, 2.4)
        }
    };
    v3(f((c >> 16) & 255), f((c >> 8) & 255), f(c & 255))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basis_is_a_right_handed_orthonormal_frame() {
        let mut normals = vec![
            v3(1.0, 0.0, 0.0),
            v3(-1.0, 0.0, 0.0),
            v3(0.0, 1.0, 0.0),
            v3(0.0, -1.0, 0.0),
            v3(0.0, 0.0, 1.0),
            v3(0.0, 0.0, -1.0),
            v3(0.5, 0.75f32.sqrt(), 0.0),
        ];
        // A lattice of directions that includes near-axis ones.
        for i in -10i32..=10 {
            for j in -10i32..=10 {
                for k in -10i32..=10 {
                    if (i, j, k) != (0, 0, 0) {
                        normals.push(v3(i as f32, j as f32 * 1e-3, k as f32 * 0.37).norm());
                        normals.push(v3(i as f32, j as f32, k as f32).norm());
                    }
                }
            }
        }
        for n in normals {
            if (n.len() - 1.0).abs() > 1e-5 {
                continue;
            }
            let (t, b) = basis(n);
            assert!((t.len() - 1.0).abs() < 1e-5 && (b.len() - 1.0).abs() < 1e-5);
            assert!(t.dot(n).abs() < 1e-5 && b.dot(n).abs() < 1e-5 && t.dot(b).abs() < 1e-5);
            assert!((t.cross(b) - n).len() < 1e-5);
        }
    }
}
