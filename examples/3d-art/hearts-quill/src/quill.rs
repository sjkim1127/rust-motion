//! The `quill` scene: paper quilling. A few long scrolled ribbon bundles are laid first, then
//! the free paper is packed with coils, largest gap first.

use crate::math::{hex, v3, Affine, PI, V3};
use crate::post::Grade;
use crate::render::Camera;
use crate::rng::{hash2, unit};
use crate::scene::{Environment, Ground, Material, MeshData, Scene, SceneBuilder, Softbox};

type P = [f32; 2];

const THICK: f32 = 0.036;
const HALF_W: f32 = 4.9;
const HALF_H: f32 = 6.1;
const CELL: f32 = 0.035;
const REACH: f32 = 1.1;

/// Distance from each grid cell to the nearest thing already on the paper.
struct Clearance {
    nx: usize,
    ny: usize,
    d: Vec<f32>,
}

impl Clearance {
    fn new() -> Clearance {
        let nx = (2.0 * HALF_W / CELL) as usize + 1;
        let ny = (2.0 * HALF_H / CELL) as usize + 1;
        Clearance {
            nx,
            ny,
            d: vec![REACH; nx * ny],
        }
    }
    fn centre(&self, i: usize, j: usize) -> P {
        [-HALF_W + i as f32 * CELL, -HALF_H + j as f32 * CELL]
    }
    fn stamp(&mut self, c: P, radius: f32) {
        let ext = radius + REACH;
        let lo = |v: f32, half: f32| ((v - ext + half) / CELL).max(0.0) as usize;
        let hi = |v: f32, half: f32, n: usize| (((v + ext + half) / CELL) as usize + 1).min(n);
        for j in lo(c[1], HALF_H)..hi(c[1], HALF_H, self.ny) {
            for i in lo(c[0], HALF_W)..hi(c[0], HALF_W, self.nx) {
                let p = self.centre(i, j);
                let (dx, dy) = (p[0] - c[0], p[1] - c[1]);
                let d = (dx * dx + dy * dy).sqrt() - radius;
                let k = j * self.nx + i;
                self.d[k] = self.d[k].min(d);
            }
        }
    }
    fn at(&self, p: P) -> f32 {
        let i = ((p[0] + HALF_W) / CELL + 0.5) as isize;
        let j = ((p[1] + HALF_H) / CELL + 0.5) as isize;
        if i < 0 || j < 0 || i >= self.nx as isize || j >= self.ny as isize {
            return REACH;
        }
        self.d[j as usize * self.nx + i as usize]
    }
}

/// Sweeps a rounded paper edge along a path. Slot 0 is the wall, slot 1 the cut edge.
fn ribbon(mesh: &mut MeshData, path: &[P], height: f32, slot: u16) {
    if path.len() < 2 {
        return;
    }
    const ARC: usize = 4;
    let r = THICK * 0.5;
    // (sideways, up, normal sideways, normal up)
    let mut ring: Vec<[f32; 4]> = vec![[r, 0.0, 1.0, 0.0]];
    for a in 0..=ARC {
        let t = PI * a as f32 / ARC as f32;
        let (s, c) = (libm::sinf(t), libm::cosf(t));
        ring.push([r * c, height - r + r * s, c, s]);
    }
    ring.push([-r, 0.0, -1.0, 0.0]);
    let n = ring.len();
    let base = mesh.pos.len() as u32;
    for i in 0..path.len() {
        let a = path[i.saturating_sub(1)];
        let b = path[(i + 1).min(path.len() - 1)];
        let t = v3(b[0] - a[0], b[1] - a[1], 0.0).norm();
        let side = v3(-t.y, t.x, 0.0);
        let p = v3(path[i][0], path[i][1], 0.0);
        for q in &ring {
            mesh.push(
                p + side * q[0] + v3(0.0, 0.0, q[1]),
                side * q[2] + v3(0.0, 0.0, q[3]),
            );
        }
    }
    let at = |i: usize, k: usize| base + (i * n + k) as u32;
    for i in 0..path.len() - 1 {
        for k in 0..n - 1 {
            let slot = slot + u16::from((1..=ARC).contains(&k));
            mesh.tri(at(i, k), at(i + 1, k), at(i + 1, k + 1), slot);
            mesh.tri(at(i, k), at(i + 1, k + 1), at(i, k + 1), slot);
        }
    }
    for (i, j) in [(0, 1), (path.len() - 1, path.len() - 2)] {
        let t = v3(path[i][0] - path[j][0], path[i][1] - path[j][1], 0.0).norm();
        let cap: Vec<u32> = (0..n)
            .map(|k| {
                let p = mesh.pos[at(i, k) as usize];
                mesh.push(p, t)
            })
            .collect();
        for k in 1..n - 1 {
            mesh.tri(cap[0], cap[k], cap[k + 1], slot);
        }
    }
}

/// An Archimedean spiral from radius `r0` to `r1`, ending at angle `exit`.
fn spiral(c: P, r0: f32, r1: f32, turns: f32, exit: f32, hand: f32) -> Vec<P> {
    let total = turns * 2.0 * PI;
    let mut out = Vec::new();
    let mut phi = 0.0;
    loop {
        let r = r0 + (r1 - r0) * phi / total;
        let a = exit - hand * (total - phi);
        out.push([c[0] + r * libm::cosf(a), c[1] + r * libm::sinf(a)]);
        if phi >= total {
            break;
        }
        phi = (phi + (0.024 / r.max(0.03)).min(0.22)).min(total);
    }
    out
}

/// Continues a path with a curve whose curvature eases from `k0` to `k1`.
fn tail(path: &mut Vec<P>, mut heading: f32, len: f32, k0: f32, k1: f32) {
    let mut p = *path.last().expect("non-empty path");
    let steps = (len / 0.025) as usize;
    let ds = len / steps.max(1) as f32;
    for i in 0..steps {
        let t = (i as f32 + 0.5) / steps as f32;
        let k = k0 + (k1 - k0) * t * t * (3.0 - 2.0 * t);
        heading += k * ds;
        p = [
            p[0] + ds * libm::cosf(heading),
            p[1] + ds * libm::sinf(heading),
        ];
        path.push(p);
    }
}

/// Parallel copy of a path, `d` to its left.
fn offset(path: &[P], d: f32) -> Vec<P> {
    (0..path.len())
        .map(|i| {
            let a = path[i.saturating_sub(1)];
            let b = path[(i + 1).min(path.len() - 1)];
            let t = v3(b[0] - a[0], b[1] - a[1], 0.0).norm();
            [path[i][0] - t.y * d, path[i][1] + t.x * d]
        })
        .collect()
}

struct Strip {
    path: Vec<P>,
    height: f32,
    colour: usize,
}

struct Flow {
    centre: P,
    r0: f32,
    r1: f32,
    turns: f32,
    exit: f32,
    hand: f32,
    len: f32,
    end_curve: f32,
    colours: &'static [usize],
}

const CORAL: usize = 0;
const ORANGE: usize = 1;
const MUSTARD: usize = 2;
const CREAM: usize = 3;
const TEAL: usize = 4;
const SKY: usize = 5;
const COBALT: usize = 6;
const PLUM: usize = 7;
const ROSE: usize = 8;

/// Two interleaved arms make the central swirl; two small scrolls balance the other corners.
fn flows() -> Vec<Flow> {
    let arm = |exit: f32, colours: &'static [usize]| Flow {
        centre: [0.0, 0.1],
        r0: 0.58,
        r1: 1.82,
        turns: 1.18,
        exit,
        hand: 1.0,
        len: 7.0,
        end_curve: -0.50,
        colours,
    };
    let scroll = |centre: P, exit: f32, colours: &'static [usize]| Flow {
        centre,
        r0: 0.10,
        r1: 0.85,
        turns: 1.8,
        exit,
        hand: -1.0,
        len: 3.0,
        end_curve: 0.45,
        colours,
    };
    vec![
        arm(0.30, &[CREAM, MUSTARD, ORANGE, CORAL, ROSE, PLUM]),
        arm(0.30 + PI, &[CREAM, SKY, TEAL, COBALT, SKY, PLUM]),
        scroll([2.45, 3.15], 3.6, &[CREAM, ROSE, CORAL, PLUM]),
        scroll([-2.45, -2.95], 3.6 + PI, &[CREAM, MUSTARD, TEAL, COBALT]),
    ]
}

fn layout() -> Vec<Strip> {
    let mut strips = Vec::new();
    let mut clear = Clearance::new();
    let gap = 0.088;

    for (f, flow) in flows().iter().enumerate() {
        let mut spine = spiral(
            flow.centre,
            flow.r0,
            flow.r1,
            flow.turns,
            flow.exit,
            flow.hand,
        );
        tail(
            &mut spine,
            flow.exit + flow.hand * PI * 0.5,
            flow.len,
            flow.hand / flow.r1,
            flow.hand * flow.end_curve,
        );
        let mut placed: Vec<Vec<P>> = Vec::new();
        for (k, &colour) in flow.colours.iter().enumerate() {
            let mut path = offset(&spine, -flow.hand * gap * k as f32);
            // Ragged ends, as hand-cut strips have.
            let id = (f * 16 + k) as u32;
            let cut = (path.len() as f32 * (1.0 - 0.13 * unit(21, id))) as usize;
            path.truncate(cut);
            let skip = (30.0 * unit(22, id)) as usize;
            path.drain(..skip.min(path.len()));
            // Stop before running into an earlier bundle.
            let hit = path.iter().position(|&p| clear.at(p) < 0.03);
            if let Some(n) = hit {
                path.truncate(n);
            }
            if path.len() < 20 {
                continue;
            }
            placed.push(path.clone());
            strips.push(Strip {
                path,
                height: 0.40 + 0.11 * unit(23, id) + if k == 0 { 0.08 } else { 0.0 },
                colour,
            });
        }
        for path in placed {
            for p in path {
                clear.stamp(p, THICK * 0.5);
            }
        }
    }

    // The heart of the swirl: one fat, tight roll in alternating golds.
    let core: P = [0.0, 0.1];
    for (i, colour) in [(0.0, MUSTARD), (1.0, CREAM), (2.0, ORANGE)] {
        strips.push(Strip {
            path: spiral(core, 0.04, 0.535, 2.9, 0.3 + i * PI * 2.0 / 3.0, 1.0),
            height: 0.58 - 0.02 * i,
            colour,
        });
    }
    clear.stamp(core, 0.60);

    let warm = [CORAL, ORANGE, MUSTARD, ROSE, CREAM, PLUM];
    let cool = [TEAL, SKY, COBALT, CREAM, TEAL, PLUM];
    for n in 0..700u32 {
        let mut best = (0.0f32, [0.0f32; 2], 0.0f32);
        for j in 0..clear.ny {
            for i in 0..clear.nx {
                let d = clear.d[j * clear.nx + i];
                // Jitter the choice so the packing does not look gridded.
                let score = d * (0.72 + 0.28 * unit(31, (j * clear.nx + i) as u32));
                if score > best.0 {
                    best = (score, clear.centre(i, j), d);
                }
            }
        }
        let (_, c, free) = best;
        let radius = (free - 0.045).min(0.36 + 0.50 * unit(32, n) * unit(33, n));
        if radius < 0.11 {
            break;
        }
        let side = c[0] * 0.55 + c[1] * 0.45 + 1.1 * libm::sinf(c[0] * 1.3 - c[1] * 0.9);
        let set = if side > 0.0 { &warm } else { &cool };
        let colour = set[(hash2(34, n) % set.len() as u32) as usize];
        let second = set[(hash2(35, n) % set.len() as u32) as usize];
        let hand = if hash2(36, n) & 1 == 0 { 1.0 } else { -1.0 };
        let exit = unit(37, n) * 2.0 * PI;
        let height = 0.22 + 0.26 * unit(38, n);
        let kind = unit(39, n);
        if radius < 0.19 {
            // Peg: a tight roll.
            let turns = ((radius - 0.035) / 0.044).max(1.2);
            strips.push(Strip {
                path: spiral(c, 0.035, radius, turns, exit, hand),
                height,
                colour,
            });
        } else if kind < 0.45 {
            // Coil with an open eye.
            let inner = radius * (0.18 + 0.3 * unit(40, n));
            let turns = ((radius - inner) / 0.068).clamp(1.5, 7.0);
            strips.push(Strip {
                path: spiral(c, inner, radius, turns, exit, hand),
                height,
                colour,
            });
        } else if kind < 0.75 {
            // Two strips rolled together.
            let turns = ((radius - 0.05) / 0.14).clamp(1.2, 4.0);
            for (i, col) in [(0.0, colour), (1.0, CREAM)] {
                strips.push(Strip {
                    path: spiral(c, 0.05, radius, turns, exit + i * PI, hand),
                    height: height - 0.04 * i,
                    colour: col,
                });
            }
        } else {
            // Loose scroll inside a ring, with a peg in the middle.
            strips.push(Strip {
                path: spiral(c, radius * 0.97, radius, 1.05, exit, hand),
                height: height + 0.06,
                colour,
            });
            strips.push(Strip {
                path: spiral(c, 0.05, radius * 0.72, 1.7, exit + 2.0, -hand),
                height: height - 0.03,
                colour: second,
            });
        }
        clear.stamp(c, radius + THICK * 0.5);
    }
    strips
}

pub fn build() -> (Scene, Camera, Grade) {
    let colours = [
        hex(0xf4543f),
        hex(0xff8a1f),
        hex(0xf6bd16),
        hex(0xf3e6cc),
        hex(0x0f9d93),
        hex(0x3aa0e3),
        hex(0x1f4fc4),
        hex(0x7a3a94),
        hex(0xe8577f),
    ];
    let strips = layout();
    // One mesh, two materials per strip: paper from the same stack still varies in shade.
    let mut mesh = MeshData::default();
    let mut materials = Vec::with_capacity(strips.len() * 2);
    for (i, s) in strips.iter().enumerate() {
        let shade = 0.88 + 0.24 * unit(51, i as u32);
        let base = colours[s.colour] * shade;
        let wall = Material {
            base,
            roughness: 0.60,
            f0: 0.03,
            glow: 0.0,
            grain: 0.20,
        };
        let edge = Material {
            base: base.lerp(V3::splat(0.9), 0.16),
            roughness: 0.48,
            ..wall
        };
        materials.push(wall);
        materials.push(edge);
        ribbon(&mut mesh, &s.path, s.height, (i * 2) as u16);
    }
    let mut b = SceneBuilder::new();
    let id = b.mesh(mesh);
    b.instance(id, Affine::srt(1.0, 0.0, 0.0, 0.0, V3::ZERO), materials);
    let ground = Ground {
        z: 0.0,
        material: Material {
            base: hex(0x1b2a4d),
            roughness: 0.8,
            f0: 0.02,
            glow: 0.0,
            grain: 0.30,
        },
        other: hex(0x2e2048),
        gradient: v3(0.08, 0.10, 0.0),
    };
    let env = Environment::new(
        v3(0.46, 0.50, 0.62),
        v3(0.24, 0.22, 0.27),
        vec![
            // Low warm sun: long shadows give the strips their height.
            Softbox::new(v3(-0.62, 0.55, 0.52), 0.14, 0.14, 0.0, v3(27.0, 23.0, 18.0)),
            // Broad cool fill.
            Softbox::new(v3(0.70, 0.10, 0.70), 0.55, 0.55, 0.0, v3(0.9, 1.1, 1.5)),
            // Back edge light.
            Softbox::new(v3(0.35, 0.85, 0.30), 0.50, 0.10, 0.0, v3(3.0, 2.2, 2.6)),
        ],
    );
    let scene = b.finish(ground, env);
    let dist = 17.0;
    let tilt: f32 = 0.42;
    let target = v3(0.0, 0.0, 0.2);
    let eye = target + v3(0.0, -libm::sinf(tilt), libm::cosf(tilt)) * dist;
    let cam = Camera {
        eye,
        target,
        up: v3(0.0, 1.0, 0.0),
        fov: 2.0 * libm::atanf(4.55 / dist) * 180.0 / PI,
        aperture: 0.34,
        focus: dist,
    };
    let grade = Grade {
        exposure: 1.55,
        bloom: 0.2,
        vignette: 0.20,
        saturation: 1.05,
    };
    (scene, cam, grade)
}
