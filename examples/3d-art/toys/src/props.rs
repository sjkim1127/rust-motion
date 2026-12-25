//! Toy vocabulary: every prop is built facing +Z around its own centre.

use crate::math::{v3, Xf, M3, V3};
use crate::scene::{gloss, paint, Finish, Obj, Paint, Pattern, Shape};

fn face_forward() -> M3 {
    M3::rx(90.0)
}

/// Dot eyes and a smile on the front of `centre` (a flattened ball of radius `r`).
fn with_face(mut obj: Obj, centre: Shape, at: Xf, r: f32) -> Obj {
    let host = Obj::new().add(centre, at, gloss(0));
    let ink = gloss(0x2a1420);
    for side in [-1.0, 1.0] {
        let eye = host.skin(at.p, side * 22.0, 12.0, -0.005 * r);
        obj = obj.add(
            Shape::Ellipsoid(v3(r * 0.105, r * 0.15, r * 0.07)),
            eye,
            ink,
        );
    }
    let mouth = host.skin(at.p, 0.0, -14.0, 0.0);
    let arc_r = r * 0.24;
    let xf = mouth.then(Xf::new(v3(0.0, arc_r * 0.7, 0.0), M3::rz(180.0)));
    obj.add(
        Shape::Arc {
            aperture: 1.0,
            radius: arc_r,
            tube: r * 0.042,
        },
        xf,
        ink,
    )
}

/// Fat rounded petals around a domed heart.
pub fn flower(r: f32, petals: u32, petal: Paint, heart: Paint, face: bool) -> Obj {
    let n = petals as f32;
    let width = (r * 0.62 * (std::f32::consts::PI / n).sin() * 1.45).min(r * 0.4);
    let length = r - width;
    let centre = Shape::Ellipsoid(v3(r * 0.4, r * 0.4, r * 0.27));
    let at = Xf::at(v3(0.0, 0.0, r * 0.16));
    let obj = Obj::new()
        .add(
            Shape::Flower {
                petals,
                length,
                r_in: width * 0.55,
                r_out: width,
                flat: 0.55,
                cup: 0.16 / r,
                blend: r * 0.04,
            },
            Xf::I,
            petal,
        )
        .add(centre, at, heart);
    if face {
        with_face(obj, centre, at, r * 0.4)
    } else {
        obj
    }
}

/// Many slim petals.
pub fn daisy(r: f32, petals: u32, petal: Paint, heart: Paint) -> Obj {
    let width = r * 0.6 * (std::f32::consts::PI / petals as f32).sin() * 1.25;
    Obj::new()
        .add(
            Shape::Flower {
                petals,
                length: r - width,
                r_in: width * 0.45,
                r_out: width,
                flat: 0.6,
                cup: 0.22 / r,
                blend: r * 0.012,
            },
            Xf::I,
            petal,
        )
        .add(
            Shape::Ellipsoid(v3(r * 0.34, r * 0.34, r * 0.24)),
            Xf::at(v3(0.0, 0.0, r * 0.14)),
            heart,
        )
}

/// Two stacked wavy-edged discs.
pub fn rosette(r: f32, outer: Paint, inner: Paint, heart: Paint) -> Obj {
    let layer = |radius: f32, lobes: f32| Shape::Scallop {
        radius,
        amp: 0.12,
        lobes,
        half: r * 0.11,
        bevel: r * 0.085,
        dome: r * 0.07,
    };
    Obj::new()
        .add(layer(r * 0.9, 13.0), Xf::I, outer)
        .add(
            layer(r * 0.58, 9.0),
            Xf::new(v3(0.0, 0.0, r * 0.2), M3::rz(17.0)),
            inner,
        )
        .add(
            Shape::Sphere(r * 0.22),
            Xf::at(v3(0.0, 0.0, r * 0.34)),
            heart,
        )
}

pub fn block(r: f32, body: Paint) -> Obj {
    let h = r * 0.72;
    Obj::new().add(Shape::RoundBox(v3(h, h, h), h * 0.34), Xf::I, body)
}

pub fn ring(r: f32, body: Paint) -> Obj {
    Obj::new().add(
        Shape::Torus(r * 0.7, r * 0.3),
        Xf::new(V3::ZERO, face_forward()),
        body,
    )
}

pub fn heart(r: f32, body: Paint) -> Obj {
    Obj::new().add(
        Shape::Heart {
            size: r * 1.6,
            half: r * 0.24,
            bevel: r * 0.22,
            dome: r * 0.2,
        },
        Xf::I,
        body,
    )
}

pub fn star(r: f32, body: Paint) -> Obj {
    Obj::new().add(
        Shape::Star {
            radius: r * 0.9,
            inner: 0.5,
            half: r * 0.2,
            bevel: r * 0.17,
            dome: r * 0.16,
        },
        Xf::I,
        body,
    )
}

pub fn ball(r: f32, body: Paint) -> Obj {
    Obj::new().add(Shape::Sphere(r), Xf::I, body)
}

pub fn jelly(r: f32, color: u32) -> Obj {
    ball(r, paint(color, Finish::Jelly))
}

pub fn jelly_block(r: f32, color: u32) -> Obj {
    block(r, paint(color, Finish::Jelly))
}

/// Two-tone capsule.
pub fn pill(r: f32, one: Paint, two: Paint) -> Obj {
    let rad = r * 0.38;
    let l = r - rad;
    Obj::new()
        .add(
            Shape::RoundCone(v3(0.0, -l, 0.0), rad, v3(0.0, 0.001, 0.0), rad),
            Xf::I,
            one,
        )
        .add(
            Shape::RoundCone(
                v3(0.0, -0.001, 0.0),
                rad * 0.985,
                v3(0.0, l, 0.0),
                rad * 0.985,
            ),
            Xf::I,
            two,
        )
}

pub fn spring(r: f32, body: Paint) -> Obj {
    let turns = 4.5;
    let pitch = r * 1.7 / turns;
    Obj::new().add(
        Shape::Coil {
            radius: r * 0.5,
            tube: r * 0.14,
            pitch,
            turns,
        },
        Xf::at(v3(0.0, -r * 0.85, 0.0)),
        body,
    )
}

/// A flat swirl candy.
pub fn swirl(r: f32, a: u32, b: u32) -> Obj {
    Obj::new().add(
        Shape::Scallop {
            radius: r * 0.92,
            amp: 0.0,
            lobes: 1.0,
            half: r * 0.16,
            bevel: r * 0.12,
            dome: r * 0.08,
        },
        Xf::I,
        gloss(a).with(Pattern::Swirl(2.2 / r), b),
    )
}
