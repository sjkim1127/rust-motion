//! Toy creature: "Pim", a sprout-bulb critter holding a swirl candy.

use crate::math::{v3, Rng, Xf, M3, V3};
use crate::props;
use crate::scene::{gloss, paint, Finish, Lens, Obj, Pattern, Scene, Shape, Softbox, Spot, Studio};

const SKIN: u32 = 0x5fd3c0;
const SKIN_DEEP: u32 = 0x2fa9a0;
const BELLY: u32 = 0xfff0d6;
const BLUSH: u32 = 0xff6f91;
const INK: u32 = 0x171020;
const CORAL: u32 = 0xff7a6b;

fn critter() -> Vec<Obj> {
    let skin = paint(SKIN, Finish::Vinyl);
    let head_c = v3(0.0, 1.55, 0.0);
    let belly_c = v3(0.0, 0.82, 0.0);

    // the host used to find "on the face", "on the belly" and so on
    let trunk = Obj::new()
        .add(Shape::Ellipsoid(v3(0.7, 0.66, 0.62)), Xf::at(belly_c), skin)
        .smooth(
            0.3,
            Shape::Ellipsoid(v3(0.8, 0.68, 0.68)),
            Xf::at(head_c),
            skin,
        );

    let mut spots = Vec::new();
    let belly = trunk.skin(belly_c, 0.0, -6.0, 0.0);
    spots.push(Spot {
        xf: belly,
        radii: v3(0.42, 0.44, 0.45),
        soft: 0.015,
        color: BELLY,
        opacity: 1.0,
    });
    for side in [-1.0, 1.0] {
        spots.push(Spot {
            xf: trunk.skin(head_c, side * 39.0, -9.0, 0.0),
            radii: v3(0.15, 0.095, 0.2),
            soft: 0.55,
            color: BLUSH,
            opacity: 0.85,
        });
    }
    for (yaw, pitch, r) in [
        (-16.0, 46.0, 0.07),
        (-31.0, 39.0, 0.045),
        (-8.0, 36.0, 0.035),
    ] {
        spots.push(Spot {
            xf: trunk.skin(head_c, yaw, pitch, 0.0),
            radii: v3(r, r, r * 2.0),
            soft: 0.12,
            color: SKIN_DEEP,
            opacity: 0.9,
        });
    }

    let mut body = trunk.clone();
    // feet and arms melt into the trunk
    for side in [-1.0f32, 1.0] {
        body = body.smooth(
            0.07,
            Shape::Ellipsoid(v3(0.25, 0.17, 0.33)),
            Xf::new(v3(side * 0.34, 0.17, 0.24), M3::ry(side * 14.0)),
            skin,
        );
    }
    body = body.smooth(
        0.09,
        Shape::RoundCone(v3(-0.58, 1.02, 0.1), 0.16, v3(-0.86, 0.66, 0.36), 0.125),
        Xf::I,
        skin,
    );
    body = body.smooth(
        0.09,
        Shape::RoundCone(v3(0.58, 1.04, 0.14), 0.16, v3(0.93, 1.13, 0.5), 0.125),
        Xf::I,
        skin,
    );
    // all painted patches ride on every skin part so seams never show
    for part in &mut body.parts {
        part.decals = spots.clone();
    }

    // face: eyes, catch lights, smile
    for side in [-1.0f32, 1.0] {
        let eye = trunk.skin(head_c, side * 23.0, 4.0, -0.035);
        body = body.add(Shape::Ellipsoid(v3(0.128, 0.165, 0.095)), eye, gloss(INK));
        let lamp = paint(0xffffff, Finish::Lamp).glow(1.15);
        body = body.add(
            Shape::Sphere(0.036),
            eye.then(Xf::at(v3(-0.04, 0.066, 0.08))),
            lamp,
        );
        body = body.add(
            Shape::Sphere(0.016),
            eye.then(Xf::at(v3(0.042, -0.052, 0.087))),
            lamp,
        );
    }
    let mouth = trunk.skin(head_c, 0.0, -12.0, -0.004);
    body = body.add(
        Shape::Arc {
            aperture: 0.95,
            radius: 0.11,
            tube: 0.022,
        },
        mouth.then(Xf::new(v3(0.0, 0.085, 0.0), M3::rz(180.0))),
        gloss(0x5a1630),
    );

    // a little puffy badge on the tummy
    let badge = trunk.skin(belly_c, 0.0, -2.0, 0.012);
    body = body.add(
        Shape::Heart {
            size: 0.17,
            half: 0.03,
            bevel: 0.027,
            dome: 0.022,
        },
        badge,
        gloss(CORAL),
    );

    let crown = trunk.skin(head_c, 0.0, 90.0, -0.03).p;
    let sprout = Obj::new().add(
        Shape::Coil {
            radius: 0.075,
            tube: 0.03,
            pitch: 0.095,
            turns: 3.6,
        },
        Xf::new(crown, M3::rz(-9.0)),
        paint(0xfff3df, Finish::Gloss),
    );
    let bead_at = crown + M3::rz(-9.0).apply(v3(0.08, 0.47, 0.0));
    let bead = props::jelly(0.17, 0xffa326).place(Xf::at(bead_at));
    let mut bead = bead;
    bead.parts[0].paint = bead.parts[0].paint.glow(0.75);

    let mut out = vec![body, sprout, bead];
    // translucent side fins
    for side in [-1.0f32, 1.0] {
        let at = trunk.skin(head_c, side * 92.0, 14.0, 0.1);
        let fin = Obj::new()
            .add(
                Shape::Ellipsoid(v3(0.23, 0.34, 0.085)),
                Xf::I,
                paint(0xff5f57, Finish::Jelly).glow(0.75),
            )
            .place(Xf::new(
                at.p + v3(side * 0.05, 0.05, -0.04),
                M3::ry(side * 18.0).mul(M3::rz(-side * 34.0)),
            ));
        out.push(fin);
    }

    // the candy held in the raised hand
    let hand = v3(0.98, 1.16, 0.55);
    let stick = Obj::new().add(
        Shape::RoundCone(v3(0.0, -0.22, 0.0), 0.034, v3(0.0, 0.4, 0.0), 0.034),
        Xf::new(hand, M3::rz(-27.0)),
        paint(0xfff6e8, Finish::Vinyl),
    );
    let candy_at = hand + M3::rz(-27.0).apply(v3(0.0, 0.66, 0.0));
    let candy =
        props::swirl(0.32, 0xff4f8f, 0xfff0e4).place(Xf::new(candy_at, M3::ypr(-12.0, 0.0, 10.0)));
    out.push(stick);
    out.push(candy);
    out
}

pub fn scene() -> Scene {
    let mut objects: Vec<Obj> = critter()
        .into_iter()
        .map(|o| {
            // turn the whole character a little toward the key light
            let turn = Xf::new(V3::ZERO, M3::ry(-7.0));
            let xf = turn.then(o.xf);
            o.place(xf)
        })
        .collect();

    // companions on the floor, out of the focal plane
    let ground = |o: Obj, x: f32, z: f32, yaw: f32| {
        let o = o.place(Xf::new(V3::ZERO, M3::ry(yaw)));
        let lift = -o.aabb().0.y - 0.012;
        o.place(Xf::new(v3(x, lift, z), M3::ry(yaw)))
    };
    objects.push(ground(
        props::block(0.52, gloss(0xffb52e)),
        -1.55,
        -1.7,
        32.0,
    ));
    objects.push(ground(props::ball(0.34, gloss(0x8f6bff)), 1.5, -2.5, 0.0));
    objects.push(ground(
        props::ring(0.62, gloss(0xff5f9e)),
        2.05,
        -4.2,
        -30.0,
    ));
    let mut marble = props::jelly(0.3, 0x55c2ff);
    marble.parts[0].paint = marble.parts[0].paint.glow(0.55);
    objects.push(ground(marble, -1.25, 0.95, 0.0));
    objects.push(ground(
        props::ball(0.17, gloss(0xfff0d6).with(Pattern::Stripes(9.0), CORAL)),
        1.12,
        1.05,
        0.0,
    ));
    objects.push(ground(props::star(0.62, gloss(0xffd93d)), -2.3, -4.6, 24.0));

    // bokeh: small lamps strung far behind
    let mut rng = Rng(5);
    let colors = [0xffd59a, 0xff9ecb, 0xfff1d0, 0x9fe6ff, 0xffb36b];
    for i in 0..26 {
        let t = i as f32 / 25.0;
        let x = -4.2 + 8.4 * t + rng.range(-0.25, 0.25);
        let y =
            3.25 - 0.9 * (std::f32::consts::PI * (t * 2.0).fract()).sin() + rng.range(-0.12, 0.3);
        let z = rng.range(-8.4, -6.6);
        let mut lamp = props::ball(
            rng.range(0.045, 0.07),
            paint(colors[i % colors.len()], Finish::Lamp).glow(rng.range(5.0, 11.0)),
        )
        .place(Xf::at(v3(x, y, z)));
        lamp.casts_shadow = false;
        objects.push(lamp);
    }

    Scene {
        objects,
        studio: Studio {
            floor: 0xe8aeb2,
            wall: 0x8e74ab,
            floor_rough: 0.06,
            floor_f0: 0.11,
            cove_start: 9.5,
            cove_radius: 3.5,
            sky: 0xf3ecff,
            horizon: 0xe6c3d2,
            ground: 0x9a7278,
            ambient: 0.72,
            strips: 1.4,
            lift: 0.0,
            lights: vec![
                Softbox {
                    around: -40.0,
                    above: 36.0,
                    distance: 9.0,
                    size: (4.2, 4.2),
                    color: 0xffe9d4,
                    power: 5.8,
                },
                Softbox {
                    around: 62.0,
                    above: 14.0,
                    distance: 8.0,
                    size: (1.6, 5.0),
                    color: 0xcfe0ff,
                    power: 1.9,
                },
                Softbox {
                    around: 145.0,
                    above: 30.0,
                    distance: 7.0,
                    size: (2.2, 3.0),
                    color: 0xff8fc0,
                    power: 11.0,
                },
                Softbox {
                    around: -138.0,
                    above: 26.0,
                    distance: 7.0,
                    size: (1.6, 3.0),
                    color: 0x8fd8ff,
                    power: 9.0,
                },
            ],
        },
        lens: Lens {
            target: v3(0.05, 1.33, 0.0),
            around: 3.0,
            above: 7.5,
            distance: 11.0,
            fov_y: 22.0,
            aperture: 0.17,
            focus_on: v3(0.0, 1.55, 0.66),
        },
        exposure: 1.08,
        bloom: 0.06,
    }
}
