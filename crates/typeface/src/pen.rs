//! Strokes that letters are made of.
//!
//! Straight strokes are given by their edges and curved ones by their centre line, except for
//! rings and arcs, which are given by the box they touch from the inside.

use crate::outline::{Cubic, Outline, Vec2};
use crate::style::{Style, REGULAR_BAR, REGULAR_STEM};

/// Height of capital letters.
pub(crate) const CAP: f64 = 714.0;
/// Height of small letters.
pub(crate) const X: f64 = 536.0;
/// Top of b, d and l.
pub(crate) const ASC: f64 = 760.0;
/// Bottom of p and q.
pub(crate) const DESC: f64 = -240.0;
/// Round shapes go this far over the lines, so that they look as tall as flat ones.
pub(crate) const OVER: f64 = 10.0;

/// Distance of the control points of a cubic curve that draws a quarter of a circle.
const QUARTER: f64 = 0.552_284_75;

/// How a diagonal stroke ends.
#[derive(Clone, Copy)]
pub(crate) enum Cut {
    /// Along a horizontal line.
    Flat,
    /// Along a vertical line.
    Upright,
}

pub(crate) struct Pen {
    pub out: Outline,
    /// Thickness of vertical strokes.
    pub stem: f64,
    /// Thickness of horizontal strokes.
    pub bar: f64,
    /// Stem and bar that the coordinates of the letters are meant for.
    regular: Vec2,
    /// Factor by which the result is going to be stretched sideways.
    stretch: f64,
}

/// Outlines with less distance between their outer strokes keep the place of these strokes.
const MIN_SPREAD: f64 = 250.0;

impl Pen {
    /// A pen for a letter of the given style that is drawn at the normal width.
    pub fn new(style: Style) -> Self {
        let (stem, bar) = style.thickness();
        Self {
            out: Outline::default(),
            stem: stem / style.stretch(),
            bar,
            regular: (REGULAR_STEM, REGULAR_BAR),
            stretch: style.stretch(),
        }
    }

    fn with(&self, stem: f64, bar: f64) -> Self {
        Self {
            out: Outline::default(),
            stem,
            bar,
            ..*self
        }
    }

    /// A pen with only a share of the extra thickness of a heavy one.
    fn relieved(&self, share: f64) -> Self {
        let relieve = |thickness: f64, regular: f64| {
            if thickness > regular {
                regular + (thickness - regular) * share
            } else {
                thickness
            }
        };
        self.with(
            relieve(self.stem, self.regular.0),
            relieve(self.bar, self.regular.1),
        )
    }

    /// Draw something small that has room for only a share of the extra thickness of a heavy pen.
    pub fn lighter(&mut self, share: f64, draw: impl FnOnce(&mut Pen)) {
        let mut pen = self.relieved(share);
        draw(&mut pen);
        self.out.append(pen.out);
    }

    /// Draw a letter that takes the same room at every thickness of the pen.
    ///
    /// The coordinates of a letter are right for a regular pen. A thicker one pushes the outer
    /// edges of strokes that are given by their centre line outwards, as in A and V. This moves
    /// the centre lines of the letter closer together until the edges are back in their place.
    ///
    /// `share` is how much of the extra thickness of a heavy pen the letter has room for.
    pub fn fitted(&mut self, share: f64, draw: impl Fn(&mut Pen) -> u16) -> u16 {
        if (self.stem, self.bar) == self.regular {
            return draw(self);
        }
        let mut regular = self.with(self.regular.0, self.regular.1);
        let mut pen = self.relieved(share);
        let (stem, bar) = (pen.stem, pen.bar);
        let advance = draw(&mut regular);
        draw(&mut pen);
        if let (Some(goal), Some(now)) = (regular.out.bounds(), pen.out.bounds()) {
            let width = |bounds: [f64; 4]| bounds[2] - bounds[0];
            let middle = |bounds: [f64; 4]| (bounds[0] + bounds[2]) / 2.0;
            let spread = width(goal) - self.regular.0;
            let scale = 1.0 + (width(goal) - width(now)) / spread;
            if spread >= MIN_SPREAD && scale != 1.0 {
                pen = self.with(stem / scale, bar);
                pen.stretch *= scale;
                draw(&mut pen);
                let from = pen.out.bounds().map_or(0.0, middle);
                pen.out = pen.out.map(|x, y| ((x - from) * scale + middle(goal), y));
            }
        }
        self.out.append(pen.out);
        advance
    }

    /// Vertical strokes with their left edges at `lefts`.
    pub fn stems<const N: usize>(&mut self, lefts: [f64; N], y0: f64, y1: f64) {
        for x in lefts {
            self.out.rect(x, y0, x + self.stem, y1);
        }
    }

    /// Horizontal strokes with their bottom edges at `bottoms`.
    pub fn bars<const N: usize>(&mut self, x0: f64, x1: f64, bottoms: [f64; N]) {
        for y in bottoms {
            self.out.rect(x0, y, x1, y + self.bar);
        }
    }

    /// Horizontal strokes that get thicker in both directions. `bottoms` are the bottom edges at
    /// the regular thickness.
    pub fn middle_bars<const N: usize>(&mut self, x0: f64, x1: f64, bottoms: [f64; N]) {
        let grown = self.grown().1;
        self.bars(x0, x1, bottoms.map(|y| y - grown));
    }

    /// How far each edge of a vertical and of a horizontal stroke is from its place at the regular
    /// thickness.
    pub fn grown(&self) -> Vec2 {
        (
            (self.stem - self.regular.0) / 2.0,
            (self.bar - self.regular.1) / 2.0,
        )
    }

    /// A dot with its middle at `x` and its bottom at `y`.
    pub fn dot(&mut self, x: f64, y: f64) {
        let half = self.dot_width() / 2.0;
        self.out.rect(x - half, y, x + half, y + self.dot_size());
    }

    /// Height of a dot. Dots grow a little less than stems do.
    pub fn dot_size(&self) -> f64 {
        self.regular.0 * 1.35 + (self.stem * self.stretch - self.regular.0) * 0.8
    }

    /// Width of a dot before the result is stretched.
    pub fn dot_width(&self) -> f64 {
        self.dot_size() / self.stretch
    }

    pub fn ring(&mut self, x0: f64, y0: f64, x1: f64, y1: f64) {
        self.out.ring(x0, y0, x1, y1, self.stem, self.bar);
    }

    /// Diagonal strokes that are cut along horizontal lines at both ends.
    pub fn slants<const N: usize>(&mut self, strokes: [(Vec2, Vec2); N]) {
        for (from, to) in strokes {
            self.band(from, Cut::Flat, to, Cut::Flat);
        }
    }

    pub fn band(&mut self, from: Vec2, from_cut: Cut, to: Vec2, to_cut: Cut) {
        // Equal thickness in every direction; the difference between `stem` and `bar` is only
        // meant for strokes that are nearly horizontal or vertical.
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let length = (dx * dx + dy * dy).sqrt();
        let end = |(x, y): Vec2, cut: Cut, side: f64| match cut {
            Cut::Flat => (x + side * self.stem / 2.0 * length / dy.abs(), y),
            Cut::Upright => {
                let upwards = if dx * dy > 0.0 { -1.0 } else { 1.0 };
                (x, y + side * upwards * self.stem / 2.0 * length / dx.abs())
            }
        };
        self.out.polygon(
            &[
                end(from, from_cut, -1.0),
                end(to, to_cut, -1.0),
                end(to, to_cut, 1.0),
                end(from, from_cut, 1.0),
            ],
            true,
        );
    }

    /// Straight strokes with mitred corners, given by their centre line.
    pub fn line(&mut self, points: &[Vec2]) {
        self.out.polyline(points, self.stem, self.bar);
    }

    pub fn stroke(&mut self, path: &Path) {
        self.out.smooth(&path.curves, self.stem, self.bar);
    }

    /// An arc inside a box, from one angle to another in quarter turns: 0 is right, 1 is up.
    pub fn arc(&self, bounds: [f64; 4], from: f64, to: f64) -> Path {
        let [x0, y0, x1, y1] = bounds;
        let centre = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        let radius = ((x1 - x0 - self.stem) / 2.0, (y1 - y0 - self.bar) / 2.0);
        Path::default().arc(centre, radius, from, to)
    }

    /// Draw with a pen that looks `weight` as heavy after `place` has scaled its result by `scale`.
    pub fn scaled(&mut self, scale: f64, weight: f64, (dx, dy): Vec2, draw: impl FnOnce(&mut Pen)) {
        let factor = weight / scale;
        let mut pen = self.with(self.stem * factor, self.bar * factor);
        pen.regular = (self.regular.0 * factor, self.regular.1 * factor);
        draw(&mut pen);
        self.out
            .append(pen.out.map(|x, y| (x * scale + dx, y * scale + dy)));
    }

    /// Draw something turned half around `centre`.
    pub fn turned(&mut self, centre: Vec2, draw: impl FnOnce(&mut Pen)) {
        let mut pen = self.with(self.stem, self.bar);
        draw(&mut pen);
        self.out
            .append(pen.out.map(|x, y| (2.0 * centre.0 - x, 2.0 * centre.1 - y)));
    }

    /// Draw something mirrored left to right about the vertical line at `x`.
    pub fn mirrored(&mut self, x: f64, draw: impl FnOnce(&mut Pen)) {
        let mut pen = self.with(self.stem, self.bar);
        draw(&mut pen);
        self.out.append(pen.out.map(|px, y| (2.0 * x - px, y)));
    }
}

/// The centre line of a smooth stroke.
#[derive(Default)]
pub(crate) struct Path {
    at: Vec2,
    curves: Vec<Cubic>,
}

impl Path {
    pub fn from(x: f64, y: f64) -> Self {
        Self {
            at: (x, y),
            curves: Vec::new(),
        }
    }

    pub fn curve(mut self, c1: Vec2, c2: Vec2, to: Vec2) -> Self {
        self.curves.push([self.at, c1, c2, to]);
        self.at = to;
        self
    }

    pub fn line(self, x: f64, y: f64) -> Self {
        let (from, to) = (self.at, (x, y));
        let along = |t: f64| (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
        self.curve(along(1.0 / 3.0), along(2.0 / 3.0), to)
    }

    /// A quarter of an ellipse that starts horizontally and ends vertically.
    pub fn round_to_vertical(self, x: f64, y: f64) -> Self {
        let from = self.at;
        let c1 = (from.0 + (x - from.0) * QUARTER, from.1);
        let c2 = (x, y - (y - from.1) * QUARTER);
        self.curve(c1, c2, (x, y))
    }

    /// A quarter of an ellipse that starts vertically and ends horizontally.
    pub fn round_to_horizontal(self, x: f64, y: f64) -> Self {
        let from = self.at;
        let c1 = (from.0, from.1 + (y - from.1) * QUARTER);
        let c2 = (x - (x - from.0) * QUARTER, y);
        self.curve(c1, c2, (x, y))
    }

    /// Part of an ellipse, with angles in quarter turns. The path so far must end at its start.
    pub fn arc(mut self, centre: Vec2, radius: Vec2, from: f64, to: f64) -> Self {
        // Always walk upwards and reverse at the end.
        let (low, high) = (from.min(to), from.max(to));
        let mut curves = Vec::new();
        let mut quarter = low.floor();
        while quarter < high {
            let turn = (quarter as i64).rem_euclid(4);
            let place = |x: f64, y: f64| {
                let (x, y) = match turn {
                    0 => (x, y),
                    1 => (-y, x),
                    2 => (-x, -y),
                    _ => (y, -x),
                };
                (centre.0 + x * radius.0, centre.1 + y * radius.1)
            };
            let whole = [
                place(1.0, 0.0),
                place(1.0, QUARTER),
                place(QUARTER, 1.0),
                place(0.0, 1.0),
            ];
            let start = (low - quarter).max(0.0);
            let end = (high - quarter).min(1.0);
            curves.push(part(&whole, start, end));
            quarter += 1.0;
        }
        if to < from {
            curves.reverse();
            for curve in &mut curves {
                curve.reverse();
            }
        }
        if let Some(last) = curves.last() {
            self.at = last[3];
        }
        self.curves.extend(curves);
        self
    }
}

/// The part of a cubic curve between two parameters.
fn part(curve: &Cubic, start: f64, end: f64) -> Cubic {
    let mix = |a: Vec2, b: Vec2, t: f64| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
    let blossom = |t: [f64; 3]| {
        let [a, b, c, d] = *curve;
        let (ab, bc, cd) = (mix(a, b, t[0]), mix(b, c, t[0]), mix(c, d, t[0]));
        mix(mix(ab, bc, t[1]), mix(bc, cd, t[1]), t[2])
    };
    [
        blossom([start, start, start]),
        blossom([start, start, end]),
        blossom([start, end, end]),
        blossom([end, end, end]),
    ]
}
