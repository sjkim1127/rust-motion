//! Flower cluster: a bouquet of candy toys floating over a soft sweep.

use crate::math::{v3, Rng, Xf, M3, V3};
use crate::props::*;
use crate::scene::{gloss, paint, Finish, Lens, Obj, Pattern, Scene, Softbox, Studio};

struct Item {
    obj: Obj,
    r: f32,
    p: V3,
}

/// Golden-angle seeding followed by overlap relaxation: heroes first, near the
/// middle and in front; no positions are written by hand.
fn bouquet(mut items: Vec<Item>, centre: V3, half: V3, seed: u64) -> Vec<Obj> {
    let mut rng = Rng(seed);
    let n = items.len() as f32;
    for (i, it) in items.iter_mut().enumerate() {
        let t = ((i as f32 + 0.35) / n).sqrt();
        let a = i as f32 * 2.399_963 + 1.1;
        it.p = v3(
            half.x * t * a.cos(),
            half.y * t * a.sin(),
            rng.range(-0.2, 0.2),
        );
    }
    // depth follows importance: the first items end up in front
    let depth: Vec<f32> = (0..items.len())
        .map(|i| half.z * (1.0 - 2.4 * i as f32 / n))
        .collect();
    for _ in 0..400 {
        for i in 0..items.len() {
            for j in i + 1..items.len() {
                let d = items[j].p - items[i].p;
                let dist = d.len().max(1e-3);
                let want = (items[i].r + items[j].r) * 0.93;
                if dist < want {
                    let push = d * ((want - dist) / dist * 0.35);
                    let wi = items[j].r / (items[i].r + items[j].r);
                    let push = v3(push.x, push.y, push.z * 0.4);
                    items[i].p = items[i].p - push * wi;
                    items[j].p = items[j].p + push * (1.0 - wi);
                }
            }
        }
        for (it, zt) in items.iter_mut().zip(&depth) {
            it.p = it.p * 0.996;
            it.p.z += (zt - it.p.z) * 0.08;
            let e = ((it.p.x / half.x).powi(2) + (it.p.y / half.y).powi(2)).sqrt();
            if e > 1.0 {
                it.p.x /= 1.0 + (e - 1.0) * 0.2;
                it.p.y /= 1.0 + (e - 1.0) * 0.2;
            }
        }
    }
    items
        .into_iter()
        .enumerate()
        .map(|(i, it)| {
            // turn toward the camera with a toy-like tilt, leaning outward
            let lean = if i < 3 { 0.4 } else { 1.0 };
            let yaw = it.p.x * 11.0 + rng.range(-20.0, 20.0) * lean;
            let pitch = -it.p.y * 8.0 + rng.range(-16.0, 16.0) * lean;
            let roll = rng.range(-28.0, 28.0) * lean;
            it.obj
                .place(Xf::new(centre + it.p, M3::ypr(yaw, pitch, roll)))
        })
        .collect()
}

pub fn scene() -> Scene {
    let tangerine = 0xff7416;
    let marigold = 0xffb30f;
    let lemon = 0xffdc33;
    let pink = 0xff3d8f;
    let blush = 0xff9fc0;
    let cherry = 0xe4142f;
    let cobalt = 0x1f4fe0;
    let sky = 0x46b4ff;
    let lilac = 0xa982ff;
    let mint = 0x4fdcae;
    let leaf = 0x35b53f;
    let cream = 0xfff0da;

    let it = |obj: Obj, r: f32| Item {
        obj,
        r,
        p: V3::ZERO,
    };
    let items = vec![
        // heroes
        it(
            flower(1.02, 5, gloss(marigold), gloss(tangerine), true),
            1.0,
        ),
        it(rosette(0.95, gloss(cobalt), gloss(sky), gloss(lemon)), 0.95),
        it(flower(0.9, 6, gloss(pink), gloss(lemon), false), 0.9),
        it(daisy(0.84, 12, gloss(leaf), gloss(marigold)), 0.8),
        it(block(0.6, gloss(mint).with(Pattern::Dots(2.3), cream)), 0.6),
        it(flower(0.78, 4, gloss(lilac), gloss(cream), false), 0.74),
        it(flower(0.8, 5, gloss(tangerine), gloss(pink), true), 0.76),
        it(
            block(0.52, gloss(cobalt).with(Pattern::Stripes(3.4), sky)),
            0.54,
        ),
        // companions
        it(block(0.56, gloss(cherry)), 0.58),
        it(jelly(0.46, 0xff4d86), 0.46),
        it(heart(0.55, gloss(pink)), 0.55),
        it(star(0.6, gloss(lemon)), 0.55),
        it(ring(0.55, gloss(mint)), 0.55),
        it(daisy(0.68, 14, gloss(sky), gloss(cream)), 0.64),
        it(swirl(0.56, pink, cream), 0.54),
        it(spring(0.55, paint(0x9fd4ff, Finish::Chrome)), 0.52),
        it(block(0.5, gloss(marigold)), 0.5),
        it(ball(0.4, paint(0xf4eefc, Finish::Pearl)), 0.4),
        it(
            ring(0.48, gloss(cream).with(Pattern::Segments(10.0), cherry)),
            0.48,
        ),
        it(pill(0.62, gloss(cobalt), gloss(cream)), 0.45),
        it(
            rosette(0.58, gloss(blush), gloss(cream), gloss(tangerine)),
            0.56,
        ),
        it(jelly_block(0.46, 0x62d96b), 0.45),
        it(heart(0.4, gloss(cherry)), 0.4),
        it(ball(0.3, gloss(tangerine)), 0.3),
        it(spring(0.46, gloss(pink)), 0.42),
        it(ball(0.26, paint(0xffc9d6, Finish::Chrome)), 0.26),
        it(
            ball(0.3, gloss(lilac).with(Pattern::Stripes(7.0), cream)),
            0.3,
        ),
        it(pill(0.5, gloss(lemon), gloss(pink)), 0.36),
        it(jelly(0.3, 0x4aa8ff), 0.3),
        it(ball(0.22, gloss(leaf)), 0.22),
        it(ball(0.2, gloss(cherry)), 0.2),
        it(star(0.36, gloss(sky)), 0.34),
        it(ball(0.18, gloss(cobalt)), 0.18),
        it(ball(0.16, gloss(marigold)), 0.16),
    ];
    let mut objects = bouquet(items, v3(0.0, 2.7, 0.0), v3(2.25, 2.65, 0.9), 7);

    // a few pieces that broke loose, for depth
    let loose = [
        (ball(0.14, gloss(pink)), v3(-1.75, 0.14, 2.3)),
        (ball(0.2, gloss(sky)), v3(1.55, 0.2, 1.5)),
        (heart(0.3, gloss(lilac)), v3(1.85, 5.35, -0.8)),
        (ball(0.13, gloss(lemon)), v3(-1.9, 4.9, 1.6)),
        (ring(0.3, gloss(tangerine)), v3(-2.2, 0.62, -1.2)),
    ];
    for (i, (obj, p)) in loose.into_iter().enumerate() {
        let k = i as f32;
        objects.push(obj.place(Xf::new(p, M3::ypr(25.0 * k - 40.0, -20.0, 30.0 * k))));
    }

    Scene {
        objects,
        studio: Studio {
            floor: 0xfbe9e4,
            wall: 0xf8e4ec,
            floor_rough: 0.16,
            floor_f0: 0.045,
            cove_start: 9.0,
            cove_radius: 4.0,
            sky: 0xfff6f0,
            horizon: 0xf7e3e0,
            ground: 0xc9a8a4,
            ambient: 0.68,
            strips: 1.8,
            lift: 0.22,
            lights: vec![
                Softbox {
                    around: -36.0,
                    above: 54.0,
                    distance: 12.0,
                    size: (6.0, 6.0),
                    color: 0xfff2e4,
                    power: 5.0,
                },
                Softbox {
                    around: 68.0,
                    above: 12.0,
                    distance: 11.0,
                    size: (2.6, 7.0),
                    color: 0xe4ecff,
                    power: 1.5,
                },
                Softbox {
                    around: 155.0,
                    above: 42.0,
                    distance: 9.0,
                    size: (6.0, 2.5),
                    color: 0xffd9ec,
                    power: 2.6,
                },
            ],
        },
        lens: Lens {
            target: v3(0.0, 2.55, 0.0),
            around: 0.0,
            above: 7.0,
            distance: 16.5,
            fov_y: 23.5,
            aperture: 0.13,
            focus_on: v3(0.0, 2.7, 1.0),
        },
        exposure: 1.12,
        bloom: 0.025,
    }
}
