//! Path tracer: GGX coat over Lambert, next-event estimation on softboxes with MIS, thin-lens
//! camera.
//!
//! Published methods used here: Schlick's Fresnel approximation (1994), the GGX distribution and
//! its Smith masking term (Walter et al., "Microfacet Models for Refraction through Rough
//! Surfaces", 2007), sampling of the visible normals (Heitz, "Sampling the GGX Distribution of
//! Visible Normals", 2018; see `visible_normal`) and the power heuristic for multiple importance
//! sampling (Veach, "Robust Monte Carlo Methods for Light Transport Simulation", 1997).

use crate::math::{basis, v3, PI, V3};
use crate::rng::Sampler;
use crate::scene::{Hit, Material, Scene};
use rayon::prelude::*;

pub struct Camera {
    pub eye: V3,
    pub target: V3,
    pub up: V3,
    /// Vertical field of view in degrees.
    pub fov: f32,
    pub aperture: f32,
    pub focus: f32,
}

pub struct Settings {
    pub width: usize,
    pub height: usize,
    /// Upper bound; a pixel stops earlier once its error estimate is below `noise`.
    pub spp: u32,
    pub noise: f32,
    pub depth: u32,
    pub seed: u32,
}

fn fresnel(f0: f32, c: f32) -> f32 {
    let m = (1.0 - c).clamp(0.0, 1.0);
    let m2 = m * m;
    f0 + (1.0 - f0) * m2 * m2 * m
}

fn d_ggx(nh: f32, a2: f32) -> f32 {
    let d = nh * nh * (a2 - 1.0) + 1.0;
    a2 / (PI * d * d)
}

fn g1(nx: f32, a2: f32) -> f32 {
    2.0 * nx / (nx + (a2 + (1.0 - a2) * nx * nx).sqrt())
}

/// BSDF value times cosine (diffuse part, specular part) and the sampling density, for
/// directions in the local frame.
fn eval(m: &Material, spec_p: f32, v: V3, l: V3) -> (V3, V3, f32) {
    if l.z <= 0.0 || v.z <= 0.0 {
        return (V3::ZERO, V3::ZERO, 0.0);
    }
    let a = (m.roughness * m.roughness).max(0.002);
    let a2 = a * a;
    let h = (v + l).norm();
    let d = d_ggx(h.z, a2);
    let f = fresnel(m.f0, v.dot(h).max(0.0));
    let (gv, gl) = (g1(v.z, a2), g1(l.z, a2));
    let spec = d * f * gv * gl / (4.0 * v.z);
    let keep = (1.0 - fresnel(m.f0, v.z)) * (1.0 - fresnel(m.f0, l.z));
    let diff = m.base * (keep * l.z / PI);
    let pdf = spec_p * d * gv / (4.0 * v.z) + (1.0 - spec_p) * l.z / PI;
    (diff, V3::splat(spec), pdf)
}

/// A GGX micronormal drawn from the distribution of normals visible from `v`, in the local frame
/// where z is the surface normal. `a` is the GGX width.
///
/// GGX is the distribution of normals of an ellipsoid with semi-axes (1, 1, `a`). Scaling
/// directions by (`a`, `a`, 1) turns that ellipsoid into a unit hemisphere. A mirror sphere
/// spreads a parallel beam evenly over all directions, because the area it shows to the beam,
/// `(v.h) dh`, is a quarter of the reflected solid angle. So the reflections off the upper
/// hemisphere are uniform on the spherical cap `o.z > -v.z`: sample that cap, take the half
/// vector and scale it back. Dupuy and Benyoub (2023) use the same property; this is written
/// from the geometry.
///
/// The reflection of `v` about the result has density `D(h) G1(v) / (4 v.z)`, which is the
/// specular term of the density in `eval`.
fn visible_normal(v: V3, a: f32, u1: f32, u2: f32) -> V3 {
    // The view direction as the hemisphere sees it.
    let s = v3(a * v.x, a * v.y, v.z).norm();
    // Uniform on a sphere means uniform in height.
    let z = 1.0 - u1 * (1.0 + s.z);
    let r = ((1.0 - z) * (1.0 + z)).max(0.0).sqrt();
    let phi = 2.0 * PI * u2;
    let h = s + v3(r * libm::cosf(phi), r * libm::sinf(phi), z);
    // A normal goes back with the inverse transpose of the scaling.
    v3(a * h.x, a * h.y, h.z.max(1e-6)).norm()
}

fn sample_dir(m: &Material, spec_p: f32, v: V3, pick: f32, x: f32, y: f32) -> V3 {
    if pick < spec_p {
        let a = (m.roughness * m.roughness).max(0.002);
        let h = visible_normal(v, a, x, y);
        h * (2.0 * v.dot(h)) - v
    } else {
        let r = x.sqrt();
        let phi = 2.0 * PI * y;
        v3(
            r * libm::cosf(phi),
            r * libm::sinf(phi),
            (1.0 - x).max(0.0).sqrt(),
        )
    }
}

fn power_heuristic(a: f32, b: f32) -> f32 {
    a * a / (a * a + b * b)
}

fn clamp_lum(c: V3, max: f32) -> V3 {
    let l = c.lum();
    if l > max {
        c * (max / l)
    } else {
        c
    }
}

fn trace(scene: &Scene, mut o: V3, mut d: V3, s: &mut Sampler, depth: u32) -> V3 {
    let mut out = V3::ZERO;
    let mut through = V3::splat(1.0);
    // Throughput through the specular lobe of the last bounce, for reflection-only cards.
    let mut glossy = V3::splat(1.0);
    let mut last_pdf = 0.0;
    for bounce in 0..depth {
        let hit: Hit = match scene.intersect(o, d) {
            Some(h) => h,
            None => {
                let mut l = scene.env.sky_radiance(d);
                let (lit, card) = scene.env.box_radiance(d);
                let mut c = V3::ZERO;
                if lit.max_comp() > 0.0 || card.max_comp() > 0.0 {
                    let w = if bounce == 0 {
                        1.0
                    } else {
                        power_heuristic(last_pdf, scene.env.pdf(d))
                    };
                    l += lit * w;
                    c += glossy * (card * w);
                }
                c += through * l;
                out += if bounce > 1 { clamp_lum(c, 6.0) } else { c };
                break;
            }
        };
        let m = hit.material;
        let n = hit.ns;
        let (tx, ty) = basis(n);
        let w = -d;
        let mut v = v3(w.dot(tx), w.dot(ty), w.dot(n));
        if v.z < 1e-4 {
            v.z = 1e-4;
            v = v.norm();
        }
        if m.glow > 0.0 {
            // Brightens the grazing rim with the object's own colour.
            let rim = 1.0 - v.z;
            out += through * m.base * (m.glow * (0.25 + rim * rim));
        }
        let spec_p = (fresnel(m.f0, v.z) * 3.0 + 0.12).clamp(0.15, 0.8);
        let start = hit.p + hit.ng * (1e-4 + hit.t * 2e-6);

        // Direct light from the softboxes.
        {
            let pick = s.next1();
            let (x, y) = s.next2();
            let ld = scene.env.sample(pick, x, y);
            let l = v3(ld.dot(tx), ld.dot(ty), ld.dot(n));
            if l.z > 0.0 && ld.dot(hit.ng) > 0.0 {
                let (diff, spec, bp) = eval(&m, spec_p, v, l);
                let lp = scene.env.pdf(ld);
                let (lit, card) = scene.env.box_radiance(ld);
                let value = (diff + spec) * lit + spec * card;
                if lp > 0.0 && value.max_comp() > 1e-6 && !scene.occluded(start, ld) {
                    let c = through * value * (power_heuristic(lp, bp) / lp);
                    out += if bounce > 0 { clamp_lum(c, 6.0) } else { c };
                }
            }
        }

        let pick = s.next1();
        let (x, y) = s.next2();
        let l = sample_dir(&m, spec_p, v, pick, x, y);
        let (diff, spec, pdf) = eval(&m, spec_p, v, l);
        if pdf <= 1e-8 {
            break;
        }
        glossy = through * (spec / pdf);
        through *= (diff + spec) / pdf;
        d = (tx * l.x + ty * l.y + n * l.z).norm();
        if d.dot(hit.ng) <= 0.0 {
            break;
        }
        o = start;
        last_pdf = pdf;
        if bounce >= 2 {
            let q = through.max_comp().min(0.95);
            if s.next1() >= q {
                break;
            }
            through *= 1.0 / q;
            glossy *= 1.0 / q;
        }
    }
    out
}

/// Linear radiance per pixel. Each pixel depends only on its own samples, so the thread count and
/// scheduling order cannot change the result.
pub fn render(scene: &Scene, cam: &Camera, set: &Settings) -> (Vec<V3>, f64) {
    let forward = (cam.target - cam.eye).norm();
    let right = forward.cross(cam.up).norm();
    let up = right.cross(forward);
    let half = libm::tanf(cam.fov * PI / 360.0);
    let aspect = set.width as f32 / set.height as f32;
    let mut img = vec![(V3::ZERO, 0u32); set.width * set.height];
    img.par_chunks_mut(set.width)
        .enumerate()
        .for_each(|(y, row)| {
            for (x, px) in row.iter_mut().enumerate() {
                let pixel = (y * set.width + x) as u32;
                let mut sum = V3::ZERO;
                // Sum and sum of squares of a perceptual brightness, for the error estimate.
                let (mut m1, mut m2) = (0.0f32, 0.0f32);
                let mut used = 0;
                for i in 0..set.spp {
                    let mut s = Sampler::new(set.seed, pixel, i);
                    let (jx, jy) = s.next2();
                    // Tent filter.
                    let tent = |u: f32| {
                        if u < 0.5 {
                            (2.0 * u).sqrt() - 1.0
                        } else {
                            1.0 - (2.0 - 2.0 * u).sqrt()
                        }
                    };
                    let sx = (x as f32 + 0.5 + tent(jx) * 0.75) / set.width as f32 * 2.0 - 1.0;
                    let sy = 1.0 - (y as f32 + 0.5 + tent(jy) * 0.75) / set.height as f32 * 2.0;
                    let mut d = (forward + right * (sx * half * aspect) + up * (sy * half)).norm();
                    let mut o = cam.eye;
                    if cam.aperture > 0.0 {
                        let focus = o + d * (cam.focus / d.dot(forward));
                        let (a, b) = s.next2();
                        let r = a.sqrt() * cam.aperture;
                        let phi = 2.0 * PI * b;
                        o += right * (r * libm::cosf(phi)) + up * (r * libm::sinf(phi));
                        d = (focus - o).norm();
                    }
                    let c = trace(scene, o, d, &mut s, set.depth);
                    sum += c;
                    let l = c.lum().min(4.0);
                    let l = (l / (1.0 + l)).sqrt();
                    m1 += l;
                    m2 += l * l;
                    used = i + 1;
                    if used >= 96 && used % 32 == 0 {
                        let n = used as f32;
                        let var = (m2 / n - (m1 / n) * (m1 / n)).max(0.0);
                        if (var / n).sqrt() < set.noise {
                            break;
                        }
                    }
                }
                *px = (sum / used as f32, used);
            }
        });
    let total: u64 = img.iter().map(|p| u64::from(p.1)).sum();
    let mean = total as f64 / img.len() as f64;
    (img.into_iter().map(|p| p.0).collect(), mean)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(theta: f32, phi: f32) -> V3 {
        v3(
            theta.sin() * phi.cos(),
            theta.sin() * phi.sin(),
            theta.cos(),
        )
    }

    /// Midpoint rule over the upper hemisphere in (theta, phi).
    fn integrate<const N: usize>(f: impl Fn(V3) -> [f64; N]) -> [f64; N] {
        let (nt, np) = (1500, 1500);
        let (dt, dp) = (0.5 * PI / nt as f32, 2.0 * PI / np as f32);
        let mut sum = [0.0; N];
        for i in 0..nt {
            let theta = (i as f32 + 0.5) * dt;
            for j in 0..np {
                let d = view(theta, (j as f32 + 0.5) * dp);
                let weight = f64::from(theta.sin() * dt * dp);
                for (s, value) in sum.iter_mut().zip(f(d)) {
                    *s += value * weight;
                }
            }
        }
        sum
    }

    fn moments(h: V3) -> [f64; 7] {
        [1.0, h.x, h.y, h.z, h.x * h.x, h.y * h.y, h.x * h.z].map(f64::from)
    }

    #[test]
    fn visible_normals_follow_their_density() {
        for a in [0.09f32, 0.25, 0.64, 1.0] {
            for theta in [0.0f32, 0.5, 1.2, 1.5] {
                let v = view(theta, 0.7);
                let a2 = a * a;
                // D_v(h) = G1(v) (v.h) D(h) / v.z
                let expected = integrate(|h| {
                    let density = g1(v.z, a2) * v.dot(h).max(0.0) * d_ggx(h.z, a2) / v.z;
                    moments(h).map(|m| m * f64::from(density))
                });
                assert!((expected[0] - 1.0).abs() < 2e-3, "{a} {theta} {expected:?}");
                let n = 512;
                let mut sampled = [0.0; 7];
                for i in 0..n {
                    for j in 0..n {
                        let u = |k: i32| (k as f32 + 0.5) / n as f32;
                        let h = visible_normal(v, a, u(i), u(j));
                        for (s, m) in sampled.iter_mut().zip(moments(h)) {
                            *s += m / f64::from(n * n);
                        }
                    }
                }
                for (s, e) in sampled.iter().zip(expected) {
                    assert!(
                        (s - e).abs() < 3e-3,
                        "a {a} theta {theta}: {sampled:?} {expected:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn sampled_estimator_matches_quadrature() {
        for (roughness, f0, theta) in [
            (0.3, 0.04, 0.2),
            (0.45, 0.5, 1.0),
            (0.7, 0.04, 1.4),
            (1.0, 0.9, 0.7),
        ] {
            let m = Material {
                base: v3(0.8, 0.5, 0.2),
                roughness,
                f0,
                glow: 0.0,
                grain: 0.0,
            };
            let v = view(theta, 2.1);
            let spec_p = 0.4;
            let [expected] = integrate(|l| {
                let (diff, spec, _) = eval(&m, spec_p, v, l);
                [f64::from(diff.x + spec.x)]
            });
            let n = 1 << 18;
            let mut sum = 0.0f64;
            for i in 0..n {
                let mut s = Sampler::new(1, 0, i);
                let pick = s.next1();
                let (x, y) = s.next2();
                let l = sample_dir(&m, spec_p, v, pick, x, y);
                let (diff, spec, pdf) = eval(&m, spec_p, v, l);
                if pdf > 0.0 {
                    sum += f64::from((diff.x + spec.x) / pdf);
                }
            }
            let got = sum / f64::from(n);
            assert!(
                (got - expected).abs() < 3e-3 * expected,
                "roughness {roughness} theta {theta}: {got} against {expected}"
            );
        }
    }
}
