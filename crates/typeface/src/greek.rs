//! Greek letters.

use crate::latin;
use crate::pen::{Path, Pen, ASC, CAP, DESC, OVER, X};

/// Characters drawn by [`draw`], besides the accented letters.
pub(crate) const CHARACTERS: &str = concat!(
    "ΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟΠΡΣΤΥΦΧΨΩ",
    "αβγδεζηθικλμνξοπρςστυφχψω\u{37E}\u{387}",
);

/// Draw one of [`CHARACTERS`] and return its advance width.
pub(crate) fn draw(character: char, p: &mut Pen) -> u16 {
    let latin = match character {
        'Α' => 'A',
        'Β' => 'B',
        'Ε' => 'E',
        'Ζ' => 'Z',
        'Η' => 'H',
        'Ι' => 'I',
        'Κ' => 'K',
        'Μ' => 'M',
        'Ν' => 'N',
        'Ο' => 'O',
        'Ρ' => 'P',
        'Τ' => 'T',
        'Υ' => 'Y',
        'Χ' => 'X',
        'κ' => 'ĸ',
        'μ' => 'µ',
        'ν' => 'v',
        'ο' => 'o',
        '\u{37E}' => ';',
        '\u{387}' => '·',
        _ => return p.fitted(share(character), |p| greek(character, p)),
    };
    latin::draw(latin, p)
}

/// How much of the extra thickness of a heavy pen a character has room for.
fn share(character: char) -> f64 {
    match character {
        'Φ' | 'Ψ' | 'Ξ' | 'φ' | 'ψ' | 'ω' | 'ξ' | 'ε' => 0.72,
        'Θ' | 'Σ' | 'Δ' | 'α' | 'β' | 'δ' | 'ζ' | 'θ' | 'π' => 0.88,
        _ => 1.0,
    }
}

fn greek(character: char, p: &mut Pen) -> u16 {
    let (s, b) = (p.stem / 2.0, p.bar / 2.0);
    let (over, under) = (X + OVER, -OVER);
    match character {
        'Γ' => {
            p.stems([97.0], 0.0, CAP);
            p.bars(97.0, 476.0, [CAP - p.bar]);
            499
        }
        'Δ' | 'Λ' => {
            let (x0, x1) = if character == 'Δ' {
                (52.0, 587.0)
            } else {
                (43.0, 566.0)
            };
            let middle = (x0 + x1) / 2.0;
            p.slants([
                ((x0, 0.0), (middle - 15.0, CAP)),
                ((x1, 0.0), (middle + 15.0, CAP)),
            ]);
            if character == 'Δ' {
                p.bars(x0, x1, [0.0]);
                639
            } else {
                609
            }
        }
        'Θ' => {
            p.ring(61.0, -OVER, 720.0, CAP + OVER);
            p.bars(230.0, 551.0, [CAP / 2.0 - b]);
            781
        }
        'Ξ' => {
            p.bars(60.0, 564.0, [0.0, CAP - p.bar]);
            p.bars(120.0, 504.0, [CAP / 2.0 - b + 8.0]);
            624
        }
        'Π' => {
            p.stems([97.0, 633.0 - p.stem], 0.0, CAP);
            p.bars(97.0, 633.0, [CAP - p.bar]);
            731
        }
        'Σ' => {
            p.bars(45.0, 520.0, [CAP - p.bar]);
            p.bars(38.0, 533.0, [0.0]);
            p.line(&[(85.0, CAP - b), (335.0, 370.0), (80.0, b)]);
            572
        }
        'Φ' => {
            p.stems([421.5 - s], 0.0, CAP);
            p.ring(51.0, 85.0, 792.0, 630.0);
            843
        }
        'Ψ' => {
            p.stems([410.0 - s], 0.0, CAP);
            p.stroke(&psi(p, 90.0, 730.0, CAP, 380.0, 200.0 + b));
            821
        }
        'Ω' => {
            p.stroke(
                &Path::from(275.0, b)
                    .curve((160.0, 130.0), (70.0 + s, 260.0), (70.0 + s, 420.0))
                    .round_to_horizontal(358.5, CAP + OVER - b)
                    .round_to_vertical(647.0 - s, 420.0)
                    .curve((647.0 - s, 260.0), (557.0, 130.0), (442.0, b)),
            );
            p.bars(40.0, 290.0, [0.0]);
            p.bars(427.0, 677.0, [0.0]);
            717
        }
        'α' => {
            p.ring(55.0, under, 520.0, over);
            p.stroke(
                &Path::from(525.0, X)
                    .line(490.0, 330.0)
                    .curve((465.0, 180.0), (470.0, b - OVER), (560.0, b - OVER))
                    .line(600.0, b - OVER),
            );
            623
        }
        'β' => {
            p.stroke(
                &Path::from(85.0 + s, DESC)
                    .line(85.0 + s, 550.0)
                    .round_to_horizontal(305.0, 765.0 - b)
                    .round_to_vertical(510.0 - s, 590.0)
                    .round_to_horizontal(300.0, 430.0)
                    .line(230.0, 430.0),
            );
            p.stroke(
                &Path::from(230.0, 430.0)
                    .line(310.0, 430.0)
                    .round_to_vertical(558.0 - s, 215.0)
                    .round_to_horizontal(310.0, b - OVER)
                    .round_to_vertical(85.0 + s, 180.0),
            );
            613
        }
        'γ' => {
            p.slants([((43.0, X), (243.0, 0.0)), ((443.0, X), (243.0, 0.0))]);
            p.stems([243.0 - s], -210.0, 90.0);
            516
        }
        'δ' => {
            p.ring(45.0, under, 534.0, 470.0);
            p.stroke(
                &Path::from(500.0, 765.0 - b)
                    .line(300.0, 765.0 - b)
                    .curve((120.0, 765.0 - b), (120.0, 600.0), (250.0, 530.0))
                    .curve((380.0, 460.0), (534.0 - s, 400.0), (534.0 - s, 230.0)),
            );
            588
        }
        'ε' => {
            let middle = 282.0;
            p.stroke(
                &p.arc([68.0, middle - b, 440.0, over], 0.5, 2.0)
                    .round_to_horizontal(260.0, middle)
                    .line(360.0, middle),
            );
            p.stroke(
                &Path::from(360.0, middle)
                    .line(260.0, middle)
                    .round_to_vertical(45.0 + s, (middle - OVER + b) / 2.0)
                    .arc(
                        (250.0, (middle - OVER + b) / 2.0),
                        (205.0 - s, (middle + OVER - b) / 2.0),
                        2.0,
                        3.55,
                    ),
            );
            470
        }
        'ζ' => {
            p.bars(80.0, 430.0, [ASC - p.bar]);
            p.stroke(
                &Path::from(400.0, ASC - b)
                    .curve((230.0, 600.0), (55.0 + s, 420.0), (55.0 + s, 210.0))
                    .curve((55.0 + s, 80.0), (160.0, b), (260.0, b))
                    .curve((420.0, b), (450.0, -60.0), (350.0, -190.0)),
            );
            460
        }
        'η' => {
            p.stems([85.0], 0.0, X);
            latin::arch(p, 85.0, 527.0, DESC);
            608
        }
        'θ' => {
            p.ring(55.0, under, 540.0, 765.0);
            p.bars(55.0 + s, 540.0 - s, [377.0 - b]);
            594
        }
        'ι' => {
            p.stroke(
                &Path::from(82.0 + s, X)
                    .line(82.0 + s, 150.0)
                    .round_to_horizontal(235.0, b - OVER)
                    .line(308.0, b - OVER),
            );
            332
        }
        'λ' => {
            p.stroke(
                &Path::from(45.0, 765.0 - b)
                    .line(80.0, 765.0 - b)
                    .curve((160.0, 765.0 - b), (190.0, 680.0), (220.0, 590.0))
                    .line(380.0, 110.0)
                    .curve((400.0, 50.0), (420.0, b - OVER), (470.0, b - OVER))
                    .line(515.0, b - OVER),
            );
            p.slants([((43.0, 0.0), (247.0, 470.0))]);
            519
        }
        'ξ' => {
            p.stroke(
                &Path::from(410.0, ASC - b)
                    .line(265.0, ASC - b)
                    .round_to_vertical(85.0 + s, 590.0)
                    .round_to_horizontal(270.0, 425.0)
                    .line(400.0, 425.0),
            );
            p.stroke(
                &Path::from(400.0, 425.0)
                    .line(290.0, 425.0)
                    .round_to_vertical(55.0 + s, 215.0)
                    .curve((55.0 + s, 80.0), (170.0, b), (280.0, b))
                    .curve((430.0, b), (455.0, -60.0), (355.0, -190.0)),
            );
            490
        }
        'π' => {
            p.bars(16.0, 631.0, [X - p.bar]);
            p.stems([130.0, 440.0], 0.0, X);
            653
        }
        'ρ' => {
            p.ring(70.0, under, 545.0, over);
            p.stems([70.0], DESC, X / 2.0);
            600
        }
        'ς' => {
            p.stroke(
                &p.arc([55.0, 50.0, 500.0, over], 0.55, 2.0)
                    .curve((55.0 + s, 100.0), (150.0, b), (270.0, b))
                    .curve((430.0, b), (455.0, -60.0), (355.0, -190.0)),
            );
            487
        }
        'σ' => {
            p.ring(55.0, under, 535.0, X);
            p.bars(295.0, 582.0, [X - p.bar]);
            614
        }
        'τ' => {
            p.bars(16.0, 458.0, [X - p.bar]);
            p.stroke(
                &Path::from(200.0, X - b)
                    .line(200.0, 160.0)
                    .round_to_horizontal(330.0, b - OVER)
                    .line(400.0, b - OVER),
            );
            490
        }
        'υ' => {
            p.stroke(&upsilon(p, 79.0, 529.0));
            598
        }
        'φ' => {
            p.stems([362.5 - s], DESC, ASC);
            p.ring(55.0, under, 671.0, over);
            725
        }
        'χ' => {
            p.slants([((70.0, X), (525.0, DESC)), ((525.0, X), (70.0, DESC))]);
            594
        }
        'ψ' => {
            p.stems([379.5 - s], DESC, ASC);
            p.stroke(&upsilon(p, 79.0, 680.0));
            749
        }
        // ω
        _ => {
            let middle = 400.0;
            for side in [-1.0, 1.0] {
                p.stroke(
                    &Path::from(middle + side * 210.0, X)
                        .curve(
                            (middle + side * 270.0, 440.0),
                            (middle + side * (335.0 - s), 350.0),
                            (middle + side * (335.0 - s), 220.0),
                        )
                        .round_to_horizontal(middle + side * 155.0, b - OVER)
                        .round_to_vertical(middle, 190.0)
                        .line(middle, 380.0),
                );
            }
            799
        }
    }
}

fn psi(p: &Pen, x0: f64, x1: f64, top: f64, turn: f64, bottom: f64) -> Path {
    let s = p.stem / 2.0;
    Path::from(x0 + s, top)
        .line(x0 + s, turn + 60.0)
        .round_to_horizontal((x0 + x1) / 2.0, bottom)
        .round_to_vertical(x1 - s, turn + 60.0)
        .line(x1 - s, top)
}

/// υ: a cup whose right side curves in at the top.
fn upsilon(p: &Pen, x0: f64, x1: f64) -> Path {
    let (s, b) = (p.stem / 2.0, p.bar / 2.0);
    Path::from(x0 + s, X)
        .line(x0 + s, 215.0)
        .round_to_horizontal((x0 + x1) / 2.0, b - OVER)
        .round_to_vertical(x1 - s, 260.0)
        .curve((x1 - s, 370.0), (x1 - s - 20.0, 460.0), (x1 - s - 50.0, X))
}
