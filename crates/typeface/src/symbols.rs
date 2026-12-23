//! Arrows, check marks and simple shapes that text fonts often lack.

use crate::outline::{Outline, Vec2};
use crate::Glyph;

/// In code point order.
const CHARACTERS: [char; 23] = [
    '←', '↑', '→', '↓', '■', '□', '▲', '△', '▶', '▼', '▽', '◀', '◆', '◇', '○', '●', '☆', '♪', '✓',
    '✔', '✕', '✗', '✘',
];

pub(crate) fn covers(character: char) -> bool {
    CHARACTERS.contains(&character)
}

pub(crate) fn glyphs(
    stem: f64,
    bar: f64,
    wanted: &dyn Fn(char) -> bool,
) -> impl Iterator<Item = Glyph> + '_ {
    let space = Glyph {
        character: ' ',
        advance: 260,
        outline: Outline::default(),
    };
    let characters = CHARACTERS
        .into_iter()
        .filter(|&character| wanted(character));
    let symbols = characters.map(move |character| Glyph {
        character,
        advance: ADVANCE as u16,
        outline: draw(character, stem, bar),
    });
    let space = wanted(space.character).then_some(space);
    space.into_iter().chain(symbols)
}

const ADVANCE: f64 = 860.0;
/// Symbols are centred on the middle of the capital letters.
const CENTRE: Vec2 = (ADVANCE / 2.0, 350.0);

fn draw(character: char, stem: f64, bar: f64) -> Outline {
    let mut out = Outline::default();
    let at = |x: f64, y: f64| (CENTRE.0 + x, CENTRE.1 + y);
    let heavy = stem * 1.6;
    match character {
        '←' | '↑' | '→' | '↓' => {
            let turn = |x: f64, y: f64| match character {
                '→' => at(x, y),
                '←' => at(-x, y),
                '↑' => at(y, x),
                _ => at(y, -x),
            };
            // The shaft stops inside the head, so its flat end does not show.
            out.polyline(&[turn(-340.0, 0.0), turn(300.0, 0.0)], bar, bar);
            let head = [turn(80.0, 240.0), turn(310.0, 0.0), turn(80.0, -240.0)];
            out.polyline(&head, bar, bar);
        }
        '■' | '□' | '◆' | '◇' | '▲' | '△' | '▼' | '▽' | '▶' | '◀' => {
            let corners: Vec<Vec2> = match character {
                '■' | '□' => vec![(-1.0, -1.0), (-1.0, 1.0), (1.0, 1.0), (1.0, -1.0)],
                '◆' | '◇' => vec![(-1.2, 0.0), (0.0, 1.2), (1.2, 0.0), (0.0, -1.2)],
                '▲' | '△' => vec![(-1.1, -0.85), (0.0, 1.05), (1.1, -0.85)],
                '▼' | '▽' => vec![(-1.1, 0.85), (0.0, -1.05), (1.1, 0.85)],
                '▶' => vec![(-0.85, -1.1), (1.05, 0.0), (-0.85, 1.1)],
                _ => vec![(0.85, -1.1), (-1.05, 0.0), (0.85, 1.1)],
            };
            let size = 280.0;
            let place = |scale: f64| -> Vec<Vec2> {
                corners
                    .iter()
                    .map(|&(x, y)| at(x * scale, y * scale))
                    .collect()
            };
            out.polygon(&place(size), true);
            // Scaling a corner shape about its centre moves each side by this factor of the
            // distance between the centre and that side.
            let side_distance = match character {
                '□' => 1.0,
                '◇' => 1.2 * std::f64::consts::FRAC_1_SQRT_2,
                '△' | '▽' => 0.695,
                _ => return out,
            };
            out.polygon(&place(size - bar / side_distance), false);
        }
        '○' | '●' => {
            let ((x0, y0), (x1, y1)) = (at(-300.0, -300.0), at(300.0, 300.0));
            if character == '○' {
                out.ring(x0, y0, x1, y1, bar, bar);
            } else {
                out.ellipse(x0, y0, x1, y1, true);
            }
        }
        '☆' => {
            // Unit five-pointed star: sin and cos of 18° and 54° as literals.
            const TIPS: [Vec2; 5] = [
                (0.0, 1.0),
                (0.951_056_516, 0.309_016_994),
                (0.587_785_252, -0.809_016_994),
                (-0.587_785_252, -0.809_016_994),
                (-0.951_056_516, 0.309_016_994),
            ];
            const NOTCH: f64 = 0.45;
            let star = |radius: f64| -> Vec<Vec2> {
                (0..5)
                    .flat_map(|i| {
                        let (tip, opposite) = (TIPS[i], TIPS[(i + 3) % 5]);
                        [
                            at(tip.0 * radius, tip.1 * radius - 20.0),
                            at(
                                -opposite.0 * radius * NOTCH,
                                -opposite.1 * radius * NOTCH - 20.0,
                            ),
                        ]
                    })
                    .collect()
            };
            out.polygon(&star(390.0), true);
            out.polygon(&star(390.0 - bar * 2.4), false);
        }
        '♪' => {
            let ((x0, y0), (x1, y1)) = (at(-230.0, -340.0), at(50.0, -120.0));
            out.ellipse(x0, y0, x1, y1, true);
            let ((sx0, sy0), (sx1, sy1)) = (at(50.0 - stem, -230.0), at(50.0, 400.0));
            out.rect(sx0, sy0, sx1, sy1);
            let flag = [
                at(10.0, 360.0),
                at(40.0, 210.0),
                at(230.0, 190.0),
                at(200.0, -20.0),
            ];
            out.curve(&flag, stem, bar * 1.3);
        }
        '✓' | '✔' => {
            let width = if character == '✔' { heavy } else { stem };
            out.polyline(
                &[at(-290.0, 10.0), at(-90.0, -220.0), at(300.0, 300.0)],
                width,
                width,
            );
        }
        _ => {
            let width = if character == '✘' { heavy } else { stem };
            out.polyline(&[at(-250.0, -270.0), at(250.0, 270.0)], width, width);
            out.polyline(&[at(-250.0, 270.0), at(250.0, -270.0)], width, width);
        }
    }
    out
}
