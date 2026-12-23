//! Latin letters, digits and punctuation.
//!
//! Advance widths are those of Noto Sans Regular, the default font of earlier releases, so lines
//! of text keep their length.

use crate::outline::Vec2;
use crate::pen::{Cut, Path, Pen, ASC, CAP, DESC, OVER, X};
use crate::sfnt::Kerning;

/// Characters drawn by [`draw`], besides the accented letters.
pub(crate) const CHARACTERS: &str = concat!(
    " !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`",
    "abcdefghijklmnopqrstuvwxyz{|}~",
    "¡¢£¤¥¦§¨©ª«¬®¯°±²³´µ¶·¸¹º»¼½¾¿ÆÐ×ØÞßæð÷øþ",
    "ĐđĦħıĲĳĸĿŀŁłŉŊŋŒœŦŧſƏəƒ",
    "‐‑‒–—―‘’‚‛“”„†‡•…‰′″‹›⁄⁰⁴⁵⁶⁷⁸⁹₀₁₂₃₄₅₆₇₈₉₩€₹₺₽₿№™−≈≠≤≥",
);

/// Spaces and invisible characters with their advance widths.
pub(crate) const SPACES: [(char, u16); 20] = [
    ('\u{A0}', 260),
    ('\u{2000}', 500),
    ('\u{2001}', 1000),
    ('\u{2002}', 500),
    ('\u{2003}', 1000),
    ('\u{2004}', 333),
    ('\u{2005}', 250),
    ('\u{2006}', 167),
    ('\u{2007}', 572),
    ('\u{2008}', 268),
    ('\u{2009}', 200),
    ('\u{200A}', 100),
    ('\u{200B}', 0),
    ('\u{200C}', 0),
    ('\u{200D}', 0),
    ('\u{200E}', 0),
    ('\u{200F}', 0),
    ('\u{202F}', 200),
    ('\u{2060}', 0),
    ('\u{FEFF}', 0),
];

/// Left characters, right characters and the change of the distance between them.
pub(crate) const KERNING: [Kerning; 24] = [
    ("A", "\"'T", -70),
    ("A", "VWY", -45),
    ("ACKLXZ", "CGOQ", -20),
    ("BD", ",.", -25),
    ("DOQ", "ATXY", -20),
    ("F", ",.", -60),
    ("F", "A", -20),
    ("L", "\"'", -80),
    ("L", "TVWY", -25),
    ("P", ",.", -130),
    ("P", "A", -50),
    ("T", ",.", -60),
    ("T", "acdegoqs", -70),
    ("T", "mnpru", -50),
    ("T", "A-", -45),
    ("T", "vwxyz", -25),
    ("VW", ",.A", -45),
    ("VW", "acdegoqs", -18),
    ("Y", ",.A", -60),
    ("Y", "acdegoqsmnpru", -40),
    ("beop", "vwxy", -15),
    ("r", ",.", -90),
    ("vwy", ",.", -40),
    ("\"'", "Aacdegoqs", -50),
];

/// Draw one of [`CHARACTERS`] and return its advance width.
pub(crate) fn draw(character: char, pen: &mut Pen) -> u16 {
    pen.fitted(share(character), |pen| draw_unfitted(character, pen))
}

/// How much of the extra thickness of a heavy pen a character has room for.
fn share(character: char) -> f64 {
    match character {
        '₩' => 0.35,
        '$' | '%' | '‰' | '¢' => 0.45,
        '@' | '#' | '÷' | '"' | '\'' | '″' | '′' | '¤' | '₿' | '¶' | '™' | '‘'..='„' => {
            0.6
        }
        '«' | '»' | '‹' | '›' | 'ª' | 'º' | '¹' | '²' | '³' | '¼'..='¾' => 0.6,
        '⁰'..='₉' | '©' | '®' | '№' => 0.6,
        'M' | 'W' | 'm' | 'w' | 'æ' | 'œ' | 'Æ' | 'Œ' | '4' | '&' | '€' | '¥' | '₹' | '₺' | '*' => {
            0.72
        }
        'A' | 'B' | 'K' | 'N' | 'Q' | 'R' | 'X' | 'a' | 'e' | 'g' | 'k' | 's' | 'x' | 'ß' | '8' => {
            0.88
        }
        _ => 1.0,
    }
}

fn draw_unfitted(character: char, pen: &mut Pen) -> u16 {
    match character {
        ' ' => 260,
        'A'..='Z' => capital(character, pen),
        'a'..='z' => small(character, pen),
        '0'..='9' => {
            digit(character, pen);
            572
        }
        '!'..='~' => ascii_symbol(character, pen),
        'Æ' | 'Ð' | 'Ø' | 'Þ' | 'ß' | 'æ' | 'ð' | 'ø' | 'þ' | 'Đ'..='ƒ' | 'ə' => {
            special_letter(character, pen)
        }
        _ => symbol(character, pen),
    }
}

/// Centre line of an S between two heights.
fn s_curve(pen: &Pen, [x0, y0, x1, y1]: [f64; 4], opening: f64) -> Path {
    let (left, right) = (x0 + pen.stem / 2.0, x1 - pen.stem / 2.0);
    let (top, bottom) = (y1 - pen.bar / 2.0, y0 + pen.bar / 2.0);
    let height = top - bottom;
    // The lower bowl is a little larger than the upper one.
    let (upper, lower) = (height * 0.235, height * 0.255);
    let middle = (left + right) / 2.0;
    let half = (right - left) / 2.0;
    let (high, low) = (top - upper, bottom + lower);
    let bend = (high - low) * 0.42;
    Path::default()
        .arc((middle, high), (half, upper), opening, 2.0)
        .curve((left, high - bend), (right, low + bend), (right, low))
        .arc((middle, low), (half, lower), 0.0, -2.0 + opening)
}

fn capital(character: char, p: &mut Pen) -> u16 {
    let (s, b) = (p.stem / 2.0, p.bar / 2.0);
    let (top, middle) = (CAP - b, CAP / 2.0);
    match character {
        'A' => {
            p.slants([((43.0, 0.0), (305.0, CAP)), ((596.0, 0.0), (334.0, CAP))]);
            p.middle_bars(120.0, 519.0, [205.0]);
            639
        }
        'B' => {
            p.stems([97.0], 0.0, CAP);
            p.stroke(
                &Path::from(97.0 + s, top)
                    .line(345.0, top)
                    .round_to_vertical(558.0 - s, 533.0)
                    .round_to_horizontal(345.0, 385.0)
                    .line(97.0 + s, 385.0),
            );
            p.stroke(
                &Path::from(97.0 + s, 385.0)
                    .line(365.0, 385.0)
                    .round_to_vertical(596.0 - s, 208.0)
                    .round_to_horizontal(365.0, b)
                    .line(97.0 + s, b),
            );
            650
        }
        'C' => {
            p.stroke(&p.arc([61.0, -OVER, 685.0, CAP + OVER], 0.48, 3.52));
            632
        }
        'D' => {
            p.stems([97.0], 0.0, CAP);
            p.stroke(
                &Path::from(97.0 + s, top)
                    .line(300.0, top)
                    .round_to_vertical(669.0 - s, middle)
                    .round_to_horizontal(300.0, b)
                    .line(97.0 + s, b),
            );
            730
        }
        'E' => {
            p.stems([97.0], 0.0, CAP);
            p.bars(97.0, 496.0, [0.0, CAP - p.bar]);
            p.middle_bars(97.0, 470.0, [345.0]);
            556
        }
        'F' => {
            p.stems([97.0], 0.0, CAP);
            p.bars(97.0, 496.0, [CAP - p.bar]);
            p.middle_bars(97.0, 470.0, [325.0]);
            519
        }
        'G' => {
            let bounds = [61.0, -OVER, 705.0, CAP + OVER];
            let right = 654.0 - s;
            p.stroke(
                &p.arc(bounds, 0.52, 3.0)
                    .round_to_vertical(right, 190.0)
                    .line(right, 370.0),
            );
            p.middle_bars(400.0, 654.0, [310.0]);
            728
        }
        'H' => {
            p.stems([97.0, 643.0 - p.stem], 0.0, CAP);
            p.bars(97.0, 643.0, [middle - b + 10.0]);
            741
        }
        'I' => {
            p.stems([169.5 - s], 0.0, CAP);
            p.bars(52.0, 287.0, [0.0, CAP - p.bar]);
            339
        }
        'J' => {
            p.stroke(
                &Path::from(182.0 - s, CAP)
                    .line(182.0 - s, -20.0)
                    .round_to_horizontal(20.0, -190.0 + b)
                    .line(-74.0, -190.0 + b),
            );
            273
        }
        'K' => {
            p.stems([97.0], 0.0, CAP);
            k_arms(p, [97.0 + s, 541.0, 570.0], [245.0, 400.0, CAP]);
            619
        }
        'L' => {
            p.stems([97.0], 0.0, CAP);
            p.bars(97.0, 499.0, [0.0]);
            524
        }
        'M' => {
            p.stems([97.0, 810.0 - p.stem], 0.0, CAP);
            let inset = 97.0 + p.stem * 0.575;
            p.slants([
                ((inset, CAP), (440.0, 0.0)),
                ((907.0 - inset, CAP), (467.0, 0.0)),
            ]);
            907
        }
        'N' => {
            p.stems([97.0, 663.0 - p.stem], 0.0, CAP);
            let inset = 97.0 + p.stem * 0.6;
            p.slants([((inset, CAP), (760.0 - inset, 0.0))]);
            760
        }
        'O' => {
            p.ring(61.0, -OVER, 720.0, CAP + OVER);
            781
        }
        'P' => {
            p.stems([97.0], 0.0, CAP);
            p.stroke(&bowl(p, 97.0, 554.0, 300.0, CAP));
            605
        }
        'Q' => {
            capital('O', p);
            p.slants([((420.0, 160.0), (655.0, -140.0))]);
            781
        }
        'R' => {
            p.stems([97.0], 0.0, CAP);
            p.stroke(&bowl(p, 97.0, 550.0, 315.0, CAP));
            p.slants([((342.0, 345.0), (556.0, 0.0))]);
            622
        }
        'S' => {
            p.stroke(&s_curve(p, [51.0, -OVER, 502.0, CAP + OVER], 0.42));
            549
        }
        'T' => {
            p.stems([278.0 - s], 0.0, CAP);
            p.bars(10.0, 546.0, [CAP - p.bar]);
            556
        }
        'U' => {
            p.stroke(
                &Path::from(90.0 + s, CAP)
                    .line(90.0 + s, 250.0)
                    .round_to_horizontal(365.5, b - OVER)
                    .round_to_vertical(641.0 - s, 250.0)
                    .line(641.0 - s, CAP),
            );
            731
        }
        'V' => {
            p.slants([((43.0, CAP), (286.0, 0.0)), ((557.0, CAP), (314.0, 0.0))]);
            600
        }
        'W' => {
            p.slants([
                ((54.0, CAP), (247.0, 0.0)),
                ((452.0, CAP), (271.0, 0.0)),
                ((478.0, CAP), (659.0, 0.0)),
                ((876.0, CAP), (683.0, 0.0)),
            ]);
            930
        }
        'X' => {
            p.slants([((62.0, CAP), (535.0, 0.0)), ((524.0, CAP), (51.0, 0.0))]);
            586
        }
        'Y' => {
            y_shape(p, [0.0, 566.0], 290.0);
            566
        }
        _ => {
            p.bars(45.0, 530.0, [CAP - p.bar]);
            p.bars(38.0, 533.0, [0.0]);
            let inset = p.grown().0 * 1.15;
            p.slants([((480.0 - inset, CAP), (88.0 + inset, 0.0))]);
            572
        }
    }
}

/// The bowl of P, from the left edge of the stem.
pub(crate) fn bowl(p: &Pen, left: f64, right: f64, bottom: f64, top: f64) -> Path {
    let (s, b) = (p.stem / 2.0, p.bar / 2.0);
    let straight = right - (top - bottom) * 0.56;
    Path::from(left + s, top - b)
        .line(straight, top - b)
        .round_to_vertical(right - s, (top + bottom) / 2.0)
        .round_to_horizontal(straight, bottom + b)
        .line(left + s, bottom + b)
}

/// The arms of Y and its stem, which meet at height `y`.
fn y_shape(p: &mut Pen, [x0, x1]: [f64; 2], y: f64) {
    let middle = (x0 + x1) / 2.0;
    let half = (x1 - x0) / 2.0 - 48.0;
    for x in [middle - half, middle + half] {
        p.band((x, CAP), Cut::Flat, (middle, y), Cut::Upright);
    }
    p.stems([middle - p.stem / 2.0], 0.0, y);
}

/// The right part of n and h: up from the left stem, over and down.
pub(crate) fn arch(p: &mut Pen, left: f64, right: f64, bottom: f64) {
    let (s, b) = (p.stem / 2.0, p.bar / 2.0);
    let (from, to) = (left + s, right - s);
    let top = X + OVER - b;
    p.stroke(
        &Path::from(from, 300.0)
            .round_to_horizontal(from + (to - from) * 0.54, top)
            .round_to_vertical(to, 340.0)
            .line(to, bottom),
    );
}

/// The left part of u.
pub(crate) fn cup(p: &mut Pen, left: f64, right: f64) {
    let (s, b) = (p.stem / 2.0, p.bar / 2.0);
    let (from, to) = (left + s, right - s);
    p.stroke(
        &Path::from(from, X)
            .line(from, 196.0)
            .round_to_horizontal(to - (to - from) * 0.54, b - OVER)
            .round_to_vertical(to, 236.0),
    );
}

/// The top of a and the stem below its right end.
fn a_shape(p: &mut Pen, right: f64, stem: bool) {
    let (s, b) = (p.stem / 2.0, p.bar / 2.0);
    let to = right - s;
    let mut path = p.arc([64.0, 206.0, right, X + OVER], 1.62, 0.0);
    path = path.line(to, if stem { 0.0 } else { 250.0 });
    p.stroke(&path);
    p.stroke(
        &Path::from(to, 298.0)
            .line(265.0, 298.0)
            .round_to_vertical(46.0 + s, 160.0)
            .round_to_horizontal(225.0, b - OVER)
            .round_to_vertical(to, 215.0),
    );
}

fn e_shape(p: &mut Pen, left: f64, right: f64) {
    let (s, b) = (p.stem / 2.0, p.bar / 2.0);
    let bottom = 235.0 - p.grown().1;
    p.bars(left + s, right - s, [bottom]);
    let centre = ((left + right) / 2.0, X / 2.0);
    let radius = ((right - left) / 2.0 - s, X / 2.0 + OVER - b);
    p.stroke(
        &Path::from(right - s, bottom)
            .line(right - s, centre.1)
            .arc(centre, radius, 0.0, 3.6),
    );
}

fn small(character: char, p: &mut Pen) -> u16 {
    let (s, b) = (p.stem / 2.0, p.bar / 2.0);
    let (over, under) = (X + OVER, -OVER);
    match character {
        'a' => {
            a_shape(p, 480.0, true);
            561
        }
        'b' => {
            p.stems([85.0], 0.0, ASC);
            p.ring(85.0, under, 560.0, over);
            615
        }
        'c' => {
            p.stroke(&p.arc([55.0, under, 525.0, over], 0.55, 3.45));
            480
        }
        'd' => {
            p.stems([530.0 - p.stem], 0.0, ASC);
            p.ring(55.0, under, 530.0, over);
            615
        }
        'e' => {
            e_shape(p, 55.0, 513.0);
            564
        }
        'f' => {
            p.stroke(
                &Path::from(376.0, 765.0 - b)
                    .line(300.0, 765.0 - b)
                    .round_to_vertical(110.0 + s, 590.0)
                    .line(110.0 + s, 0.0),
            );
            p.bars(18.0, 335.0, [X - p.bar]);
            344
        }
        'g' => {
            p.ring(55.0, under, 530.0, over);
            p.stroke(&hook_below(p, [60.0, 530.0]));
            615
        }
        'h' => {
            p.stems([85.0], 0.0, ASC);
            arch(p, 85.0, 537.0, 0.0);
            618
        }
        'i' => {
            p.stems([129.5 - s], 0.0, X);
            p.dot(129.5, 640.0 - p.grown().0 * 0.4);
            258
        }
        'j' => {
            j_shape(p, 129.5);
            p.dot(129.5, 640.0 - p.grown().0 * 0.4);
            258
        }
        'k' => {
            p.stems([85.0], 0.0, ASC);
            k_arms(p, [85.0 + s, 459.0, 475.0], [180.0, 305.0, X]);
            534
        }
        'l' => {
            p.stems([129.0 - s], 0.0, ASC);
            258
        }
        'm' => {
            p.stems([85.0], 0.0, X);
            let middle = 469.5 + s;
            arch(p, 85.0, middle, 0.0);
            arch(p, middle - p.stem, 854.0, 0.0);
            935
        }
        'n' => {
            p.stems([85.0], 0.0, X);
            arch(p, 85.0, 537.0, 0.0);
            618
        }
        'o' => {
            p.ring(55.0, under, 551.0, over);
            605
        }
        'p' => {
            p.stems([85.0], DESC, X);
            p.ring(85.0, under, 560.0, over);
            615
        }
        'q' => {
            p.stems([530.0 - p.stem], DESC, X);
            p.ring(55.0, under, 530.0, over);
            615
        }
        'r' => {
            p.stems([85.0], 0.0, X);
            p.stroke(
                &Path::from(85.0 + s, 280.0)
                    .round_to_horizontal(330.0, over - b)
                    .line(396.0, over - b),
            );
            413
        }
        's' => {
            p.stroke(&s_curve(p, [48.0, under, 434.0, over], 0.42));
            479
        }
        't' => {
            p.stroke(
                &Path::from(105.0 + s, 690.0)
                    .line(105.0 + s, 160.0)
                    .round_to_horizontal(270.0, b - OVER)
                    .line(339.0, b - OVER),
            );
            p.bars(16.0, 335.0, [X - p.bar]);
            361
        }
        'u' => {
            p.stems([533.0 - p.stem], 0.0, X);
            cup(p, 79.0, 533.0);
            618
        }
        'v' => {
            p.slants([((43.0, X), (241.0, 0.0)), ((465.0, X), (267.0, 0.0))]);
            508
        }
        'w' => {
            p.slants([
                ((54.0, X), (206.0, 0.0)),
                ((380.0, X), (232.0, 0.0)),
                ((406.0, X), (554.0, 0.0)),
                ((732.0, X), (580.0, 0.0)),
            ]);
            786
        }
        'x' => {
            p.slants([((68.0, X), (461.0, 0.0)), ((457.0, X), (64.0, 0.0))]);
            529
        }
        'y' => {
            p.slants([((467.0, X), (170.0, DESC)), ((43.0, X), (268.0, 16.0))]);
            510
        }
        _ => {
            p.bars(46.0, 428.0, [X - p.bar]);
            p.bars(39.0, 431.0, [0.0]);
            let inset = p.grown().0 * 1.15;
            p.slants([((377.0 - inset, X), (92.0 + inset, 0.0))]);
            470
        }
    }
}

/// The right side of g, down to a hook that opens to the left.
fn hook_below(p: &Pen, [left, right]: [f64; 2]) -> Path {
    let (s, b) = (p.stem / 2.0, p.bar / 2.0);
    let centre = ((left + right) / 2.0, -50.0);
    let radius = ((right - left) / 2.0 - s, -50.0 - DESC - b);
    Path::from(right - s, X)
        .line(right - s, centre.1)
        .arc(centre, radius, 0.0, -1.62)
}

/// j without its dot, around the middle of its stem.
pub(crate) fn j_shape(p: &mut Pen, x: f64) {
    let bottom = DESC + p.bar / 2.0;
    p.stroke(
        &Path::from(x, X)
            .line(x, -70.0)
            .round_to_horizontal(x - 125.0, bottom)
            .line(x - 180.0, bottom),
    );
}

/// The diagonals of k: an arm from the stem to the top and a leg that starts on it.
///
/// Takes the middle of the stem, of the end of the arm and of the end of the leg, and the heights
/// at which the arm starts, the leg meets it and the arm ends.
pub(crate) fn k_arms(p: &mut Pen, [stem, arm, leg]: [f64; 3], [start, join, top]: [f64; 3]) {
    p.band((stem, start), Cut::Upright, (arm, top), Cut::Flat);
    let x = stem + (arm - stem) * (join - start) / (top - start);
    p.slants([((leg, 0.0), (x, join))]);
}

fn digit(character: char, p: &mut Pen) {
    let (s, b) = (p.stem / 2.0, p.bar / 2.0);
    let (over, under) = (CAP + OVER, -OVER);
    match character {
        '0' => p.ring(49.0, under, 523.0, over),
        '1' => {
            p.stems([355.0 - p.stem], 0.0, CAP);
            let (dx, dy) = p.grown();
            p.line(&[
                (112.0 + dx, 545.0 - dy * 1.6),
                (313.0 - dx, 677.0 - dy * 1.6),
            ]);
        }
        '2' => {
            p.stroke(&p.arc([50.0, 330.0, 502.0, over], 1.62, 0.0).curve(
                (502.0 - s, 400.0),
                (380.0, 300.0),
                (106.0, 45.0),
            ));
            p.bars(48.0, 520.0, [0.0]);
        }
        '3' => {
            p.stroke(
                &p.arc([48.0, 350.0, 492.0, over], 1.62, 0.0)
                    .round_to_horizontal(270.0, 385.0)
                    .line(170.0, 385.0),
            );
            let (centre, right) = ((262.0, 195.0), 515.0 - s);
            p.stroke(
                &Path::from(170.0, 385.0)
                    .line(centre.0, 385.0)
                    .round_to_vertical(right, centre.1)
                    .arc(centre, (right - centre.0, centre.1 - b + OVER), 0.0, -1.65),
            );
        }
        '4' => {
            p.stems([446.0 - p.stem], 0.0, CAP);
            p.middle_bars(21.0, 552.0, [160.0]);
            p.slants([((446.0 - p.stem * 0.585, CAP), (68.0, 160.0))]);
        }
        '5' => {
            p.bars(100.0, 485.0, [CAP - p.bar]);
            p.stems([100.0], 360.0, CAP);
            let (centre, right) = ((265.0, 225.0), 515.0 - s);
            p.stroke(
                &Path::from(150.0, 398.0)
                    .curve((185.0, 420.0), (220.0, 433.0), (265.0, 433.0))
                    .round_to_vertical(right, centre.1)
                    .arc(centre, (right - centre.0, centre.1 - b + OVER), 0.0, -1.62),
            );
        }
        '6' => {
            p.ring(55.0, under, 525.0, 445.0);
            p.stroke(
                &Path::from(55.0 + s, 217.0)
                    .line(55.0 + s, 330.0)
                    .round_to_horizontal(375.0, over - b)
                    .line(465.0, over - b),
            );
        }
        '7' => {
            p.bars(44.0, 523.0, [CAP - p.bar]);
            p.slants([((480.0 - p.grown().0 * 1.1, CAP), (190.0, 0.0))]);
        }
        '8' => {
            p.ring(78.0, 385.0 - b, 493.0, over);
            p.ring(49.0, under, 522.0, 385.0 + b);
        }
        _ => p.turned((286.0, CAP / 2.0), |p| digit('6', p)),
    }
}

/// A comma with the middle of its top at `x`. It gets narrower, so that quotes have a direction.
fn comma(p: &mut Pen, x: f64, top: f64) {
    let half = p.dot_width() / 2.0;
    let bottom = top - p.dot_size() * 2.2;
    p.out.polygon(
        &[
            (x - half, top),
            (x + half, top),
            (x - half * 0.1, bottom),
            (x - half * 1.2, bottom),
        ],
        true,
    );
}

/// Quotes with their middles at `xs`, between the baseline-relative heights of an apostrophe.
fn quotes(p: &mut Pen, xs: &[f64], drop: f64) {
    for &x in xs {
        comma(p, x, CAP - drop);
    }
}

fn chevrons(p: &mut Pen, xs: &[f64]) {
    for &x in xs {
        p.line(&[(x + 235.0, 460.0), (x + 82.0, 264.0), (x + 235.0, 68.0)]);
    }
}

fn less(p: &mut Pen, raise: f64) {
    p.line(&[
        (512.0, 585.0 + raise),
        (95.0, 362.0 + raise),
        (512.0, 139.0 + raise),
    ]);
}

fn round_bracket(p: &mut Pen) {
    p.stroke(&Path::from(232.0, CAP).curve((22.0, 480.0), (22.0, 76.0), (232.0, -158.0)));
}

fn brace(p: &mut Pen) {
    let b = p.bar / 2.0;
    let (top, bottom, middle) = (CAP - b, -158.0 + b, 278.0);
    let x = 195.0;
    for (end, near) in [(top, 90.0), (bottom, -90.0)] {
        p.stroke(
            &Path::from(348.0, end)
                .line(318.0, end)
                .round_to_vertical(x, end - near * 1.2)
                .line(x, middle + near)
                .round_to_horizontal(x - 110.0, middle)
                .line(28.0, middle),
        );
    }
}

fn ascii_symbol(character: char, p: &mut Pen) -> u16 {
    let s = p.stem / 2.0;
    match character {
        '!' => {
            p.stems([134.0 - s], p.dot_size() + 97.0, CAP);
            p.dot(134.0, 0.0);
            269
        }
        '"' => {
            p.stems([112.0 - s, 296.0 - s], 456.0, CAP);
            408
        }
        '#' => {
            p.slants([((248.0, CAP), (176.0, 0.0)), ((470.0, CAP), (398.0, 0.0))]);
            p.middle_bars(25.0, 620.0, [200.0, 440.0]);
            646
        }
        '$' => {
            p.stroke(&s_curve(p, [62.0, 0.0, 516.0, CAP], 0.42));
            p.stems([289.0 - s], -75.0, CAP + 75.0);
            572
        }
        '%' => {
            p.ring(45.0, 350.0, 355.0, CAP + OVER);
            p.ring(476.0, -OVER, 786.0, 364.0);
            p.slants([((615.0, CAP), (216.0, 0.0))]);
            831
        }
        '&' => {
            p.stroke(
                &Path::from(690.0, 0.0)
                    .line(228.0, 480.0)
                    .curve((130.0, 582.0), (185.0, 690.0), (300.0, 690.0))
                    .round_to_vertical(420.0, 580.0)
                    .curve((420.0, 480.0), (330.0, 430.0), (235.0, 375.0))
                    .curve((145.0, 323.0), (95.0, 270.0), (95.0, 185.0))
                    .round_to_horizontal(285.0, 25.0)
                    .curve((460.0, 25.0), (590.0, 170.0), (615.0, 395.0)),
            );
            732
        }
        '\'' => {
            p.stems([112.0 - s], 456.0, CAP);
            225
        }
        '(' => {
            round_bracket(p);
            300
        }
        ')' => {
            p.mirrored(150.0, round_bracket);
            300
        }
        '*' => {
            // Sine and cosine of 18° and 54°.
            let tips: [Vec2; 5] = [
                (0.0, 1.0),
                (0.951_056_516, 0.309_016_994),
                (0.587_785_252, -0.809_016_994),
                (-0.587_785_252, -0.809_016_994),
                (-0.951_056_516, 0.309_016_994),
            ];
            let centre = (275.0, 535.0);
            for (x, y) in tips {
                p.line(&[centre, (centre.0 + x * 215.0, centre.1 + y * 215.0)]);
            }
            551
        }
        '+' => {
            p.bars(50.0, 522.0, [357.0 - p.bar / 2.0]);
            p.stems([286.0 - s], 119.0, 595.0);
            572
        }
        ',' => {
            comma(p, 142.0, p.dot_size());
            268
        }
        '-' | '\u{2010}' | '\u{2011}' => {
            p.middle_bars(40.0, 282.0, [234.0]);
            322
        }
        '.' => {
            p.dot(134.0, 0.0);
            268
        }
        '/' => {
            p.slants([((319.0, CAP), (53.0, 0.0))]);
            372
        }
        ':' => {
            p.dot(134.0, 0.0);
            p.dot(134.0, X - p.dot_size());
            268
        }
        ';' => {
            comma(p, 142.0, p.dot_size());
            p.dot(134.0, X - p.dot_size());
            268
        }
        '<' => {
            less(p, 0.0);
            572
        }
        '=' => {
            p.middle_bars(56.0, 516.0, [227.0, 417.0]);
            572
        }
        '>' => {
            p.mirrored(286.0, |p| less(p, 0.0));
            572
        }
        '?' => {
            p.stroke(&p.arc([12.0, 368.0, 408.0, CAP + OVER], 1.62, 0.0).curve(
                (408.0 - s, 410.0),
                (190.0, 400.0),
                (190.0, p.dot_size() + 97.0),
            ));
            p.dot(190.0, 0.0);
            434
        }
        '@' => {
            p.scaled(1.0, 0.8, (0.0, 0.0), |p| {
                let (s, b) = (p.stem / 2.0, p.bar / 2.0);
                p.ring(268.0, 145.0, 628.0, 485.0);
                let centre = (449.5, 312.0);
                let radius = (391.5 - s, 402.0 - b);
                p.stroke(
                    &Path::from(628.0 - s, 475.0)
                        .line(628.0 - s, 255.0)
                        .round_to_horizontal(715.0, 145.0 + b)
                        .round_to_vertical(centre.0 + radius.0, centre.1)
                        .arc(centre, radius, 0.0, 3.5),
                );
            });
            899
        }
        '[' => {
            p.stems([80.0], -158.0, CAP);
            p.bars(80.0, 304.0, [-158.0, CAP - p.bar]);
            329
        }
        '\\' => {
            p.slants([((53.0, CAP), (319.0, 0.0))]);
            372
        }
        ']' => {
            p.stems([249.0 - p.stem], -158.0, CAP);
            p.bars(25.0, 249.0, [-158.0, CAP - p.bar]);
            329
        }
        '^' => {
            p.slants([
                ((83.0, 267.0), (272.0, CAP)),
                ((489.0, 267.0), (300.0, CAP)),
            ]);
            572
        }
        '_' => {
            p.bars(-2.0, 446.0, [-157.0]);
            444
        }
        '`' => {
            crate::accents::mark('`', p, (140.0, 0.0));
            281
        }
        '{' => {
            brace(p);
            380
        }
        '|' => {
            p.stems([275.5 - s], DESC, ASC);
            551
        }
        '}' => {
            p.mirrored(190.0, brace);
            380
        }
        _ => {
            tilde(p, 353.0);
            572
        }
    }
}

fn tilde(p: &mut Pen, y: f64) {
    p.stroke(
        &Path::from(66.0, y - 55.0)
            .curve((125.0, y + 65.0), (215.0, y + 45.0), (286.0, y))
            .curve((357.0, y - 45.0), (447.0, y - 65.0), (506.0, y + 55.0)),
    );
}

fn special_letter(character: char, p: &mut Pen) -> u16 {
    let (s, b) = (p.stem / 2.0, p.bar / 2.0);
    let (over, under) = (X + OVER, -OVER);
    match character {
        'Æ' => {
            p.stems([422.0], 0.0, CAP);
            p.bars(422.0, 821.0, [0.0]);
            p.bars(376.0, 821.0, [CAP - p.bar]);
            p.middle_bars(422.0, 795.0, [345.0]);
            p.slants([((46.0, 0.0), (420.0, CAP))]);
            p.middle_bars(150.0, 430.0, [190.0]);
            881
        }
        'Ð' | 'Đ' => {
            capital('D', p);
            p.bars(30.0, 350.0, [CAP / 2.0 - b]);
            730
        }
        'Ø' => {
            capital('O', p);
            p.scaled(1.0, 0.8, (0.0, 0.0), |p| {
                p.slants([((650.0, 746.0), (131.0, -31.0))]);
            });
            781
        }
        'Þ' => {
            p.stems([97.0], 0.0, CAP);
            p.stroke(&bowl(p, 97.0, 554.0, 160.0, 574.0));
            605
        }
        'ß' => {
            p.stroke(
                &Path::from(85.0 + s, 0.0)
                    .line(85.0 + s, 560.0)
                    .round_to_horizontal(300.0, 765.0 - b)
                    .round_to_vertical(470.0, 610.0)
                    .curve((470.0, 505.0), (345.0, 505.0), (345.0, 415.0))
                    .curve((345.0, 300.0), (586.0 - s, 320.0), (586.0 - s, 160.0))
                    .round_to_horizontal(390.0, b - OVER)
                    .line(262.0, b - OVER),
            );
            631
        }
        'æ' => {
            a_shape(p, 390.0 + p.stem, false);
            e_shape(p, 390.0, 813.0);
            864
        }
        'ð' => {
            p.ring(55.0, under, 551.0, 490.0);
            p.stroke(&Path::from(551.0 - s, 240.0).curve(
                (551.0 - s, 480.0),
                (400.0, 660.0),
                (200.0, 735.0),
            ));
            p.scaled(1.0, 0.8, (0.0, 0.0), |p| {
                p.line(&[(190.0, 565.0), (470.0, 735.0)]);
            });
            605
        }
        'ø' => {
            small('o', p);
            p.scaled(1.0, 0.8, (0.0, 0.0), |p| {
                p.slants([((492.0, 566.0), (114.0, -30.0))]);
            });
            605
        }
        'þ' => {
            p.stems([85.0], DESC, ASC);
            p.ring(85.0, under, 560.0, over);
            615
        }
        'đ' => {
            small('d', p);
            p.middle_bars(310.0, 606.0, [600.0]);
            617
        }
        'Ħ' => {
            capital('H', p);
            p.middle_bars(5.0, 735.0, [530.0]);
            741
        }
        'ħ' => {
            small('h', p);
            p.middle_bars(9.0, 300.0, [605.0]);
            618
        }
        'ı' => {
            p.stems([129.5 - s], 0.0, X);
            258
        }
        'Ĳ' | 'ĳ' => {
            let (first, second) = if character == 'Ĳ' {
                ('I', 'J')
            } else {
                ('i', 'j')
            };
            let advance = draw(first, p);
            p.scaled(1.0, 1.0, (f64::from(advance), 0.0), |p| {
                draw(second, p);
            });
            advance + if character == 'Ĳ' { 273 } else { 258 }
        }
        'ĸ' => {
            p.stems([85.0], 0.0, X);
            k_arms(p, [85.0 + s, 459.0, 475.0], [180.0, 305.0, X]);
            534
        }
        'Ŀ' => {
            capital('L', p);
            p.dot(360.0, 320.0);
            524
        }
        'ŀ' => {
            small('l', p);
            p.dot(265.0, 320.0);
            325
        }
        'Ł' => {
            capital('L', p);
            p.line(&[(20.0, 270.0), (350.0, 450.0)]);
            524
        }
        'ł' => {
            small('l', p);
            p.line(&[(0.0, 330.0), (258.0, 470.0)]);
            258
        }
        'ŉ' => {
            p.scaled(1.0, 1.0, (70.0, 0.0), |p| {
                small('n', p);
            });
            comma(p, 95.0, CAP);
            688
        }
        'Ŋ' => {
            p.stems([97.0], 0.0, CAP);
            p.stroke(
                &Path::from(97.0 + s, 400.0)
                    .round_to_horizontal(390.0, CAP + OVER - b)
                    .round_to_vertical(663.0 - s, 460.0)
                    .line(663.0 - s, -20.0)
                    .round_to_horizontal(500.0, -190.0 + b)
                    .line(430.0, -190.0 + b),
            );
            760
        }
        'ŋ' => {
            p.stems([85.0], 0.0, X);
            arch(p, 85.0, 537.0, -60.0);
            p.stroke(
                &Path::from(537.0 - s, 0.0)
                    .line(537.0 - s, -70.0)
                    .round_to_horizontal(380.0, DESC + b)
                    .line(310.0, DESC + b),
            );
            618
        }
        'Œ' => {
            p.ring(61.0, -OVER, 690.0, CAP + OVER);
            p.stems([469.0], 0.0, CAP);
            p.bars(400.0, 868.0, [0.0, CAP - p.bar]);
            p.middle_bars(469.0, 842.0, [345.0]);
            928
        }
        'œ' => {
            p.ring(54.0, under, 440.0 + p.stem, over);
            e_shape(p, 440.0, 894.0);
            946
        }
        'Ŧ' => {
            capital('T', p);
            p.middle_bars(110.0, 446.0, [330.0]);
            556
        }
        'ŧ' => {
            small('t', p);
            p.middle_bars(16.0, 320.0, [275.0]);
            361
        }
        'ſ' => {
            p.stroke(
                &Path::from(350.0, 765.0 - b)
                    .line(290.0, 765.0 - b)
                    .round_to_vertical(85.0 + s, 590.0)
                    .line(85.0 + s, 0.0),
            );
            326
        }
        'Ə' => {
            p.stroke(&p.arc([61.0, -OVER, 720.0, CAP + OVER], 1.6, -2.0));
            p.middle_bars(61.0 + s, 720.0 - s, [325.0]);
            p.stems([61.0], 325.0, 370.0);
            781
        }
        'ə' => {
            p.turned((282.0, X / 2.0), |p| e_shape(p, 51.0, 509.0));
            564
        }
        // ƒ
        _ => {
            p.stroke(
                &Path::from(480.0, 724.0 - b)
                    .line(450.0, 724.0 - b)
                    .curve((340.0, 724.0 - b), (330.0, 600.0), (305.0, 470.0))
                    .line(245.0, 110.0)
                    .curve((215.0, -70.0), (190.0, -205.0 + b), (90.0, -205.0 + b))
                    .line(50.0, -205.0 + b),
            );
            p.middle_bars(110.0, 440.0, [410.0]);
            572
        }
    }
}

/// A digit or letter as a superscript or subscript, with its baseline at `y`.
fn small_copy(character: char, p: &mut Pen, x: f64, y: f64) {
    p.scaled(0.6, 0.8, (x, y), |p| {
        draw(character, p);
    });
}

fn fraction(p: &mut Pen, upper: char, lower: char, x: f64) {
    small_copy(upper, p, 0.0, 286.0);
    small_copy(lower, p, x + 82.0, 0.0);
    fraction_slash(p, x);
}

fn fraction_slash(p: &mut Pen, x: f64) {
    p.scaled(1.0, 0.8, (0.0, 0.0), |p| {
        p.slants([((x + 170.0, CAP), (x - 170.0, 0.0))]);
    });
}

fn symbol(character: char, p: &mut Pen) -> u16 {
    let (s, b) = (p.stem / 2.0, p.bar / 2.0);
    match character {
        '¡' => {
            p.turned((134.5, 268.0), |p| {
                ascii_symbol('!', p);
            });
            269
        }
        '¢' => {
            p.scaled(1.0, 1.0, (46.0, 89.0), |p| {
                small('c', p);
            });
            p.stems([320.0 - s], 0.0, CAP);
            572
        }
        '£' => {
            p.stroke(
                &Path::from(520.0, 640.0)
                    .curve((470.0, 675.0), (430.0, 724.0 - b), (375.0, 724.0 - b))
                    .round_to_vertical(200.0, 520.0)
                    .line(200.0, 210.0)
                    .curve((200.0, 110.0), (150.0, 70.0), (60.0, b)),
            );
            p.bars(36.0, 535.0, [0.0]);
            p.middle_bars(45.0, 430.0, [330.0]);
            572
        }
        '¤' => {
            p.ring(115.0, 183.0, 456.0, 523.0);
            for (x, y) in [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)] {
                p.line(&[
                    (285.5 + x * 110.0, 353.0 + y * 110.0),
                    (285.5 + x * 200.0, 353.0 + y * 200.0),
                ]);
            }
            572
        }
        '¥' => {
            y_shape(p, [3.0, 569.0], 320.0);
            p.middle_bars(90.0, 482.0, [130.0, 270.0]);
            572
        }
        '¦' => {
            p.stems([275.5 - s], DESC, 170.0);
            p.stems([275.5 - s], 350.0, ASC);
            551
        }
        '§' => {
            for y in [2.0, 327.0] {
                p.scaled(0.8, 1.0, (64.0, y), |p| {
                    small('s', p);
                });
            }
            513
        }
        '¨' => {
            crate::accents::mark(':', p, (289.0, 0.0));
            580
        }
        '©' | '®' => {
            p.scaled(1.0, 0.75, (0.0, 0.0), |p| {
                p.ring(49.0, -OVER, 783.0, CAP + OVER);
            });
            let (letter, x) = if character == '©' {
                ('C', 246.0)
            } else {
                ('R', 252.0)
            };
            p.scaled(0.52, 0.75, (x, 171.0), |p| {
                draw(letter, p);
            });
            832
        }
        'ª' => {
            small_copy('a', p, 10.0, 390.0);
            357
        }
        'º' => {
            small_copy('o', p, 6.0, 390.0);
            376
        }
        '«' => {
            chevrons(p, &[0.0, 199.0]);
            509
        }
        '»' => {
            p.mirrored(254.5, |p| chevrons(p, &[0.0, 199.0]));
            509
        }
        '‹' => {
            chevrons(p, &[0.0]);
            310
        }
        '›' => {
            p.mirrored(155.0, |p| chevrons(p, &[0.0]));
            310
        }
        '¬' => {
            p.middle_bars(50.0, 520.0, [318.0]);
            p.stems([520.0 - p.stem], 128.0, 388.0);
            572
        }
        '¯' => {
            p.bars(-3.0, 503.0, [ASC]);
            500
        }
        '°' => {
            p.scaled(1.0, 0.85, (0.0, 0.0), |p| p.ring(60.0, 416.0, 368.0, 724.0));
            428
        }
        '±' => {
            p.bars(50.0, 522.0, [0.0, 375.0 - b]);
            p.stems([286.0 - s], 160.0, 590.0);
            572
        }
        '¹' | '²' | '³' => {
            let digit = match character {
                '¹' => '1',
                '²' => '2',
                _ => '3',
            };
            small_copy(digit, p, 4.0, 416.0);
            350
        }
        '⁰' | '⁴'..='⁹' => {
            small_copy(digit_at(character, '⁰'), p, 4.0, 416.0);
            350
        }
        '₀'..='₉' => {
            small_copy(digit_at(character, '₀'), p, 4.0, -130.0);
            350
        }
        '´' => {
            crate::accents::mark('\'', p, (140.0, 0.0));
            281
        }
        'µ' => {
            p.stems([85.0], DESC, X);
            p.stems([538.0 - p.stem], 0.0, X);
            cup(p, 85.0, 538.0);
            623
        }
        '¶' => {
            p.stems([300.0, 549.0 - p.stem], -127.0, ASC);
            p.out.ellipse(55.0, 330.0, 380.0, ASC, true);
            p.out.rect(217.0, 330.0, 380.0, ASC);
            p.bars(265.0, 549.0, [ASC - p.bar]);
            655
        }
        '·' => {
            p.dot(134.0, 300.0);
            268
        }
        '¸' => {
            crate::accents::mark(',', p, (112.0, 0.0));
            225
        }
        '¼' => {
            fraction(p, '1', '4', 330.0);
            745
        }
        '½' => {
            fraction(p, '1', '2', 335.0);
            771
        }
        '¾' => {
            fraction(p, '3', '4', 375.0);
            781
        }
        '⁄' => {
            fraction_slash(p, 80.0);
            160
        }
        '¿' => {
            p.turned((217.0, 268.0), |p| {
                ascii_symbol('?', p);
            });
            434
        }
        '×' => {
            p.line(&[(86.0, 153.0), (486.0, 553.0)]);
            p.line(&[(86.0, 553.0), (486.0, 153.0)]);
            572
        }
        '÷' => {
            p.bars(50.0, 522.0, [353.0 - b]);
            p.dot(286.0, 120.0);
            p.dot(286.0, 586.0 - p.dot_size());
            572
        }
        '‒' | '–' | '—' | '―' => {
            let advance = match character {
                '‒' => 572,
                '–' => 500,
                _ => 1000,
            };
            p.middle_bars(40.0, f64::from(advance) - 40.0, [234.0]);
            advance
        }
        '‘' => {
            p.turned((90.0, CAP - 119.0), |p| quotes(p, &[90.0], 0.0));
            175
        }
        '‛' => {
            p.mirrored(87.5, |p| quotes(p, &[90.0], 0.0));
            175
        }
        '’' => {
            quotes(p, &[90.0], 0.0);
            175
        }
        '“' => {
            p.turned((182.0, CAP - 119.0), |p| quotes(p, &[90.0, 274.0], 0.0));
            359
        }
        '”' => {
            quotes(p, &[90.0, 274.0], 0.0);
            359
        }
        '‚' => {
            quotes(p, &[118.0], CAP - p.dot_size());
            250
        }
        '„' => {
            quotes(p, &[118.0, 302.0], CAP - p.dot_size());
            416
        }
        '†' | '‡' => {
            p.stems([256.0 - s], 0.0, ASC);
            p.middle_bars(65.0, 447.0, [500.0]);
            if character == '‡' {
                p.middle_bars(65.0, 447.0, [190.0]);
            }
            512
        }
        '•' => {
            p.out.ellipse(77.0, 254.0, 299.0, 476.0, true);
            376
        }
        '…' => {
            for x in [134.0, 395.5, 657.0] {
                p.dot(x, 0.0);
            }
            791
        }
        '‰' => {
            ascii_symbol('%', p);
            p.ring(822.0, -OVER, 1132.0, 364.0);
            1177
        }
        '′' | '″' => {
            p.slants([((195.0, CAP), (90.0, 456.0))]);
            if character == '′' {
                return 232;
            }
            p.slants([((371.0, CAP), (266.0, 456.0))]);
            408
        }
        '₩' => {
            p.scaled(0.72, 0.95, (0.0, 0.0), |p| {
                let y = CAP / 0.72;
                p.slants([
                    ((56.0, y), (247.0, 0.0)),
                    ((452.0, y), (271.0, 0.0)),
                    ((478.0, y), (659.0, 0.0)),
                    ((874.0, y), (683.0, 0.0)),
                ]);
            });
            p.scaled(1.0, 0.85, (0.0, 0.0), |p| {
                p.middle_bars(10.0, 660.0, [250.0, 400.0]);
            });
            670
        }
        '€' => {
            p.stroke(&p.arc([105.0, -OVER, 690.0, CAP + OVER], 0.55, 3.45));
            p.middle_bars(23.0, 460.0, [260.0, 390.0]);
            572
        }
        '₹' => {
            p.bars(79.0, 493.0, [CAP - p.bar, 495.0]);
            p.stroke(
                &Path::from(79.0, CAP - b)
                    .line(200.0, CAP - b)
                    .round_to_vertical(390.0, 510.0)
                    .round_to_horizontal(200.0, 330.0)
                    .line(90.0, 330.0),
            );
            p.slants([((170.0, 345.0), (430.0, 0.0))]);
            572
        }
        '₺' => {
            p.stroke(&Path::from(175.0, CAP).line(175.0, b).line(200.0, b));
            p.stroke(
                &Path::from(175.0, b)
                    .line(240.0, b)
                    .round_to_vertical(542.0 - s, 320.0),
            );
            p.line(&[(30.0, 330.0), (420.0, 470.0)]);
            p.line(&[(30.0, 470.0), (420.0, 610.0)]);
            572
        }
        '₽' => {
            p.stems([95.0], 0.0, CAP);
            p.stroke(&bowl(p, 95.0, 543.0, 300.0, CAP));
            p.middle_bars(10.0, 400.0, [150.0]);
            p.middle_bars(10.0, 120.0, [300.0]);
            582
        }
        '₿' => {
            p.scaled(0.88, 1.0, (12.0, 43.0), |p| {
                capital('B', p);
            });
            p.stems([190.0, 330.0], -60.0, 60.0);
            p.stems([190.0, 330.0], 650.0, 770.0);
            572
        }
        '№' => {
            capital('N', p);
            p.scaled(0.52, 0.85, (705.0, 300.0), |p| {
                small('o', p);
            });
            p.middle_bars(740.0, 985.0, [170.0]);
            1020
        }
        '™' => {
            p.scaled(0.5, 0.7, (10.0, 357.0), |p| {
                capital('T', p);
            });
            p.scaled(0.5, 0.7, (292.0, 357.0), |p| {
                capital('M', p);
            });
            773
        }
        '−' => {
            p.bars(50.0, 522.0, [357.0 - b]);
            572
        }
        '≈' => {
            tilde(p, 265.0);
            tilde(p, 455.0);
            572
        }
        '≠' => {
            ascii_symbol('=', p);
            p.slants([((400.0, 640.0), (172.0, 74.0))]);
            572
        }
        '≤' => {
            less(p, 80.0);
            p.middle_bars(56.0, 516.0, [60.0]);
            572
        }
        '≥' => {
            p.mirrored(286.0, |p| less(p, 80.0));
            p.middle_bars(56.0, 516.0, [60.0]);
            572
        }
        _ => ascii_symbol(character, p),
    }
}

/// The digit that a superscript or subscript shows.
fn digit_at(character: char, zero: char) -> char {
    char::from(b'0' + (character as u32 - zero as u32) as u8)
}
