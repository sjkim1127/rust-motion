//! Cyrillic letters. Most small letters are capitals drawn at the height of small letters.

use crate::latin::{self, bowl};
use crate::outline::Vec2;
use crate::pen::{Path, Pen, ASC, CAP, DESC, OVER, X};

/// Characters drawn by [`draw`], besides the accented letters.
pub(crate) const CHARACTERS: &str = concat!(
    "АБВГДЕЖЗИКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯЂЄЅІЈЉЊЋЏҐ",
    "абвгдежзиклмнопрстуфхцчшщъыьэюяђєѕіјљњћџґ",
);

/// Draw one of [`CHARACTERS`] and return its advance width.
pub(crate) fn draw(character: char, p: &mut Pen) -> u16 {
    let latin = match character {
        'А' => 'A',
        'В' => 'B',
        'Е' => 'E',
        'М' => 'M',
        'Н' => 'H',
        'О' => 'O',
        'Р' => 'P',
        'С' => 'C',
        'Т' => 'T',
        'Х' => 'X',
        'Ѕ' => 'S',
        'І' => 'I',
        'Ј' => 'J',
        'К' => 'K',
        'а' => 'a',
        'е' => 'e',
        'о' => 'o',
        'р' => 'p',
        'с' => 'c',
        'у' => 'y',
        'х' => 'x',
        'ѕ' => 's',
        'і' => 'i',
        'ј' => 'j',
        _ => return p.fitted(share(character), |p| cyrillic(character, p)),
    };
    latin::draw(latin, p)
}

/// How much of the extra thickness of a heavy pen a character has room for.
fn share(character: char) -> f64 {
    match character {
        'Ж' | 'ж' | 'Ш' | 'ш' | 'Щ' | 'щ' | 'Ю' | 'ю' | 'Ф' | 'ф' | 'м' | 'Љ' | 'љ' | 'Њ' | 'њ' => {
            0.72
        }
        'Д' | 'д' | 'Ы' | 'ы' | 'З' | 'з' | 'И' | 'и' | 'в' | 'к' | 'Я' | 'я' | 'Є' | 'є' | 'Э'
        | 'э' => 0.88,
        _ => 1.0,
    }
}

fn cyrillic(character: char, p: &mut Pen) -> u16 {
    let (s, b) = (p.stem / 2.0, p.bar / 2.0);
    // The left edge and height of a capital or small letter, and how to pick a value for each.
    let small = character.is_lowercase();
    let pick = |capital: f64, lower: f64| if small { lower } else { capital };
    let (left, top) = (pick(97.0, 85.0), pick(CAP, X));
    let half = top * 0.56;
    let advance = match character {
        'Б' => {
            p.stems([left], 0.0, top);
            p.bars(left, 520.0, [top - p.bar]);
            p.stroke(&bowl(p, left, 564.0, 0.0, 420.0));
            (615.0, 0.0)
        }
        'б' => {
            p.ring(57.0, -OVER, 545.0, 500.0);
            p.stroke(
                &Path::from(57.0 + s, 245.0)
                    .line(57.0 + s, 330.0)
                    .curve((57.0 + s, 560.0), (190.0, 660.0), (330.0, 680.0))
                    .curve((420.0, 693.0), (470.0, 700.0), (500.0, 735.0)),
            );
            (0.0, 599.0)
        }
        'в' => {
            p.stems([left], 0.0, top);
            p.stroke(&bowl(p, left, 505.0, 275.0 - b, top));
            p.stroke(&bowl(p, left, 533.0, 0.0, 275.0 + b));
            (0.0, 576.0)
        }
        'Г' | 'г' => {
            p.stems([left], 0.0, top);
            p.bars(left, pick(500.0, 412.0), [top - p.bar]);
            (524.0, 433.0)
        }
        'Ґ' | 'ґ' => {
            let right = pick(509.0, 414.0);
            p.stems([left], 0.0, top);
            p.bars(left, right, [top - p.bar]);
            p.stems([right - p.stem], top - p.bar, top + 130.0);
            (532.0, 436.0)
        }
        'Д' | 'д' => {
            let (x0, x1) = (pick(6.0, 19.0), pick(669.0, 561.0));
            let (leg, right) = (pick(195.0, 160.0), x1 - pick(90.0, 72.0));
            let feet = pick(-160.0, -130.0);
            p.bars(x0, x1, [0.0]);
            p.stems([x0, x1 - p.stem], feet, p.bar);
            p.bars(leg, right, [top - p.bar]);
            p.stems([right - p.stem], 0.0, top);
            lean(p, (x0 + 92.0, b), leg + s, top);
            (691.0, 581.0)
        }
        'Ж' | 'ж' => {
            let (x0, x1) = (1.0, pick(852.0, 747.0));
            let middle = (x0 + x1) / 2.0;
            p.stems([middle - s], 0.0, top);
            let reach = (x1 - x0) / 2.0 - 52.0;
            let heights = [top * 0.36, top * 0.55, top];
            for side in [-1.0, 1.0] {
                let (arm, leg) = (middle + side * (reach - 12.0), middle + side * reach);
                latin::k_arms(p, [middle, arm, leg], heights);
            }
            (854.0, 750.0)
        }
        'З' | 'з' => {
            let (x0, x1) = (pick(38.0, 33.0), pick(534.0, 445.0));
            let (upper, lower) = (x1 - pick(28.0, 24.0) - s, x1 - s);
            let middle = top * 0.525;
            let centre = x0 + (x1 - x0) * 0.44;
            let start = x0 + (x1 - x0) * 0.3;
            let high = (middle + top + OVER - b) / 2.0;
            let low = (middle - OVER + b) / 2.0;
            p.stroke(
                &Path::default()
                    .arc(
                        (centre, high),
                        (upper - centre, top + OVER - b - high),
                        1.6,
                        0.0,
                    )
                    .round_to_horizontal(centre, middle)
                    .line(start, middle),
            );
            p.stroke(
                &Path::from(start, middle)
                    .line(centre, middle)
                    .round_to_vertical(lower, low)
                    .arc((centre, low), (lower - centre, middle - low), 0.0, -1.62),
            );
            (588.0, 490.0)
        }
        'И' | 'и' => {
            let right = pick(672.0, 557.0);
            p.stems([left, right - p.stem], 0.0, top);
            let inset = 48.0;
            p.slants([((left + inset, 0.0), (right - inset, top))]);
            (768.0, 643.0)
        }
        'к' => {
            p.stems([left], 0.0, top);
            latin::k_arms(p, [left + s, 451.0, 467.0], [180.0, 305.0, top]);
            (0.0, 529.0)
        }
        'Л' | 'л' => {
            let (leg, right) = (pick(190.0, 155.0), pick(611.0, 493.0));
            l_shape(p, 5.0, leg, right, top);
            (708.0, 578.0)
        }
        'м' => {
            let right = 660.0;
            p.stems([left, right - p.stem], 0.0, top);
            let middle = (left + right) / 2.0;
            p.slants([
                ((left + 48.0, top), (middle - 12.0, 40.0)),
                ((right - 48.0, top), (middle + 12.0, 40.0)),
            ]);
            (0.0, 746.0)
        }
        'н' => {
            p.stems([left, 552.0 - p.stem], 0.0, top);
            p.bars(left, 552.0, [top / 2.0 - b + 5.0]);
            (0.0, 637.0)
        }
        'П' | 'п' => {
            let right = pick(633.0, 538.0);
            p.stems([left, right - p.stem], 0.0, top);
            p.bars(left, right, [top - p.bar]);
            (731.0, 624.0)
        }
        'т' => {
            p.stems([237.5 - s], 0.0, top);
            p.bars(20.0, 455.0, [top - p.bar]);
            (0.0, 476.0)
        }
        'У' => {
            p.slants([((575.0, CAP), (250.0, 0.0)), ((62.0, CAP), (346.0, 210.0))]);
            (624.0, 0.0)
        }
        'Ф' => {
            p.stems([401.5 - s], -20.0, CAP + 20.0);
            p.ring(51.0, 85.0, 752.0, 640.0);
            (804.0, 0.0)
        }
        'ф' => {
            p.stems([362.5 - s], DESC, ASC);
            p.ring(54.0, -OVER, 670.0, X + OVER);
            (0.0, 725.0)
        }
        'Ц' | 'ц' => {
            let right = pick(633.0, 534.0);
            p.stems([left, right - p.stem], 0.0, top);
            let end = pick(720.0, 614.0);
            p.bars(left, end, [0.0]);
            p.stems([end - p.stem], pick(-160.0, -130.0), p.bar);
            (741.0, 632.0)
        }
        'Ч' | 'ч' => {
            let (x0, x1) = (pick(80.0, 74.0), pick(601.0, 528.0));
            p.stems([x1 - p.stem], 0.0, top);
            let y = top * 0.37;
            p.stroke(
                &Path::from(x0 + s, top)
                    .line(x0 + s, y + half * 0.45)
                    .round_to_horizontal(x0 + (x1 - x0) * 0.5, y + b)
                    .line(x1 - s, y + b),
            );
            (698.0, 613.0)
        }
        'Ш' | 'ш' | 'Щ' | 'щ' => {
            let right = pick(939.0, 812.0);
            let middle = (left + right) / 2.0;
            p.stems([left, middle - s, right - p.stem], 0.0, top);
            if matches!(character, 'Ш' | 'ш') {
                p.bars(left, right, [0.0]);
                (1037.0, 898.0)
            } else {
                let end = pick(1011.0, 889.0);
                p.bars(left, end, [0.0]);
                p.stems([end - p.stem], pick(-160.0, -130.0), p.bar);
                (1041.0, 906.0)
            }
        }
        'Ь' | 'ь' => {
            p.stems([left], 0.0, top);
            p.stroke(&bowl(p, left, pick(591.0, 541.0), 0.0, half));
            (642.0, 594.0)
        }
        'Ъ' | 'ъ' => {
            let (stem, right) = (pick(155.0, 150.0), pick(641.0, 642.0));
            p.stems([stem], 0.0, top);
            p.bars(pick(8.0, 18.0), stem + p.stem, [top - p.bar]);
            p.stroke(&bowl(p, stem, right, 0.0, half));
            (692.0, 696.0)
        }
        'Ы' | 'ы' => {
            p.stems([left, pick(761.0, 693.0) - p.stem], 0.0, top);
            p.stroke(&bowl(p, left, pick(560.0, 510.0), 0.0, half));
            (858.0, 778.0)
        }
        'Є' | 'є' => {
            open_e(p, [pick(61.0, 55.0), pick(692.0, 520.0)], top);
            (643.0, 495.0)
        }
        'Э' | 'э' => {
            let advance = pick(633.0, 494.0);
            p.mirrored(advance / 2.0, |p| {
                open_e(p, [pick(62.0, 55.0), pick(690.0, 520.0)], top);
            });
            (633.0, 494.0)
        }
        'Ю' | 'ю' => {
            p.stems([left], 0.0, top);
            let ring = pick(355.0, 300.0);
            p.ring(ring, -OVER, pick(990.0, 781.0), top + OVER);
            p.bars(left, ring + s, [top / 2.0 - b]);
            (1052.0, 836.0)
        }
        'Я' | 'я' => {
            let right = pick(542.0, 474.0);
            p.stems([right - p.stem], 0.0, top);
            let bottom = top * 0.42;
            p.mirrored(right / 2.0, |p| {
                p.stroke(&bowl(p, 0.0, right - pick(60.0, 48.0), bottom, top));
            });
            let foot = pick(70.0, 62.0);
            p.slants([((foot, 0.0), (pick(275.0, 235.0), bottom + b))]);
            (639.0, 559.0)
        }
        'Ђ' | 'Ћ' => {
            p.stems([190.0], 0.0, CAP);
            p.bars(10.0, 520.0, [CAP - p.bar]);
            let right = 666.0 - s;
            let shoulder = Path::from(190.0 + s, 280.0)
                .round_to_horizontal(440.0, 450.0)
                .round_to_vertical(right, 260.0);
            p.stroke(&if character == 'Ћ' {
                shoulder.line(right, 0.0)
            } else {
                shoulder
                    .line(right, 170.0)
                    .round_to_horizontal(520.0, b - OVER)
                    .line(460.0, b - OVER)
            });
            (741.0, 0.0)
        }
        'ђ' | 'ћ' => {
            latin::draw('ħ', p);
            if character == 'ђ' {
                p.stroke(
                    &Path::from(537.0 - s, 20.0)
                        .line(537.0 - s, -70.0)
                        .round_to_horizontal(400.0, DESC + b)
                        .line(340.0, DESC + b),
                );
            }
            (0.0, 618.0)
        }
        'Љ' | 'љ' => {
            let (leg, stem) = (pick(175.0, 145.0), pick(440.0, 385.0));
            l_shape(p, 5.0, leg, stem + p.stem, top);
            p.stroke(&bowl(p, stem, pick(898.0, 789.0), 0.0, half));
            (936.0, 842.0)
        }
        'Њ' | 'њ' => {
            let stem = pick(462.0, 428.0);
            p.stems([left, stem], 0.0, top);
            p.bars(left, stem, [half - p.bar]);
            p.stroke(&bowl(p, stem, pick(920.0, 832.0), 0.0, half));
            (958.0, 886.0)
        }
        // Џ and џ
        _ => {
            let right = pick(633.0, 540.0);
            p.stems([left, right - p.stem], 0.0, top);
            p.bars(left, right, [0.0]);
            let middle = (left + right) / 2.0;
            p.stems([middle - s], pick(-160.0, -130.0), p.bar);
            (731.0, 626.0)
        }
    };
    pick(advance.0, advance.1) as u16
}

/// The left leg of Д, from its middle at the bottom to its middle at the top.
fn lean(p: &mut Pen, foot: Vec2, x: f64, top: f64) {
    p.slants([(foot, (x, top))]);
}

/// Л: a left leg that curves out at the bottom, a bar and a right stem.
fn l_shape(p: &mut Pen, x0: f64, leg: f64, right: f64, top: f64) {
    let (s, b) = (p.stem / 2.0, p.bar / 2.0);
    p.stems([right - p.stem], 0.0, top);
    p.bars(leg - s, right, [top - p.bar]);
    p.stroke(
        &Path::from(leg, top)
            .line(leg - 8.0, top * 0.45)
            .curve(
                (leg - 14.0, top * 0.15),
                (leg - 50.0, b - OVER),
                (x0 + 20.0, b - OVER),
            )
            .line(x0, b - OVER),
    );
}

fn open_e(p: &mut Pen, [x0, x1]: [f64; 2], top: f64) {
    p.stroke(&p.arc([x0, -OVER, x1, top + OVER], 0.52, 3.48));
    let end = x0 + (x1 - x0) * 0.72;
    p.bars(x0 + p.stem / 2.0, end, [top / 2.0 - p.bar / 2.0]);
}
